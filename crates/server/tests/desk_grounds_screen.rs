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
use common::wmh::{LEAD, USER};
use edge::{Edge, web};

const Q: &str = "wmh:question/00000000000000000000000071";
const G: &str = "wmh:goal/00000000000000000000000081";
const CHILD: &str = "wmh:goal/00000000000000000000000082";
const R: &str = "wmh:report/00000000000000000000000073";
const UNREAD: &str = "wmh:doc/00000000000000000000000083@1";
const GONE: &str = "wmh:doc/00000000000000000000000084@2";
const GIT: &str = "git:0123456789abcdef@0123456789abcdef:docs/a.md";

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

/// `of` に当たるものの文字を、順に。題は後から読むので、読み終えるまで待つ
#[track_caller]
fn all(edge: &mut Edge, of: &str, want: &[&str]) {
    let read = format!("[...document.querySelectorAll('{of}')].map(one => one.textContent)");
    edge.wait(&format!(
        "(() => {{ const all = {read}; return all.length === {} && !all.some(one => one.includes('読んでいる')); }})()",
        want.len()
    ));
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

/// 達成の前に、条件ごとの根拠を開いて確かめられる
#[test]
fn what_a_goal_was_judged_on_is_read_before_it_is_achieved() {
    let Some(web) = web() else { return };
    let met = |id: &str, text: &str, evidence: Value| {
        json!({ "id": id, "text": text, "requires": [], "result": "met", "evidence": evidence,
            "note": null, "assessed_by": LEAD, "needs_recheck": [] })
    };
    let mut by_child = met("c2", "子で足りる条件", json!([]));
    by_child["requires"] = json!([CHILD]);
    let mut by_proxy = met("c3", "代理で見た条件", json!([]));
    by_proxy["proxy"] = json!("unreviewed");
    by_proxy["recorded_by"] = json!(LEAD);
    let mut unmet = met("c4", "まだの条件", json!([]));
    unmet["result"] = json!("unmet");
    let criteria = json!([
        met(
            "c1",
            "根拠のある条件",
            json!([format!("{R}#L1"), UNREAD, GONE, GIT])
        ),
        by_child,
        by_proxy,
        unmet,
    ]);
    let wmh = json!({
        "inbox": data(json!({ "items": [turn("goal_judge", G, "架空の目標")] })),
        format!("show {G}@1"): shown(G, "架空の目標", json!({ "outcome": "一覧が使える", "criteria": criteria })),
        format!("show {R}"): shown(R, "架空の報告\u{202e}", json!({ "result": "succeeded", "body": "確かめた中身" })),
        format!("show {CHILD}"): shown(CHILD, "架空の子の目標", json!({})),
        format!("show {LEAD}"): shown(LEAD, "実装担当", json!({})),
        format!("show {UNREAD}"): refuse("busy"),
        format!("show {GONE}"): refuse("not_found"),
    });
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let mut house = house(&wmh, &empty);
    let (_live, mut edge) = open(&mut house, web);
    edge.press("架空の目標");
    let row = |n: u32| format!(".opened > ul > li:nth-child({n})");
    all(
        &mut edge,
        &format!("{} li", row(1)),
        &[
            "架空の報告⟨U+202E⟩　中身",
            &format!("取得できない　{UNREAD}　中身"),
            &format!("もうない　{GONE}　中身"),
            &format!("{GIT}（この画面では開けない）"),
        ],
    );
    all(
        &mut edge,
        &format!("{} p", row(2)),
        &["子の目標で満たした（根拠は付いていない）："],
    );
    all(
        &mut edge,
        &format!("{} li", row(2)),
        &["架空の子の目標　中身"],
    );
    // 名前を読むまでは、参照が出る
    edge.see("記録した人：実装担当");
    let proxy = "代理の評価（本人は、まだ確かめていない）。記録した人：実装担当";
    all(
        &mut edge,
        &format!("{} p", row(3)),
        &[proxy, "根拠は付いていない。"],
    );
    all(
        &mut edge,
        &format!("{} p", row(4)),
        &["根拠は付いていない。"],
    );
    assert!(!edge.shown().contains('\u{202e}'));

    // 箇所の付いた参照も、対象を開ける
    edge.press(&format!("{R} の中身を見る"));
    edge.see("確かめた中身");
    edge.press("閉じる");
    // 読めない根拠があっても、判断の欄は出る
    edge.see("達成にする…");
    assert_eq!(edge.wrong, Vec::<String>::new());
}
