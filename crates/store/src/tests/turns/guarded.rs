//! 送らない場所を開いたときの値（docs/DETAIL.md 9章）。どの場所かの見分けは、`acz-tool-rules` とサーバーの試験で見る。

use super::*;
use crate::values::Computed;
use crate::{GuardedPlace, Opens};

const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
const NO_AGY: &str = r#"{"all":"allow","except":{"agy":"deny"}}"#;
const NEITHER: &str = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
const OPEN: &str = r#"{"all":"allow"}"#;

pub(super) fn place_of(path: &str, ai: &str) -> GuardedPlace {
    GuardedPlace {
        path: path.into(),
        ai: ai.parse().unwrap(),
    }
}

pub(super) fn rule(place: &Place, path: &str, ai: &str) {
    let key = acz_os_platform::workspace_path_key(path);
    place.raw(&format!(
        "INSERT INTO path_rules VALUES ('{key}', '{path}', '{ai}', 'x')
             ON CONFLICT DO UPDATE SET ai = excluded.ai"
    ));
}

fn value(place: &Place, turn: u64) -> String {
    place.one(&format!(
        "SELECT ai FROM turns WHERE thread_id = printf('%026d', 1) AND number = {turn}"
    ))
}

/// 応答中で、値のファイルのある会話
fn answering_with_file() -> (Place, Writer, Token) {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    writer.begin_values(A, None).unwrap().unwrap();
    (place, writer, token)
}

fn to_b(writer: &mut Writer, number: u128) -> String {
    let input = json!({ "n": number.to_string() });
    let mut asked = operation(&input);
    asked.id = Ulid::from_number(number);
    let send = |id| MessageOp::Send {
        id,
        kind: MessageKind::Request { confirm: false },
        from: A,
        to: B,
    };
    let done = writer.message_by(&asked, A, |new| send(new.message()), "頼む");
    let Once::First(Answer::Changed { items, .. }) = done.unwrap() else {
        panic!("送れない")
    };
    let mut all = items.iter();
    let message = all.find_map(|one| one.reference.strip_prefix("acz:message/"));
    message.unwrap().into()
}

fn open(writer: &mut Writer, path: &str, ai: &str) -> bool {
    let opens = Opens::Places(vec![place_of(path, ai)]);
    writer.open_places(A, &opens).unwrap()
}

/// 残した場所の値も、書いた後の依頼に付く。書く前のものには付かない
#[test]
fn acz_24_a_letter_carries_the_place_opened_before_it() {
    let (place, mut writer, _) = answering_with_file();
    let early = to_b(&mut writer, 901);
    assert!(open(&mut writer, "Z:/work/closed", NO_CODEX));
    assert_eq!(value(&place, 1), NO_CODEX);
    let late = to_b(&mut writer, 902);
    let values = Computed::read(&place.direct()).unwrap();
    assert_eq!(values.message(&early).to_string(), OPEN);
    assert_eq!(values.message(&late).to_string(), NO_CODEX);
    let title = "SELECT title FROM given_items WHERE section = 'place'";
    assert_eq!(place.one(title), "送らない場所：Z:/work/closed");
    // 同じ場所は一度だけ。値が厳しくなっていれば、もう一度残す
    assert!(open(&mut writer, "Z:/work/closed", NO_CODEX));
    let count = "SELECT count(*) FROM given_items WHERE section = 'place'";
    assert_eq!(place.one(count), "1");
    assert!(open(&mut writer, "Z:/work/closed", NEITHER));
    assert_eq!(
        (place.one(count), value(&place, 1)),
        ("2".into(), NEITHER.into())
    );
    // ACZの足した行は、読み直しても増えない
    writer.take_in(A, true).unwrap();
    assert_eq!(place.one("SELECT count(*) FROM given_items"), "2");
}

