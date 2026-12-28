//! 会話からの操作の入口（7章、11章）。本物の `Desk` に、試験のための操作だけをつなぐ。

mod common;

use std::sync::Arc;
use std::time::Duration;

use acz_fake_provider::harness::Script;
use acz_rules::{MessageKind, MessageOp, ThreadId};
use acz_server::desk::agents::{Agent, Asked, Claims, Done};
use acz_server::desk::http::{Body, Hub, Json, Refused, whole};
use acz_server::desk::scene::Shared;
use acz_server::desk::{Desk, Here};
use acz_store::{NewThread, Operation, SystemSource, Ulid, Writer};
use axum::Router;
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use common::live::*;

// ── 試験の操作 ──

#[derive(Clone, Deserialize, Serialize)]
struct Mail {
    to: String,
    request: bool,
}

fn id(text: &str) -> ThreadId {
    ThreadId(text.parse::<Ulid>().unwrap().number())
}

async fn send(agent: Agent, Body(asked): Body<Asked<Mail>>) -> Result<Json<Done>, Refused> {
    let done = agent.change("send", asked, |acting, mail| {
        let kind = match mail.request {
            true => MessageKind::Request { confirm: false },
            false => MessageKind::Notice,
        };
        let to = id(&mail.to);
        acting.message(
            |id, from| MessageOp::Send { id, kind, from, to },
            "本文",
            None,
        )
    });
    done.await.map(Json)
}

async fn stop(agent: Agent, Body(asked): Body<Asked<Mail>>) -> Result<Json<Done>, Refused> {
    let done = agent.change("stop", asked, |acting, mail| acting.stop(id(&mail.to)));
    done.await.map(Json)
}

async fn who(agent: Agent, Body(claims): Body<Claims>) -> Result<Json<Value>, Refused> {
    let read = agent.read(claims, |_, me, _| Ok(Ulid::from_number(me.0).to_string()));
    Ok(Json(json!({ "me": read.await? })))
}

// ── 場面 ──

struct Stage {
    // 口を動かすものから捨てる。`house` が持つフォルダは、DBを開いている `desk` より後
    _runtime: tokio::runtime::Runtime,
    desk: Arc<Desk>,
    house: House,
    port: u32,
}

const LEADING: &str = r#"{"instruct":["same_workspace"],"stop":["same_workspace"]}"#;

/// 同じ場所の会話が三つ。初めの会話は、応答中で止まっている。
fn stage() -> (Stage, [String; 3]) {
    let house = House::new(
        Kind::Claude,
        &Kind::Claude.begin(Script::new()).then("hold"),
    );
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let workspace = house.one("SELECT id FROM workspaces").parse().unwrap();
    for number in [77, 78] {
        let new = NewThread {
            title: Some("ほかの会話の題".into()),
            workspace,
            profile: None,
            provider: Some("claude".into()),
            model: None,
            effort: None,
        };
        let operation = Operation {
            id: Ulid::from_number(number),
            name: "thread",
            caller: "test",
            input: &Value::Null,
        };
        writer.add_thread(&operation, &new).unwrap();
    }
    drop(writer);
    permit(&house, LEADING);
    house.say_offline("始めて");

    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    std::fs::write(house.at("conf/acz.toml"), format!("port = 1\n{rest}")).unwrap();
    let settings = acz_store::settings(&house.at("conf")).unwrap();
    let here = Here {
        data: house.root.clone(),
        config: house.at("conf"),
        url: "http://127.0.0.1:1".into(),
        screens: vec![],
        remote: None,
        push_broker: false,
        push_hook: false,
        push_grant: Duration::from_secs(3600),
        worktrees: None,
        connected: Default::default(),
        peers: None,
        sources: Default::default(),
        registrar: Default::default(),
    };
    let shared = Shared::of(&house.at("bin/git-remote-acz"), "");
    let writer = Writer::open(&house.root, SystemSource).unwrap();
    let (desk, _) = Desk::open(&here, &shared, &settings, writer, |_| {}).unwrap();
    let desk = Arc::new(desk);
    let hub = Hub::default();
    hub.show(Some(desk.clone()));
    let app = Router::new()
        .route("/send", post(send))
        .route("/stop", post(stop))
        .route("/who", post(who))
        // 本物の口と同じく、本文を受け取り終えてから断る。先に閉じると、断った答えが届かないことがある
        .layer(axum::middleware::from_fn(whole))
        .with_state(hub);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port().into();
    runtime.spawn(async move { axum::serve(listener, app).await });
    house.until("SELECT count(received_at) FROM turns", "1");
    let all = house.one("SELECT group_concat(id) FROM (SELECT id FROM threads ORDER BY id)");
    let first = Ulid::from_number(house.who.0).to_string();
    let mut others = all.split(',').filter(|id| *id != first).map(String::from);
    let all = [
        first.clone(),
        others.next().unwrap(),
        others.next().unwrap(),
    ];
    let stage = Stage {
        house,
        desk,
        port,
        _runtime: runtime,
    };
    (stage, all)
}

/// 会話のProfileの権限を、今すぐ変える。
fn permit(house: &House, permissions: &str) {
    house.sql(&format!(
        "INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{{}}', '{permissions}', '[]', '{{}}', 'x'
         FROM profile_versions ORDER BY version DESC LIMIT 1"
    ));
}

impl Stage {
    fn call(&self, key: &str, path: &str, body: &Value) -> Told {
        let key = format!("Bearer {key}");
        let headers = [("Authorization", key.as_str())];
        call_at(self.port, "POST", &headers, path, Some(body)).unwrap()
    }

    fn messages(&self) -> String {
        self.house
            .one("SELECT (SELECT count(*) FROM messages) || (SELECT count(*) FROM requests WHERE operation = 'send')")
    }
}

