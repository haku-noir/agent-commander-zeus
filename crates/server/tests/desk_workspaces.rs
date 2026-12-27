//! 画面の作業場所の口（docs/DETAIL.md 10章「作業場所を作る」「初めの登録」）。worktreeを作る、片付ける、
//! 登録の前に調べる。

mod common;

use std::path::PathBuf;
use std::sync::Barrier;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

fn house() -> House {
    House::new(Kind::Claude, &Script::new())
}

/// 返事の中の、今の作業場所
fn places(house: &House, archived: bool) -> Vec<Value> {
    let listed = house.get(&format!("/api/v1/workspaces?archived={archived}"));
    listed["workspaces"].as_array().unwrap().clone()
}

/// `work` を登録し直す（Gitのリポジトリになる）。その作業場所の番号
#[track_caller]
fn register(house: &House, path: PathBuf) -> String {
    let body = json!({ "operation": new_operation(), "path": path });
    let told = house.change("POST", "/api/v1/workspaces", &body);
    assert_eq!(told.status, 200, "{told:?}");
    let item = told.body["items"][0]["ref"].as_str().unwrap();
    item.rsplit('/').next().unwrap().into()
}

fn worktree(house: &House, from: &str, operation: &str, name: &str) -> Told {
    let body = json!({ "operation": operation, "name": name });
    house.change(
        "POST",
        &format!("/api/v1/workspaces/{from}/worktrees"),
        &body,
    )
}

fn branches(house: &House) -> String {
    git(
        &house.at("work"),
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
}

/// 断ったわけ。何も残っていないことも確かめる
#[track_caller]
fn refused(house: &House, from: &str, name: &str) -> String {
    let before = (places(house, true).len(), branches(house));
    let told = worktree(house, from, &new_operation(), name);
    assert!([400, 404, 409].contains(&told.status), "{told:?}");
    assert_eq!((places(house, true).len(), branches(house)), before);
    told.body["message"].as_str().unwrap().into()
}

fn close(house: &House, id: &str, operation: &str) -> Told {
    let body = json!({ "operation": operation });
    house.change("POST", &format!("/api/v1/workspaces/{id}/archive"), &body)
}

fn look(house: &House, path: &std::path::Path) -> Told {
    let path = path.to_string_lossy().replace('\\', "/");
    let encoded: String = path
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    let key = format!("Bearer {}", house.key);
    let at = format!("/api/v1/workspaces/look?path={encoded}");
    let told = house.call("GET", &[("Authorization", &key)], &at, None);
    told.unwrap()
}

#[test]
fn acz_56_57_the_screen_makes_a_worktree_once() {
    let house = house();
    let _live = house.start();
    let from = register(&house, house.at("work"));
    let operation = new_operation();
    let told = worktree(&house, &from, &operation, "ui-1");
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(told.body["branch"], "ui-1", "{told:?}");
    let at = PathBuf::from(told.body["path"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(at.join("a.txt")).unwrap(), "一つ目");
    let again = worktree(&house, &from, &operation, "ui-1");
    assert_eq!(
        (again.status, &again.body["again"], &again.body["path"]),
        (200, &json!(true), &told.body["path"]),
        "{again:?}"
    );
    let made: Vec<_> = places(&house, false)
        .into_iter()
        .filter(|one| one["kind"] == "worktree")
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(branches(&house), "main\nui-1\n");
    assert!(refused(&house, &from, "ui-1").contains("もうある"));
}

#[test]
fn acz_56_one_of_two_worktrees_of_a_name_is_made_at_once() {
    let house = house();
    let _live = house.start();
    let from = register(&house, house.at("work"));
    for round in 0..4 {
        let name = format!("same-{round}");
        let line = Barrier::new(2);
        let got: Vec<u16> = std::thread::scope(|scope| {
            let all: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        line.wait();
                        worktree(&house, &from, &new_operation(), &name).status
                    })
                })
                .collect();
            all.into_iter().map(|one| one.join().unwrap()).collect()
        });
        assert_eq!(
            got.iter().filter(|status| **status == 200).count(),
            1,
            "{round}回目 {got:?}"
        );
    }
}

#[test]
fn acz_25_the_screen_does_not_make_a_worktree_where_it_must_not() {
    let house = house();
    let _live = house.start();
    let from = register(&house, house.at("work"));
    let plain = register(&house, house.at("home"));
    assert!(refused(&house, &plain, "a").contains("Git"));
    refused(&house, &from, "../a");
    refused(&house, &from, "-a");
    refused(&house, "00000000000000000000000001", "a");
    house.sql("UPDATE repositories SET frozen_at = 'x'");
    assert!(refused(&house, &from, "a").contains("凍結"));
    house.sql("UPDATE repositories SET frozen_at = NULL");
    assert_eq!(close(&house, &from, &new_operation()).status, 200);
    refused(&house, &from, "a");
}

