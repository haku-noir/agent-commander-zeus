//! 会話の中身の元を、WMHとKBPで開き直す（9章「プロバイダを替えるとき」の1）。本物のサーバーと、偽のCLI、`wmh`、`kbp` で動かす。

mod common;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::{calls, script};
use serde_json::{Value, json};

use common::live::*;
use common::wmh::{LEAD, USER};

const AUTOMATION: &str = "wmh:actor/00000000000000000000000009";
const DOC: &str = "wmh:doc/00000000000000000000000071@2";
const OTHER: &str = "wmh:doc/00000000000000000000000072@1";
const KNOWN: &str = "kbp:knowledge/00000000000000000000000073@1";
/// 上限の後の、解除までが遠い時刻（秒）
const FAR: i64 = 4_000_000_000;

fn open() -> Value {
    json!({ "all": "allow", "except": {} })
}

fn no(provider: &str) -> Value {
    json!({ "all": "allow", "except": { provider: "deny" } })
}

fn data(data: Value) -> Value {
    json!({ "data": data })
}

fn refuse(code: &str) -> Value {
    json!({ "error": [code, "架空のわけ"] })
}

fn item(reference: &str, ai: Value) -> Value {
    json!({ "ref": reference, "status": "ok", "title": "架空の資料", "ai": ai })
}

/// 読むと、値のファイルに残る。今の値は `now`
fn says(now: Value) -> Value {
    let read =
        |reference: &str| json!({ "data": {}, "reads": [{ "ref": reference, "ai": open() }] });
    json!({ "resolve": now, format!("show {DOC}"): read(DOC), format!("show {OTHER}"): read(OTHER), "open": read(KNOWN) })
}

fn now(items: &[Value]) -> Value {
    says(data(json!({ "items": items })))
}

/// エージェントが呼ぶ。偽物は、`wmh` という名前では置いていない
fn run(argv: &[&str]) -> Value {
    let program = binary(&format!("fake-{}", argv[0]));
    let argv: Vec<&str> = [program.as_str()]
        .iter()
        .chain(&argv[1..])
        .copied()
        .collect();
    json!({ "do": "run", "argv": argv })
}

/// 開くCLIの順に、返答を足す。`reads` は、2番目の返答の前に読むもの
fn answers(reads: &[&[&str]], opens: &[(Kind, &[&str])]) -> Script {
    let mut script = Script::new();
    let mut turn = 0;
    for (n, (kind, all)) in (1..).zip(opens) {
        script = script.with(launch(n));
        for words in *all {
            turn += 1;
            script = kind.begin(script);
            if turn == 2 {
                script = reads
                    .iter()
                    .fold(script, |script, argv| script.with(run(argv)));
            }
            script = script.with(text(words)).then("complete");
        }
    }
    script
}

/// WMHとKBPをつないであり、担当の付いた会話がある
fn house(script_: &Script) -> House {
    let house = House::new(Kind::Claude, script_);
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let programs = ["wmh", "kbp"].map(|name| {
        let program = binary(&format!("fake-{name}"));
        format!("{name} = '{program}'\n")
    });
    let rest = rest.replace(
        "[programs]\n",
        &format!("[programs]\n{}", programs.concat()),
    );
    // 混んだPCでも、準備の間に読み終えられるように
    let rest = rest.replace("[intervals]\n", "[intervals]\nprepare_wait_seconds = 30\n");
    std::fs::write(house.at("conf/rest.toml"), rest).unwrap();
    house.sql(&format!(
        r#"INSERT INTO settings VALUES ('user_actor', '"{USER}"', 'x'), ('automation_actor', '"{AUTOMATION}"', 'x'),
            ('linked_products', '["kbp","wmh"]', 'x');
        INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{LEAD}', 'x' FROM threads"#
    ));
    house
}

/// `wmh` と `kbp` に、同じ台本を置く
fn set(house: &House, says: &Value) {
    for name in ["wmh", "kbp"] {
        script(&house.at("conf"), name, says);
    }
}

#[track_caller]
fn done(house: &House, turns: usize) {
    house.until(STATES, &vec!["completed"; turns].join(" "));
}

fn check(house: &House, more: &str) -> Value {
    house.get(&format!("{}?provider=codex{more}", house.thread("switch")))
}

fn switch(house: &House, seen: &Value, answer: &str, allow: &[u64]) -> Told {
    let body = json!({ "operation": new_operation(), "provider": "codex", "check": seen["check"],
                       "answer": answer, "allow": allow });
    house.change("POST", &house.thread("switch"), &body)
}

fn arrived(house: &House) -> String {
    let all = house.records.of("stdin");
    all.iter().map(Value::to_string).collect()
}

/// Claudeが2番目の応答で、文書と知識を読んで引いた会話
fn quoted(more: &[&str]) -> (House, Live) {
    let opens: &[(Kind, &[&str])] = &[
        (Kind::Claude, &["一番の返答", "秘密を引いた返答"]),
        (Kind::Codex, more),
    ];
    let reads: &[&[&str]] = &[&["wmh", "show", DOC], &["kbp", "open", KNOWN]];
    let house = house(&answers(reads, opens));
    set(&house, &now(&[item(DOC, open()), item(KNOWN, open())]));
    let live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("二番の依頼");
    done(&house, 2);
    let opened = "SELECT group_concat(ref) FROM (SELECT * FROM given_items WHERE how = 'opened' ORDER BY position)";
    assert_eq!(house.one(opened), format!("{DOC},{KNOWN}"));
    // 変わったファイルは、応答の後に記録される。確かめに入るので、終わるのを待つ
    house.until("SELECT count(*) > 0 FROM turn_files WHERE turn = 2", "1");
    (house, live)
}

