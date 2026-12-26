//! WMHとKBPから、渡す材料を読む（8章）。偽の `wmh` と `kbp` を、本当に起動する。

mod common;

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use acz_fake_provider::binary;
use acz_fake_provider::peer::{calls, script};
use acz_os_platform::end_children_with_me;
use acz_rules::{
    MessageKind, MessageOp, Op, Source, Task, ThreadId, Token, TurnNo, TurnSet, Wants,
};
use acz_server::desk::materials::FromPeers;
use acz_server::desk::peers::{Peers, Product, Setup};
use acz_server::desk::sources::{Ask, Both, Sources};
use acz_store::{
    Answer, Checked, GivenItem, How, Letter, NewSession, Programs, Records, SendWith, Ulid, With,
};
use serde_json::{Value, json};

use common::Desk;

const TASK: &str = "wmh:task/01QAP4GF20BQB7YZXSRMMWPA14";
const WORKER: &str = "wmh:actor/00000000000000000000000003";
const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
/// 待たせない試験での、読む上限
const LONG: Duration = Duration::from_secs(20);

/// Taskを付けた依頼が、届いて準備に入った会話。
struct Place {
    desk: Desk,
    peer: ThreadId,
    sources: Sources,
    conf: PathBuf,
    session: Option<Ulid>,
}

fn data(data: Value) -> Value {
    json!({ "data": data })
}

fn brief(version: u32) -> Value {
    let ai: Value = serde_json::from_str(NO_CODEX).unwrap();
    data(
        json!({ "ref": format!("{TASK}@{version}"), "ai": ai, "hidden": [], "sections": {
        "title": { "text": "架空の仕事" }, "purpose": { "text": "並べる" } } }),
    )
}

/// 読めるTaskが、2版である
fn usual() -> Value {
    json!({ "brief": brief(2), "task check": data(json!({ "missing": [] })) })
}

fn known() -> Value {
    let one = |id: &str| json!({ "ref": format!("kbp:knowledge/{id}@1"), "title": id, "summary": "要点", "impact": "high", "ai": { "all": "allow" } });
    json!({ "match": { "data": { "items": [one("K1"), one("K2")] }, "more": { "limited": 1 } } })
}

