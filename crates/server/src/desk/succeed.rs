//! 担当を続ける、替える（7章）。画面と、起動した会話の、どちらから頼まれても、同じ順で行う。
//!
//! 1. 下読み。断るなら、前の会話を止める前に断る。失われるものと残るものがあれば、示して、承知を求める。
//! 2. 前の会話を止め、CLIを閉じ、会話の持ち主がいなくなるのを待つ。
//! 3. 持ち主がいない間に、一つの保存で移す。
//!
//! 途中で落ちるか、間に合わなくても、前の会話が止まっているだけ。同じ操作IDで、続きから行える。

use std::time::{Duration, Instant};

use acz_rules::{Chooser, Stopper, ThreadId};
use acz_runner::{Kept, Request, Runner};
use acz_store::{
    ChangeError, Inherited, LeftBehind, Operation, Rehearsal, Source as _, Succeeding,
    SystemSource, Ulid, Writer,
};
use serde_json::json;

use super::Desk;
use super::changes::thread;
use super::http::Refused;
use super::letters::notice;
use super::screens::Done;
use super::talks::settled;

/// 前の会話のCLIが終わるのを待つ上限。`acz` が返事を待つ40秒より、短くする。
const WAIT: Duration = Duration::from_secs(25);

/// 済ませた結果。
pub(super) struct Succeeded {
    pub done: Done,
    /// 新しい会話。
    pub new: ThreadId,
    /// 前の会話に残した、まだ送っていない利用者の入力の数。
    pub inputs: u64,
}

fn new_id() -> Result<Ulid, Refused> {
    let mut source = SystemSource;
    let random = source.random().map_err(|_| Refused::internal())?;
    let random = random.iter().fold(0, |n, byte| n << 8 | u128::from(*byte));
    let at = u128::from(source.now_ms()) << 80;
    Ok(Ulid::from_number(at | random))
}

/// 先に知らせて、承知を求めること。なければ `None`
fn to_accept(
    left: LeftBehind,
    keep: bool,
    kept: Option<Kept>,
) -> Option<(String, serde_json::Value)> {
    // 担当の交代でだけ知らせる（6章）。続けるときは、同じ担当が、写した現在地で続きを行う
    let unrecorded = if keep { 0 } else { left.unrecorded };
    let background = background_words(kept);
    let detail = json!({
        "inputs": left.inputs, "unrecorded": unrecorded, "background": background.is_some(),
    });
    let inputs = left_words(left.inputs);
    let unrecorded = (unrecorded > 0).then(|| {
        format!("現在地に、記録先のない「決まったこと」が{unrecorded}件ある（新しい会話の現在地にも写す）")
    });
    let all: Vec<String> = [inputs, unrecorded, background]
        .into_iter()
        .flatten()
        .collect();
    (!all.is_empty()).then(|| (all.join("。"), detail))
}

/// CLIを閉じると失われる、裏の処理のこと。
pub(super) fn background_words(kept: Option<Kept>) -> Option<String> {
    match kept? {
        Kept::Working(count) => Some(format!("裏の処理（{count}件）が失われる")),
        Kept::Booked => Some("後で始める予約が失われる".into()),
        Kept::Unknown => Some("裏の処理が残っているかもしれず、あれば失われる".into()),
    }
}

/// 残した利用者の入力のこと。
pub(super) fn left_words(inputs: u64) -> Option<String> {
    (inputs > 0).then(|| {
        format!(
            "まだ送っていない利用者の入力が{inputs}件あり、前の会話に残る。新しい会話には届かない"
        )
    })
}

impl Desk {
    pub(super) fn succeed(
        &self,
        operation: &Operation<'_>,
        ask: &Succeeding<'_>,
        accept: bool,
    ) -> Result<Succeeded, Refused> {
        let from = ask.from;
        let left = match self.save(|writer| writer.rehearse_succession(operation, ask))? {
            Rehearsal::Again(items) => {
                return self.succeeded(from, acz_store::Applied::Again(items).into());
            }
            Rehearsal::Fine(left) => left,
        };
        let links = self.talks.ask(Runner::links).unwrap_or_default();
        let kept = links.get(&from).and_then(|link| link.kept());
        if !accept && let Some((say, detail)) = to_accept(left, ask.keep, kept) {
            let say = format!("{say}。承知なら `accept` を付けて、もう一度行う");
            return Err(Refused::needs(&["accept"], say).with(detail));
        }
        let stopper = match ask.by {
            Chooser::User => Stopper::User,
            Chooser::Agent(me) => Stopper::Thread(me),
        };
        let unfinished = "前の会話を止めたが、CLIがまだ終わっていない。担当は、まだ移していない";
        let done = self.stop_then_alone(operation, from, stopper, unfinished, |writer| {
            writer.succeed(operation, ask)
        })?;
        self.succeeded(from, done.into())
    }

    /// 会話を止め、CLIが終わるのを待ち、持ち主がいない間に `work` の保存をする。待ち切れなければ `unfinished` の
    /// わけで `unavailable` にする。止まったままになるだけなので、同じ操作IDで、続きから行える
    pub(super) fn stop_then_alone<T>(
        &self,
        operation: &Operation<'_>,
        who: ThreadId,
        by: Stopper,
        unfinished: &str,
        work: impl Fn(&mut Writer) -> Result<T, ChangeError>,
    ) -> Result<T, Refused> {
        // 送り直されたら、もう一度止める。止めるだけなので、何度行ってもよい
        let request = Request {
            id: new_id()?,
            name: "stop".into(),
            caller: operation.caller.into(),
            input: json!({ "thread": thread(who), "for": operation.id.to_string() }),
        };
        settled(self.talks.ask(|runner| runner.stop(who, by, request)))?;
        self.changes.thread(who);
        let end = Instant::now() + WAIT;
        loop {
            self.talks.ask(|runner| {
                runner.let_go(who);
                runner.still_going(&[who], Duration::from_millis(500))
            });
            let done = self.talks.ask(|runner| runner.save_alone(who, &work));
            match done {
                Some(Ok(Some(done))) => return Ok(done?),
                Some(Ok(None)) if Instant::now() < end => {}
                Some(Ok(None)) => return Err(Refused::unavailable_because(unfinished)),
                Some(Err(_)) | None => return Err(Refused::unavailable()),
            }
        }
    }

