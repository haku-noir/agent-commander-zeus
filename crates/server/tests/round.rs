//! 何もない所から、依頼して受け入れるまでと、途中で起きることを、画面と本物の `wmh`、`kbp` で通す。
//! プロバイダは偽物。一巡の試験は、起票から目標の達成まで画面だけで行う。ほかの2本の起票は `wmh` で行う。
//!
//! 場所を渡したときだけ動く。画面は、先に `apps/web` で `npm run build` を行う：
//! `ACZ_TEST_WMH=<wmh> ACZ_TEST_KBP=<kbp> cargo test -p acz-server --test round -- --ignored`

mod common;
#[allow(dead_code)] // キーボードの操作は使わない
#[path = "common/edge.rs"]
mod edge;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::real::Real;
use edge::{Edge, web};

const USER: &str = "架空の利用者";

/// ACZのデータもWMHとKBPのデータもないPC。
fn nothing(web: PathBuf) -> Real {
    let mut real = Real::empty();
    real.house.web = Some(web);
    let at = real.house.at("conf/rest.toml");
    let rest = std::fs::read_to_string(&at).unwrap();
    // 決まったことは、すぐに届ける。CLIは、台本を順に進めるので、開いたままにする
    let rest = rest.replace(
        "[intervals]\n",
        "[intervals]\nchanges_viewing_seconds = 1\nchanges_waiting_seconds = 1\n",
    );
    let rest = rest.replace(
        "keep_after_answer_seconds = 1",
        "keep_after_answer_seconds = 600",
    );
    std::fs::write(at, rest).unwrap();
    real
}

/// 落ちたときは、サーバーの側の様子を見せる。
struct Shown<'a>(&'a House);

impl Drop for Shown<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.0.picture());
        }
    }
}

/// データの場所を言わずに始める。
#[track_caller]
fn first_start(house: &House) -> Live {
    let env = house.env.iter();
    let env: Vec<_> = env.map(|(n, v)| (n.as_str(), v.as_str())).collect();
    let web = house.web.as_ref().unwrap().to_string_lossy().into_owned();
    house.started("待ち受け（準備）: ", || {
        house.configure();
        house.spawn_with(&["--web", &web], &env)
    })
}

/// 端末の `acz open` のリンクを開く。
#[track_caller]
fn open_screen(house: &House, edge: &mut Edge) {
    let (code, link, said) = house.acz(&["open", "--print"], &[("ACZ_DATA", "")]);
    assert_eq!(code, Some(0), "{said}");
    edge.width(1400);
    edge.go(link.trim());
}

#[track_caller]
fn register(house: &House, edge: &mut Edge) {
    edge.fill("フォルダの場所", &house.at("work").to_string_lossy());
    edge.press("作業場所を登録する");
    edge.see("公開の区分：決まっていない");
    edge.press("終わる");
}

/// 端末の `acz setup` でつなぎ、作業場所だけを画面で登録する。
#[track_caller]
fn set_up_by_terminal(real: &Real) -> (Live, Edge) {
    let house = &real.house;
    let live = first_start(house);
    let data = house.root.path().to_string_lossy().into_owned();
    let args = ["setup", "--path", &data, "--provider", "claude"];
    // WMHで使う名前を書き、あとは何も書かずに改行する
    let input = format!("{USER}\n\n\n\n\n");
    let (code, out, said) = house.acz_with(&args, &[("ACZ_DATA", "")], &input);
    assert_eq!(code, Some(0), "{out}{said}");
    assert!(
        out.contains("WMHをつないだ") && out.contains("KBPをつないだ"),
        "{out}"
    );
    let mut edge = Edge::open();
    open_screen(house, &mut edge);
    edge.press("4. 作業場所");
    register(house, &mut edge);
    (live, edge)
}

/// `wmh` の参照から、版の番号を外す。
fn plain(reference: &str) -> String {
    reference.split('@').next().unwrap().into()
}