/// 規則が後から厳しくなれば、開いた会話も厳しくする。中の所だけの規則も数える。外しても、緩めない
#[test]
fn acz_22_a_rule_made_stricter_later_reaches_what_was_opened() {
    let (place, mut writer, token) = answering_with_file();
    assert!(open(&mut writer, "Z:/work/closed", NO_CODEX));
    writer.take_in(A, true).unwrap();
    complete(&mut writer, A, token);
    let behind = || {
        crate::Reader::open(&place.root)
            .unwrap()
            .places_are_behind()
            .unwrap()
    };
    for path in ["Z:/work/other", "Z:/work/closed-too"] {
        rule(&place, path, NO_AGY);
        assert!(!behind() && !writer.follow_places().unwrap(), "{path}");
    }
    assert_eq!(value(&place, 1), NO_CODEX);
    rule(&place, "Z:/work/closed", NO_AGY);
    assert!(behind() && writer.follow_places().unwrap());
    assert_eq!(value(&place, 1), NEITHER, "Turnの値まで");
    assert!(!behind(), "一度反映すれば、もう遅れていない");
    // 規則を緩めても、外しても、戻らない
    place.raw("DELETE FROM path_rules");
    assert!(!writer.follow_places().unwrap());
    assert_eq!(value(&place, 1), NEITHER);
}

/// 中の所だけの規則と、外側の規則も、重なれば反映する
#[test]
fn a_rule_that_overlaps_the_opened_place_counts() {
    for path in ["Z:/work/closed/deep", "Z:/work"] {
        let (place, mut writer, _) = answering_with_file();
        assert!(open(&mut writer, "Z:/work/closed", NO_CODEX));
        rule(&place, path, NO_AGY);
        assert!(writer.follow_places().unwrap(), "{path}");
        assert_eq!(value(&place, 1), NEITHER, "{path}");
    }
}

/// どこを読んだか決められなければ、登録した全部とみなす。登録がなければ、何も足さない
#[test]
fn an_unclear_read_counts_every_place() {
    let (place, mut writer, _) = answering_with_file();
    assert!(writer.open_places(A, &Opens::Unclear).unwrap());
    assert_eq!(value(&place, 1), OPEN);
    rule(&place, "Z:/a", NO_CODEX);
    rule(&place, "Z:/b", NO_AGY);
    rule(&place, "Z:/c", OPEN);
    assert!(writer.open_places(A, &Opens::Unclear).unwrap());
    assert_eq!(value(&place, 1), NEITHER);
    // 応答したことのない会話には残せない。許してはならない
    let opens = Opens::Places(vec![place_of("Z:/a", NO_CODEX)]);
    assert!(!writer.open_places(B, &opens).unwrap());
}

/// 作業フォルダを中に含む場所だけを返す
#[test]
fn a_place_around_the_work_folder_is_told() {
    let place = talk();
    let around = || {
        let all = crate::Reader::open(&place.root)
            .unwrap()
            .places_around(A)
            .unwrap();
        all.into_iter()
            .map(|one| one.path)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let key = acz_os_platform::workspace_path_key("Z:/top/work");
    place.raw(&format!(
        "UPDATE workspaces SET path = 'Z:/top/work', path_key = '{key}'"
    ));
    for path in ["Z:/top/work/closed", "Z:/top/work-too"] {
        rule(&place, path, NO_CODEX);
    }
    assert_eq!(around(), "");
    rule(&place, "Z:/top", NO_CODEX);
    rule(&place, "Z:/top/work", OPEN);
    assert_eq!(around(), "Z:/top");
}

/// 作業フォルダが場所の中にあって、送るときに残した値も、値のファイルに足す
#[test]
fn acz_40_a_place_given_when_sending_is_told_in_the_file() {
    let (place, mut writer, _) = answering_with_file();
    let records = Records {
        given: vec![GivenItem::place(&place_of("Z:/work", NO_CODEX))],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();
    let file = || std::fs::read_to_string(crate::value_file(&place.root, A)).unwrap();
    assert!(!file().contains("codex"));
    writer.tell_given(A).unwrap().unwrap();
    assert!(file().contains(NO_CODEX), "{}", file());
}
