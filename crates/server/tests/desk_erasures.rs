//! 同じ文字列を、3製品から消す画面の口（11章「秘密を消す」）。本物のサーバーと、偽の `wmh`・`kbp` で動かす。文字列は架空。

mod common;

use std::path::Path;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::{calls, script};
use acz_store::{BackupReason, SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::wmh::USER;

const KEY: &str = "hidden-word-77";
const LOOK: &str = "/api/v1/erasures/look";
const DOC: &str = "wmh:doc/00000000000000000000000071@1";
const ENTRY: &str = "kbp:entry/00000000000000000000000072";

/// 製品の答え。`found` は、参照と件数
fn told(found: &[(&str, u64)], outside: Value) -> Value {
    let found = found
        .iter()
        .map(|(reference, count)| json!({ "ref": reference, "field": "body", "count": count }));
    json!({ "data": { "found": found.collect::<Vec<_>>(), "erased": false, "pending": false,
        "backups_erased": 0, "outside": outside } })
}

fn dry(answer: Value) -> Value {
    json!({ "redact --dry-run": answer })
}

/// WMHとKBPをつないであり、一つの返答がある
fn house(said: &str, wmh: &Value, kbp: &Value) -> House {
    let kind = Kind::Claude;
    let script_ = kind.begin(Script::new()).with(text(said)).then("complete");
    let house = House::new(kind, &script_);
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let programs = ["wmh", "kbp"].map(|name| {
        let program = binary(&format!("fake-{name}"));
        format!("{name} = '{program}'\n")
    });
    let rest = rest.replace(
        "[programs]\n",
        &format!("[programs]\n{}", programs.concat()),
    );
    std::fs::write(house.at("conf/rest.toml"), rest).unwrap();
    house.sql(&format!(
        r#"INSERT INTO settings VALUES ('user_actor', '"{USER}"', 'x'), ('linked_products', '["kbp","wmh"]', 'x')"#
    ));
    script(&house.at("conf"), "wmh", wmh);
    script(&house.at("conf"), "kbp", kbp);
    house
}

fn look(house: &House) -> Value {
    let told = house.change("POST", LOOK, &json!({ "word": KEY }));
    assert_eq!(told.status, 200, "{told:?}");
    told.body
}

/// `redact` を呼ばれたもの
fn asked(house: &House, name: &str) -> Vec<Value> {
    let all = calls(&house.at("conf"), name).into_iter();
    all.filter(|call| call["operation"] == "redact").collect()
}

/// 消すように頼まれたもの。見るだけの呼び出しは除く
fn erasing(house: &House, name: &str) -> Vec<Value> {
    let all = asked(house, name).into_iter();
    all.filter(|call| !call["argv"].to_string().contains("--dry-run"))
        .collect()
}

/// データのどのファイルにも、文字列がない
#[track_caller]
fn assert_nowhere(folder: &Path) {
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            assert_nowhere(&path);
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let has = |part: &[u8]| part == KEY.as_bytes();
        assert!(!bytes.windows(KEY.len()).any(has), "{path:?}");
    }
}

/// 製品ごとに分けて示す。文字列は標準入力だけで渡し、利用者として読む。一緒に消えるものは、残るものと分ける
#[test]
fn acz_46_three_products_are_looked_at_and_shown_apart() {
    let outside = json!([
        { "kind": "source", "place": "acz:thread/00000000000000000000000001#turn=1", "at": null },
        { "kind": "original", "place": DOC, "at": null },
        { "kind": "backup_copy", "place": format!("保存場所 {KEY}"), "at": "2030-04-01T09:40:00.000Z" },
    ]);
    let wmh = dry(told(&[(DOC, 2), (DOC, 1)], json!([])));
    let house = house(
        &format!("鍵は {KEY} です"),
        &wmh,
        &dry(told(&[(ENTRY, 1)], outside)),
    );
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    let seen = look(&house);
    let of = |at: usize| &seen["products"][at];
    let brief = |at: usize| (of(at)["product"].clone(), of(at)["count"].clone());
    assert_eq!(
        [brief(0), brief(1), brief(2)],
        [("wmh", 3), ("kbp", 1), ("acz", 1)].map(|(name, count)| (json!(name), json!(count))),
        "{seen}"
    );
    assert_eq!(
        (&seen["whole"], &seen["needs_count"], &seen["needs"]),
        (&json!(true), &json!(false), &json!([]))
    );
    let outside = of(1)["outside"].as_array().unwrap().iter();
    let together: Vec<_> = outside.map(|one| one["together"].as_bool()).collect();
    assert_eq!(together, [Some(true), Some(true), Some(false)], "{seen}");
    assert_eq!(of(1)["outside"][2]["place"], json!("保存場所 ［消去］"));
    assert!(!seen.to_string().contains("redact` でも消す"), "{seen}");
    for name in ["wmh", "kbp"] {
        let all = asked(&house, name);
        let [call] = &all[..] else {
            panic!("{all:?}");
        };
        assert_eq!(call["input"], json!(KEY));
        let argv = call["argv"].to_string();
        for word in [
            "--dry-run",
            USER,
            "\"--for\",\"human\"",
            "\"--match\",\"-\"",
        ] {
            assert!(argv.contains(word), "{argv}");
        }
        assert!(!argv.contains(KEY) && !call["env"].to_string().contains(KEY));
    }
}

