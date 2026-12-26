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
    let body = json!({ "operation": new_operation(), "ai": deny });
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
    let what = "SELECT body ->> 'refs' FROM notifications WHERE kind = 'restored_unsure'";
    assert_eq!(house.one(what), json!([KNOWN]).to_string());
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
