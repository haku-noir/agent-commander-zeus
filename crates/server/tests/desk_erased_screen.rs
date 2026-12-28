//! 消した後の、開いたままの画面（11章「秘密を消す」）。本物の `acz` とサーバー、画面のないEdgeで動かす。文字列は架空。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::outside::{data, house_with, set};
use common::wmh::{LEAD, USER};
use edge::{Edge, web};

const PERSON: [(&str, &str); 1] = [("ACZ_FOR", "human")];
const DOC: &str = "wmh:doc/00000000000000000000000071@1";
/// 文字列を消した後にだけ出る
const TOLD: &str = "入力欄の書きかけと、添えかけのファイルの札も消しました";

/// 端末で作ったリンクで開き、題がこれの会話を選ぶ
#[track_caller]
fn enter(house: &House, title: &str) -> Edge {
    let mut edge = Edge::open();
    edge.width(1280);
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press(title);
    edge.see("ファイルを添える");
    edge
}

/// 画面のどこかに、見えていなくても、この文がある
fn has(word: &str) -> String {
    format!(
        "(document.documentElement.outerHTML + [...document.querySelectorAll('input, textarea')].map((one) => one.value).join()).includes({})",
        json!(word)
    )
}

/// 消えて、読み直したものにも出ない。`left` は、読み直せば出るもの
#[track_caller]
fn assert_gone(edge: &mut Edge, word: &str, left: &str) {
    edge.wait(&format!("!{}", has(word)));
    edge.see(left);
    assert_eq!(edge.eval(&has(word)), json!(false), "{}", edge.shown());
}

fn typed(words: &str) -> String {
    format!(
        "document.querySelector(\"[aria-label='入力']\")?.value === {}",
        json!(words)
    )
}

/// 端末から消す
#[track_caller]
fn redact(house: &House, word: &str) {
    let args = ["redact", "--match", "-", "--as", USER, "--json"];
    let (code, out, err) = house.acz_with(&args, &PERSON, word);
    assert_eq!(code, Some(0), "{out}{err}");
}

#[track_caller]
fn acz(house: &House, args: &[&str]) -> Value {
    let args = [args, &["--as", USER, "--json"]].concat();
    let (code, out, err) = house.acz(&args, &PERSON);
    assert_eq!(code, Some(0), "{out}{err}");
    serde_json::from_str(&out).unwrap()
}

/// 端末から消すと、止まっている会話を開いている、どの画面からも消える。書きかけと、添えかけの札も残らない。つながりが切れて
/// いる間に消したときも、つなぎ直せば消える
#[test]
fn acz_46_what_is_erased_from_the_terminal_leaves_every_open_screen() {
    let Some(web) = web() else { return };
    let (one, two) = ("hidden-word-71", "hidden-word-72");
    let script = Kind::Claude.begin(Script::new());
    let script = script
        .with(json!({ "do": "run", "argv": ["git", "rev-parse", "--sq-quote", one, two] }))
        .with(text(&format!("鍵は {one} と {two} です")))
        .then("complete");
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let live = house.start();
    house.say(&format!("{one} と {two} を使って"));
    house.until(STATES, "completed");
    let mut all = [enter(&house, one), enter(&house, one)];
    for edge in &mut all {
        edge.see(&format!("鍵は {one} と {two} です"));
        edge.fill("入力", &format!("書きかけ {one}"));
    }
    all[0].eval(&format!(
        "(() => {{ const files = new DataTransfer(); files.items.add(new File(['x'], '{one}.txt'));
           document.querySelector('footer.compose').dispatchEvent(new DragEvent('drop', {{ bubbles: true, cancelable: true, dataTransfer: files }})); }})()"
    ));
    all[0].see(&format!("{one}.txt"));
    all[0].miss("上げている");

    redact(&house, one);
    for edge in &mut all {
        assert_gone(edge, one, "鍵は ［消去］ と");
        edge.see(TOLD);
        edge.wait(&typed(""));
        edge.wait("document.querySelectorAll('.chips li').length === 0");
        edge.press("知らせを閉じる");
        edge.miss(TOLD);
        edge.fill("入力", &format!("書きかけ {two}"));
    }

    live.kill();
    all[0].see("つなぎ直している");
    redact(&house, two);
    let _live = house.start();
    for edge in &mut all {
        assert_gone(edge, two, "鍵は ［消去］ と ［消去］ です");
        edge.see(TOLD);
        edge.wait(&typed(""));
        assert_eq!(edge.wrong, Vec::<String>::new());
    }
}

