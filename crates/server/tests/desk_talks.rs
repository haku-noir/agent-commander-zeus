//! 一括の再開、保管、利用枠と使用量の口。本物のサーバーと偽のプロバイダで確かめる。会話は架空。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

const GO_ON: &str = "途中で終わった応答の、続きを行う。";

#[track_caller]
fn post(house: &House, path: &str, body: &Value) -> Value {
    let told = house.change("POST", path, body);
    assert_eq!(told.status, 200, "{path} {told:?}\n{}", house.picture());
    told.body
}

#[test]
fn a_cut_talk_is_resumed_from_the_screen_and_then_archived() {
    std::thread::scope(|all| {
        for kind in [Kind::Claude, Kind::Codex] {
            all.spawn(move || run(kind));
        }
    });
}

fn run(kind: Kind) {
    let script = kind.begin(Script::new().with(launch(1)));
    let script = script.with(text("途中")).then("hold").with(launch(2));
    let script = kind
        .begin(script)
        .with(json!({ "do": "usage", "input_tokens": 5, "output_tokens": 2 }))
        .with(json!({ "do": "quota", "used_percent": 40, "resets_at": 1_900_000_000 }))
        .with(text("続けました"))
        .then("complete");
    let script = kind.begin(script).then("hold");
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("一番");
    house.until("SELECT count(received_at) FROM turns", "1");
    live.kill();

    let _live = house.start();
    house.until(STATES, "interrupted:server_crash");
    let thread = house.one("SELECT id FROM threads");
    let targets = house.get("/api/v1/resume");
    let [target] = targets["threads"].as_array().unwrap().as_slice() else {
        panic!("対象は一つ: {targets}")
    };
    let seen = (&target["thread"], &target["turn"], &target["why"]);
    let cut = (&json!(thread), &json!(1), &json!("server_crash"));
    assert_eq!(seen, cut, "{targets}");
    // 起動しただけでは、再開しない
    assert_eq!(house.requests(GO_ON), 0);

    let gone = "00000000000000000000000009";
    let body = json!({ "operation": new_operation(), "threads": [thread, gone] });
    let told = post(&house, "/api/v1/resume", &body);
    let each = json!([{ "thread": thread, "resumed": true }, { "thread": gone, "resumed": false }]);
    assert_eq!((&told["threads"], &told["again"]), (&each, &json!(false)));
    house.until(STATES, "interrupted:server_crash completed");
    let again = post(&house, "/api/v1/resume", &body);
    assert_eq!((&again["threads"], &again["again"]), (&each, &json!(true)));
    assert_eq!(house.requests(GO_ON), 1, "{}", house.picture());
    assert_eq!(house.get("/api/v1/resume")["threads"], json!([]));

    let usage = house.get("/api/v1/usage");
    let of = &usage["providers"][0];
    let counted = (&of["provider"], &of["responses"], &of["unknown"]);
    assert_eq!(
        counted,
        (&json!(kind.name()), &json!(2), &json!(1)),
        "{usage}"
    );
    assert_eq!(of["output_tokens"], json!(2), "{usage}");
    assert!(of["input_tokens"].as_u64().is_some(), "{usage}");
    assert_eq!(usage["threads"][0]["thread"], json!(thread), "{usage}");
    assert!(usage["days"][0]["day"].is_string(), "{usage}");

    let quota = house.get("/api/v1/quota");
    let of = &quota["providers"][0];
    assert_eq!(of["provider"], json!(kind.name()), "{quota}");
    let windows = of["windows"].as_array().unwrap();
    let told = windows
        .iter()
        .find(|one| one["used_percent"] == json!(40.0));
    let told = told.unwrap_or_else(|| panic!("知らせた割合がない: {quota}"));
    assert_eq!(
        told["resets_at"],
        json!("2030-03-17T17:46:40.000Z"),
        "{quota}"
    );
    assert!(told["seen_at"].is_string(), "{quota}");

    // 応答中は、保管できない
    house.say("二番");
    house.until("SELECT count(received_at) FROM turns", "3");
    let archive = house.thread("archive");
    let view = house.get(&archive);
    assert_eq!(view["answering"], json!(true), "{view}");
    let nothing = |inputs: &Value| json!({ "operation": new_operation(), "letters": [], "inputs": inputs, "unrecorded": 0 });
    let told = house.change("POST", &archive, &nothing(&json!([])));
    assert_eq!(told.status, 409, "{told:?}");

    house.say("三番");
    house.stop_talk();
    house.until("SELECT count(*) FROM turns WHERE state = 'sent'", "0");
    let view = house.get(&archive);
    assert_eq!(
        (&view["answering"], &view["letters"], &view["unrecorded"]),
        (&json!(false), &json!([]), &json!(0)),
        "{view}"
    );
    // WMHにつないでいないので、担当の欄はない
    assert!(view.get("actor").is_none(), "{view}");
    assert_eq!(view["inputs"].as_array().unwrap().len(), 1, "{view}");
    // 見ていない入力があれば、断る
    let told = house.change("POST", &archive, &nothing(&json!([])));
    let refused = (told.status, told.body["error"].as_str());
    assert_eq!(refused, (409, Some("conflict")), "{told:?}");

    let pids = house.cli_pids();
    let body = nothing(&view["inputs"]);
    let told = post(&house, &archive, &body);
    assert_eq!(told["again"], json!(false), "{told}");
    house.assert_ended(&pids);
    assert_eq!(post(&house, &archive, &body)["again"], json!(true));
    let shown = house.get(&house.thread(""));
    assert!(shown["archived_at"].is_string(), "{shown}");
    let waiting = "SELECT count(*) FROM turn_inputs AS i JOIN turns AS t
                     ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                   WHERE t.state = 'waiting' AND i.withdrawn_at IS NULL";
    assert_eq!(house.one(waiting), "0", "{}", house.picture());
}
