//! 画面の通しの試験。利用者が行うとおりに、端末の `acz open` で開き、画面だけで動かす。

mod common;
#[path = "common/edge.rs"]
mod edge;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_os_platform::lift_write_ban;
use acz_server::desk::actors::Answer;
use acz_server::desk::web::Web;
use serde_json::{Value, json};

use common::live::*;
use common::outside;
use common::wmh::{LEAD, USER, Wmh, begin_with_web, house, idle};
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
        // 鍵を付けて取った添付を、この画面の中で示す
        format!("\"blob:http://127.0.0.1:{}/", house.port()),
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

        // 作業場所がまだないので、初めの設定が先に出る
        edge.see("初めの設定");
        edge.press("4. 作業場所");
        edge.fill("フォルダの場所", &house.at("work").to_string_lossy());
        edge.press("作業場所を登録する");
        // 登録した作業場所の、公開の区分とpushの方針をここで選べる。凍結などは出さない
        edge.see("公開の区分：決まっていない");
        edge.see("pushの方針：");
        assert!(!edge.shown().contains("凍結の前に調べる"));
        edge.press("終わる");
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

/// データのないところから、画面で場所を決めて作り、初めの設定を後にする
#[test]
fn the_data_is_made_on_the_screen_and_the_setup_is_put_off() {
    let Some(web) = web() else { return };
    let mut house = House::empty(Kind::Claude, &Script::new(), "");
    house.web = Some(web);
    // 指定された根元は、フォルダがあるときだけ、そこに作る
    std::fs::create_dir_all(house.root.path()).unwrap();
    let data = house.root.path().to_string_lossy().into_owned();
    let dist = house.web.clone().unwrap().to_string_lossy().into_owned();
    let _live = house.started("待ち受け（準備）: ", || {
        house.configure();
        house.spawn_with(&["--data", &data, "--web", &dist], &[])
    });
    let mut edge = Edge::open();
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    edge.go(link.trim());
    edge.see("データを置く場所");
    edge.see("始めるときの指定");
    edge.press("ここに作る");
    edge.see("初めの設定");
    edge.see("つながっている");
    edge.press("あとで");
    edge.see("会話を選ぶか、作ってください");
    // 「あとで」は、このブラウザが覚える
    edge.go(&format!("http://127.0.0.1:{}/", house.port()));
    edge.see("会話を選ぶか、作ってください");
    assert_eq!(edge.wrong, Vec::<String>::new());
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
    // 画面に出るのは、CLIへ書くより前。届いてから、台本を進める
    let end = Instant::now() + LIMIT;
    while house.arrivals("割り込み") == 0 {
        assert!(Instant::now() < end, "差し込みが届かない");
        std::thread::sleep(Duration::from_millis(20));
    }
    house.go("go");
    // 混んでいると、受けて調べ終えるまでが長いので、画面に出るのとは分けて待つ
    house.wait_do("complete");

    edge.press("あなたの番");
    edge.see("絶対パス：b.txt:1");
    // 件数は、ブランチの数ではなく、送るコミットの数。差分は、見つけたもののある行を伏せる
    let sent = git(&house.at("work"), &["rev-list", "--count", "main"]);
    assert_ne!(sent.trim(), "1");
    edge.see(&format!("許すと、コミット{}件を", sent.trim()));
    edge.eval("document.querySelectorAll('details.diff, details.diff details').forEach((one) => one.open = true)");
    edge.see("［伏せた行］");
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
    asked(&mut edge);
    edge.press("凍結を解除する");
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

    // ACZ-27：厳しくする向きは、そのまま決める。緩める向きは、窓で確かめるまで変えない
    edge.press("作業場所");
    let saved =
        || house.one("SELECT audience || ' ' || coalesce(push_policy, '') FROM repositories");
    edge.fill("pushの方針", "deny");
    edge.press("方針を決める");
    edge.see("pushの方針：禁止");
    edge.fill("pushの方針", "confirm");
    edge.press("方針を決める");
    asked(&mut edge);
    edge.see("今は送れないpushが、確認すれば送れるようになります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(saved(), "public deny");
    edge.press("方針を決める");
    edge.press("この方針にする");
    closed(&mut edge);
    edge.see("pushの方針：確認する");
    edge.fill("公開の区分", "private");
    edge.press("区分を決める");
    asked(&mut edge);
    edge.see("「公開」から「非公開」にします");
    assert_eq!(saved(), "public confirm");
    edge.press("この区分にする");
    closed(&mut edge);
    edge.see("公開の区分：非公開");
    assert_eq!(saved(), "private confirm");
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
                '{"why":"この会話の Turn 2 から後に、codex に送ってよいか確かめられない内容がある。","inputs":[],"known":false}',
                '2030-01-01T00:00:00.000Z' FROM threads"#,
    );
    edge.go(&format!("http://127.0.0.1:{}/", house.port()));
    // 題は、最初の入力から付いている
    edge.press("一番");
    edge.see("今のプロバイダに送ってよいか確かめられない");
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

/// 返事のMarkdown。外へ取りに行くものは出さない
const MARKDOWN: &str = "**強い**言葉\n\n![外の図](https://example.invalid/a.png) [先へ](https://example.invalid/)\n\n<img src=x onerror=alert(1)>";

/// 3つの応答のある会話を開く。
#[track_caller]
fn three_turns(house: &House, edge: &mut Edge) {
    enter(house, edge);
    edge.press("題のない会話");
    for (words, reply) in [("一番", "一つ目"), ("二番", "言葉"), ("三番", "三つ目")] {
        say(edge, words);
        edge.see(reply);
        house.settle();
    }
}

fn three_replies(web: &std::path::Path) -> (House, Kind) {
    let kind = Kind::Claude;
    let script = Script::new().with(launch(1));
    let script = kind.begin(script).with(text("一つ目")).then("complete");
    let script = kind.begin(script).with(text(MARKDOWN)).then("complete");
    let script = kind.begin(script).with(text("三つ目")).then("complete");
    let mut house = House::with(kind, &script, "");
    house.web = Some(web.to_path_buf());
    (house, kind)
}

fn click(edge: &mut Edge, found: &str) {
    edge.wait(&format!("({found}) && (({found}).click(), true)"));
}

/// くわしく、Markdown、現在地の読み書き、送れる先。狭い幅では、右の欄は「現在地」で開く
#[test]
fn a_turn_is_read_in_full_and_the_note_is_written_beside_the_talk() {
    let Some(web) = web() else { return };
    let (house, _) = three_replies(&web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    three_turns(&house, &mut edge);
    // 止めるものがなければ、停止は出さない
    edge.wait(
        "![...document.querySelectorAll('button')].some((one) => one.textContent === '停止')",
    );

    edge.see("画像: 外の図");
    edge.see("<img src=x onerror=alert(1)>");
    let drawn = "[document.querySelectorAll('.md strong').length, document.querySelectorAll('img').length, \
        [...document.querySelectorAll('.md a')].map((one) => [one.href, one.rel, one.target])]";
    assert_eq!(
        edge.eval(drawn),
        json!([
            1,
            0,
            [["https://example.invalid/", "noopener noreferrer", "_blank"]]
        ])
    );

    edge.press("2番をくわしく");
    edge.see("受け取りを確認");
    edge.see("渡したもの");
    click(
        &mut edge,
        "document.querySelector('.detail input[type=checkbox]')",
    );
    edge.see("**強い**言葉");
    edge.press("2番をくわしく");
    edge.miss("受け取りを確認");

    edge.see("まだ書いていない");
    edge.see("Codexに送れる");
    edge.see("WMHにつないでいない");
    edge.press("目的を足す");
    edge.fill("目的の文", "撮影日で並べる");
    edge.press("保存");
    edge.see("第1版 ・ あなたが直した");
    edge.press("決まったことを足す");
    edge.fill("決まったことの文", "日付は日本の時刻");
    edge.press("保存");
    edge.see("未記録の決定 1件");
    edge.press("「撮影日で並べる」を直す");
    edge.fill("目的の文", "日付で並べる");
    edge.press("保存");
    edge.see("日付で並べる");
    edge.miss("撮影日で並べる");

    // 書いている間に、ほかで直された。今の内容を見てから、置き換える
    edge.press("「日付は日本の時刻」を直す");
    edge.fill("決まったことの文", "画面で直した");
    let note = house.get(&house.thread("note"));
    let other = house.change(
        "PATCH",
        &house.thread(&format!("note/items/{}", note["items"]["decided"][0]["id"])),
        &json!({ "operation": new_operation(), "seen": note["seen"], "text": "ほかで直した" }),
    );
    assert_eq!(other.status, 200, "{other:?}");
    edge.see("書いている間に変わった。今は「ほかで直した」");
    edge.press("今の内容を置き換えて保存");
    edge.see("画面で直した");
    edge.miss("書いている間に変わった");
    edge.press("「画面で直した」を外す");
    edge.miss("画面で直した");
    edge.miss("未記録の決定");

    let shown = |edge: &mut Edge, part: &str| {
        let script = format!("!!document.querySelector('{part}')?.checkVisibility()");
        edge.eval(&script) == json!(true)
    };
    for width in [900, 390] {
        edge.width(width);
        edge.wait("!document.querySelector('.side')?.checkVisibility()");
        edge.press("現在地");
        edge.wait("document.querySelector('.side').checkVisibility()");
        assert!(!shown(&mut edge, ".log"), "{width}");
        assert_eq!(shown(&mut edge, ".list"), width == 900, "{width}");
        edge.press("会話へ戻る");
        edge.wait("document.querySelector('.log').checkVisibility()");
        assert!(!shown(&mut edge, ".side"), "{width}");
    }

    // 会話を替えても、前の会話の欄は残らない
    edge.width(1280);
    edge.press("新しい会話");
    edge.press("作る");
    let columns =
        "JSON.stringify([...document.querySelector('.cols').children].map((one) => one.tagName))";
    let three = r#"'["ASIDE","MAIN","ASIDE"]'"#;
    edge.wait(&format!("{columns} === {three}"));
    edge.see("まだ書いていない");
    edge.press("一番");
    edge.see("三つ目");
    edge.wait(&format!("{columns} === {three}"));
    assert_clean(&house, &edge);
}

/// 送れないものがあるプロバイダへは、番号を開いて見て、渡すものを選んで替えられる。押す前に、何が渡るかが出る
#[test]
fn turns_that_cannot_be_sent_are_opened_and_picked() {
    let Some(web) = web() else { return };
    let (house, _) = three_replies(&web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    three_turns(&house, &mut edge);
    house.sql(
        r#"INSERT INTO given_items (thread_id, turn, position, how, ref, title, enforced_ai)
        SELECT t.id, 2, ifnull(max(g.position), 0) + 1, 'given', 'wmh:task/1', '取引先の一覧',
            '{"all":"allow","except":{"codex":"deny"}}'
        FROM threads AS t LEFT JOIN given_items AS g ON g.thread_id = t.id AND g.turn = 2"#,
    );

    edge.press("プロバイダを替える");
    edge.fill("替える先", "codex");
    edge.see("2番から後に、Codexに送れない内容があります。");
    edge.see("2番　渡した「取引先の一覧」");
    edge.see("1番までと、その時点の現在地だけで続ける（推奨）");
    edge.see("1番までの会話を、Codexに渡す。2番から後は、渡さない。");
    edge.see("一度Codexに送った内容は、取り消せません。");
    edge.wait("document.activeElement.textContent === 'やめる'");
    click(&mut edge, "document.querySelectorAll('input[name=how]')[1]");
    click(
        &mut edge,
        "[...document.querySelectorAll('summary')].find((one) => one.textContent === '2番の中身を開く')",
    );
    edge.wait("document.querySelector('dialog .inside')?.innerText.includes('二番')");
    // 前の番号から順にしか選べない
    let boxes = "[...document.querySelectorAll('.pick input[type=checkbox]')].map((one) => [one.checked, one.disabled])";
    edge.wait(&format!(
        "JSON.stringify({boxes}) === '[[false,false],[false,true]]'"
    ));
    click(
        &mut edge,
        "document.querySelector('.pick input[type=checkbox]')",
    );
    edge.see("許す番号：2番");
    edge.see("これまでの会話を、Codexに渡す。");
    assert_eq!(
        house.one("SELECT count(*) FROM clearances"),
        "0",
        "押す前は、何も残さない"
    );
    edge.press("2番を許して、Codexに替える");
    edge.wait("document.querySelector('.talk > header').innerText.includes('Codex')");
    assert_eq!(
        house.one("SELECT provider || (SELECT turns FROM clearances) FROM threads"),
        "codex[[2,2]]"
    );
    assert_clean(&house, &edge);
}

/// 窓が開き、初めの焦点が「やめる」にある
#[track_caller]
fn asked(edge: &mut Edge) {
    edge.wait(
        "document.querySelector('dialog[open]') && document.activeElement.textContent === 'やめる'",
    );
}

#[track_caller]
fn closed(edge: &mut Edge) {
    edge.wait("!document.querySelector('dialog[open]')");
}

/// ACZ-10：巻き戻し、分岐、保管は、行う前に起きることを見せる。やめれば何も変わらない
#[test]
fn acz_10_a_talk_is_rewound_forked_and_archived_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let turn = |script, reply| kind.begin(script).with(text(reply)).then("complete");
    let script = turn(turn(Script::new().with(launch(1)), "一つ目"), "二つ目");
    let mut house = House::with(kind, &script, "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("題のない会話");
    for (words, reply) in [("一番", "一つ目"), ("二番", "二つ目")] {
        say(&mut edge, words);
        edge.see(reply);
        house.settle();
    }
    let undone = "SELECT group_concat(undone, ' ') FROM (SELECT undone FROM turns ORDER BY number)";

    edge.press("1番をくわしく");
    edge.press("この番より後を巻き戻す…");
    asked(&mut edge);
    edge.see("2番（1件）の応答を取り消します");
    edge.see("戻らないもの");
    edge.see("取り下げるもの");
    edge.see("もう一度届くもの");
    edge.key("Escape", false);
    closed(&mut edge);
    assert_eq!(house.one(undone), "0 0");
    edge.press("この番より後を巻き戻す…");
    edge.press("1件を取り消して、会話を止める");
    closed(&mut edge);
    edge.see("止まっている：停止した");
    assert_eq!(house.one(undone), "0 1");

    edge.press("この番まで分ける…");
    asked(&mut edge);
    edge.see("1番までの応答（1件）を写して");
    edge.see("作業フォルダ「仕事」は分かれません");
    assert_eq!(house.one("SELECT count(*) FROM threads"), "1");
    edge.press("分けて開く");
    closed(&mut edge);
    house.until("SELECT count(*) FROM threads", "2");
    edge.wait("document.querySelectorAll('.turn').length === 1");

    edge.press("この会話を保管する…");
    asked(&mut edge);
    edge.see("戻す操作はありません");
    // 幅が変わって右の欄が消えても、窓は残る
    edge.width(390);
    edge.wait("!document.querySelector('.side')?.checkVisibility()");
    edge.wait("document.querySelector('dialog[open]')?.checkVisibility()");
    edge.width(1280);
    edge.press("やめる");
    closed(&mut edge);
    let archived = "SELECT count(*) FROM threads WHERE archived_at IS NOT NULL";
    assert_eq!(house.one(archived), "0");
    edge.press("この会話を保管する…");
    edge.press("保管する");
    closed(&mut edge);
    edge.see("保管した会話　1件");
    edge.see("保管した会話です。戻す操作はありません。");
    assert_eq!(house.one(archived), "1");
    // 保管した会話は、閉じた並びから開いて読める
    click(
        &mut edge,
        "document.querySelector('.list section button.row')",
    );
    edge.miss("保管した会話です。");
    click(&mut edge, "document.querySelector('.archived > summary')");
    click(&mut edge, "document.querySelector('.archived button.row')");
    edge.see("保管した会話です。");
    edge.see("一つ目");
    assert_clean(&house, &edge);
}

/// ACZ-23：担当を替える前に、残る入力を見せる。移した後は、残った入力と続きの会話が分かる
#[test]
fn acz_23_a_talk_is_handed_to_another_actor_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let held = kind
        .begin(Script::new().with(launch(1)))
        .with(text("途中"))
        .then("hold");
    let house = house(
        &kind
            .begin(held.with(launch(2)))
            .with(text("続き"))
            .then("complete"),
    );
    let wmh = Wmh::default();
    let _stage = begin_with_web(&house, &wmh, &["wmh"], Web::read(&web).unwrap());
    let mut edge = Edge::open();
    edge.width(1280);
    let at = format!("http://127.0.0.1:{}/", house.port());
    edge.go(&at);
    edge.see("端末で acz open を実行すると");
    edge.eval(&format!(
        "localStorage.setItem('acz.key', {})",
        json!(house.key)
    ));
    edge.go(&format!("{at}?"));
    edge.see("つながっている");
    edge.press("題のない会話");
    say(&mut edge, "一番");
    edge.see("途中");
    edge.fill("入力", "次の依頼");
    edge.press("次に送る");
    house.until("SELECT count(*) FROM turns WHERE state = 'waiting'", "1");

    // 応答中は、保管を押せない
    edge.press("この会話を保管する…");
    edge.see("応答中は保管できません");
    edge.wait("document.querySelector('dialog button.danger').disabled");
    edge.press("やめる");
    closed(&mut edge);
    // 送れないプロバイダは、選ぶ所に出さない
    let thread = house.one("SELECT id FROM threads");
    let body = json!({ "operation": new_operation(), "ai": { "all": "allow", "except": { "codex": "deny" } },
                       "seen": { "all": "allow" } });
    let told = house.change("PUT", &format!("/api/v1/threads/{thread}/value"), &body);
    assert_eq!(told.status, 200, "{told:?}");

    edge.press("担当を替える…");
    asked(&mut edge);
    edge.see("別の担当が、新しい会話で続けます");
    edge.see("Codexは、この会話を送れない設定なので、選べません");
    edge.wait("JSON.stringify([...document.querySelector('dialog select[aria-label=\"プロバイダ\"]').options].map((one) => one.value)) === '[\"claude\",\"agy\"]'");
    edge.wait("document.querySelector('dialog .op-quote')?.textContent === '次の依頼'");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one("SELECT count(*) FROM threads"), "1");
    edge.press("担当を替える…");
    edge.fill("担当の名前", "後の担当");
    edge.press("止めて、担当を替える");
    // 移した直後に、残った入力を送るかを聞く。初めの焦点は、送らない方
    edge.see("続きの会話を作りました");
    edge.see("まだ送っていない入力が1件残っています");
    edge.wait("document.querySelector('dialog .op-quote')?.textContent === '次の依頼'");
    edge.wait("document.activeElement.textContent === '前の会話に残す'");
    house.until("SELECT count(*) FROM threads", "2");
    edge.press("前の会話に残す");
    closed(&mut edge);
    edge.see("この会話の続きは");
    edge.see("残った入力 1件は、まだ続きの会話に送っていません");
    // 狭い幅では、帯は1行。押すと全文とボタンが開く
    let line = "続きがあります。残った入力1件";
    edge.width(390);
    edge.see(line);
    edge.miss("まだ続きの会話に送っていません");
    edge.miss("続きの会話を開く");
    edge.press(line);
    edge.see("まだ続きの会話に送っていません");
    edge.see("続きの会話を開く");
    edge.press(line);
    edge.miss("まだ続きの会話に送っていません");
    edge.width(1280);
    edge.see("まだ続きの会話に送っていません");
    edge.miss(line);

    // 前の会話で再開すると、残った入力はこの会話で送られる。先に示す
    edge.press("再開する");
    asked(&mut edge);
    edge.see("残った利用者の入力1件が、この会話（担当なし）で送られます");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.arrivals("次の依頼"), 0);

    // 新しく書いて送るときも、残った入力が先に送られると示す。初めの焦点は「やめる」で、書いた文は残る
    edge.fill("入力", "もう一つの依頼");
    edge.press("送る");
    asked(&mut edge);
    edge.see("残っている入力1件も、先にこの会話で送られます");
    edge.wait("[...document.querySelectorAll('dialog .op-quote')].map((one) => one.textContent).join() === '次の依頼,もう一つの依頼'");
    edge.wait("document.activeElement.textContent === 'やめる'");
    edge.press("やめる");
    closed(&mut edge);
    edge.wait("document.querySelector('.compose textarea').value === 'もう一つの依頼'");
    assert_eq!(
        house.one("SELECT count(*) FROM turn_inputs WHERE body = 'もう一つの依頼'"),
        "0"
    );
    // 続きの会話に送る方を選んでも、書いた文は、この会話の入力欄に残る
    edge.press("送る");
    asked(&mut edge);
    edge.press("続きの会話に送る…");
    edge.see("残った入力を、続きの会話に送りますか");
    edge.press("やめる");
    closed(&mut edge);
    // 別の会話に移って戻っても、書きかけは残る
    edge.press("続きの会話を開く");
    edge.wait("document.querySelector('.compose textarea')?.value === ''");
    edge.press("一番");
    edge.wait("document.querySelector('.compose textarea')?.value === 'もう一つの依頼'");

    // 前の会話の方が厳しくなっていれば、続きの会話を同じだけ厳しくしてから送る
    let strict = json!({ "all": "allow", "except": { "codex": "deny", "agy": "deny" } });
    let seen = json!({ "all": "allow", "except": { "codex": "deny" } });
    let body = json!({ "operation": new_operation(), "ai": strict, "seen": seen });
    let told = house.change("PUT", &format!("/api/v1/threads/{thread}/value"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    edge.press("残った入力 1件を、続きの会話に送る…");
    asked(&mut edge);
    edge.see("このままでは送れません");
    edge.wait("document.querySelector('dialog button.main').disabled");
    edge.press("続きの会話も同じだけ厳しくする");
    edge.miss("このままでは送れません");
    edge.press("1件を送る");
    closed(&mut edge);
    edge.miss("この会話の続きは");
    edge.see("続き");
    house.until("SELECT count(*) FROM turns WHERE state = 'waiting'", "0");
    assert_eq!(house.arrivals("次の依頼"), 1);
}

/// 許可の欄は、長いコマンドと見えない文字を隠さず、出てすぐと、押しっぱなしのEnterでは通さない。答えた欄は、結果を少し残す
#[test]
fn a_permission_says_what_it_does_and_is_not_passed_by_accident() {
    const ALLOW: &str = "[...document.querySelectorAll('.permit button')].find((one) => one.textContent === '許す')";
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let long = format!(
        "npm publish \u{202e}--tag {} ; rm -r secret",
        "x".repeat(2000)
    );
    let script = kind
        .begin(Script::new().with(launch(1)))
        .with(json!({ "do": "ask", "command": long }))
        .with(json!({ "do": "ask", "command": "npm publish --second" }))
        .with(text("終わり"))
        .then("complete");
    let mut house = House::with(kind, &script, "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    enter(&house, &mut edge);
    edge.press("会話");
    edge.press("題のない会話");
    // 二つ目の欄が出た瞬間に、「許す」が押せるかを控える
    edge.eval(
        "new MutationObserver(() => { const card = [...document.querySelectorAll('.permit')].find((one) => one.innerText.includes('--second'));
           const found = card && [...card.querySelectorAll('button')].find((one) => one.textContent === '許す');
           if (found && window.first === undefined) window.first = found.disabled; })
         .observe(document.body, { subtree: true, childList: true })",
    );
    say(&mut edge, "一番");
    edge.press("あなたの番");
    edge.see("コマンドを実行する");
    edge.see("⟨U+202E⟩");
    edge.see("文字を省いた");
    edge.see("全部を出すまで、許せない。");
    assert!(!edge.shown().contains("rm -r secret"));
    // 出てすぐの間ではなく、「断る」が押せるようになっても、「許す」は押せない
    edge.wait("[...document.querySelectorAll('.permit button')].some((one) => one.textContent === '断る' && !one.disabled)");
    assert_eq!(edge.eval(&format!("{ALLOW}.disabled")), json!(true));
    edge.press("全部を出す");
    edge.see("rm -r secret");
    edge.wait(&format!("!{ALLOW}.disabled"));
    let held = format!(
        "(() => {{ const down = new KeyboardEvent('keydown', {{ key: 'Enter', repeat: true, bubbles: true, cancelable: true }});
           {ALLOW}.dispatchEvent(down); return down.defaultPrevented; }})()"
    );
    assert_eq!(edge.eval(&held), json!(true));
    edge.press("許す");
    edge.see("許した");
    edge.see("npm publish --second");
    assert_eq!(edge.eval("window.first"), json!(true));
    // 答えた欄は、しばらくして消える
    edge.miss("rm -r secret");
    edge.press("許す");
    edge.see("今、決めることはありません。");
    edge.press("会話");
    edge.see("終わり");
    assert_clean(&house, &edge);
}