/// `find` を含む所への次の頼みの答えを、`window.free()` まで渡さない。`answer` は、渡す答え
fn hold(edge: &mut Edge, find: &str, answer: &str) {
    edge.eval(&format!(
        "(() => {{ const real = window.fetch; const free = new Promise((done) => (window.free = done));
           window.held = false;
           window.fetch = async (path, with_) => {{
             if (!path.includes('{find}') || window.held) return real(path, with_);
             const got = {answer}; window.held = true; await free; window.fetch = real; return got; }}; }})()"
    ));
}

/// 消す前に頼んだ読み取りが、消した後に届いても、画面に戻らない。送っている間に消した文も、書きかけに戻らない
#[test]
fn acz_46_an_answer_from_before_the_erasure_is_not_shown() {
    let Some(web) = web() else { return };
    let (one, two) = ("hidden-word-73", "hidden-word-74");
    let turn = |script, words: &str| {
        Kind::Claude
            .begin(script)
            .with(text(words))
            .then("complete")
    };
    let script = turn(turn(Script::new(), "一つ目"), &format!("鍵は {one} です"));
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    house.settle();
    let mut edge = enter(&house, "一番");
    edge.see("一つ目");
    // 二番の応答が終わった後に読んだものを、つかんでおく
    house.say("二番");
    house.until(STATES, "completed completed");
    house.settle();
    edge.see(one);
    edge.go(&format!("http://127.0.0.1:{}/", house.port()));
    edge.see("つながっている");
    hold(&mut edge, "/events", "await real(path, with_)");
    edge.press("一番");
    edge.wait("window.held");
    redact(&house, one);
    edge.see(TOLD);
    edge.eval("window.free()");
    assert_gone(&mut edge, one, "鍵は ［消去］ です");
    edge.press("知らせを閉じる");

    let refused = "new Response(JSON.stringify({ error: 'conflict', message: '架空のわけ' }), { status: 409 })";
    hold(&mut edge, "/inputs", refused);
    edge.fill("入力", two);
    edge.press("送る");
    edge.wait("window.held");
    house.sql(&format!("UPDATE threads SET title = '題 {two}'"));
    redact(&house, two);
    edge.see(TOLD);
    edge.eval("window.free()");
    edge.press("設定");
    edge.miss("ファイルを添える");
    edge.press("会話");
    edge.see("ファイルを添える");
    edge.wait(&typed(""));
    assert_gone(&mut edge, two, "鍵は ［消去］ です");
}

