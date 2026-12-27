//! 送らない場所を、利用者が画面で足し、直し、外す（9章、12章、ACZ-22）。本物のサーバーと、偽のCLIで動かす。

mod common;

use std::path::Path;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

const RULES: &str = "/api/v1/path-rules";
const REMOVE: &str = "/api/v1/path-rules/remove";

fn deny(provider: &str) -> Value {
    json!({ "all": "allow", "except": { provider: "deny" } })
}

fn near(house: &House, path: &Path) -> Value {
    let path: String = path
        .to_string_lossy()
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect();
    house.get(&format!("{RULES}/near?path={path}"))
}

/// 会話の数。`inside`（作業フォルダが場所の中）と `around`（作業フォルダが場所を含む）
fn talks(found: &Value) -> (usize, usize) {
    let count = |name: &str| found[name].as_array().unwrap().len();
    (count("inside"), count("around"))
}

fn put(house: &House, path: &Path, ai: &Value, seen: &Value) -> Told {
    let body = json!({ "operation": new_operation(), "path": path, "ai": ai, "seen": seen });
    house.change("PUT", RULES, &body)
}

/// 足して、直して、外す。見ていた値と違えば、何も変えない
#[test]
fn acz_22_a_closed_place_is_changed_only_from_what_was_seen() {
    let house = House::new(Kind::Claude, &Script::new());
    for folder in ["work/sub", "work/subway"] {
        std::fs::create_dir_all(house.at(folder)).unwrap();
    }
    let _live = house.start();
    let work = acz_os_platform::real_place(&house.at("work")).unwrap();
    let key = acz_os_platform::workspace_path_key(&work.to_string_lossy());
    house.sql(&format!(
        "UPDATE workspaces SET path = '{}', path_key = '{key}'",
        work.display()
    ));
    assert_eq!(house.get(RULES), json!({ "rules": [] }));

    // 会話との重なりは、向きを分ける。名前の頭が同じだけの場所は、重ならない
    let sub = work.join("sub");
    assert_eq!(talks(&near(&house, &work)), (1, 0));
    assert_eq!(talks(&near(&house, work.parent().unwrap())), (1, 0));
    assert_eq!(talks(&near(&house, &sub)), (0, 1));
    let other = house.at("work/sub/../subway");
    assert_eq!(
        near(&house, &other)["path"],
        json!(work.join("subway")),
        "別の書き方は、同じ場所にする"
    );

    let codex = deny("codex");
    let first = json!({ "operation": new_operation(), "path": sub, "ai": codex, "seen": null });
    let told = house.change("PUT", RULES, &first);
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(house.get(RULES)["rules"][0]["ai"], codex);
    let found = near(&house, &house.at("work/subway/../sub"));
    assert_eq!(found["rule"]["ai"], codex, "{found}");
    assert_eq!(talks(&near(&house, &other)), (0, 1));
    // 上の場所の規則は、中の場所を見るときに示す
    assert_eq!(put(&house, &work, &deny("agy"), &Value::Null).status, 200);
    assert_eq!(near(&house, &sub)["above"][0]["path"], json!(work));
    assert_eq!(near(&house, &work)["above"], json!([]));

    let rules = house.get(RULES);
    let open = json!({ "all": "allow" });
    let relative =
        json!({ "operation": new_operation(), "path": "work", "ai": codex, "seen": null });
    let gone = json!({ "operation": new_operation(), "path": house.at("gone"), "ai": codex, "seen": null });
    // 送らないプロバイダがない値は、規則にしない
    let empty = json!({ "operation": new_operation(), "path": sub, "ai": open, "seen": codex });
    let blind = json!({ "operation": new_operation(), "path": sub, "ai": codex });
    for body in [relative, gone, empty, blind] {
        let told = house.change("PUT", RULES, &body);
        assert_eq!(told.status, 400, "{body} {told:?}");
    }
    let agy = deny("agy");
    for seen in [Value::Null, agy.clone()] {
        let told = put(&house, &sub, &agy, &seen);
        assert_eq!(told.status, 409, "{seen} {told:?}");
        let body = json!({ "operation": new_operation(), "path": sub, "seen": agy });
        assert_eq!(house.change("POST", REMOVE, &body).status, 409);
    }
    assert_eq!(house.get(RULES), rules);

    assert_eq!(put(&house, &sub, &agy, &codex).status, 200);
    let added = house.get(RULES)["rules"][1]["added_at"].clone();
    assert_eq!(added, rules["rules"][1]["added_at"], "足した時刻は変えない");
    // 同じ操作の再送は、もう一度は行わない
    assert_eq!(house.change("PUT", RULES, &first).status, 200);
    assert_eq!(near(&house, &sub)["rule"]["ai"], agy);

    // フォルダがもうなくても、外せる
    std::fs::remove_dir(house.at("work/sub")).unwrap();
    let body = json!({ "operation": new_operation(), "path": sub, "seen": agy });
    for _ in 0..2 {
        let told = house.change("POST", REMOVE, &body);
        assert_eq!(told.status, 200, "{told:?}");
    }
    let left = house.get(RULES);
    assert_eq!(left["rules"].as_array().unwrap().len(), 1, "{left}");
}

/// CLIを起動した後に足した規則も、次の道具の呼び出しから効く。agyは、作業フォルダの外を読むときに尋ねる
#[test]
fn acz_22_a_place_closed_after_launch_holds_at_the_next_tool_call() {
    each(|kind| {
        let read = json!({ "do": "ask", "command": "cat ../outside/a.txt" });
        let mut script = Script::new().with(launch(1));
        script = kind.begin(script).with(read.clone()).then("complete");
        script = kind.begin(script).with(read).then("complete");
        let house = House::new(kind, &script);
        std::fs::create_dir_all(house.at("outside")).unwrap();
        std::fs::write(house.at("outside/a.txt"), "秘密").unwrap();
        house.sql(
            "INSERT INTO settings VALUES ('approval_mode', '\"full_access\"', 'x')
             ON CONFLICT DO UPDATE SET value = excluded.value",
        );
        let _live = house.start();
        house.say("一番");
        house.until(STATES, "completed");
        let told = put(
            &house,
            &house.at("outside"),
            &deny(kind.name()),
            &Value::Null,
        );
        assert_eq!(told.status, 200, "{told:?}");
        house.say("二番");
        house.until(STATES, "completed completed");

        let asked: Vec<Value> = match kind {
            Kind::Claude => house.records.of("hook"),
            _ => house.records.of("permission"),
        };
        let allowed: Vec<bool> = asked
            .iter()
            .map(|one| one["decision"] == json!("allow") || one["allow"] == json!(true))
            .collect();
        assert_eq!(allowed, [true, false], "{} {asked:?}", kind.name());
    });
}

/// ネットワークの場所は、開かずに断る。開けば、相手につなぎに行き、待たされる（10章）
#[cfg(windows)]
#[test]
fn acz_22_a_network_place_is_refused_without_being_opened() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    // このPCの共有の書き方。守りがなくても、外へは出ない
    let path = r"\\localhost\acz-no-such-share\a";
    let told = put(&house, Path::new(path), &deny("codex"), &Value::Null);
    let body = json!({ "operation": new_operation(), "path": path });
    let added = house.change("POST", "/api/v1/workspaces", &body);
    for told in [told, added] {
        assert_eq!(told.status, 400, "{told:?}");
        let why = told.body["message"].as_str().unwrap();
        assert!(why.contains("ネットワークの場所"), "{why}");
    }
    assert_eq!(house.get(RULES), json!({ "rules": [] }));
}
