//! 端末を足すと外す（11章、ACZ-53、ACZ-54）。本物のサーバーで確かめる。

mod common;

use std::sync::Barrier;
use std::time::Duration;

use acz_fake_provider::harness::Script;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use common::live::*;

const REMOTE: &str = "[remote]\nport = REMOTE_PORT\norigin = 'https://zeus.example.test:8443'\n\
                      allowed_logins = ['dev@example.test']\n";
const URL: &str = "https://zeus.example.test:8443";

fn house() -> House {
    House::with(Kind::Claude, &Script::new(), REMOTE)
}

fn bearer(key: &str) -> String {
    format!("Bearer {key}")
}

/// `key` のブラウザから呼ぶ。
fn ask(house: &House, key: &str, method: &str, path: &str) -> Told {
    let key = bearer(key);
    let body = (method != "GET").then(|| json!({ "operation": new_operation() }));
    let headers = [("Authorization", key.as_str())];
    house
        .call(method, &headers, path, body.as_ref())
        .expect("返事がない")
}

/// 番号を出す。
#[track_caller]
fn number(house: &House, key: &str) -> String {
    let headers = [("Authorization", &*bearer(key))];
    let told = house.call(
        "POST",
        &headers,
        "/api/v1/browser-numbers",
        Some(&json!({})),
    );
    let told = told.unwrap();
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(
        (&told.body["seconds"], &told.body["url"]),
        (&json!(120), &json!(URL))
    );
    let number = told.body["number"].as_str().unwrap();
    assert!(number.len() == 8 && number.bytes().all(|b| b.is_ascii_digit()));
    number.into()
}

/// 鍵なしで、番号を入れる。
fn enter(house: &House, code: &str) -> Told {
    let body = json!({ "code": code, "name": "架空の端末" });
    house
        .post(None, "/api/v1/browsers", &body)
        .expect("返事がない")
}

/// 入れて、その端末の鍵。
#[track_caller]
fn added(house: &House, code: &str) -> String {
    let told = enter(house, code);
    assert_eq!(told.status, 200, "{told:?}");
    told.body["key"].as_str().unwrap().into()
}

#[track_caller]
fn refused(house: &House, code: &str) -> String {
    let told = enter(house, code);
    assert_eq!(told.status, 401, "{told:?}");
    told.body["message"].as_str().unwrap().into()
}

/// 違う番号。
fn other(number: &str) -> String {
    let n: u32 = number.parse().unwrap();
    format!("{:08}", (n + 1) % 100_000_000)
}

fn list(house: &House, key: &str) -> Value {
    let told = ask(house, key, "GET", "/api/v1/browsers");
    assert_eq!(told.status, 200, "{told:?}");
    told.body
}

fn id_of(house: &House, key: &str) -> String {
    let all = list(house, key);
    let mine = all["browsers"].as_array().unwrap().iter();
    let mine = mine
        .filter(|one| one["me"] == json!(true))
        .map(|one| &one["id"]);
    let mine: Vec<_> = mine.collect();
    assert_eq!(mine.len(), 1, "{all}");
    mine[0].as_str().unwrap().into()
}

fn remove(house: &House, by: &str, id: &str) -> Told {
    ask(house, by, "POST", &format!("/api/v1/browsers/{id}/remove"))
}

fn count(house: &House, key: &str) -> usize {
    list(house, key)["browsers"].as_array().unwrap().len()
}

/// ACZ-54：番号は、一度だけ使える。DBにも記録にも残らない
#[test]
fn acz_54_a_number_adds_one_device_once() {
    let house = house();
    let live = house.start();
    let code = number(&house, &house.key);
    let waiting = list(&house, &house.key)["number"].clone();
    assert_eq!(waiting["state"], "waiting", "{waiting}");
    assert!(waiting["seconds"].as_u64().unwrap() <= 120);
    let wrong = refused(&house, &other(&code));
    let key = added(&house, &code);
    assert_eq!(ask(&house, &key, "GET", "/api/v1/threads").status, 200);
    // 使った後も、違う番号も、同じ文で断る
    assert_eq!(refused(&house, &code), wrong);
    let all = list(&house, &house.key);
    let used = json!({ "state": "used", "name": "架空の端末" });
    assert_eq!(all["number"], used, "{all}");
    assert_eq!(all["browsers"].as_array().unwrap().len(), 2);
    // ほかのブラウザには、番号の様子を出さない
    assert_eq!(list(&house, &key)["number"], Value::Null);
    let written = ["sky/acz.sqlite3", "sky/acz.sqlite3-wal"]
        .iter()
        .filter_map(|name| std::fs::read(house.root.path().join(name)).ok())
        .flatten()
        .collect::<Vec<u8>>();
    assert!(
        !String::from_utf8_lossy(&written).contains(&code),
        "DBに番号がある"
    );
    assert!(!live.said().contains(&code), "記録に番号がある");
}

