//! 日ごとの控えと、画面の控えの口。本物のサーバーで確かめる。会話は架空。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_store::{BackupInfo, BackupReason, backups};
use serde_json::{Value, json};

use common::live::*;

/// 書き終えた控え
fn kept(house: &House) -> Vec<BackupInfo> {
    let listed = backups(&house.root).unwrap().into_iter();
    listed.map(|one| one.info.unwrap()).collect()
}

#[track_caller]
fn answered(house: &House, path: &str, body: Value) -> Value {
    let told = house.change("POST", path, &body);
    assert_eq!(told.status, 200, "{path} {told:?}");
    told.body
}

/// 二つの会話が同時にその日の最初のTurnを始めても、控えは一つ。「今すぐ取る」は、送り直しても一つ
#[test]
fn two_talks_share_the_days_backup_and_the_screen_can_take_another() {
    let kind = Kind::Claude;
    let script = kind
        .begin(Script::new())
        .with(text("はい"))
        .then("complete");
    let house = House::new(kind, &script);
    // 壊れて移したDB。掃除が見つけて、知らせる
    let broken = house.root.sky().join("broken-01QAP30VM0M9AH7HZ0YVNAG2HK");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("acz.sqlite3"), "架空").unwrap();
    let live = house.start();

    let empty = json!({ "last": null, "failed": null, "unusable": 0, "broken": 1 });
    assert_eq!(house.get("/api/v1/backups"), empty);

    let workspace = house.one("SELECT id FROM workspaces");
    let new = json!({ "operation": new_operation(), "workspace": workspace,
                      "provider": kind.name() });
    let second = answered(&house, "/api/v1/threads", new);
    let second = second["items"][0]["ref"].as_str().unwrap();
    let second = second.rsplit('/').next().unwrap();
    let second = format!("/api/v1/threads/{second}/inputs");
    let first = house.thread("inputs");
    std::thread::scope(|both| {
        for path in [&first, &second] {
            let house = &house;
            both.spawn(move || {
                let body = json!({ "operation": new_operation(), "text": "始める" });
                answered(house, path, body)
            });
        }
    });
    house.until(STATES, "completed completed");

    // 写し終えるのは、Turnを待たせないので、後になり得る
    let end = Instant::now() + LIMIT;
    while house.get("/api/v1/backups")["last"].is_null() {
        assert!(Instant::now() < end, "控えができない\n{}", live.said());
        std::thread::sleep(Duration::from_millis(20));
    }
    let made = kept(&house);
    assert_eq!(made.len(), 1, "{made:?}");
    // つないでいないので、作り手はない
    assert_eq!((made[0].reason, &made[0].by), (BackupReason::Daily, &None));

    // 裏で見つけたものは、次のTurnを待たずに知らせる
    let told = "SELECT count(*) FROM notifications WHERE kind = 'backup_broken'";
    house.until(told, "1");

    let body = json!({ "operation": new_operation() });
    let taken = answered(&house, "/api/v1/backups", body.clone());
    assert_eq!(taken["failed"], Value::Null, "{taken}");
    let again = answered(&house, "/api/v1/backups", body);
    assert_eq!(again["last"], taken["last"]);
    let made = kept(&house);
    let reasons: Vec<_> = made.iter().map(|one| one.reason).collect();
    assert_eq!(reasons, [BackupReason::Daily, BackupReason::Asked]);
    assert_eq!(taken["last"], json!(made[1].at));

    // 覚えたブラウザだけが呼べる
    let body = json!({ "operation": new_operation() });
    let told = house.post(None, "/api/v1/backups", &body).unwrap();
    assert_eq!(told.status, 401, "{told:?}");
    live.kill();
}