#[track_caller]
fn named(real: &Real, name: &str) -> String {
    let all = real.actors();
    let one = all.iter().find(|one| one["title"] == name);
    one.unwrap_or_else(|| panic!("{all:?}"))["ref"]
        .as_str()
        .unwrap()
        .into()
}

#[track_caller]
fn shown(real: &Real, product: &str, reference: &str) -> Value {
    let all = real.run(product, &["show", reference], Value::Null);
    all["items"][0]["detail"].clone()
}

/// 画面で会話を作り、その担当を返す。
#[track_caller]
fn new_talk(real: &Real, edge: &mut Edge, name: &str) -> String {
    edge.press("会話");
    edge.press("新しい会話");
    edge.fill("担当の名前", name);
    edge.press("作る");
    edge.see("プロバイダを替える");
    real.house.until("SELECT count(*) FROM thread_actors", "1");
    real.house.one("SELECT actor FROM thread_actors")
}

#[track_caller]
fn say(edge: &mut Edge, words: &str) {
    edge.press("会話");
    edge.fill("入力", words);
    edge.press("送る");
}

/// 終わった応答が `count` 件になるまで待つ。決まったことが届いた応答も数える。
#[track_caller]
fn answered(house: &House, count: usize) {
    house.until(
        "SELECT count(*) FROM turns WHERE state = 'completed'",
        &count.to_string(),
    );
}

fn run(argv: &[&str]) -> Value {
    json!({ "do": "run", "argv": argv })
}

/// 入力を一つ受けて、`steps` を行い、応答を終える。
fn turn(kind: Kind, script: Script, steps: &[Value]) -> Script {
    let script = kind.begin(script);
    let script = steps.iter().cloned().fold(script, Script::with);
    script.then("complete")
}

/// 「あなたの番」で、種類が `kind` で題が `title` で始まる行を開いて、`action` を選ぶ。開いたままの行は、閉じて、
/// 今の中身を開き直す。同じ題の行が、種類を替えて並ぶことがある。
#[track_caller]
fn choose(edge: &mut Edge, kind: &str, title: &str, action: &str) {
    edge.press("あなたの番");
    edge.eval(
        "document.querySelectorAll('.turn button[aria-expanded=true]').forEach((one) => one.click())",
    );
    edge.wait("!document.querySelector('.turn button[aria-expanded=true]')");
    edge.wait(&format!(
        "(() => {{ const card = [...document.querySelectorAll('.card.turn')]
            .find((one) => one.querySelector('.tag')?.textContent === '{kind}'
                && one.getAttribute('aria-label').startsWith('{title}'));
            const row = card?.querySelector('button[aria-expanded]:not(:disabled)');
            row?.click();
            return !!row; }})()"
    ));
    edge.press(&format!("{action}…"));
}

/// 選んだ判断を送り、行われるまで待つ。
#[track_caller]
fn decide(edge: &mut Edge, action: &str) {
    edge.press(action);
    edge.see(&format!("{action}：行われた"));
}

/// 候補が出るのを待ってから選ぶ。ない値を選ぶと、何も選ばれないまま進んでしまう。
#[track_caller]
fn pick(edge: &mut Edge, label: &str, value: &str) {
    edge.wait(&format!(
        "document.querySelector('[aria-label={label}] option[value=\"{value}\"]')"
    ));
    edge.fill(label, value);
}

/// 「仕事」の一覧の種類を開いて、起票する。`fields` は欄の名前と、書く中身
#[track_caller]
fn register_work(
    edge: &mut Edge,
    kind: &str,
    assignee: &str,
    goal: Option<&str>,
    fields: &[(&str, &str)],
) {
    edge.press("仕事");
    edge.press(kind);
    edge.press(&format!("{kind}を起票する…"));
    for (label, words) in fields {
        edge.fill(label, words);
    }
    pick(edge, "担当", assignee);
    if let Some(goal) = goal {
        pick(edge, "結ぶ目標", goal);
    }
    if kind == "作業" {
        tick(edge, "起票する", "すぐ依頼できるようにする");
    }
    edge.press(&format!("{kind}を起票する"));
    edge.see(&format!("{kind}を起票する：行われた"));
}

