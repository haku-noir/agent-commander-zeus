//! 「あなたの番」の、決める前に読むもの。本物のサーバーと画面に、偽の `wmh` をつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use std::path::PathBuf;

use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::USER;
use edge::{Edge, web};

const Q: &str = "wmh:question/00000000000000000000000071";

fn turn(kind: &str, reference: &str, title: &str) -> Value {
    json!({ "kind": kind, "ref": format!("{reference}@1"), "rev": 3, "title": title,
        "since": "2030-01-01T10:00:00.000Z", "from": USER })
}

fn shown(reference: &str, title: &str, detail: Value) -> Value {
    data(
        json!({ "items": [{ "ref": reference, "status": "ok", "rev": 3, "title": title,
        "ai": { "all": "allow", "except": {} }, "external": "none", "detail": detail }] }),
    )
}

/// サーバーを始め、`acz open` のリンクで開いて、「あなたの番」を出す
fn open(house: &mut House, web: PathBuf) -> (Live, Edge) {
    house.web = Some(web);
    let live = house.start();
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");
    (live, edge)
}

/// `of` に当たるものの文字を、順に
#[track_caller]
fn all(edge: &mut Edge, of: &str, want: &[&str]) {
    let read = format!("[...document.querySelectorAll('{of}')].map(one => one.textContent)");
    edge.wait(&format!("{read}.length === {}", want.len()));
    assert_eq!(edge.eval(&read), json!(want), "{of}");
}

/// 選択肢の説明は、一覧と、選ぶ欄の両方で、選ぶ前に読める。説明は文字のまま
#[test]
fn what_each_choice_means_is_read_before_choosing() {
    let Some(web) = web() else { return };
    let text = "動画も分ける\n<b>太字</b>\u{202e}終";
    let wmh = json!({
        "inbox": data(json!({ "items": [turn("question_decide", Q, "架空の問い")] })),
        format!("show {Q}@1"): shown(Q, "架空の問い", json!({ "text": "どこまで分けるか", "recommended": 2,
            "options": [{ "no": 1, "label": "JPEGだけ" }, { "no": 2, "label": "全部", "text": text },
                { "no": 3, "label": "分けない", "text": null }] })),
    });
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let mut house = house(&wmh, &empty);
    let (_live, mut edge) = open(&mut house, web);
    edge.press("架空の問い");
    let read = "全部（推奨）動画も分ける\n<b>太字</b>⟨U+202E⟩終";
    all(&mut edge, ".opened ol li", &["JPEGだけ", read, "分けない"]);
    edge.press("答えを確定する…");
    all(
        &mut edge,
        ".judge label:has(input[type=radio])",
        &["JPEGだけ", read, "分けない", "選ばずに、文で決める"],
    );
    // 説明は、見出しの下に、改行を残して出る
    assert_eq!(
        edge.eval("(() => { const one = document.querySelector('.judge .describe'); const style = getComputedStyle(one); return [style.display, style.whiteSpace]; })()"),
        json!(["block", "pre-wrap"])
    );
    assert!(!edge.shown().contains('\u{202e}'));
    assert_eq!(
        edge.eval("document.querySelectorAll('.opened b b, .describe b').length"),
        json!(0)
    );
    assert_eq!(edge.wrong, Vec::<String>::new());
}
