//! 相手が控えから戻った後に、送った操作が残っているかを確かめる（docs/DETAIL.md 11章「`resync` を受けたとき」の4）。
//!
//! - 位置を先に取ってから確かめ、全部を確かめ終えたときだけ、印と位置を一度に残す。途中で落ちても、取れないものがあっても、
//!   初めからやり直す。
//! - 消えていたものは `missing` にして、利用者に示すだけ。自動では送り直さない。
//! - 担当の登録は、送り直しても別の担当になるので、使っている会話を示す。

use std::collections::{BTreeMap, BTreeSet};

use acz_store::{Notice, Object, SentDecision, Ulid};
use serde_json::{Value, json};

use super::super::outside::HUMAN;
use super::super::peers::{Failed, Product, Reply};
use super::super::reread::{is_refused, pages};
use super::{AT_ONCE, Feed, INDEX, PAGES, Round};
use crate::desk::changes::{Change, thread};

/// 取れなかった。中身があれば、相手に断られたか、呼べなかった
type Unread = Option<Failed>;

fn is_gone(failed: &Failed) -> bool {
    is_refused(failed, "not_found") || is_refused(failed, "lost")
}

fn ops<'a>(all: &'a [Value], of: impl Fn(&'a Value) -> Vec<&'a Value>) -> BTreeSet<String> {
    let all = all.iter().flat_map(of);
    all.filter_map(|op| op.as_str().map(str::to_owned))
        .collect()
}

impl Feed {
    /// 送った操作が、相手に残っているかを確かめる。控えから戻っていなければ、尋ねるのは一度だけ
    pub fn sent(&mut self) -> Round {
        if !self.is_on("changes") {
            return Round::Off;
        }
        let name = self.product.name();
        let (Some(by), Ok(Some(user))) = (self.automation(), self.reader.acting_user(name)) else {
            return Round::Off;
        };
        let Ok(before) = self.reader.sent_position(name) else {
            return Round::Again;
        };
        let index = |words: &[&str]| self.call(words, Some(&by), INDEX);
        if let Some(before) = &before {
            match index(&["changes", "--after", before, "--limit", "1"]) {
                Ok(_) => return Round::Done,
                Err(failed) if is_refused(&failed, "resync") => {}
                Err(_) => return Round::Again,
            }
        }
        let Ok((_, position)) = pages(self.product, &index, None, None) else {
            return Round::Again;
        };
        // 初めて位置を取るなら、まだ何も失っていない
        let found = before.map_or(Ok((vec![], vec![])), |_| self.find_lost(&user));
        let Ok((lost, mut notices)) = found else {
            return Round::Again;
        };
        if !lost.is_empty() {
            notices.push(Notice {
                kind: "decisions_lost".into(),
                thread: None,
                body: json!({ "product": name, "count": lost.len() }),
                once: Some(format!("decisions_lost:{name}:{position}")),
            });
        }
        match self.save(|writer| writer.sent_checked(name, &position, &lost, &notices)) {
            Err(over) => return over,
            Ok(None) => return Round::Again,
            Ok(Some(())) => {}
        }
        if !notices.is_empty() {
            self.talks.changes.tell(Change::Decisions);
            self.talks.changes.tell(Change::Notices);
        }
        Round::Done
    }

