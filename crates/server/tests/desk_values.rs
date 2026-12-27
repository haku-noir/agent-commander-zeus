//! 会話を送ってよいプロバイダを、利用者が画面で変える。変わったことは、`acz changes` でほかの製品に伝わる。

mod common;

use acz_fake_provider::harness::Script;
use acz_store::Ulid;
use serde_json::{Value, json};

use common::live::*;

/// 厳しくすると、すぐ送れなくなり、初めのTurnと、変えた人を知らせる。緩めると戻り、同じように知らせる
#[test]
fn a_person_changes_who_may_read_a_talk() {
    let kind = Kind::Claude;
    let script = kind
        .begin(Script::new())
        .with(text("一つ目"))
        .then("complete");
    let house = House::new(kind, &script);
    let user = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";
    house.sql(&format!(
        "INSERT INTO settings VALUES ('user_actor', '\"{user}\"', 'x')"
    ));
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    let talk = format!("acz:thread/{}", Ulid::from_number(house.who.0));
    let turn = format!("{talk}#turn=1");
    let acz = |args: &[&str]| -> Value {
        let (_, out, err) = house.acz(&[args, &["--json"]].concat(), &[]);
        serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"))
    };
    let status = || {
        let got = acz(&["resolve", &turn, "--for", "ai:codex"]);
        got["data"]["items"][0]["status"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let begin = acz(&["changes", "--for", "index"])["data"]["position"].clone();
    let changes = || {
        acz(&[
            "changes",
            "--for",
            "index",
            "--after",
            begin.as_str().unwrap(),
        ])["data"]["items"]
            .clone()
    };
    assert_eq!((status().as_str(), changes()), ("ok", json!([])));

    let set = |ai: Value| {
        let operation = new_operation();
        let seen = house.get(&house.thread("value"))["own"].clone();
        let told = house.change(
            "PUT",
            &house.thread("value"),
            &json!({ "operation": operation, "ai": ai, "seen": seen }),
        );
        assert_eq!(told.status, 200, "{told:?}");
        operation
    };
    let strict = json!({ "all": "allow", "except": { "codex": "deny" } });
    let operation = set(strict.clone());
    assert_eq!(status(), "withheld");
    let told = changes();
    assert_eq!(told.as_array().unwrap().len(), 1, "{told}");
    let one = &told[0];
    assert_eq!(
        (&one["ref"], &one["type"], &one["first_turn"]),
        (&json!(talk), &json!("visibility"), &json!(1))
    );
    assert_eq!(
        (&one["actor"], &one["op"]),
        (&json!(user), &json!(operation))
    );
    assert_eq!(
        house.get(&house.thread("value")),
        json!({ "own": strict, "whole": strict, "others": { "all": "allow" } })
    );
    // 見ていた値を付けなければ、変えない。前に見た値のままなら、ほかで厳しくした分を緩めない
    let open = json!({ "all": "allow" });
    let blind = json!({ "operation": new_operation(), "ai": open });
    let stale = json!({ "operation": new_operation(), "ai": open, "seen": open });
    for (body, status) in [(blind, 400), (stale, 409)] {
        let told = house.change("PUT", &house.thread("value"), &body);
        assert_eq!(told.status, status, "{told:?}");
    }
    assert_eq!(house.get(&house.thread("value"))["own"], strict);

    let operation = set(json!({ "all": "allow" }));
    assert_eq!(status(), "ok");
    let told = changes();
    assert_eq!(told.as_array().unwrap().len(), 2, "{told}");
    let one = &told[1];
    assert_eq!(
        (&one["type"], &one["first_turn"]),
        (&json!("visibility"), &json!(1))
    );
    assert_eq!(
        (&one["actor"], &one["op"]),
        (&json!(user), &json!(operation))
    );
    // 形の違う値は、断る
    let wrong = json!({ "operation": new_operation(), "ai": { "all": "maybe" },
                        "seen": { "all": "allow" } });
    assert_eq!(
        house.change("PUT", &house.thread("value"), &wrong).status,
        400
    );
    house.check();
}