/// 利用者には、今のプロバイダがないので、送らない場所では断らず、規則を引き継ぐ
#[test]
fn acz_22_a_worktree_made_on_the_screen_inherits_the_closed_places() {
    let house = house();
    let _live = house.start();
    let from = register(&house, house.at("work"));
    let work = places(&house, false)
        .into_iter()
        .find(|one| one["id"] == json!(from))
        .unwrap();
    let work = work["path"].as_str().unwrap().to_owned();
    let body = json!({ "operation": new_operation(), "path": work, "ai": { "all": "allow", "except": { "codex": "deny" } }, "seen": null });
    let told = house.change("PUT", "/api/v1/path-rules", &body);
    assert_eq!(told.status, 200, "{told:?}");
    let told = worktree(&house, &from, &new_operation(), "closed-1");
    assert_eq!(told.status, 200, "{told:?}");
    let rules = house.get("/api/v1/path-rules");
    let rules = rules["rules"].as_array().unwrap();
    let new = told.body["path"].as_str().unwrap();
    let inherited = rules.iter().find(|one| one["path"] == json!(new));
    let inherited = inherited.unwrap_or_else(|| panic!("{rules:?}"));
    assert_eq!(inherited["ai"]["except"]["codex"], "deny", "{rules:?}");
}

#[test]
fn acz_56_a_workspace_is_put_away_without_touching_its_folder() {
    let house = house();
    let _live = house.start();
    let from = register(&house, house.at("work"));
    let told = worktree(&house, &from, &new_operation(), "done-1");
    let at = PathBuf::from(told.body["path"].as_str().unwrap());
    let found = places(&house, false)
        .into_iter()
        .find(|one| one["name"] == "done-1");
    let id = found.unwrap()["id"].as_str().unwrap().to_owned();
    let operation = new_operation();
    let closed = close(&house, &id, &operation);
    assert_eq!(closed.status, 200, "{closed:?}");
    let again = close(&house, &id, &operation);
    assert_eq!(again.body["again"], true, "{again:?}");
    assert!(
        places(&house, false)
            .iter()
            .all(|one| one["id"] != json!(id))
    );
    let all = places(&house, true);
    let kept = all.iter().find(|one| one["id"] == json!(id)).unwrap();
    assert_eq!(kept["archived"], true);
    assert!(at.join("a.txt").is_file());
    assert!(branches(&house).contains("done-1"));
    assert_eq!(close(&house, &id, &new_operation()).status, 404);
    // 登録し直すと、戻る
    assert_eq!(register(&house, at), id);
    assert!(
        places(&house, false)
            .iter()
            .any(|one| one["id"] == json!(id))
    );
}

/// 登録の前に、当たるリポジトリと今の設定を見る。何も書かない
#[test]
fn acz_25_a_folder_is_looked_at_before_it_is_registered() {
    let house = house();
    let _live = house.start();
    let from = register(&house, house.at("work"));
    let repositories = house.get("/api/v1/repositories");
    let id = repositories["repositories"][0]["id"].as_str().unwrap();
    let body = json!({ "operation": new_operation(), "audience": "public", "push_policy": "deny",
        "generation": house.get("/api/v1/state")["generation"], "seen": {} });
    let told = house.change("PATCH", &format!("/api/v1/repositories/{id}"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    // 同じ最初のコミットを持つ、登録していない複製
    git(&house.at("home"), &["clone", "-q", "../work", "copy"]);
    let before = (places(&house, true), house.get("/api/v1/repositories"));
    let seen = look(&house, &house.at("home/copy"));
    assert_eq!(seen.status, 200, "{seen:?}");
    assert_eq!(seen.body["git"], true, "{seen:?}");
    assert_eq!(seen.body["workspace"], Value::Null, "{seen:?}");
    let known = &seen.body["repositories"][0];
    assert_eq!(
        (&known["id"], &known["audience"], &known["push_policy"]),
        (&json!(id), &json!("public"), &json!("deny")),
        "{seen:?}"
    );
    assert_eq!(seen.body["roots"].as_array().unwrap().len(), 1, "{seen:?}");
    let seen = look(&house, &house.at("work"));
    assert_eq!(seen.body["workspace"], json!(from), "{seen:?}");
    let seen = look(&house, &house.at("home"));
    assert_eq!(
        (&seen.body["git"], &seen.body["repositories"]),
        (&json!(false), &json!([])),
        "{seen:?}"
    );
    for (path, say) in [
        (PathBuf::from("work"), "絶対"),
        (house.at("no-such"), "フォルダ"),
        (house.at("work/a.txt"), "フォルダ"),
        (PathBuf::from("//host.invalid/share"), "ネットワーク"),
    ] {
        let told = look(&house, &path);
        assert!([400, 409].contains(&told.status), "{path:?} {told:?}");
        let message = told.body["message"].as_str().unwrap();
        assert!(message.contains(say), "{path:?} {message}");
    }
    assert_eq!(
        (places(&house, true), house.get("/api/v1/repositories")),
        before
    );
}
