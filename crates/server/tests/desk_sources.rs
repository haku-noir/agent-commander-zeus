//! WMHとKBPから読む口（8章、9章）。偽物をつなぎ、準備の答えを直に見る。

mod common;

use std::sync::{Arc, Mutex};

use acz_rules::{Impact, Knowledge, Task, TaskPart, TurnNo, Wants};
use acz_runner::{PrepareError, Ready, Scene, ToPrepare};
use acz_server::desk::keys::Keys;
use acz_server::desk::scene::{Shared, TalkScene};
use acz_server::desk::sources::{Ask, Found, Read, Source, Sources, Unread};
use acz_store::{Checked, How, InputText, Reader};

use common::Desk;

const OPEN: &str = r#"{"all":"allow"}"#;
const NO_CLAUDE: &str = r#"{"all":"allow","except":{"claude":"deny"}}"#;
const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

type Answer<T> = Arc<Mutex<Option<T>>>;

/// 決めたとおりに答える偽物。
#[derive(Default, Clone)]
struct Fake {
    task: Answer<Result<Read<Task>, Unread<Task>>>,
    known: Answer<Result<Found, String>>,
    asked: Arc<Mutex<Vec<Wants>>>,
}

impl Source for Fake {
    fn task(&self, ask: &Ask<'_>) -> Option<Result<Read<Task>, Unread<Task>>> {
        assert_eq!(ask.provider, "claude");
        self.asked.lock().unwrap().push(ask.wants);
        self.task.lock().unwrap().clone()
    }

    fn knowledge(&self, _: &Ask<'_>) -> Option<Result<Found, String>> {
        self.known.lock().unwrap().clone()
    }
}

fn value(ai: &str) -> Checked {
    let ai = (!ai.is_empty()).then(|| ai.parse().unwrap());
    Checked {
        source: ai.map(|ai| (ai, acz_rules::Time(0))),
        enforced: None,
    }
}

fn task(ai: &str) -> Read<Task> {
    let part = |title: &str, text: &str, keep| TaskPart {
        title: title.into(),
        text: text.into(),
        keep,
    };
    Read {
        what: Task {
            reference: "wmh:task/T-1@2".into(),
            title: "架空の仕事".into(),
            parts: vec![
                part("目的", "探せるようにする", false),
                part("対象外", "本文", true),
            ],
            unchecked: None,
        },
        value: value(ai),
    }
}

fn known(reference: &str, impact: Impact, ai: &str) -> Read<Knowledge> {
    Read {
        what: Knowledge {
            reference: reference.into(),
            impact,
            title: format!("{reference}の題"),
            gist: "要点".into(),
            closes: vec![],
        },
        value: value(ai),
    }
}

/// 会話が一つあり、偽物をつないだ所。
struct Stage {
    // `desk` が持つフォルダは、DBを開いている `scene` より後に捨てる
    scene: TalkScene,
    desk: Desk,
    fake: Fake,
}

impl Stage {
    fn new() -> Self {
        let fake = Fake::default();
        let desk = Desk::with(|here| here.sources = Sources::new(fake.clone()));
        let reader = Reader::open(&desk.here().data).unwrap();
        let shared = Shared::of(&desk.dir.path().join("bin/git-remote-acz"), "");
        let scene = TalkScene::new(desk.here().clone(), shared, reader, Keys::default());
        Self { desk, scene, fake }
    }

    fn prepare(&self, kind: &str) -> Result<Ready, PrepareError> {
        let input = InputText {
            id: acz_rules::InputId(1),
            kind: kind.into(),
            body: Some("架空の依頼".into()),
            attachments: vec![],
            about: None,
            question: None,
            origin: None,
        };
        self.scene.prepare(&ToPrepare {
            thread: self.desk.who,
            turn: TurnNo(1),
            inputs: vec![input],
            sessions: vec![],
            lost: None,
        })
    }

    fn task(&self, answer: Result<Read<Task>, Unread<Task>>) {
        *self.fake.task.lock().unwrap() = Some(answer);
    }

    fn known(&self, all: Vec<Read<Knowledge>>) {
        *self.fake.known.lock().unwrap() = Some(Ok(Found { all, more: 2 }));
    }
}

