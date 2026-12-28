//! 代理の記録を、画面で確かめる。本物のサーバーと画面に、偽の `wmh`、`kbp` をつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use std::path::PathBuf;

use acz_fake_provider::harness::Script;
use acz_store::Ulid;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::{LEAD, USER};
use edge::{Edge, web};

const Q: &str = "wmh:question/00000000000000000000000071";
const T: &str = "wmh:task/00000000000000000000000072";
const P: &str = "kbp:proposal/00000000000000000000000074";
const OF_TASK: &str = "00000000000000000000000075";
const OF_QUESTION: &str = "00000000000000000000000076";
const OF_PROPOSAL: &str = "00000000000000000000000077";
const WORDS: &str = "撮影日の件、進めていいよ";
const OP: &str = "00000000000000000000000078";

fn record(reference: &str, record: &str, judgment: &str, title: &str, at: &str) -> Value {
    json!({ "kind": "proxy_review", "ref": format!("{reference}@1"), "record": record, "rev": 3,
        "judgment": judgment, "title": title, "since": at, "from": LEAD, "own_result": false, "source": null, "op": OP })
}

fn item(reference: &str, title: &str, detail: Value) -> Value {
    data(
        json!({ "items": [{ "ref": reference, "status": "ok", "version": 1, "rev": 3, "title": title,
        "ai": { "all": "allow", "except": { "codex": "deny" } }, "detail": detail }] }),
    )
}

fn history(at: &str) -> Value {
    data(
        json!({ "events": [{ "type": "state", "op": OP, "at": at, "actor": LEAD, "decided_by": USER,
        "proxy": "unreviewed", "source": null, "reason": "会話で聞いた" }] }),
    )
}

/// 一度応答し終えた会話があり、その1番を発端にする記録が並ぶ
fn answered(web: PathBuf) -> (House, Live, Edge) {
    let script = Kind::Claude.begin(Script::new());
    let script = script.with(text("分かりました")).then("complete");
    let mut house = house_with(&script, &json!({}), &json!({}));
    house.web = Some(web);
    let source = format!("acz:thread/{}#turn=1", Ulid::from_number(house.who.0));
    let mut of_question = record(
        Q,
        OF_QUESTION,
        "question conclude",
        "架空の問い",
        "2030-01-01T10:00:00.000Z",
    );
    of_question["own_result"] = json!(true);
    // ACZにない番
    of_question["source"] = json!(source.replace("turn=1", "turn=7"));
    let mut of_task = record(
        T,
        OF_TASK,
        "task accept",
        "架空の作業",
        "2030-01-01T09:00:00.000Z",
    );
    of_task["source"] = json!(source);
    // 記録した中身。問いは答えの確定、作業は報告の受入
    let report = "wmh:report/00000000000000000000000079";
    let concluded = json!({ "conclusion": { "op": OP, "choice": 1, "text": "一回で撮ると決めた", "scope": null, "question_version": 1 },
        "options": [{ "no": 1, "label": "一回で撮る", "text": "屋外だけ" }] });
    let accepted = json!({ "purpose": "日付を得る",
        "acceptance": { "op": OP, "report": report, "meets_current": true, "note": null } });
    let wmh = json!({
        "inbox": data(json!({ "items": [of_task, of_question] })),
        format!("history {T}"): history("2030-01-01T09:00:00.000Z"),
        format!("history {Q}"): history("2030-01-01T10:00:00.000Z"),
        format!("show {T}@1"): item(T, "架空の作業", accepted.clone()),
        // 会話の欄の参照には、版がない
        format!("show {T}"): item(T, "架空の作業", accepted),
        format!("show {Q}"): item(&format!("{Q}@1"), "架空の問い", concluded.clone()),
        format!("show {Q}@1"): item(&format!("{Q}@1"), "架空の問い", concluded),
        format!("show {report}"): item(report, "日付の報告", json!({})),
        format!("show {LEAD}"): item(LEAD, "実装担当", json!({})),
        "review": { "data": { "items": [] }, "warnings": [{ "code": "not_restored",
            "message": "作業は、受入の前に戻さなかった", "ref": T, "next": "task reopen" }] },
    });
    let mut of_proposal = record(
        P,
        OF_PROPOSAL,
        "proposal accept",
        "架空の変更案",
        "2030-01-01T11:00:00.000Z",
    );
    of_proposal["by_author"] = json!(true);
    of_proposal["from"] = json!("name:架空の担当");
    let kbp = json!({
        "inbox": data(json!({ "items": [of_proposal] })),
        format!("proposal show {P}@1"): data(json!({ "ref": format!("{P}@1"), "rev": 3, "title": "架空の変更案", "decisions": [
            { "record": OF_PROPOSAL, "op": OP, "recorded_by": "name:架空の担当", "decided_by": USER, "source": null,
              "at": "2030-01-01T11:00:00.000Z", "result": "accepted" }] })),
    });
    set(&house, &wmh, &kbp);
    let live = house.start();
    house.say(WORDS);
    house.until(
        "SELECT group_concat(state) FROM turns WHERE number = 1",
        "completed",
    );
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");
    (house, live, edge)
}