/// ACZ-27：送ってよい先は、何がどこへ送れるようになるかを出してから緩める。前に見た値のままでは、変えない
#[test]
fn acz_27_who_may_read_a_talk_is_changed_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let mut house = House::with(kind, &script.with(text("返答")).then("complete"), "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("題のない会話");
    say(&mut edge, "一番");
    edge.see("返答");
    house.settle();
    let own = "SELECT ai FROM threads";
    let open = house.one(own);
    let codex = "document.querySelectorAll('dialog input[type=checkbox]')[1]";

    edge.press("送ってよい先を変える…");
    asked(&mut edge);
    edge.wait("document.querySelector('dialog button.main').disabled");
    click(&mut edge, codex);
    edge.see("厳しくすると");
    edge.miss("送れるようになります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one(own), open);
    edge.press("送ってよい先を変える…");
    click(&mut edge, codex);
    edge.press("厳しくして変える");
    closed(&mut edge);
    let strict = house.one(own);
    assert!(strict.contains("codex"), "{strict}");

    // 緩める前に、何がどこへ送れるようになるかを出す
    edge.press("送ってよい先を変える…");
    click(&mut edge, codex);
    edge.see("この会話の中身（応答1件と、待っている入力0件）が、次の応答からCodexにも送れるようになります");
    // 開いている間に、ほかで変わった
    let thread = house.one("SELECT id FROM threads");
    let both = json!({ "all": "allow", "except": { "codex": "deny", "agy": "deny" } });
    let seen = json!({ "all": "allow", "except": { "codex": "deny" } });
    let body = json!({ "operation": new_operation(), "ai": both, "seen": seen });
    let told = house.change("PUT", &format!("/api/v1/threads/{thread}/value"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    let both = house.one(own);
    edge.press("緩めて変える");
    edge.see("読み直す");
    assert_eq!(house.one(own), both);
    edge.press("読み直す");
    click(&mut edge, codex);
    edge.press("緩めて変える");
    closed(&mut edge);
    let left = house.one(own);
    assert!(left.contains("agy") && !left.contains("codex"), "{left}");
    assert_clean(&house, &edge);
}

/// ACZ-22：送らない場所を画面で足し、緩め、外す。重なる会話と、読めるようになるものを出してから行う
#[test]
fn acz_22_closed_places_are_managed_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let mut house = House::with(kind, &script.with(text("返答")).then("complete"), "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let work = acz_os_platform::real_place(&house.at("work")).unwrap();
    let key = acz_os_platform::workspace_path_key(&work.to_string_lossy());
    let at = work.display();
    house.sql(&format!(
        "UPDATE workspaces SET path = '{at}', path_key = '{key}'"
    ));
    std::fs::create_dir_all(work.join("sub")).unwrap();
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("設定");
    edge.see("送らない場所");
    edge.see("送らない場所は、まだありません");
    let rules = "SELECT coalesce(group_concat(ai), '') FROM path_rules";
    let box_of = |n: u32| format!("document.querySelectorAll('dialog input[type=checkbox]')[{n}]");

    edge.fill("送らない場所", &work.join("sub").to_string_lossy());
    edge.press("送らない場所を足す…");
    asked(&mut edge);
    edge.see("場所を含む");
    edge.wait("document.querySelector('dialog button.main').disabled");
    click(&mut edge, &box_of(1));
    edge.see("登録する前に読んだ分には、効きません");
    edge.miss("読めるようになります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one(rules), "");

    // 重なる会話も、同じだけ厳しくできる
    edge.press("送らない場所を足す…");
    click(&mut edge, &box_of(1));
    click(&mut edge, &box_of(2));
    edge.see("agyは、作業フォルダの中は尋ねずに読むので、止められません");
    edge.press("この会話の「送ってよい先」も、同じだけ厳しくする");
    edge.miss("この会話の「送ってよい先」も");
    let own = house.one("SELECT ai FROM threads");
    assert!(own.contains("codex") && own.contains("agy"), "{own}");
    edge.press("送らない場所にする");
    closed(&mut edge);
    edge.see("送らない先：Codex、agy");
    edge.miss("送らない場所は、まだありません");

    // 緩める前に、何が読めるようになるかを出す。開いている間に、ほかで変われば、変えない
    edge.press("直す");
    click(&mut edge, &box_of(1));
    edge.see("次の道具の呼び出しから、Codexがこの場所の中身を読めるようになります");
    edge.see("もう読んだ会話の値は、緩みません");
    house.sql(r#"UPDATE path_rules SET ai = '{"all":"deny"}'"#);
    edge.press("緩めて変える");
    edge.see("読み直す");
    assert_eq!(house.one(rules), r#"{"all":"deny"}"#);
    edge.press("読み直す");
    edge.miss("読めるようになります");
    click(&mut edge, &box_of(1));
    edge.press("緩めて変える");
    closed(&mut edge);
    let left = house.one(rules);
    // 全体の値は変えず、例外だけを変える
    assert_eq!(left, r#"{"all":"deny","except":{"codex":"allow"}}"#);

    edge.press("外す");
    asked(&mut edge);
    edge.see("Claude、agyがこの場所の中身を読めるようになります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one(rules), left);
    edge.press("外す");
    asked(&mut edge);
    edge.wait("!document.querySelector('dialog button.main').disabled");
    click(&mut edge, "document.querySelector('dialog button.main')");
    closed(&mut edge);
    edge.see("送らない場所は、まだありません");
    assert_eq!(house.one(rules), "");
    assert_clean(&house, &edge);
}

/// ACZ-27：守りの設定は、緩める向きなら、何が起きるかを出してから変える
#[test]
fn acz_27_guard_settings_are_loosened_only_after_a_look() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let mut house = House::with(kind, &script.with(text("返答")).then("complete"), "");
    house.web = Some(web);
    house.env.push(("PROBE_API_KEY".into(), "架空の値".into()));
    let _live = house.start();
    let _yard = Yard(&house);
    house.sql("INSERT INTO tool_classes VALUES ('mail/send', 'external', 'x')");
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("設定");
    edge.see("別の端末からは届きません");
    edge.miss("端末を足す");
    let saved = |key: &str| {
        house.one(&format!(
            "SELECT coalesce(max(value), '') FROM settings WHERE key = '{key}'"
        ))
    };
    let mode = |edge: &mut Edge, to: &str| {
        edge.wait(&format!(
            "(() => {{ const at = document.querySelector('[aria-label=\"承認モード\"]');
             if (!at) return false; at.value = '{to}';
             at.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }})()"
        ));
    };

    // 確認が減る向きは、窓で確かめる。増える向きは、すぐ変える
    edge.see("承認モード");
    mode(&mut edge, "full_access");
    asked(&mut edge);
    edge.see("尋ねる操作が減ります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(saved("approval_mode"), "");
    // 変えた後の読み直しが遅くても、続けて変えたときに、自分の変更を「ほかで変わった」にしない
    edge.eval(
        "const now = window.fetch; window.fetch = (to, how) => String(to).endsWith('/api/v1/state')
         ? new Promise(done => setTimeout(done, 1500)).then(() => now(to, how)) : now(to, how)",
    );
    mode(&mut edge, "full_access");
    edge.press("このモードにする");
    closed(&mut edge);
    assert_eq!(saved("approval_mode"), r#""full_access""#);
    mode(&mut edge, "request_review");
    edge.wait("document.querySelector('[aria-label=\"承認モード\"]').value === 'request_review'");
    edge.wait("!document.querySelector('dialog[open]')");
    house.until(
        "SELECT value FROM settings WHERE key = 'approval_mode'",
        r#""request_review""#,
    );

    let class = "SELECT class FROM tool_classes";
    edge.see("mail の send");
    edge.press("読むだけにする…");
    asked(&mut edge);
    edge.see("この道具が外へ送らないことは、ACZには確かめられない");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one(class), "external");
    edge.press("読むだけにする…");
    edge.press("読むだけにする");
    closed(&mut edge);
    assert_eq!(house.one(class), "read");
    edge.press("外へ書く・課金があるにする");
    house.until(class, "external");

    let words = "SELECT count(*) FROM scan_words";
    edge.fill("足す語（1行に1つ）", "架空の語");
    edge.press("語を足す");
    edge.see("••••");
    edge.miss("架空の語");
    assert_eq!(house.one(words), "1");
    edge.press("消す…");
    asked(&mut edge);
    edge.see("見つけなくなります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one(words), "1");
    edge.press("消す…");
    edge.press("この語を消す");
    closed(&mut edge);
    house.until(words, "0");

    let addresses =
        "SELECT coalesce(group_concat(value), '') FROM settings WHERE key LIKE '%address%'";
    edge.fill("メールアドレス", "Dev@Example.test");
    edge.press("メールアドレスを足す…");
    asked(&mut edge);
    edge.see("このアドレスを理由に止めなくなります");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(house.one(addresses), "");
    edge.press("メールアドレスを足す…");
    edge.press("このアドレスを許す");
    closed(&mut edge);
    edge.see("dev@example.test");
    edge.press("消す");
    edge.miss("dev@example.test");

    let key = "document.querySelector('[aria-label=\"PROBE_API_KEY\"] button')";
    click(&mut edge, "document.querySelector('.page details summary')");
    click(&mut edge, key);
    asked(&mut edge);
    edge.see("名前が鍵らしいので、渡していなかったものです");
    edge.press("やめる");
    closed(&mut edge);
    assert_eq!(saved("pass_names"), "");
    click(&mut edge, key);
    edge.press("この名前を渡す");
    closed(&mut edge);
    edge.see("PROBE_API_KEY（足して渡している）");
    assert!(saved("pass_names").contains("PROBE_API_KEY"));
    edge.press("渡すのをやめる");
    edge.miss("足して渡している）");

    edge.press("今すぐ控えを取る");
    edge.miss("まだない");
    edge.see("最後に作れた時刻");
    assert_clean(&house, &edge);
}

/// 落としたファイルは、上げて札になり、送ると、画像が画面に出る。上げないものは、わけを出す
/// ACZ-27：役割と共通の指示を画面で直す。できることを増やす前に、増えるものを出す。前に見た中身のままでは、直さない
#[test]
fn acz_27_roles_and_shared_instructions_are_changed_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let mut house = House::with(kind, &script.with(text("返答")).then("complete"), "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let used = house.get(&house.thread(""))["profile"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/api/v1/profiles/{used}");
    let name = house.get(&path)["name"].as_str().unwrap().to_string();
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("設定");

    // 権限と鍵を増やさない直しは、そのまま保存する
    let open = |edge: &mut Edge, group: &str, button: &str| {
        let group = format!("document.querySelector('[role=group][aria-label=\"{group}\"]')");
        let found = format!(
            "[...({group}?.querySelectorAll('button') ?? [])].find(one => one.textContent === '{button}')"
        );
        click(edge, &found);
    };
    open(&mut edge, &name, "直す…");
    edge.fill("役割の指示", "架空の指示");
    edge.see("この役割を使っている会話 1件");
    edge.press("役割を保存する");
    closed(&mut edge);
    assert_eq!(house.get(&path)["instructions"], "架空の指示");

    // 増やすものは、一つずつ出す。やめれば、何も変えない
    open(&mut edge, &name, "直す…");
    let start = "[...document.querySelectorAll('dialog fieldset')].find(one => one.innerText.includes('起動できる相手'))";
    click(
        &mut edge,
        &format!("({start})?.querySelectorAll('input')[2]"),
    );
    edge.fill("渡す鍵の名前", "PROBE_API_KEY");
    let web_box = "[...document.querySelectorAll('dialog label')].find(one => one.textContent.startsWith('使える'))?.querySelector('input')";
    click(&mut edge, web_box);
    let before = house.get(&path);
    edge.press("役割を保存する");
    edge.see("起動：同じ作業場所");
    edge.see("環境変数「PROBE_API_KEY」の値を読める");
    edge.see("Webを検索できる");
    let confirm = "[...document.querySelectorAll('dialog')].at(-1)";
    click(
        &mut edge,
        &format!(
            "[...{confirm}.querySelectorAll('button')].find(one => one.textContent === 'やめる')"
        ),
    );
    edge.miss("環境変数「PROBE_API_KEY」の値を読める");
    assert_eq!(house.get(&path), before);
    edge.press("役割を保存する");
    edge.press("足して保存する");
    closed(&mut edge);
    let after = house.get(&path);
    assert_eq!(
        (&after["run"]["env"], &after["run"]["web_search"]),
        (&json!(["PROBE_API_KEY"]), &json!(true))
    );
    assert!(
        after["permissions"]["start"]
            .as_array()
            .unwrap()
            .contains(&json!("same_workspace")),
        "{after}"
    );

    // 開いている間に、ほかで直した
    open(&mut edge, &name, "直す…");
    edge.fill("役割の指示", "画面の指示");
    let told = house.change("PATCH", &path, &json!({ "operation": new_operation(), "rev": after["rev"], "generation": house.get("/api/v1/state")["generation"], "instructions": "ほかの指示" }));
    assert_eq!(told.status, 200, "{told:?}");
    edge.press("役割を保存する");
    edge.wait("document.querySelector('dialog .said')");
    assert_eq!(house.get(&path)["instructions"], "ほかの指示");
    edge.press("やめる");
    closed(&mut edge);

    // 代わりの候補を足すのは、上限のときの先を増やすので、確かめる。並べ替えと消すのは、そのまま保存する
    let others = || house.get(&path)["run"]["others"].clone();
    let one = |provider: &str, model: Option<&str>| json!({ "provider": provider, "model": model, "effort": null });
    open(&mut edge, &name, "直す…");
    edge.press("候補を足す");
    edge.fill("候補1のプロバイダ", "codex");
    edge.fill("候補1のモデル", "架空のモデル");
    edge.press("候補を足す");
    edge.fill("候補2のプロバイダ", "claude");
    edge.see("「送ってよい先」で送れないものがある会話は、替わりません");
    edge.press("役割を保存する");
    edge.see("上限のとき、Codex（架空のモデル）に替えられる");
    edge.see("上限のとき、Claudeに替えられる");
    assert_eq!(others(), json!([]));
    edge.press("足して保存する");
    closed(&mut edge);
    let (first, second) = (one("codex", Some("架空のモデル")), one("claude", None));
    assert_eq!(others(), json!([first, second]));
    open(&mut edge, &name, "直す…");
    open(&mut edge, "候補1", "下へ");
    edge.press("役割を保存する");
    closed(&mut edge);
    assert_eq!(others(), json!([second, first]));
    open(&mut edge, &name, "直す…");
    open(&mut edge, "候補1", "消す");
    edge.press("役割を保存する");
    closed(&mut edge);
    assert_eq!(others(), json!([first]));

    // 足して、片付ける。片付ける前に、戻せないことと、使っている会話を出す
    edge.press("役割を足す…");
    edge.fill("役割の名前", "試しの役");
    edge.press("役割を保存する");
    closed(&mut edge);
    open(&mut edge, "試しの役", "片付ける…");
    edge.see("元に戻す操作は、ありません");
    edge.see("使っている会話 0件");
    edge.press("この役割を片付ける");
    closed(&mut edge);
    edge.wait("!document.querySelector('[role=group][aria-label=\"試しの役\"]')");

    let shared = || house.get("/api/v1/instructions")["instructions"][0]["text"].clone();
    open(&mut edge, "全体の指示", "指示を直す…");
    edge.fill("指示の文", "架空の共通の指示");
    edge.press("指示を保存する");
    closed(&mut edge);
    edge.see("全体：書いてある");
    assert_eq!(shared(), "架空の共通の指示");
    open(&mut edge, "全体の指示", "指示を直す…");
    edge.fill("指示の文", "画面の文");
    let row = house.get("/api/v1/instructions")["instructions"][0].clone();
    let told = house.change("PUT", "/api/v1/instructions", &json!({ "operation": new_operation(), "seen": row["seen"], "generation": house.get("/api/v1/state")["generation"], "text": "ほかの文" }));
    assert_eq!(told.status, 200, "{told:?}");
    edge.press("指示を保存する");
    edge.wait("document.querySelector('dialog .said')");
    assert_eq!(shared(), "ほかの文");
    edge.press("やめる");
    closed(&mut edge);

    click(
        &mut edge,
        "[...document.querySelectorAll('summary')].find(one => one.textContent.startsWith('守ることの分量'))",
    );
    edge.see("渡す分量");
    assert_clean(&house, &edge);
}

/// ACZ-53、ACZ-54：別の端末を番号で足し、外す。外した端末は、開き方の画面になる
#[test]
fn acz_53_a_device_is_added_and_removed_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let remote = "[remote]\nport = REMOTE_PORT\norigin = 'https://zeus.example.test:8443'\n\
                  allowed_logins = ['dev@example.test']\n";
    let mut house = House::with(kind, &kind.begin(Script::new()).then("complete"), remote);
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("設定");
    let mut phone = Edge::open();
    phone.width(390);
    phone.go(&format!("http://127.0.0.1:{}/", house.port()));
    phone.see("8桁の番号でも開けます");

    let shown = "document.querySelector('[aria-label=\"足すための番号\"] .number')?.textContent";
    let number = |edge: &mut Edge| {
        edge.press("端末を足す");
        edge.see("https://zeus.example.test:8443");
        edge.wait(shown);
        edge.eval(shown).as_str().unwrap().to_string()
    };
    let remove = |edge: &mut Edge, group: &str| {
        let group = format!("document.querySelector('[role=group][aria-label=\"{group}\"]')");
        click(edge, &format!("{group}?.querySelector('button')"));
        asked(edge);
    };
    let first = number(&mut edge);
    phone.fill("番号", &first);
    phone.press("番号で開く");
    phone.see("題のない会話");
    edge.see("が加わりました");
    edge.miss(&first);
    let count = "SELECT count(*) FROM browsers";
    assert_eq!(house.one(count), "3");

    // 外した端末は、すぐ使えない
    let other = "SELECT name FROM browsers ORDER BY added_at DESC LIMIT 1";
    let other = house.one(other);
    remove(&mut edge, &other);
    edge.see("開いている画面も切れ");
    edge.miss("この画面も使えなくなります");
    edge.press("このブラウザを外す");
    closed(&mut edge);
    phone.see("このブラウザの鍵がありません");
    assert_eq!(house.one(count), "2");

    // 間違いが重なると、番号を出した画面に出る
    let second = number(&mut edge);
    let wrong = if second == "00000000" {
        "00000001"
    } else {
        "00000000"
    };
    phone.fill("番号", wrong);
    for _ in 0..5 {
        phone.press("番号で開く");
    }
    phone.see("番号が違うか、もう使えない");
    edge.see("間違いが5回あったので、使えなくしました");
    assert_clean(&house, &edge);

    // 自分を外す前に、開き直し方を出す
    remove(&mut edge, "このブラウザ");
    edge.see("この画面も使えなくなります");
    edge.see("acz open");
    edge.press("このブラウザを外す");
    edge.see("このブラウザの鍵がありません");
    assert_eq!(house.one(count), "1");
}

#[test]
fn a_file_is_attached_sent_and_shown() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind
        .begin(Script::new().with(launch(1)))
        .with(text("見ました"))
        .then("complete");
    let mut house = House::with(kind, &script, "");
    house.web = Some(web);
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    enter(&house, &mut edge);
    edge.press("会話");
    edge.press("題のない会話");
    edge.see("ファイルを添える");
    // 1点の画像と、空のファイルを、入力欄に落とす
    edge.eval(
        "(() => { const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
           const files = new DataTransfer();
           files.items.add(new File([Uint8Array.from(atob(png), (c) => c.charCodeAt(0))], 'pic.png'));
           files.items.add(new File([], 'empty.txt'));
           document.querySelector('footer.compose').dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: files })); })()",
    );
    edge.see("empty.txtは添えなかった：空のファイルは添えられない");
    edge.see("pic.png");
    edge.miss("上げている");
    say(&mut edge, "この画像");
    edge.see("見ました");
    edge.wait("document.querySelectorAll('.chips li').length === 0");
    // 鍵を付けて取った中身が、画面の決まりに止められずに、絵になる
    edge.wait(
        "[...document.querySelectorAll('.attached img')].some((one) => one.complete && one.naturalWidth > 0)",
    );
    house.settle();
    assert_clean(&house, &edge);
}

