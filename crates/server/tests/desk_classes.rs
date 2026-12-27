//! 道具の分類を、利用者が画面で決める（10章、12章、ACZ-27）。本物のサーバーと、偽のCLIで動かす。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

const AT: &str = "/api/v1/tool-classes";
const WAITING: &str = "SELECT id FROM approvals WHERE state = 'waiting'";

fn put(house: &House, class: &str, seen: &Value) -> Told {
    let body =
        json!({ "operation": new_operation(), "tool": "mail/send", "class": class, "seen": seen });
    house.change("PUT", AT, &body)
}

/// 尋ねた道具が一覧に出て、「読むだけ」にすると尋ねずに通り、戻すとまた尋ねる。見ていた分類と違えば、変えない
#[test]
fn acz_27_a_tool_class_is_decided_on_the_screen() {
    let kind = Kind::Codex;
    let call = json!({ "do": "ask", "mcp": "mail/send" });
    let mut script = Script::new().with(launch(1));
    for _ in 0..3 {
        script = kind.begin(script).with(call.clone()).then("complete");
    }
    let house = House::new(kind, &script);
    let _live = house.start();
    assert_eq!(house.get(AT), json!({ "tools": [] }));
    let asked = |words: &str| {
        house.say(words);
        house.until(
            "SELECT count(*) FROM approvals WHERE state = 'waiting'",
            "1",
        );
        let id = house.one(WAITING);
        let path = format!("/api/v1/approvals/{id}/answer");
        assert_eq!(
            house
                .change("POST", &path, &json!({ "allow": true }))
                .status,
            200
        );
    };

    asked("一番");
    house.until(STATES, "completed");
    let tool = json!({ "tool": "mail/send", "server": "mail", "name": "send", "class": null });
    assert_eq!(house.get(AT), json!({ "tools": [tool] }));

    let blind = json!({ "operation": new_operation(), "tool": "mail/send", "class": "read" });
    let nameless =
        json!({ "operation": new_operation(), "tool": "mail", "class": "read", "seen": null });
    for body in [blind, nameless] {
        assert_eq!(house.change("PUT", AT, &body).status, 400, "{body}");
    }
    assert_eq!(put(&house, "read", &json!("external")).status, 409);
    assert_eq!(house.get(AT)["tools"][0]["class"], Value::Null);

    assert_eq!(put(&house, "read", &Value::Null).status, 200);
    assert_eq!(house.get(AT)["tools"][0]["class"], json!("read"));
    house.say("二番");
    house.until(STATES, "completed completed");
    assert_eq!(
        house.one("SELECT count(*) FROM approvals"),
        "1",
        "尋ねずに通る"
    );

    assert_eq!(put(&house, "external", &Value::Null).status, 409);
    assert_eq!(put(&house, "external", &json!("read")).status, 200);
    asked("三番");
    house.until(STATES, "completed completed completed");
    assert_eq!(
        house.one("SELECT kind FROM approvals ORDER BY created_at DESC, id DESC LIMIT 1"),
        "external"
    );
}