/// 読んだ後に送れなくした文書か知識が、替える前に見つかる。そのままは替えられず、抜けば中身は渡らない
#[test]
fn acz_22_what_became_unsendable_is_found_before_switching() {
    for secret in [DOC, KNOWN] {
        let (house, _live) = quoted(&["三番の返答"]);
        let fine = check(&house, "");
        assert_eq!(
            (&fine["blocked"], &fine["unconfirmed"]),
            (&json!([]), &json!([])),
            "{fine}"
        );
        let ai = |one: &str| if one == secret { no("codex") } else { open() };
        set(&house, &now(&[item(DOC, ai(DOC)), item(KNOWN, ai(KNOWN))]));

        // 見せた後に厳しくなった。前に見た確かめでは、替えられない
        let told = switch(&house, &fine, "go", &[]);
        assert_eq!(told.status, 409, "{told:?}");
        assert_eq!(house.one("SELECT provider FROM threads"), "claude");

        let seen = check(&house, "");
        assert_eq!(
            (&seen["blocked"], &seen["until"]),
            (&json!([2]), &json!(1)),
            "{seen}"
        );
        assert_eq!(switch(&house, &seen, "go", &[]).status, 409);
        let told = switch(&house, &seen, "cut", &[]);
        assert_eq!(told.status, 200, "{told:?}\n{seen}\n{}", check(&house, ""));
        let before = arrived(&house).len();
        house.say("三番の依頼");
        done(&house, 3);
        let got = arrived(&house).split_off(before);
        assert!(
            got.contains("一番の返答") && !got.contains("秘密を引いた返答"),
            "{got}"
        );
        // 値の変化は、ほかの製品にも知らせる
        assert_eq!(
            house.one(
                "SELECT count(*) > 0 FROM changes WHERE type = 'visibility' AND first_turn = 2"
            ),
            "1"
        );
    }
}

/// どこにも送れなくなったものも、送れない。開き直す相手には、自動処理の担当として尋ねる
#[test]
fn what_is_withheld_from_everyone_is_unsendable() {
    let (house, _live) = quoted(&[]);
    let withheld = json!({ "ref": DOC, "status": "withheld" });
    set(&house, &now(&[withheld, item(KNOWN, open())]));
    assert_eq!(check(&house, "")["blocked"], json!([2]));
    let all = calls(&house.at("conf"), "wmh");
    let asked = all
        .iter()
        .rfind(|call| call["operation"] == "resolve")
        .unwrap();
    let argv = asked["argv"].to_string();
    assert!(
        argv.contains(AUTOMATION) && argv.contains("index"),
        "{argv}"
    );
}

/// 確かめ直せないものは、最後に確かめた値を使い、数と時刻を示す。利用者は、それを見て替えられる
#[test]
fn acz_22_what_cannot_be_reopened_is_shown_with_its_last_check() {
    let (house, _live) = quoted(&[]);
    assert_eq!(check(&house, "")["unconfirmed"], json!([]));
    let at = "SELECT min(source_checked_at) FROM given_items WHERE ref = '{}'";
    let at = |reference: &str| house.one(&at.replace("{}", reference));
    let known = item(KNOWN, open());
    let gone = |status: &str| now(&[json!({ "ref": DOC, "status": status }), known.clone()]);
    let mut stale = now(&[item(DOC, open()), known.clone()]);
    stale["resolve"]["warnings"] = json!([{ "code": "stale_source", "message": "x", "ref": DOC }]);
    for (say, products) in [
        (says(refuse("busy")), 2),
        (says(json!({ "raw": "壊れた答え" })), 2),
        (says(json!({ "contract": "0.10", "data": {} })), 2),
        (gone("not_found"), 1),
        (gone("lost"), 1),
        (gone("unavailable"), 1),
        // 一部だけ答えない
        (now(std::slice::from_ref(&known)), 1),
        (stale, 1),
    ] {
        let before = at(DOC);
        set(&house, &say);
        let seen = check(&house, "");
        assert_eq!(seen["blocked"], json!([]), "{say}");
        let all = seen["unconfirmed"].as_array().unwrap();
        assert_eq!(all.len(), products, "{say} {seen}");
        let wmh = all.iter().find(|one| one["product"] == "wmh").unwrap();
        assert_eq!(
            wmh,
            &json!({ "product": "wmh", "count": 1, "oldest": before }),
            "{say}"
        );
        assert_eq!(at(DOC), before, "確かめ直せていないので、時刻は進めない");
        // また答えるようになれば、確かめ直せる
        set(&house, &now(&[item(DOC, open()), known.clone()]));
        assert_eq!(check(&house, "")["unconfirmed"], json!([]));
    }
    set(&house, &says(refuse("busy")));
    let seen = check(&house, "");
    assert_eq!(switch(&house, &seen, "go", &[]).status, 200);
}

/// 会話を開くたびの表示は、製品に尋ねず、覚えている値で答える。いつ確かめた値かを示す
#[test]
fn the_remembered_values_answer_without_asking_the_products() {
    let (house, _live) = quoted(&[]);
    assert_eq!(check(&house, "")["remembered"], Value::Null);
    let at = "SELECT min(source_checked_at) FROM given_items WHERE ref IN ('{a}', '{b}')";
    let at = house.one(&at.replace("{a}", DOC).replace("{b}", KNOWN));
    set(&house, &now(&[item(DOC, no("codex")), item(KNOWN, open())]));
    let seen = check(&house, "&remembered=true");
    assert_eq!(
        seen["blocked"],
        json!([]),
        "尋ねていれば、厳しくなっている {seen}"
    );
    assert_eq!(seen["remembered"], json!({ "count": 2, "oldest": at }));
    // 尋ねて厳しくなった値は、覚えている値になる
    assert_eq!(check(&house, "")["blocked"], json!([2]));
    let seen = check(&house, "&remembered=true");
    assert_eq!(seen["blocked"], json!([2]), "{seen}");
}