impl Place {
    fn new(wmh: &Value, kbp: &Value) -> Self {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| end_children_with_me().unwrap());
        let mut desk = Desk::new();
        let conf = desk.dir.path().join("config");
        std::fs::create_dir_all(&conf).unwrap();
        script(&conf, "wmh", wmh);
        script(&conf, "kbp", kbp);
        let setup = Setup {
            data: desk.here().data.clone(),
            config: conf.clone(),
            programs: Programs {
                wmh: Some(binary("fake-wmh").into()),
                kbp: Some(binary("fake-kbp").into()),
                ..Programs::default()
            },
            path: OsString::new(),
            limit: LONG,
        };
        let peers = Peers::start(setup, &Product::ALL).unwrap();
        let sources = Sources::new(FromPeers::new(peers, desk.here().data.clone()));
        desk.send_from(Source::User, "頼んで");
        let peer = desk.another_talk("peer");
        desk.sql(&format!(
            r#"INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES ('{}', '{WORKER}', 'x');
            INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
            INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{{}}',
                '{{"instruct":["same_project"],"contact":["same_project"]}}', '[]', '{{}}', 'x' FROM profile_versions;"#,
            Ulid::from_number(peer.0)
        ));
        let mut place = Self {
            desk,
            peer,
            sources,
            conf,
            session: None,
        };
        place.begin_session();
        place.ask("急がない", Some((TASK.into(), 2)));
        place.prepare();
        place
    }

    /// 依頼が届く。
    fn ask(&mut self, body: &str, task: Option<(String, i64)>) {
        let (from, to) = (self.desk.who, self.peer);
        let letter = Letter {
            turn: TurnNo(1),
            reads: 0,
            body: body.into(),
            task,
            value: Checked::default(),
        };
        let with = With {
            letter: Some(letter),
            ..With::default()
        };
        let send = |new: &mut acz_store::Fresh<'_, '_>| MessageOp::Send {
            id: new.message(),
            kind: MessageKind::Request { confirm: false },
            from,
            to,
        };
        self.desk.writer.message(send, &with).unwrap();
    }

    fn prepare(&mut self) {
        let prepare = |new: &mut acz_store::Fresh<'_, '_>| Op::Prepare { prep: new.prep() };
        let done = self.desk.writer.turn(self.peer, prepare, &With::default());
        assert!(matches!(done.unwrap(), Answer::Changed { .. }));
    }

    /// 準備したTurnを送り、届いたところまで進める。
    fn sent(&mut self, turn: u64, given: &[(&str, &str)]) -> Token {
        let thread = self.desk.writer.thread(self.peer).unwrap().unwrap();
        let (_, prep) = thread.preparing().unwrap();
        let given = given.iter().map(|(section, reference)| GivenItem {
            section: Some((*section).into()),
            reference: Some((*reference).into()),
            title: Some("前の題".into()),
            value: Checked {
                source: None,
                enforced: Some(NO_CODEX.parse().unwrap()),
            },
            ..GivenItem::new(How::Given)
        });
        let records = Records {
            given: given.collect(),
            ..Records::default()
        };
        let with = With {
            records: Some((TurnNo(turn), records)),
            sending: Some(SendWith {
                session: self.session,
                ..SendWith::default()
            }),
            ..With::default()
        };
        let mut token = None;
        let commit = |new: &mut acz_store::Fresh<'_, '_>| Op::Commit {
            prep,
            token: *token.insert(new.token()),
            left_out: TurnSet::default(),
        };
        self.desk.writer.turn(self.peer, commit, &with).unwrap();
        let token = token.unwrap();
        self.step(Op::Ack { token });
        token
    }

    fn step(&mut self, op: Op) {
        let done = self.desk.writer.turn(self.peer, |_| op, &With::default());
        assert!(matches!(done.unwrap(), Answer::Changed { .. }));
    }

    fn wmh(&self, says: &Value) {
        script(&self.conf, "wmh", says);
    }

    /// 新しいSessionを始め、続けるものにする。
    fn begin_session(&mut self) -> Ulid {
        let place = format!(
            "SELECT workspace_id FROM threads WHERE id = '{}'",
            Ulid::from_number(self.peer.0)
        );
        let new = NewSession {
            thread: self.peer,
            provider: "claude".into(),
            name: None,
            workspace: self.desk.one(&place).parse().unwrap(),
            profile: None,
            shared: None,
            local: None,
        };
        let session = self.desk.writer.start_session(&new).unwrap();
        self.session = Some(session);
        session
    }

    fn read_within(&self, wants: Wants, limit: Duration) -> Both {
        self.sources.read(
            &Ask {
                thread: self.peer,
                provider: "claude",
                wants,
                session: self.session,
                until: Instant::now() + limit,
                task: None,
            },
            true,
        )
    }

    fn read(&self, wants: Wants) -> Both {
        self.read_within(wants, LONG)
    }

    fn called(&self, name: &str, operation: &str) -> Vec<Value> {
        let all = calls(&self.conf, name).into_iter();
        all.filter(|call| call["operation"] == operation).collect()
    }
}

/// 読めたTaskの、参照と文。
fn told(both: &Both) -> (String, String) {
    let Some(Ok(read)) = &both.task else {
        panic!("{:?}", both.task);
    };
    (read.what.reference.clone(), text(&read.what))
}

fn text(task: &Task) -> String {
    let parts = task.parts.iter();
    let parts: String = parts
        .map(|part| format!("/{}：{}", part.title, part.text))
        .collect();
    format!("{}{parts}", task.title)
}

fn unread(both: &Both) -> String {
    match &both.task {
        Some(Err(unread)) => unread.why.clone(),
        other => panic!("{other:?}"),
    }
}

