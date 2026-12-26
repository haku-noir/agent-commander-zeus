//! 控えから戻した後の値の読み直しと、WMHとKBPで消された対象の写し（docs/DETAIL.md 11章）。

use super::super::backup::take;
use super::super::restore::{back, break_db};
use super::*;
use crate::{Object, Rereading};

const DOC: &str = "wmh:doc/00000000000000000000000001";

fn reading(place: &Place, product: &str) -> Rereading {
    Reader::open(&place.root)
        .unwrap()
        .rereading(product)
        .unwrap()
}

/// Aが、二つの版の文書を渡され、問いの答えが届いている
fn told() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    let given = |reference: &str, title: &str| {
        let mut item = GivenItem::new(How::Given);
        item.reference = Some(reference.into());
        item.title = Some(title.into());
        item.value.enforced = Some(r#"{"all":"allow"}"#.parse().unwrap());
        item
    };
    let records = Records {
        given: vec![
            given(&format!("{DOC}@1"), "秘密の題"),
            given(&format!("{DOC}@2"), "後の題"),
            given(&format!("{DOC}@1#sec=%E6%AC%A1"), "秘密の節"),
            given("wmh:doc/00000000000000000000000002@1", "ほかの題"),
        ],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();
    let with = With {
        input: Some(Content {
            body: Some("秘密の答え".into()),
            origin: Some("wmh:question/00000000000000000000000003".into()),
            ..Content::default()
        }),
        ..With::default()
    };
    let arrive = |new: &mut crate::Fresh<'_, '_>| Op::Arrive {
        input: new.input(Source::Wmh),
        duplicate: false,
    };
    writer.turn(A, arrive, &with).unwrap();
    (place, writer)
}

/// 控えから戻すと、行のある製品もない製品も、読み終えていないことになる。続きの位置は残る。つないだ製品だけが、会話を止める
#[test]
fn acz_24_a_restore_leaves_every_product_unread() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert!(reading(&place, "wmh").done, "控えから戻したことがない");
    writer.reread_to("wmh", Some("g:3"), true, &[]).unwrap();
    let info = take(&mut writer);
    writer.reread_to("wmh", Some("g:9"), true, &[]).unwrap();
    drop(writer);
    back(&place, &info).unwrap();
    for (product, position) in [("wmh", Some("g:3".to_owned())), ("kbp", None)] {
        assert_eq!(
            reading(&place, product),
            Rereading {
                position,
                done: false
            }
        );
    }
    let unread = || {
        Reader::open(&place.root)
            .unwrap()
            .unread_products()
            .unwrap()
    };
    assert!(unread().is_empty());
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
    assert_eq!(unread(), ["kbp", "wmh"]);
    let mut writer = place.open().unwrap();
    // 途中までなら、位置だけが進む
    writer.reread_to("wmh", Some("g:9"), false, &[]).unwrap();
    assert_eq!(unread(), ["kbp", "wmh"]);
    writer.reread_to("wmh", Some("g:9"), true, &[]).unwrap();
    writer.reread_to("kbp", None, true, &[]).unwrap();
    assert!(unread().is_empty());
}

/// 消された版の題と、届けた知らせの文だけを消す。ほかの版と、ほかの対象は残す。`acz changes` に出し、控えから戻しても戻らない
#[test]
fn acz_46_copies_of_what_a_product_erased_are_erased_for_good() {
    let (place, mut writer) = told();
    let info = take(&mut writer);
    let titles =
        "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items ORDER BY position)";
    assert!(writer.erase_copies(&format!("{DOC}@1"), None).unwrap());
    assert_eq!(place.one(titles), "［消去］ 後の題 ［消去］ ほかの題");
    assert!(
        !writer.erase_copies(&format!("{DOC}@1"), None).unwrap(),
        "二度は消さない"
    );
    let question = "wmh:question/00000000000000000000000003";
    assert!(writer.erase_copies(&format!("{question}@1"), None).unwrap());
    let body = "SELECT body FROM turn_inputs WHERE origin_ref NOT NULL";
    assert_eq!(place.one(body), "［消去］");
    let changes =
        "SELECT group_concat(type || first_turn, ' ') FROM changes WHERE type = 'redacted'";
    assert_eq!(place.one(changes), "redacted1 redacted2");
    drop(writer);
    back(&place, &info).unwrap();
    assert_eq!(place.one(titles), "［消去］ 後の題 ［消去］ ほかの題");
    let lost = "SELECT count(*) FROM turn_inputs WHERE body = '秘密の答え'";
    assert_eq!(place.one(lost), "0");
    // 版を付けずに知らされたら、どの版も
    let mut writer = place.open().unwrap();
    assert!(writer.erase_copies(DOC, None).unwrap());
    assert_eq!(place.one(titles), "［消去］ ［消去］ ［消去］ ほかの題");
}

/// 戻す前のDBが壊れていても、印から当て直す。`redacted` の変化も、続きに書く
#[test]
fn acz_46_the_marks_alone_keep_the_copies_erased() {
    let (place, mut writer) = told();
    let info = take(&mut writer);
    assert!(writer.erase_copies(&format!("{DOC}@1"), None).unwrap());
    drop(writer);
    break_db(&place);
    back(&place, &info).unwrap();
    let titles =
        "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items ORDER BY position)";
    assert_eq!(place.one(titles), "［消去］ 後の題 ［消去］ ほかの題");
    let changes =
        "SELECT group_concat(type || first_turn, ' ') FROM changes WHERE type = 'redacted'";
    assert_eq!(place.one(changes), "redacted1");
    assert_eq!(place.one("SELECT count(*) FROM erasures"), "1");
}

/// 箇所と版を除いて、同じ対象かを見る。Gitの文書のコミットは、途中に入る
#[test]
fn an_object_is_the_same_whatever_its_section_and_version() {
    let of = |reference: &str| {
        let Object { base, version } = Object::of(reference);
        format!("{base} {}", version.unwrap_or_default())
    };
    for (reference, want) in [
        ("wmh:doc/1@2", "wmh:doc/1 2"),
        ("wmh:doc/1@2#sec=%E6%AC%A1", "wmh:doc/1 2"),
        ("wmh:task/1#line=1-2", "wmh:task/1 "),
        ("kbp:knowledge/1@3#sec=a@4", "kbp:knowledge/1 3"),
        ("git:r@c1:docs/a@2/b#line=1", "git:r:docs/a@2/b c1"),
        ("git:r@c2:docs/a@2", "git:r:docs/a@2 c2"),
        ("git:odd@1", "git:odd@1 "),
        ("ad:thread/0a#seq=1..2", "ad:thread/0a "),
        ("odd@x", "odd@x "),
    ] {
        assert_eq!(of(reference), want, "{reference}");
    }
}
