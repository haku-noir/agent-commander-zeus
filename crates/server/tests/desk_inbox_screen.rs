//! 「あなたの番」のWMHとKBPの分を、画面で通す。本物のサーバーと画面に、偽の `wmh`、`kbp` をつなぐ。

mod common;
// 画面を操る部品のうち、ここで使わないものがある
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use std::path::PathBuf;
use std::time::{Duration, Instant};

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
        "rev": 3, "title": "架空の代理の記録", "since": "2030-01-01T09:00:00.000Z",
        "from": "wmh:actor/00000000000000000000000079", "judgment": "task accept", "own_result": false,
        "source": null, "op": "00000000000000000000000078" });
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
            "reason": "架空のわけ", "changes": [{ "field": "body", "before": "前の文", "after": "後の文" },
                { "field": "ai", "before": { "all": "allow", "except": { "codex": "deny" } }, "after": { "all": "allow", "except": {} } },
                { "field": "external", "before": "none", "after": "public" }],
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

/// 問いが届いた回答の確定待ちになり、対象は新しい版に、選択肢の番号は逆になった
fn judged() -> Value {
    let mut changed = wmh(2);
    let row = &mut changed["inbox"]["data"]["items"][0];
    row["kind"] = json!("question_judge");
    row["target_changed"] = json!(true);
    changed[format!("show {Q}@1")]["data"]["items"][0]["detail"]["options"] =
        json!([{ "no": 1, "label": "下に置く" }, { "no": 2, "label": "上に置く" }]);
    changed
}

