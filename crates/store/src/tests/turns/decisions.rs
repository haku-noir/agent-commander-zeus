//! 利用者の判断を送る操作（docs/DETAIL.md 11章「画面からの操作」）。

use super::*;
use crate::{AgainError, DecideError, Decided, NewDecision, Operation};
use serde_json::Value;

const Q: &str = "wmh:question/00000000000000000000000001";
const ROWS: &str = "SELECT group_concat(state, ' ') FROM (SELECT * FROM outbox ORDER BY op_id)";
const TOLD: &str = "SELECT count(*) FROM notifications WHERE kind = 'decision_not_made'";

fn new<'a>(reference: &'a str, input: &'a Value) -> NewDecision<'a> {
    NewDecision {
        product: "wmh",
        command: "question conclude",
        what: "question.conclude",
        reference,
        expect: Some(3),
        input,
        position: Some("g:7"),
    }
}

fn op(number: u128) -> Ulid {
    Ulid::from_number(number)
}

fn decide(writer: &mut Writer, number: u128, reference: &str) -> Result<(), DecideError> {
    let input = json!({ "choice": 1 });
    let asked = json!([reference]);
    let operation = Operation {
        id: op(number),
        name: "decide",
        caller: "利用者",
        input: &asked,
    };
    writer.decide(&operation, &new(reference, &input)).map(drop)
}

/// 結果の分からない判断がある対象には、重ねられない。断ったものは残らない。答えは一度だけ残り、後の答えで替わらない
#[test]
fn acz_29_one_unsettled_decision_for_one_object() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let none = decide(&mut writer, 1, Q);
    assert!(matches!(none, Err(DecideError::NoUser)), "{none:?}");
    place.raw(r#"INSERT INTO settings VALUES ('user_actor', '"wmh:actor/00000000000000000000000001"', 'x')"#);
    for _ in 0..2 {
        decide(&mut writer, 1, Q).unwrap();
    }
    for (number, reference) in [(2, Q.to_owned()), (3, format!("{Q}@2"))] {
        let again = decide(&mut writer, number, &reference);
        assert!(
            matches!(again, Err(DecideError::Unsettled(first)) if first == op(1)),
            "{again:?}"
        );
    }
    decide(&mut writer, 4, "wmh:question/00000000000000000000000002").unwrap();
    assert_eq!(place.one(ROWS), "pending pending");
    let reader = Reader::open(&place.root).unwrap();
    let waiting = reader.to_decide("wmh").unwrap();
    assert_eq!(
        (waiting.len(), waiting[0].expect, &waiting[0].input),
        (2, Some(3), &json!({ "choice": 1 }))
    );
    assert!(reader.to_decide("kbp").unwrap().is_empty());

    let conflict = Decided::Conflict {
        code: "conflict".into(),
        message: "わけ".into(),
    };
    assert!(writer.decided(op(1), &conflict, true).unwrap());
    let done = Decided::Done {
        items: json!([]),
        warnings: vec![],
    };
    assert!(!writer.decided(op(1), &done, true).unwrap());
    assert_eq!(
        (place.one(ROWS), place.one(TOLD)),
        ("conflict pending".into(), "1".into())
    );
    decide(&mut writer, 5, Q).unwrap();
    let refused = Decided::Refused {
        code: "blocked".into(),
        message: "わけ".into(),
    };
    writer.decided(op(5), &refused, false).unwrap();
    assert_eq!(place.one(TOLD), "1", "画面が見ているときは、知らせない");

    // 相手が控えから戻っていれば、分からないまま終え、決め直せるようにする
    decide(&mut writer, 6, Q).unwrap();
    let waiting = Reader::open(&place.root).unwrap().to_decide("wmh").unwrap();
    assert_eq!(waiting[1].position.as_deref(), Some("g:7"));
    assert!(writer.decided(op(6), &Decided::Restored, true).unwrap());
    assert_eq!(
        (place.one(ROWS), place.one(TOLD)),
        ("conflict pending refused missing".into(), "2".into())
    );
    decide(&mut writer, 7, Q).unwrap();
}

