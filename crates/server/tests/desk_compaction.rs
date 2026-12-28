//! 応答中の圧縮の後の差し込み（8章）。前半は組み立ての口の答えを直に見る。後半は本物のサーバーと偽のCLIで通す。

mod common;

use std::sync::{Arc, Mutex};

use serde_json::json;

use acz_fake_provider::harness::Script;
use acz_rules::{Impact, Knowledge, NoteEdit, NoteKind, NoteLine, Task, TaskPart, TurnNo, Wants};
use acz_rules::{MessageKind, MessageOp, ThreadId};
use acz_runner::{Remind, Reminder, Scene};
use acz_server::desk::keys::Keys;
use acz_server::desk::scene::{Shared, TalkScene};
use acz_server::desk::sources::{Ask, Found, Read, Source, Sources, Unread};
use acz_store::{
    Checked, GivenItem, How, NewSession, NoteBy, ProfileChange, Reader, Records, SessionChange,
    SystemSource, Ulid, Writer, stage_attachment,
};

use common::live::*;
use common::{Desk, operation};

const OPEN: &str = r#"{"all":"allow"}"#;
/// 別の会話に連絡できる権限。
const LEADING: &str = r#"{"instruct":["same_workspace"],"contact":["same_workspace"]}"#;
const NO_CLAUDE: &str = r#"{"all":"allow","except":{"claude":"deny"}}"#;
/// 差し込みの初めに添える知らせ。
const SAY: &str = "会話が圧縮されたので、今の仕事を渡し直す";

/// 決めたとおりに答える、偽のWMHとKBP。
#[derive(Default, Clone)]
struct Fake {
    task: Arc<Mutex<Option<Read<Task>>>>,
    known: Arc<Mutex<Vec<Read<Knowledge>>>>,
}

impl Source for Fake {
    fn task(&self, _: &Ask<'_>) -> Option<Result<Read<Task>, Unread<Task>>> {
        self.task.lock().unwrap().clone().map(Ok)
    }

    fn knowledge(&self, ask: &Ask<'_>) -> Option<Result<Found, String>> {
        assert_eq!(ask.wants, Wants::All);
        let all = self.known.lock().unwrap().clone();
        (!all.is_empty()).then_some(Ok(Found { all, more: 0 }))
    }
}

fn value(ai: &str) -> Checked {
    Checked {
        source: Some((ai.parse().unwrap(), acz_rules::Time(0))),
        enforced: None,
    }
}

fn task(ai: &str) -> Read<Task> {
    let part = TaskPart {
        title: "目的".into(),
        text: "探せるようにする".into(),
        keep: false,
    };
    Read {
        what: Task {
            reference: "wmh:task/T-1@2".into(),
            title: "架空の仕事".into(),
            parts: vec![part],
            unchecked: None,
        },
        value: value(ai),
    }
}

fn known(reference: &str, ai: &str) -> Read<Knowledge> {
    Read {
        what: Knowledge {
            reference: reference.into(),
            impact: Impact::High,
            title: format!("{reference}の題"),
            gist: "要点".into(),
            closes: vec![],
        },
        value: value(ai),
    }
}

/// 依頼を送ったところで止めた会話。
struct Stage {
    // `desk` が持つフォルダは、DBを開いている `scene` より後に捨てる
    scene: TalkScene,
    desk: Desk,
    fake: Fake,
    session: Ulid,
}

impl Stage {
    fn new() -> Self {
        let fake = Fake::default();
        let desk = Desk::with(|here| here.sources = Sources::new(fake.clone()));
        let reader = Reader::open(&desk.here().data).unwrap();
        let shared = Shared::of(&desk.dir.path().join("bin/git-remote-acz"), "");
        let scene = TalkScene::new(desk.here().clone(), shared, reader, Keys::default());
        let session = Ulid::from_number(1);
        Self {
            desk,
            scene,
            fake,
            session,
        }
    }

