//! 本物のサーバーが、始められないとき、保存できなくなったとき、知らない相手から呼ばれたとき。

mod common;

use std::io::{Read, Write};
use std::time::Duration;

use acz_fake_provider::harness::Script;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;

use common::live::*;

const EXAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../acz.example.toml");

/// 落ちた回数と、会話の様子。
const WHOLE: &str = "SELECT (SELECT ifnull(run_started_at, '-') || ifnull(run_ended_at, '-')
        || ifnull(crashed_at, '-') FROM meta)
    || (SELECT group_concat(number || state || ifnull(why, '')) FROM turns)
    || (SELECT count(*) FROM thread_holds) || (SELECT count(*) FROM notifications)";
const STOPPED: &str = "保存できないので、実行係を止めた";
const OPEN: &str = "待ち受け: ";

/// 開くたびに、どの入力にも答える台本。
fn answers() -> Script {
    let kind = Kind::Claude;
    (0..6).fold(Script::new(), |script, _| {
        kind.begin(script).then("complete")
    })
}

/// 口の番号が使われている、ほかのACZが動いている、のどちらでも、何も変えずに、わけを出して終わる
#[test]
fn a_start_that_is_refused_changes_nothing() {
    let house = House::new(Kind::Claude, &answers());
    house.start().kill();
    house.say_offline("一番");
    let before = house.one(WHOLE);

    // 始め直しに数えられるなら、これらの後は「続けて落ちた」になる
    for _ in 0..2 {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free = house.port();
        house.use_port(taken.local_addr().unwrap().port().into());
        let (status, said) = house.spawn().ended();
        assert!(!status.success());
        assert!(said.contains("待ち受けられない"), "{said}");
        assert_eq!(house.one(WHOLE), before);
        house.use_port(free);
    }
    assert!(house.cli_pids().is_empty());

    let live = house.start();
    house.until(STATES, "completed");
    let running = house.one(WHOLE);
    let (status, said) = house.spawn().ended();
    assert!(!status.success());
    assert!(said.contains("ほかのACZが使っている"), "{said}");
    assert_eq!(house.one(WHOLE), running);
    // 先に動いていた方は、そのまま使える
    house.say("二番");
    house.until(STATES, "completed completed");
    assert_eq!(live.said().matches("続けて落ちた").count(), 0);
    house.check();
}

/// DBを読めないか、データがないなら、触れずに終わる
#[test]
fn what_cannot_be_read_is_left_as_it_is() {
    let house = House::new(Kind::Claude, &answers());
    let db = house.root.sky().join("acz.sqlite3");
    let good = std::fs::read(&db).unwrap();
    for broken in [
        &b"not a database, only some words that are long enough"[..],
        b"",
    ] {
        std::fs::write(&db, broken).unwrap();
        let (status, said) = house.spawn().ended();
        assert!(!status.success());
        assert!(said.contains("を開けない"), "{said}");
        assert_eq!(std::fs::read(&db).unwrap(), broken);
    }
    std::fs::write(&db, good).unwrap();
    house.start().kill();

    // 場所の書き間違いで、空から始めない
    let other = house.at("other");
    let (status, said) = house
        .spawn_with(&["--data", &other.to_string_lossy()], &[])
        .ended();
    assert!(!status.success());
    assert!(said.contains("指定されたフォルダがない"), "{said}");
    assert!(!other.exists());

    // 設定の誤りは、項目を示す
    let settings = house.at("conf/acz.toml");
    std::fs::write(&settings, "port = 0\n").unwrap();
    let data = house.root.path().to_string_lossy().into_owned();
    let (status, said) = house.spawn_with(&["--data", &data], &[]).ended();
    assert!(!status.success());
    assert!(said.contains("acz.toml") && said.contains("port"), "{said}");
}

