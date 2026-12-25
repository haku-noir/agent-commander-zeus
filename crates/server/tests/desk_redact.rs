//! 秘密を消す、端末の口。本物のサーバーと `acz` で確かめる。会話も鍵も架空。

mod common;

use std::path::Path;

use acz_fake_provider::harness::Script;
use acz_store::{BackupReason, SystemSource, Ulid, Writer};
use rusqlite::Connection;
use serde_json::{Value, json};

use common::live::*;

const KEY: &str = "hidden-word-77";
const USER: &str = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";
const PERSON: (&str, &str) = ("ACZ_FOR", "human");

/// 利用者として消す。終了コードと答え。標準出力にも標準エラーにも、文字列は出ない。
#[track_caller]
fn redact(house: &House, word: &str, more: &[&str]) -> (Option<i32>, Value) {
    let args = [&["redact", "--match", "-", "--as", USER, "--json"], more].concat();
    let (code, out, err) = house.acz_with(&args, &[PERSON], word);
    assert!(!out.contains(KEY) && !err.contains(KEY), "{out}{err}");
    let read = serde_json::from_str(&out);
    (code, read.unwrap_or_else(|_| panic!("{out}{err}")))
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for file in std::fs::read_dir(from).unwrap() {
        let path = file.unwrap().path();
        let to = to.join(path.file_name().unwrap());
        match path.is_dir() {
            true => copy(&path, &to),
            false => _ = std::fs::copy(&path, &to).unwrap(),
        }
    }
}

/// データの、圧縮していないどのファイルにもない。
#[track_caller]
fn assert_gone(folder: &Path) {
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            assert_gone(&path);
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let has = |part: &[u8]| part == KEY.as_bytes();
        assert!(!bytes.windows(KEY.len()).any(has), "{path:?}");
    }
}

