//! 試験の道具と、README の例。

mod common;

use std::time::Duration;

use acz_fake_provider::harness::{Folder, Records, Script};
use common::*;
use serde_json::{Value, json};

fn user() -> Value {
    json!({ "type": "user", "uuid": "U1", "message": { "role": "user", "content": "one" } })
}

#[test]
fn a_fake_is_killed_from_outside_when_it_reaches_a_line() {
    let dir = Folder::new();
    let script = Script::new().then("await_input").then("ack").then("hold");
    let (_, records) = script.write(dir.path());
    let lines: Vec<Value> = ["await_input", "ack", "hold"].map(act).to_vec();
    let mut fake = Fake::start(CLAUDE, dir.path(), &lines, &[]);
    fake.send(user());
    assert_eq!(records.wait_do("ack").launch, 1);
    records.wait_done(2);
    records.wait_line(script.line()).kill();
    // 台本の `exit` ではないので、終了の記録は残らない。
    let (_, code, _) = fake.finish();
    assert_ne!(code, 0);
    assert!(records.of("exit").is_empty());
    assert_eq!(records.of("stdin").len(), 1);
}

#[test]
fn a_wait_that_runs_out_shows_the_records_so_far() {
    let dir = Folder::new();
    let fake = Fake::start(CLAUDE, dir.path(), &[act("await_input")], &[]);
    let records = Records::new(dir.path().join("records"));
    // 起動の記録が読めるようになってから、行に着いたことを確かめる。
    records.wait("起動", |r| r["kind"] == "start");
    records.wait_line(1);
    let short = records.within(Duration::from_millis(50));
    let failed = std::panic::catch_unwind(|| short.wait_done(1)).unwrap_err();
    let message = failed.downcast_ref::<String>().unwrap();
    assert!(
        message.contains("1 行目が終わるの") && message.contains("\"reach\""),
        "{message}"
    );
    fake.finish();
}

#[test]
fn a_wrong_script_fails_the_wait_at_once() {
    let dir = Folder::new();
    Fake::start(CLAUDE, dir.path(), &[act("shout")], &[]).finish();
    let records = Records::new(dir.path().join("records"));
    let failed = std::panic::catch_unwind(|| records.wait_line(1)).unwrap_err();
    assert!(failed.downcast_ref::<String>().unwrap().contains("shout"));
}

/// README の例を、書いてあるとおりの順に入力を送って動かす。
#[test]
fn the_examples_in_the_readme_do_what_they_say() {
    let readme = include_str!("../README.md");
    let examples: Vec<Vec<Value>> = readme
        .split("```jsonl")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .map(|example| {
            let lines = example.trim().lines();
            lines.map(|l| serde_json::from_str(l).unwrap()).collect()
        })
        .collect();
    let [round_trip, unread_steer, crash] = examples.as_slice() else {
        panic!("例は 3 つ");
    };
    // 出力と終了コード。2 つ目の入力は、指定の行を終えてから送る。
    let play = |lines: &[Value], second_after: Option<usize>| {
        let dir = Folder::new();
        let mut fake = Fake::start(CLAUDE, dir.path(), lines, &[]);
        fake.send(user());
        if let Some(line) = second_after {
            Records::new(dir.path().join("records")).wait_done(line);
            let mut second = user();
            second["uuid"] = json!("U2");
            second["priority"] = json!("next");
            fake.send(second);
        }
        // 台本の終わりまで進んでから、標準入力を閉じる。
        let records = Records::new(dir.path().join("records"));
        records.wait_done(lines.len() - usize::from(lines.last() == Some(&exit())));
        let (output, code, _) = fake.finish();
        (output, code)
    };
    let answered = |output: &[Value]| -> Vec<Value> {
        let results = output.iter().filter(|m| m["type"] == "result");
        results.map(|m| m["user_message_uuids"].clone()).collect()
    };
    let (output, code) = play(round_trip, None);
    assert_eq!((answered(&output), code), (vec![json!(["U1"])], 0));
    let (output, code) = play(unread_steer, Some(3));
    assert_eq!(
        (answered(&output), code),
        (vec![json!(["U1"]), json!(["U2"])], 0)
    );
    let (output, code) = play(crash, None);
    let states: Vec<&Value> = output.iter().map(|m| &m["state"]).collect();
    assert_eq!((states, code), (vec![&json!("queued")], 1));
}

fn exit() -> Value {
    json!({ "do": "exit", "code": 1 })
}

/// サーバーが終了してから起動した偽の製品は、片付けた試験の場所を作り直さない。
#[test]
fn a_late_peer_does_not_recreate_the_test_folder() {
    let dir = Folder::new();
    let gone = dir.path().join("gone");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_fake-wmh"))
        .env("WMH_CONFIG", gone.join("conf"))
        .args(["version", "--space", "main", "--json"])
        .output()
        .unwrap();
    assert!(!gone.exists());
    assert!(!result.status.success());
}