    /// 消えていた操作と、消えていた担当の知らせ
    fn find_lost(&self, user: &str) -> Result<(Vec<Ulid>, Vec<Notice>), Unread> {
        let human = |words: &[&str]| self.call(words, Some(user), HUMAN);
        let all = self.reader.sent_decisions(self.product.name());
        let all = all.map_err(|_| None)?;
        let (reviews, rest): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|one| one.record.is_some());
        let mut lost = vec![];
        if !reviews.is_empty() {
            // 代理の記録を確かめたことは、履歴に出ない。また番として並んでいれば、消えている
            let reply = human(&["inbox"]).map_err(Some)?;
            let items = reply.data["items"].as_array().ok_or(None)?;
            if reply.more["limited"].as_u64() != Some(0) {
                return Err(None);
            }
            let again = ops(items, |item| vec![&item["record"]]);
            let gone =
                |one: &SentDecision| one.record.as_ref().is_some_and(|one| again.contains(one));
            lost.extend(reviews.iter().filter(|one| gone(one)).map(|one| one.op));
        }
        let mut of: BTreeMap<&str, Vec<Ulid>> = BTreeMap::new();
        for one in &rest {
            of.entry(&one.reference).or_default().push(one.op);
        }
        for (reference, sent) in of {
            let kept = self.kept(reference, &human)?;
            lost.extend(
                sent.into_iter()
                    .filter(|op| !kept.contains(&op.to_string())),
            );
        }
        let notices = match self.product {
            Product::Wmh => self.lost_actors(&human)?,
            Product::Kbp => vec![],
        };
        Ok((lost, notices))
    }

    /// 対象の履歴にある操作ID。対象がなければ、空
    fn kept(
        &self,
        reference: &str,
        ask: &dyn Fn(&[&str]) -> Result<Reply, Failed>,
    ) -> Result<BTreeSet<String>, Unread> {
        if self.product == Product::Kbp {
            let reply = match ask(&["proposal", "show", reference]) {
                Err(failed) if is_gone(&failed) => return Ok(BTreeSet::new()),
                reply => reply.map_err(Some)?,
            };
            let all = reply.data["decisions"].as_array().ok_or(None)?;
            return Ok(ops(all, |one| vec![&one["op"], &one["withdrawn"]["op"]]));
        }
        // 画面が見せた参照には、版が付いている。履歴は、版ごとには分かれていない
        let reference = Object::of(reference).base;
        let (mut kept, mut after) = (BTreeSet::new(), None::<String>);
        for _ in 0..PAGES {
            let mut words = vec!["history", &reference, "--limit", self.product.page()];
            words.extend(after.iter().flat_map(|after| ["--after", after]));
            let reply = match ask(&words) {
                Err(failed) if is_gone(&failed) => return Ok(BTreeSet::new()),
                reply => reply.map_err(Some)?,
            };
            let events = reply.data["events"].as_array().ok_or(None)?;
            kept.extend(ops(events, |event| vec![&event["op"]]));
            match (reply.more["limited"].as_u64(), reply.more["next"].as_str()) {
                (Some(0), _) => return Ok(kept),
                (Some(_), Some(next)) => after = Some(next.into()),
                _ => return Err(None),
            }
        }
        Err(None)
    }

    /// 会話が使っている担当のうち、WMHから消えたもの。同じ操作IDで登録し直しても、別の担当になる
    fn lost_actors(
        &self,
        ask: &dyn Fn(&[&str]) -> Result<Reply, Failed>,
    ) -> Result<Vec<Notice>, Unread> {
        let seats = self.reader.seated_actors().map_err(|_| None)?;
        let seats: Vec<(&String, &str)> =
            seats.iter().map(|(who, one)| (who, &*one.actor)).collect();
        let mut notices = vec![];
        for some in seats.chunks(AT_ONCE) {
            let words: Vec<&str> = ["show"]
                .into_iter()
                .chain(some.iter().map(|one| one.1))
                .collect();
            let reply = ask(&words).map_err(Some)?;
            let items = reply.data["items"].as_array().ok_or(None)?;
            if items.len() != some.len() {
                return Err(None);
            }
            for ((who, actor), item) in some.iter().zip(items) {
                match item["status"].as_str() {
                    Some("ok") => {}
                    Some("not_found" | "lost") => {
                        let Ok(id) = who.parse::<Ulid>() else {
                            continue;
                        };
                        let who = acz_rules::ThreadId(id.number());
                        notices.push(Notice {
                            kind: "actor_lost".into(),
                            thread: Some(who),
                            body: json!({ "actor": actor }),
                            once: Some(format!("actor_lost:{actor}:{}", thread(who))),
                        });
                    }
                    _ => return Err(None),
                }
            }
        }
        Ok(notices)
    }
}
