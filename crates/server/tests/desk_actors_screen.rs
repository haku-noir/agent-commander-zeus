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
