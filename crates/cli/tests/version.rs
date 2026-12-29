//! `acz version` が、製品間の約束の形と例に合うこと。サーバーもデータもない所で動かす。

use acz_fake_provider::harness::Folder;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

fn acz(args: &[&str]) -> Output {
    let nowhere = Folder::new();
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command.args(args).current_dir(nowhere.path());
    // 読めば断られる値。版を答えるのに、データも設定も接続先も読まない
    for name in ["ACZ_DATA", "ACZ_CONFIG", "ACZ_URL"] {
        command.env(name, "絶対パスでない");
    }
    command.env_remove("ACZ_TOKEN").output().unwrap()
}

fn read(path: &str) -> Value {
    let path = format!("{}/../../contracts/{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn reply(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn the_answer_matches_the_example_of_the_contract() {
    let example = read("acz-io/examples/version.ok.json");
    let mut expected = example["stdout"].clone();
    expected["data"]["product"] = json!(env!("CARGO_PKG_VERSION"));
    // 約束の版は、写した束と同じ
    let contract = &read("bundle.json")["contract"];
    assert_eq!(
        (&expected["contract"], &expected["data"]["contract"]),
        (contract, contract)
    );
    let argv = example["argv"].as_array().unwrap();
    let argv: Vec<&str> = argv[1..].iter().map(|a| a.as_str().unwrap()).collect();
    for args in [
        argv,
        vec!["version", "--json"],
        vec!["--json", "version"],
        vec!["--space", "main", "version", "--json"],
    ] {
        let out = acz(&args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert_eq!(reply(&out), expected, "{args:?}");
        assert!(out.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn people_see_one_line_and_the_usage() {
    let out = acz(&["version"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    let expected = format!("acz {}（約束 0.9、DBの形 1）\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(text, expected);
    let out = acz(&["version", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8(out.stdout).unwrap().contains("--space"));
}

#[test]
fn a_wrong_call_is_refused_without_echoing_it() {
    for (args, code, space) in [
        (
            &["version", "--space", "other"][..],
            "unsupported",
            Value::Null,
        ),
        (&["version", "--space"], "invalid_input", json!("main")),
        (&["version", "合言葉"], "invalid_input", json!("main")),
        (&["version", "--合言葉"], "invalid_input", json!("main")),
        (&["version", "version"], "invalid_input", json!("main")),
    ] {
        let out = acz(&[args, &["--json"]].concat());
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("合言葉"));
        let mut got = reply(&out);
        assert!(!got["error"]["message"].take().as_str().unwrap().is_empty());
        let expected = json!({
            "contract": "0.9", "ok": false, "space": space, "op": null,
            "error": {"code": code, "message": null, "rule": null, "refs": [], "missing": [], "next": []},
        });
        assert_eq!(got, expected, "{args:?}");

        let out = acz(args);
        assert_eq!((out.status.code(), out.stdout.len()), (Some(2), 0));
        assert!(!out.stderr.is_empty());
    }
}

/// 受け取る側が先に閉じても、黙って終わらない
#[test]
fn a_closed_reader_is_told_on_the_other_side() {
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command.args(["version", "--json"]).env_remove("ACZ_TOKEN");
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut running = command.spawn().unwrap();
    drop(running.stdout.take());
    let out = running.wait_with_output().unwrap();
    let erred = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(4), "{erred}");
    assert!(erred.contains("internal: "), "{erred}");
}