/// 許して替えた後に、別の資料が送れなくなったら、次のTurnの前に止まる
#[test]
fn acz_22_another_paper_closing_after_a_permission_stops_the_talk() {
    let opens: &[(Kind, &[&str])] = &[
        (Kind::Claude, &["一番の返答", "秘密を引いた返答"]),
        (Kind::Codex, &["三番の返答"]),
    ];
    let reads: &[&[&str]] = &[&["wmh", "show", DOC], &["wmh", "show", OTHER]];
    let house = house(&answers(reads, opens));
    set(&house, &now(&[item(DOC, no("codex")), item(OTHER, open())]));
    let _live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("二番の依頼");
    done(&house, 2);
    let seen = check(&house, "&allow=2");
    assert_eq!(
        (&seen["blocked"], &seen["allow"]),
        (&json!([]), &json!([2])),
        "{seen}"
    );
    let told = switch(&house, &seen, "go", &[2]);
    assert_eq!(told.status, 200, "{told:?}");
    house.say("三番の依頼");
    done(&house, 3);
    assert!(arrived(&house).contains("秘密を引いた返答"));

    set(
        &house,
        &now(&[item(DOC, no("codex")), item(OTHER, no("codex"))]),
    );
    house.say("四番の依頼");
    house.until(
        "SELECT group_concat(reason) FROM thread_holds",
        "confirm_send",
    );
    assert!(!arrived(&house).contains("四番の依頼"));
}

/// 利用上限の自動の切替でも開き直す。送れなくなったか、確かめ直せなければ、替えずに、わけを知らせる
#[test]
fn acz_22_an_unasked_switch_needs_every_value_confirmed() {
    for (say, why) in [
        (now(&[item(DOC, open()), item(KNOWN, open())]), None),
        (
            now(&[item(DOC, no("codex")), item(KNOWN, open())]),
            Some("unsendable"),
        ),
        (says(refuse("busy")), Some("unconfirmed")),
        (now(&[item(DOC, open()), pending()]), Some("unconfirmed")),
    ] {
        let reads: &[&[&str]] = &[&["wmh", "show", DOC], &["kbp", "open", KNOWN]];
        let first = answers(
            reads,
            &[(Kind::Claude, &["一番の返答", "秘密を引いた返答"])],
        );
        let first = Kind::Claude
            .begin(first)
            .with(json!({ "do": "wait", "file": "go" }));
        let first = first.with(json!({ "do": "limit", "resets_at": FAR }));
        let first = Kind::Codex.begin(first.with(launch(2)));
        let house = house(&first.with(text("続きの返答")).then("complete"));
        house.sql(
            r#"INSERT INTO profile_versions SELECT profile_id, version + 1, instructions, with_kbp,
                json_set(run, '$.others', json('[{"provider":"codex"}]')), permissions, skills, context, at
                FROM profile_versions"#,
        );
        set(&house, &now(&[item(DOC, open()), item(KNOWN, open())]));
        let _live = house.start();
        house.say("一番の依頼");
        done(&house, 1);
        house.say("二番の依頼");
        done(&house, 2);
        house.say("三番の依頼");
        house.until(STATES, "completed completed sent");
        house.records.wait_do("wait");
        // 準備の後で変わった
        set(&house, &say);
        house.go("go");
        let told = "SELECT group_concat(kind || ':' || (body ->> 'why')) FROM notifications WHERE kind LIKE 'provider%'";
        let want = match why {
            None => "provider_switched:usage_limit".into(),
            Some(why) => format!("provider_not_switched:{why}"),
        };
        house.until(told, &want);
        let provider = if why.is_some() { "claude" } else { "codex" };
        assert_eq!(
            house.one("SELECT provider FROM threads"),
            provider,
            "{want}"
        );
    }
}

/// 同じプロバイダで新しいSessionを始めるときも、開き直して、送れなくなったTurnから後を抜く
#[test]
fn acz_22_a_new_session_leaves_out_what_became_unsendable() {
    let opens: &[(Kind, &[&str])] = &[
        (Kind::Claude, &["一番の返答", "秘密を引いた返答"]),
        (Kind::Claude, &["三番の返答"]),
    ];
    let reads: &[&[&str]] = &[&["wmh", "show", DOC], &["kbp", "open", KNOWN]];
    let house = house(&answers(reads, opens));
    set(&house, &now(&[item(DOC, open()), item(KNOWN, open())]));
    let live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("二番の依頼");
    done(&house, 2);
    live.kill();
    house.sql(
        "UPDATE meta SET crashed_at = NULL;
         UPDATE sessions SET pid = NULL, pid_started = NULL, ended_at = 'x', end_reason = 'x'",
    );
    set(
        &house,
        &now(&[item(DOC, no("claude")), item(KNOWN, open())]),
    );
    let _live = house.start();
    let before = arrived(&house).len();
    house.say("三番の依頼");
    done(&house, 3);
    let got = arrived(&house).split_off(before);
    assert!(got.contains("一番の返答"), "{got}");
    assert!(!got.contains("秘密を引いた返答"), "{got}");
}