/// ACZ-54：5回間違えたら、使えなくする。番号でないものは、数えない
#[test]
fn acz_54_five_wrong_numbers_end_the_number() {
    let house = house();
    let _live = house.start();
    let code = number(&house, &house.key);
    let link = "0".repeat(64);
    for junk in ["1234567", "123456789", "1234567a", "", link.as_str()] {
        for _ in 0..2 {
            assert_eq!(enter(&house, junk).status, 401, "{junk}");
        }
    }
    for _ in 0..4 {
        refused(&house, &other(&code));
    }
    assert_eq!(list(&house, &house.key)["number"]["state"], "waiting");
    refused(&house, &other(&code));
    assert_eq!(list(&house, &house.key)["number"]["state"], "burned");
    refused(&house, &code);
    // 出し直せば、使える
    let again = number(&house, &house.key);
    added(&house, &again);
}

/// ACZ-54：使える番号は、一度に一つ。サーバーを始め直すと、使えない
#[test]
fn acz_54_one_number_is_alive_until_the_server_restarts() {
    let house = house();
    let live = house.start();
    let old = number(&house, &house.key);
    let new = number(&house, &house.key);
    if old != new {
        refused(&house, &old);
    }
    added(&house, &new);
    let kept = number(&house, &house.key);
    live.kill();
    let _live = house.start();
    refused(&house, &kept);
    assert_eq!(list(&house, &house.key)["number"], Value::Null);
}

/// Tailscaleの口がなければ、番号を出さない
#[test]
fn no_number_is_given_without_the_remote_port() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    let headers = [("Authorization", &*bearer(&house.key))];
    let told = house.call(
        "POST",
        &headers,
        "/api/v1/browser-numbers",
        Some(&json!({})),
    );
    let told = told.unwrap();
    assert_eq!((told.status, &told.body["error"]), (409, &json!("blocked")));
    assert_eq!(told.body["number"], Value::Null);
    assert_eq!(list(&house, &house.key)["number"], Value::Null);
}

/// 番号は、Tailscaleの口でも受け取る。許したログイン名は要る
#[test]
fn a_number_is_taken_through_the_remote_port() {
    let house = house();
    let live = house.start();
    live.until_said("Tailscaleの口: ", 1);
    let code = number(&house, &house.key);
    let body = json!({ "code": code, "name": "電話" });
    let headers = [
        ("Host", "zeus.example.test:8443"),
        ("Tailscale-User-Login", "dev@example.test"),
        ("Origin", URL),
        ("Sec-Fetch-Site", "same-origin"),
    ];
    let send = |headers: &[(&str, &str)]| {
        let port = house.remote_port();
        call_at(port, "POST", headers, "/api/v1/browsers", Some(&body)).unwrap()
    };
    assert_eq!(send(&[headers[0], headers[2], headers[3]]).status, 403);
    let told = send(&headers);
    assert_eq!(told.status, 200, "{told:?}");
}

/// 同時に入れても、増えるのは1台だけ
#[test]
fn acz_54_the_same_number_at_once_adds_one_device() {
    let house = house();
    let _live = house.start();
    for round in 0..5 {
        let code = number(&house, &house.key);
        let before = count(&house, &house.key);
        let at_once = 8;
        let line = Barrier::new(at_once);
        let got: Vec<u16> = std::thread::scope(|scope| {
            let all: Vec<_> = (0..at_once)
                .map(|_| scope.spawn(|| (line.wait(), enter(&house, &code).status).1))
                .collect();
            all.into_iter().map(|one| one.join().unwrap()).collect()
        });
        let ok = got.iter().filter(|status| **status == 200).count();
        assert_eq!(ok, 1, "{round}回目 {got:?}");
        assert_eq!(count(&house, &house.key), before + 1);
    }
}

/// 出し直しと、入れるのが重なっても、増えるのは、その番号で1台まで
#[test]
fn acz_54_a_new_number_and_an_entry_at_once() {
    let house = house();
    let _live = house.start();
    for _ in 0..8 {
        let old = number(&house, &house.key);
        let before = count(&house, &house.key);
        let line = Barrier::new(2);
        let (status, new) = std::thread::scope(|scope| {
            let entry = scope.spawn(|| (line.wait(), enter(&house, &old).status).1);
            let issue = scope.spawn(|| (line.wait(), number(&house, &house.key)).1);
            (entry.join().unwrap(), issue.join().unwrap())
        });
        let grown = count(&house, &house.key) - before;
        assert_eq!(grown, usize::from(status == 200));
        // 出し直しの後は、前の番号は使えない。新しい番号は、使える
        if old != new {
            refused(&house, &old);
        }
        added(&house, &new);
    }
}