/// 読めない製品は、読めないと示す。見つからなかったとは言わない。わけにも、文字列は出ない
#[test]
fn acz_46_an_unread_product_is_never_shown_as_empty() {
    let none = dry(told(&[], json!([])));
    let house = house("何もない", &none, &none);
    let _live = house.start();
    assert_eq!(look(&house)["whole"], json!(true));
    let mut pending = told(&[], json!([]));
    pending["data"]["pending"] = json!(true);
    pending["data"]["remaining"] = json!(["使用中の控え"]);
    let mut odd = told(&[(DOC, 1)], json!([]));
    odd["data"]["found"][0]["count"] = json!("一つ");
    for (says, state) in [
        (
            json!({ "error": ["unavailable", format!("{KEY} を読めない")] }),
            "unavailable",
        ),
        (json!({ "raw": format!("壊れた返事 {KEY}") }), "unavailable"),
        (odd, "unavailable"),
        (pending, "read"),
    ] {
        script(&house.at("conf"), "wmh", &dry(says));
        let seen = look(&house);
        let one = &seen["products"][0];
        assert_eq!(
            (&one["state"], &seen["whole"]),
            (&json!(state), &json!(false)),
            "{seen}"
        );
        assert_eq!(one["count"].is_null(), state == "unavailable", "{seen}");
        assert!(!seen.to_string().contains(KEY), "{seen}");
    }
    // KBPだけにつなぎ、WMHの担当がなければ、名前で名乗る
    house.sql(
        r#"UPDATE settings SET value = '["kbp"]' WHERE key = 'linked_products'; DELETE FROM settings WHERE key = 'user_actor';
           INSERT INTO settings VALUES ('kbp_user', '"架空の利用者"', 'x')"#,
    );
    let unlinked = house.change(
        "POST",
        "/api/v1/products/wmh/unlink",
        &json!({ "operation": new_operation() }),
    );
    assert_eq!(unlinked.status, 200, "{unlinked:?}");
    // つないでいない製品の中は、一緒には消えない
    let left = json!([{ "kind": "original", "place": DOC, "at": null }]);
    script(&house.at("conf"), "kbp", &dry(told(&[], left)));
    let seen = look(&house);
    assert_eq!(seen["products"][0]["state"], json!("unlinked"), "{seen}");
    assert_eq!(
        seen["products"][1]["outside"][0]["together"],
        json!(false),
        "{seen}"
    );
    let last = asked(&house, "kbp").pop().unwrap();
    assert!(
        last["argv"].to_string().contains("name:架空の利用者"),
        "{last}"
    );
}

/// 見る途中で落ちても、読めない本文でも、使えない文字列でも、文字列はどこにも残らない
#[test]
fn acz_46_the_word_is_left_nowhere() {
    let echo = dry(json!({ "error": ["blocked", format!("{KEY} に当たる")] }));
    let house = house("何もない", &echo, &dry(json!({ "hang": true })));
    let live = house.start();
    for body in [
        json!({ "word": KEY, "more": KEY }),
        json!({ KEY: 1 }),
        json!({ "word": "x" }),
    ] {
        let told = house.change("POST", LOOK, &body);
        assert_eq!(told.status, 400, "{told:?}");
        assert!(!told.body.to_string().contains(KEY), "{told:?}");
    }
    assert!(asked(&house, "wmh").is_empty());
    std::thread::scope(|scope| {
        scope.spawn(|| house.post(Some(&house.key), LOOK, &json!({ "word": KEY })));
        let end = std::time::Instant::now() + LIMIT;
        while asked(&house, "kbp").is_empty() {
            assert!(std::time::Instant::now() < end, "{}", house.picture());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!live.said().contains(KEY));
        live.kill();
    });
    assert_nowhere(house.root.path());
}

const ALL: &str = "/api/v1/erasures";
const SIDES: &str = "SELECT ifnull(group_concat(product || ':' || state, ' '), '') FROM (SELECT * FROM erasures_elsewhere ORDER BY product = 'acz', product = 'kbp')";
const LEFT: &str = "SELECT count(*) FROM notifications WHERE kind = 'erasure_unfinished'";

/// 消した答え
fn erased(found: &[(&str, u64)]) -> Value {
    let mut told = told(found, json!([]));
    told["data"]["erased"] = json!(true);
    told["data"]["backups_erased"] = json!(2);
    told
}

fn ask(op: &str, seen: &Value) -> Value {
    json!({ "operation": op, "word": KEY, "seen": seen["seen"], "reason": "鍵を貼った" })
}

fn see_again(house: &House, op: &str) -> Value {
    let told = house.change("POST", LOOK, &json!({ "word": KEY, "of": op }));
    assert_eq!(told.status, 200, "{told:?}");
    told.body
}

fn resume(house: &House, op: &str, seen: &Value) -> Told {
    let body = json!({ "word": KEY, "seen": seen["seen"] });
    house.change("POST", &format!("{ALL}/{op}/resume"), &body)
}

