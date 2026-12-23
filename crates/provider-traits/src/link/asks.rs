//! 許可の問い合わせの台帳。届いた問い合わせには、必ず一度だけ答える。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{AskId, Permission, Token, Verdict};

/// 届いた問い合わせ。`D` は、プロバイダへの答え方。
pub struct Question<D> {
    pub id: AskId,
    pub of: Option<Token>,
    /// 道具の呼び出しの番号。分からなければ空。
    pub call_id: String,
    pub tool: String,
    pub input: Value,
    /// 応答が終わった後も続く、背景の作業からのもの。
    pub background: bool,
    pub door: D,
}

pub enum Asked<D> {
    /// 新しい問い合わせ。答えを求める。
    New,
    /// 答えを待っている問い合わせと同じもの。一度の答えを、両方に返す。
    Joined,
    /// もう答えた問い合わせと同じもの。同じ答えを返す。
    Same(D, Verdict),
}

struct Waiting<D> {
    question: Question<D>,
    until: Instant,
    more: Vec<D>,
}

/// 答えないまま要らなくなった問い合わせ。
pub struct Dropped<D> {
    pub id: AskId,
    pub doors: Vec<D>,
}

impl<D> From<Waiting<D>> for Dropped<D> {
    fn from(waiting: Waiting<D>) -> Self {
        let mut doors = vec![waiting.question.door];
        doors.extend(waiting.more);
        Self {
            id: waiting.question.id,
            doors,
        }
    }
}

pub struct Asks<D> {
    /// 答えを待つ上限。
    limit: Duration,
    waiting: Vec<Waiting<D>>,
    /// 答えた呼び出しの、道具、中身、答え。答えないまま取り消されたものは、答えが `None`。
    said: HashMap<String, (String, Value, Option<Verdict>)>,
}

