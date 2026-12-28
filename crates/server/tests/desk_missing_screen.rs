//! 相手が控えから戻って消えた判断の後始末を、画面で通す。本物のサーバーと画面に、偽の `wmh`、`kbp` をつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use serde_json::{Value, json};

use common::outside::*;
use common::wmh::{LEAD, USER};
use edge::{Edge, web};

const Q: &str = "wmh:question/00000000000000000000000071";
const T: &str = "wmh:task/00000000000000000000000072";
const R: &str = "wmh:report/00000000000000000000000073";

fn shown(reference: &str, rev: i64, detail: Value) -> Value {
    data(
        json!({ "items": [{ "ref": reference, "status": "ok", "rev": rev, "title": "架空の対象", "detail": detail }] }),
    )
}

fn wmh(question_rev: i64) -> Value {
    let turn = |kind: &str, reference: &str, rev: i64, title: &str| json!({ "kind": kind, "ref": format!("{reference}@1"), "rev": rev, "title": title, "since": "2030-01-01T10:00:00.000Z", "from": USER });
    let mut script = json!({
        "inbox": data(json!({ "items": [turn("question_decide", Q, question_rev, "架空の問い"), turn("task_review", T, 9, "架空の作業")] })),
        format!("show {Q}@1"): shown(Q, question_rev, json!({ "text": "どちらに置くか", "options": [{ "no": 1, "label": "上に置く" }, { "no": 2, "label": "下に置く" }] })),
        format!("show {T}@1"): shown(T, 9, json!({ "report_in_review": R })),
        format!("show {R}"): shown(R, 2, json!({ "result": "succeeded", "body": "架空の報告" })),
        // 結果が分からないまま
        "question conclude": refuse("busy"),
        "task return": refuse("busy"),
    });
    // 判断の行の参照には、版がない
    for reference in [Q, T] {
        script[format!("show {reference}")] = script[format!("show {reference}@1")].clone();
    }
    script
}

