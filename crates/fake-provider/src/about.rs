//! 版とログインを尋ねる呼び方への返事。台本は使わない。
//!
//! 作業フォルダの [`ABOUT_FILE`] で、返事を変えられる。`{"claude": {"version": "…", "login": 1}}`。
//! `login` は終了コードで、`version` か `login` が `"hang"` なら、返事をしない。
//! ログインを尋ねられたことは、[`asked_file`] を置いて残す。

use std::time::Duration;

use serde_json::Value;

use crate::Provider;

pub const ABOUT_FILE: &str = "fake-about.json";

/// `name` のCLIがログインを尋ねられたときに置くファイル。CLIは同時に動くので、分ける。
pub fn asked_file(name: &str) -> String {
    format!("fake-about.asked-{name}")
}

/// 版かログインの呼び方なら、返事をして、終了コードを返す。
pub(crate) fn answer(provider: Provider) -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (name, login, version): (&str, &[&str], &str) = match provider {
        Provider::Claude => ("claude", &["auth", "status"], "2.1.354 (Claude Code)"),
        Provider::Codex => ("codex", &["login", "status"], "codex-cli 0.167.0-alpha.3.2"),
        Provider::Acp => ("agy", &["login", "--status"], "1.6.4"),
    };
    let is_login = args == login;
    if !is_login && args != ["--version"] {
        return None;
    }
    let told = std::fs::read_to_string(ABOUT_FILE).ok();
    let told: Value = told
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let told = &told[name][if is_login { "login" } else { "version" }];
    if told == "hang" {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    if !is_login {
        println!("{}", told.as_str().unwrap_or(version));
        return Some(0);
    }
    let _ = std::fs::write(asked_file(name), "");
    // 本物の返事には、利用者の情報が入り得る
    println!("made-up-account@example.test");
    Some(told.as_i64().unwrap_or(0) as i32)
}
