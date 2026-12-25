//! pushの検査の設定を変える口。

use serde_json::Value;

use super::{Place, SystemSource, Ulid, Writer, empty};
use crate::{Applied, ChangeError, CheckList, MOST_WORDS, NewWord, Operation, Reader, StoreError};

const CALLER: &str = "acz:browser/1";

fn begin() -> (Place, Writer) {
    let place = empty();
    let writer = Writer::create(&place.root, SystemSource).unwrap();
    (place, writer)
}

fn words(all: &[(bool, &str)]) -> Vec<NewWord> {
    let new = |&(video, word): &(bool, &str)| NewWord {
        video,
        word: word.into(),
    };
    all.iter().map(new).collect()
}

fn add(writer: &mut Writer, op: u128, all: &[(bool, &str)]) -> Result<Applied, ChangeError> {
    writer.add_scan_words(Ulid::from_number(op), CALLER, &words(all))
}

fn remove(writer: &mut Writer, op: u128, id: &str) -> Result<Applied, ChangeError> {
    let operation = Operation {
        id: Ulid::from_number(op),
        name: "remove_scan_word",
        caller: CALLER,
        input: &Value::Null,
    };
    writer.remove_scan_word(&operation, id.parse().unwrap())
}

/// 足した順の番号
fn ids(done: &Applied) -> Vec<String> {
    let (Applied::First(items) | Applied::Again(items)) = done;
    let id = |item: &crate::Item| item.reference.rsplit('/').next().unwrap().to_string();
    items.iter().map(id).collect()
}

fn mismatch(done: Result<Applied, ChangeError>) -> bool {
    matches!(
        done,
        Err(ChangeError::Store(crate::TurnError::Store(
            StoreError::OpMismatch
        )))
    )
}

/// ACZ-33、56：語は、操作IDの記録に手掛かりも残さない。送り直しの違いは、足した行の語と比べて分かる
#[test]
fn acz_33_the_record_of_adding_gives_no_hint_of_the_words() {
    let (place, mut writer) = begin();
    let first = add(&mut writer, 1, &[(false, "架空"), (true, "Zorb")]).unwrap();
    let other = add(&mut writer, 2, &[(false, "別名"), (true, "Quill")]).unwrap();
    let digests = "(SELECT DISTINCT digest FROM requests)";
    assert_eq!(place.count(digests), 1, "語が違っても、同じ照合値");
    let hint = "requests WHERE result LIKE '%架空%' OR result LIKE '%Zorb%'";
    assert_eq!(place.count(hint), 0);

    let again = add(&mut writer, 1, &[(false, "架空"), (true, "Zorb")]).unwrap();
    assert!(matches!(again, Applied::Again(_)));
    assert_eq!(ids(&again), ids(&first));
    for differs in [
        &[(false, "架空"), (true, "Zorp")][..],
        &[(false, "別名"), (true, "Quill")],
        &[(true, "架空"), (true, "Zorb")],
        &[(false, "架空")],
    ] {
        assert!(mismatch(add(&mut writer, 1, differs)), "{differs:?}");
    }
    assert_eq!(place.count("scan_words"), 4);

    // 行を消した後は、比べられない。それでも、二度は足さない
    remove(&mut writer, 3, &ids(&other)[0]).unwrap();
    let gone = add(&mut writer, 2, &[(false, "違う"), (true, "Quill")]).unwrap();
    assert!(matches!(gone, Applied::Again(_)));
    assert!(mismatch(add(
        &mut writer,
        2,
        &[(false, "違う"), (true, "Quilt")]
    )));
    assert_eq!(place.count("scan_words"), 3);
    assert!(!format!("{:?}", words(&[(false, "架空")])).contains("架空"));
}

