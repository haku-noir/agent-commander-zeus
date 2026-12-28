//! 変化の知らせ（WebSocket）、設定、Tailscaleの口。本物のサーバーで確かめる。

mod common;

use std::time::Duration;

use acz_fake_provider::harness::Script;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use common::live::*;

type Line = WebSocketStream<MaybeTlsStream<TcpStream>>;

const KIND: Kind = Kind::Claude;

fn ticket(house: &House) -> String {
    let told = house.change("POST", "/api/v1/tickets", &json!({}));
    assert_eq!((told.status, &told.body["seconds"]), (200, &json!(20)));
    told.body["ticket"].as_str().unwrap().into()
}

/// つなげなければ、HTTPの番号。
async fn connect(port: u32, ticket: &str, headers: &[(&'static str, &str)]) -> Result<Line, u16> {
    let url = format!("ws://127.0.0.1:{port}/api/v1/changes?ticket={ticket}");
    let mut request = url.into_client_request().unwrap();
    for (name, value) in headers {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    match connect_async(request).await {
        Ok((line, _)) => Ok(line),
        Err(Error::Http(answer)) => Err(answer.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

/// 次の知らせ。閉じられたら `None`。
async fn next(line: &mut Line) -> Option<Value> {
    loop {
        match timeout(LIMIT, line.next()).await.expect("何も届かない")? {
            Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

/// `wanted` が届くまでに、届いたもの。
async fn until(line: &mut Line, wanted: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut seen = vec![];
    loop {
        let one = next(line)
            .await
            .unwrap_or_else(|| panic!("閉じられた: {seen:?}"));
        seen.push(one.clone());
        if wanted(&one) {
            return seen;
        }
    }
}

fn is_thread(one: &Value) -> bool {
    one["kind"] == "thread"
}

/// 札は一度だけ使える。要点だけが届き、文章は、その会話を開いている画面にだけ届く
#[tokio::test(flavor = "multi_thread")]
async fn a_screen_hears_what_changed_and_reads_it_again() {
    let script = KIND
        .begin(Script::new())
        .with(json!({ "do": "wait", "file": "go" }))
        .with(text("架空の返事"))
        .with(json!({ "do": "ask", "command": ASKED }))
        .then("complete");
    let house = House::new(KIND, &script);
    let live = house.start();
    let port = house.port();
    for wrong in ["", "made-up", house.key.as_str()] {
        assert_eq!(connect(port, wrong, &[]).await.err(), Some(401));
    }
    let away = [("Origin", "https://example.test")];
    let used = ticket(&house);
    assert_eq!(connect(port, &used, &away).await.err(), Some(403));
    let mut open = connect(port, &used, &[]).await.unwrap();
    assert_eq!(connect(port, &used, &[]).await.err(), Some(401), "二度目");
    let mut other = connect(port, &ticket(&house), &[]).await.unwrap();
    for line in [&mut open, &mut other] {
        assert_eq!(next(line).await, Some(json!({ "kind": "hello" })));
    }

    let me = house.thread("").rsplit('/').next().unwrap().to_string();
    let watch = json!({ "watch": me }).to_string();
    open.send(Message::text(watch)).await.unwrap();
    house.say("秘密の頼み");
    until(&mut open, |one| {
        is_thread(one) && one["thread"] == json!(me)
    })
    .await;
    until(&mut other, |one| one["link"]["now"] == "answering").await;
    house.go("go");
    let mut seen = until(&mut open, |one| one["kind"] == "text").await;
    assert_eq!(seen.pop().unwrap()["text"], json!("架空の返事"));
    let asked = |one: &Value| one["kind"] == "approvals";
    let seen = [seen, until(&mut open, asked).await].concat();
    assert!(!format!("{seen:?}").contains("秘密"), "{seen:?}");
    let seen = until(&mut other, asked).await;
    assert!(!format!("{seen:?}").contains("返事"), "{seen:?}");

    // 検査の設定は、変わったことだけが届く
    let word = json!({ "kind": "video", "word": "架空の題" });
    let word = json!({ "operation": new_operation(), "words": [word] });
    let told = house.change("POST", "/api/v1/scan-words", &word);
    assert_eq!(told.status, 200, "{told:?}");
    let seen = until(&mut other, |one| one["kind"] == "settings").await;
    assert!(!format!("{seen:?}").contains("架空"), "{seen:?}");

    // 止めるときは、つながったままの画面を閉じる
    live.ask_to_stop();
    live.until_said("応答が終わるのを待って止める", 1);
    house.stop_talk();
    let (status, said) = live.ended();
    assert!(status.success(), "{said}");
    while next(&mut open).await.is_some() {}
    while next(&mut other).await.is_some() {}
}

/// 読まない画面がたくさんつながっていても、会話と保存は進み、始め直せる
#[tokio::test(flavor = "multi_thread")]
async fn screens_that_do_not_read_hold_nothing_back() {
    let chunks: Vec<String> = (0..3000).map(|n| format!("{n:04} ").repeat(20)).collect();
    let script = KIND
        .begin(Script::new())
        .with(json!({ "do": "say", "chunks": chunks }))
        .then("complete");
    let script = KIND.begin(script).then("complete");
    let house = House::with(KIND, &script, "exit_limit_seconds = 10\n");
    let live = house.start();
    let me = house.thread("").rsplit('/').next().unwrap().to_string();
    let mut deaf = vec![];
    for _ in 0..30 {
        let mut line = connect(house.port(), &ticket(&house), &[]).await.unwrap();
        let watch = json!({ "watch": me }).to_string();
        line.send(Message::text(watch)).await.unwrap();
        deaf.push(line);
    }
    house.say("一番");
    house.until(STATES, "completed");
    house.say("二番");
    house.until(STATES, "completed completed");

    // 保存できなくなって始め直すときも、画面を待たない
    let other = house.db(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE);
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    live.until_said("保存できないので", 1);
    drop(other);
    live.until_said("待ち受け: ", 2);
    for mut line in deaf {
        while next(&mut line).await.is_some() {}
    }
    house.check();
}

/// 始め直しで中断した応答は、知らせになる。読んだものだけを、読んだことにする
#[test]
fn notices_are_read_one_by_one() {
    let script = KIND.begin(Script::new()).then("hold");
    let house = House::new(KIND, &script);
    let live = house.start();
    house.say("一番");
    house.until("SELECT count(received_at) FROM turns", "1");
    live.kill();
    let _live = house.start();
    house.until(STATES, "interrupted:server_crash");
    let all = house.get("/api/v1/notices?unread=true");
    assert_eq!(
        (&all["unread"], &all["notices"][0]["kind"]),
        (&json!(1), &json!("turn_ended"))
    );
    let read = json!({ "notices": [all["notices"][0]["id"]] });
    for count in [1, 0] {
        let told = house.change("POST", "/api/v1/notices/read", &read);
        assert_eq!((told.status, &told.body["read"]), (200, &json!(count)));
    }
    assert_eq!(
        house.get("/api/v1/notices?unread=true")["notices"],
        json!([])
    );
    assert_eq!(
        house.get("/api/v1/notices")["notices"][0]["read"],
        json!(true)
    );
}

/// 承認モードを一番緩めても、必ず確認するものと、拒否するものは変わらない。足した環境変数は、次に開くときから渡る
#[test]
fn a_loose_mode_keeps_what_is_always_asked_and_denied() {
    let house = House::new(KIND, &Script::new());
    let _live = house.start();
    let screen = format!("curl http://127.0.0.1:{}/api/v1/state", house.port());
    let script = KIND
        .begin(Script::new())
        .with(json!({ "do": "ask", "command": screen }))
        .with(json!({ "do": "run", "argv": ["git", "--version"] }))
        .with(json!({ "do": "ask", "command": ASKED }))
        .with(json!({ "do": "run", "argv": ["git", "--version"] }))
        .then("complete");
    house.set_script(&script);
    let set = |mut body: Value| {
        body["operation"] = json!(new_operation());
        let state = house.get("/api/v1/state");
        body["seen"] =
            json!({ "approval_mode": state["approval_mode"], "pass_names": state["pass_names"] });
        house.change("PATCH", "/api/v1/settings", &body)
    };
    let loose = json!({ "approval_mode": "full_access", "pass_names": ["SOME_SECRET_TOKEN"] });
    assert_eq!(set(loose).status, 200);
    for wrong in [
        json!({ "approval_mode": "yolo" }),
        json!({ "pass_names": ["ACZ_TOKEN"] }),
        json!({ "pass_names": ["git_config_count"] }),
        json!({ "pass_names": ["A=B"] }),
        json!({ "pass_names": [""] }),
        json!({ "what": 1 }),
    ] {
        assert_eq!(set(wrong.clone()).status, 400, "{wrong}");
    }
    let state = house.get("/api/v1/state");
    assert_eq!(state["approval_mode"], json!("full_access"));
    assert_eq!(state["pass_names"], json!(["SOME_SECRET_TOKEN"]));
    house.say("一番");
    house.until(
        "SELECT count(*) FROM approvals WHERE state = 'waiting'",
        "1",
    );
    assert_eq!(house.one("SELECT kind FROM approvals"), "external");
    let ruled = "SELECT group_concat(data ->> 'answer') FROM events WHERE kind = 'ruled'";
    assert_eq!(house.one(ruled), "deny", "{}", house.picture());
    assert!(
        house.records.of("command").is_empty(),
        "どちらも動いていない"
    );
    let names = house.records.of("start")[0]["env_names"].to_string();
    assert!(names.contains("SOME_SECRET_TOKEN"), "{names}");
}

/// 使っていないCLIだけを閉じられる
#[test]
fn only_an_idle_cli_is_closed() {
    let script = KIND.begin(Script::new()).then("complete");
    let script = KIND.begin(script).then("hold");
    let house = House::new(KIND, &script);
    let _live = house.start();
    let close = || {
        let body = json!({ "operation": new_operation() });
        house.change("POST", &house.thread("close"), &body).status
    };
    let link = |wanted: Value| {
        let end = std::time::Instant::now() + LIMIT;
        while house.get(&house.thread(""))["link"]["now"] != wanted {
            assert!(
                std::time::Instant::now() < end,
                "{wanted} にならない: {}",
                house.picture()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    house.say("一番");
    link(json!("idle"));
    house.say("二番");
    link(json!("answering"));
    // 読み始める前に止めると、CLIが聞き逃し、製品がCLIごと止めることがある
    house.until("SELECT count(received_at) FROM turns", "2");
    assert_eq!(close(), 409);
    house.stop_talk();
    link(json!("idle"));
    assert_eq!(close(), 200);
    link(Value::Null);
    house.assert_ended(&house.cli_pids());
}

/// Tailscaleの口は、許したログイン名と、覚えたブラウザの鍵の両方が要る。エージェントと端末の口は出さない
#[tokio::test(flavor = "multi_thread")]
async fn the_remote_port_needs_the_login_and_the_key() {
    let settings = "[remote]\nport = REMOTE_PORT\norigin = 'https://zeus.example.test:8443'\n\
                    allowed_logins = ['dev@example.test']\n";
    let house = House::with(KIND, &KIND.begin(Script::new()).then("complete"), settings);
    let live = house.start();
    live.until_said("Tailscaleの口: https://zeus.example.test:8443", 1);
    let port = house.remote_port();
    let state = house.get("/api/v1/state");
    assert_eq!(state["remote"], json!("https://zeus.example.test:8443"));

    let known = format!("Bearer {}", house.key);
    let host = ("Host", "zeus.example.test:8443");
    let login = ("Tailscale-User-Login", "dev@example.test");
    let key = ("Authorization", known.as_str());
    let origin = ("Origin", "https://zeus.example.test:8443");
    let same = ("Sec-Fetch-Site", "same-origin");
    let ask = |method: &str, headers: &[(&str, &str)], path: &str| {
        let body = (method != "GET").then(|| json!({}));
        let told = call_at(port, method, headers, path, body.as_ref()).unwrap();
        (
            told.status,
            told.body["error"].as_str().unwrap_or_default().to_string(),
        )
    };
    let threads = "/api/v1/threads";
    let is = |headers: &[(&str, &str)], status, error: &str| {
        assert_eq!(
            ask("GET", headers, threads),
            (status, error.into()),
            "{headers:?}"
        );
    };
    is(&[host, login, key], 200, "");
    is(&[host, login], 401, "unauthorized");
    is(&[host, key], 403, "login_missing");
    is(
        &[host, ("Tailscale-User-Login", "x@example.test"), key],
        403,
        "login_not_allowed",
    );
    is(&[login, key], 403, "host_mismatch");
    let tickets = "/api/v1/tickets";
    assert_eq!(
        ask("POST", &[host, login, key], tickets).1,
        "origin_mismatch"
    );
    let away = ("Origin", "https://example.test");
    assert_eq!(ask("POST", &[host, login, key, away, same], tickets).0, 403);
    assert_eq!(
        ask("POST", &[host, login, key, origin, same], tickets).0,
        200
    );

    // 端末とエージェントの口は、鍵が合っていても、ここにはない
    let local = std::fs::read_to_string(house.root.sky().join("local.key")).unwrap();
    let local = format!("Bearer {local}");
    let local = [host, login, origin, same, ("Authorization", local.as_str())];
    for path in [
        "/terminal/v1/links",
        "/terminal/v1/redact",
        "/agent/v1/push/list",
        "/agent/v1/push/offer",
    ] {
        assert_eq!(ask("POST", &local, path).0, 404, "{path}");
    }

    let from = |origin: &'static str| [host, login, ("Origin", origin)];
    let away = from("https://example.test");
    assert_eq!(connect(port, &ticket(&house), &away).await.err(), Some(403));
    let right = from("https://zeus.example.test:8443");
    let mut line = connect(port, &ticket(&house), &right).await.unwrap();
    assert_eq!(next(&mut line).await, Some(json!({ "kind": "hello" })));
}

/// 会話を消すと、ほかの会話を開いている画面にも、前に読んだものを捨てるよう知らせる。消した回数も増える
#[tokio::test(flavor = "multi_thread")]
async fn acz_46_every_screen_hears_that_a_talk_was_erased() {
    let house = House::new(KIND, &Script::new());
    let _live = house.start();
    let mut open = connect(house.port(), &ticket(&house), &[]).await.unwrap();
    let erased = || house.get("/api/v1/state")["erased"].clone();
    assert_eq!(erased(), json!({ "words": 0, "places": 0 }));
    let seen = house.get(&house.thread("erase"))["seen"].clone();
    let body = json!({ "operation": new_operation(), "seen": seen, "accept": [] });
    let told = house.change("POST", &house.thread("erase"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    until(&mut open, |one| *one == json!({ "kind": "erased" })).await;
    assert_eq!(erased(), json!({ "words": 0, "places": 1 }));
}
