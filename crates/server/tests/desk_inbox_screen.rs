//! 「あなたの番」のWMHとKBPの分を、画面で通す。本物のサーバーと画面に、偽の `wmh`、`kbp` をつなぐ。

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
const T: &str = "wmh:task/00000000000000000000000072";
const R: &str = "wmh:report/00000000000000000000000073";
const P: &str = "kbp:proposal/00000000000000000000000074";
/// 文字のまま出るはずのもの。右から左の向きの指定は、印にする
const MARKUP: &str = "<img src=x onerror=alert(1)>本文\u{202e}逆";

fn turn(kind: &str, reference: &str, rev: i64, title: &str, since: &str) -> Value {
    json!({ "kind": kind, "ref": format!("{reference}@1"), "rev": rev, "title": title, "since": since, "from": USER })
}

fn shown(reference: &str, rev: i64, title: &str, detail: Value) -> Value {
    data(
        json!({ "items": [{ "ref": reference, "status": "ok", "rev": rev, "title": title,
        "ai": { "all": "allow", "except": { "codex": "deny" } }, "external": "none", "detail": detail }] }),
    )
}

fn inbox(items: &[Value]) -> Value {
    data(json!({ "items": items }))
}

fn done(reference: &str) -> Value {
    data(json!({ "items": [{ "ref": reference, "state": "done", "rev": 20 }] }))
}

fn wmh(question_rev: i64) -> Value {
    let proxy = json!({ "kind": "proxy_review", "ref": format!("{T}@1"), "record": "00000000000000000000000075",
        "rev": 3, "title": "架空の代理の記録", "since": "2030-01-01T09:00:00.000Z" });
    json!({
        "inbox": inbox(&[
            turn("question_decide", Q, question_rev, "架空の問い", "2030-01-01T10:00:00.000Z"),
            turn("task_review", T, 9, "架空の作業", "2030-01-01T11:00:00.000Z"),
            proxy,
        ]),
        format!("show {Q}@1"): shown(Q, question_rev, "架空の問い", json!({ "text": MARKUP, "recommended": 2,
            "options": [{ "no": 1, "label": "上に置く" }, { "no": 2, "label": "下に置く" }] })),
        format!("show {T}@1"): shown(T, 9, "架空の作業", json!({ "report_in_review": R, "purpose": "日付を得る",
            "conditions": [{ "id": "c1", "text": "撮影日を読み取る" }] })),
        format!("show {R}"): shown(R, 2, "一回目の報告", json!({ "result": "succeeded", "body": "架空の報告の本文",
            "checked": "三枚で確かめた", "checks": [{ "condition": "c1", "result": "met", "how": "三枚を開いた" }] })),
        "question conclude": done(Q),
        "task return": done(T),
    })
}

fn kbp() -> Value {
    json!({
        "inbox": inbox(&[turn("proposal", P, 2, "架空の変更案", "2030-01-01T12:00:00.000Z")]),
        format!("proposal show {P}@1"): data(json!({ "ref": format!("{P}@1"), "rev": 2, "title": "架空の変更案",
            "reason": "架空のわけ", "changes": [{ "field": "body", "before": "前の文", "after": "後の文" }],
            "checks": [{ "ok": true, "message": "今の版に対する変更" }] })),
        "proposal reject": refuse("conflict"),
    })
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

/// 開いた欄の、選択肢を選ぶ
#[track_caller]
fn choose(edge: &mut Edge, label: &str) {
    edge.wait(&format!(
        "(() => {{ const found = [...document.querySelectorAll('.judge label')].find(one => one.textContent.startsWith('{label}'));
                  found?.querySelector('input').click(); return !!found; }})()"
    ));
}