    /// 現在地に一行足す。
    fn note(&mut self, who: ThreadId, text: &str) {
        let reader = Reader::open(&self.desk.here().data).unwrap();
        let seen = reader.note(who).unwrap().seen;
        let line = NoteLine {
            kind: NoteKind::Decided,
            text: text.into(),
            about: None,
        };
        let (edit, by) = (NoteEdit::Add(line), NoteBy::User);
        let done = self.desk.writer.change_note(
            &operation(u128::from(who.0 as u64) + 500),
            who,
            by,
            &seen,
            &edit,
            &|_| vec![],
        );
        done.unwrap();
    }

    /// `claude` に送れないものを、そのTurnで開いたことにする。
    fn opened_something_closed(&mut self, who: ThreadId) {
        let mut denied = GivenItem::new(How::Opened);
        denied.reference = Some("wmh:task/9".into());
        denied.value.enforced = Some(NO_CLAUDE.parse().unwrap());
        let records = Records {
            given: vec![denied],
            ..Records::default()
        };
        self.desk.writer.record(who, TurnNo(1), &records).unwrap();
    }

    fn remind(&self) -> Reminder {
        let to = Remind {
            thread: self.desk.who,
            turn: TurnNo(1),
            provider: "claude",
            session: self.session,
        };
        self.scene.remind(to).unwrap()
    }
}

fn injected(reminder: &Reminder) -> &str {
    &reminder.input.as_ref().expect("差し込むものがない").text
}

fn rows(reminder: &Reminder) -> Vec<String> {
    let rows = reminder.given.iter().filter_map(|item| {
        let how = if item.how == How::Omitted {
            "省"
        } else {
            "渡"
        };
        let section = item.section.as_deref()?;
        let why = item.reason.as_deref().unwrap_or("-");
        Some(format!("{how} {section} {why}"))
    });
    rows.collect()
}

#[test]
fn acz_10_the_current_work_is_composed_again() {
    let mut stage = Stage::new();
    let who = stage.desk.who;
    stage.note(who, "並びは新しい順");
    *stage.fake.task.lock().unwrap() = Some(task(OPEN));
    *stage.fake.known.lock().unwrap() = vec![known("kbp:K-1", OPEN)];
    stage.desk.say_and_send("架空の依頼");
    let reminder = stage.remind();
    let text = injected(&reminder);
    for words in [
        "## 今の仕事：現在地",
        "並びは新しい順",
        "架空の仕事（wmh:task/T-1@2）",
        "kbp:K-1の題：要点",
        SAY,
        "## 今回の依頼（指示）\n架空の依頼",
    ] {
        assert!(text.contains(words), "{words}がない\n{text}");
    }
    assert_eq!(
        reminder.note.as_deref(),
        Some("圧縮の後、今の仕事を渡し直した")
    );
    let rows = rows(&reminder);
    for one in ["渡 task -", "渡 knowledge -", "渡 note -"] {
        assert!(rows.iter().any(|row| row == one), "{one} {rows:?}");
    }
}

/// 送れないものは入れず、入れなかったことは利用者の記録にだけ書く
#[test]
fn what_cannot_be_sent_is_left_out_without_saying_so() {
    let mut stage = Stage::new();
    *stage.fake.task.lock().unwrap() = Some(task(NO_CLAUDE));
    *stage.fake.known.lock().unwrap() = vec![known("kbp:K-1", OPEN), known("kbp:K-2", NO_CLAUDE)];
    stage.desk.say_and_send("架空の依頼");
    let reminder = stage.remind();
    let text = injected(&reminder);
    assert!(text.contains("kbp:K-1の題") && text.contains("架空の依頼"));
    for words in ["K-2", "架空の仕事", "送ってよいか", "送れない", "Task"] {
        assert!(!text.contains(words), "{words}がある\n{text}");
    }
    let note = reminder.note.as_deref().unwrap();
    assert!(
        note.contains("Taskは、送ってよいか確かめられない"),
        "{note}"
    );
    let rows = rows(&reminder);
    assert!(rows.contains(&"省 knowledge unsendable".into()), "{rows:?}");
    assert!(!rows.iter().any(|row| row.contains(" task ")), "{rows:?}");
}