/// 作業場所：フォルダから選んで登録、worktreeを作る、差分、片付ける、一覧のファイルからの初めの登録
#[test]
fn acz_56_workspaces_are_managed_on_the_screen() {
    let Some(web) = web() else { return };
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let mut house = House::with(kind, &script.with(text("返答")).then("complete"), "");
    house.web = Some(web);
    git(&house.at("home"), &["clone", "-q", "../work", "copy"]);
    std::fs::create_dir(house.at("home/plain")).unwrap();
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("作業場所");

    let press_in = |edge: &mut Edge, group: &str, button: &str| {
        let group = format!("document.querySelector('[role=group][aria-label=\"{group}\"]')");
        click(
            edge,
            &format!(
                "[...({group}?.querySelectorAll('button') ?? [])].find(one => one.textContent === '{button}')"
            ),
        );
    };

    // フォルダの名前だけの一覧から選ぶ
    edge.press("フォルダから選ぶ…");
    edge.press("home");
    // 窓のボタンで、登録の欄が送られないように、窓は欄の外に置く
    edge.wait("document.querySelector('dialog[open]') && !document.querySelector('form dialog')");
    edge.press("copy");
    edge.press("このフォルダにする");
    closed(&mut edge);
    edge.press("作業場所を登録する");
    edge.see("公開の区分：決まっていない");

    // 今のコミットとの違い
    std::fs::write(house.at("work/a.txt"), "一つ目\n二つ目\n").unwrap();
    press_in(&mut edge, "作業場所 仕事", "差分を見る");
    edge.see("a.txt　変更");
    click(
        &mut edge,
        "[...document.querySelectorAll('summary')].find(one => one.textContent.startsWith('a.txt'))",
    );
    edge.see("+二つ目");

    // worktreeを作って、片付ける。フォルダは残る
    press_in(&mut edge, "作業場所 copy", "worktreeを作る…");
    asked(&mut edge);
    edge.fill("worktreeの名前", "ui-1");
    edge.press("作る");
    closed(&mut edge);
    edge.see("worktreeを作りました");
    let tree = house.at("home/copy-worktrees/ui-1");
    assert!(tree.join("a.txt").is_file());
    press_in(&mut edge, "作業場所 仕事", "片付ける…");
    edge.see("使っている会話 1件");
    edge.press("やめる");
    closed(&mut edge);
    press_in(&mut edge, "作業場所 ui-1", "片付ける…");
    edge.see("フォルダとブランチは消しません");
    asked(&mut edge);
    edge.press("片付ける");
    closed(&mut edge);
    edge.wait("!document.querySelector('[role=group][aria-label=\"作業場所 ui-1\"]')");
    assert!(tree.join("a.txt").is_file());

    // 一覧のファイル。知らない項目があれば、読み込まない
    click(
        &mut edge,
        "[...document.querySelectorAll('summary')].find(one => one.textContent.startsWith('一覧のファイル'))",
    );
    let give = |edge: &mut Edge, list: serde_json::Value| {
        let script = format!(
            "(() => {{ const input = document.querySelector('[aria-label=一覧のファイル]');
                const given = new DataTransfer(); given.items.add(new File([{}], 'list.json'));
                input.files = given.files; input.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }})()",
            json!(list.to_string())
        );
        edge.wait(&script);
    };
    give(
        &mut edge,
        json!({ "repositories": [{ "path": "a", "audiance": "private" }] }),
    );
    edge.see("読み込まない：1件目に、知らない項目がある：audiance");

    let at = |name: &str| house.at(name).to_string_lossy().replace('\\', "/");
    give(
        &mut edge,
        json!({ "repositories": [
            { "path": at("home/copy"), "audience": "private", "push_policy": "listed", "push_refs": ["refs/heads/main"] },
            { "path": "relative" },
            { "path": at("home/plain"), "name": "素のフォルダ" },
        ] }),
    );
    edge.see("緩める：公開の区分が「決まっていない」から「非公開」になる");
    edge.see("登録しない：作業場所は、絶対の場所で書く");
    let count = house.one("SELECT count(*) FROM workspaces");
    edge.press("確かめて登録する（2件）");
    edge.see("登録してあるリポジトリを緩めるもの 1件");
    asked(&mut edge);
    assert_eq!(
        house.one("SELECT count(*) FROM workspaces"),
        count,
        "確かめる前"
    );
    edge.press("登録する");
    closed(&mut edge);
    edge.see("登録しました。済んだもの 2件");
    let listed = house.get("/api/v1/workspaces");
    let names: Vec<_> = listed["workspaces"].as_array().unwrap().iter().collect();
    assert!(
        names.iter().any(|one| one["name"] == "素のフォルダ"),
        "{names:?}"
    );
    let copy = names.iter().find(|one| one["name"] == "copy").unwrap();
    assert_eq!(
        (&copy["audience"], &copy["push_policy"]),
        (&json!("private"), &json!("listed")),
        "{copy}"
    );

    // 調べた後で設定が変わったら、見せていない緩め方をしないように、止まる
    give(
        &mut edge,
        json!({ "repositories": [
            { "path": at("home/copy"), "push_policy": "confirm" },
            { "path": at("home/plain") },
        ] }),
    );
    edge.see("pushの方針が「決めたブランチとタグだけ」から");
    let now = || {
        let all = house.get("/api/v1/repositories");
        let mut found = all["repositories"].as_array().unwrap().iter();
        found
            .find(|one| one["id"] == copy["repository"])
            .unwrap()
            .clone()
    };
    let before = now();
    let body = json!({ "operation": new_operation(), "push_policy": "deny",
        "generation": house.get("/api/v1/state")["generation"],
        "seen": { "audience": before["audience"], "push_policy": before["push_policy"], "push_refs": before["push_refs"] } });
    let path = format!("/api/v1/repositories/{}", before["id"].as_str().unwrap());
    let told = house.change("PATCH", &path, &body);
    assert_eq!(told.status, 200, "{told:?}");
    edge.press("確かめて登録する（2件）");
    asked(&mut edge);
    edge.press("登録する");
    closed(&mut edge);
    edge.see("途中で止まりました。済んだもの 0件");
    edge.see("調べた後で、このリポジトリの設定が変わった");
    edge.see("残ったもの 1件");
    assert_eq!(now()["push_policy"], "deny");

    edge.width(390);
    edge.see("一覧のファイルから");
    assert_clean(&house, &edge);
}