fn references(both: &Both) -> Vec<&str> {
    let known = both.known.as_ref().unwrap().as_ref().unwrap();
    let all = known.all.iter();
    all.map(|one| one.what.reference.as_str()).collect()
}

/// WMHが答えなくても、上限までに返る。Taskは「読めなかった」になり、知識は、会話の文で探して取れる。混んでいて、残りの
/// 時間で知識も読めなければ、「ない」とは言わない
#[test]
fn acz_20_a_silent_wmh_neither_delays_nor_hides_the_rest() {
    let place = Place::new(&json!({ "brief": { "hang": true } }), &known());
    // 初めは、いつもの上限。次は、混んでいても足りる上限
    for seconds in [2, 10] {
        let limit = Duration::from_secs(seconds);
        let began = Instant::now();
        let both = place.read_within(Wants::All, limit);
        assert!(began.elapsed() < limit, "{:?}", began.elapsed());
        assert!(!unread(&both).is_empty());
        match both.known.as_ref().unwrap() {
            Err(why) if seconds == 2 => assert!(!why.is_empty()),
            _ => assert_eq!(
                references(&both),
                ["kbp:knowledge/K1@1", "kbp:knowledge/K2@1"]
            ),
        }
    }
    let call = &place.called("kbp", "match")[0];
    assert_eq!(call["input"], json!({ "text": "急がない" }));
}

/// 読めなかったときは、どの読めなさでも、「ない」とも「ある」とも取れない答えにしない。知識は別に取れる
#[test]
fn acz_20_a_bad_answer_is_told_as_unread() {
    let place = Place::new(&usual(), &known());
    let mut other = brief(2);
    other["data"]["ref"] = json!("wmh:task/01QAP4GF20BQB7YZXSRMMWPA15@2");
    let mut bare = brief(2);
    bare["data"]["sections"] = Value::Null;
    for say in [
        json!({ "raw": "壊れた答え" }),
        json!({ "raw": "" }),
        json!({ "error": ["busy", "混んでいる"], "exit": 3 }),
        json!({ "error": ["not_found", "ない"], "exit": 1 }),
        json!({ "contract": "0.10", "data": brief(2)["data"] }),
        data(json!({})),
        other,
        bare,
    ] {
        place.wmh(&json!({ "brief": say }));
        let both = place.read(Wants::All);
        assert!(!unread(&both).is_empty(), "{say}");
        assert_eq!(references(&both).len(), 2, "{say}");
    }
    // 足りない項目を確かめられなければ、Taskは渡し、確かめられなかったと書く
    place.wmh(&json!({ "brief": brief(2), "task check": { "raw": "" } }));
    let (_, words) = told(&place.read(Wants::All));
    assert!(words.contains("あるかを確かめられなかった"), "{words}");
}

/// 版の合わない製品は、呼ばず、更新するものを示す
#[test]
fn acz_49_another_version_is_not_called() {
    let version = |of: &str| data(json!({ "product": "0.2.0", "contract": of, "schema": 1 }));
    let mut wmh = usual();
    wmh["version"] = version("0.10");
    let mut kbp = known();
    kbp["version"] = version("0.8");
    let place = Place::new(&wmh, &kbp);
    let both = place.read(Wants::All);
    let why = unread(&both);
    assert!(why.contains("ACZ を更新する"), "{why}");
    let why = both.known.unwrap().unwrap_err();
    assert!(why.contains("KBP を更新する"), "{why}");
    assert!(place.called("wmh", "brief").is_empty() && place.called("kbp", "match").is_empty());
}