/// 別の会話の、送れない値のTurnで書かれた現在地は、入れない
#[test]
fn a_note_that_cannot_be_sent_is_left_out() {
    let mut stage = Stage::new();
    let who = stage.desk.who;
    let other = stage.desk.another_talk("other");
    stage.note(other, "秘密の決定");
    let mine = stage.desk.who;
    stage.desk.who = other;
    stage.desk.say_and_send("別の依頼");
    stage.opened_something_closed(other);
    stage.desk.who = mine;
    stage.desk.sql(&format!(
        "INSERT INTO notes (thread_id, version, content, author, written_thread, written_turn,
                            written_reads, reflected, at)
         SELECT '{}', 1, content, 'agent', thread_id, 1, 100, 0, at FROM notes",
        Ulid::from_number(who.0)
    ));
    stage.desk.say_and_send("架空の依頼");
    let reminder = stage.remind();
    let text = injected(&reminder);
    assert!(
        text.contains("架空の依頼") && !text.contains("秘密"),
        "{text}"
    );
    assert!(!text.contains("現在地"), "{text}");
    let note = reminder.note.as_deref().unwrap();
    assert!(
        note.contains("現在地は、送ってよいか確かめられない"),
        "{note}"
    );
}

/// 今のTurnに、送れない会話からの連絡があれば、会話ごと送れないので、何も差し込まない
#[test]
fn a_letter_that_cannot_be_sent_stops_the_whole_reminder() {
    let mut stage = Stage::new();
    let mine = stage.desk.who;
    // 権限は同じ作業場所まで
    let other = stage.desk.another_talk("work");
    stage.desk.who = other;
    stage.desk.say_and_send("別の依頼");
    stage.opened_something_closed(other);
    stage.desk.who = mine;
    stage.desk.sql(&format!(
        "INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{{}}', '{LEADING}', '[]', '{{}}', 'x'
         FROM profile_versions ORDER BY version DESC LIMIT 1"
    ));
    let send = |new: &mut acz_store::Fresh<'_, '_>| MessageOp::Send {
        id: new.message(),
        kind: MessageKind::Notice,
        from: other,
        to: mine,
    };
    let sent = stage
        .desk
        .writer
        .message_by(&operation(700), other, send, "秘密の連絡");
    sent.unwrap();
    stage.desk.send_waiting();
    stage.note(mine, "並びは新しい順");
    let reminder = stage.remind();
    assert!(reminder.input.is_none() && reminder.given.is_empty());
    let note = reminder.note.as_deref().unwrap();
    assert!(note.starts_with("圧縮の後の差し込みはしていない"), "{note}");
}

/// この会話が送れない設定になっていたら、何も差し込まない
#[test]
fn nothing_is_told_to_a_provider_the_talk_cannot_be_sent_to() {
    let mut stage = Stage::new();
    let who = stage.desk.who;
    stage.note(who, "並びは新しい順");
    stage.desk.say_and_send("架空の依頼");
    stage
        .desk
        .sql(&format!("UPDATE threads SET ai = '{NO_CLAUDE}'"));
    let reminder = stage.remind();
    assert!(reminder.input.is_none() && reminder.given.is_empty());
    let note = reminder.note.unwrap();
    assert!(note.starts_with("圧縮の後の差し込みはしていない"), "{note}");
}

/// 担当を続けた会話などがあっても、差し込むのは、今の会話の現在地と依頼だけ
#[test]
fn only_the_talk_that_was_compacted_is_told_of() {
    let mut stage = Stage::new();
    let mine = stage.desk.who;
    let other = stage.desk.another_talk("work");
    stage.note(mine, "こちらの決定");
    stage.note(other, "あちらの決定");
    stage.desk.who = other;
    stage.desk.say_and_send("あちらの依頼");
    stage.desk.who = mine;
    stage.desk.say_and_send("こちらの依頼");
    let reminder = stage.remind();
    let text = injected(&reminder);
    assert!(
        text.contains("こちらの決定") && text.contains("こちらの依頼"),
        "{text}"
    );
    assert!(!text.contains("あちら"), "{text}");
}