/// 出ている「答えを確定する」が押せないこと。出てすぐの間は、ほかのボタンも押せないので、それが押せるようになってから見る
#[track_caller]
fn not_sendable(edge: &mut Edge) {
    edge.wait(r#"document.querySelector('[aria-label="判断"] button')?.disabled === false"#);
    edge.wait("!document.querySelector('.judge input[type=radio]:checked')");
    let off = "[...document.querySelectorAll('.judge button')].some(one => one.textContent === '答えを確定する' && one.disabled)";
    assert_eq!(edge.eval(off), json!(true), "{}", edge.shown());
}

/// 中身を見て決める。本文は文字のまま出し、見せた版を付けて送る
#[test]
fn the_turns_of_wmh_and_kbp_are_read_and_decided_on_the_screen() {
    let Some(web) = web() else { return };
    let mut house = house(&wmh(1), &kbp());
    let (_live, mut edge) = open(&mut house, web);
    edge.see("あなたの番 4");
    assert!(!edge.shown().contains("決めることはありません"));

    edge.press("架空の問い");
    edge.see("<img src=x onerror=alert(1)>本文⟨");
    edge.see("下に置く（推奨）");
    edge.see("Codexに送らない");
    edge.press("答えを確定する…");
    // 初めは、どれも選ばれていない
    not_sendable(&mut edge);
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
    // 公開範囲は言葉で出し、緩める変更は、目立つ所に書く
    edge.see("送れる相手が増える：Codex");
    edge.see("公開が広がる（外に公開しない → 外に公開してよい）");
    edge.see("どのAIにも送ってよい");
    edge.press("採用する…");
    edge.wait("document.querySelector('.judge .warn')?.textContent.includes('送れる相手が増える')");
    edge.press("却下する…");
    edge.fill("わけ", "要らない");
    edge.press("却下する");
    edge.see("見た後に変わっていたので、行われなかった");
    edge.see("前に読んだ内容を見て書いた文が残っている");
    assert_eq!(sent(&house, "kbp", "proposal reject").len(), 1);
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// 送る位置は、開いた対象の返事のもの。見た後に相手が控えから戻っていれば、一度も送らない
#[test]
fn what_was_seen_before_a_restore_is_not_decided() {
    let Some(web) = web() else { return };
    let mut script = wmh(1);
    let mut house = house(&script, &kbp());
    let (_live, mut edge) = open(&mut house, web);
    edge.see("架空の問い");
    // 一覧を読んだ後に、位置が進む。開いた対象の返事は、新しい位置を持つ
    script["changes"] = data(json!({ "position": "開いた:2", "items": [] }));
    set(&house, &script, &kbp());
    edge.press("架空の問い");
    edge.press("答えを確定する…");
    choose(&mut edge, "下に置く");
    // 開いた後に、相手が控えから戻る。一覧の位置で送ると、気付けない
    script["changes --after 開いた:2"] = refuse("resync");
    script["changes"] = data(json!({ "position": "戻った:1", "items": [] }));
    set(&house, &script, &kbp());
    edge.press("答えを確定する");
    edge.see("見た後に、WMHが控えから戻ったので、行われなかった");
    assert!(sent(&house, "wmh", "question conclude").is_empty());
    // 読み直して、選び直せば送れる
    not_sendable(&mut edge);
    choose(&mut edge, "下に置く");
    edge.press("答えを確定する");
    edge.see("答えを確定する：行われた");
    assert_eq!(sent(&house, "wmh", "question conclude").len(), 1);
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
    edge.fill("当てはまる範囲（なくてもよい）", "今回だけ");
    // ほかで問いが変わり、ACZが変化を読むと、画面も読み直す
    let mut changed = judged();
    changed["changes"] = json!({ "data": { "position": "wmhg:2", "items": [{ "ref": format!("{Q}@1"), "type": "version",
        "actor": USER, "op": "00000000000000000000000076", "at": "x" }] }, "more": { "limited": 0, "withheld": 0, "next": "wmhg:2" } });
    set(&house, &changed, &json!({ "inbox": refuse("busy") }));
    edge.see("開いた後に、変わった");
    edge.wait("!document.querySelector('.judge')");
    // 読み直して出たボタンは、すぐには押せない
    edge.eval(
        r#"window.first = null; new MutationObserver(() => {
            const one = document.querySelector('[aria-label="判断"] button');
            if (one && window.first === null) window.first = one.disabled;
        }).observe(document.body, { subtree: true, childList: true })"#,
    );
    edge.press("読み直す");
    edge.wait("window.first !== null");
    assert_eq!(edge.eval("window.first"), json!(true));
    edge.miss("開いた後に、変わった");
    edge.see("前に読んだ内容を見て書いた文が残っている");
    // 開いた時の行ではなく、今の行の欄
    edge.see("前の版についての答えとして確定する");
    edge.wait(r#"!document.querySelector('[aria-label="判断"]').textContent.includes('先送り')"#);
    // 番号の指すものが替わったので、選び直すまで送れない
    not_sendable(&mut edge);
    choose(&mut edge, "上に置く");
    edge.press("答えを確定する");
    edge.see("答えを確定する：行われた");
    let (words, input) = &sent(&house, "wmh", "question conclude")[0];
    assert_eq!(
        (&input["choice"], &input["scope"]),
        (&json!(2), &json!("今回だけ")),
        "{input}"
    );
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

    // 画面への返事の後で競合と分かっても、読み直して、決め直せる。5回目の呼び出しは、返事を打ち切った後になる
    let end = std::time::Instant::now() + acz_fake_provider::harness::LIMIT;
    while sent(&house, "wmh", "task return").len() < 5 {
        assert!(std::time::Instant::now() < end, "{}", edge.shown());
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    changed["task return"] = refuse("conflict");
    set(&house, &changed, &json!({ "inbox": refuse("busy") }));
    edge.see("差し戻す：見た後に変わっていたので、行われなかった");
    edge.wait(r#"document.querySelector("[aria-label='架空の作業'] .opened [aria-label='判断']")"#);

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

/// 自動処理の担当がWMHからいなくなると、取得できないわけの下に、足りないものと直し方を出す
#[test]
fn a_lost_automation_is_told_with_the_way_to_fix_it() {
    let Some(web) = web() else { return };
    let people = json!([{ "ref": USER, "title": "架空の利用者", "state": "active", "actor_kind": "person" }]);
    let wmh = json!({ "actor list": inbox(people.as_array().unwrap()), "changes": refuse("not_found"),
        "inbox": inbox(&[]) });
    let theirs = json!([{ "ref": "wmh:actor/00000000000000000000000009", "actor_kind": "automation",
        "automation": true }]);
    let mut kbp = json!({ "actor list": inbox(theirs.as_array().unwrap()), "changes": refuse("unavailable"),
        "inbox": inbox(&[]), "actor automation": refuse("unsupported") });
    let mut wmh = wmh;
    wmh[format!("show {USER}")] = inbox(&[json!({ "ref": USER, "detail": { "admin": true } })]);
    let mut house = house(&wmh, &kbp);
    let (_live, mut edge) = open(&mut house, web);
    edge.see("WMHを取得できない");
    edge.see("WMHに、ACZの自動処理の担当がいません");
    edge.see("WMHで厳しくした公開範囲もKBPに伝わりません");
    // WMHの側も失われていれば、同じボタンで、WMHを先につなぎ直す。古いKBPは、新しくすれば直せると言う
    edge.press("KBPをつなぎ直す");
    edge.see("KBPを新しくすれば直せる");
    let added = sent(&house, "wmh", "actor add");
    let names: Vec<_> = added.iter().map(|one| one.1["name"].clone()).collect();
    assert_eq!(names, [json!("ACZの自動処理"), json!("KBPの自動処理")]);
    // KBPの断りは、わけと、次にすることを出す。文は、本物の `kbp` のもの
    for (code, why, seen) in [
        (
            "invalid_input",
            "渡された自動処理の担当では、WMHを読めない。活動中の、自動処理の担当を渡す",
            [
                "使えない担当なので、KBPが断った",
                "もう一度つなぎ直す。同じなら",
            ],
        ),
        (
            "not_permitted",
            "WMHの今の管理者だけができる",
            [
                "KBPが、利用者をWMHの有効な管理者と認めなかった",
                "利用者に選び直してから",
            ],
        ),
    ] {
        kbp["actor automation"] = json!({ "error": [code, why] });
        set(&house, &wmh, &kbp);
        edge.press("KBPをつなぎ直す");
        for words in seen {
            edge.see(words);
        }
    }
    // ACZで結んでいる人が管理者でなければ、KBPを呼ばずに、選び直しを求める
    let asked = sent(&house, "kbp", "actor automation").len();
    let admin = |admin: bool| inbox(&[json!({ "ref": USER, "detail": { "admin": admin } })]);
    wmh[format!("show {USER}")] = admin(false);
    set(&house, &wmh, &kbp);
    edge.press("KBPをつなぎ直す");
    edge.see("WMHの管理者ではないので、担当を付け替えられない");
    edge.see("利用者に選び直してから");
    assert_eq!(sent(&house, "kbp", "actor automation").len(), asked);
    wmh[format!("show {USER}")] = admin(true);
    let done = |made: bool| {
        inbox(&[
            json!({ "ref": "wmh:actor/00000000000000000000000009", "state": "active",
            "version": null, "rev": null, "made": made }),
        ])
    };
    kbp["actor automation"] = done(true);
    kbp["sync WMH"] = inbox(&[json!({ "name": "WMH", "result": "read" })]);
    set(&house, &wmh, &kbp);
    edge.press("KBPをつなぎ直す");
    let end = Instant::now() + LIMIT;
    while sent(&house, "kbp", "actor automation").len() == asked {
        assert!(Instant::now() < end, "{}", edge.shown());
        std::thread::sleep(Duration::from_millis(20));
    }
    let before = sent(&house, "wmh", "actor add").len();
    edge.press("WMHをつなぎ直す");
    let end = Instant::now() + LIMIT;
    while sent(&house, "wmh", "actor add").len() == before {
        assert!(Instant::now() < end, "{}", edge.shown());
        std::thread::sleep(Duration::from_millis(20));
    }
    edge.press("設定");
    edge.see("つないでいるが、読めない");
    let added = sent(&house, "wmh", "actor add");
    assert_eq!(added.len(), before + 1, "{added:?}");
    assert_eq!(added[0].1["kind"], "automation", "{added:?}");
    // 付け替えた後にWMHの報告と文書を読み直せなければ、つなぎ直せたことと、もう一度押せば続けられることを出し続ける
    kbp["sync WMH"] = inbox(&[json!({ "name": "WMH", "result": "busy" })]);
    let mut all = people.as_array().unwrap().clone();
    all.push(
        json!({ "ref": "wmh:actor/00000000000000000000000009", "title": "KBPの自動処理",
        "state": "active", "actor_kind": "automation" }),
    );
    wmh["actor list"] = inbox(&all);
    set(&house, &wmh, &kbp);
    edge.press("KBPをつなぎ直す");
    edge.see("KBPはつなぎ直せました");
    edge.see("検索に出るまで、もう少しかかります");
    // KBPの一覧が読めるようになっても、「あなたの番」に残る
    kbp["changes"] = data(json!({ "position": "kbpg:1", "items": [] }));
    set(&house, &wmh, &kbp);
    edge.press("あなたの番");
    edge.see("KBPで、決めることはありません。");
    edge.see("KBPはつなぎ直せました");
    // もう一度押すと、続きを読む。付け替え先は今と同じなので、`made` は偽
    kbp["actor automation"] = done(false);
    kbp["sync WMH"] = inbox(&[json!({ "name": "WMH", "result": "unchanged" })]);
    set(&house, &wmh, &kbp);
    edge.press("KBPをつなぎ直す");
    edge.miss("KBPはつなぎ直せました");
    assert_eq!(edge.wrong, Vec::<String>::new());
}

/// つないだ製品の実行ファイルがないときは、「このままで構いません」と言わず、何が止まるかと直し方を出す
#[test]
fn a_linked_product_without_its_program_says_what_stops() {
    let Some(web) = web() else { return };
    let mut house = house(&wmh(1), &kbp());
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let gone = house.at("nothing/wmh.exe");
    let lines = rest.lines().map(|line| match line.starts_with("wmh = ") {
        true => format!("wmh = '{}'", gone.display()),
        false => line.to_owned(),
    });
    let changed = lines.collect::<Vec<_>>().join("\n") + "\n";
    std::fs::write(house.at("conf/rest.toml"), changed).unwrap();
    let (_live, mut edge) = open(&mut house, web);
    edge.see("WMHを取得できない");
    edge.see("毎日の控えにも、WMHの分が欠けます");
    edge.press("設定");
    edge.see("つないでいるが、使えない");
    edge.see("毎日の控えにも、WMHの分が欠けます");
    edge.miss("使わないなら、このままで構いません");
    edge.press("外す…");
    assert_eq!(edge.wrong, Vec::<String>::new());
}
