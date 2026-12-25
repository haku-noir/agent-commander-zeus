//! 画面の通しの試験。利用者が行うとおりに、端末の `acz open` で開き、画面だけで動かす。

mod common;
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::harness::Script;
use acz_os_platform::lift_write_ban;
use serde_json::json;

use common::live::*;
use edge::{Edge, web};

/// 文字のまま出るはずのもの。
const MARKUP: &str = "<img src=x onerror=alert(1)><b>太字</b>";

/// 端末で作ったリンクを開く。鍵とリンクの符号は、アドレス欄にも、画面にも残らない。
#[track_caller]
fn enter(house: &House, edge: &mut Edge) {
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("つながっている");
    let key = edge.eval("localStorage.getItem('acz.key')");
    let spent = link.trim().rsplit_once('=').unwrap().1;
    let page = edge.eval("location.href + document.documentElement.outerHTML");
    let page = page.as_str().unwrap();
    assert!(!page.contains(spent) && !page.contains(key.as_str().unwrap()));
    assert!(page.starts_with(&format!("http://127.0.0.1:{}/<html", house.port())));
}

/// 外へ何も頼まず、中で誤りも起きていない。
#[track_caller]
fn assert_clean(house: &House, edge: &Edge) {
    let own = [
        format!("\"http://127.0.0.1:{}/", house.port()),
        format!("\"ws://127.0.0.1:{}/", house.port()),
    ];
    let out = edge
        .called
        .iter()
        .find(|to| !own.iter().any(|own| to.starts_with(own)));
    assert_eq!((out, &edge.wrong), (None, &vec![]));
    assert!(edge.called.len() > 10);
}

#[track_caller]
fn say(edge: &mut Edge, words: &str) {
    edge.fill("入力", words);
    edge.press("送る");
}

/// 作業場所の登録から、会話、許可、停止まで。サーバーが落ちて始め直しても、つなぎ直して、正しい様子に戻る
#[test]
fn a_talk_is_led_on_the_screen_and_survives_a_restart() {
    let Some(web) = web() else { return };
    each(|kind| {
        let script = kind
            .begin(Script::new().with(launch(1)))
            .with(text(MARKUP))
            .with(json!({ "do": "ask", "command": ASKED }))
            .with(json!({ "do": "run", "argv": ["git", "--version"] }))
            .with(text("公開しました"))
            .then("complete");
        let script = kind.begin(script).with(text("途中")).then("hold");
        let script = kind.begin(script).with(text("三つ目")).then("hold");
        let script = kind.begin(script.with(launch(2)));
        let script = script.with(text("戻りました")).then("complete");
        let mut house = House::empty(kind, &script, "");
        house.web = Some(web.clone());
        let data = house.root.path().to_string_lossy().into_owned();
        let (made, said) = house
            .spawn_with(&["--create", "--data", &data], &[])
            .ended();
        assert!(made.success(), "{said}");
        let live = house.start();
        let _yard = Yard(&house);
        let mut edge = Edge::open();
        edge.go(&format!("http://127.0.0.1:{}/", house.port()));
        edge.see("端末で acz open を実行すると");
        // 開いたままの画面に、リンクを入れる
        enter(&house, &mut edge);

        edge.press("作業場所");
        edge.fill("フォルダの場所", &house.at("work").to_string_lossy());
        edge.press("作業場所を登録する");
        edge.see("リポジトリ ");
        edge.press("会話");
        edge.fill("プロバイダ", kind.name());
        edge.press("会話を作る");
        say(&mut edge, "<i>一番</i>");
        edge.see(MARKUP);
        edge.see("外に影響する操作");
        edge.press("許す");
        edge.see("公開しました");
        edge.see("完了");
        edge.see("<i>一番</i>");
        assert_eq!(
            edge.eval("document.querySelectorAll('img, b b, i').length"),
            json!(0)
        );
        say(&mut edge, "二番");
        edge.see("途中");
        edge.press("停止");
        edge.see("止めている理由：停止した");
        edge.see("中断：停止した");
        say(&mut edge, "三番");
        edge.see("三つ目");
        house.until("SELECT count(received_at) FROM turns", "3");

        live.kill();
        edge.see("つなぎ直している");
        let _live = house.start();
        edge.see("つながっている");
        edge.see("中断：サーバーが落ちた");
        edge.miss("応答中");
        assert!(!edge.shown().contains("ACZが落ちた"));
        say(&mut edge, "四番");
        edge.see("戻りました");
        edge.see("ACZが添えた文（あなたの文ではありません）");
        edge.see("ACZが落ちた");
        // 開き直しても、鍵はそのまま使える
        edge.go(&format!("http://127.0.0.1:{}/", house.port()));
        edge.see("つながっている");
        for words in ["一番", "二番", "三番", "四番"] {
            assert_eq!(house.arrivals(words), 1, "{kind:?} {words}");
        }
        assert_clean(&house, &edge);
    });
}