/// 設定の例は、そのまま読める。`#` を外すと、書いてある数は、どれも初めの値と同じ
#[test]
fn the_example_shows_the_first_values() {
    let example = std::fs::read_to_string(EXAMPLE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let read = |text: &str| {
        std::fs::write(dir.path().join("acz.toml"), text).unwrap();
        acz_store::settings(dir.path()).unwrap()
    };
    let first = read("");
    assert_eq!(read(&example), first);

    let word = |c: char| c.is_ascii_lowercase() || c == '_';
    let used = example.lines().filter_map(|line| line.strip_prefix("# "));
    let used = used
        .filter(|line| line.starts_with('[') || line.trim_start_matches(word).starts_with(" = "));
    let place = dir.path().to_string_lossy();
    let used: Vec<String> = used
        .map(|line| match line.contains("実行ファイルの絶対パス") {
            true => format!("{} = '{place}'", line.split(" = ").next().unwrap()),
            false => line.replace("<Tailscaleで配るホスト名>", "host.example.test"),
        })
        .collect();
    let mut shown = read(&used.join("\n"));
    assert!(shown.remote.take().is_some() && shown.programs.agy.is_some());
    shown.programs = first.programs.clone();
    assert_eq!(shown, first);
    let numbers = used.iter().filter(|line| !line.contains('\''));
    assert!(numbers.count() >= 20, "{used:?}");
}

/// `--create` は、場所を示してから作り、もうあれば何もしない
#[test]
fn new_data_is_made_only_once_and_where_it_is_told() {
    let house = House::new(Kind::Claude, &answers());
    let new = house.at("new");
    let data = new.to_string_lossy().into_owned();
    let (status, said) = house
        .spawn_with(&["--create", "--data", &data], &[])
        .ended();
    assert!(status.success(), "{said}");
    let (place, made) = (said.find("データを作る場所: "), said.find("作った"));
    assert!(place.is_some() && place < made, "{said}");
    assert!(said.contains(&data) && said.contains("--data"), "{said}");
    let db = Connection::open(new.join("main/sky/acz.sqlite3")).unwrap();
    let names = "SELECT group_concat(name) FROM profiles";
    let names: String = db.query_row(names, [], |row| row.get(0)).unwrap();
    assert_eq!(names, "ディレクター,リード,実装担当,確認担当");
    drop(db);

    let read = |path: &std::path::Path| std::fs::read(path.join("main/sky/acz.sqlite3")).unwrap();
    let before = read(&new);
    let from_environment = [("ACZ_DATA", data.as_str())];
    let (status, said) = house.spawn_with(&["--create"], &from_environment).ended();
    assert!(!status.success());
    assert!(
        said.contains("データが既にある") && said.contains("ACZ_DATA"),
        "{said}"
    );
    assert_eq!(read(&new), before);

    for wrong in [&["--data"][..], &["--made-up"], &["conf/acz.toml"]] {
        let (status, said) = house.spawn_with(wrong, &[]).ended();
        assert!(!status.success());
        assert!(said.contains("使い方"), "{said}");
    }
}

/// データを作った直後に落ちて、Profileがまだなければ、次に始めたときに入る。始めるのを断ったときは、入れない
#[test]
fn profiles_that_are_missing_are_put_in_by_a_start_that_succeeds() {
    let house = House::empty(Kind::Claude, &answers(), "");
    drop(acz_store::Writer::create(&house.root, acz_store::SystemSource).unwrap());
    let count = "SELECT count(*) || (SELECT count(*) FROM shared_instructions) FROM profiles";
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let free = house.port();
    house.use_port(taken.local_addr().unwrap().port().into());
    let (status, said) = house.spawn().ended();
    assert!(
        !status.success() && said.contains("待ち受けられない"),
        "{said}"
    );
    assert_eq!(house.one(count), "00");
    house.use_port(free);
    for _ in 0..2 {
        house.start().kill();
        assert_eq!(house.one(count), "41");
    }
}

/// ほかから書き込みを止め、サーバーが保存できないようにする。
fn blocked(house: &House) -> Connection {
    let other = house.db(OpenFlags::SQLITE_OPEN_READ_WRITE);
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    other
}

/// 保存できなくなったら、前のものが全部終わってから、同じプロセスの中で始め直す。二度目からは、全部の会話が利用者を
/// 待つ。三度目で終える
#[test]
fn acz_7_the_server_starts_again_when_it_cannot_save() {
    let kind = Kind::Claude;
    let script = Script::new().with(launch(1));
    let script = kind.begin(script).with(text("途中")).then("hold");
    let script = kind.begin(script.with(launch(2))).then("complete");
    let script = kind.begin(script).then("hold");
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("一番");
    house.records.wait_do("hold");
    house.until("SELECT count(received_at) FROM turns", "1");
    let before = house.cli_pids();

    let other = blocked(&house);
    live.until_said(STOPPED, 1);
    drop(other);
    // 始め直す間に届いたものも、待たせてから受ける
    house.say("二番");
    house.until(STATES, "interrupted:server_crash completed");
    live.until_said(OPEN, 2);
    house.assert_ended(&before);

    house.say("三番");
    house.until(STATES, "interrupted:server_crash completed sent");
    let other = blocked(&house);
    live.until_said(STOPPED, 2);
    drop(other);
    live.until_said(OPEN, 3);
    live.until_said("続けて落ちたので、全部の会話を", 1);
    house.say("四番");
    let holds = "SELECT group_concat(reason) FROM thread_holds";
    assert!(
        house.one(holds).contains("recovery"),
        "{}",
        house.one(holds)
    );
    // 止めたわけを、画面に渡す
    let talk = house.get("/api/v1/threads")["threads"][0].clone();
    let holds = talk["holds"].as_array().unwrap();
    let recovery = holds.iter().find(|one| one["reason"] == "recovery");
    assert_eq!(recovery.unwrap()["why"], "crashed", "{talk}");
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(
        house.one(STATES).ends_with(" waiting"),
        "{}",
        house.one(STATES)
    );
    assert_eq!(house.arrivals("四番"), 0);

    let _other = blocked(&house);
    let (status, said) = live.ended();
    assert!(!status.success());
    assert!(said.contains("続けて保存に失敗した"), "{said}");
    house.assert_ended(&house.cli_pids());
    house.check();
}

/// 決めた時間のうちに開き直せなければ、始め直さずに終える
#[test]
fn the_server_ends_when_it_cannot_start_again() {
    let house = House::with(Kind::Claude, &answers(), "exit_limit_seconds = 2\n");
    let live = house.start();
    let other = blocked(&house);
    let (status, said) = live.ended();
    assert!(!status.success());
    assert!(said.contains("始め直せないので、終える"), "{said}");
    drop(other);
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    house.check();
}

/// 鍵のない呼び出し、別の種類の鍵、外の名前で来た呼び出しは、どれも断る。送り直しは、一度だけ行う
#[test]
fn acz_53_only_a_known_caller_is_answered() {
    let house = House::new(Kind::Claude, &answers());
    let _live = house.start();
    let inputs = house.thread("inputs");
    let say = |operation: &str, words: &str| json!({ "operation": operation, "text": words });
    let id = new_operation();
    let local = std::fs::read_to_string(house.root.sky().join("local.key")).unwrap();
    for key in [None, Some(""), Some("made-up"), Some(local.as_str())] {
        let told = house.post(key, &inputs, &say(&id, "一番")).unwrap();
        assert_eq!(
            (told.status, told.body["error"].as_str()),
            (401, Some("unauthorized"))
        );
        let list = json!({ "at": { "place": "p", "base": "b", "url": "u" } });
        let told = house.post(key, "/agent/v1/push/list", &list).unwrap();
        assert_eq!(told.status, 401);
    }
    // 画面の鍵では、エージェントの口を使えない
    let key = Some(house.key.as_str());
    let list = json!({ "at": { "place": "p", "base": "b", "url": "u" } });
    let told = house.post(key, "/agent/v1/push/list", &list).unwrap();
    assert_eq!(told.status, 401);
    let bearer = format!("Bearer {}", house.key);
    let headers = [("Host", "example.test"), ("Authorization", bearer.as_str())];
    let told = house.call("POST", &headers, &inputs, Some(&say(&id, "一番")));
    assert_eq!(told.unwrap().status, 403);
    assert_eq!(house.one("SELECT count(*) FROM turns"), "0");

    let first = house.post(key, &inputs, &say(&id, "一番")).unwrap();
    assert_eq!((first.status, &first.body["again"]), (200, &json!(false)));
    let again = house.post(key, &inputs, &say(&id, "一番")).unwrap();
    assert_eq!(again.body["items"], first.body["items"]);
    assert_eq!(again.body["again"], json!(true));
    let other = house.post(key, &inputs, &say(&id, "違う")).unwrap();
    assert_eq!(
        (other.status, other.body["error"].as_str()),
        (409, Some("op_mismatch"))
    );
    for (path, body) in [
        (inputs.as_str(), say(&new_operation(), " ")),
        (inputs.as_str(), say("x", "一番")),
        ("/api/v1/threads/x/inputs", say(&new_operation(), "一番")),
    ] {
        assert_eq!(house.post(key, path, &body).unwrap().status, 400, "{body}");
    }
    let nobody = "/api/v1/threads/00000000000000000000000001/inputs";
    let told = house.post(key, nobody, &say(&new_operation(), "一番"));
    assert_eq!(told.unwrap().status, 404);
    house.until(STATES, "completed");
    house.check();
}

/// 本文を送り終える前に断ると決まっても、断った答えは、必ず届く
#[test]
fn a_refusal_reaches_a_caller_that_is_still_sending() {
    let house = House::new(Kind::Claude, &answers());
    let _live = house.start();
    let port = house.port();
    for (path, host, status) in [
        ("/agent/v1/push/list", format!("127.0.0.1:{port}"), "401"),
        ("/agent/v1/push/list", "example.test".into(), "403"),
    ] {
        let mut line = std::net::TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
        line.set_read_timeout(Some(LIMIT)).unwrap();
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Content-Length: 4\r\nConnection: close\r\n\r\n"
        );
        line.write_all(head.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        line.write_all(b"nu").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        line.write_all(b"ll").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let mut told = String::new();
        line.read_to_string(&mut told).unwrap();
        assert!(told.starts_with(&format!("HTTP/1.1 {status}")), "{told}");
    }
}