/// 番号を出したブラウザを外すのと、番号を入れるのが重なっても、外した後には増えない
#[test]
fn acz_54_removing_the_issuer_ends_its_number() {
    let house = house();
    let _live = house.start();
    // 使う前に外せば、使えない
    let second = added(&house, &number(&house, &house.key));
    let code = number(&house, &second);
    let told = remove(&house, &house.key, &id_of(&house, &second));
    assert_eq!(told.status, 200, "{told:?}");
    refused(&house, &code);
    assert_eq!(count(&house, &house.key), 1);

    for _ in 0..10 {
        let second = added(&house, &number(&house, &house.key));
        let id = id_of(&house, &second);
        let code = number(&house, &second);
        let line = Barrier::new(2);
        let (status, told) = std::thread::scope(|scope| {
            let entry = scope.spawn(|| (line.wait(), enter(&house, &code)).1);
            let gone = scope.spawn(|| (line.wait(), remove(&house, &house.key, &id).status).1);
            (entry.join().unwrap(), gone.join().unwrap())
        });
        assert_eq!(told, 200);
        refused(&house, &code);
        // 外す前に入ったものは残るので、片付けて次へ
        if status.status == 200 {
            let third = status.body["key"].as_str().unwrap().to_string();
            assert_eq!(
                remove(&house, &house.key, &id_of(&house, &third)).status,
                200
            );
        }
        assert_eq!(count(&house, &house.key), 1);
    }
}

type Line = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

fn ticket(house: &House, key: &str) -> String {
    let headers = [("Authorization", &*bearer(key))];
    let told = house.call("POST", &headers, "/api/v1/tickets", Some(&json!({})));
    let told = told.unwrap();
    assert_eq!(told.status, 200, "{told:?}");
    told.body["ticket"].as_str().unwrap().into()
}

async fn connect(port: u32, ticket: &str) -> Result<Line, u16> {
    let url = format!("ws://127.0.0.1:{port}/api/v1/changes?ticket={ticket}");
    match connect_async(url).await {
        Ok((line, _)) => Ok(line),
        Err(Error::Http(answer)) => Err(answer.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

/// 閉じられるまで読む。閉じられなければ、落ちる。
async fn closed(mut line: Line) {
    let read = async {
        while let Some(Ok(said)) = line.next().await {
            if matches!(said, Message::Close(_)) {
                break;
            }
        }
    };
    timeout(Duration::from_secs(30), read)
        .await
        .expect("外したブラウザの接続が、閉じられない");
}

/// ACZ-53：外したブラウザは、鍵も、つながっている接続も、受け取った札も、すぐ使えなくする
#[tokio::test(flavor = "multi_thread")]
async fn acz_53_a_removed_browser_is_cut_at_once() {
    let house = house();
    let _live = house.start();
    let port = house.port();
    let second = added(&house, &number(&house, &house.key));
    let id = id_of(&house, &second);
    let mut kept = connect(port, &ticket(&house, &house.key)).await.unwrap();
    kept.next().await.unwrap().unwrap();
    let mut open = connect(port, &ticket(&house, &second)).await.unwrap();
    open.next().await.unwrap().unwrap();
    let unused = ticket(&house, &second);

    let told = remove(&house, &house.key, &id);
    assert_eq!(told.status, 200, "{told:?}");
    closed(open).await;
    assert_eq!(connect(port, &unused).await.err(), Some(401));
    assert_eq!(ask(&house, &second, "GET", "/api/v1/threads").status, 401);
    assert_eq!(ask(&house, &second, "POST", "/api/v1/tickets").status, 401);
    assert_eq!(count(&house, &house.key), 1);
    // ほかのブラウザの接続は、続く。外したことの知らせが届く
    let told = async {
        loop {
            match kept.next().await {
                Some(Ok(Message::Text(said))) if said.contains("browsers") => break true,
                Some(Ok(Message::Close(_)) | Err(_)) | None => break false,
                Some(Ok(_)) => {}
            }
        }
    };
    assert!(timeout(Duration::from_secs(30), told).await.unwrap());
    // もうないものは、外せない
    assert_eq!(remove(&house, &house.key, &id).status, 404);
}

/// 外すのと、つなぐのが重なっても、外した後に、接続が残らない
#[tokio::test(flavor = "multi_thread")]
async fn acz_53_removing_and_connecting_at_once_leaves_no_line() {
    let house = house();
    let _live = house.start();
    let port = house.port();
    for _ in 0..10 {
        let second = added(&house, &number(&house, &house.key));
        let id = id_of(&house, &second);
        let tickets: Vec<String> = (0..6).map(|_| ticket(&house, &second)).collect();
        let lines: Vec<_> = tickets
            .into_iter()
            .map(|ticket| tokio::spawn(async move { connect(port, &ticket).await }))
            .collect();
        assert_eq!(remove(&house, &house.key, &id).status, 200);
        for line in lines {
            match line.await.unwrap() {
                Ok(line) => closed(line).await,
                Err(status) => assert_eq!(status, 401),
            }
        }
    }
}

/// 自分も外せる。外した後は、この鍵では呼べない
#[test]
fn a_browser_can_remove_itself() {
    let house = house();
    let _live = house.start();
    let id = id_of(&house, &house.key);
    assert_eq!(remove(&house, &house.key, &id).status, 200);
    assert_eq!(
        ask(&house, &house.key, "GET", "/api/v1/browsers").status,
        401
    );
}
