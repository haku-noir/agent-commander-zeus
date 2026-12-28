//! 担当の登録を待つ会話を、画面で通す。本物のサーバーと画面に、偽の `wmh`、`kbp` をつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use serde_json::{Value, json};

use common::live::new_operation;
use common::outside::*;
use edge::{Edge, web};

fn wmh(why: &str) -> Value {
    let inbox = data(json!({ "items": [] }));
    json!({ "inbox": inbox, "actor add": { "error": ["busy", why] } })
}

/// 登録できないわけは、画面が読んだ後に変わっても、読み直さずに出る
#[test]
fn a_new_reason_for_waiting_reaches_the_screen() {
    let Some(web) = web() else { return };
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let mut house = house(&wmh("架空のわけ一"), &empty);
    house.web = Some(web);
    let _live = house.start();
    let body = json!({ "operation": new_operation(), "actor": "new" });
    let told = house.post(Some(&house.key), &house.thread("actor"), &body);
    let status = told.map(|told| told.status);
    assert_eq!(status, Some(200));
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("会話");
    edge.press("題のない会話");
    edge.see("まだ登録できていない（架空のわけ一）。送り直している。");

    set(&house, &wmh("架空のわけ二"), &empty);
    edge.see("まだ登録できていない（架空のわけ二）。送り直している。");
}

/// 会話を消すと、登録した記録の名前もなくなる。今は使われていない担当は、WMHが答える名前で出す
#[test]
fn a_free_actor_without_a_record_is_named_by_wmh() {
    const WHO: &str = "wmh:actor/000000000000000000000000A1";
    let listed = json!([{ "ref": WHO, "title": "架空の実装担当", "state": "active", "actor_kind": "agent" }]);
    let wmh = json!({ "actor list": data(json!({ "items": listed })) });
    let house = house(&wmh, &json!({}));
    let _live = house.start();
    // 付けて外した記録だけがある（登録の記録はない）
    house.sql(&format!(
        "INSERT INTO thread_actors SELECT id, '{WHO}', '2030-01-01T10:00:00.000Z', '2030-01-02T10:00:00.000Z'
         FROM threads LIMIT 1"
    ));
    let free = || house.get("/api/v1/actors")["actors"].clone();
    let last = "2030-01-02T10:00:00.000Z";
    let shown = free();
    assert_eq!(
        (&shown[0]["ref"], &shown[0]["name"], &shown[0]["last"]),
        (&json!(WHO), &json!("架空の実装担当"), &json!(last)),
        "{shown}"
    );
    // 読めなければ、名前なし。見分けるための、参照と最後に使った時刻は残る
    let broken = json!({ "actor list": { "error": ["unavailable", "混んでいる"] } });
    set(&house, &broken, &json!({}));
    let shown = free();
    assert_eq!(
        (&shown[0]["ref"], &shown[0]["name"], &shown[0]["last"]),
        (&json!(WHO), &Value::Null, &json!(last)),
        "{shown}"
    );
}
