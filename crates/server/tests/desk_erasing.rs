//! 会話を消す口（11章「会話を消すとき」）。本物のサーバーと、偽のCLI、`wmh`、`kbp` で動かす。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;

const Q: &str = "wmh:question/00000000000000000000000071";
const Q2: &str = "wmh:question/00000000000000000000000072";
const K: &str = "kbp:knowledge/00000000000000000000000073@1";
const WORDS: &str = "SELECT count(*) FROM events WHERE text LIKE '%一番の返答%'";
const HELD: &str = "SELECT count(*) FROM thread_holds";

fn row(reference: &str) -> Value {
    json!({ "ref": reference, "role": "source", "title": "架空", "state": "open", "excerpt_bytes": 33 })
}

fn wmh(refs: &[&str]) -> Value {
    let items: Vec<Value> = refs.iter().map(|one| row(one)).collect();
    json!({ "links": data(json!({ "items": items })) })
}

fn kbp(refs: &[&str]) -> Value {
    let items: Vec<Value> = refs.iter().map(|one| row(one)).collect();
    json!({ "links": data(json!({ "results": [{ "items": items }] })) })
}

/// 一度応答し終えた会話。CLIは開いたまま
fn answered(wmh: &Value, kbp: &Value) -> (House, Live) {
    let script = Kind::Claude.begin(Script::new());
    let script = script.with(text("一番の返答")).then("complete");
    let house = house_with(&script, wmh, kbp);
    let live = house.start();
    house.say("一番の依頼");
    house.until(STATES, "completed");
    (house, live)
}

fn erase(house: &House, op: &str, seen: &Value, accept: &[&str]) -> Told {
    let body = json!({ "operation": op, "seen": seen, "accept": accept });
    house.change("POST", &house.thread("erase"), &body)
}

fn look(house: &House) -> Value {
    house.get(&house.thread("erase"))
}

/// 失うものと、残るものを見せてから消す。消した後は、番号のほかに何も残らず、相手の製品には「失われた」と答える。送り直しても、
/// 一度だけ
#[test]
fn a_talk_is_shown_then_erased_once() {
    let (house, _live) = answered(&wmh(&[Q]), &kbp(&[K]));
    let shown = look(&house);
    assert_eq!(shown["answering"], json!(false));
    let count = |at: usize| {
        (
            shown["wrote"][at]["state"].clone(),
            shown["wrote"][at]["count"].clone(),
        )
    };
    assert_eq!(
        (count(0), count(1)),
        ((json!("read"), json!(1)), (json!("read"), json!(1)))
    );
    assert_eq!(shown["wrote"][1]["items"][0]["excerpt_bytes"], json!(33));
    // 消しても、作業場所のファイルは残るので、名前と場所を出す
    let path = house.one("SELECT path FROM workspaces");
    assert_eq!(
        (&shown["places"][0]["path"], &shown["places"][0]["kind"]),
        (&json!(path), &json!("folder")),
        "{shown}"
    );
    assert_eq!(shown["seen"]["wrote"], json!({ "wmh": [Q], "kbp": [K] }));
    assert_eq!(house.one(WORDS), "1");
    let op = new_operation();
    for again in [false, true] {
        let told = erase(&house, &op, &shown["seen"], &[]);
        assert_eq!(
            (told.status, &told.body["again"]),
            (200, &json!(again)),
            "{told:?}"
        );
    }
    assert_eq!(house.one(WORDS), "0");
    assert_eq!(house.one("SELECT count(*) || type FROM changes"), "1lost");
    assert_eq!(
        house.one("SELECT count(*) FROM notifications WHERE kind = 'erased_unchecked'"),
        "0"
    );
    let key = format!("Bearer {}", house.key);
    let gone = house.call(
        "GET",
        &[("Authorization", &key)],
        &house.thread("erase"),
        None,
    );
    assert_eq!(gone.unwrap().status, 404);
}

