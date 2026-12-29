//! 元の値を開き直して反映する（docs/DETAIL.md 9章「プロバイダを替えるとき」の1、ACZ-22・23）。

use super::values::{CLOSED, NEITHER, NO_AGY, NO_CODEX, OPEN, add, ask, opened, stored};
use super::*;
use crate::{AiValue, Reread, Unconfirmed};

const DOC: &str = "wmh:doc/00000000000000000000000001@1";
const TASK: &str = "wmh:task/00000000000000000000000002";

fn ai(text: &str) -> AiValue {
    text.parse().unwrap()
}

fn origins(place: &Place, who: ThreadId) -> Vec<String> {
    let reader = Reader::open(&place.root).unwrap();
    let all = reader.origins(who).unwrap().into_iter();
    all.map(|one| one.reference).collect()
}

fn blocked(place: &Place, who: ThreadId, unconfirmed: Vec<Unconfirmed>) -> (Vec<u64>, bool) {
    let reader = Reader::open(&place.root).unwrap();
    let found = reader.switch_unasked(who, "codex", unconfirmed);
    let found = found.unwrap().unwrap();
    (found.view.blocked.clone(), found.goes())
}

/// Aが文書を読み、Taskを付けてBに頼んだ。Bは、それを受けて応答している
fn read_and_asked() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE threads SET provider = 'claude'");
    say(&mut writer, A, "読んで");
    answering(&mut writer, A);
    add(&mut writer, A, 1, vec![opened(DOC, Some(OPEN))]);
    let id = ask(&mut writer, A, 1, 1, B);
    // 頼んだ後に読んだものは、Bには渡っていない
    add(&mut writer, A, 1, vec![opened("wmh:doc/後@1", Some(OPEN))]);
    place.raw("DROP TRIGGER messages_keep_content");
    place.raw(&format!(
        "UPDATE messages SET task_ref = '{TASK}', task_version = 3, enforced_ai = '{OPEN}' WHERE id = '{id}'"
    ));
    answering(&mut writer, B);
    (place, writer)
}

/// ほかの会話が読んで依頼に写したものも、依頼に付いたTaskも、元に入る
#[test]
fn what_another_talk_read_is_an_origin_too() {
    let (place, _writer) = read_and_asked();
    assert_eq!(origins(&place, A), [DOC, "wmh:doc/後@1"]);
    assert_eq!(origins(&place, B), [DOC.into(), format!("{TASK}@3")]);
}

/// 前のTurnで読んだものも、会話に入っているので、元に入る。会話から抜いて送ったのなら、入らない
#[test]
fn what_was_read_in_an_earlier_turn_is_an_origin_of_what_is_asked_now() {
    for left_out in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        say(&mut writer, A, "読んで");
        let token = answering(&mut writer, A);
        add(&mut writer, A, 1, vec![opened(DOC, Some(OPEN))]);
        complete(&mut writer, A, token);
        say(&mut writer, A, "頼んで");
        answering(&mut writer, A);
        ask(&mut writer, A, 2, 0, B);
        let mut want = vec![DOC];
        if left_out {
            // 送った後の `included` は変えられないので、守りを外して書く
            place.raw(
                "DROP TRIGGER turns_keep_value; UPDATE turns SET included = '[]' WHERE number = 2",
            );
            want.clear();
        }
        assert_eq!(origins(&place, B), want);
    }
}

/// 厳しくなった分だけを反映し、渡した先のTurnまで伝える。緩んでも、使う値は緩めない
#[test]
fn acz_22_only_what_became_stricter_is_taken() {
    let (place, mut writer) = read_and_asked();
    assert_eq!(blocked(&place, B, vec![]), (vec![], true));
    let one = |value: &str| vec![(DOC.to_owned(), Reread::Now(ai(value)))];
    for (value, tightened, want) in [
        (OPEN, false, OPEN),
        (NO_CODEX, true, NO_CODEX),
        (NO_CODEX, false, NO_CODEX),
        // 相手の側で緩み、別の相手に送れなくなった
        (NO_AGY, true, NEITHER),
        (OPEN, false, NEITHER),
        (CLOSED, true, CLOSED),
    ] {
        assert_eq!(writer.reopened(&one(value)).unwrap(), tightened, "{value}");
        while writer.follow_on().unwrap() {}
        assert_eq!(
            (stored(&place, A, 1), stored(&place, B, 1)),
            (want.into(), want.into()),
            "{value}"
        );
        let row =
            "SELECT source_ai || (source_checked_at NOTNULL) FROM given_items WHERE position = 1";
        let read = ai(value).to_string();
        assert_eq!(
            place.one(row),
            format!("{read}1"),
            "相手から読んだ値は、いつも新しくする"
        );
        let used = "SELECT enforced_ai FROM given_items WHERE position = 1";
        assert_eq!(place.one(used), want, "使う値は、緩めない");
    }
    assert_eq!(blocked(&place, B, vec![]), (vec![1], false));
}

