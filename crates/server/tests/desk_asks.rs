//! 利用者に尋ねる、知らせる（5章）。本物の `acz` を、偽のCLIの中から動かし、本物のサーバーを通して、画面の口で答える。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

const QUESTION: &str = "どちらの案にする？";
const ANSWER: &str = "乙の案にする";

fn acz_run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

fn asking() -> Value {
    acz_run(&[
        "ask",
        "--body",
        QUESTION,
        "--choice",
        "甲の案",
        "--choice",
        ANSWER,
        "--json",
    ])
}

/// 読むだけで終える応答を、余分に足す
fn idle(kind: Kind, script: Script) -> Script {
    (0..4).fold(script, |script, _| kind.begin(script).then("complete"))
}

/// 一回尋ねて、応答を終える
fn asks_once(kind: Kind) -> Script {
    let script = kind.begin(Script::new()).with(asking()).then("complete");
    idle(kind, script)
}

const WAITING: &str =
    "SELECT group_concat(id) FROM approvals WHERE kind = 'ask' AND state = 'waiting'";

/// 答えを待っている問いが出るまで待って、その口を返す
fn asked(house: &House, what: &str) -> String {
    let count = "SELECT count(*) FROM approvals WHERE kind = 'ask' AND state = 'waiting'";
    house.until(count, "1");
    format!("/api/v1/approvals/{}/{what}", house.one(WAITING))
}

/// CLIに届いた入力の全部
fn arrived(house: &House) -> String {
    let all = house.records.of("stdin");
    all.iter().map(Value::to_string).collect()
}

/// 承認モードに関わらず利用者を待ち、答えは、次の入力で、利用者の発言として一度だけ届く。知らせは、画面に出る
#[test]
fn acz_50_an_answer_arrives_once_with_the_next_input() {
    each(|kind| {
        let script = kind.begin(Script::new()).with(asking()).then("complete");
        let notify = acz_run(&["notify", "--body", "終わりました", "--json"]);
        let script = kind.begin(script).with(notify).then("complete");
        let house = House::new(kind, &idle(kind, script));
        let _live = house.start();
        let seen = json!({ "approval_mode": "default" });
        let mode =
            json!({ "operation": new_operation(), "approval_mode": "full_access", "seen": seen });
        assert_eq!(house.change("PATCH", "/api/v1/settings", &mode).status, 200);
        house.say("始めて");
        house.until(STATES, "completed");

        let reply = asked(&house, "reply");
        let shown = house.get("/api/v1/approvals?waiting=true");
        let shown = &shown["approvals"][0];
        assert_eq!(shown["kind"], "ask", "{shown}");
        assert_eq!(shown["subject"]["question"], QUESTION);
        assert_eq!(shown["subject"]["choices"], json!(["甲の案", ANSWER]));
        // 許可の口では、答えられない
        let allow = json!({ "allow": true });
        let other = reply.replace("/reply", "/answer");
        assert_eq!(house.change("POST", &other, &allow).status, 409);
        assert_eq!(
            house.change("POST", &reply, &json!({ "text": " " })).status,
            400
        );

        let body = json!({ "text": ANSWER });
        let told = house.change("POST", &reply, &body);
        assert_eq!(told.status, 200, "{told:?}");
        assert_eq!(told.body["approval"]["state"], "allowed");
        let again = house.change("POST", &reply, &body);
        assert_eq!((again.status, &again.body["again"]), (200, &json!(true)));
        let other = json!({ "text": "別の答え" });
        assert_eq!(house.change("POST", &reply, &other).status, 409);

        house.until(STATES, "completed completed");
        house.until(
            "SELECT count(*) FROM notifications WHERE kind = 'agent'",
            "1",
        );
        let notices = house.get("/api/v1/notices");
        let notice = notices["notices"].as_array().unwrap().iter();
        let notice: Vec<&Value> = notice.filter(|one| one["kind"] == "agent").collect();
        assert_eq!(notice[0]["body"]["text"], "終わりました", "{kind:?}");

        let all = arrived(&house);
        // 尋ねた文は、ACZの文の中に一度。利用者の文は、その後に、そのまま一度
        assert_eq!(all.matches(QUESTION).count(), 1, "{kind:?} {all}");
        assert_eq!(all.matches(ANSWER).count(), 1, "{kind:?} {all}");
        let at = |words: &str| all.find(words).unwrap();
        assert!(at("[ACZからの知らせ") < at(QUESTION) && at(QUESTION) < at("[知らせの終わり]"));
        assert!(at("[知らせの終わり]") < at(ANSWER), "{kind:?} {all}");
        let kept =
            "SELECT group_concat(kind || ':' || body) FROM turn_inputs WHERE approval_id NOT NULL";
        assert_eq!(house.one(kept), format!("user:{ANSWER}"));
        for one in house.records.of("command") {
            let out: Value = serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap();
            assert_eq!(
                (&one["code"], &out["ok"]),
                (&json!(0), &json!(true)),
                "{out}"
            );
        }
        house.check();
    });
}

