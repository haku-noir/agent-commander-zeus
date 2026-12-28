//! 「担当と依頼」を画面で通す。本物のサーバーと画面に、本物の `acz` を動かす偽のCLIと、偽の `wmh`、`kbp` をつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::SCRIPT_FILE;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::calls;
use acz_store::{NewThread, NewWorkspace, SystemSource, Ulid, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::{made, operation};
use edge::{Edge, web};

/// 読むだけで終える応答を、余分に足す。返さずに終えると、催促などの知らせが届いて、応答が増えるため。
fn idle(script: Script) -> Script {
    (0..6).fold(script, |script, _| {
        Kind::Claude.begin(script).then("complete")
    })
}

/// 一つ `acz send` をして終える応答と、後の応答
fn sends(to: &str, kind: &str, body: &str) -> Script {
    let argv = ["acz", "send", "--to", to, "--kind", kind, "--body", body];
    let script = Kind::Claude.begin(Script::new());
    idle(
        script
            .with(json!({ "do": "run", "argv": argv }))
            .then("complete"),
    )
}

/// `House` の会話と、同じProjectの別の作業場所の相手。`theirs` は、こちらの番号から、相手の台本を作る
fn pair(mine: (&str, &str), theirs: impl FnOnce(&str) -> Script) -> House {
    let house = House::new(Kind::Claude, &Script::new());
    let me = Ulid::from_number(house.who.0).to_string();
    let place = house.at("peer");
    std::fs::create_dir_all(&place).unwrap();
    git(&place, &["init", "-q", "-b", "main"]);
    std::fs::write(place.join(SCRIPT_FILE), theirs(&me).to_string()).unwrap();
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let workspace = NewWorkspace {
        name: "相手の場所".into(),
        path: place.to_string_lossy().into_owned(),
        git: None,
    };
    let workspace = made(writer.add_workspace(&operation(11), &workspace).unwrap());
    let talk = NewThread {
        title: Some("相手の題\u{200b}".into()),
        workspace,
        profile: None,
        provider: Some("claude".into()),
        model: None,
        effort: None,
    };
    let peer = made(writer.add_thread(&operation(12), &talk).unwrap()).to_string();
    drop(writer);
    house.sql(
        r#"INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
        INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{}',
            '{"instruct":["same_project"],"contact":["same_project"]}', '[]', '{}', 'x' FROM profile_versions"#,
    );
    house.set_script(&sends(&peer, mine.0, mine.1));
    house
}

fn opened(house: &House) -> Edge {
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge
}

/// 互いに待っている二つは、上に出す。WMHにつないでいなくても、依頼は出る。本文は文字のまま
#[test]
fn a_waiting_ring_is_listed_first_and_leads_to_the_talks() {
    let Some(web) = web() else { return };
    let mut house = pair(("request", "甲の依頼<b>太字</b>\u{202e}終"), |me| {
        sends(me, "request", "乙の依頼")
    });
    house.web = Some(web);
    let _live = house.start();
    house.say("始めて");
    house.until(
        "SELECT count(*) FROM notifications WHERE once GLOB 'cycle:*'",
        "1",
    );
    let mut edge = opened(&house);
    edge.press("担当と依頼");
    edge.see("互いの返事を待っていて、どれも動いていない。");
    // 本文は文字のまま出し、向きを変える文字は印にする
    edge.see("甲の依頼<b>太字</b>⟨U+202E⟩終");
    edge.see("乙の依頼");
    edge.see("返信のないものはない。");
    edge.see("WMHにつないでいないので、調べていない。");
    edge.see("待っている相手：");

    // 依頼から会話へ、会話から依頼へ
    edge.press("相手の題");
    edge.wait("!!document.querySelector('footer.compose')");
    // 右の欄が、会話の横に並ぶ幅
    edge.width(1280);
    edge.press("依頼を見る");
    edge.wait("!!document.querySelector('[aria-label=\"相手の題⟨U+200B⟩の担当と依頼\"]')");
}

/// 催促しても返さない相手は、返信のないものに出る
#[test]
fn a_silent_one_is_listed_as_unanswered() {
    let Some(web) = web() else { return };
    let mut house = pair(("question", "返事の要る問い"), |_| {
        idle(Script::new())
    });
    house.web = Some(web);
    let _live = house.start();
    house.say("始めて");
    house.until(
        "SELECT count(*) FROM messages WHERE silence_told_at IS NOT NULL",
        "1",
    );
    let mut edge = opened(&house);
    edge.press("担当と依頼");
    edge.wait(
        "document.querySelector('[aria-label=\"返信のないもの\"]')?.textContent.includes('返事の要る問い')",
    );
    edge.see("返信がない");
    edge.see("待ちの輪はない。");
}

const EXEC: &str = "wmh:actor/00000000000000000000000051";
const R1: &str = "wmh:run/00000000000000000000000081";
const R2: &str = "wmh:run/00000000000000000000000082";

fn running(reference: &str, title: &str, executor: &str, source: &str) -> Value {
    json!({ "ref": reference, "status": "ok", "rev": 1, "state": "running", "title": title,
        "detail": { "executor": executor, "source": source, "started_at": "2030-01-01T10:00:00.000Z" } })
}

/// 止まった担当の試行だけを出し、わけを書いて「不明」にする
#[test]
fn a_run_left_by_a_resting_actor_is_settled_as_unknown() {
    let Some(web) = web() else { return };
    let empty = json!({ "inbox": data(json!({ "items": [] })) });
    let turn = Kind::Claude.begin(Script::new());
    let turn = turn
        .with(json!({ "do": "wait", "file": "go" }))
        .then("complete");
    let mut house = house_with(&turn, &empty, &empty);
    let me = Ulid::from_number(house.who.0).to_string();
    let from = format!("acz:thread/{me}#turn=1");
    let mut wmh = empty.clone();
    wmh["actor add"] = data(json!({ "items": [{ "ref": EXEC }] }));
    wmh["list run"] = data(json!({ "items": [{ "ref": R1 }, { "ref": R2 }] }));
    wmh[format!("show {R1}")] = data(json!({ "items": [
        running(R1, "残った\u{202e}試行", EXEC, &from),
        running(R2, "人が始めた試行", "wmh:actor/00000000000000000000000052", "manual"),
    ] }));
    wmh["run settle"] = data(json!({ "items": [{ "ref": R1, "rev": 2 }] }));
    set(&house, &wmh, &empty);
    house.web = Some(web);
    let _live = house.start();
    let body = json!({ "operation": new_operation(), "actor": "new" });
    let told = house.post(Some(&house.key), &house.thread("actor"), &body);
    assert_eq!(told.map(|told| told.status), Some(200));
    house.until(
        "SELECT count(*) FROM outbox WHERE command = 'actor add' AND state = 'done'",
        "1",
    );

    // 読めないときは、「ない」と言わない
    let mut broken = wmh.clone();
    broken["list run"] = refuse("busy");
    set(&house, &broken, &empty);
    let mut edge = opened(&house);
    edge.press("担当と依頼");
    edge.see("取得できない：架空のわけ");
    edge.miss("実行中のままの試行\nない。");
    set(&house, &wmh, &empty);
    edge.press("もう一度読む");
    edge.see("残った⟨U+202E⟩試行");
    edge.miss("人が始めた試行");

    // 担当の会話が応答している間は、止まった試行ではない。終われば、また出る
    house.say("続けて");
    edge.miss("残った⟨U+202E⟩試行");
    house.go("go");
    edge.see("残った⟨U+202E⟩試行");
    edge.press("「不明」にする…");
    edge.fill("わけ", "会話を止めたまま");
    edge.press("「不明」にする");
    edge.wait("!document.querySelector('dialog[open]')");
    edge.see("行われた");
    let all = calls(&house.at("conf"), "wmh").into_iter();
    let settled: Vec<Value> = all
        .filter(|call| call["operation"] == "run settle")
        .collect();
    assert_eq!(settled.len(), 1, "{settled:?}");
    let argv = settled[0]["argv"].to_string();
    assert!(
        argv.contains(R1) && argv.contains("\"--expect\",\"1\""),
        "{argv}"
    );
    assert_eq!(
        settled[0]["input"],
        json!({ "to": "unknown", "reason": "会話を止めたまま" })
    );
}