/// どう終わっても、凍結のOSの設定を外してから捨てる。落ちたときは、サーバーの側の様子を見せる。
struct Yard<'a>(&'a House);

impl Drop for Yard<'_> {
    fn drop(&mut self) {
        let _ = lift_write_ban(&self.0.at("work"));
        if std::thread::panicking() {
            eprintln!("{}", self.0.picture());
        }
    }
}

/// 差し込み、pushの確認、凍結と解除、届いたか分からないもの、知らせ
#[test]
fn a_push_and_a_freeze_are_decided_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let push = json!(["git", "push", "../dst.git", "main:refs/heads/a"]);
    let script = kind
        .begin(Script::new().with(launch(1)))
        .with(text("一つ目"))
        .with(json!({ "do": "wait", "file": "go" }))
        .with(json!({ "do": "ack", "inputs": [2] }))
        .with(json!({ "do": "run", "argv": push }))
        .with(json!({ "do": "complete", "inputs": [1, 2] }));
    // 凍結の間と解除の後は、CLIを開き直す
    let script = kind.begin(script).then("complete");
    let silent = json!({ "do": "await_input", "silent": true });
    let script = script.with(launch(2)).with(silent).then("hold");
    let script = kind
        .begin(script.with(launch(3)))
        .with(text("続き"))
        .then("complete");
    let mut house = House::with(kind, &script, "exit_limit_seconds = 10\n");
    house.web = Some(web);
    let found = ["C:", "Users", "someone", "one"].join("\\");
    std::fs::write(house.at("work/b.txt"), found).unwrap();
    git(&house.at("work"), &["add", "b.txt"]);
    git(&house.at("work"), &["commit", "-q", "-m", "y"]);
    let live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    enter(&house, &mut edge);
    edge.press("作業場所");
    edge.fill("フォルダの場所", &house.at("work").to_string_lossy());
    edge.press("作業場所を登録する");
    edge.see("リポジトリ ");

    edge.press("会話");
    edge.press("題のない会話");
    say(&mut edge, "一番");
    edge.see("一つ目");
    edge.fill("入力", "割り込み");
    edge.press("今の応答に差し込む");
    edge.see("（差し込み）");
    house.go("go");
    // 混んでいると、受けて調べ終えるまでが長いので、画面に出るのとは分けて待つ
    house.wait_do("complete");

    edge.press("あなたの番");
    edge.see("絶対パス：b.txt:1");
    assert!(!edge.shown().contains("someone"));
    edge.press("1回だけ許して送る");
    edge.see("先に、リポジトリの公開の区分を決める");
    edge.fill("公開の区分", "public");
    edge.press("区分を決める");
    edge.see("公開の区分：公開");
    edge.eval("document.querySelectorAll('.finding input:enabled').forEach((one) => one.click())");
    edge.press("選んだものに、確かめた印を付ける");
    edge.see("（確かめた）");
    edge.press("1回だけ許して送る");
    edge.see("終わったpush");
    edge.see("送り先に届いた");
    assert!(git(&house.at("dst.git"), &["for-each-ref"]).contains("refs/heads/a"));
    house.settle();

    edge.press("作業場所");
    edge.press("凍結の前に調べる");
    edge.see("凍結の前の調べ：終わった");
    edge.press("凍結する");
    edge.see("凍結中");
    edge.see("凍結：終わった");
    edge.press("会話");
    edge.see("止めている理由：作業場所が凍結された");
    say(&mut edge, "二番");
    edge.see("待ち");
    assert_eq!(house.arrivals("二番"), 0);
    edge.press("作業場所");
    edge.press("解除する");
    edge.see("解除：終わった");
    edge.miss("凍結中");
    std::fs::write(house.at("work/c.txt"), "x").unwrap();

    // 解除すると、待っていた入力が続く。受領の前に落ちたので、利用者が決める
    house.wait_do("hold");
    live.kill();
    let _live = house.start();
    edge.press("会話");
    edge.see("届いたか分かりません。");
    edge.press("もう一度送る");
    edge.see("続き");
    edge.miss("届いたか分かりません。");
    edge.press("知らせ");
    edge.press("ここに出ているものを、すべて読んだことにする");
    house.until(
        "SELECT count(*) FROM notifications WHERE read_at IS NULL",
        "0",
    );
    assert_clean(&house, &edge);
}