/// 会話の値だけを、どこにも送れないようにして、すぐ消す。知らせを後から読む製品にも、`acz resolve` が、消した時の値を
/// 答える。AIには、値を付けない
#[test]
fn acz_22_a_talk_closed_and_erased_at_once_still_tells_its_value() {
    let (house, _live) = answered(&wmh(&[]), &kbp(&[]));
    let one = house.one("SELECT 'acz:thread/' || id FROM threads");
    let turn = format!("{one}#turn=1");
    let ask = |args: &[&str]| -> Value {
        let (_, told, _) = house.acz(&[args, &["--json"]].concat(), &[]);
        serde_json::from_str::<Value>(&told).unwrap()["data"].clone()
    };
    let read = |by: &str| ask(&["resolve", &one, &turn, "--for", by])["items"].clone();
    let before = ask(&["changes", "--for", "index"])["position"].clone();
    assert_eq!(read("index")[1]["ai"]["all"], json!("allow"));
    let seen = house.get(&house.thread("value"))["own"].clone();
    let closed = json!({ "operation": new_operation(), "ai": { "all": "deny" }, "seen": seen });
    let told = house.change("PUT", &house.thread("value"), &closed);
    assert_eq!(told.status, 200, "{told:?}");
    let told = erase(&house, &new_operation(), &look(&house)["seen"], &[]);
    assert_eq!(told.status, 200, "{told:?}");
    let after = before.as_str().unwrap();
    let changes = ask(&["changes", "--after", after, "--for", "index"])["items"].clone();
    let types: Vec<_> = changes
        .as_array()
        .unwrap()
        .iter()
        .map(|one| &one["type"])
        .collect();
    assert_eq!(types, ["visibility", "lost"]);
    let lost = |of: &str, ai: Option<Value>| {
        let mut item = json!({ "ref": of, "status": "lost", "note": "利用者が削除した" });
        if let Some(ai) = ai {
            item["ai"] = ai;
            item["external"] = json!("none");
        }
        item
    };
    let ai = json!({ "all": "deny", "except": {} });
    for by in ["index", "human"] {
        let wanted = json!([lost(&one, Some(ai.clone())), lost(&turn, Some(ai.clone()))]);
        assert_eq!(read(by), wanted, "{by}");
    }
    for by in ["ai", "ai:claude"] {
        assert_eq!(
            read(by),
            json!([lost(&one, None), lost(&turn, None)]),
            "{by}"
        );
    }
}

/// WMHかKBPを調べられなければ、ないとは言わず、承知を求める。断る間は、会話を止めない。承知して消せば、何が分からないままかを
/// 残す
#[test]
fn what_cannot_be_checked_is_accepted_knowingly() {
    let busy = json!({ "links": refuse("busy") });
    let (house, _live) = answered(&wmh(&[Q]), &busy);
    let shown = look(&house);
    let kbp_ = &shown["wrote"][1];
    assert_eq!(
        (&kbp_["state"], &kbp_["count"], &kbp_["items"]),
        (&json!("unavailable"), &Value::Null, &Value::Null)
    );
    assert_eq!(shown["seen"]["wrote"]["kbp"], Value::Null);
    let told = erase(&house, &new_operation(), &shown["seen"], &["wmh_unread"]);
    assert_eq!(
        (told.status, &told.body["needs"]),
        (409, &json!(["kbp_unread"])),
        "{told:?}"
    );
    assert_eq!(told.body["detail"]["unread"][0]["why"], json!("架空のわけ"));
    // 見たときは分からなかったものが、今は分かる。見ていないので、見直してもらう
    set(&house, &wmh(&[Q]), &kbp(&[K]));
    let told = erase(&house, &new_operation(), &shown["seen"], &[]);
    assert_eq!(told.body["error"], json!("conflict"), "{told:?}");
    assert_eq!(
        (house.one(WORDS), house.one(HELD)),
        ("1".into(), "0".into()),
        "止めてもいない"
    );
    set(&house, &wmh(&[Q]), &busy);
    let told = erase(&house, &new_operation(), &shown["seen"], &["kbp_unread"]);
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(house.one(WORDS), "0");
    let left = "SELECT (body ->> 'thread') || (body ->> '$.unread[0].product') || (body ->> '$.unread[0].why')
                FROM notifications WHERE kind = 'erased_unchecked'";
    let who = house.one("SELECT id FROM threads");
    assert_eq!(house.one(left), format!("{who}kbp架空のわけ"));
}