fn mail(operation: &str, to: &str, request: bool) -> Value {
    json!({ "operation": operation, "ask": { "to": to, "request": request } })
}

const MISSING: &str = "00000000000000000000000009";

/// 鍵 → 名乗り → 送り直し → 権限 → 保存の順。断った答えから、ほかの会話のことは分からない
#[test]
fn acz_15_38_an_agent_acts_only_as_itself_and_only_as_permitted() {
    let (stage, [me, peer, third]) = stage();
    let (mine, _mine) = stage.desk.keys.give(id(&me)).unwrap();
    let (other, _other) = stage.desk.keys.give(id(&third)).unwrap();
    let is = |told: Told, status: u16, code: &str| {
        assert_eq!(
            (told.status, &told.body["error"]),
            (status, &json!(code)),
            "{told:?}"
        );
    };

    // どの会話かは、鍵だけから決まる
    assert_eq!(
        stage.call(&mine, "/who", &json!({})).body,
        json!({ "me": me })
    );
    is(
        stage.call("no-such-key", "/who", &json!({})),
        401,
        "unauthorized",
    );
    let own = format!("acz:thread/{me}");
    let claims = json!({ "actor": own, "reader": "ai:claude" });
    assert_eq!(stage.call(&mine, "/who", &claims).status, 200);
    is(stage.call(&other, "/who", &claims), 403, "not_permitted");

    let first = new_operation();
    let told = stage.call(&mine, "/send", &mail(&first, &peer, true));
    assert_eq!(
        (told.status, &told.body["again"]),
        (200, &json!(false)),
        "{told:?}"
    );
    assert_eq!(stage.messages(), "11");
    let given = told.body["items"].clone();

    // 送り直しには、前の返事。名乗りを替えたものと、ほかの会話からのものには、前の返事を渡さない
    let told = stage.call(&mine, "/send", &mail(&first, &peer, true));
    assert_eq!(
        (&told.body["again"], &told.body["items"]),
        (&json!(true), &given)
    );
    let mut named = mail(&first, &peer, true);
    named["claims"] = json!({ "actor": "wmh:actor/1" });
    let told = stage.call(&mine, "/send", &named);
    assert!(told.body.get("items").is_none());
    is(told, 403, "not_permitted");
    named["claims"] = json!({ "reader": "ai:codex" });
    is(stage.call(&mine, "/send", &named), 403, "not_permitted");
    let told = stage.call(&other, "/send", &mail(&first, &peer, true));
    assert!(told.body.get("items").is_none());
    is(told, 409, "op_mismatch");
    is(
        stage.call(&mine, "/send", &mail(&first, &third, true)),
        409,
        "op_mismatch",
    );

    // 権限を下げた直後から断る。済ませた操作の返事は、下げた後も同じ
    permit(&stage.house, r#"{"stop":["same_workspace"]}"#);
    let next = new_operation();
    is(
        stage.call(&mine, "/send", &mail(&next, &peer, true)),
        403,
        "not_permitted",
    );
    let told = stage.call(&mine, "/send", &mail(&first, &peer, true));
    assert_eq!((told.status, &told.body["items"]), (200, &given));

    // 何もできない相手は、今のプロバイダに送れる会話なら「権限がない」
    permit(&stage.house, r#"{"contact":["starter"]}"#);
    for path in ["/send", "/stop"] {
        let told = stage.call(&mine, path, &mail(&next, &third, false));
        assert!(!told.body.to_string().contains("ほかの会話の題"));
        is(told, 403, "not_permitted");
    }
    // 送れない会話なら、ない相手と、文字まで同じ答え。値を確かめたことのないものを読んだ会話も、送れない
    let deny = r#"{"all":"allow","except":{"claude":"deny"}}"#;
    let set = format!("UPDATE threads SET ai = '{deny}' WHERE id = '{peer}'");
    stage.house.sql(&set);
    for path in ["/send", "/stop"] {
        let told = |to: &str| stage.call(&mine, path, &mail(&next, to, false));
        assert_eq!(told(&peer), told(MISSING));
        is(told(&peer), 404, "not_found");
        assert!(!told(&peer).body.to_string().contains("ほかの会話の題"));
    }
    assert_eq!(stage.messages(), "11");
    permit(&stage.house, LEADING);
    let told = stage.call(&mine, "/send", &mail(&next, &peer, true));
    assert_eq!(
        (told.status, &told.body["again"]),
        (200, &json!(false)),
        "断った操作IDで行える"
    );
    stage.desk.talks.close();
}

/// 権限のない停止では、相手の応答は止まらない
#[test]
fn acz_15_a_stop_that_is_not_permitted_stops_nothing() {
    let (stage, [me, peer, _]) = stage();
    let (key, _held) = stage.desk.keys.give(id(&peer)).unwrap();
    permit(&stage.house, r#"{"instruct":["same_workspace"]}"#);
    let ask = mail(&new_operation(), &me, false);
    let told = stage.call(&key, "/stop", &ask);
    assert_eq!(
        (told.status, &told.body["error"]),
        (403, &json!("not_permitted"))
    );
    let state = "SELECT state || (SELECT count(*) FROM thread_holds) FROM turns";
    assert_eq!(stage.house.one(state), "sent0");
    assert!(stage.house.records.of("signal").is_empty());

    permit(&stage.house, LEADING);
    let told = stage.call(&key, "/stop", &ask);
    assert_eq!(told.status, 200, "{told:?}");
    stage
        .house
        .until("SELECT state || why FROM turns", "interruptedstopped");
    let held = "SELECT reason || (peer = '' || (SELECT stopped_by FROM turns)) FROM thread_holds";
    assert_eq!(stage.house.one(held), "stopped1");
    stage.desk.talks.close();
}
