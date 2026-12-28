//! 控えと書き出しの、端末の口。本物のサーバーと `acz` で確かめる。会話は架空。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_store::backups;
use serde_json::Value;

use common::live::*;

const USER: &str = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";
const PERSON: (&str, &str) = ("ACZ_FOR", "human");

/// 利用者として動かす。終了コードと答え。
#[track_caller]
fn acz(house: &House, args: &[&str]) -> (Option<i32>, Value) {
    let args = [args, &["--json"]].concat();
    let (code, out, err) = house.acz(&args, &[PERSON]);
    let read = serde_json::from_str(&out);
    (code, read.unwrap_or_else(|_| panic!("{out}{err}")))
}

#[track_caller]
fn done(house: &House, args: &[&str]) -> Value {
    let (code, answer) = acz(house, args);
    assert_eq!(code, Some(0), "{answer}");
    answer["data"].clone()
}

#[track_caller]
fn refused(house: &House, args: &[&str]) -> String {
    let (_, answer) = acz(house, args);
    let code = answer["error"]["code"].as_str();
    code.unwrap_or_else(|| panic!("{answer}")).into()
}

/// 控え、確かめ、書き出しは、動いているサーバーに頼む。戻すのは、止めてから
#[test]
fn a_running_server_makes_backups_and_exports() {
    let kind = Kind::Claude;
    let script = kind
        .begin(Script::new())
        .with(text("はい"))
        .then("complete");
    let script = kind.begin(script).with(text("はい")).then("complete");
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    // その日の最初のTurnの前の控えは、裏で書き終える
    let end = Instant::now() + LIMIT;
    while backups(&house.root)
        .unwrap()
        .iter()
        .all(|one| one.info.is_err())
    {
        assert!(Instant::now() < end, "{}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }

    let op = new_operation();
    let create = ["backup", "create", "--as", USER, "--op", &op];
    let made = done(&house, &create);
    assert_eq!(done(&house, &create), made);
    let number = made["backup"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["backup"]["turns"], 1);
    let listed = done(&house, &["backup", "list"]);
    // ほかに、その日の最初のTurnの前の一つがある
    let count = listed["backups"].as_array().map(Vec::len);
    assert_eq!(count, Some(2), "{listed}");
    let checked = done(&house, &["backup", "verify", &number]);
    assert_eq!(checked["good"], true, "{checked}");

    let to = house.at("out").to_string_lossy().into_owned();
    let export = [
        "export",
        "--to",
        &to,
        "--as",
        USER,
        "--op",
        &new_operation(),
    ];
    let written = done(&house, &export);
    assert!(house.at("out/acz.jsonl").exists());
    assert_eq!(done(&house, &export), written);
    let again = refused(&house, &["export", "--to", &to, "--as", USER]);
    assert_eq!(again, "invalid_input");

    let restore = ["backup", "restore", &number, "--as", USER];
    assert_eq!(refused(&house, &restore), "busy");
    let tried = [&restore[..], &["--dry-run"]].concat();
    assert_eq!(refused(&house, &tried), "busy");

    // 控えを取っても、会話は続けられる
    house.say("二番");
    house.until(STATES, "completed completed");
    live.kill();
    let tried = done(&house, &tried);
    assert_eq!(tried["lost_turns"][0]["first"], 2, "{tried}");
    done(&house, &restore);
    let live = house.start();
    assert_eq!(house.one(STATES), "completed", "{}", house.picture());
    // 止めたわけを、画面に渡す
    let talk = house.get("/api/v1/threads")["threads"][0].clone();
    // 失われた番号も、応答の一覧と一緒に渡す
    let turns = house.get(&format!(
        "/api/v1/threads/{}/turns",
        talk["id"].as_str().unwrap()
    ));
    assert_eq!(turns["lost"][0]["first"], 2, "{turns}");
    assert_eq!(
        (&talk["holds"][0]["reason"], &talk["holds"][0]["why"]),
        (&"recovery".into(), &"restored".into()),
        "{talk}"
    );
    // 戻した後に足した止めは、続けて落ちたためのもの
    house.sql("UPDATE thread_holds SET at = '2999-01-01T00:00:00.000Z'");
    let talk = house.get("/api/v1/threads")["threads"][0].clone();
    assert_eq!(talk["holds"][0]["why"], "crashed", "{talk}");
    live.kill();
}
