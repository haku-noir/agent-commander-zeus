//! WMHとKBPで決まったことを届ける保存（ACZ-30）と、何を待っているかが分かるまで催促しないこと（ACZ-50）。

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};

use acz_rules::{About, DeliveredKey, OpId, Recipient, Target};

use super::rewind::operation_at;
use super::*;
use crate::stop::cut_at;
use crate::{Arrival, Fed, FeedSave, Notice, Wait, Waiting, WaitsFound};

const Q: Target = Target::Question(7);
const LINKS: &str =
    "SELECT group_concat(number || ifnull(wmh_links, '-') || ifnull(kbp_links, '-'), ' ')
    FROM (SELECT * FROM turns WHERE thread_id = printf('%026d', 1) ORDER BY number)";
const WAITS: &str = "SELECT group_concat(CAST(substr(thread_id, 20) AS INTEGER) || iif(ended_at IS NULL, '待', '終'), ' ')
    FROM (SELECT * FROM awaited ORDER BY id)";

fn link(place: &Place, products: &str) {
    place.raw(&format!(
        "INSERT INTO settings VALUES ('linked_products', '{products}', 'x')
             ON CONFLICT DO UPDATE SET value = excluded.value"
    ));
}

fn answer(writer: &mut Writer, words: &str) {
    say(writer, A, words);
    let token = answering(writer, A);
    complete(writer, A, token);
}

fn found(target: Target, threads: &[ThreadId], now: Waiting) -> WaitsFound {
    WaitsFound {
        waits: vec![Wait {
            target,
            threads: threads.to_vec(),
            now,
        }],
        ..WaitsFound::default()
    }
}