/// ACZ-9：消す前に、失うものと残るものを見せ、調べられないものは承知を求める。巻き戻しは残るものを示し、保管は担当を尋ねる
#[test]
fn acz_9_what_stays_is_shown_before_a_talk_is_rewound_archived_or_erased() {
    let Some(web) = web() else { return };
    let row = |number: u32, title: &str, copied: u32| json!({ "ref": format!("wmh:question/000000000000000000000000{number}"), "role": "source", "title": title, "state": "open", "excerpt_bytes": copied });
    let ended = outside::data(
        json!({ "items": [{ "ref": format!("{}@1", common::wmh::LEAD), "state": "retired", "version": 1, "rev": 4, "made": false, "title": "題" }] }),
    );
    let wmh = |rows: &[serde_json::Value]| json!({ "links": outside::data(json!({ "items": rows })), "actor edit": ended.clone() });
    let kbp = |rows: &[serde_json::Value]| json!({ "links": outside::data(json!({ "results": [{ "items": rows }] })) });
    let busy = json!({ "links": outside::refuse("busy") });
    let kind = Kind::Claude;
    let turn = |script, reply| kind.begin(script).with(text(reply)).then("complete");
    let script = turn(turn(Script::new(), "一つ目"), "二つ目");
    let first = row(71, "並べ方", 0);
    let mut house = outside::house_with(&script, &wmh(std::slice::from_ref(&first)), &busy);
    house.web = Some(web);
    // 裏の取り込みも `links` を呼ぶと、下の「何回目に失敗するか」がずれる。自動処理の担当を外して、呼ばせない
    house.sql("DELETE FROM settings WHERE key = 'automation_actor'");
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("題のない会話");
    for (words, reply) in [("一番", "一つ目"), ("二番", "二つ目")] {
        say(&mut edge, words);
        edge.see(reply);
        house.settle();
    }

    // 取り消す番号から後で書いたもの。取得できないものを、ないとしない
    edge.press("1番をくわしく");
    edge.press("この番より後を巻き戻す…");
    asked(&mut edge);
    edge.see("WMHに書いたもの 1件：「並べ方」");
    edge.see("KBPに書いたものは取得できない（架空のわけ）");
    edge.see("巻き戻しても、WMHとKBPに書いたものは残ります");
    edge.press("やめる");
    closed(&mut edge);
    let looked = outside::sent(&house, "wmh", "links");
    let after = looked
        .iter()
        .any(|(words, _)| words[1].contains("#turn=2-"));
    assert!(after, "{looked:?}");

    // 担当を「活動の終わり」にするかは、初めは「残す」
    house.sql(&format!(
        "INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{}', 'x' FROM threads",
        common::wmh::LEAD
    ));
    let radio = |on: usize| {
        format!("document.querySelectorAll('dialog input[type=radio]')[{on}]?.checked === true")
    };
    edge.press("この会話を保管する…");
    asked(&mut edge);
    edge.wait(&radio(0));
    edge.see("残す");
    click(
        &mut edge,
        "document.querySelectorAll('dialog input[type=radio]')[1]",
    );
    edge.see("終わりにした担当は、ACZからは、もう選べません");
    edge.press("保管する（担当を終わりにする）");
    closed(&mut edge);
    edge.see("保管した会話です。");
    house.until("SELECT count(*) FROM outbox WHERE state = 'pending'", "0");
    assert_eq!(outside::sent(&house, "wmh", "actor edit").len(), 1);

    // 消す窓。調べられない製品があるうちは、承知の印がないと押せない
    let left = "SELECT count(*) FROM threads WHERE deleted_at IS NULL";
    let off = "document.querySelector('dialog button.danger')?.disabled === true";
    let on = "document.querySelector('dialog button.danger')?.disabled === false";
    let tick = "document.querySelector('dialog input[type=checkbox]')";
    edge.press("この会話を消す…");
    asked(&mut edge);
    edge.see("元に戻せません");
    edge.see("失うもの");
    edge.see("消しても残るもの");
    edge.see(&house.one("SELECT path FROM workspaces"));
    edge.see("会話を消しても変わらない");
    edge.see("WMHに書いたもの 1件：「並べ方」");
    edge.see("KBPを調べないまま消す");
    edge.wait(off);
    click(&mut edge, tick);
    edge.wait(on);
    // 見た後に増えていれば、消さずに読み直す。印は外れる
    let both = [first, row(72, "後から", 0)];
    outside::set(&house, &wmh(&both), &busy);
    edge.press("会話を消す");
    edge.see("見た後に増えたので、読み直しました");
    edge.see("WMHに書いたもの 2件：「並べ方」、「後から」");
    edge.wait(off);
    assert_eq!(house.one(left), "1");
    // 調べられるようになれば、抜粋が残ることを出し、承知は要らない
    outside::set(&house, &wmh(&both), &kbp(&[row(73, "撮影日の読み方", 33)]));
    edge.press("読み直す");
    edge.see("写した抜粋がKBPに残る：「撮影日の読み方」");
    edge.miss("調べないまま消す");
    edge.wait(on);
    // 押すときにだけ調べられなければ、読み直して読めても、わけを出して、承知を求める
    let read = kbp(&[row(73, "撮影日の読み方", 33)]);
    let asked_kbp = outside::sent(&house, "kbp", "links").len();
    let mut answers = vec![read["links"].clone(); asked_kbp];
    let failed = busy["links"].clone();
    answers.extend([failed.clone(), read["links"].clone(), failed]);
    outside::set(&house, &wmh(&both), &json!({ "links": answers }));
    edge.press("会話を消す");
    edge.see("KBPを調べないまま消す");
    edge.see("わけ：架空のわけ");
    edge.wait(off);
    assert_eq!(house.one(left), "1");
    edge.width(390);
    edge.wait("document.querySelector('dialog[open]')?.checkVisibility()");
    edge.width(1280);
    click(&mut edge, tick);
    edge.wait(on);
    edge.press("会話を消す");
    closed(&mut edge);
    edge.miss("保管した会話です。");
    edge.miss("題のない会話");
    assert_eq!(house.one(left), "0");
    let told = "SELECT count(*) FROM notifications WHERE kind = 'erased_unchecked'";
    assert_eq!(house.one(told), "1");
    assert_clean(&house, &edge);
}

