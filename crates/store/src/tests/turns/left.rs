//! 消した会話の値。消しても `acz resolve` が返し、控えから戻しても緩まないこと（docs/DETAIL.md 11章、ACZ-22・44）。

use acz_rules::{Provider, Reader as For};
use serde_json::Value;

use super::super::backup::take;
use super::super::restore::{again, back, break_db};
use super::erased::erase;
use super::follow::set;
use super::values::*;
use super::*;
use crate::Reading;
use crate::values::Computed;

const DOC: &str = "wmh:doc/00000000000000000000000001@1";

/// 会話の全体か、範囲を開いた答え
fn look(place: &Place, who: ThreadId, range: &str, by: For) -> Value {
    let reader = Reader::open(&place.root).unwrap();
    let one = format!("acz:thread/{}{range}", thread(who));
    let opened = reader.resolve(&[one], &Reading::by(by)).unwrap();
    opened.data["items"][0].clone()
}

/// 返した値。`lost` なら前に `×` を付け、値がなければ `なし`。`ai` と `external` は、いつも両方か、どちらもない
#[track_caller]
fn value(place: &Place, who: ThreadId, range: &str) -> String {
    let item = look(place, who, range, For::Index);
    let person = look(place, who, range, For::Human);
    let same = ["status", "ai", "external"].map(|key| (item.get(key), person.get(key)));
    assert!(same.iter().all(|(one, other)| one == other), "{person}");
    let mark = match item["status"].as_str() {
        Some("lost") => "×",
        Some("ok" | "undone") => "",
        other => panic!("{other:?}"),
    };
    let outside = item.get("external").map(|one| one.as_str().unwrap());
    let Some(ai) = item.get("ai") else {
        assert_eq!(outside, None);
        return format!("{mark}なし");
    };
    assert_eq!(outside, Some("none"));
    let ai: crate::AiValue = ai.to_string().parse().unwrap();
    format!("{mark}{ai}")
}

/// Aは、Turn 1で codex に送れないものを読み、Turn 2は、agy に送れないものを受けて、まだ送っていない
fn read_and_waiting() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    add(&mut writer, A, 1, vec![opened(DOC, Some(NO_CODEX))]);
    complete(&mut writer, A, token);
    arrive(&mut writer, A, Some(NO_AGY));
    (place, writer)
}

const PLACES: [&str; 4] = ["#turn=1", "#turn=2", "#turn=1-2", ""];

#[track_caller]
fn all(place: &Place) -> [String; 4] {
    PLACES.map(|range| value(place, A, range))
}

fn lost(values: [&str; 4]) -> [String; 4] {
    values.map(|one| format!("×{one}"))
}

/// 送っていないTurnも含めて、消す前と同じ値を返す。AIには、値を付けない
#[test]
fn acz_22_an_erased_talk_still_tells_the_values_it_had() {
    let (place, mut writer) = read_and_waiting();
    let before = [NO_CODEX, NO_AGY, NEITHER, NEITHER];
    assert_eq!(all(&place), before);
    erase(&mut writer, A, 1).unwrap();
    assert_eq!(all(&place), lost(before));
    for by in [For::AnyAi, For::Ai(Provider("claude".into()))] {
        for range in PLACES {
            let item = look(&place, A, range, by.clone());
            let keys: Vec<_> = item.as_object().unwrap().keys().cloned().collect();
            assert_eq!(keys, ["note", "ref", "status"], "{range}");
        }
    }
    assert_eq!(value(&place, A, "#turn=1-3"), "×なし", "ない番号");
    // 全部の会話をたどっても、同じ値になる
    let conn = place.direct();
    let known = Computed::read(&conn).unwrap();
    let turns = [1, 2].map(|turn| known.turn(&thread(A), turn).to_string());
    assert_eq!(turns, [NO_CODEX, NO_AGY]);
    assert_eq!(place.one("SELECT count(*) FROM value_moves"), "0");
}

/// 会話の値だけを厳しくして、すぐ消す。どこにも送れない値も、`withheld` にせず、値を付ける
#[test]
fn acz_22_a_talk_closed_just_before_it_is_erased_tells_so() {
    let (place, mut writer) = read_and_waiting();
    let closed = set(&mut writer, A, CLOSED);
    erase(&mut writer, A, 1).unwrap();
    assert_eq!(all(&place), lost([CLOSED; 4]));
    let told = "SELECT group_concat(type || iif(op_id = 'OP', 1, 0), ' ')
                FROM (SELECT * FROM (SELECT * FROM changes ORDER BY seq DESC LIMIT 2) ORDER BY seq)";
    assert_eq!(place.one(&told.replace("OP", &closed)), "visibility1 lost0");
}