/// 応答が終わったら、つないだ製品にだけ尋ねる。前のTurnの分も、CLIが終わった後も、尋ね直す
#[test]
fn a_turn_that_ends_is_asked_about_and_so_is_the_one_before() {
    let place = talk();
    let mut writer = place.open().unwrap();
    answer(&mut writer, "一");
    assert_eq!(place.one(LINKS), "1--", "つないでいない");
    link(&place, r#"["wmh"]"#);
    answer(&mut writer, "二");
    assert_eq!(place.one(LINKS), "1wanted- 2wanted-");
    let seen = WaitsFound::default();
    for turn in [1, 2] {
        writer.asked_outside("wmh", A, TurnNo(turn), &seen).unwrap();
    }
    link(&place, r#"["kbp","wmh"]"#);
    say(&mut writer, A, "三");
    let token = answering(&mut writer, A);
    assert_eq!(
        place.one(LINKS),
        "1seen- 2seen- 3--",
        "応答の途中では尋ねない"
    );
    complete(&mut writer, A, token);
    assert_eq!(place.one(LINKS), "1seen- 2wantedwanted 3wantedwanted");
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(
        reader.to_ask_outside("kbp").unwrap(),
        [(A, TurnNo(2)), (A, TurnNo(3))]
    );
    for product in ["wmh", "kbp"] {
        for turn in [2, 3] {
            writer
                .asked_outside(product, A, TurnNo(turn), &seen)
                .unwrap();
        }
    }
    place.raw(
        "INSERT INTO sessions (id, thread_id, provider, workspace_id, pid, pid_started, created_at)
             VALUES (printf('%026d', 5), printf('%026d', 1), 'claude', printf('%026d', 1), 9, 9, 'x')",
    );
    place.raw("UPDATE sessions SET pid = NULL, pid_started = NULL");
    assert_eq!(place.one(LINKS), "1seen- 2seenseen 3wantedwanted");
}

/// 何を出したかが分かるまで、催促しない。送れないものを待つかもしれない間も、最後のTurnなら催促しない
#[test]
fn acz_50_no_reminder_until_it_is_known_what_the_talk_waits_for() {
    for (hidden, target, reminds) in [
        (false, None, true),
        (true, None, false),
        (false, Some(Q), false),
        (false, Some(Target::Report(7)), true),
    ] {
        let (place, token) = b_is_answering();
        link(&place, r#"["wmh"]"#);
        let mut writer = place.open().unwrap();
        complete(&mut writer, B, token);
        let reminded = "SELECT count(*) FROM turn_inputs WHERE kind = 'reminder'";
        writer.tend().unwrap();
        assert_eq!(place.one(reminded), "0", "まだ尋ねていない");
        let waits = target.map(|target| found(target, &[B], Waiting::Open));
        let asked = WaitsFound {
            hidden,
            ..waits.unwrap_or_default()
        };
        writer.asked_outside("wmh", B, TurnNo(1), &asked).unwrap();
        writer.tend().unwrap();
        let want = if reminds { "1" } else { "0" };
        assert_eq!(place.one(reminded), want, "{hidden} {target:?}");
        // 外したら、もう待たない
        if hidden {
            link(&place, "[]");
            writer.tend().unwrap();
            assert_eq!(place.one(reminded), "1");
        }
    }
}

/// 待っている対象の記録。決まった後に尋ねても、届けたものを、また待っているとはしない
#[test]
fn what_is_waited_for_follows_what_is_known() {
    use Waiting::{Open, Over, Unheard};
    for (steps, want) in [
        (&[Open, Open][..], "1待"),
        (&[Unheard], "1待"),
        (&[Open, Over], "1終"),
        (&[Over, Unheard], "1終"),
        (&[Open, Over, Unheard], "1終"),
        // 確定の後で、また開いた
        (&[Open, Over, Open], "1終 1待"),
        (&[Open, Over, Open, Over], "1終 1終"),
    ] {
        let place = talk();
        let mut writer = place.open().unwrap();
        for now in steps {
            let found = found(Q, &[A], *now);
            writer.asked_outside("wmh", A, TurnNo(1), &found).unwrap();
        }
        assert_eq!(place.one(WAITS), want, "{steps:?}");
    }
    // 続きをしている会話が待つ。片付けた会話は待たない
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw(
        "UPDATE threads SET continued_by = printf('%026d', 3) WHERE id = printf('%026d', 1);
         UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 2)",
    );
    let found = found(Q, &[A, B], Open);
    writer.asked_outside("wmh", A, TurnNo(1), &found).unwrap();
    assert_eq!(place.one(WAITS), "3待");
}

/// だれも待っていなければ、読みに行かない
#[test]
fn changes_are_read_only_while_someone_waits() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let waits = |product| reader.is_waiting_outside(product).unwrap();
    assert!(!waits("wmh") && !waits("kbp"));
    let open = found(Q, &[A], Waiting::Open);
    writer.asked_outside("wmh", A, TurnNo(1), &open).unwrap();
    assert!(waits("wmh") && !waits("kbp"));
    let over = found(Q, &[A], Waiting::Over);
    writer.asked_outside("wmh", A, TurnNo(1), &over).unwrap();
    assert!(!waits("wmh"));
    link(&place, r#"["kbp"]"#);
    answer(&mut writer, "一");
    assert!(!waits("wmh") && waits("kbp"), "まだ尋ねていない");
    let hidden = WaitsFound {
        hidden: true,
        ..WaitsFound::default()
    };
    writer.asked_outside("kbp", A, TurnNo(1), &hidden).unwrap();
    assert!(waits("kbp"));
    place.raw("UPDATE threads SET archived_at = 'x'");
    assert!(!waits("kbp"));
}

fn key(op: u128, to: Recipient) -> DeliveredKey {
    DeliveredKey {
        op: OpId(op),
        target: Q,
        to,
        about: About::Ruling,
    }
}

/// Aへの判断が二つと、利用者にだけ示すものが一つ
fn save(place: &Place) -> FeedSave {
    let reader = Reader::open(&place.root).unwrap();
    let arrival = |op, body: &str| Arrival {
        key: key(op, Recipient::Thread(A)),
        to: A,
        body: body.into(),
        read_at: None,
        value: crate::Checked::default(),
    };
    let notice = Notice {
        kind: "ruling_without_talk".into(),
        thread: None,
        body: json!({}),
        once: None,
    };
    FeedSave {
        product: "wmh".into(),
        seats: reader.listening(&BTreeSet::new()).unwrap().seats,
        waits: found(Q, &[A], Waiting::Over).waits,
        arrivals: vec![arrival(1, "質問返し"), arrival(2, "確定")],
        gone: vec![],
        user_only: vec![(key(3, Recipient::User), notice)],
        notices: vec![],
        position: Some("g:9".into()),
    }
}

const ALL: &str = "SELECT (SELECT count(*) FROM turn_inputs WHERE kind = 'wmh') || (SELECT count(*) FROM delivered)
    || (SELECT count(*) FROM notifications) || (SELECT count(*) FROM awaited WHERE ended_at NOT NULL)
    || ifnull((SELECT position FROM feed_positions), '-')";

/// 入力、鍵、位置は、どこで落ちても、全部残るか、何も残らない。やり直しても、二度届かない
#[test]
fn acz_30_a_ruling_is_delivered_once_wherever_it_is_cut() {
    for (point, before) in [
        ("change:done", "0000-"),
        ("commit:marked", "0000-"),
        ("change:committed", "2311g:9"),
    ] {
        let place = talk();
        let save = save(&place);
        let mut writer = place.open().unwrap();
        cut_at(Some(point));
        let cut = catch_unwind(AssertUnwindSafe(|| writer.feed(&save)));
        assert!(cut.is_err(), "{point}");
        cut_at(None);
        drop(writer);
        assert_eq!(place.one(ALL), before, "{point}");
        let mut writer = place.open().unwrap();
        for _ in 0..2 {
            let fed = writer.feed(&save).unwrap();
            assert!(matches!(fed, Fed::Done(_)));
            assert_eq!(place.one(ALL), "2311g:9", "{point}");
        }
        let bodies = "SELECT group_concat(body || origin_ref, ' ') FROM turn_inputs";
        let question = crate::target_ref(Q);
        assert_eq!(
            place.one(bodies),
            format!("質問返し{question} 確定{question}")
        );
    }
}

/// 読んだ後に、担当を続けたか、片付けたら、何も保存しない。位置も進めない
#[test]
fn acz_30_nothing_is_saved_when_the_receiver_has_moved() {
    for change in [
        "UPDATE threads SET continued_by = printf('%026d', 2) WHERE id = printf('%026d', 1)",
        "UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 1)",
        "INSERT INTO thread_actors (thread_id, actor, attached_at)
             VALUES (printf('%026d', 2), 'wmh:actor/0000000000000000000000000A', 'x')",
    ] {
        let place = talk();
        let save = save(&place);
        let mut writer = place.open().unwrap();
        place.raw(change);
        assert_eq!(writer.feed(&save).unwrap(), Fed::Stale, "{change}");
        assert_eq!(place.one(ALL), "0000-", "{change}");
    }
}

/// WMHとKBPから届いた入力も、送る前に値を確かめる。送れないか、確かめたことがなければ、送らない（ACZ-23）
#[test]
fn acz_23_what_arrives_from_outside_is_checked_before_it_is_sent() {
    for (value, claude, codex) in [
        (Some(r#"{"all":"allow"}"#), 0, 0),
        (Some(r#"{"all":"allow","except":{"codex":"deny"}}"#), 0, 1),
        (Some(r#"{"all":"deny"}"#), 1, 1),
        (None, 1, 1),
    ] {
        let place = talk();
        let mut save = save(&place);
        save.arrivals.truncate(1);
        save.arrivals[0].value.enforced = value.map(|value| value.parse().unwrap());
        let mut writer = place.open().unwrap();
        writer.feed(&save).unwrap();
        let reader = Reader::open(&place.root).unwrap();
        let denied = |provider: &str| {
            let again = crate::Again::All;
            let before = reader.before_sending(A, TurnNo(1), provider, again, None);
            let before = before.unwrap();
            // 値がないものは、送れないと分かったのではなく、確かめられない
            let known = value.is_some() && !before.unsendable.is_empty();
            assert_eq!(before.unsendable_known, known, "{value:?} {provider}");
            before.unsendable.len()
        };
        assert_eq!(
            (denied("claude"), denied("codex")),
            (claude, codex),
            "{value:?}"
        );
        // 届けないと決めれば、待ちに残らない
        place.raw("INSERT INTO thread_holds (thread_id, reason, at) VALUES (printf('%026d', 1), 'confirm_send', 'x')");
        let input = place.one("SELECT id FROM turn_inputs");
        let input = InputId(number(input.parse().unwrap()));
        let withhold = MessageOp::Withhold { thread: A, input };
        run(&mut writer, Ask::Message(withhold), &With::default()).unwrap();
        assert_eq!(
            (
                denied("codex"),
                &*place.one("SELECT count(*) FROM thread_holds")
            ),
            (0, "0")
        );
    }
}

/// 巻き戻して取り消したTurnにも、何を出したかを尋ねる。分かるまで催促せず、待っていた答えは、決まれば一度だけ届く
#[test]
fn what_a_rewound_turn_sent_out_is_still_asked_about_and_answered_once() {
    for waits in [false, true] {
        let (place, token) = b_is_answering();
        link(&place, r#"["wmh"]"#);
        let mut writer = place.open().unwrap();
        complete(&mut writer, B, token);
        say(&mut writer, B, "調べて");
        let token = answering(&mut writer, B);
        complete(&mut writer, B, token);
        let seen = WaitsFound::default();
        writer.asked_outside("wmh", B, TurnNo(1), &seen).unwrap();
        writer.rewind(&operation_at(1), B, TurnNo(1), None).unwrap();
        let reader = Reader::open(&place.root).unwrap();
        assert_eq!(reader.to_ask_outside("wmh").unwrap(), [(B, TurnNo(2))]);
        let reminded = "SELECT count(*) FROM turn_inputs WHERE kind = 'reminder'";
        writer.tend().unwrap();
        assert_eq!(place.one(reminded), "0", "まだ尋ねていない");

        let waiting = found(Q, &[B], Waiting::Open);
        let asked = if waits { &waiting } else { &seen };
        writer.asked_outside("wmh", B, TurnNo(2), asked).unwrap();
        writer.tend().unwrap();
        assert_eq!(place.one(reminded), if waits { "0" } else { "1" });
        if !waits {
            continue;
        }
        let ruling = Arrival {
            key: key(1, Recipient::Thread(B)),
            to: B,
            body: "確定".into(),
            read_at: None,
            value: crate::Checked::default(),
        };
        let save = FeedSave {
            seats: reader.listening(&BTreeSet::new()).unwrap().seats,
            waits: found(Q, &[B], Waiting::Over).waits,
            arrivals: vec![ruling],
            user_only: vec![],
            position: Some("g:10".into()),
            ..save(&place)
        };
        for _ in 0..2 {
            assert!(matches!(writer.feed(&save).unwrap(), Fed::Done(_)));
        }
        let arrived = "SELECT group_concat(body) FROM turn_inputs WHERE kind = 'wmh'";
        assert_eq!(place.one(arrived), "確定");
    }
}
