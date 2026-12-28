//! サーバーの試験の土台。`Desk` は許可の判断だけ、`live` は本物の実行ファイル。データはすべて一時フォルダに置く。
#![allow(dead_code)]

pub mod live;
pub mod outside;
pub mod real;
pub mod wmh;

use std::path::{Path, PathBuf};

use acz_fake_provider::harness::Folder;
use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{
    Ask as Question, AskId, EnvVars, Item, Permission, Shell, ToolAct,
};
use acz_rules::{Act, Op, Source, ThreadId, TurnSet};
use acz_runner::{Gate, Heard, OpenAs, Ruling, Starts};
use acz_server::desk::Here;
use acz_server::desk::gate::RuleGate;
use acz_store::{
    Answer, Applied, ApprovalKind, Content, DataRoot, GitPlace, NewProfile, NewThread,
    NewWorkspace, Opens, Operation, ProfileContent, Reader, SystemSource, Ulid, With, Writer,
};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Told {
    Allow,
    Ask(ApprovalKind),
    Deny,
}

/// 会話が一つある所。`work` が作業フォルダ、`app-data` がデータの根元。
pub struct Desk {
    pub work: PathBuf,
    pub data: PathBuf,
    pub who: ThreadId,
    pub writer: Writer,
    here: Here,
    gate: RuleGate,
    ops: u128,
    // DBを開いているものより、後に捨てる
    pub dir: Folder,
}

pub fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn shell(command: &str) -> ToolAct {
    ToolAct::Shell {
        command: command.into(),
        shell: Shell::Posix,
        cwd: ShellOrigin::Session,
    }
}

pub fn mcp(server: &str, tool: &str) -> ToolAct {
    ToolAct::Mcp {
        server: server.into(),
        tool: tool.into(),
    }
}

pub fn made(done: Applied) -> Ulid {
    let (Applied::First(items) | Applied::Again(items)) = done;
    let id = items[0].reference.rsplit('/').next();
    id.unwrap().parse().unwrap()
}

impl Desk {
    pub fn new() -> Self {
        Self::with(|_| {})
    }

    pub fn with(change: impl FnOnce(&mut Here)) -> Self {
        let dir = Folder::new();
        let (work, data) = (dir.path().join("work"), dir.path().join("app-data"));
        for path in [&work.join("src"), &data, &dir.path().join("elsewhere/deep")] {
            std::fs::create_dir_all(path).unwrap();
        }
        let root = DataRoot::new(data.clone()).unwrap();
        let writer = Writer::create(&root, SystemSource).unwrap();
        let mut here = Here {
            data: root.clone(),
            config: dir.path().join("config"),
            url: "http://127.0.0.1:4399".into(),
            screens: vec!["127.0.0.1:4399".into()],
            remote: None,
            push_broker: true,
            push_hook: true,
            push_grant: std::time::Duration::from_secs(4 * 3600),
            worktrees: None,
            connected: Default::default(),
            peers: None,
            sources: Default::default(),
            registrar: Default::default(),
        };
        change(&mut here);
        let gate = RuleGate::new(here.clone(), Reader::open(&root).unwrap());
        let mut desk = Self {
            dir,
            work,
            data,
            who: ThreadId(0),
            writer,
            here,
            gate,
            ops: 0,
        };
        let profile = NewProfile {
            name: "試験".into(),
            content: ProfileContent::default(),
        };
        let added = desk.writer.add_profile(&operation(9999), &profile);
        added.unwrap();
        desk.who = desk.another_talk("work");
        std::fs::create_dir_all(desk.here.scratch(desk.who)).unwrap();
        desk.open(false);
        desk
    }

    pub fn here(&self) -> &Here {
        &self.here
    }

    fn place(&mut self, name: &str, git: Option<GitPlace>) -> Ulid {
        let new = NewWorkspace {
            name: name.into(),
            path: self.dir.path().join(name).to_string_lossy().into_owned(),
            git,
        };
        self.ops += 1;
        let operation = operation(self.ops);
        made(self.writer.add_workspace(&operation, &new).unwrap())
    }

    pub fn another_talk(&mut self, place: &str) -> ThreadId {
        let new = NewThread {
            title: None,
            workspace: self.place(place, None),
            profile: None,
            provider: Some("claude".into()),
            model: None,
            effort: None,
        };
        self.ops += 1;
        let operation = operation(self.ops);
        ThreadId(made(self.writer.add_thread(&operation, &new).unwrap()).number())
    }

    /// 会話の作業場所だけを替える。CLIは開き直さない。
    pub fn move_to(&mut self, name: &str) {
        let to = self.place(name, None);
        self.sql(&format!("UPDATE threads SET workspace_id = '{to}'"));
    }

    /// 作業フォルダを、Gitのリポジトリとして登録し直す。
    pub fn make_git(&mut self) {
        let git = GitPlace {
            worktree: false,
            roots: vec!["1".repeat(40)],
            cut: false,
        };
        self.place("work", Some(git));
    }

    pub fn sql(&self, sql: &str) {
        let db = rusqlite::Connection::open(self.data.join("main/sky/acz.sqlite3")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(20)).unwrap();
        db.execute_batch(sql).unwrap();
    }