/// 指示欄より新しい「守ること」を添える。欄の版は、最後に開いた時のもの
#[test]
fn rules_newer_than_the_field_are_told() {
    let mut stage = Stage::new();
    let who = stage.desk.who;
    let reader = Reader::open(&stage.desk.here().data).unwrap();
    let row = reader.thread_row(who).unwrap().unwrap();
    let profile: Ulid = row.profile.parse().unwrap();
    let found = reader.profile(profile).unwrap().unwrap();
    let new = NewSession {
        thread: who,
        provider: "claude".into(),
        name: Some("n1".into()),
        workspace: row.workspace.parse().unwrap(),
        profile: Some((profile, found.version)),
        shared: None,
        local: None,
    };
    stage.session = stage.desk.writer.start_instead(&new, "試験").unwrap();
    stage.desk.say_and_send("架空の依頼");
    assert!(!injected(&stage.remind()).contains("守ることが変わった"));
    let change = ProfileChange {
        instructions: Some("架空の新しい決まり".into()),
        ..ProfileChange::default()
    };
    let done = stage
        .desk
        .writer
        .change_profile(&operation(600), profile, found.rev, &change);
    done.unwrap();
    let reminder = stage.remind();
    let said = injected(&reminder);
    assert!(said.contains("守ることが変わった") && said.contains("架空の新しい決まり"));
    // 新しい版の欄で開き直していれば、欄にあるので、添えない
    let found = reader.profile(profile).unwrap().unwrap();
    let opened = SessionChange::Opened {
        profile: Some((profile, found.version)),
        shared: None,
        local: None,
    };
    stage
        .desk
        .writer
        .change_session(stage.session, &opened)
        .unwrap();
    assert!(!injected(&stage.remind()).contains("守ることが変わった"));
}

/// 一番の依頼に答えて現在地を書き、次に開くCLIは `second` のとおりに動く会話
fn answered_once(kind: Kind, second: &[serde_json::Value]) -> House {
    let script = kind.begin(Script::new().with(launch(1)));
    let mut script = script
        .with(text("一番の返答"))
        .then("complete")
        .with(launch(2));
    for action in second {
        script = script.with(action.clone());
    }
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("一番の依頼");
    house.until(STATES, "completed");
    live.kill();
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let seen = Reader::open(&house.root)
        .unwrap()
        .note(house.who)
        .unwrap()
        .seen;
    let line = NoteLine {
        kind: NoteKind::Decided,
        text: "並びは新しい順".into(),
        about: None,
    };
    let (edit, by) = (NoteEdit::Add(line), NoteBy::Agent);
    let done = writer.change_note(&operation(901), house.who, by, &seen, &edit, &|_| vec![]);
    done.unwrap();
    house
}

fn act(name: &str) -> serde_json::Value {
    json!({ "do": name })
}

/// CLIに届いた、差し込みの文
fn reminders(house: &House) -> Vec<String> {
    let all = house.records.of("stdin");
    let all = all.iter().map(ToString::to_string);
    let said = all.filter(|one| one.contains(SAY));
    said.map(|one| one.replace("\\n", "\n")).collect()
}

const NEEDS: &str = "SELECT needs_context FROM sessions WHERE ended_at IS NULL";

/// 応答中に圧縮されたら、同じ応答の中に、一度だけ差し込む。次のTurnでは渡し直さない
#[test]
fn acz_10_a_compaction_during_an_answer_is_followed_by_a_reminder() {
    std::thread::scope(|all| {
        for kind in [Kind::Claude, Kind::Codex] {
            all.spawn(move || reminded_once(kind));
        }
    });
}

