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

/// 版と一緒に、DBの世代を見る。リポジトリの区分と方針は、見ていた値も要る
#[test]
fn acz_27_a_change_from_an_old_view_is_refused() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    let call = |method: &str, path: &str, mut body: Value| {
        body["operation"] = json!(new_operation());
        house.change(method, path, &body).status
    };
    let now = house.get("/api/v1/state")["generation"].clone();
    // 控えから戻す前の画面
    let old = json!("00000000000000000000000001");

    let profile = house.get("/api/v1/profiles")["profiles"][0].clone();
    let mine = format!("/api/v1/profiles/{}", profile["id"].as_str().unwrap());
    let edit = |generation: &Value| json!({ "rev": profile["rev"], "generation": generation, "instructions": "直した" });
    assert_eq!(call("PATCH", &mine, edit(&old)), 409);
    let blind = json!({ "rev": profile["rev"], "instructions": "直した" });
    assert_eq!(call("PATCH", &mine, blind), 400);
    assert_eq!(house.get(&mine)["rev"], profile["rev"]);
    assert_eq!(call("PATCH", &mine, edit(&now)), 200);

    let seen = house.get("/api/v1/instructions")["instructions"][0]["seen"].clone();
    let put =
        |generation: &Value| json!({ "seen": seen, "generation": generation, "text": "決まり" });
    assert_eq!(call("PUT", "/api/v1/instructions", put(&old)), 409);
    assert_eq!(call("PUT", "/api/v1/instructions", put(&now)), 200);

    let place = json!({ "path": house.at("work") });
    assert_eq!(call("POST", "/api/v1/workspaces", place), 200);
    let one = house.get("/api/v1/repositories")["repositories"][0].clone();
    let at = format!("/api/v1/repositories/{}", one["id"].as_str().unwrap());
    let shared = || house.get("/api/v1/repositories")["repositories"][0].clone();
    let set = |audience: &str, seen: Value, generation: &Value| {
        let body = json!({ "audience": audience, "seen": seen, "generation": generation });
        call("PATCH", &at, body)
    };
    assert_eq!(set("public", json!({}), &old), 409);
    assert_eq!(set("public", json!({}), &now), 200);
    let blind = json!({ "audience": "private", "generation": now });
    assert_eq!(call("PATCH", &at, blind), 400);
    // ほかの画面で公開にしたのを知らずに、非公開にしない
    assert_eq!(set("private", json!({}), &now), 409);
    assert_eq!(shared()["audience"], json!("public"));
    let deny =
        json!({ "push_policy": "deny", "seen": { "audience": "public" }, "generation": now });
    assert_eq!(call("PATCH", &at, deny), 200);
    let seen = json!({ "audience": "public" });
    assert_eq!(
        set("private", seen, &now),
        409,
        "方針が変わっていても、断る"
    );
    let seen = json!({ "audience": "public", "push_policy": "deny" });
    assert_eq!(set("private", seen, &now), 200);
    assert_eq!(shared()["audience"], json!("private"));
}