/// もうある語は、その行を返す。一つでも足せなければ、何も足さず、操作IDも覚えない
#[test]
fn words_are_added_all_or_none() {
    let (place, mut writer) = begin();
    let first = add(&mut writer, 1, &[(false, "架空"), (false, "架空")]).unwrap();
    assert_eq!(ids(&first)[0], ids(&first)[1]);
    let known = add(&mut writer, 2, &[(true, "Zorb"), (false, "架空")]).unwrap();
    assert_eq!(ids(&known)[1], ids(&first)[0]);
    let Applied::First(items) = known else {
        panic!("{known:?}")
    };
    assert_eq!([items[0].created, items[1].created], [true, false]);

    let other = add(&mut writer, 3, &[(true, "New"), (true, "架空")]);
    let Err(why @ ChangeError::OtherKind { at: 1 }) = other else {
        panic!("{other:?}")
    };
    assert!(!why.to_string().contains("架空"), "{why}");
    assert_eq!(place.count("scan_words"), 2);
    add(&mut writer, 3, &[(true, "New")]).unwrap();

    let reader = Reader::open(&place.root).unwrap();
    let rows = reader.scan_words().unwrap();
    let kinds: Vec<_> = rows.iter().map(|row| row.kind.as_str()).collect();
    assert_eq!(kinds, ["personal", "video", "video"]);
    remove(&mut writer, 4, &rows[0].id).unwrap();
    assert!(matches!(
        remove(&mut writer, 4, &rows[0].id),
        Ok(Applied::Again(_))
    ));
    assert!(matches!(
        remove(&mut writer, 5, &rows[0].id),
        Err(ChangeError::NotThere(_))
    ));
}

#[test]
fn no_more_words_than_the_limit() {
    let (place, mut writer) = begin();
    let all: Vec<String> = (0..MOST_WORDS).map(|n| format!("語{n}")).collect();
    let mut all: Vec<(bool, &str)> = all.iter().map(|word| (true, word.as_str())).collect();
    add(&mut writer, 1, &all[1..]).unwrap();
    all.push((true, "もう一つ"));
    let over = add(&mut writer, 2, &all).unwrap_err();
    assert_eq!(over.to_string(), "探す語は、合わせて1000まで。今は999ある");
    assert_eq!(place.count("scan_words"), 999);
    add(&mut writer, 2, &all[..1]).unwrap();
    // もうある語だけなら、いっぱいでも受ける
    add(&mut writer, 3, &all[..2]).unwrap();
    assert_eq!(place.count("scan_words"), 1000);
}

#[test]
fn addresses_and_hosts_are_kept_apart() {
    let (place, mut writer) = begin();
    let op = |id: u128| Operation {
        id: Ulid::from_number(id),
        name: "checks",
        caller: CALLER,
        input: &Value::Null,
    };
    let (addresses, hosts) = (CheckList::Addresses, CheckList::Hosts);
    let new = ["b.test", "a.test"].map(String::from);
    writer.add_to_checks(&op(1), hosts, &new).unwrap();
    let one = ["dev@example.test".to_string()];
    writer.add_to_checks(&op(2), addresses, &one).unwrap();
    writer.add_to_checks(&op(3), hosts, &new[..1]).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.check_list(hosts).unwrap(), ["a.test", "b.test"]);
    assert_eq!(writer.push_hosts().unwrap(), ["a.test", "b.test"]);
    assert_eq!(writer.scan_settings().unwrap().addresses, one);
    let gone = writer.remove_from_checks(&op(4), addresses, "b.test");
    assert!(matches!(gone, Err(ChangeError::NotThere("アドレス"))));
    writer.remove_from_checks(&op(4), hosts, "b.test").unwrap();
    assert_eq!(reader.check_list(hosts).unwrap(), ["a.test"]);
    // 送り直しで、後から足したものを消さない
    writer.add_to_checks(&op(5), hosts, &new).unwrap();
    writer.remove_from_checks(&op(4), hosts, "b.test").unwrap();
    assert_eq!(reader.check_list(hosts).unwrap(), ["a.test", "b.test"]);
}
