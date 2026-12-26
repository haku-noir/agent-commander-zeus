//! 画面の通しの試験。利用者が行うとおりに、端末の `acz open` で開き、画面だけで動かす。

mod common;
#[path = "common/edge.rs"]
mod edge;

use acz_fake_provider::harness::Script;
use acz_os_platform::lift_write_ban;
use acz_server::desk::actors::Answer;
use acz_server::desk::web::Web;
use serde_json::json;

use common::live::*;
use common::wmh::{Wmh, begin_with_web, house, idle};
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
        edge.press("新しい会話");
        edge.fill("プロバイダ", kind.name());
        edge.press("作る");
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
        edge.see("止まっている：停止した");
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
        // 添えた文は、畳んで出る
        edge.see("ACZが添えた文（あなたの文ではありません）");
        edge.eval("document.querySelectorAll('details.added').forEach((one) => (one.open = true))");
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
    edge.see("止まっている：作業場所が凍結された");
    say(&mut edge, "二番");
    edge.see("待っている入力　1件");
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

/// キーボードだけで、選び、送り、止める。取り消せないことの前には、何が起きるかが出る。狭い幅では、1枚ずつ出る
#[test]
fn a_talk_is_led_by_keys_and_what_is_lost_is_told_first() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind
        .begin(Script::new().with(launch(1)))
        .with(text("途中"))
        .then("hold");
    let script = kind
        .begin(script)
        .with(json!({ "do": "background", "running": 1 }))
        .with(text("裏で続ける"))
        .then("complete");
    let mut house = House::with(kind, &script, "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);

    edge.see("題のない会話");
    edge.tab_to("document.activeElement.matches('button.row')");
    edge.key("Enter", false);
    edge.wait("document.activeElement.getAttribute('aria-label') === '入力'");
    edge.typing("一番");
    edge.key("Enter", true);
    edge.see("途中");
    edge.see("次に送る");
    edge.tab_to("document.activeElement.textContent === '停止'");
    edge.key("Enter", false);
    edge.see("止まっている：停止した");
    assert_eq!(house.arrivals("一番"), 1);

    say(&mut edge, "二番");
    edge.see("裏の処理 1件");
    edge.see("裏で続ける");
    edge.press("CLIを閉じる…");
    edge.see("失われるもの：裏で動いている処理 1件");
    // 初めの焦点は「やめる」で、Escでも、何もせずに閉じる
    edge.wait("document.activeElement.textContent === 'やめる'");
    edge.key("Escape", false);
    edge.miss("失われるもの");
    edge.see("裏の処理 1件");
    edge.press("CLIを閉じる…");
    edge.press("処理1件を止めて閉じる");
    edge.see("CLIは閉じている");
    edge.miss("裏の処理 1件");

    edge.press("プロバイダを替える");
    edge.fill("替える先", "codex");
    edge.see("一度Codexに送った内容は、取り消せません。");
    edge.press("Codexに替える");
    edge.wait("document.querySelector('.talk > header').innerText.includes('Codex')");
    assert_eq!(house.one("SELECT provider FROM threads"), "codex");

    // 送れなくなったときは、止めたときの知らせから、何番から後かを出す
    house.sql(
        r#"INSERT INTO thread_holds (thread_id, reason, at) SELECT id, 'confirm_send', 'x' FROM threads;
        INSERT INTO notifications (id, kind, thread_id, body, at)
            SELECT '07000000000000000000000001', 'confirm_send', id,
                '{"why":"この会話の Turn 2 から後に、codex に送ってよいか確かめられない内容がある。","inputs":[]}',
                '2030-01-01T00:00:00.000Z' FROM threads"#,
    );
    edge.go(&format!("http://127.0.0.1:{}/", house.port()));
    // 題は、最初の入力から付いている
    edge.press("一番");
    edge.see("今のプロバイダに送れなくなった");
    edge.see("2番から後に");
    edge.press("送る範囲を選び直す");
    edge.wait("document.querySelector('dialog[open]')");
    edge.key("Escape", false);
    edge.wait("!document.querySelector('dialog')");

    edge.width(390);
    let listed = "document.querySelector('.list').checkVisibility()";
    edge.wait(&format!("!{listed}"));
    edge.press("一覧へ");
    edge.wait(listed);
    edge.wait("!document.querySelector('.log')");
    assert_clean(&house, &edge);
}

/// WMHにつないでいれば、作る窓で担当を選べる。登録を断られたら、帯から選び直す
#[test]
fn an_actor_is_chosen_and_chosen_again_on_the_screen() {
    let Some(web) = web() else { return };
    let house = house(&idle());
    let wmh = Wmh::default();
    wmh.then(&[Answer::Refused {
        code: "invalid_input".into(),
        message: "その名前は使えない".into(),
    }]);
    let _stage = begin_with_web(&house, &wmh, &["wmh"], Web::read(&web).unwrap());
    let mut edge = Edge::open();
    // このプロセスの中のサーバーは `acz open` が使えないので、覚えたブラウザの鍵を、直に置く
    let at = format!("http://127.0.0.1:{}/", house.port());
    edge.go(&at);
    edge.see("端末で acz open を実行すると");
    edge.eval(&format!(
        "localStorage.setItem('acz.key', {})",
        json!(house.key)
    ));
    edge.go(&format!("{at}?"));
    edge.see("つながっている");
    edge.press("新しい会話");
    edge.fill("役割", "00000000000000000000000050");
    edge.fill("プロバイダ", "claude");
    edge.fill("担当の名前", "断られる名前");
    edge.press("作る");
    say(&mut edge, "始めて");
    edge.see("担当の登録を断られた");
    edge.see("その名前は使えない");
    assert_eq!(house.arrivals("始めて"), 0);
    edge.press("担当を選び直す");
    edge.fill("担当の名前", "使える名前");
    edge.press("この担当にする");
    edge.miss("担当の登録を断られた");
    edge.see("完了");
    assert_eq!(house.arrivals("始めて"), 1);
    let names: Vec<String> = wmh.calls().into_iter().map(|one| one.name).collect();
    assert_eq!(names, ["断られる名前", "使える名前"]);
}
