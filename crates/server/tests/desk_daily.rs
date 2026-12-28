//! 日ごとの控えと、画面の控えの口。本物のサーバーで確かめる。会話は架空。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_store::{BackupInfo, BackupReason, SetMember, backups};
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::USER;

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

    let empty = json!({ "last": null, "failed": null, "unusable": 0, "broken": 1, "products": [] });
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

/// WMHとKBPをつないだ家
fn joined(wmh: &Value) -> House {
    let kind = Kind::Claude;
    let turns = (0..2).fold(Script::new(), |script, _| {
        kind.begin(script).with(text("はい")).then("complete")
    });
    house_with(&turns, wmh, &json!({}))
}

fn made(house: &House) -> Vec<String> {
    let one = |one: &SetMember| match &one.missing {
        Some(why) => format!("{}:{why}", one.product),
        None => one.product.clone(),
    };
    let sets = kept(house).into_iter();
    sets.map(|set| set.together.iter().map(one).collect::<Vec<_>>().join(" "))
        .collect()
}

/// 答えない製品があっても、Turnは待たない。「今すぐ取る」は、送り直すと、足りない分だけを取る
#[test]
fn a_silent_product_never_holds_a_turn_and_the_rest_is_taken_again() {
    let house = joined(&json!({ "backup create": { "hang": true } }));
    let live = house.start();
    house.say("始める");
    house.until(STATES, "completed");
    let end = Instant::now() + LIMIT;
    while sent(&house, "wmh", "backup create").is_empty() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(made(&house), [""], "まだ、どちらも足していない");
    // 取る途中で落ちた。始め直した後の準備で、同じ組に足す
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    set(
        &house,
        &json!({ "backup create": refuse("not_permitted") }),
        &json!({}),
    );
    let _live = house.start();
    house.say("続ける");
    house.until(
        "SELECT count(*) FROM notifications WHERE kind = 'backup_partial'",
        "1",
    );
    assert_eq!(made(&house), ["wmh:refused kbp"]);

    let op = json!({ "operation": new_operation() });
    let told = answered(&house, "/api/v1/backups", op.clone());
    assert_eq!(
        told["products"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["failed"].clone())
            .collect::<Vec<_>>(),
        [json!("refused"), Value::Null]
    );
    set(&house, &json!({}), &json!({}));
    let told = answered(&house, "/api/v1/backups", op);
    assert_eq!(
        (&told["failed"], &told["products"][0]["failed"]),
        (&Value::Null, &Value::Null),
        "{told}"
    );
    assert_eq!(made(&house), ["wmh:refused kbp", "kbp wmh"]);
}

/// 端末からも、サーバーが動いていてもいなくても、同じ組になる。欠けたら、そう知らせる。エージェントには作らせない
#[test]
fn the_terminal_makes_the_same_set_with_and_without_the_server() {
    let house = joined(&json!({ "backup create": [refuse("busy"), refuse("busy")] }));
    // 設定ファイルは、始めたときにできる
    house.start().kill();
    let args =
        |op: &str| ["backup", "create", "--as", USER, "--op", op, "--json"].map(str::to_owned);
    let take = |op: &str, env: &[(&str, &str)]| {
        let args = args(op);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, out, err) = house.acz(&args, env);
        let told: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
        (code, told)
    };
    let person = [("ACZ_FOR", "human")];
    let (code, told) = take(&new_operation(), &[("ACZ_FOR", "ai:claude")]);
    assert_eq!(
        (code, &told["error"]["code"]),
        (Some(1), &json!("needs_person"))
    );
    assert!(sent(&house, "wmh", "backup create").is_empty());

    let first = new_operation();
    let (_, alone) = take(&first, &person);
    let live = house.start();
    let (_, asked) = take(&new_operation(), &person);
    for told in [&alone, &asked] {
        let said = told["warnings"][0]["message"].as_str().unwrap_or_default();
        assert!(
            said.contains("WMHの控えは取れなかった") && told["data"]["backup"]["id"].is_string(),
            "{told}"
        );
    }
    assert_eq!(made(&house), ["wmh:busy kbp", "wmh:busy kbp"]);
    set(&house, &json!({}), &json!({}));
    let (_, again) = take(&first, &person);
    // 同じ控えに、足りなかった分が足される
    let id = |told: &Value| told["data"]["backup"]["id"].clone();
    assert_eq!((id(&again), &again["warnings"]), (id(&alone), &json!([])));
    let missing = |told: &Value| told["data"]["backup"]["products"][0]["missing"].clone();
    assert_eq!(
        (missing(&alone), missing(&again)),
        (json!("busy"), Value::Null)
    );
    assert_eq!(made(&house), ["kbp wmh", "wmh:busy kbp"]);
    drop(live);
}
