//! 初めの設定の0と1（12章）。データのない所で、本物のサーバーと `acz` を動かす。

mod common;

use std::net::TcpStream;
use std::path::PathBuf;

use acz_fake_provider::harness::Script;
use acz_store::{SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;

/// 準備の状態で出る行
const WAITING: &str = "待ち受け（準備）: ";
const REMOTE: &str = "[remote]\nport = REMOTE_PORT\norigin = 'https://zeus.example.test:8443'\n\
                      allowed_logins = ['dev@example.test']\n";
/// `--data` も `ACZ_DATA` も書かない。場所は、`cosmos.toml` か、OSの決まった場所から決まる
const UNSAID: [(&str, &str); 1] = [("ACZ_DATA", "")];

fn fresh(settings: &str) -> House {
    House::empty(Kind::Claude, &Script::new(), settings)
}

/// 場所を指定せずに始める
fn start(house: &House, ready: &str) -> Live {
    house.started(ready, || {
        house.configure();
        house.spawn_with(&[], &[])
    })
}

/// `acz open` のリンクの、使い捨ての印
#[track_caller]
fn code(house: &House) -> String {
    let (status, link, said) = house.acz(&["open", "--print"], &UNSAID);
    assert_eq!(status, Some(0), "{said}");
    let (_, code) = link.trim().split_once("/#open=").expect(&link);
    code.into()
}

/// ブラウザを覚えさせて、その鍵を返す
#[track_caller]
fn browser(house: &House) -> String {
    let body = json!({ "code": code(house), "name": "試験の画面" });
    let told = house.post(None, "/api/v1/browsers", &body).unwrap();
    assert_eq!(told.status, 200, "{told:?}");
    told.body["key"].as_str().unwrap().into()
}

#[track_caller]
fn ask(house: &House, key: &str, path: &str) -> Told {
    let key = format!("Bearer {key}");
    let told = house.call("GET", &[("Authorization", &key)], path, None);
    told.unwrap()
}

#[track_caller]
fn make(house: &House, key: &str, body: &Value) -> Told {
    house.post(Some(key), "/api/v1/setup/data", body).unwrap()
}

fn text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn the_first_start_makes_the_data_where_the_screen_says() {
    let house = fresh(REMOTE);
    let live = start(&house, WAITING);
    let cosmos = house.at("conf/cosmos.toml");
    let setup_key = house.at("conf/setup.key");
    assert!(setup_key.is_file() && !cosmos.exists());
    let remote = ("127.0.0.1", house.remote_port() as u16);
    assert!(TcpStream::connect(remote).is_err(), "Tailscaleの口");

    // 鍵がなければ、何も答えない
    for path in ["/api/v1/setup", "/api/v1/folders", "/api/v1/state"] {
        assert_eq!(ask(&house, "", path).status, 401, "{path}");
        assert_eq!(ask(&house, "made-up", path).status, 401, "{path}");
    }
    let body = json!({});
    let told = house.post(None, "/api/v1/setup/data", &body).unwrap();
    assert_eq!(told.status, 401, "{told:?}");
    let host = [("Host", "zeus.example.test:8443")];
    let told = house.call("GET", &host, "/api/v1/setup", None).unwrap();
    assert_eq!(told.status, 403, "{told:?}");
    // エージェントは、リンクを受け取れない
    let agent = [UNSAID[0], ("ACZ_TOKEN", "x")];
    let (status, link, said) = house.acz(&["open", "--print"], &agent);
    assert_eq!((status, link.as_str()), (Some(1), ""), "{said}");
    assert!(said.contains("needs_person"), "{said}");
    // 画面の鍵では、リンクを作れない
    let key = browser(&house);
    let told = house.post(Some(&key), "/terminal/v1/links", &body);
    assert_eq!(told.unwrap().status, 401);

    let told = ask(&house, &key, "/api/v1/setup");
    let data = &told.body["data"];
    assert_eq!(
        (&data["ready"], &data["from"], &data["fixed"]),
        (&json!(false), &json!("os"), &json!(false)),
        "{told:?}"
    );
    let usual = PathBuf::from(data["path"].as_str().unwrap());
    assert!(usual.starts_with(house.at("home")), "{usual:?}");
    let told = ask(&house, &key, "/api/v1/state");
    assert_eq!(
        (told.status, &told.body["error"]),
        (409, &json!("setup_needed"))
    );
    let told = ask(&house, &key, "/api/v1/folders");
    assert_eq!(told.status, 200, "{told:?}");

    // 置けない所は、何も作らずに断る
    let inside = house.at("work/cosmos");
    for (path, why) in [
        (text(inside.clone()), "Gitのリポジトリの中"),
        ("cosmos".into(), "絶対の場所"),
        (text(house.at("a/../b")), "絶対の場所"),
        (r"\\nowhere.example.test\share".into(), "場所"),
    ] {
        let told = make(&house, &key, &json!({ "path": path }));
        let said = told.body["message"].as_str().unwrap_or_default();
        assert!(told.status == 400 && said.contains(why), "{path} {told:?}");
    }
    let synced = house.at("Dropbox/cosmos");
    let told = make(&house, &key, &json!({ "path": text(synced.clone()) }));
    assert_eq!(
        (told.status, &told.body["needs"]),
        (409, &json!(["accept_synced"])),
        "{told:?}"
    );
    assert!(!inside.exists() && !synced.exists() && !cosmos.exists() && !usual.exists());

    let body = json!({ "path": text(synced.clone()), "accept_synced": true });
    let told = make(&house, &key, &body);
    assert_eq!(told.status, 200, "{told:?}");
    live.until_said("待ち受け: ", 1);
    live.until_said("Tailscaleの口: ", 1);
    // 同じ鍵のまま、ふつうの状態になる
    let told = ask(&house, &key, "/api/v1/setup");
    assert_eq!(told.body["data"]["ready"], json!(true), "{told:?}");
    assert_eq!(ask(&house, &key, "/api/v1/state").status, 200);
    let written = std::fs::read_to_string(&cosmos).unwrap();
    assert!(written.starts_with("data_root = "), "{written}");
    assert!(!setup_key.exists() && synced.join("main/sky/local.key").is_file());
    code(&house);

    live.kill();
    let live = start(&house, "待ち受け: ");
    assert!(!live.said().contains(WAITING), "{}", live.said());
    assert_eq!(ask(&house, &key, "/api/v1/state").status, 200);
    assert_eq!(std::fs::read_to_string(&cosmos).unwrap(), written);
}

/// 前の準備で覚えた鍵は、落ちれば消える。`cosmos.toml` だけ書けていれば、その場所で続ける
#[test]
fn a_start_that_fell_over_is_taken_up_again() {
    let house = fresh("");
    let live = start(&house, WAITING);
    let lost = browser(&house);
    live.kill();
    assert!(house.at("conf/setup.key").is_file());

    // `cosmos.toml` を書いた後、DBを作る前に落ちた。ほかの製品の行は、そのまま残す
    let chosen = house.at("chosen");
    std::fs::create_dir(&chosen).unwrap();
    let cosmos = house.at("conf/cosmos.toml");
    let written = format!("data_root = '{}'\nother = 1\n", chosen.display());
    std::fs::write(&cosmos, &written).unwrap();
    let live = start(&house, WAITING);
    assert_eq!(ask(&house, &lost, "/api/v1/setup").status, 401);
    let key = browser(&house);
    let told = ask(&house, &key, "/api/v1/setup");
    let data = &told.body["data"];
    assert_eq!(
        (&data["from"], &data["fixed"]),
        (&json!("cosmos_file"), &json!(true)),
        "{told:?}"
    );
    let told = make(&house, &key, &json!({ "path": text(house.at("other")) }));
    assert_eq!(told.status, 400, "{told:?}");
    assert!(!house.at("other").exists());
    let told = make(&house, &key, &json!({}));
    assert_eq!(told.status, 200, "{told:?}");
    live.until_said("待ち受け: ", 1);
    assert!(chosen.join("main/sky/acz.sqlite3").is_file());
    assert_eq!(std::fs::read_to_string(&cosmos).unwrap(), written);
    live.kill();

    // DBができた後、鍵を入れる前に落ちた。次は、ふつうに始まる
    let house = fresh("");
    drop(Writer::create(&house.root, SystemSource).unwrap());
    std::fs::write(house.at("conf/setup.key"), "left-over").unwrap();
    let _live = house.start();
    assert!(!house.at("conf/setup.key").exists());
    let (status, _, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(status, Some(0), "{said}");
}

#[test]
fn data_is_not_made_where_it_may_be_elsewhere() {
    let house = fresh("");
    house.configure();
    let cosmos = house.at("conf/cosmos.toml");
    let refused = |why: &str| {
        let (status, said) = house.spawn_with(&[], &[]).ended();
        assert!(!status.success() && said.contains(why), "{why}: {said}");
        assert!(!said.contains(WAITING), "{said}");
    };

    // 外した外付けなど
    let away = house.at("away");
    std::fs::write(&cosmos, format!("data_root = '{}'\n", away.display())).unwrap();
    refused("指定されたフォルダがない");
    assert!(!away.exists());

    std::fs::write(&cosmos, "data_root = ").unwrap();
    refused("cosmos.toml");
    assert_eq!(std::fs::read_to_string(&cosmos).unwrap(), "data_root = ");

    // DBだけがない
    std::fs::remove_file(&cosmos).unwrap();
    let data = text(house.root.path().into());
    let backup = house.root.path().join("main/sky/backup");
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::write(backup.join("left"), "x").unwrap();
    for args in [vec!["--data", &data], vec!["--create", "--data", &data]] {
        let (status, said) = house.spawn_with(&args, &[]).ended();
        assert!(!status.success() && said.contains("控え"), "{said}");
    }
    assert!(!house.root.path().join("main/sky/acz.sqlite3").exists());
    assert!(!cosmos.exists() && !house.at("conf/setup.key").exists());
}

/// 準備の状態で、選んだ場所に控えだけが残っていれば、そこには作らない
#[test]
fn a_chosen_place_that_lost_its_database_is_left_alone() {
    let house = fresh("");
    let live = start(&house, WAITING);
    let key = browser(&house);
    let lost = house.at("lost");
    let results = lost.join("main/sky/results");
    std::fs::create_dir_all(&results).unwrap();
    std::fs::write(results.join("left"), "x").unwrap();
    let told = make(&house, &key, &json!({ "path": text(lost.clone()) }));
    let said = told.body["message"].as_str().unwrap_or_default();
    assert!(told.status == 409 && said.contains("控え"), "{told:?}");
    assert!(!house.at("conf/cosmos.toml").exists());
    assert!(!lost.join("main/sky/acz.sqlite3").exists());
    // 断った後も、準備は続く
    assert_eq!(ask(&house, &key, "/api/v1/setup").status, 200);
    drop(live);
}