impl<D> Asks<D> {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            waiting: Vec::new(),
            said: HashMap::new(),
        }
    }

    /// 同じとみなすのは、呼び出しの番号、道具、中身の全部が同じときだけ。
    pub fn ask(&mut self, question: Question<D>, now: Instant) -> Asked<D> {
        if !question.call_id.is_empty() {
            let same =
                |tool: &str, input: &Value| *tool == question.tool && *input == question.input;
            if let Some((tool, input, Some(verdict))) = self.said.get(&question.call_id)
                && same(tool, input)
            {
                return Asked::Same(question.door, verdict.clone());
            }
            let known = self.waiting.iter_mut().find(|w| {
                w.question.call_id == question.call_id && same(&w.question.tool, &w.question.input)
            });
            if let Some(known) = known {
                known.more.push(question.door);
                return Asked::Joined;
            }
        }
        self.waiting.push(Waiting {
            question,
            until: now + self.limit,
            more: Vec::new(),
        });
        Asked::New
    }

    /// 答える。待っていなければ `None`。
    pub fn answer(&mut self, id: &AskId, verdict: &Verdict) -> Option<Vec<D>> {
        let at = self.waiting.iter().position(|w| w.question.id == *id)?;
        let waiting = self.waiting.remove(at);
        self.remember(&waiting.question, Some(verdict.clone()));
        Some(Dropped::from(waiting).doors)
    }

    fn remember(&mut self, question: &Question<D>, verdict: Option<Verdict>) {
        if !question.call_id.is_empty() {
            let said = (question.tool.clone(), question.input.clone(), verdict);
            self.said.insert(question.call_id.clone(), said);
        }
    }

    /// 尋ねずに拒否する。同じ呼び出しに前に許可していても、拒否として覚え直す。
    pub fn refuse(&mut self, question: Question<D>, verdict: &Verdict) -> D {
        self.remember(&question, Some(verdict.clone()));
        question.door
    }

    /// 条件に合うものに、拒否で答える。
    pub fn refuse_where(
        &mut self,
        gone: impl Fn(&Question<D>) -> bool,
        verdict: &Verdict,
    ) -> Vec<Dropped<D>> {
        self.take_where(gone, Some(verdict))
    }

    /// 条件に合うものを、答えないまま外す。プロバイダが取り消したときに使う。
    pub fn drop_where(&mut self, gone: impl Fn(&Question<D>) -> bool) -> Vec<Dropped<D>> {
        self.take_where(gone, None)
    }

    fn take_where(
        &mut self,
        gone: impl Fn(&Question<D>) -> bool,
        verdict: Option<&Verdict>,
    ) -> Vec<Dropped<D>> {
        let taken: Vec<Waiting<D>> = self.waiting.extract_if(.., |w| gone(&w.question)).collect();
        for waiting in &taken {
            self.remember(&waiting.question, verdict.cloned());
        }
        taken.into_iter().map(Dropped::from).collect()
    }

    /// 待つ上限を過ぎたもの。拒否として覚える。
    pub fn expire(&mut self, now: Instant, verdict: &Verdict) -> Vec<Dropped<D>> {
        let late: Vec<AskId> = self
            .waiting
            .iter()
            .filter(|w| w.until <= now)
            .map(|w| w.question.id.clone())
            .collect();
        late.into_iter()
            .filter_map(|id| {
                let doors = self.answer(&id, verdict)?;
                Some(Dropped { id, doors })
            })
            .collect()
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.waiting.iter().map(|w| w.until).min()
    }

    /// 結果が届いた道具に、許可を出していたか。結果は一度だけ来るので、覚えたことを消す。
    pub fn settle(&mut self, call_id: &str) -> Permission {
        match self.said.remove(call_id) {
            Some((_, _, Some(Verdict::Allow))) => Permission::Allowed,
            Some((_, _, Some(Verdict::Deny { .. }))) => Permission::Denied,
            Some((_, _, None)) => Permission::Unanswered,
            None if self.waiting.iter().any(|w| w.question.call_id == call_id) => {
                Permission::Unanswered
            }
            None => Permission::NeverAsked,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    fn question(id: &str, call: &str, command: &str) -> Question<String> {
        Question {
            id: AskId(id.into()),
            of: None,
            call_id: call.into(),
            tool: "Bash".into(),
            input: json!({ "command": command }),
            background: false,
            door: id.into(),
        }
    }

    #[test]
    fn only_the_very_same_call_gets_the_same_answer() {
        let now = Instant::now();
        let mut asks = Asks::new(LIMIT);
        assert!(matches!(
            asks.ask(question("a", "t1", "ls"), now),
            Asked::New
        ));
        // 答える前に来た同じ問い合わせには、一度の答えを両方に返す。
        assert!(matches!(
            asks.ask(question("b", "t1", "ls"), now),
            Asked::Joined
        ));
        let doors = asks.answer(&AskId("a".into()), &Verdict::Allow).unwrap();
        assert_eq!(doors, ["a", "b"]);
        assert!(asks.answer(&AskId("a".into()), &Verdict::Allow).is_none());
        assert!(matches!(
            asks.ask(question("c", "t1", "ls"), now),
            Asked::Same(door, Verdict::Allow) if door == "c"
        ));
        // 中身か番号が違えば、改めて尋ねる。番号のないものは、いつも尋ねる。
        for (id, call, command) in [
            ("d", "t1", "rm a"),
            ("e", "t2", "ls"),
            ("f", "", "ls"),
            ("g", "", "ls"),
        ] {
            assert!(matches!(
                asks.ask(question(id, call, command), now),
                Asked::New
            ));
        }
    }

    #[test]
    fn a_question_nobody_answers_is_denied_in_time() {
        let now = Instant::now();
        let mut asks = Asks::new(LIMIT);
        asks.ask(question("a", "t1", "ls"), now);
        assert_eq!(asks.next_deadline(), Some(now + LIMIT));
        let deny = Verdict::Deny { reason: "x".into() };
        assert!(asks.expire(now + LIMIT / 2, &deny).is_empty());
        let late = asks.expire(now + LIMIT, &deny);
        assert_eq!((late.len(), &late[0].doors), (1, &vec!["a".to_string()]));
        assert_eq!(asks.next_deadline(), None);
        assert!(asks.answer(&AskId("a".into()), &Verdict::Allow).is_none());
        // 後から来た同じ問い合わせも、拒否する。
        assert!(matches!(
            asks.ask(question("b", "t1", "ls"), now + LIMIT),
            Asked::Same(_, Verdict::Deny { .. })
        ));
    }

    #[test]
    fn a_refusal_replaces_an_earlier_yes_and_a_withdrawal_is_not_an_answer() {
        let now = Instant::now();
        let mut asks = Asks::new(LIMIT);
        let deny = Verdict::Deny { reason: "x".into() };
        asks.ask(question("a", "t1", "ls"), now);
        asks.answer(&AskId("a".into()), &Verdict::Allow);
        // 前に許可した呼び出しでも、許可では返さない。
        assert_eq!(asks.refuse(question("b", "t1", "ls"), &deny), "b");
        assert_eq!(asks.settle("t1"), Permission::Denied);

        for call in ["t2", "t3"] {
            asks.ask(question(call, call, "ls"), now);
        }
        assert_eq!(asks.refuse_where(|q| q.call_id == "t2", &deny).len(), 1);
        assert_eq!(asks.drop_where(|_| true).len(), 1);
        assert_eq!(asks.settle("t2"), Permission::Denied);
        // 取り消された後の、同じ呼び出しの問い合わせは、改めて尋ねる。
        assert!(matches!(
            asks.ask(question("c", "t3", "ls"), now),
            Asked::New
        ));
        asks.drop_where(|_| true);
        assert_eq!(asks.settle("t3"), Permission::Unanswered);
    }

    #[test]
    fn a_result_says_what_was_answered() {
        let now = Instant::now();
        let mut asks = Asks::new(LIMIT);
        for call in ["yes", "no", "open"] {
            asks.ask(question(call, call, "ls"), now);
        }
        asks.answer(&AskId("yes".into()), &Verdict::Allow);
        asks.answer(&AskId("no".into()), &Verdict::Deny { reason: "x".into() });
        assert_eq!(asks.settle("yes"), Permission::Allowed);
        assert_eq!(asks.settle("no"), Permission::Denied);
        assert_eq!(asks.settle("open"), Permission::Unanswered);
        assert_eq!(asks.settle("other"), Permission::NeverAsked);
    }
}