/// 見た後に、書いたものか、写した会話が増えていれば、止めずに断る。減っていれば、消せる
#[test]
fn what_grew_after_it_was_seen_is_shown_again() {
    let (house, _live) = answered(&wmh(&[Q]), &kbp(&[K]));
    let old = look(&house)["seen"].clone();
    set(&house, &wmh(&[Q, Q2]), &kbp(&[]));
    let told = erase(
        &house,
        &new_operation(),
        &old,
        &["wmh_unread", "kbp_unread"],
    );
    assert_eq!(told.body["error"], json!("conflict"), "{told:?}");
    set(&house, &wmh(&[]), &kbp(&[]));
    let body = json!({ "operation": new_operation(), "actor": "none" });
    let told = house.change("POST", &house.thread("fork"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    let told = erase(&house, &new_operation(), &old, &[]);
    assert_eq!(told.body["error"], json!("conflict"), "{told:?}");
    assert_eq!(
        (house.one(WORDS), house.one(HELD)),
        ("2".into(), "0".into())
    );
    let shown = look(&house);
    assert_eq!(shown["heirs"][0]["kind"], json!("fork"), "{shown}");
    let told = erase(&house, &new_operation(), &shown["seen"], &[]);
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(house.one(WORDS), "1", "写しは残る");
}

/// 応答中は断る。結果の分からない操作が残っていれば、承知を求める。保管した会話も消せる
#[test]
fn a_talk_at_work_or_with_an_unsettled_operation_is_not_erased_unasked() {
    let script = Kind::Claude.begin(Script::new());
    let script = script.with(json!({ "do": "wait", "file": "go" }));
    let script = script.with(text("一番の返答")).then("complete");
    let house = house_with(&script, &wmh(&[]), &kbp(&[]));
    let _live = house.start();
    house.say("一番の依頼");
    house.records.wait_do("wait");
    let shown = look(&house);
    assert_eq!(shown["answering"], json!(true));
    let told = erase(&house, &new_operation(), &shown["seen"], &[]);
    assert_eq!(
        (told.status, &told.body["error"]),
        (409, &json!("blocked")),
        "{told:?}"
    );
    house.go("go");
    house.until(STATES, "completed");
    house.sql(&format!(
        "INSERT INTO outbox (op_id, product, command, input, actor, thread_id, state, created_at)
         SELECT '{}', 'kbp', 'x', '{{\"a\":1}}', 'x', id, 'pending', 'x' FROM threads",
        new_operation()
    ));
    let body = house.get(&house.thread("archive"));
    let body = json!({ "operation": new_operation(), "letters": [], "inputs": body["inputs"], "unrecorded": body["unrecorded"] });
    assert_eq!(
        house.change("POST", &house.thread("archive"), &body).status,
        200
    );
    let shown = look(&house);
    assert_eq!(shown["unsettled"][0]["product"], json!("kbp"), "{shown}");
    let told = erase(&house, &new_operation(), &shown["seen"], &[]);
    assert_eq!(told.body["needs"], json!(["unsettled"]), "{told:?}");
    let told = erase(&house, &new_operation(), &shown["seen"], &["unsettled"]);
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(
        (house.one(WORDS), house.one("SELECT state FROM outbox")),
        ("0".into(), "abandoned".into())
    );
}

/// 消す前の調べの途中で落ちても、会話は止まりも、欠けもしない。同じ操作IDで、初めから行える
#[test]
fn a_crash_before_erasing_leaves_the_talk_whole() {
    let (house, live) = answered(&wmh(&[Q]), &kbp(&[K]));
    let seen = look(&house)["seen"].clone();
    let before = sent(&house, "kbp", "links").len();
    set(&house, &wmh(&[Q]), &json!({ "links": { "hang": true } }));
    let op = new_operation();
    let body = json!({ "operation": op, "seen": seen });
    let (key, path) = (bearer(&house), house.thread("erase"));
    std::thread::scope(|scope| {
        scope.spawn(|| house.call("POST", &[("Authorization", &key)], &path, Some(&body)));
        let end = std::time::Instant::now() + LIMIT;
        while sent(&house, "kbp", "links").len() == before {
            assert!(std::time::Instant::now() < end, "調べない");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        live.kill();
    });
    assert_eq!(
        (house.one(WORDS), house.one(HELD)),
        ("1".into(), "0".into())
    );
    set(&house, &wmh(&[Q]), &kbp(&[K]));
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();
    let told = erase(&house, &op, &seen, &[]);
    assert_eq!(
        (told.status, &told.body["again"]),
        (200, &json!(false)),
        "{told:?}"
    );
    assert_eq!(house.one(WORDS), "0");
}

/// 消した会話の一時ファイルも消す。使用中で消せなければ知らせ、始め直したときに消す。ほかの会話の分には触れない
#[test]
fn the_temporary_files_of_an_erased_talk_are_removed() {
    let (house, live) = answered(&wmh(&[]), &kbp(&[]));
    let who = house.one("SELECT id FROM threads");
    let place = |kind: &str, who: &str| house.root.sky().join(kind).join(who);
    let other = place("scratch", "00000000000000000000000099");
    std::fs::create_dir_all(&other).unwrap();
    let held = place("scratch", &who).join("使用中");
    std::fs::create_dir_all(place("scratch", &who).join("深い")).unwrap();
    std::fs::write(&held, "一時の中身").unwrap();
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut open, 0);
    let file = open.open(&held).unwrap();
    let seen = look(&house)["seen"].clone();
    let told = erase(&house, &new_operation(), &seen, &[]);
    assert_eq!(told.status, 200, "{told:?}");
    assert!(!place("run", &who).exists());
    let left = "SELECT count(*) FROM notifications WHERE kind = 'erased_files_left'";
    if cfg!(windows) {
        assert_eq!((house.one(left), held.exists()), ("1".into(), true));
    }
    drop(file);
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();
    let end = std::time::Instant::now() + LIMIT;
    while place("scratch", &who).exists() {
        assert!(std::time::Instant::now() < end, "残っている");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(other.exists());
}
