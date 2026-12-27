//! 代理の記録の、元の発言（docs/DETAIL.md 12章）。

use super::*;
use crate::Operation;

/// 発端のTurnの発言は、書いたまま返す。依頼だけのTurn、取り消したTurn、分岐して写したTurn、ないTurnを、見分ける
#[test]
fn acz_45_the_words_behind_a_proxy_record_are_shown_as_they_are() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for words in ["撮影日の件、進めていいよ", "やめておく", "続けて"] {
        say(&mut writer, A, words);
        let token = answering(&mut writer, A);
        if words == "続けて" {
            super::values::ask(&mut writer, A, 3, 0, B);
        }
        complete(&mut writer, A, token);
    }
    let theirs = answering(&mut writer, B);
    complete(&mut writer, B, theirs);
    say(&mut writer, B, "まだ送っていない");
    let copy = super::fork::fork(&mut writer, A, Some(1)).unwrap();
    say(&mut writer, copy, "分岐の後");
    let token = answering(&mut writer, copy);
    complete(&mut writer, copy, token);
    place.raw("UPDATE turns SET undone = 1 WHERE thread_id = printf('%026d', 1) AND number = 2");
    let reader = Reader::open(&place.root).unwrap();
    let said = |who, turn| {
        let found = reader.statement(who, TurnNo(turn)).unwrap();
        let words: Vec<String> = found.words.into_iter().map(|one| one.text).collect();
        (found.state, words.join(" "), found.from)
    };
    let origin = format!("acz:thread/{}#turn=1", Ulid::from_number(A.0));
    let own = |state, words: &str| (state, words.to_owned(), None);
    assert_eq!(said(A, 1), own("said", "撮影日の件、進めていいよ"));
    assert_eq!(said(A, 2), own("undone", "やめておく"));
    assert_eq!(said(B, 1), own("none", ""), "依頼は、利用者の発言ではない");
    assert_eq!(said(B, 2), own("undelivered", ""));
    assert_eq!(
        said(copy, 1),
        ("said", "撮影日の件、進めていいよ".into(), Some(origin))
    );
    let after = said(copy, 2);
    assert_eq!(
        (after.0, after.2),
        ("said", None),
        "分岐の後の発言は、この会話のもの"
    );
    assert_eq!(said(A, 9), own("not_found", ""));
    assert_eq!(said(ThreadId(99), 1), own("not_found", ""));
    drop(writer);
    let mut writer = place.open().unwrap();
    let erase = json!({});
    let operation = Operation {
        id: Ulid::from_number(900),
        name: "erase",
        caller: "利用者",
        input: &erase,
    };
    writer.erase_talk(&operation, A, None, true).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.statement(A, TurnNo(1)).unwrap().state, "lost");
    assert_eq!(
        reader.statement(copy, TurnNo(1)).unwrap().state,
        "said",
        "写しは残る"
    );
}
