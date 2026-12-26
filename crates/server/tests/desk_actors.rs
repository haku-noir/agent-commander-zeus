//! 担当の登録と、会話に渡す名乗り（7章、11章）。本物の口と実行係に、偽の `wmh actor add` と偽のCLIをつなぐ。

mod common;

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_server::desk::actors::Answer;
use acz_store::Ulid;
use serde_json::{Value, json};

use common::live::*;
use common::wmh::*;

fn state(thread: &str) -> String {
    format!("SELECT group_concat(state, ' ') FROM turns WHERE thread_id = '{thread}'")
}

/// 答えが分かるまで、最初の入力を送らない。分からなければ同じ操作IDで呼び直し、分かったら、その担当を名乗るCLIで
/// 始める。許可の判断も、同じ名乗りを使う
#[test]
fn acz_37_the_first_input_waits_for_the_actor_and_goes_out_under_its_name() {
    let house = house(&idle());
    let wmh = Wmh::default();
    wmh.then(&[unknown(), unknown()]);
    let stage = begin(&house, &wmh, &["wmh", "kbp"]);
    let free = house.get("/api/v1/actors?profile=00000000000000000000000050");
    assert_eq!(free, json!({ "actors": [], "name": "担当1" }));
    let who = id(&add(&house, json!({})));
    say(&house, &who, "始めて");
    let end = Instant::now() + LIMIT;
    let waiting = loop {
        let shown = show(&house, &who);
        if shown["registering"]["trouble"] == json!("返事がない") {
            break shown;
        }
        assert!(Instant::now() < end, "{shown}");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        (&waiting["actor"], &waiting["registering"]["state"]),
        (&Value::Null, &json!("pending")),
        "{waiting}"
    );
    assert_eq!(waiting["holds"][0]["reason"], json!("actor_pending"));
    assert_eq!(house.one(&state(&who)), "waiting");
    assert_eq!(house.arrivals("始めて"), 0);

    house.until(&state(&who), "completed");
    let calls = wmh.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|one| *one == calls[0]), "{calls:?}");
    assert_eq!(
        (calls[0].name.as_str(), calls[0].by.as_str()),
        ("担当1", USER)
    );
    let shown = show(&house, &who);
    let actor = shown["actor"]["ref"].as_str().unwrap().to_string();
    assert_eq!(
        (&shown["actor"]["name"], &shown["registering"]),
        (&json!("担当1"), &Value::Null)
    );

    // 担当のない会話は、WMHには名乗らず、KBPには会話として名乗る
    let plain = id(&add(&house, json!({ "actor": "none" })));
    say(&house, &plain, "担当なしで");
    house.until(&state(&plain), "completed");
    let starts = house.records.of("start");
    let named: Vec<(&Value, &Value)> = starts
        .iter()
        .map(|one| (&one["env"]["WMH_ACTOR"], &one["env"]["KBP_ACTOR"]))
        .collect();
    let own = json!(format!("acz:thread/{plain}"));
    let actor = json!(actor);
    assert_eq!(named, [(&actor, &actor), (&Value::Null, &own)]);
    // 許可の判断が「渡したもの」とするものと、CLIに渡したものが同じ
    for (thread, start) in [(&who, &starts[0]), (&plain, &starts[1])] {
        let talk = acz_rules::ThreadId(thread.parse::<Ulid>().unwrap().number());
        let facts = stage
            .desk
            .read(|reader| reader.gate_facts(talk))
            .unwrap()
            .unwrap();
        for (name, value) in stage
            .desk
            .here
            .given(talk, "claude", facts.actor.as_deref())
        {
            assert_eq!(start["env"][&name], json!(value), "{name}");
        }
    }
    let all = house.get("/api/v1/threads");
    let all = all["threads"].as_array().unwrap();
    assert!(all.iter().all(|one| one.get("actor").is_some()), "{all:?}");
    stage.end(&house);
}

/// ACZ-37、ACZ-56：登録を呼んだ後と、答えを受けて残す前に落ちても、始め直した後に、同じ操作IDで続ける。
/// 担当は一人、結び付きは一つ
#[test]
fn acz_37_a_crash_around_the_call_registers_only_one() {
    let house = house(&idle());
    let wmh = Wmh::default();
    let (reached, arrived) = channel();
    let (go, going) = channel();
    wmh.0.lock().unwrap().stuck = Some((reached, going));
    let stage = begin(&house, &wmh, &["wmh"]);
    let who = id(&add(&house, json!({})));
    say(&house, &who, "始めて");
    arrived.recv_timeout(LIMIT).unwrap();
    assert_eq!(wmh.made(), 1, "WMHでは、もう登録した");
    // 答えが届くのは、実行係が終わった後。残せない
    stage.desk.talks.close();
    go.send(()).unwrap();
    stage.end(&house);
    assert_eq!(house.one("SELECT state FROM outbox"), "pending");
    assert_eq!(house.one("SELECT count(*) FROM thread_actors"), "1");

    let stage = begin(&house, &wmh, &["wmh"]);
    house.until(&state(&who), "completed");
    let calls = wmh.calls();
    assert_eq!((wmh.made(), calls.len()), (1, 2));
    assert_eq!(calls[0], calls[1]);
    let bound =
        format!("SELECT count(*) || min(actor) FROM thread_actors WHERE thread_id = '{who}'");
    let actor = wmh.0.lock().unwrap().made.values().next().unwrap().clone();
    assert_eq!(house.one(&bound), format!("1{actor}"));
    assert_eq!(house.arrivals("始めて"), 1);
    stage.end(&house);
}

