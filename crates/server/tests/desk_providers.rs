//! プロバイダのCLIの版とログインの確かめ（12章「初めの設定」）。偽のCLIだけを動かす。

mod common;

use acz_fake_provider::about::{ABOUT_FILE, asked_file};
use acz_fake_provider::harness::Script;
use common::live::{House, Kind};
use serde_json::{Value, json};

/// `about` のとおりに返す偽のCLIを置いて、尋ねる。返すのは、名前ごとの答えと、ログインを尋ねたCLI。
fn looked(house: &House, about: Value) -> (Vec<Value>, Vec<String>) {
    let data = house.root.path();
    std::fs::write(data.join(ABOUT_FILE), about.to_string()).unwrap();
    let names = ["agy", "claude", "codex"];
    for name in names {
        let _ = std::fs::remove_file(data.join(asked_file(name)));
    }
    let told = house.get("/api/v1/providers");
    assert!(!told.to_string().contains("made-up-account"), "{told}");
    let asked = names.into_iter();
    let asked = asked.filter(|name| data.join(asked_file(name)).exists());
    let asked = asked.map(str::to_owned).collect();
    (told["providers"].as_array().unwrap().clone(), asked)
}

fn said(one: &Value) -> (&str, bool, &str, &str) {
    let text = |name: &str| one[name].as_str().unwrap_or_default();
    let found = one["found"].as_bool().unwrap();
    (text("name"), found, text("version"), text("login"))
}

#[test]
fn versions_and_logins_are_told() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();

    let (all, asked) = looked(&house, json!({ "codex": { "login": 1 } }));
    let all: Vec<_> = all.iter().map(said).collect();
    assert_eq!(
        all,
        [
            ("claude", true, "2.1.354", "done"),
            ("codex", true, "0.167.0-alpha.3.2", "missing"),
            ("agy", true, "1.6.4", "done"),
        ]
    );
    assert_eq!(asked, ["agy", "claude", "codex"]);

    // 古い版と、版の読めないものには、ログインを尋ねない。知らない終了コードは、分からない
    let old = json!({
        "claude": { "version": "2.1.353 (Claude Code)" },
        "codex": { "version": "codex-cli" },
        "agy": { "login": 2 },
    });
    let (all, asked) = looked(&house, old);
    let logins: Vec<_> = all.iter().map(said).map(|one| (one.2, one.3)).collect();
    assert_eq!(
        logins,
        [
            ("2.1.353", "unknown"),
            ("", "unknown"),
            ("1.6.4", "unknown")
        ]
    );
    assert_eq!(asked, ["agy"]);
    assert!(all[0]["why"].as_str().unwrap().contains("2.1.354 以上"));
    assert_eq!(all[1]["why"], "版が読めない");

    // 返事がないものは、打ち切る。ほかの分は、出る
    let hung = json!({ "claude": { "version": "hang" }, "agy": { "login": "hang" } });
    let (all, _) = looked(&house, hung);
    let logins: Vec<_> = all.iter().map(said).map(|one| (one.1, one.3)).collect();
    assert_eq!(
        logins,
        [(true, "unknown"), (true, "done"), (true, "unknown")]
    );
    assert_eq!(all[0]["why"], "版を尋ねたが、時間内に返事がない");
    assert_eq!(all[2]["why"], "ログインを尋ねたが、時間内に返事がない");
}

#[test]
fn a_program_that_is_not_there_is_told_as_not_found() {
    let house = House::new(Kind::Claude, &Script::new());
    let rest = house.at("conf/rest.toml");
    let written = std::fs::read_to_string(&rest).unwrap();
    let missing = house.at("bin/no-such-claude");
    let text: Vec<String> = written
        .lines()
        .map(|line| match line.starts_with("claude = ") {
            true => format!("claude = '{}'", missing.display()),
            false => line.to_owned(),
        })
        .collect();
    std::fs::write(&rest, text.join("\n")).unwrap();
    let _live = house.start();
    let told = house.get("/api/v1/providers");
    let claude = told["providers"][0].clone();
    assert_eq!(said(&claude), ("claude", false, "", "unknown"));
    assert_eq!(claude["why"], "見つからない");
}