/// 本人の記録を上に並べ、元の発言を書いたまま出して、認めるか取り消す
#[test]
fn a_record_made_in_my_name_is_read_and_confirmed_or_cancelled() {
    let Some(web) = web() else { return };
    let (house, _live, mut edge) = answered(web);
    edge.wait(
        "[...document.querySelectorAll('[aria-label=\"WMHの判断\"] .turn')].map(one => one.getAttribute('aria-label')).join() === '架空の問い,架空の作業'",
    );
    edge.see("この結果を出した本人の記録です。");

    // 本人の記録。元の番がなければ、そう示す
    edge.press("架空の問い");
    edge.see("記録：問いの答えを確定した");
    edge.see("記録した人：実装担当");
    edge.see("元の番は、見つかりません。");
    edge.see("一回で撮ると決めた");
    edge.see("屋外だけ");
    // 初めの焦点は、認める・取り消すのどちらにもない。押せるようになってから確かめる
    edge.wait(
        "[...document.querySelectorAll('button')].some(one => one.textContent === '認める…' && !one.disabled)",
    );
    edge.wait("!['認める…', '取り消す…'].includes(document.activeElement?.textContent)");
    edge.press("認める…");
    edge.press("認める");
    edge.see("代理の記録を認める：行われた");
    let (words, input) = &sent(&house, "wmh", "review")[0];
    assert_eq!(
        *input,
        json!({ "items": [{ "record": OF_QUESTION, "action": "confirm" }] })
    );
    assert!(!words.contains(&"--expect".into()), "{words:?}");
    edge.press("架空の問い");

    edge.press("架空の作業");
    edge.see("エージェントが、あなたの判断として記録しました");
    edge.see("記録：報告を受け入れた");
    edge.see("受け入れた報告：日付の報告");
    edge.see("会話で聞いた");
    edge.see(WORDS);
    edge.press("対象の中身を見る");
    edge.see("日付を得る");
    edge.see("Codexに送らない");
    edge.press("閉じる");
    edge.press("取り消す…");
    edge.wait("document.querySelector('.judge button').disabled");
    edge.fill("わけ", "まだ確かめていない");
    edge.press("取り消す");
    edge.see("代理の記録を取り消す：行われた");
    // 戻せなかったものと、直す操作
    edge.see("作業は、受入の前に戻さなかった");
    edge.see("直す操作：task reopen");
    assert_eq!(
        sent(&house, "wmh", "review")[1].1,
        json!({ "items": [{ "record": OF_TASK, "action": "cancel", "reason": "まだ確かめていない" }] })
    );
    edge.press("会話を開く");
    edge.see("分かりました");
    // 会話の欄の参照から、対象を読むだけで開く
    edge.width(1400);
    edge.press("参照先を足す");
    edge.fill("参照先の文", &format!("作業の記録 {T}"));
    edge.press("保存");
    edge.press(&format!("{T} の中身を見る"));
    edge.see("日付を得る");
    edge.wait(
        "!document.querySelector('dialog .judge') && !document.querySelector('dialog textarea')",
    );
    edge.press("閉じる");
    edge.wait("!document.querySelector('dialog')");

    // 発端を決められない記録
    edge.press("あなたの番");
    edge.press("架空の変更案");
    edge.see("どの発言が元か、決められない。");
    edge.see("採用した変更案");
    edge.see("記録した人：架空の担当");
    edge.see("この変更案を書いた本人の記録です。");
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 発言と違う記録は、並べて見て分かる。何を記録したかを読めなければ、取り消せるが、認められない
#[test]
fn what_was_recorded_is_shown_beside_the_words_and_unread_records_are_not_confirmed() {
    let Some(web) = web() else { return };
    let script = Kind::Claude.begin(Script::new());
    let script = script.with(text("分かりました")).then("complete");
    let mut house = house_with(&script, &json!({}), &json!({}));
    house.web = Some(web);
    let source = format!("acz:thread/{}#turn=1", Ulid::from_number(house.who.0));
    let row = |judgment: &str, record_id: &str, title: &str| {
        let mut row = record(Q, record_id, judgment, title, "2030-01-01T10:00:00.000Z");
        row["source"] = json!(source);
        row
    };
    // 二つ目は、この画面の知らない操作
    let rows = [
        row("question conclude", OF_QUESTION, "順の問い"),
        row("question bless", OF_TASK, "知らない操作の問い"),
    ];
    let concluded = item(
        Q,
        "順の問い",
        json!({ "conclusion": { "op": OP, "choice": 2, "text": null, "scope": null, "question_version": 1 },
            "options": [{ "no": 1, "label": "甲の順" }, { "no": 2, "label": "乙の順" }] }),
    );
    let wmh = json!({
        "inbox": data(json!({ "items": rows })),
        format!("history {Q}"): history("2030-01-01T10:00:00.000Z"),
        format!("show {Q}"): concluded.clone(),
        format!("show {Q}@1"): concluded,
        format!("show {LEAD}"): item(LEAD, "実装担当", json!({})),
    });
    set(&house, &wmh, &json!({}));
    let _live = house.start();
    house.say("順は甲の順でいいよ");
    house.until(
        "SELECT group_concat(state) FROM turns WHERE number = 1",
        "completed",
    );
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");

    let button = |name: &str| {
        format!(
            "[...document.querySelectorAll('button')].find(one => one.textContent === '{name}')"
        )
    };
    let (confirm, cancel) = (button("認める…"), button("取り消す…"));
    edge.press("順の問い");
    edge.see("順は甲の順でいいよ");
    edge.see("選んだ答え：2. 乙の順");
    edge.wait(&format!("{confirm}?.disabled === false"));
    edge.press("順の問い");

    edge.press("知らない操作の問い");
    edge.see("何を記録したかを取得できないので、認められない：知らない種類の操作");
    edge.see("順は甲の順でいいよ");
    edge.wait(&format!("{cancel}?.disabled === false"));
    edge.wait(&format!("{confirm}?.disabled === true"));
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 取り消した権利は、今の一覧にない。出来事に付いた権利から読み、「取り消した」と出す
#[test]
fn a_revoked_right_is_read_and_shown_as_revoked() {
    let Some(web) = web() else { return };
    const G: &str = "wmh:goal/00000000000000000000000081";
    let row = record(
        G,
        OF_TASK,
        "grant revoke",
        "架空の目標",
        "2030-01-01T09:00:00.000Z",
    );
    let events = data(
        json!({ "events": [{ "type": "rights", "op": OP, "at": "2030-01-01T09:00:00.000Z",
        "actor": LEAD, "decided_by": USER, "proxy": "unreviewed", "source": null,
        "from": "00000000000000000000000082", "to": null, "reason": "担当を替えた",
        "grant": { "id": "00000000000000000000000082", "right": "plan", "to": LEAD, "may_delegate": false,
            "on_behalf_of": null } }] }),
    );
    let wmh = json!({
        "inbox": data(json!({ "items": [row] })),
        format!("history {G}"): events,
        format!("show {G}@1"): item(G, "架空の目標", json!({})),
        format!("show {LEAD}"): item(LEAD, "実装担当", json!({})),
    });
    let mut house = house_with(
        &Script::new(),
        &wmh,
        &json!({ "inbox": data(json!({ "items": [] })) }),
    );
    house.web = Some(web);
    let _live = house.start();
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("あなたの番");
    edge.press("架空の目標");
    edge.see("取り消した権利：");
    edge.see("相手：実装担当");
    edge.see("取り消した理由");
    edge.see("担当を替えた");
    edge.miss("任せた権利：");
    edge.wait(
        "[...document.querySelectorAll('button')].some(one => one.textContent === '認める…' && !one.disabled)",
    );
    assert_eq!(edge.wrong, Vec::<String>::new());
}