/// 尋ねた後にサーバーが落ちても、問いは残り、答えは届く
#[test]
fn a_question_outlives_the_server() {
    let kind = Kind::Claude;
    let house = House::new(kind, &asks_once(kind));
    let live = house.start();
    house.say("始めて");
    house.until(STATES, "completed");
    live.kill();
    let _live = house.start();
    let reply = asked(&house, "reply");
    let told = house.change("POST", &reply, &json!({ "text": ANSWER }));
    assert_eq!(told.status, 200, "{told:?}");
    house.until(STATES, "completed completed");
    assert_eq!(house.arrivals(ANSWER), 1);
    house.check();
}

/// 尋ねた応答を止めると、問いは取り下げる。次の入力で、そのことを伝える
#[test]
fn a_stopped_answer_takes_its_question_back() {
    each(|kind| {
        let script = kind.begin(Script::new()).with(asking());
        let script = script.with(json!({ "do": "wait", "file": "1.go" }));
        let house = House::new(kind, &idle(kind, script.then("complete")));
        let _live = house.start();
        house.say("始めて");
        let reply = asked(&house, "reply");
        house.wait_do("wait");
        house.stop_talk();
        house.until("SELECT state FROM approvals", "withdrawn");
        house.until(STATES, "interrupted:stopped");
        assert_eq!(
            house
                .change("POST", &reply, &json!({ "text": ANSWER }))
                .status,
            409
        );
        house.go("1.go");
        house.say("続けて");
        house.until("SELECT state FROM turns WHERE number = 2", "completed");
        let all = arrived(&house);
        assert!(all.contains("1件とも取り下げた"), "{kind:?} {all}");
    });
}

/// 尋ねた所の値が、今のプロバイダに送れなければ、答えは渡さずに、確認を待つ。入力を取り下げれば、動ける
#[test]
fn acz_23_24_an_answer_to_what_cannot_be_given_is_held() {
    let kind = Kind::Claude;
    let house = House::new(kind, &asks_once(kind));
    let _live = house.start();
    house.say("始めて");
    house.until(STATES, "completed");
    let reply = asked(&house, "reply");
    house.sql(
        r#"UPDATE turns SET ai_start = '{"all":"allow","except":{"claude":"deny"}}',
            ai = '{"all":"allow","except":{"claude":"deny"}}'"#,
    );
    let told = house.change("POST", &reply, &json!({ "text": ANSWER }));
    assert_eq!(told.status, 200, "{told:?}");
    let holds = "SELECT group_concat(reason) FROM thread_holds";
    house.until(holds, "confirm_send");
    assert_eq!(house.arrivals(ANSWER), 0);

    let input = house.one("SELECT id FROM turn_inputs WHERE approval_id NOT NULL");
    let withdraw = house.thread(&format!("inputs/{input}/withdraw"));
    let body = json!({ "operation": new_operation() });
    assert_eq!(house.change("POST", &withdraw, &body).status, 200);
    house.until(holds, "");
    house.settle();
    assert_eq!(house.arrivals(ANSWER), 0);
}

/// 答えずに閉じた問いは、何も届けない。問いではないものは、閉じられない
#[test]
fn a_dismissed_question_sends_nothing() {
    let kind = Kind::Claude;
    let house = House::new(kind, &asks_once(kind));
    let _live = house.start();
    house.say("始めて");
    house.until(STATES, "completed");
    let dismiss = asked(&house, "dismiss");
    let told = house.change("POST", &dismiss, &json!({}));
    assert_eq!(told.body["approval"]["state"], "denied", "{told:?}");
    assert_eq!(
        house.change("POST", &dismiss, &json!({})).body["again"],
        true
    );
    house.settle();
    assert_eq!(house.one(STATES), "completed");
}

/// 断る答え。応答していない会話の鍵はないので、大きさと数の上限を見る
#[test]
fn what_is_too_much_to_ask_is_refused_and_leaves_nothing() {
    let kind = Kind::Claude;
    let long = "あ".repeat(201);
    let big = "x".repeat(4097);
    let mut calls: Vec<Vec<&str>> = vec![
        vec!["ask", "--body", &big],
        vec!["ask", "--body", "x", "--choice", &long],
        vec!["ask", "--body", "x", "--choice", "a", "--choice", "a"],
        vec!["ask"],
        vec!["notify", "--body", "x", "--choice", "a"],
    ];
    calls.extend((0..6).map(|_| vec!["ask", "--body", "x"]));
    calls.extend((0..6).map(|_| vec!["notify", "--body", "x"]));
    let script = calls
        .iter()
        .fold(kind.begin(Script::new()), |script, call| {
            script.with(acz_run(&[&call[..], &["--json"]].concat()))
        });
    let house = House::new(kind, &idle(kind, script.then("complete")));
    let _live = house.start();
    house.say("始めて");
    house.until(STATES, "completed");
    let got: Vec<String> = (house.records.of("command").iter())
        .map(|one| {
            let out: Value = serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap();
            out["error"]["code"].as_str().unwrap_or("ok").to_string()
        })
        .collect();
    let mut want = vec!["invalid_input"; 5];
    want.extend(["ok"; 5]);
    want.push("blocked");
    want.extend(["ok"; 5]);
    want.push("blocked");
    assert_eq!(got, want);
    assert_eq!(house.one("SELECT count(*) FROM approvals"), "5");
    let kept = "SELECT count(*) FROM requests WHERE operation IN ('ask', 'notify')";
    assert_eq!(house.one(kept), "10");
}
