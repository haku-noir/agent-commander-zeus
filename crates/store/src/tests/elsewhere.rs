//! 3製品から消す操作の、製品ごとの様子（11章「秘密を消す」）。

use super::backup::take;
use super::redact::{SECRET, holding, wish};
use super::restore::{back, break_db};
use super::results::talk;
use super::*;
use crate::{SideState, StoreError, Ulid};

fn op(number: u128) -> Ulid {
    Ulid::from_number(number)
}

/// 製品と、様子
fn states(place: &Place, number: u128) -> String {
    let all = Reader::open(&place.root).unwrap().everywhere_of(op(number));
    let all = all.unwrap().unwrap().products;
    let all = all
        .iter()
        .map(|one| format!("{}:{}", one.product, one.state));
    all.collect::<Vec<_>>().join(" ")
}

const SIDES: [(&str, Option<u64>); 3] = [("acz", Some(1)), ("kbp", None), ("wmh", Some(3))];

/// 始めたことと、製品ごとの様子が残る。済んだものは、戻らない。同じ操作IDは、二度始めず、ほかのことにも使えない
#[test]
fn acz_46_each_product_keeps_its_own_state() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert!(writer.begin_everywhere(op(1), "わけ", &SIDES).unwrap());
    assert!(!writer.begin_everywhere(op(1), "別のわけ", &SIDES).unwrap());
    assert_eq!(
        states(&place, 1),
        "wmh:waiting kbp:waiting acz:waiting",
        "消す順"
    );
    writer
        .note_side(op(1), "wmh", SideState::Done, Some(&json!({ "count": 3 })))
        .unwrap();
    writer
        .note_side(op(1), "kbp", SideState::Unknown, None)
        .unwrap();
    let back = writer.note_side(op(1), "wmh", SideState::Waiting, None);
    assert!(back.is_err(), "済んだものは、残りに戻せない");
    assert_eq!(states(&place, 1), "wmh:done kbp:unknown acz:waiting");
    writer
        .redact(crate::Wish {
            op: op(2),
            ..wish("架空の、どこにもない文字列")
        })
        .unwrap();
    let used = writer.begin_everywhere(op(2), "わけ", &SIDES);
    assert!(matches!(used, Err(StoreError::OpMismatch)), "{used:?}");
    let reader = Reader::open(&place.root).unwrap();
    let all: Vec<_> = reader
        .everywhere()
        .unwrap()
        .into_iter()
        .map(|one| (one.op, one.reason))
        .collect();
    assert_eq!(all, [(op(1).to_string(), "わけ".to_owned())]);
    assert!(reader.is_own_erasure(&op(1).to_string()).unwrap());
    assert!(!reader.is_own_erasure(&op(2).to_string()).unwrap());
}

/// 結果とわけに入った文字列も、後の消去で消える。ACZを控えから戻しても、ほかの製品で済んだことは、残りに戻らない
#[test]
fn acz_46_the_states_are_erased_and_survive_a_restore() {
    let place = talk();
    let mut writer = place.open().unwrap();
    writer.begin_everywhere(op(1), "わけ", &SIDES).unwrap();
    let info = take(&mut writer);
    let place_of = json!({ "outside": [{ "kind": "export", "place": format!("場所 {SECRET}") }] });
    writer
        .note_side(op(1), "wmh", SideState::Done, Some(&place_of))
        .unwrap();
    writer
        .begin_everywhere(op(3), &format!("{SECRET} を貼った"), &SIDES[2..])
        .unwrap();
    writer.redact(wish(SECRET)).unwrap();
    assert_eq!(holding(&place.root, SECRET), Vec::<String>::new());
    drop(writer);
    back(&place, &info).unwrap();
    assert_eq!(states(&place, 1), "wmh:done kbp:waiting acz:waiting");
    assert_eq!(states(&place, 3), "wmh:waiting");
    // 今のDBが読めなければ、控えの時点の様子に戻る
    break_db(&place);
    back(&place, &info).unwrap();
    assert_eq!(states(&place, 1), "wmh:waiting kbp:waiting acz:waiting");
}