/// 画面の中、覚えている値、URL、題の、どこにも文字列がない
#[track_caller]
fn gone(edge: &mut Edge, word: &str) {
    let script = format!(
        "(() => {{ const fields = [...document.querySelectorAll('input, textarea')].map((one) => one.value);
        return [document.documentElement.outerHTML, ...fields, JSON.stringify(localStorage), JSON.stringify(sessionStorage),
            location.href, document.title, JSON.stringify(history.state)].every((one) => !String(one).includes({})); }})()",
        json!(word)
    );
    edge.wait(&script);
}

/// 秘密の消去が長いときは、今の製品を始めてからの時間と、どこまで待つかを出す
#[test]
fn a_long_erasure_tells_how_long_it_has_been() {
    let Some(web) = web() else { return };
    let told = |found: &[&str]| {
        let found: Vec<Value> = found
            .iter()
            .map(|one| json!({ "ref": one, "field": "body", "count": 1 }))
            .collect();
        outside::data(json!({ "found": found, "erased": false, "pending": false,
            "backups_erased": 0, "outside": [], "remaining": [] }))
    };
    let wmh = json!({ "redact --dry-run": told(&[]) });
    let entry = "kbp:entry/00000000000000000000000072";
    let kbp = json!({ "redact --dry-run": told(&[entry]), "redact": { "hang": true } });
    let script = Kind::Claude
        .begin(Script::new())
        .with(text("返答"))
        .then("complete");
    let mut house = outside::house_with(&script, &wmh, &kbp);
    house.web = Some(web);
    house.sql("DELETE FROM settings WHERE key = 'automation_actor'");
    let _live = house.start();
    let _yard = Yard(&house);
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("設定");
    edge.press("秘密を消す…");
    asked(&mut edge);
    edge.fill("消す文字列", "long-word-88");
    edge.press("探す");
    edge.see("KBP：1件");
    edge.fill("わけ", "会話に貼った");
    edge.press("消す");
    edge.see("返事は最長60分待つ");
    // 読み直しがなくても、数え続ける
    edge.wait(
        "/始めてから([2-9]|[1-5][0-9])秒/.test(document.querySelector('dialog[open]').innerText)",
    );
}

#[test]
fn acz_46_a_word_is_erased_on_the_screen_and_is_left_nowhere() {
    let Some(web) = web() else { return };
    const WORD: &str = "hidden-word-77";
    const DOC: &str = "wmh:doc/00000000000000000000000071@1";
    const ENTRY: &str = "kbp:entry/00000000000000000000000072";
    let told = |found: Option<&str>, pending: bool| {
        let found = found.map(|one| json!({ "ref": one, "field": "body", "count": 1 }));
        let outside = json!([
            { "kind": "original", "place": DOC, "at": null },
            { "kind": "backup_copy", "place": "架空の保存場所", "at": null },
        ]);
        let remaining = if pending {
            json!(["使用中の控え"])
        } else {
            json!([])
        };
        outside::data(
            json!({ "found": found.into_iter().collect::<Vec<_>>(), "erased": false,
            "pending": pending, "backups_erased": 0, "outside": outside, "remaining": remaining }),
        )
    };
    let none = json!({ "redact --dry-run": told(None, false) });
    let unread = json!({ "redact --dry-run": outside::refuse("busy") });
    let kbp =
        json!({ "redact --dry-run": told(Some(ENTRY), false), "redact": told(Some(ENTRY), true) });
    let kind = Kind::Claude;
    let script = kind
        .begin(Script::new())
        .with(text(&format!("鍵は {WORD} です")))
        .then("complete");
    let mut house = outside::house_with(&script, &unread, &kbp);
    house.web = Some(web);
    house.sql("DELETE FROM settings WHERE key = 'automation_actor'");
    let _live = house.start();
    let _yard = Yard(&house);
    house.say("一番");
    house.until(STATES, "completed");
    let url = format!(
        "http://127.0.0.1:{}{}?operation={}&name=plan.png",
        house.port(),
        house.thread("attachments"),
        new_operation()
    );
    let put = ureq::post(&url).set("Authorization", &outside::bearer(&house));
    put.send_bytes(b"\x89PNG\r\n\x1a\n\0\0").unwrap();
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("設定");
    edge.press("秘密を消す…");
    asked(&mut edge);
    let word = "document.querySelector('dialog [aria-label=\"消す文字列\"]')";
    let off = "document.querySelector('dialog button.danger')?.disabled === true";
    let on = "document.querySelector('dialog button.danger')?.disabled === false";
    // 初めは伏せ、ブラウザに覚えさせず、綴りを調べさせない
    edge.wait(&format!(
        "getComputedStyle({word}).webkitTextSecurity === 'disc' && {word}.autocomplete === 'off' && {word}.spellcheck === false"
    ));
    edge.fill("消す文字列", WORD);
    edge.press("探す");
    edge.see("WMH：取得できない");
    edge.see("KBP：1件");
    edge.see("ACZ：1件");
    edge.see("の1番・発言 1件");
    edge.see("終わりまで調べられていない製品があるので、ほかにもあるかもしれません");
    edge.miss("ほかにはありません");
    // 製品の件数を足さない。後ろの画面には、ほかの数（渡していない環境変数など）がある
    edge.wait("!document.querySelector('dialog[open]').innerText.includes('2件')");
    edge.see("一緒に消えるもの");
    edge.see("写した元");
    edge.see("消えずに残るもの");
    edge.see("架空の保存場所");
    edge.see("発行した側で無効にしてください");
    edge.see("文章ではない添付");
    edge.see("plan.png");
    edge.fill("わけ", WORD);
    edge.wait(off);
    let unread_tick = "[...document.querySelectorAll('dialog label')].find((one) => one.textContent.includes('WMHは調べられないので'))?.querySelector('input')";
    click(&mut edge, unread_tick);
    edge.wait(on);
    edge.press("消す");
    edge.see("わけに、消す文字列か、その一部が入っている");
    edge.width(390);
    edge.wait("document.querySelector('dialog[open]')?.checkVisibility()");
    edge.width(1280);
    // 閉じた後には、どこにもない
    edge.press("やめる");
    closed(&mut edge);
    gone(&mut edge, WORD);
    edge.press("秘密を消す…");
    asked(&mut edge);
    edge.wait(&format!("{word}.value === ''"));

    // 3製品とも読めて、消す。終わりにもう一度見たときには、WMHには残っていない
    let asked_wmh = outside::sent(&house, "wmh", "redact").len();
    let mut dry = vec![told(Some(DOC), false); asked_wmh + 3];
    dry.push(told(None, false));
    let mut erased = told(Some(DOC), false);
    erased["wait_ms"] = json!(6000);
    outside::set(
        &house,
        &json!({ "redact --dry-run": dry, "redact": erased }),
        &kbp,
    );
    edge.fill("消す文字列", WORD);
    edge.press("探す");
    edge.see("WMH：1件");
    edge.see("3製品の中には、ここに出ているほかにはありません");
    edge.fill("わけ", "会話に貼った");
    edge.press("消す");
    edge.see("会話から消えるのは最後です。この窓を閉じても、続きます");
    edge.see("WMH：消しています");
    // 消し始めた後にも、どこにもない
    gone(&mut edge, WORD);
    edge.press("閉じる");
    closed(&mut edge);
    // 進みを見ている窓は、終わっても、入力の形に戻らない
    edge.press("様子を見る");
    edge.see("消しています。");
    edge.see("済んでいない製品があります");
    edge.miss("消す文字列");
    edge.press("閉じる");
    closed(&mut edge);
    edge.see("終わっていない消去");
    edge.see("KBP：終わっていません");
    edge.see("使用中の控え");
    edge.see("WMH：消しました");
    edge.see("ACZ：消しました");

    // 知らせから開き、文字列を入れ直して、初めの件数と比べてから続ける
    edge.press("知らせ");
    edge.press("消去の続きを開く…");
    asked(&mut edge);
    edge.see("の続きです");
    let asked_kbp = outside::sent(&house, "kbp", "redact").len();
    let mut dry = vec![told(Some(ENTRY), false); asked_kbp + 3];
    dry.push(told(None, false));
    let kbp = json!({ "redact --dry-run": dry, "redact": told(Some(ENTRY), false) });
    outside::set(&house, &none, &kbp);
    edge.fill("消す文字列", WORD);
    edge.press("探す");
    edge.see("初めに見せた件数：1件");
    edge.see("済んでいるので、消さない");
    edge.press("続きを消す");
    edge.see("消し終えました");
    gone(&mut edge, WORD);
    edge.press("閉じる");
    closed(&mut edge);
    edge.press("設定");
    edge.see("秘密を消す…");
    edge.miss("終わっていない消去");

    // 終わらない消去は、何が残るかを見て、知ったうえで閉じる
    let wmh = json!({ "redact --dry-run": told(None, false), "redact": told(None, false) });
    let kbp =
        json!({ "redact --dry-run": told(Some(ENTRY), false), "redact": told(Some(ENTRY), true) });
    outside::set(&house, &wmh, &kbp);
    edge.press("秘密を消す…");
    asked(&mut edge);
    edge.fill("消す文字列", WORD);
    edge.press("探す");
    edge.see("KBP：1件");
    edge.fill("わけ", "会話に貼った");
    edge.press("消す");
    edge.see("済んでいない製品があります");
    edge.press("閉じる");
    closed(&mut edge);
    edge.press("一覧から閉じる…");
    asked(&mut edge);
    edge.see("残っているかもしれないことを知って、閉じます");
    edge.see("使用中の控え");
    edge.miss("消し終えました");
    edge.press("やめる");
    closed(&mut edge);
    edge.see("終わっていない消去");
    edge.press("一覧から閉じる…");
    asked(&mut edge);
    edge.press("残っていると知って閉じる");
    closed(&mut edge);
    edge.miss("終わっていない消去");

    // 続きで、初めはあった製品に見つからなければ、そう出して送らない。消えていると分かるなら、そこから閉じる
    let kept =
        json!({ "redact --dry-run": told(Some(DOC), false), "redact": outside::refuse("busy") });
    let done = json!({ "redact --dry-run": told(None, false), "redact": told(None, false) });
    outside::set(&house, &kept, &done);
    edge.press("秘密を消す…");
    asked(&mut edge);
    edge.fill("消す文字列", WORD);
    edge.press("探す");
    edge.see("WMH：1件");
    edge.fill("わけ", "会話に貼った");
    edge.press("消す");
    edge.see("済んでいない製品があります");
    edge.press("閉じる");
    closed(&mut edge);
    outside::set(&house, &none, &none);
    edge.press("続きを消す…");
    asked(&mut edge);
    edge.fill("消す文字列", "wrong-word-55");
    edge.press("探す");
    edge.see("WMHでは、初めは1件あったが、この文字列では見つからない。違う文字列かもしれない。");
    edge.wait(off);
    click(
        &mut edge,
        "[...document.querySelectorAll('dialog[open] button')].find((one) => one.textContent === '一覧から閉じる…')",
    );
    edge.see("残っているかもしれないことを知って、閉じます");
    edge.press("残っていると知って閉じる");
    edge.see("閉じた消去です");
    edge.press("閉じる");
    closed(&mut edge);
    edge.miss("終わっていない消去");

    // 見つからないときは、打ち間違いかもしれないことを一緒に出し、押せない
    outside::set(&house, &none, &none);
    edge.press("秘密を消す…");
    asked(&mut edge);
    edge.fill("消す文字列", "no-such-word-55");
    edge.press("探す");
    edge.see("3製品の中には、ありません。打ち間違いかもしれない");
    edge.see("消すものがありません");
    edge.fill("わけ", "会話に貼った");
    edge.wait(off);
    // 短い文字列は、消える件数を入れるまで押せない。消すと変わる守りは、分けて出す
    let guard = json!({ "operation": new_operation(), "words": [{ "kind": "personal", "word": "架空です" }] });
    let added = house.change("POST", "/api/v1/scan-words", &guard);
    assert_eq!(added.status, 200, "{added:?}");
    edge.fill("消す文字列", "です");
    edge.press("探す");
    edge.see("関係のない文章も消えます");
    edge.see("消すと変わる守り");
    edge.see("検査で探す語がなくなる（守りが緩む）");
    let count = edge.eval("document.querySelector('dialog').innerText.match(/ACZ：(\\d+)件/)[1]");
    let count = count.as_str().unwrap().to_owned();
    edge.fill("わけ", "会話に貼った");
    edge.wait(off);
    edge.fill("ACZで消える件数", "99");
    edge.wait(off);
    edge.fill("ACZで消える件数", &count);
    edge.wait(on);
    edge.press("やめる");
    closed(&mut edge);
    let out = edge.called.iter().find(|to| to.contains(WORD));
    assert_eq!(out, None);
    assert_clean(&house, &edge);
}

