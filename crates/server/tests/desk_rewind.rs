//! 会話を巻き戻す（T16）。本物のサーバーと偽のCLIで、取り消した分がプロバイダに二度と渡らないことと、別の会話から
//! 届いていた依頼が一度だけ届くことを見る。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::SCRIPT_FILE;
use acz_fake_provider::harness::Script;
use acz_store::{NewThread, NewWorkspace, SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::{made, operation};

const UNDONE: &str = "SELECT group_concat(number) FROM turns WHERE undone = 1";

fn wait(file: &str) -> Value {
    json!({ "do": "wait", "file": file })
}

fn run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

/// 現在地に1件足す。`<seen` は、作業フォルダの `seen` の中身に替わる。
fn noting(words: &str) -> Value {
    run(&[
        "note", "add", "--kind", "next", "--body", words, "--expect", "<seen", "--json",
    ])
}

fn put_seen(house: &House) {
    let seen = house.get(&house.thread("note"))["seen"].clone();
    std::fs::write(house.at("work/seen"), seen.as_str().unwrap()).unwrap();
}

fn preview(house: &House, to: u64) -> Value {
    house.get(&format!("{}?to={to}", house.thread("rewind")))
}

fn rewind(house: &House, to: u64, seen: &Value, operation: &str) -> Told {
    let body = json!({ "operation": operation, "to": to, "seen": seen });
    house.change("POST", &house.thread("rewind"), &body)
}

/// 画面に出る接続の様子は、Turnを保存した少し後に替わる。
fn until_idle(house: &House) {
    let end = Instant::now() + LIMIT;
    while house.get(&house.thread(""))["link"]["now"] != "idle" {
        assert!(Instant::now() < end, "{}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// これまでに開いたCLIの数。
fn launches(house: &House) -> u32 {
    let all = house.records.read();
    all.iter().map(|(n, _)| *n).max().unwrap_or(0)
}

/// `opened` 回目より後に開いたCLIに渡ったもの。起動の引数と、入力の全部。
fn handed_after(house: &House, opened: u32) -> Vec<String> {
    let all = house.records.read().into_iter();
    let handed =
        all.filter(|(n, one)| *n > opened && (one["kind"] == "start" || one["kind"] == "stdin"));
    handed
        .map(|(_, one)| one.to_string().replace("\\n", "\n"))
        .collect()
}

/// ACZ-10、ACZ-43：巻き戻した後の最初の入力にも、起動の引数にも、取り消した発言、返答、現在地の版は入らない。
/// 開いていたCLIは閉じ、前のSessionは再開しない
#[test]
fn what_is_rewound_never_reaches_the_provider_again() {
    each(|kind| {
        let script = Script::new().with(launch(1));
        let script = kind.begin(script).with(wait("0.go"));
        let script = script.with(noting("残るメモ")).with(text("一番の返答"));
        let script = kind.begin(script.then("complete")).with(wait("1.go"));
        let script = script
            .with(noting("取り消すメモ"))
            .with(text("取り消す返答"));
        let script = script.then("complete").with(launch(2));
        let script = kind.begin(script).with(text("三番の返答"));
        let house = House::new(kind, &script.then("complete"));
        let _live = house.start();

        house.say("一番の依頼");
        put_seen(&house);
        house.go("0.go");
        house.until(STATES, "completed");
        house.say("取り消す依頼");
        put_seen(&house);
        // 応答中は、断るだけで、中断しない
        house.until(STATES, "completed sent");
        let early = json!({ "rev": 1, "generation": new_operation(), "turns": [],
                            "again": [], "withdrawn": [] });
        let told = rewind(&house, 1, &early, &new_operation());
        assert_eq!(told.body["error"], "blocked", "{told:?}");
        assert_eq!(house.one(STATES), "completed sent");
        house.go("1.go");
        house.until(STATES, "completed completed");
        until_idle(&house);

        let seen = preview(&house, 1);
        assert_eq!(seen["seen"]["turns"], json!([2]), "{seen}");
        assert_eq!(seen["note"], json!({ "version": 2, "items": 2 }), "{seen}");
        assert_eq!(seen["note_after"], json!({ "version": 1, "items": 1 }));
        assert_eq!(seen["again"], json!([]), "利用者の発言は届け直さない");

        // 見たものと違えば、会話を止める前に断る
        let mut old = seen["seen"].clone();
        old["turns"] = json!([]);
        let told = rewind(&house, 1, &old, &new_operation());
        assert_eq!(told.status, 409, "{told:?}");
        assert_eq!(house.one("SELECT count(*) FROM thread_holds"), "0");

        let (pids, opened) = (house.cli_pids(), launches(&house));
        let operation = new_operation();
        let told = rewind(&house, 1, &seen["seen"], &operation);
        assert_eq!(told.status, 200, "{kind:?} {told:?}");
        assert_eq!(told.body["again"], false);
        // 返事の時点で、CLIはもうない
        assert!(house.get(&house.thread(""))["link"]["now"].is_null());
        house.assert_ended(&pids);
        let held = "SELECT group_concat(reason) FROM thread_holds";
        assert_eq!(house.one(held), "stopped");
        assert_eq!(house.one(UNDONE), "2");
        let ended = "SELECT group_concat(ifnull(end_reason, '-')) FROM sessions";
        assert_eq!(house.one(ended), "巻き戻した");
        // 送り直しは、前の結果を返す
        let again = rewind(&house, 1, &seen["seen"], &operation);
        assert_eq!((again.status, &again.body["again"]), (200, &json!(true)));

        house.say("三番の依頼");
        house.until(STATES, "completed completed completed");
        let handed = handed_after(&house, opened).concat();
        for words in ["三番の依頼", "一番の依頼", "一番の返答", "残るメモ"] {
            assert!(handed.contains(words), "{kind:?} {words}\n{handed}");
        }
        for words in ["取り消す依頼", "取り消す返答", "取り消すメモ"] {
            assert!(!handed.contains(words), "{kind:?} {words}\n{handed}");
        }
        for resume in ["--resume", "thread/resume", "session/load"] {
            assert!(!handed.contains(resume), "{kind:?} {resume}\n{handed}");
        }
        assert_eq!(house.one(ended), "巻き戻した,-");
        house.check();
    });
}

/// 同じProjectの別の作業場所に、相手の会話を作る。返すのは、その番号。
fn peer(house: &House, kind: Kind, script: &Script) -> String {
    let place = house.at("peer");
    std::fs::create_dir_all(&place).unwrap();
    git(&place, &["init", "-q", "-b", "main"]);
    std::fs::write(place.join(SCRIPT_FILE), script.to_string()).unwrap();
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let workspace = NewWorkspace {
        name: "相手の場所".into(),
        path: place.to_string_lossy().into_owned(),
        git: None,
    };
    let workspace = made(writer.add_workspace(&operation(11), &workspace).unwrap());
    let talk = NewThread {
        title: Some("相手の題".into()),
        workspace,
        profile: None,
        provider: Some(kind.name().into()),
        model: None,
        effort: None,
    };
    let peer = made(writer.add_thread(&operation(12), &talk).unwrap()).to_string();
    drop(writer);
    house.sql(
        r#"INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
        INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{}',
            '{"instruct":["same_project"],"contact":["same_project"]}', '[]', '{}', 'x' FROM profile_versions"#,
    );
    peer
}

/// ACZ-10：取り消した応答で読んだ依頼は、新しいSessionに、一度だけ届く。送り手には、二つ目の依頼にならない
#[test]
fn a_request_read_in_an_undone_turn_arrives_once_more() {
    each(|kind| {
        let idle = |script| (0..6).fold(script, |script, _| kind.begin(script).then("complete"));
        let script = idle(Script::new().with(launch(1))).with(launch(2));
        let house = House::new(kind, &idle(script));
        let me = acz_store::Ulid::from_number(house.who.0).to_string();
        let send = run(&[
            "send",
            "--to",
            &me,
            "--kind",
            "request",
            "--body",
            "架空の依頼",
            "--json",
        ]);
        let theirs = kind.begin(Script::new()).with(send).then("complete");
        let peer = peer(&house, kind, &idle(theirs));
        let _live = house.start();

        house.say("一番の依頼");
        let mine = format!(
            "SELECT group_concat(state, ' ') FROM (SELECT * FROM turns
             WHERE thread_id = '{me}' ORDER BY number)"
        );
        house.until(&mine, "completed");
        let body = json!({ "operation": new_operation(), "text": "相手への指示" });
        let path = format!("/api/v1/threads/{peer}/inputs");
        assert_eq!(house.change("POST", &path, &body).status, 200);
        let read = format!(
            "SELECT count(*) FROM turn_inputs AS i JOIN turns AS t
                 ON t.thread_id = i.thread_id AND t.number = i.turn
             WHERE i.thread_id = '{me}' AND i.kind = 'request' AND t.state = 'completed'"
        );
        house.until(&read, "1");
        house.settle();

        let seen = preview(&house, 1);
        let again = &seen["again"];
        assert_eq!(again.as_array().unwrap().len(), 1, "{seen}");
        // 画面に出す、本文の初め
        let text = again[0]["text"].as_str().unwrap_or_default();
        assert!(text.contains("架空の依頼"), "{seen}");
        assert_eq!(
            (&again[0]["kind"], &again[0]["peer"]),
            (&json!("request"), &json!(peer))
        );
        let opened = launches(&house);
        let told = rewind(&house, 1, &seen["seen"], &new_operation());
        assert_eq!(told.status, 200, "{kind:?} {told:?}");
        // 戻した直後には送らない。利用者が確かめて再開する
        let held =
            format!("SELECT group_concat(reason) FROM thread_holds WHERE thread_id = '{me}'");
        assert_eq!(house.one(&held), "stopped");
        let body = json!({ "operation": new_operation(), "reason": "stopped" });
        let told = house.change("POST", &house.thread("release"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        house.until(&read, "2");
        house.settle();

        let handed = handed_after(&house, opened);
        let with = handed.iter().filter(|one| one.contains("架空の依頼"));
        assert_eq!(with.count(), 1, "{kind:?}\n{}", handed.concat());
        let requests = "SELECT count(*) FROM messages WHERE kind = 'request'";
        assert_eq!(house.one(requests), "1");
    });
}