/// 欄の中の、`words` が付いたチェックを入れる。
#[track_caller]
fn tick(edge: &mut Edge, form: &str, words: &str) {
    edge.wait(&format!(
        "(() => {{ const box = [...document.querySelectorAll('form[aria-label$=\"{form}\"] label')]
            .find((one) => one.innerText.includes('{words}'))?.querySelector('input[type=checkbox]');
            if (box && !box.checked) box.click();
            return !!box?.checked; }})()"
    ));
}

/// 一覧にある、題が `title` の記録の参照。
#[track_caller]
fn listed(real: &Real, kind: &str, title: &str) -> String {
    let all = real.run("wmh", &["list", kind], Value::Null);
    let found = all["items"].as_array().unwrap().iter();
    let mut found = found.filter(|one| one["title"] == title);
    let one = found.next().unwrap_or_else(|| panic!("{all}"));
    plain(one["ref"].as_str().unwrap())
}

/// 依頼して、差し戻して、受け入れて、目標を達成にする
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_first_round_from_nothing() {
    let Some(web) = web() else { return };
    let real = nothing(web);
    let house = &real.house;
    let _shown = Shown(house);
    let _live = first_start(house);
    let mut edge = Edge::open();
    open_screen(house, &mut edge);

    edge.fill("データを置く場所", &house.root.path().to_string_lossy());
    edge.press("ここに作る");
    edge.fill("WMHで使う、あなたの名前", USER);
    edge.press("データを作る");
    edge.press("この人でWMHをつなぐ");
    edge.press("KBPのデータを作る");
    edge.press("KBPをつなぐ");
    edge.wait(
        "['WMH', 'KBP'].every((name) => document.querySelector(`[role=group][aria-label=${name}]`)
            ?.innerText.includes('つないでいる'))",
    );
    edge.press("次へ");
    edge.wait("document.querySelector('input[name=provider]')");
    edge.eval("document.querySelector('input[name=provider]').click()");
    edge.press("全部の役割の初めのプロバイダにする");
    edge.press("次へ");
    edge.see("エージェントの操作の、どこまでを確かめるか");
    edge.press("次へ");
    register(house, &mut edge);

    let user = named(&real, USER);
    let agent = new_talk(&real, &mut edge, "実装担当1");
    let condition = "撮影日のある写真が日付のフォルダに入る";
    register_work(
        &mut edge,
        "目標",
        &agent,
        None,
        &[
            ("題", "撮影日で写真を分けられる"),
            ("達成の条件（1行に一つ）", condition),
        ],
    );
    edge.press("始める…");
    edge.press("始める");
    edge.see("始める：行われた");
    let goal = listed(&real, "goal", "撮影日で写真を分けられる");
    register_work(
        &mut edge,
        "作業",
        &agent,
        Some(&goal),
        &[
            ("題", "撮影日を読み取る"),
            ("目的", "日付ごとに分けるため"),
            ("受入の条件（1行に一つ）", "撮影日が読める"),
        ],
    );
    let task = listed(&real, "task", "撮影日を読み取る");
    let filed = shown(&real, "wmh", &task);
    assert_eq!(
        (&filed["requester"], &filed["assignee"]),
        (&json!(user), &json!(agent)),
        "{filed}"
    );
    let linked = real.run("wmh", &["list", "task", "--goal", &goal], Value::Null);
    assert!(linked.to_string().contains(&task), "{linked}");

    let kind = Kind::Claude;
    let start = run(&["wmh", "run", "start", &task]);
    let report = |summary: &str| {
        let report = ["wmh", "run", "report", &task, "--result", "succeeded"];
        let words = ["--summary", summary, "--body", "架空の本文"];
        run(&[&report[..], &words].concat())
    };
    let take = run(&["wmh", "task", "take", &task]);
    let script = turn(
        kind,
        Script::new(),
        &[take, start.clone(), report("読めた")],
    );
    let script = turn(kind, script, &[start, report("日付のない分も分けた")]);
    let script = turn(kind, script, &[text("受け入れを確かめた")]);
    house.set_script(&script);
    say(&mut edge, "作業「撮影日を読み取る」をお願いします");
    answered(house, 1);

    choose(&mut edge, "報告の受入", "撮影日を読み取る", "差し戻す");
    edge.fill("わけ", "撮影日のない写真の扱いがない");
    decide(&mut edge, "差し戻す");
    // 差し戻しは、何もしなくても会話に届き、直して報告し直す
    answered(house, 2);
    choose(&mut edge, "報告の受入", "撮影日を読み取る", "受け入れる");
    decide(&mut edge, "受け入れる");
    answered(house, 3);
    let accepted = shown(&real, "wmh", &task)["acceptance"].clone();
    assert_eq!(accepted["decided_by"], json!(user), "{accepted}");

    edge.press("仕事");
    edge.press("目標");
    edge.press("撮影日で写真を分けられる");
    let criterion = shown(&real, "wmh", &goal)["criteria"][0]["id"].clone();
    edge.press("条件を評価する…");
    edge.fill("条件", criterion.as_str().unwrap());
    edge.fill("評価", "met");
    tick(&mut edge, "条件を評価する", "受け入れた報告");
    edge.press("評価を記録する");
    edge.see("条件を評価する：行われた");
    let judged = shown(&real, "wmh", &goal)["criteria"][0].clone();
    assert_eq!(judged["evidence"], json!([accepted["report"]]), "{judged}");
    choose(
        &mut edge,
        "目標の達成",
        "撮影日で写真を分けられる",
        "達成にする",
    );
    decide(&mut edge, "達成にする");
    let achieved = shown(&real, "wmh", &goal)["achievement"].clone();
    assert_eq!(achieved["decided_by"], json!(user), "{achieved}");
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 許可、問い、知識、代理の記録、プロバイダの交代、サーバーの強制終了を挟んで続ける
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_work_is_broken_into_and_goes_on() {
    let Some(web) = web() else { return };
    let real = nothing(web);
    let house = &real.house;
    let _shown = Shown(house);
    let (live, mut edge) = set_up_by_terminal(&real);
    let user = named(&real, USER);
    new_talk(&real, &mut edge, "実装担当1");

    let work = |name: &str| house.at("work").join(name);
    let options = json!({ "options": [{ "label": "甲", "text": "日付のフォルダ" },
        { "label": "乙", "text": "月のフォルダ" }] });
    std::fs::write(work("q.json"), options.to_string()).unwrap();
    std::fs::write(work("proposal.md"), PROPOSAL).unwrap();
    let kind = Kind::Claude;
    let question = |title: &str| {
        let ask = [
            "wmh", "question", "ask", "--kind", "decide", "--to", &user, "--title", title,
        ];
        let with = ["--text", "どちらにしますか", "--input", "q.json"];
        run(&[&ask[..], &with].concat())
    };
    let ask = json!({ "do": "ask", "command": ASKED });
    let choices = [
        "acz",
        "ask",
        "--body",
        "出力の形を選んでください",
        "--choice",
        "甲",
        "--choice",
        "乙",
    ];
    let script = turn(kind, Script::new(), &[ask, run(&choices)]);
    let script = turn(kind, script, &[question("分け方を決める")]);
    let capture = ["kbp", "capture", "--body", "日付は写し直すと変わる"];
    let propose = ["kbp", "proposal", "add", "--file", "proposal.md"];
    let script = turn(kind, script, &[run(&capture), run(&propose)]);
    let script = turn(kind, script, &[]);
    let script = turn(kind, script, &[question("名前の付け方を決める")]);
    let conclude = [
        "wmh",
        "question",
        "conclude",
        "<q.txt",
        "--choice",
        "1",
        "--expect",
        "1",
        "--decided-by",
        &user,
    ];
    let script = turn(kind, script, &[run(&conclude)]);
    let tighten = [
        "kbp",
        "visibility",
        "<k.txt",
        "--ai",
        "allow,agy=deny",
        "--reason",
        "架空のわけ",
    ];
    let script = turn(kind, script, &[run(&tighten)]);
    let script = kind.begin(script);
    let script = script.with(text("途中まで書きました")).then("hold");
    house.set_script(&script);

    // 実行の許可と、エージェントの問い
    say(&mut edge, "始めてください");
    edge.press("あなたの番");
    edge.see(ASKED);
    edge.press("許す");
    answered(house, 1);
    edge.press("あなたの番");
    edge.press("甲");
    answered(house, 2);
    // WMHの問い
    choose(&mut edge, "決める問い", "分け方を決める", "答えを確定する");
    edge.eval("document.querySelector('.judge input[type=radio]').click()");
    decide(&mut edge, "答えを確定する");
    answered(house, 3);

    // 知識の取り込みと変更案。新しい変更案は「あなたの番」に並ばないので、端末で採る
    let open = real.run("kbp", &["proposal", "list"], Value::Null);
    let proposal = open["items"][0]["ref"].as_str().unwrap().to_owned();
    let accept = [
        "proposal", "accept", &proposal, "--expect", "1", "--as", &user, "--for", "human",
    ];
    let taken = real.run("kbp", &accept, Value::Null);
    let knowledge = taken["items"].as_array().unwrap().iter();
    let mut knowledge = knowledge.filter_map(|one| one["ref"].as_str());
    let knowledge = knowledge.find(|one| one.starts_with("kbp:knowledge/"));
    let knowledge = plain(knowledge.unwrap_or_else(|| panic!("{taken}")));
    answered(house, 4);

    // 代理の記録
    say(&mut edge, "名前の付け方は、あとで聞いてください");
    answered(house, 5);
    // 問いの番号は、偽のCLIが尋ねたときの出力から取る
    let ran = house.records.of("command");
    let asked = ran.last().unwrap()["stdout"].as_str().unwrap();
    let (_, from) = asked.split_once("wmh:question/").expect(asked);
    let second = format!("wmh:question/{}", &from[..26]);
    std::fs::write(work("q.txt"), &second).unwrap();
    say(&mut edge, "甲で進めてください");
    answered(house, 6);
    choose(&mut edge, "代理の記録", "名前の付け方を決める", "認める");
    decide(&mut edge, "認める");
    let concluded = shown(&real, "wmh", &second)["conclusion"].clone();
    assert_eq!(concluded["proxy"], json!("confirmed"), "{concluded}");

    // 知識を厳しくすると、元に戻すかを利用者が決める
    std::fs::write(work("k.txt"), &knowledge).unwrap();
    say(&mut edge, "この知識は agy に送らないでください");
    answered(house, 7);
    choose(&mut edge, "変更案", "撮影日は撮影情報から読む", "採用する");
    edge.see("送れる相手が増える");
    decide(&mut edge, "採用する");

    // 応答の途中で、サーバーを強制で終える。開いたままの画面が、つなぎ直す
    say(&mut edge, "長い仕事をしてください");
    edge.see("途中まで書きました");
    live.kill();
    edge.see("つなぎ直している");
    let after = turn(Kind::Codex, Script::new(), &[text("Codexで続けます")]);
    let after = Kind::Codex.begin(after);
    house.set_script(&after.with(text("二度目の途中")).then("hold"));
    let live = house.start();
    edge.miss("つなぎ直している");
    // 流れた文は、保存の前に落ちると残らないので、中断とだけ確かめる
    edge.see("中断：サーバーが落ちた");

    // プロバイダを替えて、続ける。起動し直した直後は、閉じるのを待つCLIがない
    edge.press("会話");
    edge.press("プロバイダを替える");
    edge.press("Codexに替える");
    edge.wait("!document.querySelector('dialog[open]')");
    say(&mut edge, "もう一度お願いします");
    edge.see("Codexで続けます");

    // 続けて落ちると、確かめるまで止める
    say(&mut edge, "もう一つの長い仕事をしてください");
    edge.see("二度目の途中");
    live.kill();
    let last = turn(Kind::Codex, Script::new(), &[text("二度目の後の返事")]);
    house.set_script(&last);
    let _live = house.start();
    edge.see("起動後の確認待ち");
    edge.press("確かめた。続ける");
    say(&mut edge, "続きをお願いします");
    edge.see("二度目の後の返事");
    assert_eq!(edge.wrong, Vec::<String>::new());
}