/// ACZ-37：二つの会話が、同じ空いた担当を同時に選んでも、付くのは一つだけ
#[test]
fn acz_37_one_free_actor_goes_to_only_one_of_two() {
    let house = house(&idle());
    let free = "wmh:actor/00000000000000000000000077";
    let stage = begin(&house, &Wmh::default(), &["wmh"]);
    let plain = || id(&add(&house, json!({ "actor": "none" })));
    let (old, one, two) = (plain(), plain(), plain());
    house.sql(&format!(
        "INSERT INTO thread_actors VALUES ('{old}', '{free}', 'x', 'y')"
    ));
    let gate = std::sync::Barrier::new(3);
    let told: Vec<Told> = std::thread::scope(|all| {
        let choose = |thread: &str| attach(&house, thread, json!({ "actor": free }));
        let asked = [&one, &two].map(|thread| {
            let gate = &gate;
            all.spawn(move || {
                gate.wait();
                choose(thread)
            })
        });
        // 会話を作るのと、付けるのも重なる
        let made = all.spawn(|| {
            gate.wait();
            add(&house, json!({ "actor": free }))
        });
        let asked = asked.into_iter().map(|one| one.join().unwrap());
        asked
            .collect::<Vec<_>>()
            .into_iter()
            .chain([made.join().unwrap()])
            .collect()
    });
    let done = told.iter().filter(|one| one.status == 200).count();
    assert_eq!(done, 1, "{told:?}");
    for one in told.iter().filter(|one| one.status != 200) {
        refused(one, 409, "blocked");
        assert!(
            one.body["message"]
                .as_str()
                .unwrap()
                .contains("使われている"),
            "{one:?}"
        );
    }
    let bound = format!(
        "SELECT count(*) FROM thread_actors WHERE actor = '{free}' AND detached_at IS NULL"
    );
    assert_eq!(house.one(&bound), "1");
    stage.end(&house);
}

