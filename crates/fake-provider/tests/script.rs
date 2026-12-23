//! 台本の確かめと、受け取ったものの記録。

mod common;

use std::process::{Command, Stdio};

use common::*;
use serde_json::{Value, json};

/// 台本を始めずに止まったときの、終了の番号と標準エラー。
fn rejected(program: &str, lines: &[Value]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let (output, code, stderr) = Fake::start(program, dir.path(), lines, &[]).finish();
    assert_eq!((output, code), (Vec::new(), 2), "{lines:?}");
    assert_eq!(of_kind(&records(dir.path(), 1), "error").len(), 1);
    stderr
}

#[test]
fn a_wrong_script_stops_before_it_starts_with_the_line_number() {
    let ok = act("await_input");
    for (program, wrong, why) in [
        (CLAUDE, act("shout"), "shout"),
        (CLAUDE, json!({"do":"say","txt":"x"}), "txt"),
        (CLAUDE, json!({"do":"compact_begin","x":1}), "x"),
        (CLAUDE, json!({"do":"say"}), "text か chunks"),
        (CLAUDE, json!({"do":"ask"}), "どれか一つ"),
        (CLAUDE, json!({"do":"ask","mcp":"a/b"}), "Codex だけ"),
        (CLAUDE, act("on_allow"), "ask のすぐ後"),
        (CLAUDE, act("end"), "on_allow か on_deny"),
        (CLAUDE, act("safety_stop"), "Codex だけ"),
        (CODEX, act("self_start"), "Claude だけ"),
        (ACP, act("ack"), "受領を知らせません"),
    ] {
        let message = rejected(program, &[ok.clone(), wrong]);
        assert!(
            message.contains("2 行目") && message.contains(why),
            "{message}"
        );
    }
    let open = [json!({"do":"ask","command":"x"}), act("on_allow")];
    assert!(rejected(CLAUDE, &open).contains("2 行目: 分岐が end で閉じていません"));
}

#[test]
fn what_was_received_is_recorded_without_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let token = "0123456789abcdef-secret";
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"say","text":"ok"}),
        act("complete"),
    ];
    let mut child = Command::new(CLAUDE)
        .args(["-p", "--verbose"])
        .current_dir(dir.path())
        .envs(script_env(dir.path(), &script))
        .env("ACZ_TOKEN", token)
        .env("OTHER_API_KEY", "other-secret-value")
        .env("WMH_ACTOR", "actor-1")
        .env("UNRELATED", "value-not-kept")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let line = json!({"type":"user","message":{"role":"user","content":format!("鍵は {token}")}});
    std::io::Write::write_all(
        child.stdin.as_mut().unwrap(),
        format!("{line}\n").as_bytes(),
    )
    .unwrap();
    child.stdin.take();
    assert!(child.wait().unwrap().success());

    let records = records(dir.path(), 1);
    let start = &of_kind(&records, "start")[0];
    assert_eq!(start["args"], json!(["-p", "--verbose"]));
    assert_eq!(start["env"]["WMH_ACTOR"], "actor-1");
    assert_eq!(
        start["env"]["ACZ_TOKEN"],
        format!("<hidden>:{}", token.len())
    );
    let names = start["env_names"].as_array().unwrap();
    assert!(names.contains(&json!("UNRELATED")) && names.contains(&json!("OTHER_API_KEY")));
    assert!(start["env"].get("UNRELATED").is_none());
    let input = &of_kind(&records, "stdin")[0];
    assert_eq!(input["line"]["message"]["content"], "鍵は <hidden>");
    assert!(input["t"].as_u64().unwrap() > 0);
    let all = serde_json::to_string(&records).unwrap();
    for secret in [token, "other-secret-value", "value-not-kept"] {
        assert!(!all.contains(secret), "{secret}");
    }
    let steps: Vec<u64> = of_kind(&records, "step")
        .iter()
        .filter_map(|s| s["line"].as_u64())
        .collect();
    assert_eq!(steps, [1, 2, 3, 4]);
}

#[test]
fn each_launch_has_its_own_record() {
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        Fake::start(CLAUDE, dir.path(), &[], &[]).finish();
    }
    assert_ne!(
        records(dir.path(), 1)[0]["pid"],
        records(dir.path(), 2)[0]["pid"]
    );
}