/// Turnのない会話と、保管した会話
#[test]
fn an_archived_or_empty_talk_keeps_its_value_too() {
    let (place, mut writer) = read_and_waiting();
    let archive = Ask::Message(MessageOp::Remove { thread: A });
    run(&mut writer, archive, &With::default()).unwrap();
    let before = value(&place, A, "#turn=1");
    erase(&mut writer, A, 1).unwrap();
    assert_eq!(value(&place, A, "#turn=1"), format!("×{before}"));
    set(&mut writer, B, NO_AGY);
    erase(&mut writer, B, 2).unwrap();
    assert_eq!(value(&place, B, ""), format!("×{NO_AGY}"));
    assert_eq!(value(&place, B, "#turn=1"), "×なし");
}

/// 控えの後に厳しくして消したら、戻す前のDBからも、印だけからも、消した時の値を引き継ぐ
#[test]
fn acz_44_a_restore_keeps_the_values_of_an_erased_talk() {
    for broken in [false, true] {
        let (place, mut writer) = read_and_waiting();
        let info = take(&mut writer);
        set(&mut writer, A, CLOSED);
        erase(&mut writer, A, 1).unwrap();
        drop(writer);
        if broken {
            break_db(&place);
        }
        // DBが読めなければ、後の番号を飛ばすので、会話の全体には、失われた番号が混ざる
        let whole = if broken { "なし" } else { CLOSED };
        for _ in 0..2 {
            back(&place, &info).unwrap();
            assert_eq!(
                all(&place),
                lost([CLOSED, CLOSED, CLOSED, whole]),
                "{broken}"
            );
        }
    }
}

/// 控えの時点で送っていなかったTurnが、入力の値を厳しくしてから消えた。写しには、緩い値の入力がある
#[test]
fn acz_44_a_waiting_turn_is_not_loosened_by_a_restore() {
    for broken in [false, true] {
        let (place, mut writer) = read_and_waiting();
        let info = take(&mut writer);
        let tighter = format!("UPDATE turn_inputs SET enforced_ai = '{NEITHER}' WHERE turn = 2");
        writer
            .change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&tighter)?))
            .unwrap();
        erase(&mut writer, A, 1).unwrap();
        drop(writer);
        if broken {
            break_db(&place);
        }
        back(&place, &info).unwrap();
        assert_eq!(
            value(&place, A, "#turn=2"),
            format!("×{NEITHER}"),
            "{broken}"
        );
    }
}

/// 返信を待ちに残した会話と、返信を書いた会話の両方を消した。戻すときも、書いた会話を先に消して、値が分からなくなることはない
#[test]
fn acz_44_two_erased_talks_keep_what_passed_between_them() {
    // 印には、厳しくしたことだけを残すので、どこにでも送れる値は、印からは分からない
    for (ai, broken) in [
        (NO_CODEX, false),
        (NO_CODEX, true),
        (OPEN, false),
        (OPEN, true),
    ] {
        let place = talk();
        let mut writer = place.open().unwrap();
        say(&mut writer, B, "始めて");
        let token = answering(&mut writer, B);
        let id = ask(&mut writer, B, 1, 0, A);
        complete(&mut writer, B, token);
        let token = answering(&mut writer, A);
        add(&mut writer, A, 1, vec![opened(DOC, Some(ai))]);
        let mut with = letter(1, "結果");
        with.letter.as_mut().unwrap().reads = 1;
        let reply = MessageOp::Reply {
            id: MessageId(number(id.parse().unwrap())),
            by: A,
            answer: ReplyAs::Result,
            lacking: false,
        };
        run(&mut writer, Ask::Message(reply), &with).unwrap();
        complete(&mut writer, A, token);
        assert_eq!(value(&place, B, "#turn=2"), ai);
        let info = take(&mut writer);
        erase(&mut writer, B, 1).unwrap();
        erase(&mut writer, A, 2).unwrap();
        let left = || [(A, "#turn=1"), (B, "#turn=2")].map(|(who, turn)| value(&place, who, turn));
        let wanted = [ai, ai].map(|ai| format!("×{ai}"));
        assert_eq!(left(), wanted, "{broken}");
        drop(writer);
        if broken {
            break_db(&place);
        }
        back(&place, &info).unwrap();
        assert_eq!(left(), wanted, "{broken}");
    }
}