/// 送れないTaskは、どこにも送れないものとして返し、送る前に止まるようにする。わけも題も言わない
#[test]
fn acz_23_a_withheld_task_is_closed() {
    let refuse = json!({ "brief": { "error": ["withheld", "架空の秘密の題"], "exit": 1 } });
    let place = Place::new(&refuse, &known());
    let both = place.read(Wants::All);
    let Some(Ok(read)) = &both.task else {
        panic!("{:?}", both.task);
    };
    assert_eq!(read.what.reference, format!("{TASK}@2"));
    assert_eq!(text(&read.what), "");
    // どのプロバイダに送れるかは分からないので、どこにも送れないものにする
    let value = read.value.enforced.as_ref().unwrap();
    assert_eq!(value.to_string(), r#"{"all":"deny"}"#);
    // 知識を探す手がかりにもしない
    let input = place.called("kbp", "match")[0]["input"].to_string();
    assert!(!input.contains("秘密"), "{input}");
}

/// 担当のない会話では、WMHを呼ばずに、読めないわけを返す。知識は、会話として探す
#[test]
fn a_talk_without_an_actor_does_not_ask_wmh() {
    let place = Place::new(&usual(), &known());
    place.desk.sql("UPDATE thread_actors SET detached_at = 'x'");
    let both = place.read(Wants::All);
    assert!(unread(&both).contains("担当がない"));
    assert!(place.called("wmh", "brief").is_empty());
    let argv = place.called("kbp", "match")[0]["argv"].to_string();
    let own = format!("acz:thread/{}", Ulid::from_number(place.peer.0));
    assert!(argv.contains(&own), "{argv}");
}

/// 手がかりの語を拾えなかったのは、当てはまる知識がないのとは違う
#[test]
fn no_words_is_not_told_as_no_knowledge() {
    let none = json!({ "data": { "items": [] } });
    let mut unsure = none.clone();
    unsure["warnings"] = json!([{ "code": "no_words", "message": "架空の知らせ" }]);
    let place = Place::new(
        &usual(),
        &json!({ "match": [none, unsure, data(json!({}))] }),
    );
    let found = place.read(Wants::All).known.unwrap().unwrap();
    assert_eq!((found.all.len(), found.more), (0, 0));
    let why = place.read(Wants::All).known.unwrap().unwrap_err();
    assert!(why.contains("ないとは限らない"), "{why}");
    let why = place.read(Wants::All).known.unwrap().unwrap_err();
    assert!(why.contains("読めない"), "{why}");
}

/// 文のない入力（添付だけなど）では、探さずに、そのわけを返す
#[test]
fn nothing_to_look_for_is_told() {
    let mut place = Place::new(&usual(), &known());
    let token = place.sent(1, &[]);
    place.step(Op::Complete {
        tokens: vec![token],
        unread: vec![],
    });
    place.ask(" ", None);
    place.prepare();
    let why = place.read(Wants::All).known.unwrap().unwrap_err();
    assert!(why.contains("手がかりの文がない"), "{why}");
    assert!(place.called("kbp", "match").is_empty());
}

/// 続きのTurnには、変わったものだけを渡す。読めなければ、前に渡したものを返す
#[test]
fn only_what_changed_is_given_again() {
    let mut place = Place::new(&usual(), &known());
    let first = place.read(Wants::All);
    assert_eq!(told(&first).0, format!("{TASK}@2"));
    let given = format!("{TASK}@2");
    let given = [("task", &*given), ("knowledge", "kbp:knowledge/K1@1")];
    place.sent(1, &given);

    let same = place.read(Wants::Changed);
    assert!(same.task.is_none(), "{:?}", same.task);
    assert_eq!(references(&same), ["kbp:knowledge/K2@1"]);
    // CLIを開き直したときは、渡したものも、もう一度渡す
    let again = place.read(Wants::All);
    assert_eq!(told(&again).0, format!("{TASK}@2"));
    assert_eq!(references(&again).len(), 2);

    place.wmh(&json!({ "brief": brief(3), "task check": data(json!({ "missing": [] })) }));
    let (reference, words) = told(&place.read(Wants::Changed));
    assert_eq!(reference, format!("{TASK}@3"));
    assert!(words.contains("依頼したときは2版、今は3版"), "{words}");

    place.wmh(&json!({ "brief": { "error": ["busy", "混んでいる"], "exit": 3 } }));
    let both = place.read(Wants::Changed);
    let Some(Err(unread)) = &both.task else {
        panic!("{:?}", both.task);
    };
    let last = unread.last.as_ref().unwrap();
    assert_eq!(last.what.reference, format!("{TASK}@2"));
    assert!(text(&last.what).starts_with("前の題"));
    let value = last.value.enforced.as_ref().unwrap();
    assert_eq!(value.to_string(), NO_CODEX);
}

/// 新しい依頼にTaskが付いていなければ、前の依頼のTaskを渡さない
#[test]
fn a_task_of_an_older_request_is_not_the_work_now() {
    let mut place = Place::new(&usual(), &known());
    let token = place.sent(1, &[]);
    place.ask("別の話", None);
    // 待ちの間は、まだ前の仕事
    assert_eq!(told(&place.read(Wants::All)).0, format!("{TASK}@2"));
    place.step(Op::Complete {
        tokens: vec![token],
        unread: vec![],
    });
    place.prepare();
    assert!(place.read(Wants::All).task.is_none());
}

/// もう渡したかは、続けるSessionの中で数える。前のSessionで渡したものは、新しいSessionは知らない。前のSessionへ戻れば、
/// そこで渡した分で数える
#[test]
fn what_was_given_is_counted_in_the_session_that_goes_on() {
    let mut place = Place::new(&usual(), &known());
    let first = place.session;
    let task = format!("{TASK}@2");
    let token = place.sent(1, &[("task", &task), ("knowledge", "kbp:knowledge/K1@1")]);
    place.step(Op::Complete {
        tokens: vec![token],
        unread: vec![],
    });
    let second = place.begin_session();
    place.ask("別の依頼", Some((TASK.into(), 2)));
    place.prepare();
    let both = place.read(Wants::Changed);
    assert_eq!(told(&both).0, task);
    assert_eq!(references(&both).len(), 2);
    // 読めなかったときに示すものは、会話の全体から探す
    place.wmh(&json!({ "brief": { "raw": "" } }));
    let both = place.read(Wants::Changed);
    let Some(Err(unread)) = &both.task else {
        panic!("{:?}", both.task);
    };
    assert_eq!(unread.last.as_ref().unwrap().what.reference, task);
    place.wmh(&usual());
    place.sent(2, &[("knowledge", "kbp:knowledge/K2@1")]);
    let both = place.read(Wants::Changed);
    assert_eq!(told(&both).0, task, "このSessionには、まだ渡していない");
    assert_eq!(references(&both), ["kbp:knowledge/K1@1"]);

    place.session = first;
    let both = place.read(Wants::Changed);
    assert!(both.task.is_none(), "{:?}", both.task);
    assert_eq!(references(&both), ["kbp:knowledge/K2@1"]);
    assert_ne!(first, Some(second));
}

/// 下書きには、まだ版がない。「0版」と言わない
#[test]
fn a_draft_is_not_called_version_zero() {
    let mut place = Place::new(&usual(), &known());
    let token = place.sent(1, &[]);
    place.step(Op::Complete {
        tokens: vec![token],
        unread: vec![],
    });
    place.ask("下書きを見て", Some((TASK.into(), 0)));
    place.prepare();
    let (_, words) = told(&place.read(Wants::All));
    assert!(words.contains("依頼したときは下書き、今は2版"), "{words}");
    let mut draft = brief(1);
    draft["data"]["ref"] = json!(TASK);
    place.wmh(&json!({ "brief": draft, "task check": data(json!({ "missing": [] })) }));
    let (reference, words) = told(&place.read(Wants::All));
    assert_eq!(reference, TASK);
    assert!(!words.contains("版"), "{words}");
    place.wmh(&json!({ "brief": { "error": ["withheld", "x"], "exit": 1 } }));
    assert_eq!(told(&place.read(Wants::All)).0, TASK);
}
