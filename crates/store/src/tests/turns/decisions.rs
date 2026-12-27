//! 利用者の判断を送る操作（docs/DETAIL.md 11章「画面からの操作」）。

use super::*;
use crate::{DecideError, Decided, NewDecision, Operation};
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
    let done = Decided::Done(json!([]));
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

    // 相手が控えから戻ったら、待ちの判断をやめ、決め直せるようにする。送っている間だったものの答えは残す
    decide(&mut writer, 6, Q).unwrap();
    assert_eq!(writer.decisions_restored("kbp").unwrap(), 0);
    assert_eq!(writer.decisions_restored("wmh").unwrap(), 2);
    assert_eq!(
        (place.one(ROWS), place.one(TOLD)),
        ("conflict missing refused missing".into(), "3".into())
    );
    assert!(
        Reader::open(&place.root)
            .unwrap()
            .to_decide("wmh")
            .unwrap()
            .is_empty()
    );
    decide(&mut writer, 7, Q).unwrap();
    assert!(writer.decided(op(6), &done, false).unwrap());
    assert_eq!(place.one(ROWS), "conflict missing refused done pending");
}