/// サーバーに頼んでも、止まっていて直に行っても、同じ答えになる。件数、断り、送り直し、見つからないとき
#[test]
fn the_answers_are_the_same_with_and_without_the_server() {
    let kind = Kind::Claude;
    let said = format!("鍵は {KEY} と {KEY} です");
    let script = kind.begin(Script::new()).with(text(&said));
    let house = House::new(kind, &script.then("complete"));
    let live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    live.kill();
    house.sql("INSERT INTO turn_files SELECT thread_id, number, 'a.txt' FROM turns");
    std::fs::write(house.at("work/a.txt"), KEY).unwrap();
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    for _ in 0..2 {
        let started = writer.start_backup(None, BackupReason::Daily).unwrap();
        started.finish().unwrap();
    }
    drop(writer);
    // 写しには、サーバーがない
    let alone = house.at("alone");
    copy(house.root.path(), &alone);
    let live = house.start();

    let place = alone.to_string_lossy().into_owned();
    let both = |word: &str, more: &[&str]| {
        let asked = redact(&house, word, more);
        let direct = redact(&house, word, &[more, &["--data", &place]].concat());
        assert_eq!(asked, direct, "{more:?}");
        asked
    };
    let (op, other, short) = (new_operation(), new_operation(), new_operation());
    let (_, seen) = both(KEY, &["--op", &op, "--dry-run"]);
    let count = seen["data"]["found"][0]["count"].as_u64().unwrap();
    assert!(count >= 2, "{seen}");
    let (code, refused) = both(KEY, &["--op", &op, "--count", "1"]);
    assert_eq!(
        (code, &refused["error"]["code"]),
        (Some(1), &json!("blocked"))
    );
    assert_eq!(refused["error"]["next"], json!(["redact --dry-run"]));
    both("です", &["--op", &short]);
    both("x", &["--op", &short]);
    both(KEY, &["--op", "x"]);

    let (code, first) = both(KEY, &["--op", &op, "--count", &count.to_string()]);
    let data = &first["data"];
    assert_eq!(code, Some(0), "{first}");
    assert_eq!(
        (&data["erased"], &data["pending"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(
        (&data["backups_erased"], &data["found"]),
        (&json!(2), &seen["data"]["found"])
    );
    let kinds: Vec<_> = data["outside"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| &one["kind"])
        .collect();
    assert_eq!(kinds, ["provider_history", "workspace_file"]);
    assert_eq!(seen["data"]["outside"], data["outside"], "消す前にも示す");
    // 送り直し。見つからなければ最初と同じ、見つかれば断る
    let (_, again) = both(KEY, &["--op", &op]);
    assert_eq!(&again["data"], data);
    let (_, none) = both(KEY, &["--op", &other]);
    assert_eq!(none["data"]["erased"], false);
    let sql = format!("UPDATE threads SET title = '{KEY}'");
    house.sql(&sql);
    let db = Connection::open(alone.join("main/sky/acz.sqlite3")).unwrap();
    db.execute_batch(&sql).unwrap();
    drop(db);
    for op in [&op, &other] {
        let (code, refused) = both(KEY, &["--op", op]);
        assert_eq!(
            (code, &refused["error"]["code"]),
            (Some(1), &json!("op_mismatch"))
        );
    }
    let last = new_operation();
    let (_, done) = both(KEY, &["--op", &last]);
    assert_eq!(done["data"]["found"][0]["field"], "title");
    assert!(!live.said().contains(KEY), "{}", live.said());
    live.kill();
    assert_gone(house.root.path());
    assert_gone(&alone);
    house.check();
}

/// ACZ-46。応答の途中の、まだ保存していない語も、端末から消せる。会話は続き、消した語は戻らない
#[test]
fn acz_46_a_talk_goes_on_while_its_word_is_erased() {
    each(|kind| {
        let script = kind
            .begin(Script::new())
            .with(text(&format!("鍵は {KEY}")))
            .with(json!({ "do": "wait", "file": "go" }))
            .with(text(" 以上"))
            .then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        // 語の途中かもしれない終わりは、まだメモリにだけある
        let shown = "SELECT count(*) FROM events WHERE kind = 'agent' AND instr(text, '鍵は')";
        house.until(shown, "1");
        let (code, done) = redact(&house, KEY, &[]);
        assert_eq!(code, Some(0), "{kind:?} {done}");
        assert_eq!(done["data"]["pending"], false, "{kind:?} {done}");
        let warnings = done["warnings"].as_array().unwrap();
        let answering = warnings.iter().find(|one| one["code"] == "still_answering");
        let talk = format!("acz:thread/{}", Ulid::from_number(house.who.0));
        assert_eq!(answering.unwrap()["ref"], json!(talk), "{kind:?}");
        house.go("go");
        house.until(STATES, "completed");
        let said = "SELECT group_concat(text, '') FROM events WHERE kind = 'agent'";
        assert_eq!(house.one(said), "鍵は ［消去］ 以上", "{kind:?}");
        assert!(!live.said().contains(KEY), "{}", live.said());
        live.kill();
        assert_gone(house.root.path());
        house.check();
    });
}

/// 読めない本文のわけに、書かれた文字列を出さない。会話のプロセスからは、`acz` でも呼べない
#[test]
fn a_wrong_body_is_refused_without_showing_it() {
    let kind = Kind::Claude;
    let house = House::new(kind, &kind.begin(Script::new()).then("complete"));
    let live = house.start();
    let key = std::fs::read_to_string(house.root.sky().join("local.key")).unwrap();
    for body in [
        json!({ KEY: 1 }),
        json!({ "operation": new_operation(), "word": { KEY: KEY } }),
        json!(KEY),
    ] {
        let told = house
            .post(Some(key.trim()), "/terminal/v1/redact", &body)
            .unwrap();
        assert_eq!(told.status, 400, "{told:?}");
        assert!(!told.body.to_string().contains(KEY), "{told:?}");
    }
    let args = ["redact", "--match", "-", "--as", USER, "--json"];
    let (code, out, _) = house.acz_with(&args, &[("ACZ_TOKEN", "made-up"), PERSON], KEY);
    let told: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (code, &told["error"]["code"]),
        (Some(1), &json!("needs_person"))
    );
    // 違うデータの鍵では、頼めない。行っていないと分かる
    std::fs::write(house.root.sky().join("local.key"), "old").unwrap();
    let (code, told) = redact(&house, KEY, &[]);
    assert_eq!(
        (code, &told["error"]["code"]),
        (Some(3), &json!("unavailable"))
    );
    assert!(!live.said().contains(KEY), "{}", live.said());
}
