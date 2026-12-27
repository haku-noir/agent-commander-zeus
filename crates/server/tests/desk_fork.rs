//! 会話を分岐する（T16）。本物のサーバーと偽のCLIで、分岐した会話が分岐点までを文章で引き継いで始まり、元の会話は
//! 何も変わらないことを見る。

mod common;

use std::io::Read;
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_rules::{Op, Source};
use acz_store::{Content, Fresh, Operation, SystemSource, Ulid, With, Writer, stage_attachment};
use serde_json::{Value, json};

use common::live::*;

fn talk_path(talk: &str, what: &str) -> String {
    let path = format!("/api/v1/threads/{talk}/{what}");
    path.trim_end_matches('/').into()
}

/// 会話のTurnの状態を、番号の順に
fn states(house: &House, talk: &str) -> String {
    house.one(&format!(
        "SELECT group_concat(state, ' ') FROM (SELECT state FROM turns
         WHERE thread_id = '{talk}' ORDER BY number)"
    ))
}

/// 応答が `want` になるまで待つ
fn until(house: &House, talk: &str, want: &str) {
    let end = Instant::now() + LIMIT;
    while states(house, talk) != want {
        assert!(Instant::now() < end, "{talk}\n{}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// これまでに開いたCLIの数
fn launches(house: &House) -> u32 {
    let all = house.records.read();
    all.iter().map(|(n, _)| *n).max().unwrap_or(0)
}

/// CLIに渡ったもの（起動の引数と、入力の全部）を、`opened` 回目までに開いたものと、後に開いたものに分ける
fn handed(house: &House, opened: u32) -> [String; 2] {
    let mut all = [String::new(), String::new()];
    for (n, one) in house.records.read() {
        if one["kind"] == "start" || one["kind"] == "stdin" {
            all[usize::from(n > opened)] += &one.to_string().replace("\\n", "\n");
        }
    }
    all
}

/// 会話の行。分岐の前後で比べる
fn source_rows(house: &House, talk: &str) -> Vec<String> {
    let rows = [
        "SELECT json_group_array(json_array(rev, ai, title, left_out)) FROM threads WHERE id",
        "SELECT json_group_array(json_array(number, state, included, ai, session_id))
             FROM turns WHERE thread_id",
        "SELECT json_group_array(json_array(turn, kind, body)) FROM turn_inputs WHERE thread_id",
        "SELECT json_group_array(json_array(turn, position, ref, enforced_ai))
             FROM given_items WHERE thread_id",
        "SELECT json_group_array(json_array(version, content)) FROM notes WHERE thread_id",
    ];
    let one = |sql: &&str| house.one(&format!("{sql} = '{talk}'"));
    rows.iter().map(one).collect()
}

const RESUMED: [&str; 3] = ["--resume", "thread/resume", "session/load"];

/// ACZ-10：分岐した会話は、分岐点までの発言、返答、現在地を文章で受け取って始まり、元の会話の続きは入らない。元の
/// 会話は変わらず、開いたままのCLIで続ける
#[test]
fn a_fork_starts_from_the_talk_up_to_the_fork_point() {
    each(|kind| {
        let turn = |script, reply| kind.begin(script).with(text(reply)).then("complete");
        let first = kind.begin(Script::new().with(launch(1)));
        let first = first.with(json!({ "do": "wait", "file": "0.go" }));
        let script = first.with(text("一番の返答")).then("complete");
        let script = turn(turn(script, "二番の返答"), "三番の返答");
        let script = turn(script.with(launch(2)), "分岐の返答");
        let house = House::new(kind, &script);
        let _live = house.start();
        let me = Ulid::from_number(house.who.0).to_string();
        let fork = |at: Value, operation: &str| {
            let body = json!({ "operation": operation, "at": at });
            house.change("POST", &house.thread("fork"), &body)
        };

        house.say("一番の依頼");
        house.until(STATES, "sent");
        let told = fork(Value::Null, &new_operation());
        assert_eq!(told.body["error"], "blocked", "{told:?}");
        // 行えないときは、見る口も、同じわけで断る
        let key = format!("Bearer {}", house.key);
        let looked = house.call(
            "GET",
            &[("Authorization", &key)],
            &house.thread("fork"),
            None,
        );
        let looked = looked.unwrap();
        assert_eq!(looked.body, told.body);
        house.go("0.go");
        until(&house, &me, "completed");
        // 利用者が現在地に足す
        let seen = house.get(&house.thread("note"))["seen"].clone();
        let body = json!({ "operation": new_operation(), "seen": seen, "kind": "next",
                           "text": "残るメモ" });
        let told = house.change("POST", &house.thread("note/items"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        house.say("二番の依頼");
        until(&house, &me, "completed completed");
        house.check();

        let before = source_rows(&house, &me);
        let opened = launches(&house);
        // 行う前に見る。何も変えない
        let shown = house.get(&format!("{}?at=1", house.thread("fork")));
        assert_eq!((&shown["at"], &shown["turns"]), (&json!(1), &json!(1)));
        assert_eq!(source_rows(&house, &me), before);
        assert_eq!(house.one("SELECT count(*) FROM threads"), "1");
        let operation = new_operation();
        let told = fork(json!(1), &operation);
        assert_eq!(told.status, 200, "{kind:?} {told:?}");
        let made = told.body["thread"].as_str().unwrap().to_owned();
        assert_ne!(made, me);
        assert_eq!(
            told.body["workspace"],
            house.get(&house.thread(""))["workspace"]
        );
        let none = json!({ "waiting": 0, "to_answer": 0, "awaiting": 0, "approvals": 0,
                           "clearances": 0, "grants": 0, "awaited": 0 });
        assert_eq!(told.body["left"], none, "{told:?}");
        assert_eq!(shown["left"], none);
        assert_eq!(shown["workspace"], told.body["workspace"]);
        assert_eq!(told.body["products"], json!([]));
        // 送り直しは、同じ会話を返す
        let again = fork(json!(1), &operation);
        assert_eq!((again.status, &again.body["again"]), (200, &json!(true)));
        assert_eq!(again.body["thread"], made.as_str());
        assert_eq!(source_rows(&house, &me), before);
        // 写した応答は、すぐ読める。渡したものの先頭は、元の応答を指す
        let given = house.get(&talk_path(&made, "turns/1/given"));
        let link = format!("acz:thread/{me}#turn=1");
        assert!(given.to_string().contains(&link), "{given}");
        assert_eq!(states(&house, &made), "completed");

        let body = json!({ "operation": new_operation(), "text": "分岐の依頼" });
        let told = house.change("POST", &talk_path(&made, "inputs"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        until(&house, &made, "completed completed");
        let [_, forked] = handed(&house, opened);
        for words in ["分岐の依頼", "一番の依頼", "一番の返答", "残るメモ"] {
            assert!(forked.contains(words), "{kind:?} {words}\n{forked}");
        }
        for words in ["二番の依頼", "二番の返答"] {
            assert!(!forked.contains(words), "{kind:?} {words}\n{forked}");
        }
        for resume in RESUMED {
            assert!(!forked.contains(resume), "{kind:?} {resume}\n{forked}");
        }
        assert_eq!(source_rows(&house, &me), before);

        house.say("三番の依頼");
        until(&house, &me, "completed completed completed");
        let [source, forked] = handed(&house, opened);
        assert!(source.contains("三番の依頼"), "{kind:?} {source}");
        assert!(!source.contains("分岐の依頼"), "{kind:?} {source}");
        assert!(!forked.contains("三番の依頼"), "{kind:?} {forked}");
    });
}

/// 添付の付いた依頼を、一度で待ちにする。画面の入力の口は、まだ添付を受けないので、サーバーを起こす前に置く
fn attached(house: &House, words: &str, body: &[u8]) -> String {
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let staged = stage_attachment(&house.root, body).unwrap().unwrap();
    let put = writer
        .add_attachment(
            new_operation().parse().unwrap(),
            "acz:browser/1",
            house.who,
            "a.txt",
            &staged,
        )
        .unwrap();
    let content = Content {
        body: Some(words.into()),
        attachments: vec![put.id],
        ..Content::default()
    };
    let with = With {
        input: Some(content),
        ..With::default()
    };
    let arrive = |new: &mut Fresh<'_, '_>| Op::Arrive {
        input: new.input(Source::User),
        duplicate: false,
    };
    writer.turn(house.who, arrive, &with).unwrap();
    put.id.to_string()
}

/// ACZ-10：分岐先の応答に写った添付は、元の会話を消した後も、口から読める
#[test]
fn a_copied_attachment_is_read_from_the_fork() {
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let house = House::new(kind, &script.with(text("返答")).then("complete"));
    let body = "添付の中身".as_bytes();
    let file = attached(&house, "読んで", body);
    let live = house.start();
    let me = Ulid::from_number(house.who.0).to_string();
    until(&house, &me, "completed");
    let ask = json!({ "operation": new_operation() });
    let told = house.change("POST", &house.thread("fork"), &ask);
    assert_eq!(told.status, 200, "{told:?}");
    let made = told.body["thread"].as_str().unwrap().to_owned();

    live.kill();
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let input = json!({});
    let operation = Operation {
        id: new_operation().parse().unwrap(),
        name: "erase_talk",
        caller: "acz:browser/1",
        input: &input,
    };
    writer
        .erase_talk(&operation, house.who, Some("acz:browser/1"), false)
        .unwrap();
    drop(writer);
    let _live = house.start();
    // 応答の一覧の口は、まだ添付の番号を返さないので、写した行から読む
    let copied = format!("SELECT attachments FROM turn_inputs WHERE thread_id = '{made}'");
    assert_eq!(house.one(&copied), format!("[\"{file}\"]"));
    let url = format!(
        "http://127.0.0.1:{}/api/v1/attachments/{file}",
        house.port()
    );
    let bearer = format!("Bearer {}", house.key);
    let request = ureq::get(&url).timeout(LIMIT);
    let answer = request.set("Authorization", &bearer).call().unwrap();
    let mut read = vec![];
    answer.into_reader().read_to_end(&mut read).unwrap();
    assert_eq!(read, body);
}
