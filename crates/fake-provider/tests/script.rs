//! 台本の確かめと、受け取ったものの記録。

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use acz_fake_provider::harness::Records;
use acz_fake_provider::{RECORD_ENV, SCRIPT_ENV, SCRIPT_FILE, SESSION_ENV};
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

/// 作業フォルダに置いた台本で動かすと、別のフォルダの会話とも、同じフォルダの次の会話とも、番号が重ならない。
/// 付いた番号で、続きから開ける
#[test]
fn a_session_never_shares_its_number_with_another() {
    let folders = [(); 2].map(|()| tempfile::tempdir().unwrap());
    for program in [CLAUDE, CODEX, ACP] {
        let mut ids = Vec::new();
        for folder in &folders {
            let place = folder
                .path()
                .join(program.rsplit(['/', '\\']).next().unwrap());
            std::fs::create_dir(&place).unwrap();
            std::fs::write(place.join(SCRIPT_FILE), "").unwrap();
            ids.extend([opened(program, &place, None), opened(program, &place, None)]);
            let last = ids.last().unwrap().clone();
            assert_eq!(opened(program, &place, Some(&last)), last);
        }
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "{program}: {ids:?}");
    }
}

/// 会話を開き、その番号を返す。`resume` なら、その会話の続き。
fn opened(program: &str, place: &Path, resume: Option<&str>) -> String {
    let resume_args = resume.map(|id| ["--resume", id]);
    let args = resume_args.iter().flatten().filter(|_| program == CLAUDE);
    let mut child = Command::new(program)
        .args(args)
        .current_dir(place)
        .env_remove(SCRIPT_ENV)
        .env_remove(RECORD_ENV)
        .env_remove(SESSION_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let request = |method: &str, id: &str| {
        let params = json!({ id: resume, "cwd": ".", "approvalsReviewer": "user" });
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
    };
    let open = match (program, resume) {
        (CODEX, None) => request("thread/start", "x"),
        (CODEX, Some(_)) => request("thread/resume", "threadId"),
        (ACP, None) => request("session/new", "x"),
        (ACP, Some(_)) => request("session/load", "sessionId"),
        // Claudeは、起動したときに開く
        _ => json!({}),
    };
    writeln!(child.stdin.take().unwrap(), "{open}").unwrap();
    child.wait().unwrap();
    let records = Records::new(place.join(format!("{SCRIPT_FILE}.records")));
    let session = records.of("session").pop().expect("会話を開いた");
    session["id"].as_str().unwrap().into()
}

#[test]
fn a_fake_without_a_script_says_why_and_stops() {
    for program in [CLAUDE, CODEX, ACP] {
        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(program)
            .current_dir(dir.path())
            .env_remove(SCRIPT_ENV)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{program}");
        assert!(output.stdout.is_empty(), "{program}");
        let why = String::from_utf8_lossy(&output.stderr);
        assert!(why.contains(SCRIPT_FILE), "{program}: {why}");
    }
}