/// 「仕事」：一覧を続きまで読み、詳細で受入の条件、報告、つながり、任せているものを読む。読めないものを、ないと見せない
#[test]
fn the_work_is_read_on_the_screen_and_what_cannot_be_read_is_not_shown_as_none() {
    let Some(web) = web() else { return };
    const GOAL: &str = "wmh:goal/00000000000000000000000071";
    const TASK: &str = "wmh:task/00000000000000000000000072";
    const NEXT: &str = "wmh:task/00000000000000000000000073";
    const REPORT: &str = "wmh:report/00000000000000000000000074";
    const DOC: &str = "wmh:doc/00000000000000000000000075@2";
    const AT: &str = "2030-04-01T10:00:00.000Z";
    let item = |reference: &str, title: &str, state: &str, detail: Value| {
        json!({ "ref": reference, "status": "ok", "title": title, "summary": null, "state": state, "rev": 3, "version": 1,
            "updated_at": AT, "ai": { "all": "allow", "except": {} }, "external": "none", "detail": detail })
    };
    let shows = |one: Value| outside::data(json!({ "items": [one] }));
    let task = item(
        TASK,
        "架空の作業を読む",
        "in_review",
        json!({ "purpose": "架空の目的", "assignee": LEAD, "goals": [GOAL], "report_in_review": REPORT,
            "conditions": [{ "id": "01", "text": "架空の条件が満ちる" }],
            "inputs": [{ "ref": DOC, "title": MARKUP, "state": "current", "changed": true }] }),
    );
    let report = item(
        REPORT,
        "架空の報告",
        "pending",
        json!({ "result": "succeeded", "body": MARKUP, "checked": "見た所", "unchecked": "見ていない所",
            "checks": [{ "condition": "01", "result": "unmet", "how": "数えた" }] }),
    );
    let goal = item(
        GOAL,
        "架空の目標",
        "active",
        json!({ "outcome": "架空の状態", "criteria": [{ "id": "02", "text": "架空の達成の条件", "result": "unknown", "note": null, "assessed_by": null, "evidence": [] }] }),
    );
    let paged = |items: Value, limited: u64, next: Value| json!({ "data": { "items": items, "restricted": [] }, "more": { "limited": limited, "withheld": null, "next": next } });
    let named = |reference: &str, title: &str| json!({ "ref": reference, "status": "ok", "title": title, "state": "active" });
    let grant = json!({ "id": "00000000000000000000000076", "target": TASK, "right": "accept", "to": LEAD, "from": USER,
        "may_delegate": false, "effective": true, "at": AT, "proxy": null, "on_behalf_of": null });
    let mut wmh = json!({
        "list task": paged(json!([item(TASK, "架空の作業を読む", "in_review", json!({}))]), 1, json!("page-2")),
        "list task --after page-2": paged(json!((0..40).map(|number| {
            let mut one = item(NEXT, &format!("架空の次の作業{number:02}"), "ready", json!({}));
            one["ref"] = json!(format!("wmh:task/{:026}", 100 + number));
            one
        }).collect::<Vec<_>>()), 0, Value::Null),
        "list goal": paged(json!([item(GOAL, "架空の目標", "active", json!({}))]), 0, Value::Null),
        "list question": paged(json!([]), 0, Value::Null),
        format!("show {TASK}"): shows(task),
        format!("show {REPORT}"): shows(report),
        format!("show {GOAL}"): shows(goal),
        "resolve": outside::data(json!({ "items": [named(GOAL, "架空の目標"), named(LEAD, "架空のリード"), named(TASK, "架空の作業を読む")] })),
        "grant list": outside::data(json!({ "grants": [grant] })),
    });
    wmh["resolve"]["wait_ms"] = json!(2000);
    let mut house = outside::house(&wmh, &json!({}));
    house.web = Some(web);
    house.sql("DELETE FROM settings WHERE key = 'automation_actor'");
    let _live = house.start();
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    edge.press("仕事");
    edge.see("架空の作業を読む");
    edge.press("もっと読む");
    edge.see("架空の次の作業");
    edge.press("架空の作業を読む");
    edge.see("結果を受け入れる、差し戻す。");
    let unnamed = "document.body.innerText.includes('名前を取得できない')";
    assert_eq!(edge.eval(unnamed), json!(false), "{}", edge.shown());
    for words in [
        "架空の条件が満ちる",
        "受入を待っている報告：架空の報告（成功）",
        "確かめていないこと",
        "満たしていない",
        "架空のリード",
        "結果を受け入れる、差し戻す。",
        "さらには任せられない",
        "新しい版がある",
        MARKUP,
    ] {
        edge.see(words);
    }
    edge.wait("!document.querySelector('.jobs img, .jobs b b')");
    edge.wait("[...document.querySelectorAll('.given li > b')].some(one => one.innerText === '架空のリード')");
    // 一覧の下の方から開いても、詳細は画面の中に出る
    let inside = "(() => { const at = document.querySelector('.jobs-detail h2')?.getBoundingClientRect(); return !!at && at.top >= 0 && at.bottom <= innerHeight })()";
    edge.press("一覧へ戻る");
    edge.see("架空の次の作業39");
    edge.eval("document.querySelector('main').scrollTop = 100000");
    edge.press("架空の作業を読む");
    edge.see("架空の条件が満ちる");
    edge.wait(inside);
    // 狭い画面では、頭から出し、戻ると一覧の元の位置
    edge.press("一覧へ戻る");
    edge.width(390);
    edge.eval("document.querySelector('main').scrollTop = 300");
    edge.press("架空の作業を読む");
    edge.see("架空の条件が満ちる");
    edge.wait(inside);
    edge.press("一覧へ戻る");
    edge.wait("document.querySelector('main').scrollTop === 300");
    edge.width(1280);
    edge.press("架空の作業を読む");
    edge.press("架空の目標");
    edge.see("架空の達成の条件");
    edge.see("まだ評価していない");
    edge.press("一つ前へ");
    edge.see("架空の条件が満ちる");
    edge.press("任せたもの");
    edge.see("結果を受け入れる、差し戻す。");
    assert_eq!(edge.eval(unnamed), json!(false), "{}", edge.shown());
    edge.wait(
        "[...document.querySelectorAll('.jobs h3')].some(one => one.innerText === '架空のリード')",
    );
    edge.press("問い");
    edge.see("当てはまる問いはありません。");

    // 問いの選択肢は、説明も出す
    const QUESTION: &str = "wmh:question/00000000000000000000000077";
    let asked = json!({ "kind": "decide", "text": "どちらにするか", "recommended": 1,
        "options": [{ "no": 1, "label": "甲の案", "text": "甲にするとどうなるかの説明" }] });
    wmh["list question"] = paged(
        json!([item(QUESTION, "架空の問いを読む", "open", json!({}))]),
        0,
        Value::Null,
    );
    wmh[format!("show {QUESTION}")] = shows(item(QUESTION, "架空の問いを読む", "open", asked));
    outside::set(&house, &wmh, &json!({}));
    edge.press("目標");
    edge.press("問い");
    edge.press("架空の問いを読む");
    edge.see("甲の案（推奨）");
    edge.see("甲にするとどうなるかの説明");

    // 「担当と依頼」から、「任せたもの」を開く
    edge.press("担当と依頼");
    edge.press("担当に任せたものを見る");
    edge.wait("[...document.querySelectorAll('[aria-label=種類] button')].some(one => one.innerText === '任せたもの' && one.ariaPressed === 'true')");
    edge.wait(
        "[...document.querySelectorAll('.jobs h3')].some(one => one.innerText === '架空のリード')",
    );

    // ほかで変わっても合図はないので、いつ読んだかを出し、「一覧を読み直す」と、戻ったときに読み直す
    let first = wmh["list task"].clone();
    let listed = |title: &str| {
        paged(
            json!([item(TASK, title, "in_review", json!({}))]),
            0,
            Value::Null,
        )
    };
    edge.press("作業");
    edge.see("に読んだ一覧");
    wmh["list task"] = listed("ほかで直された作業");
    outside::set(&house, &wmh, &json!({}));
    edge.press("一覧を読み直す");
    edge.see("ほかで直された作業");
    wmh["list task"] = listed("戻る前に直された作業");
    outside::set(&house, &wmh, &json!({}));
    // 短く離れて戻る。長く離れたときは、画面の全体がつなぎ直すので、この読み直しを確かめられない
    edge.eval(
        "for (const hidden of [true, false]) { Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden }); document.dispatchEvent(new Event('visibilitychange')); } delete document.hidden",
    );
    edge.see("戻る前に直された作業");
    wmh["list task"] = first;
    outside::set(&house, &wmh, &json!({}));
    edge.press("一覧を読み直す");
    edge.see("架空の作業を読む");

    // 任せているものが読めないときに、「任せていない」と見せない
    wmh["grant list"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    edge.press("作業");
    edge.press("架空の作業を読む");
    edge.see("任せているものを取得できない");
    edge.miss("任せたものはありません");
    edge.press("任せたもの");
    edge.see("任せているものを取得できない");
    edge.miss("任せているものはありません");
    wmh["list task"] = outside::refuse("busy");
    wmh["resolve"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    edge.press("作業");
    edge.see("一覧を取得できない");
    edge.miss("当てはまる作業はありません");
    edge.press("目標");
    edge.press("架空の目標");
    edge.see("任せているものを取得できない");
    assert_clean(&house, &edge);
}

/// 「仕事」の目標の条件を評価する。根拠は受け入れた報告から選べて、前の評価を出し、見た版のまま送る
#[test]
fn the_work_goal_is_assessed_on_the_screen() {
    let Some(web) = web() else { return };
    const GOAL: &str = "wmh:goal/00000000000000000000000071";
    const CHILD: &str = "wmh:goal/00000000000000000000000078";
    const TASK: &str = "wmh:task/00000000000000000000000072";
    const REPORT: &str = "wmh:report/00000000000000000000000074";
    const OLD: &str = "wmh:report/00000000000000000000000079";
    const AT: &str = "2030-04-01T10:00:00.000Z";
    let item = |reference: &str, title: &str, state: &str, detail: Value| {
        json!({ "ref": reference, "status": "ok", "title": title, "summary": null, "state": state, "rev": 3, "version": 1,
            "updated_at": AT, "ai": { "all": "allow", "except": {} }, "external": "none", "detail": detail })
    };
    let shows = |one: Value| outside::data(json!({ "items": [one] }));
    let listed = |items: Value| json!({ "data": { "items": items, "restricted": [] }, "more": { "limited": 0, "withheld": null, "next": null } });
    let named = |reference: &str, title: &str| json!({ "ref": reference, "status": "ok", "title": title, "state": "active" });
    let goal = item(
        GOAL,
        "架空の評価する目標",
        "active",
        json!({ "criteria": [
            { "id": "01", "text": "架空の条件一", "requires": [], "result": "met", "evidence": [OLD], "note": "前に書いたメモ", "assessed_by": USER },
            { "id": "02", "text": "架空の条件二", "requires": [], "result": "unknown", "evidence": [], "note": null, "assessed_by": null },
            { "id": "03", "text": "架空の条件三", "requires": [CHILD], "result": "unknown", "evidence": [], "note": null, "assessed_by": null },
        ] }),
    );
    let done = item(TASK, "架空の根拠の作業", "done", json!({}));
    let accepted = item(
        TASK,
        "架空の根拠の作業",
        "done",
        json!({ "acceptance": { "report": REPORT, "task_version": 1 } }),
    );
    let report = item(
        REPORT,
        "架空の根拠の報告",
        "recorded",
        json!({ "body": "架空の報告の本文" }),
    );
    let mut wmh = json!({
        "list goal": listed(json!([item(GOAL, "架空の評価する目標", "active", json!({}))])),
        "list task": listed(json!([done])),
        "list actor": listed(json!([])),
        format!("show {GOAL}"): shows(goal),
        format!("show {TASK}"): shows(accepted),
        format!("show {REPORT}"): shows(report),
        format!("show {OLD}"): shows(item(OLD, "架空の前の根拠の報告", "recorded", json!({}))),
        format!("show {CHILD}"): shows(item(CHILD, "架空の子の目標", "active", json!({}))),
        "resolve": outside::data(json!({ "items": [named(USER, "架空の利用者"), named(CHILD, "架空の子の目標")] })),
        "grant list": outside::data(json!({ "grants": [] })),
        "goal assess": shows(json!({ "ref": GOAL, "state": "active", "rev": 4 })),
    });
    let mut house = outside::house(&wmh, &json!({}));
    house.web = Some(web);
    house.sql("DELETE FROM settings WHERE key = 'automation_actor'");
    let _live = house.start();
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    let sent = || outside::sent(&house, "wmh", "goal assess");
    let off =
        "document.querySelector('form[aria-label=条件を評価する] button.main')?.disabled === true";
    let on =
        "document.querySelector('form[aria-label=条件を評価する] button.main')?.disabled === false";
    let evidence = "document.querySelector('[aria-label=\"根拠の参照（1行に一つ）\"]')?.value";
    let tick = "document.querySelector('form[aria-label=条件を評価する] input[type=checkbox]')";
    edge.press("仕事");
    edge.press("目標");
    edge.press("架空の評価する目標");

    // 評価を選ぶまで送れない。「満たした」には根拠が要る。根拠は、受け入れた報告から選べる
    edge.press("条件を評価する…");
    edge.fill("条件", "02");
    edge.see("まだ評価していない条件");
    edge.wait(off);
    edge.fill("評価", "met");
    edge.see("「満たした」には、根拠が要る。");
    edge.wait(off);
    edge.see("「架空の根拠の作業」の受け入れた報告");
    // 中身を見るだけでは、送らない
    edge.wait(&format!("{tick} && ({tick}.click(), true)"));
    edge.wait(&format!("{evidence} === '{REPORT}'"));
    edge.wait(on);
    edge.press(&format!("{REPORT} の中身を見る"));
    edge.see("架空の報告の本文");
    edge.press("閉じる");
    edge.wait("!document.querySelector('dialog[open]')");
    assert!(sent().is_empty());
    edge.fill("メモ（なくてもよい）", "架空のメモ");
    edge.press("評価を記録する");
    edge.see("条件を評価する：行われた");
    let (words, input) = sent().pop().unwrap();
    assert!(words.iter().any(|word| word == GOAL), "{words:?}");
    let at = words.iter().position(|word| word == "--expect").unwrap();
    assert_eq!(words[at + 1], "3");
    assert_eq!(
        input,
        json!({ "criterion": "02", "result": "met", "evidence": [REPORT], "note": "架空のメモ" })
    );

    // 子の目標がある条件は、根拠を省ける
    edge.press("条件を評価する…");
    edge.fill("条件", "03");
    edge.see("架空の子の目標");
    edge.fill("評価", "met");
    edge.wait(on);

    // 前の評価を出し、前の根拠とメモは欄に残す
    edge.fill("条件", "01");
    edge.see("前の評価（架空の利用者）");
    edge.see("前に書いたメモ");
    edge.see("架空の前の根拠の報告");
    edge.wait(&format!("{evidence} === '{OLD}'"));
    edge.wait(off);
    edge.fill("評価", "unmet");
    edge.press("評価を記録する");
    edge.see("条件を評価する：行われた");
    edge.wait("!document.querySelector('form[aria-label=条件を評価する]')");
    assert_eq!(
        sent().pop().unwrap().1,
        json!({ "criterion": "01", "result": "unmet", "evidence": [OLD], "note": "前に書いたメモ" })
    );

    // 作業が読めないときに、「ない」と見せない
    wmh["list task"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    edge.press("条件を評価する…");
    edge.fill("条件", "02");
    edge.see("作業の一覧を取得できない");
    edge.miss("この目標には、終わった作業がない");
    assert_clean(&house, &edge);
}

/// 「仕事」から変える。直した項目だけを、見た版のまま送る。中止、任せる、緩めるは、先に確かめる。変わったら読み直してもらう
#[test]
fn the_work_is_changed_on_the_screen_only_as_it_was_seen() {
    let Some(web) = web() else { return };
    const TASK: &str = "wmh:task/00000000000000000000000072";
    const OTHER: &str = "wmh:task/00000000000000000000000073";
    const RUN: &str = "wmh:run/00000000000000000000000074";
    const GRANT: &str = "00000000000000000000000076";
    const AUTOMATIC: &str = "wmh:actor/00000000000000000000000009";
    let task = |rev: u64| {
        json!({ "ref": TASK, "status": "ok", "title": "架空の作業を変える", "summary": "元の要点", "state": "in_progress", "rev": rev, "version": 1,
            "updated_at": "2030-04-01T10:00:00.000Z", "ai": { "all": "allow", "except": { "codex": "deny", "future_ai": "deny" } }, "external": "none",
            "detail": { "purpose": "元の目的", "assignee": AUTOMATIC, "conditions": [{ "id": "01", "text": "元の条件" }], "runs": [RUN] } })
    };
    let run =
        json!({ "ref": RUN, "status": "ok", "title": "架空の実行", "state": "running", "rev": 2 });
    let shows = |one: Value| outside::data(json!({ "items": [one] }));
    let done = shows(json!({ "ref": TASK, "state": "in_progress", "rev": 4 }));
    let grant = json!({ "id": GRANT, "target": TASK, "right": "manage", "to": LEAD, "from": USER,
        "may_delegate": false, "effective": true, "at": "2030-04-01T10:00:00.000Z" });
    let named = |reference: &str, title: &str| json!({ "ref": reference, "status": "ok", "title": title, "state": "active" });
    let actor = |reference: &str, title: &str, kind: &str| {
        let mut one = named(reference, title);
        one["actor_kind"] = json!(kind);
        one
    };
    let actors = [
        actor(LEAD, "架空のリード", "agent"),
        actor(AUTOMATIC, "ACZの自動処理", "automation"),
    ];
    let mut wmh = json!({
        "list task": { "data": { "items": [task(3)], "restricted": [] }, "more": { "limited": 0, "withheld": null, "next": null } },
        "list goal": { "data": { "items": [], "restricted": [] }, "more": { "limited": 0, "withheld": null, "next": null } },
        "list actor": { "data": { "items": actors, "restricted": [] }, "more": { "limited": 0, "withheld": null, "next": null } },
        format!("show {TASK}"): shows(task(3)),
        format!("show {OTHER}"): shows(json!({ "ref": OTHER, "status": "ok", "title": "別の作業", "state": "ready", "rev": 1, "updated_at": "2030-04-01T10:00:00.000Z" })),
        format!("show {RUN}"): shows(run),
        "resolve": outside::data(json!({ "items": [named(LEAD, "架空のリード"), named(RUN, "架空の実行")] })),
        "grant list": outside::data(json!({ "grants": [grant] })),
        "task add": shows(json!({ "ref": OTHER, "state": "draft", "rev": 1 })),
        "task edit": done, "task cancel": done, "task ready": done, "run settle": done,
        "grant give --dry-run": shows(json!({ "ref": TASK })), "grant give": done, "grant revoke": done,
        "visibility --dry-run": shows(json!({ "ref": TASK })), "visibility": done,
    });
    let mut house = outside::house(&wmh, &json!({}));
    house.web = Some(web);
    house.sql("DELETE FROM settings WHERE key = 'automation_actor'");
    let _live = house.start();
    let mut edge = Edge::open();
    edge.width(1280);
    enter(&house, &mut edge);
    // 見るだけの呼び出しを除いた、送った中身
    let made = |operation: &str| {
        let all = outside::sent(&house, "wmh", operation).into_iter();
        all.filter(|(words, _)| !words.iter().any(|word| word == "--dry-run"))
            .collect::<Vec<_>>()
    };
    let focused = "document.activeElement?.textContent";
    // 欄が隠れていて、ボタンが1つもない間は、当てはまらないことにする
    let all_ops = |is: &str| {
        format!(
            "(all => all.length > 0 && all.every(one => {is}))([...document.querySelectorAll('[aria-label=操作] button')])"
        )
    };
    // 担当の一覧が届く前に選んでも、何も選ばれない
    let offered = format!("document.querySelector('[aria-label=相手] option[value=\"{LEAD}\"]')");

    // 選ぶ欄の中身。先頭は、選んでいないこと
    let options = |label: &str| {
        format!(
            "[...document.querySelector('[aria-label={label}]').options].slice(1).map(one => one.value + ' ' + one.textContent).join()"
        )
    };
    let only_the_lead = json!(format!("{LEAD} 架空のリード"));

    edge.press("仕事");
    edge.press("作業を起票する…");
    edge.wait(&format!(
        "document.querySelector('[aria-label=担当] option[value=\"{LEAD}\"]')"
    ));
    // 自動処理の担当は、頼んでも誰も作業しないので、選べない
    assert_eq!(edge.eval(&options("担当")), only_the_lead);
    edge.fill("題", "架空の新しい作業");
    edge.fill("受入の条件（1行に一つ）", "一つ目\n\n二つ目");
    // 混んだPCでは、10秒で終わらず、結果待ちになることがある。そのときは、後で行われても、作ったものは開かない
    edge.eval(
        "window.waited = false; new MutationObserver(() => { window.waited ||= document.body.innerText.includes('結果を待っている'); })
            .observe(document.body, { childList: true, subtree: true, characterData: true })",
    );
    edge.press("作業を起票する");
    edge.see("作業を起票する：行われた");
    if edge.eval("window.waited") == json!(false) {
        edge.see("別の作業");
    }
    assert_eq!(
        made("task add")[0].1,
        json!({ "title": "架空の新しい作業", "conditions": ["一つ目", "二つ目"] })
    );

    // 起票の結果を待たされ、後で行われたら、欄を閉じる
    wmh["task add"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    let form = "document.querySelector('form[aria-label=作業を起票する]')";
    edge.press("作業を起票する…");
    edge.fill("題", "架空の待たされる作業");
    edge.press("作業を起票する");
    // 画面の要求が、結果待ちで返ってから
    edge.wait("!!document.querySelector('.jobs-list [role=status]')");
    let added = shows(json!({ "ref": OTHER, "state": "draft", "rev": 1 }));
    wmh["task add"] = added.clone();
    outside::set(&house, &wmh, &json!({}));
    edge.wait(&format!("!{form}"));
    edge.see("作業を起票する：行われた");

    // 待っている間は、別の種類を見て戻っても、もう一度は送れない
    wmh["task add"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    edge.press("作業を起票する…");
    edge.fill("題", "架空の待たされる作業");
    edge.press("作業を起票する");
    edge.see("結果が分かるまで、次の起票は送れない");
    edge.press("目標");
    edge.press("作業");
    edge.press("作業を起票する…");
    edge.fill("題", "架空のもう一つの作業");
    assert_eq!(
        edge.eval(&format!("{form}.querySelector('button.main').disabled")),
        json!(true)
    );
    wmh["task add"] = added;
    outside::set(&house, &wmh, &json!({}));
    edge.miss("次の起票は送れない");
    edge.press("作業を起票する…");

    // 返事を待つ間に別のものを開いたら、作ったものへ引き戻さない
    let mut slow = shows(json!({ "ref": OTHER, "state": "draft", "rev": 1 }));
    slow["wait_ms"] = json!(5_000);
    wmh["task add"] = slow;
    outside::set(&house, &wmh, &json!({}));
    edge.press("作業を起票する…");
    edge.fill("題", "架空の遅い作業");
    edge.press("作業を起票する");
    edge.press("架空の作業を変える");
    edge.see("作業を起票する：行われた");
    edge.wait("!!document.querySelector('.jobs-detail h2')");
    assert_eq!(
        edge.eval("document.querySelector('.jobs-detail h2')?.textContent"),
        json!("架空の作業を変える")
    );

    edge.press("架空の作業を変える");
    edge.see("元の目的");
    edge.press("直す…");
    // 今の担当が自動処理なら、外れて見えないように出し、ほかを選んだ後で戻せる
    let both = json!(format!(
        "{AUTOMATIC} 今の担当：ACZの自動処理,{LEAD} 架空のリード"
    ));
    let chosen = "document.querySelector('[aria-label=担当]').value";
    edge.wait(&format!("{}.includes('架空のリード')", options("担当")));
    assert_eq!(edge.eval(&options("担当")), both);
    assert_eq!(edge.eval(chosen), json!(AUTOMATIC));
    edge.fill("担当", LEAD);
    assert_eq!(edge.eval(&options("担当")), both);
    edge.fill("担当", AUTOMATIC);
    edge.fill("目的", "新しい目的");
    // 読み直している間は、次の欄を開けない。開けると、後から閉じたり、古い版で開いたりする
    let mut slow = shows(task(3));
    slow["wait_ms"] = json!(3000);
    wmh[format!("show {TASK}")] = slow;
    wmh["task edit"]["warnings"] = json!([{ "code": "left", "message": "架空の注意" }]);
    outside::set(&house, &wmh, &json!({}));
    edge.press("直す");
    edge.see("直す：行われた");
    edge.see("架空の注意");
    edge.wait(&all_ops("one.disabled"));
    wmh[format!("show {TASK}")] = shows(task(3));
    outside::set(&house, &wmh, &json!({}));
    assert_eq!(made("task edit")[0].1, json!({ "purpose": "新しい目的" }));
    assert_eq!(
        made("task edit")[0].0[..4],
        ["task", "edit", TASK, "--expect"]
    );

    // 中止は、確かめてから。初めの焦点は「やめる」
    edge.press("中止する…");
    edge.fill("わけ", "架空のわけ");
    edge.press("内容を確かめる…");
    edge.wait("document.querySelector('dialog[open]')");
    assert_eq!(edge.eval(focused), json!("やめる"));
    edge.press("やめる");
    edge.wait("!document.querySelector('dialog[open]')");
    assert!(made("task cancel").is_empty());

    // 任せる前に、もう任せてあるものを出し、残りだけを送る
    edge.press("任せる…");
    edge.wait(&offered);
    assert_eq!(edge.eval(&options("相手")), only_the_lead);
    edge.fill("相手", LEAD);
    edge.press("進め方と受入を任せる");
    // 3つ目は「直す、中止する」。もう任せてある
    edge.eval(
        "document.querySelectorAll('form[aria-label=任せる] input[type=checkbox]')[2].click()",
    );
    edge.press("内容を確かめる…");
    edge.see("もう任せてあるもの");
    assert_eq!(edge.eval(focused), json!("やめる"));
    assert!(made("grant give").is_empty());
    // 対象を読み直すまで、取り消しも押せない。任せているものが先に読めても、前の版では送らせない
    let mut slow = shows(task(3));
    slow["wait_ms"] = json!(3000);
    wmh[format!("show {TASK}")] = slow;
    outside::set(&house, &wmh, &json!({}));
    edge.press("任せる");
    let revokes = |is: &str| {
        format!(
            "(all => all.length > 0 && all.every(one => {is}))([...document.querySelectorAll('.given button')])"
        )
    };
    edge.wait(&revokes("one.disabled"));
    edge.see("任せる：行われた");
    edge.wait(&revokes("!one.disabled"));
    edge.wait(&all_ops("!one.disabled"));
    wmh[format!("show {TASK}")] = shows(task(3));
    outside::set(&house, &wmh, &json!({}));
    // 2つ目は、1つ目の返事の版で送る
    let (at, given): (Vec<_>, Vec<_>) = made("grant give")
        .into_iter()
        .map(|(words, input)| {
            let at = words.iter().position(|word| word == "--expect").unwrap();
            (words[at + 1].clone(), input)
        })
        .unzip();
    assert_eq!(at, ["3", "4"]);
    let to = |right: &str| json!({ "right": right, "to": LEAD });
    assert_eq!(given, [to("plan"), to("accept")]);

    edge.press("取り消す…");
    edge.see("は、次ができなくなります");
    assert_eq!(edge.eval(focused), json!("やめる"));
    // 取り消すと対象の版が上がる。読み直すまで、次の欄を開けない
    let mut slow = shows(task(3));
    slow["wait_ms"] = json!(3000);
    wmh[format!("show {TASK}")] = slow;
    outside::set(&house, &wmh, &json!({}));
    edge.press("取り消す");
    edge.wait("!document.querySelector('dialog[open]')");
    edge.see("取り消す：行われた");
    edge.wait(&all_ops("one.disabled"));
    wmh[format!("show {TASK}")] = shows(task(3));
    outside::set(&house, &wmh, &json!({}));
    assert_eq!(made("grant revoke").len(), 1);

    // 緩める前に、一緒に変わる記録を出す
    edge.press("公開範囲…");
    edge.see("future_ai：送らない（この画面の知らないAIなので、ここでは変えられない）");
    edge.wait("(() => { const box = [...document.querySelectorAll('form[aria-label=公開範囲] label')].find(one => one.innerText.startsWith('Codex'))?.querySelector('input'); if (!box) return false; if (!box.checked) box.click(); return box.checked })()");
    edge.press("公開範囲を変える");
    edge.see("新しく送れるようになる先：Codex");
    assert_eq!(edge.eval(focused), json!("やめる"));
    assert!(made("visibility").is_empty());
    edge.press("緩める");
    edge.see("公開範囲を変える：行われた");
    assert_eq!(made("visibility").len(), 1);
    // 画面の知らないAIの指定は、そのまま送る
    assert_eq!(
        made("visibility")[0].1["ai"]["except"],
        json!({ "future_ai": "deny" })
    );

    edge.press("不明にする…");
    edge.fill("わけ", "動いていない");
    edge.press("不明にする");
    edge.see("試行を「不明」にする：行われた");
    assert_eq!(
        made("run settle")[0].1,
        json!({ "to": "unknown", "reason": "動いていない" })
    );

    // 開いた後に変わったら、送らせない。書いた文は残る
    edge.press("直す…");
    edge.fill("範囲", "書きかけの範囲");

    // 一度読めた後で読み直せなくても、欄と書いた文は残す
    wmh[format!("show {TASK}")] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    let again = json!({ "operation": new_operation(), "what": "task.ready", "ref": OTHER, "expect": 1, "position": "試験:1", "input": {} });
    assert_eq!(
        house.change("POST", "/api/v1/decisions", &again).status,
        200
    );
    edge.see("中身を取得できない");
    edge.wait("document.querySelector('[aria-label=範囲]')?.value === '書きかけの範囲'");

    wmh[format!("show {TASK}")] = shows(task(5));
    outside::set(&house, &wmh, &json!({}));
    let other = json!({ "operation": new_operation(), "what": "task.ready", "ref": OTHER, "expect": 1, "position": "試験:1", "input": {} });
    assert_eq!(
        house.change("POST", "/api/v1/decisions", &other).status,
        200
    );
    edge.see("開いた後に、変わった。");
    edge.wait("!document.querySelector('form[aria-label=直す]')");
    edge.press("読み直す");
    edge.see("前に読んだ内容を見て書いた文が残っている");
    edge.wait("document.querySelector('[aria-label=範囲]').value === '書きかけの範囲'");
    wmh["task edit"] = outside::refuse("conflict");
    outside::set(&house, &wmh, &json!({}));
    edge.press("直す");
    edge.see("見た後に変わっていたので、行われなかった");
    // 版が同じでも（相手が控えから戻ったなど）、読み直すまで送らせない。書いた文は残る
    edge.see("開いた後に、変わった。");
    edge.wait("!document.querySelector('form[aria-label=直す]')");
    edge.press("読み直す");
    edge.wait("document.querySelector('[aria-label=範囲]')?.value === '書きかけの範囲'");

    // 確かめられなければ、緩めも任せもしない
    wmh["grant give --dry-run"] = outside::refuse("busy");
    wmh["visibility --dry-run"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    edge.press("任せる…");
    // 前の操作の結果は、別の欄に持ち越さない
    edge.miss("見た後に変わっていたので");
    edge.wait(&offered);
    edge.fill("相手", LEAD);
    edge.press("進め方を任せる");
    edge.press("内容を確かめる…");
    edge.see("確かめられないので、行わない");
    edge.miss("もう任せてあるもの");

    // 二つ任せる途中で結果を待たされたら、残りは送らず、そう言う。後で分かった結果も出す
    wmh["grant give --dry-run"] = shows(json!({ "ref": TASK }));
    wmh["grant give"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    let before = made("grant give").len();
    edge.press("進め方と受入を任せる");
    edge.press("内容を確かめる…");
    edge.see("もう任せてあるもの");
    edge.press("任せる");
    edge.see("結果が分かるまで、次の操作は出さない");
    edge.see("残りの1件は、送っていない");
    wmh["grant give"] = done.clone();
    outside::set(&house, &wmh, &json!({}));
    edge.see("任せる：行われた");
    edge.see("残りの1件は、送っていない");
    // 送り直しは、1件目だけ
    let again = made("grant give").split_off(before);
    assert!(
        again.iter().all(|one| one.1["right"] == json!("plan")),
        "{again:?}"
    );

    // 控えから戻って消えた判断が残る対象には、次の操作を出さない
    let trigger = || {
        let body = json!({ "operation": new_operation(), "what": "task.ready", "ref": OTHER, "expect": 1, "position": "試験:1", "input": {} });
        assert_eq!(house.change("POST", "/api/v1/decisions", &body).status, 200);
    };
    let none = "!document.querySelector('[aria-label=操作]') && !document.body.innerText.includes('取り消す…')";
    house.sql("UPDATE outbox SET state = 'missing' WHERE state = 'done' AND input ->> '$.what' = 'task.edit'");
    trigger();
    edge.see("控えから戻った判断が、まだ残っている");
    edge.wait(none);
    house.sql("UPDATE outbox SET state = 'done' WHERE state = 'missing'");
    trigger();
    edge.wait("!!document.querySelector('[aria-label=操作]')");

    // 結果が分からない間は、次の操作を出さない
    wmh["task edit"] = outside::refuse("busy");
    outside::set(&house, &wmh, &json!({}));
    edge.press("直す…");
    edge.fill("目的", "結果の分からない目的");
    edge.press("直す");
    edge.see("結果が分かるまで、次の操作は出さない");
    edge.wait("!document.querySelector('[aria-label=操作]') && !document.body.innerText.includes('取り消す…')");
    // 待たされた後も、残りを勝手に送っていない
    let accepts = made("grant give")
        .into_iter()
        .filter(|one| one.1["right"] == json!("accept"));
    assert_eq!(accepts.count(), 1);
    // 後で競合と分かれば、読み直してもらう
    wmh["task edit"] = outside::refuse("conflict");
    outside::set(&house, &wmh, &json!({}));
    edge.see("開いた後に、変わった。");
    edge.press("読み直す");
    edge.wait("document.querySelector('[aria-label=目的]')?.value === '結果の分からない目的'");
    assert_clean(&house, &edge);
}
