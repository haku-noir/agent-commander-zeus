//! 同じ文字列を、3製品から消す画面の口（11章「秘密を消す」）。本物のサーバーと、偽の `wmh`・`kbp` で動かす。文字列は架空。

mod common;

use std::path::Path;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::{calls, script};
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
