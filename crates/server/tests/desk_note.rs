//! 会話のエージェントが、現在地を読み、直す（6章）。本物の `acz` を、偽のCLIの中から動かす。
//!
//! `seen` は版ごとに変わるので、台本は `<seen` と書き、試験が画面の口で読んだものをファイルに置いてから進める。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

const SEEN: &str = "<seen";

fn acz_run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

/// 読むだけで終える応答を、余分に足す
fn idle(kind: Kind, script: Script) -> Script {
    (0..4).fold(script, |script, _| kind.begin(script).then("complete"))
}

/// 一つの応答の中で、呼び出しを順に行う。`k` 番目の前で、ファイル `k.go` を待つ
fn steps(kind: Kind, calls: &[Vec<&str>]) -> Script {
    let script = calls.iter().enumerate();
    let script = script.fold(kind.begin(Script::new()), |script, (at, call)| {
        let wait = json!({ "do": "wait", "file": format!("{at}.go") });
        let call = [&call[..], &["--json"]].concat();
        script.with(wait).with(acz_run(&call))
    });
    idle(kind, script.then("complete"))
}

fn note(house: &House) -> Value {
    house.get(&house.thread("note"))
}

fn commands(house: &House) -> Vec<(i64, Value)> {
    let all = house.records.of("command");
    let read = |one: &Value| {
        let out = serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap();
        (one["code"].as_i64().unwrap(), out)
    };
    all.iter().map(read).collect()
}

/// `at` 番目の呼び出しを進めて、その答えを返す。`seen` は、今の版のもの
fn step(house: &House, at: usize) -> (i64, Value) {
    let seen = note(house)["seen"].as_str().unwrap().to_owned();
    std::fs::write(house.at("work").join("seen"), seen).unwrap();
    house.go(&format!("{at}.go"));
    let end = Instant::now() + LIMIT;
    while commands(house).len() <= at {
        assert!(Instant::now() < end, "呼び出し {at} が終わらない");
        std::thread::sleep(Duration::from_millis(50));
    }
    commands(house).swap_remove(at)
}

fn set_input() -> String {
    json!([
        { "id": 1, "kind": "goal", "text": "新しい目的" },
        { "kind": "avoid", "text": "触れない所" },
    ])
    .to_string()
}

/// 1件ずつ足して、直して、済ませ、全体を置き換える。直した返事の `seen` は、次の直しに使える。古い `seen` は断る
#[test]
fn the_agent_reads_and_rewrites_its_note() {
    each(|kind| {
        let all = set_input();
        let add = |kind: &'static str, body: &'static str| {
            vec![
                "note", "add", "--kind", kind, "--body", body, "--expect", SEEN,
            ]
        };
        let calls = vec![
            vec!["note", "show"],
            add("goal", "架空の目的"),
            add("open", "架空の未決"),
            vec![
                "note",
                "change",
                "2",
                "--body",
                "直した未決",
                "--about",
                "利用者の返事",
                "--expect",
                SEEN,
            ],
            vec!["note", "done", "2", "--expect", SEEN],
            vec!["note", "set", "--body", &all, "--expect", SEEN],
            vec!["note", "done", "1", "--expect", "0000000000000000"],
            vec!["note", "show"],
        ];
        let house = House::new(kind, &steps(kind, &calls));
        let _live = house.start();
        house.say("始めて");

        let (code, shown) = step(&house, 0);
        assert_eq!((code, &shown["data"]["version"]), (0, &json!(0)), "{shown}");
        for at in 1..=5 {
            let (code, out) = step(&house, at);
            assert_eq!(code, 0, "{kind:?} {out}");
            assert_eq!(out["data"]["seen"], note(&house)["seen"], "{at} {out}");
        }
        let (code, stale) = step(&house, 6);
        assert_eq!(
            (code, &stale["error"]["code"]),
            (1, &json!("conflict")),
            "{stale}"
        );
        let (_, shown) = step(&house, 7);
        let now = &shown["data"];
        assert_eq!(now["version"], 5, "{shown}");
        assert_eq!(now["author"], "agent");
        assert_eq!(
            now["items"],
            json!({
                "goal": [{ "id": 1, "text": "新しい目的" }],
                "avoid": [{ "id": 3, "text": "触れない所" }],
            })
        );
        house.until(STATES, "completed");
        let kept = "SELECT group_concat(DISTINCT author || written_turn) FROM notes";
        assert_eq!(house.one(kept), "agent1");
        house.check();
    });
}

