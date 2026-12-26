//! 画面の「くわしく」が読むもの、答えた時刻、題を直すときの照合。

use super::*;
use crate::{ChangeError, GivenItem, How, Operation, Reader, ThreadChange};

fn row(place: &Place) -> crate::ThreadRow {
    let reader = Reader::open(&place.root).unwrap();
    reader.thread_row(A).unwrap().unwrap()
}

#[test]
fn what_was_given_to_an_answer_is_read_in_order() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    answering(&mut writer, A);
    let omitted = GivenItem {
        section: Some("talk".into()),
        reason: Some("limit".into()),
        count: 4,
        ..GivenItem::new(How::Omitted)
    };
    let usage = Usage {
        provider: "claude".into(),
        input: Some(10),
        output: Some(0),
        ..Usage::default()
    };
    let records = Records {
        given: vec![GivenItem::from_acz("添えた文".into()), omitted],
        files: vec!["b.rs".into(), "a.rs".into()],
        usage: vec![usage],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();

    let reader = Reader::open(&place.root).unwrap();
    let found = reader.turn_detail(A, 1).unwrap().unwrap();
    let [first, second] = &found.items[..] else {
        panic!("{found:?}");
    };
    assert_eq!(
        (first.how.as_str(), first.text.as_deref(), first.count),
        ("given", Some("添えた文"), 1)
    );
    assert_eq!(
        (second.how.as_str(), second.reason.as_deref(), second.count),
        ("omitted", Some("limit"), 4)
    );
    assert_eq!(found.files, ["a.rs", "b.rs"]);
    // 知らされなかった項目は、0にしない
    let used = &found.usage[0];
    assert_eq!(
        (used.input, used.cached, used.output),
        (Some(10), None, Some(0))
    );
    assert_eq!(reader.turn_detail(A, 2).unwrap(), None);
    assert_eq!(reader.turn_detail(ThreadId(999), 1).unwrap(), None);
}

/// 「まだ読んでいない返事」の印は、送った応答が終わったときだけ進む
#[test]
fn the_time_of_the_last_answer_moves_only_when_an_answer_ends() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert_eq!(row(&place).answered_at, None);
    // 送らずに取り下げたものは、返事ではない
    say(&mut writer, A, "取り下げる");
    let input = place.one("SELECT id FROM turn_inputs");
    let input = InputId(number(input.parse().unwrap()));
    let by = Withdrawer::User;
    op(&mut writer, A, Op::Withdraw { input, by });
    assert_eq!(row(&place).answered_at, None);

    say(&mut writer, A, "一");
    let token = answering(&mut writer, A);
    assert_eq!(row(&place).answered_at, None, "応答している間");
    complete(&mut writer, A, token);
    let first = row(&place).answered_at;
    let ended = place.one("SELECT ended_at FROM turns WHERE state = 'completed'");
    assert_eq!(first, Some(ended));

    // 利用者が「届いたものとする」と決めた応答も、返事ではない
    say(&mut writer, A, "二");
    send(&mut writer, A);
    restart(&mut writer);
    let target = ResolveTarget::Turn(TurnNo(3));
    let resend = false;
    op(&mut writer, A, Op::Resolve { target, resend });
    assert_eq!(row(&place).answered_at, first);
}

/// 題は、見ていた更新番号と世代が合うときだけ書き換える。消した文を書き戻さない
#[test]
fn a_title_is_rewritten_only_from_what_was_seen() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let form = writer.generation().unwrap();
    let rev = row(&place).rev;
    let change = |writer: &mut Writer, number: u128, seen: (i64, Ulid), title: &str| {
        static INPUT: serde_json::Value = serde_json::Value::Null;
        let operation = Operation {
            id: Ulid::from_number(number),
            name: "change",
            caller: "acz:browser/1",
            input: &INPUT,
        };
        let change = ThreadChange {
            seen: Some(seen),
            title: Some(title.into()),
            ..ThreadChange::default()
        };
        writer.change_thread(&operation, A, &change)
    };
    for seen in [(rev + 1, form), (rev, Ulid::from_number(1))] {
        let refused = change(&mut writer, 700, seen, "違う");
        assert!(matches!(refused, Err(ChangeError::Stale)), "{refused:?}");
    }
    assert_eq!(row(&place).title, None);
    change(&mut writer, 701, (rev, form), "題").unwrap();
    assert_eq!(row(&place).title.as_deref(), Some("題"));
    // 送り直しは、番号が進んだ後でも、前の結果を返す
    let again = change(&mut writer, 701, (rev, form), "題").unwrap();
    assert!(matches!(again, crate::Applied::Again(_)));
}