    pub fn one(&self, sql: &str) -> String {
        let db = rusqlite::Connection::open(self.data.join("main/sky/acz.sqlite3")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(20)).unwrap();
        db.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// 利用者の入力を、送ったところまで進める。
    pub fn say_and_send(&mut self, body: &str) {
        self.send_from(Source::User, body);
    }

    /// 利用者か、WMHとKBPの知らせを、送ったところまで進める。
    pub fn send_from(&mut self, source: Source, body: &str) {
        let content = Content {
            body: Some(body.into()),
            origin: (source != Source::User).then(|| "wmh:question/1".into()),
            ..Content::default()
        };
        self.send(source, content);
    }

    /// 添付を添えた利用者の入力を、送ったところまで進める。
    pub fn say_with_files(&mut self, body: &str, files: &[Ulid]) {
        let content = Content {
            body: Some(body.into()),
            attachments: files.to_vec(),
            ..Content::default()
        };
        self.send(Source::User, content);
    }

    /// 待たせるだけで、送らない。
    pub fn queue_with_files(&mut self, body: &str, files: &[Ulid]) {
        let content = Content {
            body: Some(body.into()),
            attachments: files.to_vec(),
            ..Content::default()
        };
        self.arrive(Source::User, content);
    }

    fn send(&mut self, source: Source, content: Content) {
        self.arrive(source, content);
        self.send_waiting();
    }

    fn arrive(&mut self, source: Source, content: Content) {
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let who = self.who;
        let arrive = |new: &mut acz_store::Fresh<'_, '_>| Op::Arrive {
            input: new.input(source),
            duplicate: false,
        };
        self.writer.turn(who, arrive, &with).unwrap();
    }

    /// 待っている入力を、送ったところまで進める。
    pub fn send_waiting(&mut self) {
        let none = With::default();
        let who = self.who;
        let prepared = self
            .writer
            .turn(who, |new| Op::Prepare { prep: new.prep() }, &none);
        let Answer::Changed { then, .. } = prepared.unwrap() else {
            panic!("準備できない");
        };
        let prep = then.into_iter().find_map(|(_, act)| match act {
            Act::Prepare { prep, .. } => Some(prep),
            _ => None,
        });
        let commit = |new: &mut acz_store::Fresh<'_, '_>| Op::Commit {
            prep: prep.unwrap(),
            token: new.token(),
            left_out: TurnSet::default(),
        };
        self.writer.turn(who, commit, &none).unwrap();
    }

    pub fn open(&self, resumed: bool) {
        let reader = Reader::open(&DataRoot::new(self.data.clone()).unwrap()).unwrap();
        let facts = reader.gate_facts(self.who).unwrap().unwrap();
        let given = self.here.given(self.who, "claude", facts.actor.as_deref());
        let open = &OpenAs {
            env: EnvVars::new(given),
            cwd: facts.place.into(),
            provider: "claude".into(),
            model: None,
            effort: None,
            instructions: None,
            writable: vec![],
            web_search: false,
            stamp: String::new(),
        };
        self.gate.hear(self.who, Heard::Opened { resumed, open });
    }

    pub fn answer_ended(&self) {
        self.gate.hear(self.who, Heard::AnswerEnded);
    }

    /// 道具の呼び出しが、会話に出た。
    pub fn call(&self, id: &str, input: Value, act: ToolAct) {
        let item = Item::ToolCall {
            call_id: id.into(),
            name: "Bash".into(),
            input,
            act,
        };
        self.gate.hear(self.who, Heard::Tool(&item));
    }

    pub fn result(&self, id: &str, failed: Option<bool>, permission: Permission) {
        let item = Item::ToolResult {
            call_id: id.into(),
            output: json!("Shell cwd was reset to worktree"),
            failed,
            permission,
        };
        self.gate.hear(self.who, Heard::Tool(&item));
    }

    fn ruling(&self, call_id: &str, act: &ToolAct, raw: Value) -> Ruling {
        self.judged(call_id, act, raw).0
    }

    /// 許したときに中を読む、送らない場所の数。決められなければ `None`
    pub fn opens(&self, act: &ToolAct) -> Option<usize> {
        match self.judged("c", act, json!({})).1 {
            Opens::Places(all) => Some(all.len()),
            Opens::Unclear => None,
        }
    }

    pub fn opens_unasked(&self, act: &ToolAct) -> Option<usize> {
        match self.gate.unasked(self.who, act, &json!({})) {
            Opens::Places(all) => Some(all.len()),
            Opens::Unclear => None,
        }
    }

    fn judged(&self, call_id: &str, act: &ToolAct, raw: Value) -> (Ruling, Opens, Option<Starts>) {
        let ask = Question {
            id: AskId("q".into()),
            of: None,
            call_id: call_id.into(),
            tool: "tool".into(),
            act: act.clone(),
            outside: None,
            raw,
        };
        self.gate.judge(self.who, &ask)
    }

    /// 尋ねるときに画面へ出す、コマンドが始まる場所。
    pub fn starts(&self, act: &ToolAct) -> Option<Starts> {
        self.judged("c", act, json!({})).2
    }

    pub fn rule_as(&self, call_id: &str, act: &ToolAct) -> Told {
        told(self.ruling(call_id, act, json!({})))
    }

    pub fn rule_raw(&self, act: &ToolAct, raw: Value) -> Told {
        told(self.ruling("c", act, raw))
    }

    pub fn rule(&self, act: &ToolAct) -> Told {
        self.rule_as("c", act)
    }

    /// 尋ねるわけ。
    pub fn why(&self, act: &ToolAct) -> String {
        match self.ruling("c", act, json!({})) {
            Ruling::AskPerson { reasons, .. } => reasons.join("\n"),
            other => panic!("{other:?}"),
        }
    }
}

fn told(ruling: Ruling) -> Told {
    match ruling {
        Ruling::Allow => Told::Allow,
        Ruling::Deny { reason } => {
            assert!(!reason.is_empty(), "拒否には、わけを添える");
            Told::Deny
        }
        Ruling::AskPerson { kind, reasons } => {
            assert!(!reasons.is_empty(), "尋ねるときは、わけを添える");
            Told::Ask(kind)
        }
    }
}

pub fn operation(number: u128) -> Operation<'static> {
    static INPUT: Value = Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "make",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}
