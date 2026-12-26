//! 偽のWMHと、このプロセスの中で動かすサーバー。担当に関わる試験の土台。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_server::desk::actors::{Answer, Registrar, Registry};
use acz_server::desk::http::{self, Hub};
use acz_server::desk::scene::Shared;
use acz_server::desk::web::Web;
use acz_server::desk::{Desk, Here};
use acz_store::{Registration, SystemSource, Ulid, Writer};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::live::*;

pub const USER: &str = "wmh:actor/00000000000000000000000001";
pub const LEAD: &str = "wmh:actor/00000000000000000000000002";

/// 偽のWMH。約束どおり、同じ操作IDの送り直しには、同じ担当を返す。サーバーを始め直しても残る。
#[derive(Clone, Default)]
pub struct Wmh(pub Arc<Mutex<Book>>);

#[derive(Default)]
pub struct Book {
    pub made: BTreeMap<Ulid, String>,
    /// 呼ばれた順の、操作ID、名前、登録する人
    calls: Vec<Registration>,
    /// 次の答え。なければ、登録する
    next: Vec<Answer>,
    /// あれば、登録した後、合図があるまで答えない
    pub stuck: Option<(Sender<()>, Receiver<()>)>,
}

impl Registry for Wmh {
    fn add(&self, ask: &Registration) -> Answer {
        let mut book = self.0.lock().unwrap();
        book.calls.push(ask.clone());
        if !book.next.is_empty() {
            return book.next.remove(0);
        }
        let new = format!(
            "wmh:actor/{}",
            Ulid::from_number(100 + book.made.len() as u128)
        );
        let actor = book.made.entry(ask.op).or_insert(new).clone();
        let stuck = book.stuck.take();
        drop(book);
        if let Some((reached, go)) = stuck {
            reached.send(()).unwrap();
            let _ = go.recv();
        }
        Answer::Made(actor)
    }
}

impl Wmh {
    pub fn calls(&self) -> Vec<Registration> {
        self.0.lock().unwrap().calls.clone()
    }

    pub fn made(&self) -> usize {
        self.0.lock().unwrap().made.len()
    }

    pub fn then(&self, all: &[Answer]) {
        self.0.lock().unwrap().next = all.to_vec();
    }
}

pub fn unknown() -> Answer {
    Answer::Unknown("返事がない".into())
}

/// 動いているサーバー。このプロセスの中で動かすので、偽のWMHを渡せる。
pub struct Stage {
    pub desk: Arc<Desk>,
    _runtime: Runtime,
}

pub fn begin(house: &House, wmh: &Wmh, connected: &[&'static str]) -> Stage {
    begin_with_web(house, wmh, connected, Web::default())
}

/// 画面も配る。
pub fn begin_with_web(house: &House, wmh: &Wmh, connected: &[&'static str], web: Web) -> Stage {
    let runtime = Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"));
    let listener = listener.unwrap();
    let port = listener.local_addr().unwrap().port();
    house.use_port(port.into());
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    std::fs::write(house.at("conf/acz.toml"), format!("port = {port}\n{rest}")).unwrap();
    let settings = acz_store::settings(&house.at("conf")).unwrap();
    let here = Here {
        data: house.root.clone(),
        config: house.at("conf"),
        url: format!("http://127.0.0.1:{port}"),
        screens: vec![],
        remote: None,
        push_broker: false,
        push_hook: false,
        push_grant: Duration::from_secs(3600),
        worktrees: None,
        connected: connected.iter().copied().collect(),
        peers: None,
        sources: Default::default(),
        registrar: Registrar::new(wmh.clone()),
    };
    // 偽のCLIが、`acz` を見つけられるようにする
    let path = std::env::var_os("PATH").unwrap_or_default();
    let shared = Shared::of(Path::new(&acz()), path);
    let writer = Writer::open(&house.root, SystemSource).unwrap();
    let (desk, _) = Desk::open(&here, &shared, &settings, writer, |_| {}).unwrap();
    let desk = Arc::new(desk);
    let hub = Hub::default();
    hub.show(Some(desk.clone()));
    let app = http::local(hub, Arc::new(web));
    runtime.spawn(async move { axum::serve(listener, app).await });
    Stage {
        desk,
        _runtime: runtime,
    }
}

impl Stage {
    /// 待たずに終える。落ちたのと同じく、途中のものは残らない。DBの鍵が外れるまで待つ
    pub fn end(self, house: &House) {
        self.desk.talks.close();
        let users = self.desk.talks.users();
        drop(self);
        let end = Instant::now() + LIMIT;
        while !users.are_gone() || Writer::open(&house.root, SystemSource).is_err() {
            assert!(Instant::now() < end, "鍵が外れない");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// 利用者の担当を結んだ所。初めの会話は、起動のできる、担当のあるリード。`担当` という、権限の少ない役割もある
pub fn house(script: &Script) -> House {
    let house = House::new(Kind::Claude, script);
    house.sql(&format!(
        r#"INSERT INTO settings VALUES ('user_actor', '"{USER}"', 'x');
        INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{LEAD}', 'x' FROM threads;
        INSERT INTO profiles (id, name, created_at) VALUES ('00000000000000000000000050', '担当', 'x');
        INSERT INTO profile_versions SELECT '00000000000000000000000050', 1, '', '', '{{}}', '{{"contact":["starter"]}}', '[]', '{{}}', 'x';
        INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{{}}',
            '{{"start":["same_workspace"],"instruct":["started"],"stop":["started"],"contact":["starter","started"]}}', '[]', '{{}}', 'x'
            FROM profile_versions WHERE profile_id <> '00000000000000000000000050'"#
    ));
    house
}

pub fn idle() -> Script {
    let one = |script: Script| Kind::Claude.begin(script).then("complete");
    (0..4).fold(Script::new(), |script, _| one(script))
}

/// 会話を作る。`more` は、担当の選び方
pub fn add(house: &House, more: Value) -> Told {
    let mut body = json!({ "operation": new_operation(), "workspace": house.one("SELECT id FROM workspaces"),
        "profile": "00000000000000000000000050", "provider": "claude" });
    for (name, value) in more.as_object().unwrap() {
        body[name] = value.clone();
    }
    house.change("POST", "/api/v1/threads", &body)
}

pub fn id(told: &Told) -> String {
    assert_eq!(told.status, 200, "{told:?}");
    let reference = told.body["items"][0]["ref"].as_str().unwrap();
    reference.rsplit('/').next().unwrap().into()
}

pub fn refused(told: &Told, status: u16, code: &str) {
    let got = (told.status, told.body["error"].as_str().unwrap_or_default());
    assert_eq!(got, (status, code), "{told:?}");
}

pub fn say(house: &House, thread: &str, words: &str) {
    let body = json!({ "operation": new_operation(), "text": words });
    let told = house.change("POST", &format!("/api/v1/threads/{thread}/inputs"), &body);
    assert_eq!(told.status, 200, "{told:?}");
}

pub fn attach(house: &House, thread: &str, body: Value) -> Told {
    let mut body = body;
    body["operation"] = json!(new_operation());
    house.change("POST", &format!("/api/v1/threads/{thread}/actor"), &body)
}

pub fn show(house: &House, thread: &str) -> Value {
    house.get(&format!("/api/v1/threads/{thread}"))
}