const PROPOSAL: &str = "---
action: new
kind: 方法
title: 撮影日は撮影情報から読む
summary: ファイルの日付は写し直すと変わる
about: 写真の整理
reason: 架空の作業で分かった
works: [実装]
support: 確認済み
topics: [撮影日, 写真]
impact: 大
cues: [撮影日, 写真を日付で分け]
show: [写真を日付で分ける処理を書く]
hide: [画面の文言を直す]
---
## 当てはまる場面
写真を日付で分けるとき
## 当てはまらない場面
- なし
## 例外
- なし
## 確認範囲と欠落
- 架空
## 本文
撮影日は撮影情報から読む。
";

/// 端末で `acz` を動かして、成功した出力を返す。
#[track_caller]
fn acz(house: &House, args: &[&str], input: &str) -> String {
    let (code, out, said) = house.acz_with(args, &[], input);
    assert_eq!(code, Some(0), "{args:?} {out}{said}");
    out
}

/// 利用者が「今すぐ取る」で作った控えの番号のうち、`known` でないもの。できるまで待つ。
#[track_caller]
fn asked_backup(house: &House, known: Option<&str>) -> String {
    let end = Instant::now() + LIMIT;
    loop {
        let told = acz(house, &["backup", "list", "--json"], "");
        let told: Value = serde_json::from_str(&told).unwrap();
        let mut all = told["data"]["backups"].as_array().unwrap().iter();
        let asked = all.find(|one| one["reason"] == "asked" && one["id"].as_str() != known);
        // 組のWMHとKBPの分は、ACZの控えの後に足される
        if let Some(asked) = asked.filter(|one| one["products"][1]["id"].is_string()) {
            return asked["id"].as_str().unwrap().into();
        }
        assert!(Instant::now() < end, "{told}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 3製品の控えを取り、戻して続け、秘密を消し、消す前の控えに戻し、会話を消し、書き出す
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_work_is_kept_put_back_and_cleared() {
    let Some(web) = web() else { return };
    let real = nothing(web);
    let house = &real.house;
    let _shown = Shown(house);
    let (live, mut edge) = set_up_by_terminal(&real);
    let user = named(&real, USER);
    new_talk(&real, &mut edge, "実装担当1");
    let secret = "架空の合言葉あおぞら4271";
    let task = |title: &str| {
        let new = json!({ "title": title, "purpose": "架空の目的", "conditions": ["架空の条件"],
            "requester": user, "assignee": user, "ready": true });
        real.made("wmh", &["task", "add", "--as", &user], new)
    };
    // 利用者の担当の作業に、題に `word` のあるものが残っているか
    let kept = |word: &str| {
        let all = real.run("wmh", &["next", "--as", &user], Value::Null);
        all["tasks"].to_string().contains(word)
    };
    let kind = Kind::Claude;
    let body = format!("{secret}を控えた");
    let capture = run(&["kbp", "capture", "--body", &body]);
    let script = turn(kind, Script::new(), &[text("準備した")]);
    let script = turn(kind, script, &[capture, text("一つ目の仕事をした")]);
    let script = turn(kind, script, &[text("控えの後の返事")]);
    house.set_script(&script);
    // 秘密を書く前の控え。最初の入力は会話の題になるので、秘密は二つ目の入力にする
    say(&mut edge, "架空の準備をしてください");
    answered(house, 1);
    edge.press("設定");
    edge.press("今すぐ控えを取る");
    let early = asked_backup(house, None);
    say(&mut edge, &format!("合言葉は{secret}です"));
    answered(house, 2);
    task(&format!("{secret}の扱い"));
    // 偽のCLIがKBPに書いたものを、利用者が開く
    let ran = house.records.of("command");
    let told = ran.last().unwrap()["stdout"].as_str().unwrap();
    let (_, from) = told.split_once("kbp:entry/").expect(told);
    let entry = format!("kbp:entry/{}", &from[..26]);
    let captured = || {
        let shown = ["show", &entry, "--as", &user, "--for", "human"];
        real.run("kbp", &shown, Value::Null).to_string()
    };
    assert!(captured().contains(secret), "{}", captured());
    assert!(kept(secret));

    edge.press("設定");
    edge.press("今すぐ控えを取る");
    let backup = asked_backup(house, Some(&early));
    say(&mut edge, "控えの後の入力");
    edge.see("控えの後の返事");
    answered(house, 3);
    task("控えの後の作業");
    assert!(kept("控えの後の作業"));

    // 3製品を、同じ組に戻す。サーバーを止めてから、端末で行う
    live.kill();
    let restore = [
        "backup",
        "restore",
        &backup,
        "--only",
        "wmh,kbp,acz",
        "--as",
        &user,
    ];
    acz(house, &[&restore[..], &["--dry-run"]].concat(), "");
    assert!(kept("控えの後の作業"), "調べるだけで、戻った");
    acz(house, &restore, "");
    assert!(!kept("控えの後の作業"));
    assert!(kept(secret));

    let script = turn(kind, Script::new(), &[text("戻した後の返事")]);
    house.set_script(&script);
    let live = house.start();
    edge.press("会話");
    edge.press("確かめた。続ける");
    say(&mut edge, "戻した後の入力");
    edge.see("戻した後の返事");
    assert!(!edge.shown().contains("控えの後の返事"));

    // 秘密を、3製品から消す
    let redact = [
        "redact",
        "--everywhere",
        "--match",
        "-",
        "--reason",
        "架空の誤記",
        "--as",
        &user,
        "--json",
    ];
    acz(house, &redact, secret);
    let left = acz(house, &[&redact[..], &["--dry-run"]].concat(), secret);
    let left: Value = serde_json::from_str(&left).unwrap();
    let products = left["data"]["products"].as_array().unwrap();
    let counts: Vec<_> = products.iter().map(|one| one["count"].as_u64()).collect();
    assert_eq!(counts, [Some(0); 3], "{left}");
    assert!(!kept(secret));
    assert!(!captured().contains(secret), "{}", captured());
    // 端末で消した分は、開いたままの画面には届かないので、読み直す
    edge.eval("location.reload()");
    edge.see("つながっている");
    edge.press("会話");
    edge.press("架空の準備をしてください");
    edge.see("合言葉は［消去］です");
    assert!(!edge.shown().contains(secret));

    // 消す前の控えに戻せて、消した文は戻らない。先に、消したTurnがまだない控えの、ACZだけを戻す
    live.kill();
    let only = ["backup", "restore", &early, "--only", "acz", "--as", &user];
    acz(house, &only, "");
    let restore = [
        "backup",
        "restore",
        &backup,
        "--only",
        "wmh,kbp,acz",
        "--as",
        &user,
    ];
    acz(house, &restore, "");
    assert!(!kept(secret));
    assert!(!captured().contains(secret), "{}", captured());
    // 消すのは、開いたままのCLIが閉じてから。起動し直すと、開いたままのものはない
    let _live = house.start();
    // 開いたままの画面は、戻した後の読み直しで作り直されるので、開き直してから操作する
    edge.eval("location.reload()");
    edge.see("つながっている");
    edge.press("会話");
    edge.press("架空の準備をしてください");
    edge.see("合言葉は［消去］です");
    assert!(!edge.shown().contains(secret));

    edge.press("この会話を消す…");
    edge.see("失うもの");
    edge.press("会話を消す");
    edge.see("会話を選ぶか、作ってください");
    edge.miss("一つ目の仕事をした");

    let to = house.at("export");
    let export = ["export", "--to", &to.to_string_lossy(), "--as", &user];
    acz(house, &export, "");
    let written = std::fs::read_to_string(to.join("acz.jsonl")).unwrap();
    assert!(!written.contains(secret) && !written.contains("一つ目の仕事をした"));
    assert_eq!(edge.wrong, Vec::<String>::new());
}