    fn succeeded(&self, from: ThreadId, done: Done) -> Result<Succeeded, Refused> {
        let first = done.items.first();
        let new = first.and_then(|item| item.reference.strip_prefix("acz:thread/"));
        let new: Ulid = new
            .and_then(|id| id.parse().ok())
            .ok_or_else(Refused::internal)?;
        let new = ThreadId(new.number());
        self.changes.thread(from);
        self.chosen(new);
        let left = self.read(|reader| reader.left_behind(from))?;
        Ok(Succeeded {
            done,
            new,
            inputs: left.inputs,
        })
    }
}

/// 続きをする会話に、初めに一度だけ添える文。引き継いだものは、番号と相手だけを示し、本文は入れない。`readable` は、
/// 前の会話を、今のプロバイダで読めるか。読めないことは、言わない。
pub(super) fn words(from: &Inherited, readable: bool) -> String {
    let mut lines = vec![
        "この会話は、別の会話の続きをする。前の会話の中身は渡していない。渡したのは、書いてあれば現在地と、次に挙げる\
         ものだけ。"
            .to_string(),
    ];
    if readable {
        let id = from.from;
        lines.push(format!(
            "前の会話は acz:thread/{id}。要るところだけ、`acz thread read acz:thread/{id}` で読む。"
        ));
    }
    if !from.messages.is_empty() {
        lines.push("引き継いだ、終わっていないもの：".into());
    }
    for one in &from.messages {
        let kind = if one.kind == "question" {
            "質問"
        } else {
            "依頼"
        };
        let (id, other) = (one.message, one.other);
        let role = match (one.received, one.mine) {
            (true, true) => format!("受けた。まだ返していない。`acz reply {id} --as …` で返す"),
            (true, false) => "受けた。こちらから質問を返して、答えを待っている".into(),
            (false, true) => {
                format!("送った。相手から質問が返っている。`acz reply {id} --as answer` で答える")
            }
            (false, false) => "送った。返事を待っている".into(),
        };
        lines.push(format!("- {kind} {id}（{role}。相手：acz:thread/{other}）"));
    }
    if let Some(turn) = from.cut {
        lines.push(format!(
            "前の会話の最後の応答（Turn {}）は、途中で終わっている。行っていた操作は、済んだか分からない。",
            turn.0
        ));
    }
    if !from.reading.is_empty() {
        lines.push(
            "その応答が読んでいたもの（使われていないかもしれない。もう一度は届かない）：".into(),
        );
    }
    for one in &from.reading {
        let kind = match one.kind.as_str() {
            "reply" => "返信。返した先は",
            "notice" => "連絡",
            _ => "知らせ",
        };
        let other = one
            .other
            .map(|other| format!("（相手：acz:thread/{other}）"));
        let other = other.unwrap_or_default();
        lines.push(format!("- {kind} {}{other}", one.about));
    }
    if from.asks > 0 {
        let count = from.asks;
        lines.push(format!("前の会話が利用者に尋ねて、答えを待っていることが{count}件ある。答えは、この会話に届く。"));
    }
    if from.dropped > 0 {
        let count = from.dropped;
        lines.push(format!(
            "前の会話が最後に尋ねた{count}件は、止めたので取り下げた。必要なら、もう一度尋ねる。"
        ));
    }
    notice(&lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use acz_rules::TurnNo;
    use acz_store::{CutReading, HandedOver};

    use super::*;

    #[test]
    fn what_is_lost_or_left_is_told_before_anything_stops() {
        let left = |inputs, unrecorded| LeftBehind { inputs, unrecorded };
        assert_eq!(to_accept(left(0, 0), false, None), None);
        assert_eq!(
            to_accept(left(0, 3), true, None),
            None,
            "続けるときは、同じ担当が持つ"
        );
        let (say, detail) = to_accept(left(2, 3), false, Some(Kept::Unknown)).unwrap();
        for part in ["利用者の入力が2件", "3件", "裏の処理"] {
            assert!(say.contains(part), "{say}");
        }
        assert_eq!(
            detail,
            json!({ "inputs": 2, "unrecorded": 3, "background": true })
        );
    }

    /// 前の会話を読めないときは、番号を出さず、読めないことも言わない
    #[test]
    fn the_former_talk_is_named_only_if_it_can_be_read() {
        let id = Ulid::from_number;
        let from = Inherited {
            from: id(7),
            messages: vec![HandedOver {
                message: id(8),
                kind: "request".into(),
                received: true,
                mine: true,
                other: id(9),
            }],
            asks: 1,
            dropped: 2,
            cut: Some(TurnNo(5)),
            reading: vec![CutReading {
                kind: "reply".into(),
                about: id(6).to_string(),
                other: Some(id(9)),
            }],
        };
        let (open, closed) = (words(&from, true), words(&from, false));
        assert!(open.contains(&id(7).to_string()) && !closed.contains(&id(7).to_string()));
        assert!(!closed.contains("読めない"));
        for words in [open, closed] {
            assert!(words.contains(&format!("acz reply {}", id(8))), "{words}");
            assert!(words.contains("Turn 5") && words.contains(&id(6).to_string()));
            assert!(words.contains("答えは、この会話に届く") && words.contains("取り下げた"));
        }
    }
}