const LATE: &str = "SELECT ifnull(group_concat((body ->> 'product') || ' ' || (body ->> 'checked_at') || ' ' || ifnull(body ->> 'count', '不明'), ','), '')
    FROM (SELECT * FROM notifications WHERE kind = 'values_late' ORDER BY id)";
const READ: &str =
    "SELECT updated_at FROM feed_positions WHERE purpose = 'visibility' AND product = 'wmh'";

/// 製品ごとの、変化の答えと、開き直しの答え
fn moved(house: &House, name: &str, changes: Value, resolve: Value) {
    let says = json!({ "changes --after 試験:1": changes, "changes": position("試験:1", &json!([])), "resolve": resolve });
    script(&house.at("conf"), name, &says);
}

/// 文書を持つのは、前の会話だけ。変化が届かないか、届いても開き直せないまま始めたTurnは、最後に読み終えた時刻を、利用者と
/// エージェントに伝える。読み終えるまで知らせは1件で、だれも待っていなくても続けて読む
#[test]
fn acz_22_values_read_too_late_are_told_once_and_read_later() {
    let opens: &[(Kind, &[&str])] = &[
        (Kind::Claude, &["一番の返答", "引いた返答"]),
        (
            Kind::Claude,
            &["三の返答", "四の返答", "五の返答", "六の返答"],
        ),
    ];
    let house = house(&answers(
        &[&["wmh", "show", DOC], &["kbp", "open", KNOWN]],
        opens,
    ));
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let quick = "[intervals]\nchanges_waiting_seconds = 0.2\n";
    std::fs::write(
        house.at("conf/rest.toml"),
        rest.replace("[intervals]\n", quick),
    )
    .unwrap();
    set(&house, &now(&[item(DOC, open()), item(KNOWN, open())]));
    let _live = house.start();
    for (turns, words) in [(1, "一番の依頼"), (2, "二番の依頼")] {
        house.say(words);
        done(&house, turns);
    }
    let new = json!({ "operation": new_operation(), "workspace": house.one("SELECT workspace_id FROM threads"), "provider": "claude" });
    let told = house.change("POST", "/api/v1/threads", &new);
    assert_eq!(told.status, 200, "{told:?}");
    let talk = house.one("SELECT max(id) FROM threads");
    // エージェントに渡した文のうち、確かめ直せていないという行
    let say = |turns: usize, words: &str| {
        let before = arrived(&house).len();
        let body = json!({ "operation": new_operation(), "text": words });
        let told = house.change("POST", &format!("/api/v1/threads/{talk}/inputs"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        done(&house, turns);
        let got = arrived(&house).split_off(before);
        assert!(got.contains(words) && !got.contains(DOC), "{got}");
        let lines = got
            .split("\\n")
            .filter(|line| line.contains("確かめ直せていない"));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    let visibility = |reference: &str| {
        position(
            "新:2",
            &json!([{ "ref": reference, "type": "visibility", "op": null, "source": null, "actor": USER, "at": "x" }]),
        )
    };
    let resolved = |reference: &str, ai| data(json!({ "items": [item(reference, ai)] }));

    // WMHは、変化は届くが、開き直せない。KBPは、間に合って厳しくなるので、準備をやり直す
    moved(&house, "wmh", visibility(DOC), refuse("busy"));
    moved(
        &house,
        "kbp",
        visibility(KNOWN),
        resolved(KNOWN, no("codex")),
    );
    let since = house.one(READ);
    let line = format!("WMHの公開範囲の変化を、{since} の後、確かめ直せていない。");
    assert_eq!(say(3, "三番の依頼"), [line.as_str()]);
    assert_eq!(house.one(LATE), format!("wmh {since} 1"));
    assert_eq!(house.one("SELECT ref FROM unsure_refs"), DOC);
    // 今度は、変化も届かない。まだ同じ遅れなので、知らせは増えない
    moved(&house, "wmh", refuse("busy"), refuse("busy"));
    assert_eq!(say(4, "四番の依頼"), [line.as_str()]);
    assert_eq!(house.one(LATE), format!("wmh {since} 1"));

    // だれも待っていなくても、読める時になれば、読み終えて、厳しくなる
    moved(&house, "wmh", visibility(DOC), resolved(DOC, no("codex")));
    house.until(
        &format!("SELECT count(*) > 0 FROM given_items WHERE ref = '{DOC}' AND enforced_ai LIKE '%codex%'"),
        "1",
    );
    house.until(&format!("SELECT ({READ}) > '{since}'"), "1");
    script(
        &house.at("conf"),
        "wmh",
        &json!({ "resolve": resolved(DOC, no("codex")), "changes": position("新:2", &json!([])) }),
    );
    assert_eq!(say(5, "五番の依頼"), [""; 0]);
    // また遅れたら、新しく知らせる
    script(
        &house.at("conf"),
        "wmh",
        &json!({ "changes": refuse("busy") }),
    );
    let again = house.one(READ);
    assert_eq!(say(6, "六番の依頼").len(), 1);
    assert_eq!(house.one(LATE), format!("wmh {since} 1,wmh {again} 不明"));
}

/// 答えない製品を待つのは、設定の上限まで。そのまま送り、知らせる
#[test]
fn a_product_that_never_answers_is_told_and_does_not_stop_the_turn() {
    let house = house(&answers(&[], &[(Kind::Claude, &["一番の返答"])]));
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let short = rest.replace("prepare_wait_seconds = 30", "prepare_wait_seconds = 0.5");
    std::fs::write(house.at("conf/rest.toml"), short).unwrap();
    script(
        &house.at("conf"),
        "wmh",
        &json!({ "changes": { "hang": true } }),
    );
    let _live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    assert!(sent(
        &house,
        "WMHの公開範囲の変化を、まだ一度も、確かめ直せていない。"
    ));
    let told = "SELECT count(*) FROM notifications WHERE kind = 'values_late' AND body ->> 'product' = 'wmh'";
    assert_eq!(house.one(told), "1");
}

const HELD: &str = "SELECT ifnull(group_concat(reason), '') FROM thread_holds";

/// 控えから戻した後の様子にする
const FROM_A_BACKUP: &str =
    "UPDATE meta SET crashed_at = NULL; DELETE FROM feed_positions WHERE purpose = 'visibility';
     INSERT INTO feed_positions SELECT column1, 'visibility', '試験:1', 'x', NULL FROM (VALUES ('wmh'), ('kbp'))";

/// 2回読んで引いた会話を、控えから戻した後の様子で始める。`kbp` は答えない
fn restored(more: &[&str]) -> (House, Live) {
    let (house, live) = quoted(more);
    live.kill();
    let busy = json!({ "resolve": refuse("busy") });
    script(&house.at("conf"), "kbp", &busy);
    house.sql(FROM_A_BACKUP);
    let live = house.start();
    (house, live)
}

fn sent(house: &House, words: &str) -> bool {
    arrived(house).contains(words)
}

/// 控えから戻した後は、つないだ製品の値を全部読み直すまで、どの会話も送らない。読み終えて、送れないと分かれば、確かめで
/// 止まる。その間も、利用者が厳しくした値は、すぐに効く
#[test]
fn acz_24_nothing_is_sent_after_a_restore_until_every_value_is_read() {
    let (house, live) = restored(&[]);
    house.say("三番の依頼");
    house.until(HELD, "materials");
    house.until(
        "SELECT count(*) || (body ->> 'product') FROM notifications WHERE kind = 'restored_unread'",
        "1kbp",
    );
    // 落ちて始め直しても、読み終えたことにはならない
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL; UPDATE thread_holds SET until = '2020-01-01T00:00:00.000Z'");
    let _live = house.start();
    house.until("SELECT max(tries) FROM thread_holds", "2");
    assert!(!sent(&house, "三番の依頼"));

    let deny = json!({ "all": "allow", "except": { "codex": "deny" } });
    let seen = house.get(&house.thread("value"))["own"].clone();
    let body = json!({ "operation": new_operation(), "ai": deny, "seen": seen });
    let told = house.change("PUT", &house.thread("value"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(check(&house, "")["thread_denied"], json!(true));

    // 控えの後に、今のプロバイダに送れなくなっていた
    set(
        &house,
        &now(&[item(DOC, no("claude")), item(KNOWN, open())]),
    );
    house.sql(
        "UPDATE thread_holds SET until = '2020-01-01T00:00:00.000Z' WHERE reason = 'materials'",
    );
    house.until(
        "SELECT count(*) FROM thread_holds WHERE reason = 'confirm_send'",
        "1",
    );
    assert!(!sent(&house, "三番の依頼"));
    let unread = "SELECT count(*) FROM feed_positions WHERE purpose = 'visibility'
                  AND generation IS NOT (SELECT generation FROM meta)";
    assert_eq!(house.one(unread), "0");
}

/// 1番目のTurnを元にした知識を、同じ会話が2番目のTurnで開いている。KBPが、ACZの答えを待って「この1件は、今は確かめられ
/// ない」と答えても、待ち合いにならない。ACZが先に読み終え、KBPも確かめられて、会話が動く
#[test]
fn acz_24_products_that_wait_for_each_other_both_go_on() {
    let (house, live) = quoted(&["三番の返答"]);
    live.kill();
    let who = house.one("SELECT id FROM threads");
    let own = format!("acz:thread/{who}#turn=1");
    let argv = [acz().as_str(), "resolve", &own, "--for", "index", "--json"].map(str::to_owned);
    let env = json!({ "ACZ_CONFIG": house.at("conf"), "ACZ_DATA": house.root.path() });
    let known = |status: &str| {
        let mut one = item(KNOWN, open());
        one["status"] = json!(status);
        data(json!({ "items": [one] }))
    };
    let mut resolve = known("ok");
    resolve["asks"] = json!({ "argv": argv, "env": env, "else": known("unavailable") });
    script(&house.at("conf"), "kbp", &json!({ "resolve": resolve }));
    house.sql(FROM_A_BACKUP);
    let before = calls(&house.at("conf"), "kbp").len();
    let _live = house.start();
    house.say("三番の依頼");
    done(&house, 3);
    assert!(sent(&house, "三番の依頼"));
    let after = calls(&house.at("conf"), "kbp").split_off(before);
    let asked = after.iter().filter(|call| call["operation"] == "resolve");
    assert!(asked.count() >= 2, "一度は、確かめられないと答えた");
    assert_eq!(house.one("SELECT count(*) FROM unsure_refs"), "0");
}

/// 確かめ直せない1件を持つ会話は、確かめられるまで止まり、わけは一度だけ知らせる。落ちても、外してつなぎ直しても残る
#[test]
fn acz_24_a_talk_with_an_unsure_value_waits_until_it_is_known() {
    let (house, live) = quoted(&["三番の返答"]);
    live.kill();
    let say = |known: Value| {
        let mut say = now(&[item(DOC, open()), known]);
        // つなぎ直すときに、データがあるかを確かめられる
        say["kinds"] = data(json!({ "items": [] }));
        set(&house, &say);
    };
    say(json!({ "ref": KNOWN, "status": "unavailable" }));
    house.sql(FROM_A_BACKUP);
    let live = house.start();
    house.say("三番の依頼");
    house.until(HELD, "materials");
    let again =
        "UPDATE thread_holds SET until = '2020-01-01T00:00:00.000Z' WHERE reason = 'materials'";
    live.kill();
    house.sql(&format!("UPDATE meta SET crashed_at = NULL; {again}"));
    let _live = house.start();
    house.until("SELECT max(tries) FROM thread_holds", "2");
    let told = "SELECT group_concat(kind || (body ->> 'product') || (thread_id NOTNULL)) FROM notifications WHERE kind LIKE 'restored%'";
    assert_eq!(house.one(told), "restored_unsurekbp1");
    let what = "SELECT body FROM notifications WHERE kind = 'restored_unsure'";
    assert!(!house.one(what).contains(KNOWN));
    assert!(!sent(&house, "三番の依頼"));
    let change = |what: &str| {
        let body = json!({ "operation": new_operation() });
        let told = house.change("POST", &format!("/api/v1/products/kbp/{what}"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        told.body
    };
    // 止まっている間に外すと、続ける道になる。おそれは知らせる
    house.sql(
        "UPDATE thread_holds SET until = '2099-01-01T00:00:00.000Z' WHERE reason = 'materials'",
    );
    let told = change("unlink");
    assert_eq!(
        told["warnings"][0]["code"],
        json!("restored_unread"),
        "{told}"
    );
    change("link");
    assert_eq!(
        house.one("SELECT group_concat(ref) FROM unsure_refs"),
        KNOWN
    );
    say(item(KNOWN, open()));
    house.sql(again);
    done(&house, 3);
    assert_eq!(house.one("SELECT count(*) FROM unsure_refs"), "0");
}

/// 読み終えないまま続ける道は、製品を外すことだけ。外すときに、おそれを知らせる。つなぎ直せば、また止まる
#[test]
fn acz_24_only_unlinking_the_product_lets_the_talks_go_on() {
    let (house, _live) = restored(&[]);
    house.say("三番の依頼");
    house.until(HELD, "materials");
    let change = |what: &str| {
        let body = json!({ "operation": new_operation() });
        let told = house.change("POST", &format!("/api/v1/products/kbp/{what}"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        told.body
    };
    let told = change("unlink");
    assert_eq!(
        told["warnings"][0]["code"],
        json!("restored_unread"),
        "{told}"
    );
    let again = change("unlink");
    assert_eq!(again["warnings"], Value::Null, "もう外してある");
    house.sql(
        "UPDATE thread_holds SET until = '2020-01-01T00:00:00.000Z' WHERE reason = 'materials'",
    );
    let sent_now = "SELECT count(*) > 0 FROM turns WHERE number = 3 AND sent_at NOTNULL";
    house.until(sent_now, "1");
}

// ── 決まったことの読み直し ──

const Q: &str = "wmh:question/00000000000000000000000074";
const Q2: &str = "wmh:question/00000000000000000000000075";
/// 会話に届いた答えと、消えたことの知らせ。届いた順。控えから戻したときに、番号を替えて移した前の行は除く
const ARRIVED: &str = "SELECT ifnull(group_concat(CASE WHEN body LIKE '%残っていない%' THEN '消えた'
    ELSE substr(body, instr(body, '答え：') + 3, 2) END, ' '), '') FROM (SELECT * FROM turn_inputs WHERE kind = 'wmh' AND withdrawn_at IS NULL ORDER BY id)";
const INPUTS: &str =
    "SELECT position FROM feed_positions WHERE purpose = 'inputs' AND product = 'wmh'";

/// まだ終わっていない問いと、その答え
/// 相手が控えから戻った後の、消したことの読み取り
#[derive(Debug, Clone, Copy, PartialEq)]
enum Restored {
    /// 戻っていない
    No,
    /// 戻ったが、まだ読めない
    Unread,
    /// 戻って、準備の間に読めた
    Read,
}

/// 相手が控えから戻ったのに、消したことをまだ読めなければ、会話は止めずに、その製品から写した文だけを渡さない。準備の間に読めたら、
/// 伏せた文を渡す
#[test]
fn acz_46_a_copy_is_not_given_until_what_was_erased_is_read() {
    const OLD: &str = "消したはずの文";
    let at = |position: &str, items: Value| data(json!({ "position": position, "items": items }));
    for restored in [Restored::No, Restored::Unread, Restored::Read] {
        let house = house(&answers(&[], &[(Kind::Claude, &["受け取った"])]));
        let erased = json!([{ "ref": DOC, "type": "redacted", "op": new_operation(), "source": null, "actor": USER, "at": "2999-01-01T00:00:00.000Z" }]);
        let erased = at("新:5", erased);
        let mut says = json!({ "changes": at("新:7", json!([])), "changes --after 新:0": refuse("busy"),
            "changes --after 旧:1": refuse("resync"), "resolve": data(json!({ "items": [item(DOC, open())] })) });
        match restored {
            Restored::No => says["changes --after 旧:1"] = at("旧:1", json!([])),
            Restored::Unread => {}
            Restored::Read => says["changes --after 新:0"] = erased.clone(),
        }
        script(&house.at("conf"), "wmh", &says);
        let ai = open();
        house.sql(&format!(
            "INSERT INTO turns (thread_id, number, state, created_at) SELECT id, 1, 'waiting', 'x' FROM threads;
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, source_ai, source_checked_at, enforced_ai, created_at)
                 SELECT '{}', id, 1, 'wmh', '{OLD}', '{DOC}', '{ai}', 'x', '{ai}', 'x' FROM threads;
             INSERT INTO feed_positions SELECT 'wmh', 'visibility', '旧:1', 'x', generation FROM meta",
            new_operation()
        ));
        let _live = house.start();
        done(&house, 1);
        let got = arrived(&house);
        assert_eq!(got.contains(OLD), restored == Restored::No, "{got}");
        let unread = restored == Restored::Unread;
        assert_eq!(
            got.contains(DOC) && got.contains("取得できない"),
            unread,
            "{got}"
        );
        let omitted = format!(
            "SELECT count(*) FROM given_items WHERE how = 'omitted' AND reason = 'unchecked' AND ref = '{DOC}'"
        );
        assert_eq!(house.one(&omitted), if unread { "1" } else { "0" });
        if unread {
            says["changes --after 新:0"] = erased;
            script(&house.at("conf"), "wmh", &says);
        }
        if restored != Restored::No {
            let body = "SELECT body FROM turn_inputs WHERE kind = 'wmh'";
            house.until(body, "［消去］");
        }
    }
}

fn asked(says: &mut Value, reference: &str, all: &[u128]) {
    let op = |number: u128| acz_store::Ulid::from_number(number).to_string();
    let answers = all
        .iter()
        .map(|one| json!({ "op": op(*one), "kind": "answer", "text": format!("{one:02}") }));
    let detail = json!({ "created_by": LEAD, "source": null, "options": [], "answers": answers.collect::<Vec<_>>(), "conclusion": null });
    let item = json!({ "ref": reference, "status": "ok", "title": "架空の問い", "state": "open", "ai": open(), "detail": detail });
    says[format!("show {reference}")] = data(json!({ "items": [item] }));
    let events = all.iter().map(|one| {
        json!({ "type": "answer", "op": op(*one), "from": null, "to": null, "actor": USER,
        "decided_by": USER, "proxy": null, "reason": null, "source": null, "at": "x" })
    });
    says[format!("history {reference}")] = json!({ "data": { "events": events.collect::<Vec<_>>() }, "more": { "limited": 0, "withheld": 0, "next": null } });
}

fn position(at: &str, items: &Value) -> Value {
    data(json!({ "position": at, "items": items }))
}

/// 会話は止めてあり、届いたものは、待ちに並ぶ。`Q` と `Q2` の答えを待っている
fn waiting(says: &Value) -> House {
    let house = house(&Script::new());
    script(&house.at("conf"), "wmh", says);
    let waits = [Q, Q2].map(|one| {
        format!(
            "INSERT INTO awaited (id, thread_id, target_ref, asked_at)
             SELECT printf('%026d', (SELECT count(*) FROM awaited)), id, '{one}', 'x' FROM threads;"
        )
    });
    house.sql(&format!(
        "INSERT INTO thread_holds (thread_id, reason, at) SELECT id, 'stopped', 'x' FROM threads; {}
         INSERT INTO feed_positions VALUES ('wmh', 'inputs', '旧:1', 'x', NULL)",
        waits.concat()
    ));
    house
}

/// 相手が控えから戻った後の読み直しの途中で落ちても、始め直せば、同じ判断が二度届かず、抜けない
#[test]
fn acz_30_a_crash_while_rereading_a_restored_product_loses_and_repeats_nothing() {
    let mut good = json!({ "changes --after 旧:1": refuse("resync"), "changes": position("新:7", &json!([])),
        "changes --after 新:7": position("新:7", &json!([])) });
    asked(&mut good, Q, &[1, 2]);
    asked(&mut good, Q2, &[3]);
    let mut bad = good.clone();
    bad[format!("history {Q2}")] = json!({ "hang": true });
    let house = waiting(&bad);
    let live = house.start();
    let second =
        |call: &Value| call["argv"].to_string().contains(Q2) && call["operation"] == "history";
    let end = std::time::Instant::now() + LIMIT;
    while !calls(&house.at("conf"), "wmh").iter().any(second) {
        assert!(std::time::Instant::now() < end, "{}", house.picture());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    live.kill();
    assert_eq!(
        (house.one(ARRIVED), house.one(INPUTS)),
        (String::new(), "旧:1".into()),
        "全部を読むまで、何も残さない"
    );
    script(&house.at("conf"), "wmh", &good);
    for _ in 0..2 {
        house.sql("UPDATE meta SET crashed_at = NULL; UPDATE feed_positions SET position = '旧:1' WHERE purpose = 'inputs'");
        let live = house.start();
        house.until(INPUTS, "新:7");
        live.kill();
        // 混んで取れない対象があれば、ほかを先に届ける。順を約束するのは、同じ問いの中だけ
        let (arrived, of) = (house.one(ARRIVED), |one: &str| one != "03");
        let mut all: Vec<&str> = arrived.split(' ').collect();
        let first: Vec<&str> = all.iter().copied().filter(|one| of(one)).collect();
        all.sort_unstable();
        assert_eq!((first, all), (vec!["01", "02"], vec!["01", "02", "03"]));
    }
}

/// ACZと相手の両方が、控えから戻った。控えの後に届けた分は、もう一度だけ届き、相手から消えた分は、消えたと一度だけ示す
#[test]
fn acz_30_when_both_are_restored_every_ruling_arrives_once() {
    let mut says = json!({ "changes --after 旧:1": position("旧:5", &json!([{ "ref": Q, "type": "answer", "source": null, "actor": USER,
        "op": acz_store::Ulid::from_number(1).to_string(), "at": "x" }])), "changes --after 旧:5": position("旧:5", &json!([])),
        "changes": position("旧:5", &json!([])) });
    asked(&mut says, Q, &[1]);
    asked(&mut says, Q2, &[]);
    let house = waiting(&says);
    let live = house.start();
    house.until(ARRIVED, "01");
    let person = [("ACZ_FOR", "human")];
    let acz = |args: &[&str]| {
        let args = [args, &["--as", USER, "--json"]].concat();
        let (code, out, err) = house.acz(&args, &person);
        assert_eq!(code, Some(0), "{out}{err}");
        serde_json::from_str::<Value>(&out).unwrap()["data"].clone()
    };
    let made = acz(&["backup", "create", "--op", &new_operation()]);
    // 控えの後に届いた答え
    says["changes --after 旧:5"] = position(
        "旧:6",
        &json!([{ "ref": Q2, "type": "answer", "source": null, "actor": USER,
        "op": acz_store::Ulid::from_number(2).to_string(), "at": "x" }]),
    );
    says["changes --after 旧:6"] = position("旧:6", &json!([]));
    asked(&mut says, Q2, &[2]);
    script(&house.at("conf"), "wmh", &says);
    // 始めると、間隔を待たずに読む
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    let live = house.start();
    house.until(ARRIVED, "01 02");
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    acz(&[
        "backup",
        "restore",
        made["backup"]["id"].as_str().unwrap(),
        "--only",
        "acz",
    ]);
    assert_eq!(house.one(ARRIVED), "01");
    // 相手は、一番の答えより前に戻り、その後に三番の答えが出た
    let mut says = json!({ "changes --after 旧:5": refuse("resync"), "changes": position("新:3", &json!([])),
        "changes --after 新:3": position("新:3", &json!([])) });
    asked(&mut says, Q, &[3]);
    asked(&mut says, Q2, &[2]);
    script(&house.at("conf"), "wmh", &says);
    for _ in 0..2 {
        let live = house.start();
        house.until(INPUTS, "新:3");
        live.kill();
        let arrived = house.one(ARRIVED);
        let mut all: Vec<&str> = arrived.split(' ').collect();
        assert_eq!(all[0], "01", "控えの前に届いていた");
        all.sort_unstable();
        assert_eq!(all, ["01", "02", "03", "消えた"]);
        let told = "SELECT count(*) FROM notifications WHERE kind = 'ruling_vanished'";
        assert_eq!(house.one(told), "1");
        house.sql("UPDATE meta SET crashed_at = NULL; UPDATE feed_positions SET position = '旧:5' WHERE purpose = 'inputs'");
    }
}

fn pending() -> Value {
    json!({"ref":KNOWN,"status":"unavailable","note":"確認中"})
}

#[test]
fn acz_23_r17_indirect_holds_before_the_first_send_and_switch() {
    let (house, _live) = quoted(&[]);
    let seen = check(&house, "");
    set(&house, &now(&[item(DOC, open()), pending()]));
    let result = switch(&house, &seen, "go", &[]);
    assert_ne!(result.status, 200);
    let seen = check(&house, "");
    assert_eq!(seen["pending"], true, "{seen}");
    assert_ne!(switch(&house, &seen, "go", &[]).status, 200);
    assert_eq!(house.one("SELECT ref FROM unsure_refs"), KNOWN);
    assert_eq!(house.one("SELECT provider FROM threads"), "claude");
    house.say("三番の依頼");
    house.until(HELD, "materials");
    assert!(!sent(&house, "三番の依頼"));
}

#[test]
fn acz_23_r17_same_provider_rebuild_and_continuation_wait() {
    for rebuild in [true, false] {
        let (house, live) = quoted(&["三番の返答"]);
        let _live = if rebuild {
            live.kill();
            house.sql(
                "UPDATE meta SET crashed_at = NULL;
              UPDATE sessions SET pid = NULL, pid_started = NULL, ended_at = 'x', end_reason = 'x'",
            );
            house.start()
        } else {
            live
        };
        set(&house, &now(&[item(DOC, open()), pending()]));
        let before = arrived(&house).len();
        house.say("三番の依頼");
        house.until(HELD, "materials");
        assert_eq!(house.one("SELECT ref FROM unsure_refs"), KNOWN);
        assert!(!arrived(&house)[before..].contains("秘密を引いた返答"));
        assert!(!sent(&house, "三番の依頼"));
    }
}

#[test]
fn acz_23_r17_visibility_blocks_then_resumes_without_a_new_change() {
    let (house, live) = quoted(&["三番の返答"]);
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL;
      INSERT OR REPLACE INTO feed_positions SELECT 'wmh','visibility','試験:1','x', generation FROM meta");
    let change = position("試験:2", &json!([{"type":"visibility","ref":DOC}]));
    moved(&house, "wmh", change, refuse("busy"));
    let _live = house.start();
    house.say("三番の依頼");
    house.until(HELD, "materials");
    assert_eq!(house.one("SELECT ref FROM unsure_refs"), DOC);
    assert!(!sent(&house, "三番の依頼"));
    moved(
        &house,
        "wmh",
        position("試験:2", &json!([])),
        data(json!({"items":[item(DOC,open())]})),
    );
    done(&house, 3);
    assert_eq!(house.one("SELECT count(*) FROM unsure_refs"), "0");
    assert!(sent(&house, "三番の依頼"));
}
