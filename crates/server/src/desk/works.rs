//! 長くかかる仕事の様子。頼まれたら、始めたことだけを返す。結果は、画面が後から読む。
//!
//! メモリだけに置く。サーバーが落ちれば消えるが、凍結の印も、pushの結果も、DBに残る。

use std::sync::{Mutex, MutexGuard, PoisonError};

use acz_store::SystemSource;
use serde::Serialize;
use serde_json::Value;

use super::changes::{Change, Changes};

/// 終わったものを残しておく数。
const KEPT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// 凍結の前の調べ。
    Look,
    Freeze,
    Thaw,
    /// OSの設定が、全部に付いているか。
    Check,
    /// 届いたか分からないpushの、確かめ直し。
    Push,
}

impl Kind {
    /// 一つの相手について、新しい方だけが意味を持つもの。
    fn replaces(self, before: Self) -> bool {
        let turns = |kind| matches!(kind, Self::Freeze | Self::Thaw);
        self == before || (turns(self) && turns(before))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Work {
    #[serde(skip)]
    number: u64,
    pub kind: Kind,
    /// リポジトリか、pushの確認の番号。
    pub of: String,
    pub at: String,
    /// `running`、`done`、`failed`
    pub state: &'static str,
    /// 今していること。凍結では `stopping`（会話が終わるのを待つ）、`banning`（OSの設定を付ける）
    pub step: Option<&'static str>,
    pub result: Option<Value>,
    /// 失敗したわけ。
    pub why: Option<String>,
}

#[derive(Default)]
struct Inside {
    last: u64,
    all: Vec<Work>,
}

pub struct Works {
    inside: Mutex<Inside>,
    order: Mutex<()>,
    changes: Changes,
}

impl Works {
    pub fn new(changes: Changes) -> Self {
        Self {
            inside: Mutex::default(),
            order: Mutex::default(),
            changes,
        }
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        self.inside.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 持っている間、ほかの凍結と解除は始まらない。DBでの順番と、ここでの順番を同じにする。
    pub fn in_order(&self) -> MutexGuard<'_, ()> {
        self.order.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 新しい順。
    pub fn all(&self) -> Vec<Work> {
        self.inside().all.iter().rev().cloned().collect()
    }

    /// 始める。同じ仕事が、もう動いていれば `None`
    ///
    /// 解除だけは、いつも始める。後の解除は、動いている解除をやめさせるので、任せると、誰も終わらせない。
    pub fn begin(&self, kind: Kind, of: &str) -> Option<u64> {
        let number = {
            let mut inside = self.inside();
            let same = |one: &Work| one.kind == kind && one.of == of && one.state == "running";
            if kind != Kind::Thaw && inside.all.iter().any(same) {
                return None;
            }
            inside
                .all
                .retain(|one| one.of != of || !kind.replaces(one.kind));
            let ended = |one: &Work| one.state != "running";
            let ended_count = inside.all.iter().filter(|one| ended(one)).count();
            // 動いているものは捨てない。捨てると、もう要らないとみなして、途中でやめる
            if ended_count >= KEPT
                && let Some(oldest) = inside.all.iter().position(ended)
            {
                inside.all.remove(oldest);
            }
            inside.last += 1;
            let number = inside.last;
            inside.all.push(Work {
                number,
                kind,
                of: of.into(),
                at: SystemSource.now(),
                state: "running",
                step: None,
                result: None,
                why: None,
            });
            number
        };
        self.changes.tell(Change::Works);
        Some(number)
    }

    /// 後の操作に替わっていれば、何もせずに偽。
    fn change(&self, number: u64, change: impl FnOnce(&mut Work)) -> bool {
        let mut inside = self.inside();
        let Some(one) = inside.all.iter_mut().find(|one| one.number == number) else {
            return false;
        };
        change(one);
        drop(inside);
        self.changes.tell(Change::Works);
        true
    }

    pub fn step(&self, number: u64, step: &'static str) -> bool {
        self.change(number, |one| one.step = Some(step))
    }

    /// 後の操作に替わっていないか。
    pub fn is_wanted(&self, number: u64) -> bool {
        self.inside().all.iter().any(|one| one.number == number)
    }

    pub fn end(&self, number: u64, end: Result<Value, String>) {
        self.change(number, |one| {
            one.step = None;
            match end {
                Ok(result) => (one.state, one.result) = ("done", Some(result)),
                Err(why) => (one.state, one.why) = ("failed", Some(why)),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同じ仕事は重ねない。凍結と解除は、後のものだけが残り、替わられたものは、もう何も書けない
    #[test]
    fn only_the_last_of_freezing_and_thawing_is_shown() {
        let works = Works::new(Changes::default());
        let first = works.begin(Kind::Freeze, "r").unwrap();
        assert_eq!(works.begin(Kind::Freeze, "r"), None);
        let look = works.begin(Kind::Look, "r").unwrap();
        works.begin(Kind::Freeze, "other").unwrap();
        let mut thaw = works.begin(Kind::Thaw, "r").unwrap();
        assert!(!works.is_wanted(first) && !works.step(first, "banning"));
        // 解除は、続けて押しても、後のものに替わる
        let before = std::mem::replace(&mut thaw, works.begin(Kind::Thaw, "r").unwrap());
        assert!(!works.is_wanted(before) && works.is_wanted(thaw));
        works.end(first, Ok(Value::Null));
        works.end(thaw, Err("だめ".into()));
        assert!(works.is_wanted(look));
        let all = works.all();
        let states: Vec<_> = all.iter().map(|one| (one.kind, one.state)).collect();
        let running = "running";
        assert_eq!(
            states,
            [
                (Kind::Thaw, "failed"),
                (Kind::Freeze, running),
                (Kind::Look, running)
            ]
        );
        // 終わった後は、もう一度始められる
        assert!(works.begin(Kind::Thaw, "r").is_some());
        for n in 0..KEPT * 2 {
            let one = works.begin(Kind::Push, &n.to_string()).unwrap();
            works.end(one, Ok(Value::Null));
        }
        // 古いものから消える。動いているものは残る
        let kinds: Vec<_> = works.all().iter().map(|one| one.kind).collect();
        assert!(kinds.len() <= KEPT + 3, "{}", kinds.len());
        assert!(kinds.contains(&Kind::Look) && kinds.contains(&Kind::Freeze));
    }
}