/// 会話を消したときと、控えから戻したときも、前に読んだものは残らない。文字列を消したのではないので、ほかの会話の書きかけは残る
#[test]
fn acz_46_a_talk_erased_elsewhere_or_restored_leaves_the_open_screen() {
    let Some(web) = web() else { return };
    let turn = |script, words: &str| {
        Kind::Claude
            .begin(script)
            .with(text(words))
            .then("complete")
    };
    let script = turn(turn(Script::new(), "一つ目の返答"), "控えの後の返答");
    let mut house = House::new(Kind::Claude, &script);
    house.web = Some(web);
    let live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    house.settle();
    let mut edge = enter(&house, "一番");
    // 画面の鍵も控えに入るように、開いてから取る
    let made = acz(&house, &["backup", "create"]);
    let backup = made["data"]["backup"]["id"].as_str().unwrap().to_owned();
    house.say("二番");
    house.until(STATES, "completed completed");
    edge.see("控えの後の返答");
    edge.fill("入力", "残す書きかけ");
    live.kill();
    edge.see("つなぎ直している");
    acz(&house, &["backup", "restore", &backup, "--only", "acz"]);
    let _live = house.start();
    assert_gone(&mut edge, "控えの後の返答", "一つ目の返答");
    edge.wait(&typed("残す書きかけ"));

    // もう一つの会話を開き、初めの会話を、ほかの画面から消す
    let new = json!({ "operation": new_operation(), "title": "もう一つ", "workspace": house.one("SELECT workspace_id FROM threads"), "provider": "claude" });
    let told = house.change("POST", "/api/v1/threads", &new);
    assert_eq!(told.status, 200, "{told:?}");
    edge.press("もう一つ");
    edge.miss("一つ目の返答");
    edge.fill("入力", "もう一つの書きかけ");
    edge.press("一番");
    edge.see("一つ目の返答");
    let seen = house.get(&house.thread("erase"))["seen"].clone();
    let body = json!({ "operation": new_operation(), "seen": seen, "accept": ["wmh_unread", "kbp_unread"] });
    let told = house.change("POST", &house.thread("erase"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    assert_gone(&mut edge, "一つ目の返答", "もう一つ");
    edge.press("もう一つ");
    edge.wait(&typed("もう一つの書きかけ"));
    assert!(!edge.shown().contains(TOLD));
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// WMHで消されて、ここの写しを消したときも、開いている画面から消える。書きかけは残る
#[test]
fn acz_46_a_copy_erased_with_its_source_leaves_the_open_screen() {
    let Some(web) = web() else { return };
    let title = "題の hidden-word-75";
    let ai = json!({ "all": "allow", "except": {} });
    let item = json!({ "ref": DOC, "status": "ok", "title": title, "ai": ai });
    let says = |changes: Value| {
        json!({ "resolve": data(json!({ "items": [item] })),
            format!("show {DOC}"): { "data": {}, "reads": [{ "ref": DOC, "title": title, "ai": ai }] },
            "changes --after 試験:1": changes, "changes": data(json!({ "position": "試験:1", "items": [] })) })
    };
    let still = says(data(json!({ "position": "試験:1", "items": [] })));
    let script = Kind::Claude.begin(Script::new());
    let script = script
        .with(json!({ "do": "run", "argv": [binary("fake-wmh"), "show", DOC] }))
        .with(text("読みました"))
        .then("complete");
    let mut house = house_with(&script, &still, &still);
    house.web = Some(web);
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let quick = "[intervals]\nchanges_waiting_seconds = 0.2\nchanges_viewing_seconds = 0.2\n";
    std::fs::write(
        house.at("conf/rest.toml"),
        rest.replace("[intervals]\n", quick),
    )
    .unwrap();
    house.sql(&format!(
        "INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{LEAD}', 'x' FROM threads"
    ));
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    house.settle();
    house.until("SELECT count(*) FROM given_items WHERE how = 'opened'", "1");
    // 偽のWMHは、題を返さない。渡したときの題として置く
    house.sql(&format!(
        "UPDATE given_items SET title = '{title}' WHERE how = 'opened'"
    ));
    let mut edge = enter(&house, "一番");
    edge.press("1番をくわしく");
    edge.see(title);
    edge.fill("入力", "残す書きかけ");
    let gone = json!([{ "ref": DOC.trim_end_matches("@1"), "type": "redacted", "op": new_operation(), "source": null, "actor": USER, "at": "x" }]);
    let gone = says(data(json!({ "position": "試験:2", "items": gone })));
    set(&house, &gone, &still);
    edge.wait(&format!("!{}", has(title)));
    edge.press("1番をくわしく");
    assert_gone(&mut edge, title, "［消去］");
    edge.wait(&typed("残す書きかけ"));
    assert!(!edge.shown().contains(TOLD));
}

/// 3製品から消して、ACZにはなかったときも、画面は読み直し、書きかけを捨てる
#[test]
fn acz_46_a_word_only_in_another_product_leaves_the_open_screen() {
    let Some(web) = web() else { return };
    let word = "hidden-word-76";
    let told = |count: u64| {
        let found = (count > 0).then(|| json!({ "ref": DOC, "field": "body", "count": count }));
        data(
            json!({ "found": found.into_iter().collect::<Vec<_>>(), "erased": count > 0, "pending": false,
            "backups_erased": 0, "outside": [] }),
        )
    };
    let wmh = json!({ "redact --dry-run": [told(1), told(1), told(0)], "redact": told(1) });
    let kbp = json!({ "redact --dry-run": told(0), "redact": told(0) });
    let script = Kind::Claude.begin(Script::new());
    let script = script.with(text("一つ目の返答")).then("complete");
    let mut house = house_with(&script, &wmh, &kbp);
    house.web = Some(web);
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    let mut edge = enter(&house, "一番");
    edge.see("一つ目の返答");
    edge.fill("入力", &format!("書きかけ {word}"));
    // 部品が持っている、ほかの欄の書きかけも
    let mut other = enter(&house, "一番");
    other.press("設定");
    other.fill("足す語（1行に1つ）", word);
    let args = ["redact", "--everywhere", "--match", "-", "--as", USER];
    let args = [&args[..], &["--reason", "鍵を貼った", "--json"]].concat();
    let (code, out, err) = house.acz_with(&args, &PERSON, word);
    assert_eq!(code, Some(0), "{out}{err}");
    edge.see(TOLD);
    assert_gone(&mut edge, word, "一つ目の返答");
    edge.wait(&typed(""));
    other.see(TOLD);
    assert_gone(&mut other, word, "探す語");
}