/// 中身を見て決める。本文は文字のまま出し、見せた版を付けて送る
#[test]
fn the_turns_of_wmh_and_kbp_are_read_and_decided_on_the_screen() {
    let Some(web) = web() else { return };
    let mut house = house(&wmh(1), &kbp());
    let (_live, mut edge) = open(&mut house, web);
    edge.see("あなたの番 4");
    edge.see("代理の記録の確認は、まだこの画面でできない");
    assert!(!edge.shown().contains("決めることはありません"));

    edge.press("架空の問い");
    edge.see("<img src=x onerror=alert(1)>本文⟨");
    edge.see("下に置く（推奨）");
    edge.see("codex に送らない");
    edge.press("答えを確定する…");
    choose(&mut edge, "下に置く");
    edge.press("答えを確定する");
    edge.see("答えを確定する：行われた");
    let (words, input) = &sent(&house, "wmh", "question conclude")[0];
    assert_eq!(input["choice"], 2, "{input}");
    assert!(
        words.windows(2).any(|two| two == ["--expect", "1"]),
        "{words:?}"
    );

    edge.press("架空の作業");
    edge.see("架空の報告の本文");
    edge.see("撮影日を読み取る　満たした　確かめ方：三枚を開いた");
    edge.press("差し戻す…");
    // わけを書くまで、送れない
    edge.wait("[...document.querySelectorAll('.judge button')].some(one => one.textContent === '差し戻す' && one.disabled)");
    edge.fill("わけ", "二枚目を確かめてください");
    edge.press("差し戻す");
    edge.see("差し戻す：行われた");
    let (words, input) = &sent(&house, "wmh", "task return")[0];
    assert_eq!(input["reason"], "二枚目を確かめてください", "{input}");
    assert!(
        words.windows(2).any(|two| two == ["--expect", "9"]),
        "{words:?}"
    );

    // 見た後に変わっていれば、行わない
    edge.press("架空の変更案");
    edge.see("後の文");
    edge.press("却下する…");
    edge.fill("わけ", "要らない");
    edge.press("却下する");
    edge.see("見た後に変わっていたので、行われなかった");
    assert_eq!(sent(&house, "kbp", "proposal reject").len(), 1);
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 取得できないことを、ないことにしない。開いた後に変われば、読み直すまで決めさせない
#[test]
fn what_cannot_be_read_or_has_changed_is_not_decided() {
    let Some(web) = web() else { return };
    let mut house = house(&wmh(1), &json!({ "inbox": refuse("busy") }));
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let often = "rescan_seconds = 0.2\nchanges_viewing_seconds = 0.3";
    std::fs::write(
        house.at("conf/rest.toml"),
        rest.replace("rescan_seconds = 0.2", often),
    )
    .unwrap();
    let (_live, mut edge) = open(&mut house, web);
    edge.see("KBPを取得できない");
    edge.see("あなたの番 3?");
    assert!(!edge.shown().contains("KBPで、決めることはありません"));

    edge.press("架空の問い");
    edge.press("答えを確定する…");
    choose(&mut edge, "上に置く");
    // ほかで問いが変わり、ACZが変化を読むと、画面も読み直す
    let mut changed = wmh(2);
    changed["changes"] = json!({ "data": { "position": "wmhg:2", "items": [{ "ref": format!("{Q}@1"), "type": "version",
        "actor": USER, "op": "00000000000000000000000076", "at": "x" }] }, "more": { "limited": 0, "withheld": 0, "next": "wmhg:2" } });
    set(&house, &changed, &json!({ "inbox": refuse("busy") }));
    edge.see("開いた後に、変わった");
    edge.wait("!document.querySelector('.judge')");
    edge.press("読み直す");
    edge.miss("開いた後に、変わった");
    edge.press("答えを確定する");
    edge.see("答えを確定する：行われた");
    let words = &sent(&house, "wmh", "question conclude")[0].0;
    assert!(
        words.windows(2).any(|two| two == ["--expect", "2"]),
        "{words:?}"
    );

    // 結果の分からない判断がある対象には、次の判断を出さない
    changed["task return"] = refuse("busy");
    set(&house, &changed, &json!({ "inbox": refuse("busy") }));
    edge.press("架空の作業");
    edge.press("差し戻す…");
    edge.fill("わけ", "もう一度");
    edge.press("差し戻す");
    edge.see("前に送った判断の結果がまだ分からないので、次の判断は送れない");
    edge.wait(
        r#"!document.querySelector("[aria-label='架空の作業'] .opened [aria-label='判断']")"#,
    );

    // 読めて空のときだけ、「ない」と言う
    set(
        &house,
        &json!({ "inbox": inbox(&[]), "changes": changed["changes"] }),
        &json!({ "inbox": inbox(&[]) }),
    );
    edge.see("KBPで、決めることはありません。");
    edge.see("WMHで、決めることはありません。");
    assert_eq!(edge.wrong, Vec::<String>::new());
}