/// 相手から消えた判断は、終わったときの結果を残したまま `missing` にする。送り直すのも、送らないと決めるのも、利用者だけ。見ている
/// 更新番号が、下したときと違えば、送り直さない
#[test]
fn acz_29_a_lost_decision_is_sent_again_only_when_chosen() {
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw(r#"INSERT INTO settings VALUES ('user_actor', '"wmh:actor/00000000000000000000000001"', 'x')"#);
    let other = "wmh:question/00000000000000000000000002";
    let done = Decided::Done {
        items: json!([{ "ref": Q, "rev": 4 }]),
        warnings: vec![json!({ "code": "not_restored", "message": "戻さなかった" })],
    };
    for (number, reference) in [(1, Q), (2, other), (3, other)] {
        decide(&mut writer, number, reference).unwrap();
        writer.decided(op(number), &done, false).unwrap();
    }
    let reader = Reader::open(&place.root).unwrap();
    let sent: Vec<Ulid> = reader
        .sent_decisions("wmh")
        .unwrap()
        .iter()
        .map(|one| one.op)
        .collect();
    assert_eq!(sent, [op(1), op(2), op(3)]);
    assert_eq!(reader.sent_position("wmh").unwrap(), None);
    writer
        .sent_checked("wmh", "g:9", &[op(1), op(3)], &[])
        .unwrap();
    assert_eq!(reader.sent_position("wmh").unwrap().as_deref(), Some("g:9"));
    assert_eq!(place.one(ROWS), "missing done missing");
    let row = reader.decision(op(1)).unwrap().unwrap();
    assert_eq!(
        (row.code.as_deref(), row.items),
        (Some("lost"), Some(json!([{ "ref": Q, "rev": 4 }])))
    );
    assert!(
        reader.to_decide("wmh").unwrap().is_empty(),
        "自動では送らない"
    );

    let input = json!({});
    let asked = |number| Operation {
        id: op(number),
        name: "again",
        caller: "利用者",
        input: &input,
    };
    let changed = writer.decide_again(&asked(90), op(1), Some(4), Some("g:9"));
    assert!(matches!(changed, Err(AgainError::Changed)), "{changed:?}");
    let not = writer.decide_again(&asked(91), op(2), Some(3), None);
    assert!(matches!(not, Err(AgainError::NotMissing)), "{not:?}");
    // 消えた後に、同じ対象へ別の判断を下していて、結果が分からない
    decide(&mut writer, 4, Q).unwrap();
    writer.sent_checked("wmh", "g:9", &[op(4)], &[]).unwrap();
    assert_eq!(place.one(ROWS), "missing done missing pending");
    let first = writer.decide_again(&asked(92), op(1), Some(3), None);
    assert!(matches!(first, Err(AgainError::Decide(DecideError::Unsettled(one))) if one == op(4)));
    writer.decided(op(4), &done, false).unwrap();
    for _ in 0..2 {
        writer
            .decide_again(&asked(93), op(1), Some(3), Some("g:9"))
            .unwrap();
    }
    let waiting = reader.to_decide("wmh").unwrap();
    assert_eq!(
        (waiting[0].op, waiting[0].position.as_deref()),
        (op(1), Some("g:9")),
        "今の位置に替わる"
    );
    assert_eq!(waiting[0].input, json!({ "choice": 1 }));
    writer.drop_decision(&asked(94), op(3)).unwrap();
    assert_eq!(place.one(ROWS), "pending done abandoned done");
    let again = writer.decide_again(&asked(95), op(3), Some(3), None);
    assert!(matches!(again, Err(AgainError::NotMissing)));
}

/// これから作るものどうしは、待ち合わない。相手が戻った後は、作った対象の履歴で確かめる
#[test]
fn acz_29_what_is_made_new_is_not_one_target() {
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw(r#"INSERT INTO settings VALUES ('user_actor', '"wmh:actor/00000000000000000000000001"', 'x')"#);
    for number in [1, 2] {
        decide(&mut writer, number, "wmh:question").unwrap();
    }
    let done = |items| Decided::Done {
        items,
        warnings: vec![],
    };
    writer
        .decided(op(1), &done(json!([{ "ref": Q, "rev": 1 }])), false)
        .unwrap();
    writer.decided(op(2), &done(json!([])), false).unwrap();
    let sent = Reader::open(&place.root)
        .unwrap()
        .sent_decisions("wmh")
        .unwrap();
    let sent: Vec<_> = sent
        .iter()
        .map(|one| (one.op, one.reference.as_str()))
        .collect();
    assert_eq!(
        sent,
        [(op(1), Q)],
        "作った対象が分からないものは、確かめられない"
    );
}