/// 断られたら、止めたまま、わけを示す。呼び直さない。利用者は、選び直すか、担当なしで始める
#[test]
fn a_refused_registration_is_shown_and_chosen_again() {
    let house = house(&idle());
    let wmh = Wmh::default();
    let no = Answer::Refused {
        code: "invalid_input".into(),
        message: "その名前は使えない".into(),
    };
    wmh.then(&[no.clone(), no]);
    let stage = begin(&house, &wmh, &["wmh"]);
    let told = add(
        &house,
        json!({ "actor": "new", "actor_name": " 確認担当 " }),
    );
    let who = id(&told);
    say(&house, &who, "始めて");
    house.until(
        "SELECT count(*) FROM notifications WHERE kind = 'actor_refused'",
        "1",
    );
    let shown = show(&house, &who);
    let row = &shown["registering"];
    let why = [&row["state"], &row["name"], &row["code"], &row["message"]];
    assert_eq!(
        why,
        ["refused", "確認担当", "invalid_input", "その名前は使えない"]
            .map(|one| json!(one))
            .each_ref()
    );
    // もう一度登録して、また断られた
    assert_eq!(attach(&house, &who, json!({ "actor": "new" })).status, 200);
    house.until(
        "SELECT count(*) FROM notifications WHERE kind = 'actor_refused'",
        "2",
    );
    let calls = wmh.calls();
    assert_eq!((calls.len(), calls[0].op == calls[1].op), (2, false));
    assert_eq!(house.one(&state(&who)), "waiting");
    let body = json!({ "operation": new_operation(), "reason": "actor_pending", "peer": null });
    let told = house.change("POST", &format!("/api/v1/threads/{who}/release"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    house.until(&state(&who), "completed");
    assert_eq!(wmh.calls().len(), 2);
    let shown = show(&house, &who);
    assert_eq!([&shown["actor"], &shown["registering"]], [&Value::Null; 2]);

    for (body, status, code) in [
        (json!({ "actor": "none" }), 409, "blocked"),
        (json!({ "actor": "だれか" }), 400, "invalid_input"),
        (
            json!({ "actor": "none", "actor_name": "x" }),
            400,
            "invalid_input",
        ),
        (
            json!({ "actor_name": "長".repeat(121) }),
            400,
            "invalid_input",
        ),
        (json!({ "actor": USER }), 404, "not_found"),
        (json!({ "actor": LEAD }), 409, "blocked"),
    ] {
        refused(&attach(&house, &who, body), status, code);
    }
    house.sql("DELETE FROM settings WHERE key = 'user_actor'");
    let told = attach(&house, &who, json!({}));
    refused(&told, 409, "blocked");
    assert_eq!(told.body["needs"], json!(["user_actor"]));
    stage.end(&house);
}

/// WMHにつないでいなければ、担当の口は断り、欄も返さない。担当なしの会話は、そのまま使える
#[test]
fn without_wmh_there_are_no_actors() {
    let house = house(&idle());
    let wmh = Wmh::default();
    let stage = begin(&house, &wmh, &[]);
    let who = id(&add(&house, json!({})));
    let first = Ulid::from_number(house.who.0).to_string();
    for thread in [&who, &first] {
        let shown = show(&house, thread);
        assert!(
            shown.get("actor").is_none() && shown.get("registering").is_none(),
            "{shown}"
        );
    }
    refused(&add(&house, json!({ "actor": "new" })), 501, "unsupported");
    refused(&add(&house, json!({ "actor": LEAD })), 501, "unsupported");
    refused(&attach(&house, &who, json!({})), 501, "unsupported");
    let key = format!("Bearer {}", house.key);
    let told = house.call("GET", &[("Authorization", &key)], "/api/v1/actors", None);
    refused(&told.unwrap(), 501, "unsupported");
    say(&house, &who, "始めて");
    house.until(&state(&who), "completed");
    let env = &house.records.of("start")[0]["env"];
    assert!(
        env.get("WMH_ACTOR").is_none() && env.get("KBP_ACTOR").is_none(),
        "{env}"
    );
    assert!(wmh.calls().is_empty());
    stage.end(&house);
}

/// 台本の一行：`acz thread …` を動かす。
fn run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz", "thread"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

/// エージェントが起動すると、起動した側の担当が、新しい担当を登録する。待っていることと、選べることが分かり、
/// 待たずに始められる。選べない担当は、わけを分けずに断る
#[test]
fn an_agent_starts_another_with_an_actor_or_without() {
    let start = [
        "start",
        "--profile",
        "担当",
        "--body",
        "並べ替えて",
        "--json",
    ];
    let with = |more: &[&'static str]| run(&[&start[..], more].concat());
    let script = Script::new().with(launch(1));
    let script = Kind::Claude
        .begin(script)
        .with(with(&["--actor-name", "並べ替え担当"]));
    let script = script
        .with(with(&["--actor", USER]))
        .with(with(&["--actor", LEAD]))
        .with(with(&["--actor", "none", "--actor-name", "x"]))
        .with(json!({ "do": "wait", "file": "1.go" }))
        .with(run(&["status", "<id.txt", "--json"]))
        .with(run(&["start-without-actor", "<id.txt", "--json"]))
        .with(run(&["start-without-actor", "<id.txt", "--json"]))
        .then("complete");
    let script = (0..4).fold(script, |script, _| {
        Kind::Claude.begin(script).then("complete")
    });
    let script = Kind::Claude.begin(script.with(launch(2))).then("complete");
    let house = house(&script);
    let wmh = Wmh::default();
    wmh.then(&vec![unknown(); 50]);
    let stage = begin(&house, &wmh, &["wmh"]);
    house.say("始めて");
    house.until("SELECT count(*) FROM thread_holds", "1");
    let new = house.one("SELECT id FROM threads WHERE started_by IS NOT NULL");
    std::fs::write(house.at("work/id.txt"), &new).unwrap();
    house.go("1.go");
    // 返さずに終えるので、続けて催促が届く
    let first = format!("SELECT state FROM turns WHERE thread_id = '{new}' AND number = 1");
    house.until(&first, "completed");
    house.until("SELECT count(*) FROM thread_holds", "0");

    let all: Vec<(i64, Value)> = house
        .records
        .of("command")
        .iter()
        .map(|one| {
            let out = one["stdout"].as_str().unwrap();
            (
                one["code"].as_i64().unwrap(),
                serde_json::from_str(out).unwrap_or(json!(out)),
            )
        })
        .collect();
    let calls = wmh.calls();
    assert_eq!(
        (calls[0].name.as_str(), calls[0].by.as_str()),
        ("並べ替え担当", LEAD)
    );
    assert_eq!(all[0].0, 0, "{all:?}");
    let warning = &all[0].1["warnings"][0];
    assert_eq!(warning["code"], json!("actor_pending"));
    let go = format!("acz thread start-without-actor {new}");
    assert!(
        warning["message"].as_str().unwrap().contains(&go),
        "{warning}"
    );
    // 利用者の担当も、自分の担当も、同じ答え
    let why = |at: usize| (&all[at].1["error"]["code"], &all[at].1["error"]["message"]);
    assert_eq!(why(1).0, &json!("not_permitted"));
    assert_eq!(why(1), why(2));
    assert_eq!(why(3).0, &json!("invalid_input"));
    let item = &all[4].1["data"]["items"][0];
    assert_eq!(item["now"], json!("held"), "{item}");
    assert!(item["held"].as_str().unwrap().contains(&go), "{item}");
    assert_eq!((all[5].0, why(6).0), (0, &json!("blocked")), "{all:?}");
    assert_eq!(house.one("SELECT count(*) FROM threads"), "2");
    let named = &house.records.of("start")[1]["env"]["WMH_ACTOR"];
    assert_eq!(named, &Value::Null);
    stage.end(&house);
}