/// 控えから戻して失われたTurnには付けない。範囲と全体に、一つでも混ざれば付けない
#[test]
fn acz_42_a_lost_turn_has_no_value_even_when_the_talk_is_erased() {
    let (place, mut writer) = read_and_waiting();
    let info = take(&mut writer);
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    drop(writer);
    back(&place, &info).unwrap();
    let mut writer = place.open().unwrap();
    erase(&mut writer, A, 1).unwrap();
    let none = "×なし".to_owned();
    let kept = format!("×{NO_CODEX}");
    assert_eq!(all(&place), [kept, none.clone(), none.clone(), none]);
}

/// 控えの後のことを、すべては知らないまま戻した。消したことは分かっても、その時の値は分からない
#[test]
fn acz_44_a_value_that_may_be_loose_is_not_told() {
    let (place, mut writer) = read_and_waiting();
    take(&mut writer);
    set(&mut writer, A, CLOSED);
    erase(&mut writer, A, 1).unwrap();
    drop(writer);
    // 印がなくなり、DBも、続けて使ってきたものか分からない
    std::fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    place.raw("UPDATE meta SET generation = printf('%026d', 9)");
    assert!(again(&place.root, false).is_err());
    again(&place.root, true).unwrap();
    let none = [0; 4].map(|_| "×なし".to_owned());
    assert_eq!(all(&place), none);
    // その後の控えから戻しても忘れない
    let mut writer = place.open().unwrap();
    let info = take(&mut writer);
    drop(writer);
    back(&place, &info).unwrap();
    assert_eq!(all(&place), none);
}

/// 控えから戻した後に、相手に確かめ直せていないものを読んだ会話。消す時の値は確かめられないので、付けない
#[test]
fn acz_24_a_value_that_was_not_confirmed_is_not_told_after_the_erasure() {
    for (whole, broken) in [(false, true), (true, true), (true, false)] {
        let (place, mut writer) = read_and_waiting();
        place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
        for (who, ai) in [(B, None), (B, Some(NO_AGY))] {
            say(&mut writer, who, "別の仕事");
            let token = answering(&mut writer, who);
            if let Some(ai) = ai {
                let other = "kbp:knowledge/00000000000000000000000004@1";
                add(&mut writer, who, 2, vec![opened(other, Some(ai))]);
            }
            complete(&mut writer, who, token);
        }
        writer.reread_to("kbp", None, true, None, &[]).unwrap();
        let early = take(&mut writer);
        match whole {
            false => writer
                .reread_to("wmh", Some("g:1"), false, None, &[])
                .unwrap(),
            true => {
                let unsure = [DOC.to_owned()];
                let done = writer.reread_to("wmh", Some("g:1"), true, Some(&unsure), &[]);
                done.unwrap();
            }
        }
        if !whole {
            let sql = "UPDATE feed_positions SET generation = NULL WHERE product = 'wmh'";
            place.raw(sql);
        }
        erase(&mut writer, A, 1).unwrap();
        // 関わらない会話には、付ける
        erase(&mut writer, B, 2).unwrap();
        let none = [0; 4].map(|_| "×なし".to_owned());
        let read = || {
            let unread = !Reader::open(&place.root)
                .unwrap()
                .unread_products()
                .unwrap()
                .is_empty();
            // 読み直しが終わるまでは、どの会話の値も答えない
            if unread {
                place.raw("UPDATE feed_positions SET generation = (SELECT generation FROM meta)");
            }
            (all(&place), value(&place, B, "#turn=1-2"))
        };
        let wanted = (none, format!("×{NO_AGY}"));
        assert_eq!(read(), wanted, "{whole}");
        drop(writer);
        // 戻す前のDBと印の、どちらかだけからでも分かる
        match broken {
            true => break_db(&place),
            false => std::fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap(),
        }
        back(&place, &early).unwrap();
        assert_eq!(read(), wanted, "{whole}");
    }
}