/// 消えた判断は、自動では送り直さない。今の様子を見てから、版が同じなら送り直せる。違えば、送らないと決める
#[test]
fn a_lost_decision_is_resent_only_after_it_was_looked_at() {
    let Some(web) = web() else { return };
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let mut house = house(&wmh(9), &empty);
    house.web = Some(web);
    let _live = house.start();
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");

    // 問いの答えは、結果が分からないまま、相手が控えから戻る。問いは、その後に変わっている
    edge.press("架空の問い");
    edge.press("答えを確定する…");
    edge.wait(
        "(() => { const one = [...document.querySelectorAll('.judge label')].find(one => one.textContent.startsWith('下に置く')); one?.querySelector('input').click(); return !!one; })()",
    );
    edge.press("答えを確定する");
    edge.see("結果がまだ分からない");
    edge.press("架空の問い");
    let restore = |mut script: Value, from: &str, to: &str| {
        script[format!("changes --after {from}")] = refuse("resync");
        script["changes"] = data(json!({ "position": to, "items": [] }));
        set(&house, &script, &empty);
        script
    };
    let restored = restore(wmh(2), "試験:1", "新:1");
    let question = format!("[aria-label=\"控えから戻った判断 {Q}\"]");
    let has = |card: &str, words: &str| {
        format!("document.querySelector('{card}')?.innerText.includes('{words}')")
    };
    let click = |edge: &mut Edge, card: &str, name: &str| {
        edge.wait(&format!(
            "(() => {{ const one = [...document.querySelectorAll('{card} button')].find(one => one.textContent === '{name}' && !one.disabled); one?.click(); return !!one; }})()"
        ));
    };
    edge.wait(&has(&question, "相手が控えから戻り、行われたか分からない"));
    edge.wait(&has(&question, "選んだ番号：2"));
    edge.see("あなたの番 3");
    // 見る前には、どちらのボタンもない。版が変わったものは、送り直せない
    edge.wait(&format!(
        "[...document.querySelectorAll('{question} button')].map(one => one.textContent).join() === '今の様子を見る'"
    ));
    // 取得できなければ、「ない」とは見せず、どちらも選ばせない
    let mut away = restored.clone();
    away[format!("show {Q}")] = refuse("busy");
    away[format!("show {Q}@1")] = refuse("busy");
    set(&house, &away, &empty);
    click(&mut edge, &question, "今の様子を見る");
    edge.wait(&has(&question, "取得できないので、送り直せない"));
    edge.wait(&format!(
        "[...document.querySelectorAll('{question} button')].map(one => one.textContent).join() === 'もう一度読む'"
    ));
    set(&house, &restored, &empty);
    click(&mut edge, &question, "もう一度読む");
    edge.wait(&has(
        &question,
        "下した後に版が変わっているので、送り直せない",
    ));
    edge.wait(&format!("!{}", has(&question, "同じ中身で送り直す")));
    click(&mut edge, &question, "送らない");
    edge.wait(&has(&question, "答えを確定する：送らないと決めた"));
    click(&mut edge, &question, "閉じる");
    edge.wait(&format!("!document.querySelector('{question}')"));
    edge.see("あなたの番 2");

    // 差し戻しも、結果が分からないまま戻る。作業は変わっていないので、同じ中身で送り直せる
    edge.press("架空の作業");
    edge.press("差し戻す…");
    edge.fill("わけ", "もう一度");
    edge.press("差し戻す");
    edge.see("差し戻す：結果がまだ分からない");
    edge.press("架空の作業");
    let mut now = restore(wmh(2), "新:1", "新:2");
    let task = format!("[aria-label=\"控えから戻った判断 {T}\"]");
    edge.wait(&has(&task, "わけ：もう一度"));
    let returned = sent(&house, "wmh", "task return").len();
    now["task return"] = data(json!({ "items": [{ "ref": T, "state": "ready", "rev": 10 }] }));
    set(&house, &now, &empty);
    click(&mut edge, &task, "今の様子を見る");
    edge.wait(&has(&task, "架空の報告"));
    // 自動では送り直さない
    assert_eq!(sent(&house, "wmh", "task return").len(), returned);
    click(&mut edge, &task, "同じ中身で送り直す");
    edge.wait(&has(&task, "差し戻す：行われた"));
    let all = sent(&house, "wmh", "task return");
    assert_eq!(all.len(), returned + 1);
    let (words, input) = all.last().unwrap();
    assert_eq!(input, &all[0].1, "{input}");
    assert!(
        words.windows(2).any(|two| two == ["--expect", "9"]),
        "{words:?}"
    );
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 消えた代理の確認は、今の一覧から記録を探して見せる。一覧を取得できなければ、「ない」とは見せない
#[test]
fn a_lost_review_is_looked_up_in_the_inbox_again() {
    let Some(web) = web() else { return };
    let at = "2030-01-01T10:00:00.000Z";
    let task = json!({ "kind": "proxy_review", "ref": format!("{T}@1"), "record": "00000000000000000000000075", "rev": 3,
        "judgment": "task accept", "title": "架空の作業", "since": at, "from": LEAD,
        "own_result": false, "source": null, "op": "00000000000000000000000078" });
    let mut script = json!({
        "inbox": data(json!({ "items": [task] })),
        format!("history {T}"): data(json!({ "events": [{ "type": "state", "op": "00000000000000000000000078", "at": at, "actor": LEAD, "decided_by": USER, "proxy": "unreviewed" }] })),
        format!("show {T}@1"): shown(T, 3, json!({ "purpose": "日付を得る" })),
        format!("show {LEAD}"): shown(LEAD, 1, json!({})),
        // 結果が分からないまま
        "review": refuse("busy"),
    });
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let mut house = house(&script, &empty);
    house.web = Some(web);
    let _live = house.start();
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");
    edge.press("架空の作業");
    edge.see("どの発言が元か、決められない。");
    edge.press("取り消す…");
    edge.fill("わけ", "まだ");
    edge.press("取り消す");
    edge.see("代理の記録を取り消す：結果がまだ分からない");
    edge.press("架空の作業");
    script["changes --after 試験:1"] = refuse("resync");
    script["changes"] = data(json!({ "position": "新:1", "items": [] }));
    set(&house, &script, &empty);
    let card = "document.querySelector('[aria-label^=\\'控えから戻った判断\\']')";
    let has = |words: &str| format!("{card}?.innerText.includes('{words}')");
    let click = |edge: &mut Edge, name: &str| {
        edge.wait(&format!(
            "(() => {{ const one = [...{card}?.querySelectorAll('button') ?? []].find(one => one.textContent === '{name}' && !one.disabled); one?.click(); return !!one; }})()"
        ));
    };
    edge.wait(&has("相手が控えから戻り、行われたか分からない"));
    let mut away = script.clone();
    away["inbox"] = refuse("busy");
    set(&house, &away, &empty);
    click(&mut edge, "今の様子を見る");
    edge.wait(&has("取得できないので、送り直せない"));
    edge.wait(&format!(
        "[...{card}.querySelectorAll('button')].map(one => one.textContent).join() === 'もう一度読む'"
    ));
    script["review"] = data(json!({ "items": [{ "ref": T, "state": "in_review", "rev": 4 }] }));
    set(&house, &script, &empty);
    click(&mut edge, "もう一度読む");
    edge.wait(&has("どの発言が元か、決められない。"));
    click(&mut edge, "同じ中身で送り直す");
    edge.wait(&format!(
        "[...{card}?.querySelectorAll('[role=status]') ?? []].some(one => one.textContent === '代理の記録を取り消す：行われた')"
    ));
    let all = sent(&house, "wmh", "review");
    assert_eq!(all.last().unwrap().1, all[0].1);
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 認める判断は、今は何を記録したかを読めなければ、送り直させない
#[test]
fn a_lost_confirm_is_not_resent_when_what_was_recorded_cannot_be_read() {
    let Some(web) = web() else { return };
    let (at, op) = ("2030-01-01T10:00:00.000Z", "00000000000000000000000078");
    let turn = json!({ "kind": "proxy_review", "ref": format!("{T}@1"), "record": "00000000000000000000000075", "rev": 3,
        "judgment": "task accept", "title": "架空の作業", "since": at, "from": LEAD,
        "own_result": false, "source": null, "op": op });
    let task = |accepted: &str| {
        let detail = json!({ "acceptance": { "op": accepted, "report": R } });
        shown(T, 3, detail)
    };
    let mut script = json!({
        "inbox": data(json!({ "items": [turn] })),
        format!("history {T}"): data(json!({ "events": [{ "type": "state", "op": op, "at": at, "actor": LEAD, "decided_by": USER, "proxy": "unreviewed" }] })),
        format!("show {T}"): task(op),
        format!("show {T}@1"): task(op),
        format!("show {R}"): shown(R, 2, json!({})),
        format!("show {LEAD}"): shown(LEAD, 1, json!({})),
        // 結果が分からないまま
        "review": refuse("busy"),
    });
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let mut house = house(&script, &empty);
    house.web = Some(web);
    let _live = house.start();
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");
    edge.press("架空の作業");
    edge.see("受け入れた報告：架空の対象");
    edge.press("認める…");
    edge.press("認める");
    edge.see("代理の記録を認める：結果がまだ分からない");

    // その後、作業は別の操作で受け入れ直されて、記録の中身を読めなくなる
    let other = task("00000000000000000000000079");
    script[format!("show {T}")] = other.clone();
    script[format!("show {T}@1")] = other;
    script["changes --after 試験:1"] = refuse("resync");
    script["changes"] = data(json!({ "position": "新:1", "items": [] }));
    set(&house, &script, &empty);
    let card = "document.querySelector('[aria-label^=\\'控えから戻った判断\\']')";
    let has = |words: &str| format!("{card}?.innerText.includes('{words}')");
    edge.wait(&has("相手が控えから戻り、行われたか分からない"));
    edge.wait(&format!(
        "(() => {{ const one = [...{card}?.querySelectorAll('button') ?? []].find(one => one.textContent === '今の様子を見る' && !one.disabled); one?.click(); return !!one; }})()"
    ));
    edge.wait(&has("何を記録したかを取得できないので、送り直せない"));
    edge.wait(&format!(
        "![...{card}.querySelectorAll('button')].some(one => one.textContent === '同じ中身で送り直す')"
    ));
    assert_eq!(sent(&house, "wmh", "review").len(), 1);
    assert_eq!(edge.wrong, Vec::<String>::new());
}