fn rows(ready: &Ready) -> Vec<String> {
    let rows = ready.given.iter().filter(|item| {
        let section = item.section.as_deref();
        matches!(section, Some("task" | "knowledge"))
    });
    let rows = rows.map(|item| {
        let how = if item.how == How::Omitted {
            "省"
        } else {
            "渡"
        };
        let (reference, why) = (item.reference.as_deref(), item.reason.as_deref());
        format!("{how} {} {}", reference.unwrap(), why.unwrap_or("-"))
    });
    rows.collect()
}

/// つないでいなければ、節を出さず、入力もそのまま
#[test]
fn nothing_is_said_of_what_is_not_connected() {
    let stage = Stage::new();
    let ready = stage.prepare("user").unwrap();
    assert_eq!(ready.input.text, "架空の依頼");
    assert_eq!(*stage.fake.asked.lock().unwrap(), [Wants::All]);
}

#[test]
fn a_task_and_knowledge_are_told_and_listed_with_their_values() {
    let stage = Stage::new();
    stage.task(Ok(task(OPEN)));
    stage.known(vec![
        known("kbp:K-1", Impact::High, NO_CODEX),
        known("kbp:K-2", Impact::Low, NO_CODEX),
        known("kbp:K-3", Impact::High, NO_CLAUDE),
        known("kbp:K-4", Impact::Middle, OPEN),
        // 値が返らなかった
        known("kbp:K-5", Impact::High, ""),
    ]);
    let ready = stage.prepare("request").unwrap();
    let text = &ready.input.text;
    for words in [
        "架空の仕事（wmh:task/T-1@2）",
        "- 対象外：本文",
        "- kbp:K-1の題：要点",
        "- kbp:K-2（影響：小。開くと、この会話は codex に送れなくなる）",
        "（ほかに2件が当てはまる",
        "## 今回の依頼（指示）\n架空の依頼",
    ] {
        assert!(text.contains(words), "{words}がない\n{text}");
    }
    // 送れないものは、あることも伝えない
    assert!(!text.contains("K-3") && !text.contains("K-5"), "{text}");
    assert!(!text.contains("K-2の題"), "{text}");
    assert_eq!(
        rows(&ready),
        [
            "渡 wmh:task/T-1@2 -",
            "渡 kbp:K-1 -",
            "省 kbp:K-2 closes",
            "渡 kbp:K-4 -",
            "省 kbp:K-3 unsendable",
            "省 kbp:K-5 unsendable",
        ]
    );
    let first = ready
        .given
        .iter()
        .find(|item| item.reference.as_deref() == Some("kbp:K-1"));
    let value = &first.unwrap().value;
    assert_eq!(value.enforced.as_ref().unwrap().to_string(), NO_CODEX);
}

/// 依頼の最初のTurnは、Taskを取得できるまで送らない。続きでは、前に渡したものを、確かめられないと添えて渡す
#[test]
fn acz_20_a_task_that_cannot_be_read_is_never_called_absent() {
    let stage = Stage::new();
    let unread = |last| {
        let why = "WMHにつながらない".into();
        Err(Unread { why, last })
    };
    stage.task(unread(Some(Box::new(task(OPEN)))));
    let Err(PrepareError::Materials(why)) = stage.prepare("request") else {
        panic!("送ってしまう");
    };
    assert!(why.contains("WMHにつながらない"), "{why}");
    let ready = stage.prepare("user").unwrap();
    let text = &ready.input.text;
    assert!(text.contains("今は確かめられない：WMHにつながらない") && text.contains("架空の仕事"));
    // いつ確かめた値かも示す
    assert!(
        text.contains("最後に確かめたのは 1970-01-01T00:00:00.000Z"),
        "{text}"
    );
    stage.task(unread(None));
    let ready = stage.prepare("user").unwrap();
    assert!(
        ready
            .input
            .text
            .contains("（取得できなかった：WMHにつながらない）")
    );
    assert!(rows(&ready).is_empty());
}

/// 送れないTaskと、値の分からないTaskでは、送らずに利用者に確かめる（ACZ-23）
#[test]
fn acz_23_a_task_that_cannot_be_sent_stops_the_turn() {
    let stage = Stage::new();
    // 利用者には、送れない設定なのか、確かめられないのかを分けて示す
    for (ai, words) in [(NO_CLAUDE, "送れない設定"), ("", "確かめられない")] {
        stage.task(Ok(task(ai)));
        let Err(PrepareError::ConfirmSend { why, .. }) = stage.prepare("user") else {
            panic!("{ai} 送ってしまう");
        };
        assert!(why.contains(words) && why.contains("claude"), "{why}");
    }
}