/// 消し終えて、どれもこの様子になる
#[track_caller]
fn ends(house: &House, states: [&str; 3]) -> Value {
    let [wmh, kbp, acz] = states;
    house.until(SIDES, &format!("wmh:{wmh} kbp:{kbp} acz:{acz}"));
    let end = std::time::Instant::now() + LIMIT;
    loop {
        let one = house.get(ALL)["erasures"][0].clone();
        if one["now"].is_null() {
            return one;
        }
        assert!(std::time::Instant::now() < end, "{one}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// 話した会話のある家
fn talked(wmh: &Value, kbp: &Value) -> (House, Live) {
    let house = house(&format!("鍵は {KEY} です"), wmh, kbp);
    let live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    (house, live)
}

/// WMH、KBP、ACZの順に、同じ操作IDで消す。終わりにもう一度見て、また書かれていれば示す。送り直しても、二度は消さない
#[test]
fn acz_46_one_word_is_erased_from_three_products_in_order() {
    let some = told(&[(DOC, 3)], json!([]));
    let wmh = json!({ "redact --dry-run": [some, some, some, told(&[], json!([]))], "redact": erased(&[(DOC, 3)]) });
    // KBPでは、WMHで消した分の写しが先に減り、終わりには、また書かれている
    let (many, few) = (
        told(&[(ENTRY, 4)], json!([])),
        told(&[(ENTRY, 1)], json!([])),
    );
    let kbp = json!({ "redact --dry-run": [many, few, few, few], "redact": erased(&[(ENTRY, 1)]) });
    let (house, _live) = talked(&wmh, &kbp);
    let (seen, op) = (look(&house), new_operation());
    for _ in 0..2 {
        let told = house.change("POST", ALL, &ask(&op, &seen));
        assert_eq!(told.status, 200, "{told:?}");
    }
    let one = ends(&house, ["done"; 3]);
    let at = |at: usize| {
        one["products"][at]["updated_at"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(one["products"][2]["result"]["count"], json!(1), "{one}");
    assert!(at(0) <= at(2), "会話からは最後に消す: {one}");
    let again = |at: usize| one["products"][at]["result"]["again"].clone();
    assert_eq!((again(0), again(1)), (Value::Null, json!(1)), "{one}");
    for (name, count) in [("wmh", "3"), ("kbp", "1")] {
        let all = asked(&house, name);
        assert_eq!(
            all.len(),
            4,
            "見る、直前に見る、消す、終わりに見る: {all:?}"
        );
        let argv: Vec<_> = all[2]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let after = |word: &str| argv[argv.iter().position(|one| *one == word).unwrap() + 1];
        assert_eq!(
            (
                after("--count"),
                after("--op"),
                after("--reason"),
                after("--as")
            ),
            (count, op.as_str(), "鍵を貼った", USER)
        );
        assert!(!argv.join(" ").contains(KEY) && all[2]["input"] == json!(KEY));
    }
    assert_nowhere(house.root.path());
    assert_eq!(house.one(LEFT), "0");
}

/// 打ち間違い、わけに混ざった文字列、見られなかった製品では、どの製品も呼ばずに断る
#[test]
fn acz_46_nothing_starts_when_it_is_not_what_was_seen() {
    let bad = dry(json!({ "error": ["unavailable", "架空のわけ"] }));
    let (house, _live) = talked(&bad, &dry(told(&[], json!([]))));
    let seen = look(&house);
    let before = asked(&house, "kbp").len();
    let with = |name: &str, value: Value| {
        let mut body = ask(&new_operation(), &seen);
        body[name] = value;
        house.change("POST", ALL, &body)
    };
    for (told, status, error) in [
        (with("word", json!("hidden-word-78")), 409, "conflict"),
        (with("seen", json!(new_operation())), 409, "conflict"),
        (
            with("reason", json!("HIDDEN-WORD を貼った")),
            400,
            "invalid_input",
        ),
        (with("reason", json!(" ")), 400, "invalid_input"),
        (
            with("accept", json!(["accept_unreachable"])),
            409,
            "blocked",
        ),
    ] {
        assert_eq!(
            (told.status, &told.body["error"]),
            (status, &json!(error)),
            "{told:?}"
        );
    }
    assert_eq!(
        with("accept", json!([])).body["needs"],
        json!(["wmh_unread"])
    );
    assert_eq!(asked(&house, "kbp").len(), before);
    assert_eq!(house.one(SIDES), "");
    // 承知すれば、ほかを先に消す。見られなかった製品は、残る
    assert_eq!(with("accept", json!(["wmh_unread"])).status, 200);
    script(
        &house.at("conf"),
        "kbp",
        &json!({ "redact --dry-run": told(&[], json!([])), "redact": erased(&[]) }),
    );
    house.until(LEFT, "1");
    assert!(
        house.one(SIDES).starts_with("wmh:waiting "),
        "{}",
        house.one(SIDES)
    );
    assert_nowhere(house.root.path());
}

/// 途中で落ちたら、済んだものと残りを示す。自動では続けない。文字列を入れ直すと、残りだけを続け、消えたのか文字列が違うのか
/// 分からなければ、そう示す
#[test]
fn acz_46_a_crash_between_products_is_told_and_resumed() {
    let wmh =
        json!({ "redact --dry-run": told(&[(DOC, 1)], json!([])), "redact": erased(&[(DOC, 1)]) });
    let some = told(&[(ENTRY, 1)], json!([]));
    let (house, live) = talked(
        &wmh,
        &json!({ "redact --dry-run": some, "redact": { "hang": true } }),
    );
    let op = new_operation();
    let told_ = house.change("POST", ALL, &ask(&op, &look(&house)));
    assert_eq!(told_.status, 200, "{told_:?}");
    house.until(SIDES, "wmh:done kbp:unknown acz:waiting");
    let end = std::time::Instant::now() + LIMIT;
    while asked(&house, "kbp").len() < 3 {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let one = house.get(ALL)["erasures"][0].clone();
    assert_eq!(one["now"], json!("kbp"), "{one}");
    let other = house.change("POST", ALL, &ask(&new_operation(), &look(&house)));
    assert_eq!(other.body["error"], json!("blocked"), "同時には一つだけ");
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    let none = told(&[], json!([]));
    script(
        &house.at("conf"),
        "kbp",
        &json!({ "redact --dry-run": none, "redact": none }),
    );
    let calls = asked(&house, "wmh").len();
    let _live = house.start();
    assert_eq!(
        (house.one(LEFT), house.one(SIDES)),
        ("1".into(), "wmh:done kbp:unknown acz:waiting".into())
    );
    assert_eq!(asked(&house, "wmh").len(), calls, "自動では続けない");

    let stale = resume(&house, &op, &look(&house));
    assert_eq!(
        stale.status, 409,
        "続きとして見たものだけを受ける: {stale:?}"
    );
    let seen = see_again(&house, &op);
    let before = &seen["products"][1];
    assert_eq!(
        (
            &before["before"]["state"],
            &before["before"]["shown"],
            &before["count"]
        ),
        (&json!("unknown"), &json!(1), &json!(0))
    );
    assert_eq!(before["unsure"], Value::Null, "呼べば分かる: {seen}");
    let calls = erasing(&house, "wmh").len();
    assert_eq!(resume(&house, &op, &seen).status, 200);
    // 答えにも何もない。行われておらず、違う文字列で操作IDを使ったのかもしれないので、終わったことにしない
    let one = ends(&house, ["done", "unknown", "done"]);
    let result = &one["products"][1]["result"];
    assert_eq!(result["unsure"], json!(true), "{one}");
    assert!(
        result["why"].as_str().unwrap().contains("新しい消去"),
        "{one}"
    );
    assert_eq!(one["products"][2]["result"]["unsure"], Value::Null, "{one}");
    assert_eq!(erasing(&house, "kbp").len(), 2, "落ちる前と、呼び直し");
    assert_eq!(erasing(&house, "wmh").len(), calls, "済んだ製品は呼ばない");
    let last = erasing(&house, "kbp").pop().unwrap();
    assert!(
        last["argv"].to_string().contains("鍵を貼った"),
        "わけは初めのもの: {last}"
    );
    assert_nowhere(house.root.path());
}

/// どれかが断られても、分からなくても、残りがあっても、次へ進む。見せた時と違えば消さない。短い文字列では、減っても消さない
#[test]
fn acz_46_each_failure_is_told_and_the_rest_goes_on() {
    let some = told(&[(DOC, 2)], json!([]));
    let mut pending = erased(&[(ENTRY, 1)]);
    pending["data"]["pending"] = json!(true);
    pending["data"]["remaining"] = json!(["使用中の控え"]);
    let refused = |code: &str| json!({ "error": [code, format!("{KEY} は消せない")] });
    let (grown, less) = (told(&[(DOC, 3)], json!([])), told(&[(DOC, 1)], json!([])));
    let fine = json!({ "redact --dry-run": told(&[], json!([])), "redact": erased(&[]) });
    for (wmh, first, kbp, second) in [
        (
            json!({ "redact --dry-run": some, "redact": refused("not_permitted") }),
            "refused",
            json!({ "redact --dry-run": told(&[(ENTRY, 1)], json!([])), "redact": pending }),
            "pending",
        ),
        (
            json!({ "redact --dry-run": some, "redact": { "raw": KEY } }),
            "unknown",
            fine.clone(),
            "done",
        ),
        (
            json!({ "redact --dry-run": some, "redact": refused("busy") }),
            "waiting",
            fine.clone(),
            "done",
        ),
        (
            json!({ "redact --dry-run": some, "redact": refused("blocked") }),
            "changed",
            fine.clone(),
            "done",
        ),
        (
            json!({ "redact --dry-run": [some, grown], "redact": erased(&[]) }),
            "changed",
            fine.clone(),
            "done",
        ),
    ] {
        let (house, _live) = talked(&wmh, &kbp);
        let told_ = house.change("POST", ALL, &ask(&new_operation(), &look(&house)));
        assert_eq!(told_.status, 200, "{told_:?}");
        let one = ends(&house, [first, second, "done"]);
        assert!(one["products"][0]["result"]["why"].is_string(), "{one}");
        assert!(!one.to_string().contains(KEY), "{one}");
        assert_eq!(
            one.to_string().contains("管理者と、その文章を書いた人"),
            first == "refused"
        );
        assert_eq!(
            one.to_string().contains("使用中の控え"),
            second == "pending"
        );
        house.until(LEFT, "1");
        assert_nowhere(house.root.path());
    }
    let (house, _live) = talked(
        &json!({ "redact --dry-run": [some, less], "redact": erased(&[]) }),
        &fine,
    );
    let short = |seen: &Value| json!({ "operation": new_operation(), "word": "です", "seen": seen["seen"], "reason": "わけ" });
    let seen = house.change("POST", LOOK, &json!({ "word": "です" })).body;
    assert_eq!(seen["needs_count"], json!(true), "{seen}");
    assert_eq!(house.change("POST", ALL, &short(&seen)).status, 200);
    ends(&house, ["changed", "done", "done"]);
}

/// ACZの消去が途中で止まった。違う文字列では「済んだ」と言わず、画面での続け方を示す。同じ文字列で新しく始めれば、止まった
/// 分も終わる
#[test]
fn acz_46_a_stopped_erasure_is_never_taken_for_a_finished_one() {
    let fine = json!({ "redact --dry-run": told(&[], json!([])), "redact": erased(&[]) });
    // 落とすより先に終わることもあるので、止まるまで、作り直す
    for _ in 0..10 {
        let (house, live) = talked(&fine, &fine);
        live.kill();
        house.sql("UPDATE meta SET crashed_at = NULL");
        let mut writer = Writer::open(&house.root, SystemSource).unwrap();
        for _ in 0..8 {
            writer
                .start_backup(None, BackupReason::Daily)
                .unwrap()
                .finish()
                .unwrap();
        }
        drop(writer);
        let live = house.start();
        let op = new_operation();
        assert_eq!(
            house.change("POST", ALL, &ask(&op, &look(&house))).status,
            200
        );
        let mark = house.root.sky().join("erasing.json");
        while !mark.exists() && house.one(SIDES) != "wmh:done kbp:done acz:done" {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        live.kill();
        if !mark.exists() || house.one(SIDES) != "wmh:done kbp:done acz:unknown" {
            continue;
        }
        house.sql("UPDATE meta SET crashed_at = NULL");
        let _live = house.start();
        let other = |path: &str, body: Value| {
            let told = house.change("POST", path, &body);
            assert_eq!(told.status, 200, "{told:?}");
            told.body
        };
        let word = "一番";
        let seen = other(LOOK, json!({ "word": word, "of": op }));
        other(
            &format!("{ALL}/{op}/resume"),
            json!({ "word": word, "seen": seen["seen"] }),
        );
        let one = ends(&house, ["done", "done", "refused"]);
        let why = one["products"][2]["result"]["why"].as_str().unwrap();
        assert!(why.contains("新しい消去") && !why.contains("--"), "{one}");
        other(ALL, ask(&new_operation(), &look(&house)));
        house.until(
            "SELECT count(*) FROM erasures_elsewhere WHERE state = 'done'",
            "5",
        );
        assert!(!mark.exists());
        assert_nowhere(house.root.path());
        return;
    }
    panic!("一度も、途中で止まらない");
}

/// 文章ではない添付は、消すかを利用者が選べるように、名前と会話を付けて示す。名前の中の文字列は伏せる
#[test]
fn acz_46_attachments_that_are_not_text_are_named() {
    let none = dry(told(&[], json!([])));
    let house = house("何もない", &none, &none);
    let _live = house.start();
    let put = |name: &str, body: &[u8]| {
        let path = house.thread("attachments");
        let operation = new_operation();
        let url = format!(
            "http://127.0.0.1:{}{path}?operation={operation}&name={name}",
            house.port()
        );
        let request = ureq::post(&url).set("Authorization", &format!("Bearer {}", house.key));
        let answer = request.send_bytes(body).unwrap();
        assert_eq!(answer.status(), 200);
    };
    let png: &[u8] = b"\x89PNG\r\n\x1a\n\0\0";
    put("plan.png", png);
    put(&format!("{KEY}.png"), &[png, KEY.as_bytes()].concat());
    let seen = look(&house);
    assert!(!seen.to_string().contains(KEY), "{seen}");
    let talk = house.thread("");
    let talk = talk.rsplit('/').next().unwrap();
    let mut all: Vec<_> = seen["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            (
                one["name"].as_str().unwrap_or_default().to_owned(),
                one["thread"].clone(),
                one["found"].clone(),
            )
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        all,
        [
            ("plan.png".to_owned(), json!(talk), json!(false)),
            ("［消去］.png".to_owned(), json!(talk), json!(true)),
        ],
        "{seen}"
    );
}

/// 続きの返事が、前に示した「届かない所」を落としても、記録には残す。返事が届かなくても、直前に見た分が残る。なくなったと分かる
/// 種類だけを外す
#[test]
fn acz_46_what_was_shown_as_left_is_never_lost() {
    let left = |kind: &str, place: &str| json!({ "kind": kind, "place": place, "at": null });
    let doc = left("original", &format!("記録 {KEY}"));
    let all = json!([doc, left("broken", "broken-1"), left("original", DOC)]);
    let some = told(&[(ENTRY, 1)], all.clone());
    let mut pending = erased(&[(ENTRY, 1)]);
    pending["data"]["pending"] = json!(true);
    pending["data"]["outside"] = all;
    // 印は、今の返事にないものだけに付く
    let places = |one: &Value| {
        let all = one["products"][1]["result"]["outside"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let brief = |one: &Value| {
            format!(
                "{}{}",
                one["place"].as_str().unwrap(),
                if one["earlier"] == true {
                    "（前）"
                } else {
                    ""
                }
            )
        };
        all.iter().map(brief).collect::<Vec<_>>().join(" ")
    };
    let (doc, earlier) = (
        format!("記録 ［消去］ broken-1 {DOC}"),
        format!("記録 ［消去］（前） {DOC}（前）"),
    );
    let fine = json!({ "redact --dry-run": told(&[], json!([])), "redact": erased(&[]) });
    for (answer, state) in [
        (pending, "pending"),
        (json!({ "raw": "壊れた返事" }), "unknown"),
        (json!({ "hang": true }), "unknown"),
    ] {
        let hangs = answer["hang"] == true;
        let (house, mut live) = talked(
            &fine,
            &json!({ "redact --dry-run": some, "redact": answer }),
        );
        let op = new_operation();
        assert_eq!(
            house.change("POST", ALL, &ask(&op, &look(&house))).status,
            200
        );
        if hangs {
            // 返事の前に落ちた。呼ぶ前に書いた分が残る
            house.until(SIDES, "wmh:done kbp:unknown acz:waiting");
            live.kill();
            house.sql("UPDATE meta SET crashed_at = NULL");
            live = house.start();
            assert_eq!(places(&house.get(ALL)["erasures"][0]), doc);
        } else {
            let one = ends(&house, ["done", state, "done"]);
            let want = match state {
                "pending" => doc.clone(),
                _ => format!("記録 ［消去］（前） broken-1（前） {DOC}（前）"),
            };
            assert_eq!(
                places(&one),
                want,
                "答えがなければ、何もなくなったとは言わない"
            );
        }
        // 続きの返事には、どれもない。もう一度続けても、残る
        script(
            &house.at("conf"),
            "kbp",
            &json!({ "redact --dry-run": told(&[], json!([])), "redact": erased(&[(ENTRY, 1)]) }),
        );
        let called = erasing(&house, "kbp").len();
        assert_eq!(resume(&house, &op, &see_again(&house, &op)).status, 200);
        // 呼び直すと、最初の結果が返るので、消えたと分かる
        let one = ends(&house, ["done"; 3]);
        assert_eq!(erasing(&house, "kbp").len(), called + 1);
        assert_eq!(places(&one), earlier);
        assert_nowhere(house.root.path());
        drop(live);
    }
}

const OTHER: &str = "another-word-88";

/// 続きを、`word` で見直してから送る。見た結果を返す
fn go_on(house: &House, op: &str, word: &str) -> Value {
    let seen = house.change("POST", LOOK, &json!({ "word": word, "of": op }));
    assert_eq!(seen.status, 200, "{seen:?}");
    let body = json!({ "word": word, "seen": seen.body["seen"] });
    let told = house.change("POST", &format!("{ALL}/{op}/resume"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    seen.body
}

/// 消し始めて、`states` になる
fn begin(house: &House, accept: Value, states: [&str; 3]) -> String {
    let op = new_operation();
    let mut body = ask(&op, &look(house));
    body["accept"] = accept;
    let told = house.change("POST", ALL, &body);
    assert_eq!(told.status, 200, "{told:?}");
    ends(house, states);
    op
}

/// 一つの製品だけが断った後に、違う文字列で続けても、その製品を呼ばず、終わったことにしない。操作IDを使わないので、正しい文字列で
/// 続ければ消える
#[test]
fn acz_46_a_wrong_word_never_finishes_what_was_not_erased() {
    let none = told(&[], json!([]));
    for (at, name, place) in [(0, "wmh", DOC), (1, "kbp", ENTRY)] {
        let some = told(&[(place, 3)], json!([]));
        let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
        // 初めの件数が分かっているとき、初めに見られなかったとき
        for (first, accept, shown) in [
            (
                json!({ "redact --dry-run": some, "redact": { "error": ["busy", "架空のわけ"] } }),
                json!([]),
                json!(3),
            ),
            (
                dry(json!({ "error": ["busy", "架空のわけ"] })),
                json!([format!("{name}_unread")]),
                Value::Null,
            ),
        ] {
            let both = |one: &Value| match at {
                0 => (one.clone(), fine.clone()),
                _ => (fine.clone(), one.clone()),
            };
            let (wmh, kbp) = both(&first);
            let (house, _live) = talked(&wmh, &kbp);
            let mut states = ["done"; 3];
            states[at] = "waiting";
            let op = begin(&house, accept, states);
            let called = erasing(&house, name).len();
            let set = |one: Value| script(&house.at("conf"), name, &one);

            set(json!({ "redact --dry-run": none, "redact": none }));
            let seen = go_on(&house, &op, OTHER);
            let side = &seen["products"][at];
            assert_eq!(
                (&side["unsure"], &side["count"], &side["before"]["shown"]),
                (&json!(true), &json!(0), &shown),
                "{seen}"
            );
            let one = ends(&house, states);
            let result = &one["products"][at]["result"];
            assert_eq!(result["unsure"], json!(true), "{one}");
            assert!(
                result["why"].as_str().unwrap().contains("違う文字列"),
                "{one}"
            );
            assert_eq!(erasing(&house, name).len(), called, "{name} を呼ばない");
            house.until(
                "SELECT count(*) > 1 FROM notifications WHERE kind = 'erasure_unfinished'",
                "1",
            );

            set(json!({ "redact --dry-run": some, "redact": erased(&[(place, 3)]) }));
            let seen = go_on(&house, &op, KEY);
            assert_eq!(seen["products"][at]["unsure"], Value::Null, "{seen}");
            let one = ends(&house, ["done"; 3]);
            assert_eq!(
                one["products"][at]["result"]["unsure"],
                Value::Null,
                "{one}"
            );
            assert_eq!(erasing(&house, name).last().unwrap()["input"], json!(KEY));
        }
    }
}

/// 返事だけが届かず、実は消えていた。どの文字列で続けても、最初の結果が返るので、済んだと分かる
#[test]
fn acz_46_a_lost_answer_is_settled_by_asking_again() {
    let none = told(&[], json!([]));
    let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
    for (at, name, place) in [(0, "wmh", DOC), (1, "kbp", ENTRY)] {
        for word in [KEY, OTHER] {
            let lost = json!({ "redact --dry-run": told(&[(place, 2)], json!([])), "redact": { "raw": "" } });
            let (wmh, kbp) = if at == 0 {
                (lost, fine.clone())
            } else {
                (fine.clone(), lost)
            };
            let (house, _live) = talked(&wmh, &kbp);
            let mut states = ["done"; 3];
            states[at] = "unknown";
            let op = begin(&house, json!([]), states);
            let first = json!({ "redact --dry-run": none, "redact": erased(&[(place, 2)]) });
            script(&house.at("conf"), name, &first);
            go_on(&house, &op, word);
            let one = ends(&house, ["done"; 3]);
            let result = &one["products"][at]["result"];
            assert_eq!(
                (&result["unsure"], &result["count"]),
                (&Value::Null, &json!(2)),
                "{one}"
            );
        }
    }
}

/// 行われておらず、違う文字列で操作IDを使ってしまった。正しい文字列で続けても、呼ばず、消えたことにしない。新しい消去で消える
#[test]
fn acz_46_a_used_operation_is_never_taken_for_done() {
    let none = told(&[], json!([]));
    let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
    for (at, name, place) in [(0, "wmh", DOC), (1, "kbp", ENTRY)] {
        let some = told(&[(place, 2)], json!([]));
        let lost = json!({ "redact --dry-run": some, "redact": { "raw": "" } });
        let (wmh, kbp) = if at == 0 {
            (lost, fine.clone())
        } else {
            (fine.clone(), lost)
        };
        let (house, _live) = talked(&wmh, &kbp);
        let mut states = ["done"; 3];
        states[at] = "unknown";
        let op = begin(&house, json!([]), states);
        script(
            &house.at("conf"),
            name,
            &json!({ "redact --dry-run": none, "redact": none }),
        );
        go_on(&house, &op, OTHER);
        let one = ends(&house, states);
        assert_eq!(
            one["products"][at]["result"]["unsure"],
            json!(true),
            "{one}"
        );
        let called = erasing(&house, name).len();
        assert_eq!(called, 2, "一度だけ、呼び直す");

        // 相手は、もう使った操作IDなので断る。前は、これを「消し終えた後に、また書かれた」と読んで、済んだとしていた
        script(
            &house.at("conf"),
            name,
            &json!({ "redact --dry-run": some, "redact": { "error": ["op_mismatch", "架空のわけ"] } }),
        );
        let seen = go_on(&house, &op, KEY);
        assert_eq!(
            seen["products"][at]["unsure"],
            json!(true),
            "続けても呼ばない: {seen}"
        );
        let one = ends(&house, states);
        let result = &one["products"][at]["result"];
        assert_eq!(result["unsure"], json!(true), "{one}");
        assert!(
            result["why"].as_str().unwrap().contains("新しい消去"),
            "{one}"
        );
        assert_eq!(erasing(&house, name).len(), called, "呼ばない");

        script(
            &house.at("conf"),
            name,
            &json!({ "redact --dry-run": some, "redact": erased(&[(place, 2)]) }),
        );
        // 前の操作の、使ってしまった製品だけが残る
        let new = house.change("POST", ALL, &ask(&new_operation(), &look(&house)));
        assert_eq!(new.status, 200, "{new:?}");
        let done = "SELECT count(*) FROM erasures_elsewhere WHERE state = 'done'";
        house.until(done, "5");
        assert_eq!(erasing(&house, name).len(), called + 1);
    }
}

/// 見てから消すまでに、写しが減った。減っただけなら、数え直して消す。増えていれば消さず、短い文字列では、減っていても止める
#[test]
fn acz_46_copies_that_go_away_meanwhile_do_not_stop_the_erasure() {
    let some = |count| told(&[(ENTRY, count)], json!([]));
    let none = told(&[], json!([]));
    let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
    let blocked = json!({ "error": ["blocked", "架空のわけ"] });
    // 見る、直前に見る、断られる、数え直す、もう一度直前に見る、消す、終わりに見る
    for (now, word, state, calls) in [
        (1, KEY, "done", 2),
        (3, KEY, "changed", 1),
        (1, "です", "changed", 1),
        (2, KEY, "changed", 1),
    ] {
        let dry = [
            some(2),
            some(2),
            none.clone(),
            some(now),
            some(now),
            none.clone(),
            none.clone(),
        ];
        let gone = &none;
        let kbp = json!({ "redact --dry-run": dry, "redact": [gone, gone, blocked, gone, gone, erased(&[(ENTRY, now)])] });
        let (house, _live) = talked(&fine, &kbp);
        let seen = house.change("POST", LOOK, &json!({ "word": word })).body;
        let body = json!({ "operation": new_operation(), "word": word, "seen": seen["seen"], "reason": "わけ" });
        assert_eq!(house.change("POST", ALL, &body).status, 200);
        ends(&house, ["done", state, "done"]);
        assert_eq!(erasing(&house, "kbp").len(), calls, "{now} {word}");
    }
}

/// ACZの分も同じ。途中で落ちて、まだのものを、違う文字列では終わらせない
#[test]
fn acz_46_a_wrong_word_leaves_the_part_of_acz_too() {
    let some = told(&[(ENTRY, 1)], json!([]));
    let none = told(&[], json!([]));
    let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
    let hang = json!({ "redact --dry-run": some, "redact": { "hang": true } });
    let (house, live) = talked(&fine, &hang);
    let op = new_operation();
    assert_eq!(
        house.change("POST", ALL, &ask(&op, &look(&house))).status,
        200
    );
    house.until(SIDES, "wmh:done kbp:unknown acz:waiting");
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    script(
        &house.at("conf"),
        "kbp",
        &json!({ "redact --dry-run": none, "redact": { "error": ["busy", "架空のわけ"] } }),
    );
    let _live = house.start();
    // 呼んだかもしれないと書いて落ちていても、自分のDBに記録がなければ、行っていない。操作IDを使わずに残す
    for before in ["waiting", "unknown"] {
        house.sql(&format!(
            "UPDATE erasures_elsewhere SET state = '{before}', result = NULL WHERE product = 'acz'"
        ));
        let seen = go_on(&house, &op, OTHER);
        assert_eq!(seen["products"][2]["unsure"], json!(true), "{seen}");
        let one = ends(&house, ["done", "unknown", "waiting"]);
        assert_eq!(one["products"][2]["result"]["unsure"], json!(true), "{one}");
    }
    assert_eq!(
        house.one("SELECT count(*) FROM erasures"),
        "0",
        "ACZも、操作IDを使っていない"
    );
    script(
        &house.at("conf"),
        "kbp",
        &json!({ "redact --dry-run": some, "redact": erased(&[(ENTRY, 1)]) }),
    );
    go_on(&house, &op, KEY);
    ends(&house, ["done"; 3]);
    assert_nowhere(house.root.path());
}

/// ACZが消し終えて、そう書く前に落ちた。自分のDBに記録があるので、どの文字列で続けても、済んだと分かる
#[test]
fn acz_46_what_acz_erased_is_known_from_its_own_record() {
    let none = told(&[], json!([]));
    let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
    for word in [OTHER, KEY] {
        let (house, _live) = talked(&fine, &fine);
        let op = new_operation();
        let args = [
            "redact",
            "--match",
            "-",
            "--as",
            USER,
            "--reason",
            "鍵を貼った",
            "--op",
            &op,
            "--json",
        ];
        let (code, out, err) = house.acz_with(&args, &[("ACZ_FOR", "human")], KEY);
        assert_eq!(code, Some(0), "{out}{err}");
        house.sql(&format!("INSERT INTO erasures_elsewhere (op_id, product, state, shown, reason, at, updated_at)
            VALUES ('{op}', 'acz', 'unknown', 1, '鍵を貼った', '2030-01-01T00:00:00.000Z', '2030-01-01T00:00:00.000Z')"));
        let seen = go_on(&house, &op, word);
        assert_eq!(seen["products"][2]["unsure"], Value::Null, "{seen}");
        house.until(SIDES, "acz:done");
        let one = house.get(ALL)["erasures"][0].clone();
        let result = &one["products"][0]["result"];
        assert_eq!(
            (&result["count"], &result["unsure"]),
            (&json!(1), &Value::Null),
            "{one}"
        );
    }
}

/// 呼ぶかは、見直したときの件数で決める。同じ回で、前の製品を消して写しがなくなったものは、呼んで終わらせる。終わりまで探せて
/// いなければ呼ぶが、答えにも何もなければ、終わったことにしない
#[test]
fn acz_46_what_went_away_with_its_source_is_finished() {
    let busy = |place| json!({ "redact --dry-run": told(&[(place, 2)], json!([])), "redact": { "error": ["busy", "架空のわけ"] } });
    let none = told(&[], json!([]));
    let mut unread = none.clone();
    unread["data"]["pending"] = json!(true);
    for (looks, answer, state, unsure) in [
        // 見直したときはあり、直前にはない
        (
            [told(&[(ENTRY, 2)], json!([])), none.clone()],
            none.clone(),
            "done",
            Value::Null,
        ),
        (
            [unread.clone(), unread.clone()],
            none.clone(),
            "unknown",
            json!(true),
        ),
        // 違う文字列で使った操作IDと、消し終えた後にまた書かれたのを、区別できない
        (
            [
                told(&[(ENTRY, 2)], json!([])),
                told(&[(ENTRY, 2)], json!([])),
            ],
            json!({ "error": ["op_mismatch", "架空のわけ"] }),
            "refused",
            Value::Null,
        ),
    ] {
        let (house, _live) = talked(&busy(DOC), &busy(ENTRY));
        let op = begin(&house, json!([]), ["waiting", "waiting", "done"]);
        script(
            &house.at("conf"),
            "wmh",
            &json!({ "redact --dry-run": told(&[(DOC, 2)], json!([])), "redact": erased(&[(DOC, 2)]) }),
        );
        // 答えは、前の回も合わせて、呼ばれた順
        let mut dry = vec![none.clone(); asked(&house, "kbp").len()];
        dry.extend(looks);
        script(
            &house.at("conf"),
            "kbp",
            &json!({ "redact --dry-run": dry, "redact": answer }),
        );
        go_on(&house, &op, KEY);
        let one = ends(&house, ["done", state, "done"]);
        let result = &one["products"][1]["result"];
        assert_eq!(result["unsure"], unsure, "{one}");
        assert_eq!(erasing(&house, "kbp").len(), 2, "呼ぶ");
        if state == "refused" {
            assert!(
                result["why"].as_str().unwrap().contains("新しい消去"),
                "{one}"
            );
            assert_eq!(result["again"], Value::Null, "{one}");
        }
    }
}

/// 片付けが残っていた製品は、見つからなくても呼ぶ。最初の結果が返れば終わり、何も返らなければ、残っているままにする
#[test]
fn acz_46_a_pending_product_is_asked_even_when_nothing_is_found() {
    let none = told(&[], json!([]));
    let fine = json!({ "redact --dry-run": none, "redact": erased(&[]) });
    let mut pending = erased(&[(ENTRY, 1)]);
    pending["data"]["pending"] = json!(true);
    for (answer, state) in [(erased(&[(ENTRY, 1)]), "done"), (none.clone(), "pending")] {
        let first =
            json!({ "redact --dry-run": told(&[(ENTRY, 1)], json!([])), "redact": pending });
        let (house, _live) = talked(&fine, &first);
        let op = begin(&house, json!([]), ["done", "pending", "done"]);
        script(
            &house.at("conf"),
            "kbp",
            &json!({ "redact --dry-run": none, "redact": answer }),
        );
        let seen = go_on(&house, &op, KEY);
        assert_eq!(seen["products"][1]["unsure"], Value::Null, "{seen}");
        let one = ends(&house, ["done", state, "done"]);
        assert_eq!(
            one["products"][1]["result"]["unsure"] == true,
            state == "pending",
            "{one}"
        );
        assert_eq!(erasing(&house, "kbp").len(), 2);
    }
}

/// 終わらない消去は、残っているかもしれないと知って閉じられる。様子は変えず、一覧の口には残り、起動しても知らせない。
/// 消している間は断る
#[test]
fn acz_46_an_unfinished_erasure_is_closed_by_the_user() {
    let some = told(&[(ENTRY, 1)], json!([]));
    let mut pending = erased(&[(ENTRY, 1)]);
    pending["data"]["pending"] = json!(true);
    pending["data"]["remaining"] = json!(["使用中の控え"]);
    let mut slow = erased(&[(DOC, 1)]);
    slow["wait_ms"] = json!(5000);
    // WMHは、終わりにもう一度見たときには、残っていない
    let found = told(&[(DOC, 1)], json!([]));
    let dry = json!([found, found, found, told(&[], json!([]))]);
    let (house, mut live) = talked(
        &json!({ "redact --dry-run": dry, "redact": slow }),
        &json!({ "redact --dry-run": some, "redact": pending }),
    );
    let op = new_operation();
    let close = |op: &str| house.change("POST", &format!("{ALL}/{op}/close"), &json!({}));
    assert_eq!(
        house.change("POST", ALL, &ask(&op, &look(&house))).status,
        200
    );
    let running = close(&op);
    assert_eq!(running.body["error"], json!("blocked"), "{running:?}");
    ends(&house, ["done", "pending", "done"]);
    assert_eq!(close(&new_operation()).body["error"], json!("not_found"));
    for _ in 0..2 {
        let told = close(&op);
        assert_eq!(told.status, 200, "{told:?}");
    }
    let one = ends(&house, ["done", "pending", "done"]);
    let closed: Vec<_> = (0..3)
        .map(|at| one["products"][at]["result"]["closed"] == json!(true))
        .collect();
    assert_eq!(
        closed,
        [false, true, false],
        "済んだ製品には付けない: {one}"
    );
    let kept = &one["products"][1]["result"]["remaining"];
    assert_eq!(kept, &json!(["使用中の控え"]), "{one}");
    // 起動しても、知らせない。知らせは様子の時刻ごとに一度なので、時刻を進めて、まだ知らせていない形にする
    let told = house.one(LEFT);
    live.kill();
    house.sql("UPDATE erasures_elsewhere SET updated_at = '2030-04-01T00:00:00.000Z'; UPDATE meta SET crashed_at = NULL");
    live = house.start();
    assert_eq!(house.get(ALL)["erasures"].as_array().unwrap().len(), 1);
    assert_eq!(house.one(LEFT), told);
    drop(live);
}