/// 断る答えに、書いた文を出さない。上限を超えたら、縮める候補を示す
#[test]
fn what_cannot_be_written_is_said_without_the_words() {
    let kind = Kind::Claude;
    let long = "長".repeat(2000);
    let secret = "password=架空の値";
    let calls = vec![
        vec![
            "note", "add", "--kind", "next", "--body", &long, "--expect", SEEN,
        ],
        vec![
            "note", "add", "--kind", "next", "--body", &long, "--expect", SEEN,
        ],
        vec![
            "note", "add", "--kind", "next", "--body", secret, "--expect", SEEN,
        ],
        vec![
            "note", "add", "--kind", "memo", "--body", "x", "--expect", SEEN,
        ],
        vec!["note", "add", "--kind", "next", "--body", "x"],
        vec![
            "note",
            "set",
            "--body",
            "[{\"kind\":\"next\",\"word\":\"秘密の語\"}]",
            "--expect",
            SEEN,
        ],
    ];
    let house = House::new(kind, &steps(kind, &calls));
    let _live = house.start();
    house.say("始めて");
    assert_eq!(step(&house, 0).0, 0);
    let answers: Vec<(i64, Value)> = (1..calls.len()).map(|at| step(&house, at)).collect();
    let said: Vec<(i64, &str)> = answers
        .iter()
        .map(|(code, out)| (*code, out["error"]["code"].as_str().unwrap()))
        .collect();
    assert_eq!(
        said,
        [
            (1, "blocked"),
            (2, "invalid_input"),
            (2, "invalid_input"),
            (2, "invalid_input"),
            (2, "invalid_input"),
        ]
    );
    let words = |at: usize| {
        answers[at].1["error"]["message"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(words(0).contains("項目 1（next、"), "{}", words(0));
    assert!(words(1).contains("1行目"), "{}", words(1));
    for (at, hidden) in [(0, "長長"), (1, "架空の値"), (4, "秘密の語")] {
        assert!(!words(at).contains(hidden), "{}", words(at));
    }
    assert_eq!(house.one("SELECT count(*) FROM notes"), "1");
}

/// 今のプロバイダに送れない現在地は、読ませない。直せなかったわけも同じ文にして、項目があるかを知らせない
#[test]
fn acz_23_24_a_note_that_cannot_be_given_is_not_read() {
    let kind = Kind::Claude;
    let secret = "password=架空の値";
    let first = vec![
        "note",
        "add",
        "--kind",
        "goal",
        "--body",
        "架空の目的",
        "--expect",
        SEEN,
        "--json",
    ];
    let wait = |file: &str| json!({ "do": "wait", "file": file });
    let script = kind.begin(Script::new()).with(wait("0.go"));
    let script = script.with(acz_run(&first)).then("complete");
    let mut script = kind.begin(script);
    let later = [
        vec!["note", "show"],
        vec!["note", "show", "--for", "ai"],
        vec!["note", "show"],
        vec!["note", "show"],
        vec!["note", "done", "99", "--expect", SEEN],
        vec![
            "note", "add", "--kind", "next", "--body", secret, "--expect", SEEN,
        ],
    ];
    for (at, call) in later.iter().enumerate() {
        let call = [&call[..], &["--json"]].concat();
        script = script
            .with(wait(&format!("{}.go", at + 1)))
            .with(acz_run(&call));
    }
    let house = House::new(kind, &idle(kind, script.then("complete")));
    let _live = house.start();
    // 利用者の版は、いつでも渡せる。後の版が渡せなくなっても、こちらに替えて返さない
    let seen = note(&house)["seen"].clone();
    let body = json!({ "operation": new_operation(), "seen": seen, "kind": "avoid", "text": "利用者の項目" });
    let told = house.change("POST", &house.thread("note/items"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    house.say("始めて");
    assert_eq!(step(&house, 0).0, 0);
    house.until(STATES, "completed");

    house.say("続けて");
    let (code, shown) = step(&house, 1);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(shown["data"]["items"]["goal"][0]["text"], "架空の目的");
    // 読んだことは、今のTurnの「渡したもの」に残る。値は、書いたTurnからたどる
    let listed =
        "SELECT group_concat(how || ' ' || range || ' ' || (ref LIKE 'acz:thread/%#turn=1'))
                  FROM given_items WHERE turn = 2 AND section = 'note'";
    assert_eq!(house.one(listed), "opened v2 1");

    let deny = |provider: &str| {
        let value = format!(r#"{{"all":"allow","except":{{"{provider}":"deny"}}}}"#);
        house.sql(&format!(
            "UPDATE turns SET ai_start = '{value}', ai = '{value}' WHERE number = 1"
        ));
    };
    // ほかのプロバイダに送れないだけなら読める。どのプロバイダにも送れるものだけを求められたら、返さない
    deny("codex");
    let (code, out) = step(&house, 2);
    assert_eq!(
        (code, &out["error"]["code"]),
        (1, &json!("blocked")),
        "{out}"
    );
    assert!(!out.to_string().contains("架空の目的"), "{out}");
    assert_eq!(step(&house, 3).0, 0);

    // 書いた所が、このプロバイダに送れなくなった
    deny(kind.name());
    let unreadable = (json!("blocked"), json!("読めない。利用者に尋ねる"));
    for at in 4..=6 {
        let (code, out) = step(&house, at);
        let got = (
            out["error"]["code"].clone(),
            out["error"]["message"].clone(),
        );
        assert_eq!((code, got), (1, unreadable.clone()), "{at} {out}");
        let out = out.to_string();
        assert!(
            !out.contains("架空の目的") && !out.contains("利用者の項目"),
            "{out}"
        );
    }
    house.until(STATES, "completed completed");
}