fn reminded_once(kind: Kind) {
    let second = [
        act("await_input"),
        act("ack"),
        // 途中で、利用者が言い足す
        act("await_input"),
        act("ack"),
        act("compact_begin"),
        act("compact_end"),
        act("await_input"),
        act("ack"),
        text("二番の返答"),
        act("complete"),
        act("await_input"),
        act("ack"),
        text("三番の返答"),
        act("complete"),
    ];
    let house = answered_once(kind, &second);
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let staged = stage_attachment(&house.root, "見取り図".as_bytes()).unwrap();
    let op = new_operation().parse().unwrap();
    let added = writer.add_attachment(op, "test", house.who, "plan.txt", &staged.unwrap());
    let file = added.unwrap().id.to_string();
    drop(writer);
    let _live = house.start();
    let body = json!({ "operation": new_operation(), "text": "二番の依頼",
                       "attachment_ids": [file] });
    let told = house.change("POST", &house.thread("inputs"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    house.until("SELECT count(received_at) FROM turns", "2");
    let body = json!({ "operation": new_operation(), "text": "途中の言い足し", "now": true });
    let told = house.change("POST", &house.thread("inputs"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    house.until(STATES, "completed completed");
    let said = reminders(&house);
    assert_eq!(said.len(), 1, "{kind:?} {said:?}");
    for words in [
        "並びは新しい順",
        "## 今の仕事：現在地",
        "二番の依頼",
        "途中の言い足し",
        "[添付ファイル: plan.txt (text/plain) パス: ",
    ] {
        assert!(
            said[0].contains(words),
            "{kind:?} {words}がない\n{}",
            said[0]
        );
    }
    assert!(!said[0].contains("一番の依頼"), "{}", said[0]);
    assert_eq!(house.one(NEEDS), "0", "{kind:?}");
    let note = "SELECT group_concat(text) FROM events WHERE kind = 'reinjected'";
    assert_eq!(house.one(note), "圧縮の後、今の仕事を渡し直した");
    let told = house.arrivals("並びは新しい順");
    house.say("三番の依頼");
    house.until(STATES, "completed completed completed");
    assert_eq!(
        house.arrivals("並びは新しい順"),
        told,
        "{kind:?} 渡し直さない"
    );
}

/// 開き直したCLIの指示欄は、圧縮の後、開き直した時の版になる。欄にあるものは、添えない
#[test]
fn the_rules_of_the_last_opening_are_not_told_again() {
    let second = [
        act("await_input"),
        act("ack"),
        act("compact_begin"),
        act("compact_end"),
        act("await_input"),
        act("ack"),
        text("二番の返答"),
        act("complete"),
    ];
    let house = answered_once(Kind::Claude, &second);
    let reader = Reader::open(&house.root).unwrap();
    let row = reader.thread_row(house.who).unwrap().unwrap();
    let profile: Ulid = row.profile.parse().unwrap();
    let found = reader.profile(profile).unwrap().unwrap();
    let change = ProfileChange {
        instructions: Some("架空の新しい決まり".into()),
        ..ProfileChange::default()
    };
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let done = writer.change_profile(&operation(902), profile, found.rev, &change);
    done.unwrap();
    drop(writer);
    let _live = house.start();
    house.say("二番の依頼");
    house.until(STATES, "completed completed");
    let said = reminders(&house);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(!said[0].contains("架空の新しい決まり"), "{}", said[0]);
}

/// 差し込みを断られたら、次のTurnで渡る
#[test]
fn a_refused_reminder_is_given_with_the_next_turn() {
    let second = [
        json!({ "do": "steer_policy", "mode": "reject" }),
        act("await_input"),
        act("ack"),
        act("compact_begin"),
        act("compact_end"),
        json!({ "do": "wait", "file": "go" }),
        text("二番の返答"),
        act("complete"),
        act("await_input"),
        act("ack"),
        text("三番の返答"),
        act("complete"),
    ];
    let house = answered_once(Kind::Codex, &second);
    let _live = house.start();
    house.say("二番の依頼");
    let refused = "SELECT count(*) FROM events WHERE kind = 'reinjected'
                   AND text LIKE '%次に送るときに渡す：プロバイダが断った'";
    house.until(refused, "1");
    house.go("go");
    house.until(STATES, "completed completed");
    assert_eq!(house.one(NEEDS), "1");
    let told = house.arrivals("並びは新しい順");
    house.say("三番の依頼");
    house.until(STATES, "completed completed completed");
    assert!(house.arrivals("並びは新しい順") > told, "次のTurnで渡る");
    assert_eq!(house.one(NEEDS), "0");
}
