//! 承認モードと渡す鍵の名前は、見ていた値を付けて変える（10章、ACZ-27）。知らずに緩めないため。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

#[test]
fn acz_27_a_mode_and_passed_names_are_changed_only_from_what_was_seen() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    let set = |mut body: Value| {
        body["operation"] = json!(new_operation());
        house.change("PATCH", "/api/v1/settings", &body).status
    };
    let now = || {
        let state = house.get("/api/v1/state");
        (state["approval_mode"].clone(), state["pass_names"].clone())
    };
    assert_eq!(now(), (json!("default"), json!([])));

    // 見ていた値がなければ、変えない。自動で続けるかは、付けなくてよい
    assert_eq!(set(json!({ "approval_mode": "full_access" })), 400);
    assert_eq!(set(json!({ "pass_names": ["A_KEY"] })), 400);
    let other = json!({ "pass_names": [] });
    assert_eq!(set(json!({ "approval_mode": "auto", "seen": other })), 400);
    assert_eq!(set(json!({ "auto_resume": false })), 200);
    assert_eq!(now(), (json!("default"), json!([])));

    let seen = json!({ "approval_mode": "default", "pass_names": [] });
    let both = json!({ "operation": new_operation(), "approval_mode": "request_review",
                       "pass_names": ["B_KEY", "A_KEY"], "seen": seen });
    for _ in 0..2 {
        // 同じ操作の再送は、値が変わった後でも、前の返事
        let told = house.change("PATCH", "/api/v1/settings", &both);
        assert_eq!(told.status, 200, "{told:?}");
    }
    let set_now = (json!("request_review"), json!(["A_KEY", "B_KEY"]));
    assert_eq!(now(), set_now);

    // ほかの画面で変わった値を、古い表示から変えない
    let stale = json!({ "approval_mode": "default" });
    assert_eq!(
        set(json!({ "approval_mode": "full_access", "seen": stale })),
        409
    );
    let stale = json!({ "pass_names": ["A_KEY"] });
    assert_eq!(
        set(json!({ "pass_names": ["A_KEY", "C_KEY"], "seen": stale })),
        409
    );
    let stale = json!({ "approval_mode": "request_review", "pass_names": [] });
    let body = json!({ "approval_mode": "full_access", "pass_names": ["C_KEY"], "seen": stale });
    assert_eq!(set(body), 409, "片方でも違えば、どちらも変えない");
    assert_eq!(now(), set_now);
    let seen = json!({ "pass_names": ["B_KEY", "A_KEY"] });
    assert_eq!(set(json!({ "pass_names": ["A_KEY"], "seen": seen })), 200);
    assert_eq!(now().1, json!(["A_KEY"]));
}