/// 依頼に付いたTaskが、後から送れなくなった。別の版の値は、反映しない
#[test]
fn a_task_of_a_request_is_reopened_too() {
    let (place, mut writer) = read_and_asked();
    let task = |version: u32| vec![(format!("{TASK}@{version}"), Reread::Now(ai(NO_CODEX)))];
    assert!(!writer.reopened(&task(2)).unwrap());
    assert_eq!(blocked(&place, B, vec![]).0, [0; 0]);
    assert!(writer.reopened(&task(3)).unwrap());
    assert_eq!(blocked(&place, B, vec![]).0, [1]);
    assert_eq!(
        blocked(&place, A, vec![]).0,
        [0; 0],
        "頼んだ側は、Taskを読んでいない"
    );
}

/// 確かめ直せないものがあれば、尋ねずには替えない。見せる印も変わる
#[test]
fn what_cannot_be_confirmed_is_not_switched_unasked() {
    let (place, mut writer) = read_and_asked();
    writer
        .reopened(&[(DOC.into(), Reread::Now(ai(OPEN)))])
        .unwrap();
    let unknown = Unconfirmed {
        product: "wmh".into(),
        count: 1,
        oldest: Some("x".into()),
    };
    assert_eq!(blocked(&place, A, vec![unknown.clone()]), (vec![], false));
    let reader = Reader::open(&place.root).unwrap();
    let check = |unknown| {
        let found = reader.switch_check(A, "codex", &[], unknown);
        found.unwrap().unwrap().view.check
    };
    assert_ne!(check(vec![]), check(vec![unknown]));
}

/// 確かめた時刻は、同じ参照の行のうち、いちばん新しいもの。ない値は、送れないまま
#[test]
fn the_last_check_is_remembered() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "読んで");
    answering(&mut writer, A);
    add(&mut writer, A, 1, vec![opened(DOC, None)]);
    let reader = Reader::open(&place.root).unwrap();
    let at = || reader.origins(A).unwrap()[0].checked_at.clone();
    assert_eq!(at(), None);
    assert_eq!(blocked(&place, A, vec![]).0, [1], "確かめたことがない");
    writer
        .reopened(&[(DOC.into(), Reread::Now(ai(OPEN)))])
        .unwrap();
    let first = at().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    writer
        .reopened(&[(DOC.into(), Reread::Now(ai(OPEN)))])
        .unwrap();
    assert!(at().unwrap() > first);
}

/// 相手も確かめ直せていない値は、厳しければ使うが、読んだ値と時刻は変えない
#[test]
fn a_value_the_other_side_could_not_confirm_only_tightens() {
    let (place, mut writer) = read_and_asked();
    writer
        .reopened(&[(DOC.into(), Reread::Now(ai(OPEN)))])
        .unwrap();
    let row = "SELECT source_ai || source_checked_at FROM given_items WHERE position = 1";
    let before = place.one(row);
    std::thread::sleep(std::time::Duration::from_millis(5));
    for (value, tightened, want) in [
        (OPEN, false, OPEN),
        (NO_CODEX, true, NO_CODEX),
        (OPEN, false, NO_CODEX),
    ] {
        let old = [(DOC.into(), Reread::Old(ai(value)))];
        assert_eq!(writer.reopened(&old).unwrap(), tightened);
        assert_eq!(
            (stored(&place, A, 1), place.one(row)),
            (want.into(), before.clone())
        );
    }
}

/// ACZ-46 依頼の題にも、WMHから写したTaskの題が入る
#[test]
fn acz_46_r17_mask_copied_task_title() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "読んで");
    answering(&mut writer, A);
    let mut task = opened(&format!("{TASK}@3"), Some(OPEN));
    task.title = Some("秘密の題".into());
    add(&mut writer, A, 1, vec![task]);
    let id = ask(&mut writer, A, 1, 1, B);
    place.raw(&format!("DROP TRIGGER messages_keep_content;
        UPDATE messages SET task_ref = '{TASK}', task_version = 3, enforced_ai = '{OPEN}' WHERE id = '{id}'"));
    let reader = Reader::open(&place.root).unwrap();
    let resolve = |by| {
        reader
            .resolve(&[format!("acz:message/{id}")], &crate::Reading::by(by))
            .unwrap()
    };
    writer.checking_copies("wmh", true).unwrap();
    for by in [acz_rules::Reader::Index, acz_rules::Reader::AnyAi] {
        let got = resolve(by);
        assert!(!got.data.to_string().contains("秘密の題"));
        assert!(
            got.warnings
                .iter()
                .any(|one| one.code == "stale_source" && one.message.contains("原本"))
        );
    }
    assert!(
        resolve(acz_rules::Reader::Human)
            .data
            .to_string()
            .contains("秘密の題")
    );
    writer.checking_copies("wmh", false).unwrap();
    assert!(
        resolve(acz_rules::Reader::Index)
            .data
            .to_string()
            .contains("秘密の題")
    );
}
