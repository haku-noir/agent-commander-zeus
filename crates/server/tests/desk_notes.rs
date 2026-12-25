//! 現在地の口（6章）。本物のサーバーで確かめる。直し方の決まりは `acz-rules`、値の元は `acz-store` の試験にある。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

fn house() -> House {
    let kind = Kind::Claude;
    House::new(kind, &kind.begin(Script::new()).then("complete"))
}

fn ask(house: &House, method: &str, rest: &str, mut body: Value) -> Told {
    body["operation"] = json!(new_operation());
    if body.get("seen").is_none() {
        body["seen"] = house.get(&house.thread("note"))["seen"].clone();
    }
    house.change(method, &house.thread(rest), &body)
}

#[track_caller]
fn done(house: &House, method: &str, rest: &str, body: Value) -> Value {
    let told = ask(house, method, rest, body);
    assert_eq!(told.status, 200, "{rest} {told:?}");
    house.get(&house.thread("note"))
}

#[track_caller]
fn refused(told: &Told, status: u16, error: &str) {
    let found = (told.status, told.body["error"].as_str());
    assert_eq!(found, (status, Some(error)), "{told:?}");
}

/// 足す、直す、済ませる、置き換える。前の版も読める
#[test]
fn a_note_is_edited_from_the_screen() {
    let house = house();
    let _live = house.start();
    let empty = house.get(&house.thread("note"));
    assert_eq!(
        (&empty["version"], &empty["items"]),
        (&json!(0), &json!({}))
    );

    let goal = json!({ "kind": "goal", "text": "写真を並べ替える" });
    done(&house, "POST", "note/items", goal);
    let decided = json!({ "kind": "decided", "text": "撮影日で並べる" });
    let note = done(&house, "POST", "note/items", decided);
    assert_eq!(
        (&note["unrecorded"], &note["author"]),
        (&json!(1), &json!("user"))
    );
    let recorded = json!({ "about": "wmh:decision/1" });
    let note = done(&house, "PATCH", "note/items/2", recorded);
    let item = json!([{ "id": 2, "text": "撮影日で並べる", "about": "wmh:decision/1" }]);
    assert_eq!(
        (&note["unrecorded"], &note["items"]["decided"]),
        (&json!(0), &item)
    );
    // 同じ中身では、版が増えない
    let same = done(
        &house,
        "PATCH",
        "note/items/2",
        json!({ "text": "撮影日で並べる" }),
    );
    assert_eq!(same, note);
    let note = done(&house, "PATCH", "note/items/2", json!({ "about": null }));
    assert_eq!(note["unrecorded"], json!(1));

    let items = json!([{ "id": 2, "kind": "decided", "text": "名前で並べる" }, { "kind": "next", "text": "試す" }]);
    let note = done(&house, "PUT", "note", json!({ "items": items }));
    let all = json!({ "decided": [{ "id": 2, "text": "名前で並べる" }], "next": [{ "id": 3, "text": "試す" }] });
    assert_eq!(note["items"], all);
    let note = done(&house, "POST", "note/items/3/done", json!({}));
    assert_eq!(note["version"], json!(6));
    let versions = note["versions"].as_array().unwrap();
    assert_eq!((versions.len(), &versions[0]["version"]), (6, &json!(6)));
    let first = house.get(&house.thread("note?version=1"));
    assert_eq!(first["items"]["goal"][0]["text"], json!("写真を並べ替える"));
    assert!(first["items"].get("decided").is_none());
}

/// ACZ-21：古い版を見た変更と、秘密らしい文字列は断る。断る答えに、書いた文は出ない
#[test]
fn acz_21_a_refusal_shows_the_place_and_never_the_words() {
    let house = house();
    let _live = house.start();
    let old = house.get(&house.thread("note"))["seen"].clone();
    let next = |text: &str| json!({ "kind": "next", "text": text });
    let note = done(&house, "POST", "note/items", next("一"));
    let mut late = next("二");
    late["seen"] = old;
    refused(&ask(&house, "POST", "note/items", late), 409, "conflict");

    let key = format!("ghp_{}", "a1B2".repeat(9));
    let told = ask(
        &house,
        "POST",
        "note/items",
        next(&format!("一行目\n鍵 {key}")),
    );
    refused(&told, 400, "invalid_input");
    let places = json!([{ "id": null, "nth": 0, "about": false, "line": 2 }]);
    assert_eq!(told.body["detail"]["places"], places);
    assert!(told.body["message"].as_str().unwrap().contains("2行目"));
    let about = json!({ "about": "password=架空の値" });
    let wrong = [
        ask(
            &house,
            "PATCH",
            "note/items/1",
            json!({ "text": format!("x {key}") }),
        ),
        ask(&house, "PATCH", "note/items/1", about),
        ask(&house, "PUT", "note", json!({ "items": [next(&key)] })),
        // 形が違う本文の、読めないわけ
        ask(
            &house,
            "POST",
            "note/items",
            json!({ "kind": "next", "text": "x", key.as_str(): 1 }),
        ),
        ask(
            &house,
            "POST",
            "note/items",
            json!({ "kind": key, "text": "x" }),
        ),
        ask(
            &house,
            "POST",
            "note/items",
            json!({ "kind": "next", "text": { "a": key } }),
        ),
        ask(&house, "PUT", "note", json!({ "items": key })),
        ask(&house, "PATCH", "note/items/1", json!({ key.as_str(): 1 })),
    ];
    for told in [told].iter().chain(&wrong) {
        refused(told, 400, "invalid_input");
        let said = told.body.to_string();
        assert!(!said.contains(&key) && !said.contains("架空の値"), "{said}");
    }
    assert_eq!(house.get(&house.thread("note")), note);
}

/// 上限を超えたら、縮められる項目を示す。未決と、触れてはいけないことは入らない
#[test]
fn too_long_a_note_shows_what_may_be_cut() {
    let house = house();
    let _live = house.start();
    for kind in ["open", "avoid", "decided"] {
        let long = json!({ "kind": kind, "text": "長".repeat(800) });
        done(&house, "POST", "note/items", long);
    }
    let told = ask(
        &house,
        "POST",
        "note/items",
        json!({ "kind": "next", "text": "長".repeat(500) }),
    );
    refused(&told, 409, "blocked");
    let detail = &told.body["detail"];
    assert_eq!(detail["limit"], json!(8192));
    let shrink: Vec<_> = detail["shrink"].as_array().unwrap().iter().collect();
    let kinds: Vec<_> = shrink
        .iter()
        .map(|one| (&one["id"], one["kind"].as_str()))
        .collect();
    assert_eq!(
        kinds,
        [(&json!(3), Some("decided")), (&Value::Null, Some("next"))]
    );
    assert!(!told.body.to_string().contains("長"));

    refused(
        &ask(&house, "PATCH", "note/items/9", json!({ "text": "x" })),
        404,
        "not_found",
    );
    refused(
        &ask(&house, "POST", "note/items/x/done", json!({})),
        400,
        "invalid_input",
    );
    let away = "/api/v1/threads/00000000000000000000000009/note";
    for path in [away, &house.thread("note?version=9")] {
        let key = format!("Bearer {}", house.key);
        let told = house.call("GET", &[("Authorization", &key)], path, None);
        assert_eq!(told.unwrap().status, 404, "{path}");
    }
}
