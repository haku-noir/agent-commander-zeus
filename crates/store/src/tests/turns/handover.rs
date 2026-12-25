//! 送る前の確かめと、渡し直す材料（docs/DETAIL.md 8章「続き」「新しいSessionで続けるとき」）。

use super::*;
use crate::{Again, Before};

fn before(place: &Place, turn: u64, again: Again) -> Before {
    let reader = Reader::open(&place.root).unwrap();
    reader
        .before_sending(A, TurnNo(turn), "claude", again)
        .unwrap()
}

/// 渡す会話を、Turn、話した人、文の並びにする
fn told(before: &Before) -> Vec<(u64, bool, String)> {
    let talk = before.talk.as_ref().unwrap();
    let all = talk.turns.iter().flat_map(|turn| {
        let said = turn.said.iter();
        said.map(|said| (turn.no.0, said.by == Speaker::User, said.text.clone()))
    });
    all.collect()
}

fn unsure(writer: &mut Writer, resend: bool) {
    writer.restart(RestartKind::Normal).unwrap();
    let target = ResolveTarget::Turn(TurnNo(1));
    op(writer, A, Op::Resolve { target, resend });
}

/// 受領を確かめていないTurnは、利用者が「届いたものとする」と決めたら読まれたもの、送り直すと決めたら読まれて
/// いないものとして扱う
#[test]
fn what_the_user_decides_tells_whether_a_turn_was_read() {
    for resend in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        say(&mut writer, A, "一");
        send(&mut writer, A);
        unsure(&mut writer, resend);
        let before = before(&place, 2, Again::All);
        assert_eq!(before.talk.is_none(), resend);
        if !resend {
            assert_eq!(told(&before), [(1, true, "一".into())]);
        }
    }
}

/// 分けて保存した文章は、一つの返答に戻す。間に道具があれば、分ける
#[test]
fn an_answer_saved_in_pieces_is_one_answer() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let event = |kind: &str, text: Option<&str>| Event::Said {
        kind: kind.into(),
        text: text.map(Into::into),
        data: None,
    };
    for events in [
        vec![event("agent", Some("前"))],
        vec![event("agent", Some("半。")), event("tool_call", None)],
        vec![event("agent", Some("後半。"))],
    ] {
        let records = Records {
            events,
            ..Records::default()
        };
        writer.record(A, TurnNo(1), &records).unwrap();
    }
    let before = before(&place, 2, Again::All);
    let agent = |text: &str| (1, false, text.to_string());
    assert_eq!(
        told(&before),
        [(1, true, "始めて".into()), agent("前半。"), agent("後半。")]
    );
    let turn = &before.talk.unwrap().turns[0];
    assert_eq!((turn.tools, turn.began.is_some()), (1, true));
}
