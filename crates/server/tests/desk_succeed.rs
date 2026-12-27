//! 担当を続ける、替える（7章）。本物の口と実行係と `acz` に、偽のCLIと偽のWMHをつなぐ。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::wmh::*;

fn run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

fn wait(file: &str) -> Value {
    json!({ "do": "wait", "file": file })
}

/// `n` 回、読むだけで終える。
fn idle(script: Script, n: usize) -> Script {
    let one = |script, _| Kind::Claude.begin(script).then("complete");
    (0..n).fold(script, one)
}

fn put(house: &House, file: &str, text: &str) {
    std::fs::write(house.at("work").join(file), text).unwrap();
}

fn succeed(house: &House, thread: &str, how: &str, operation: &str, more: Value) -> Option<Told> {
    let mut body = more;
    body["operation"] = json!(operation);
    let path = format!("/api/v1/threads/{thread}/{how}");
    house.post(Some(&house.key), &path, &body)
}

fn lead(house: &House) -> String {
    acz_store::Ulid::from_number(house.who.0).to_string()
}

fn states(thread: &str) -> String {
    format!(
        "SELECT group_concat(state, ' ') FROM (SELECT state FROM turns WHERE thread_id = '{thread}' ORDER BY number)"
    )
}

const CHILD: &str = "SELECT id FROM threads WHERE started_by IS NOT NULL ORDER BY id DESC LIMIT 1";
const NEW: &str = "SELECT ifnull(max(continued_by), '') FROM threads";
/// 担当LEADのある会話。一つだけ
const SEATED: &str = "SELECT group_concat(thread_id) FROM thread_actors
    WHERE detached_at IS NULL AND actor = 'wmh:actor/00000000000000000000000002'";

/// 部下を起動した後で、部下は `1.go` を待ってから結果を返す。続きの会話は、部下に次の依頼をし、部下は `2.go` の後に返す
fn relay() -> Script {
    let start = [
        "thread",
        "start",
        "--profile",
        "担当",
        "--actor",
        "none",
        "--body",
        "並べ替えて",
        "--json",
    ];
    let script = Kind::Claude.begin(Script::new().with(launch(1)));
    let script = script.with(run(&start)).then("complete").with(launch(2));
    let reply = |file, words| run(&["reply", file, "--as", "result", "--body", words, "--json"]);
    let script = Kind::Claude.begin(script).with(wait("1.go"));
    let script = script
        .with(reply("<1.txt", "一つ目ができた"))
        .then("complete");
    let script = Kind::Claude.begin(script).with(wait("2.go"));
    let script = script
        .with(reply("<2.txt", "二つ目ができた"))
        .then("complete");
    let script = Kind::Claude.begin(script.with(launch(3)));
    let send = [
        "send",
        "--to",
        "<child.txt",
        "--kind",
        "request",
        "--body",
        "次も頼む",
        "--json",
    ];
    idle(script.with(run(&send)).then("complete"), 4)
}

/// 部下が、初めの依頼に応答しているところまで進める。部下の番号を返す
fn begun(house: &House) -> String {
    house.say("始めて");
    house.until(&states(&lead(house)), "completed");
    house.until("SELECT count(*) FROM threads", "2");
    let child = house.one(CHILD);
    put(house, "child.txt", &child);
    put(house, "1.txt", &house.one("SELECT id FROM messages"));
    house.until(
        &format!("SELECT count(received_at) FROM turns WHERE thread_id = '{child}'"),
        "1",
    );
    child
}

/// 続けた会話が、部下に指示し、部下からの返信を受ける。起動の関係も、終わっていない依頼も、続きの会話へ移っている
/// （ACZ-15、ACZ-37）
#[test]
fn acz_37_the_talk_that_goes_on_leads_the_same_worker() {
    let house = house(&relay());
    let stage = begin(&house, &Wmh::default(), &["wmh", "kbp"]);
    let child = begun(&house);
    let old = lead(&house);
    let first = house.cli_pids()[0];
    let operation = new_operation();
    let told = succeed(
        &house,
        &old,
        "continue",
        &operation,
        json!({ "accept": true }),
    )
    .unwrap();
    let new = id(&told);
    assert_eq!(told.body["inputs_left"], json!(0));
    house.assert_ended(&[first]);
    assert_eq!(house.one(SEATED), new);
    let again = succeed(
        &house,
        &old,
        "continue",
        &operation,
        json!({ "accept": true }),
    )
    .unwrap();
    assert_eq!(
        (id(&again), &again.body["again"]),
        (new.clone(), &json!(true))
    );

    house.go("1.go");
    house.until(&states(&new), "completed");
    let second =
        format!("SELECT id FROM messages WHERE kind = 'request' AND from_thread = '{new}'");
    put(&house, "2.txt", &house.one(&second));
    house.go("2.go");
    house.until(&states(&new), "completed completed");
    house.until(&states(&child), "completed completed");
    house.settle();

    let commands = house.records.of("command");
    for one in &commands {
        assert_eq!(one["code"], json!(0), "{one}");
    }
    assert_eq!(commands.len(), 4);
    // 引き継いだことは、初めの入力でだけ伝える。返事も、一度だけ届く
    assert_eq!(house.arrivals("別の会話の続きをする"), 1);
    assert_eq!(
        house.arrivals(&format!("acz thread read acz:thread/{old}")),
        1
    );
    for words in ["一つ目ができた", "二つ目ができた"] {
        assert_eq!(house.requests(words), 1, "{words}");
    }
    let starts = house.records.of("start");
    let named: Vec<&Value> = starts.iter().map(|one| &one["env"]["WMH_ACTOR"]).collect();
    assert_eq!(named, [&json!(LEAD), &Value::Null, &json!(LEAD)]);
    assert_eq!(
        house.one("SELECT count(*) FROM messages WHERE stage <> 'closed'"),
        "0"
    );
    assert_eq!(
        house.one(&states(&old)),
        "completed",
        "前の会話は、動いていない"
    );
    assert_eq!(house.one(SEATED), new);
    stage.end(&house);
}

/// 続けるのと、部下の返信が同時に起きても、返信は続きの会話に一度だけ届く（ACZ-12、ACZ-37）
#[test]
fn acz_37_a_reply_that_meets_the_move_is_not_lost() {
    let house = house(&relay());
    let stage = begin(&house, &Wmh::default(), &["wmh"]);
    let child = begun(&house);
    let old = lead(&house);
    let gate = std::sync::Barrier::new(2);
    let told = std::thread::scope(|all| {
        let gate = &gate;
        let house = &house;
        let old = &old;
        let moving = all.spawn(move || {
            gate.wait();
            succeed(
                house,
                old,
                "continue",
                &new_operation(),
                json!({ "accept": true }),
            )
            .unwrap()
        });
        gate.wait();
        house.go("1.go");
        moving.join().unwrap()
    });
    // 返信が、止める前に前の会話へ届いて、応答が始まっていても、止めてから移す
    let new = id(&told);
    house.until(
        &format!("SELECT state FROM turns WHERE thread_id = '{child}' AND number = 1"),
        "completed",
    );
    let reply = "SELECT id FROM messages WHERE kind = 'reply'";
    let reply = house.one(reply);
    let at = format!(
        "SELECT group_concat(thread_id || iif(withdrawn_at IS NULL, '', '-'), ' ') FROM
         (SELECT * FROM turn_inputs WHERE message_id = '{reply}' ORDER BY id)"
    );
    let at = house.one(&at);
    let read_before = at == old;
    assert!(
        at == new || at == format!("{old}- {new}") || read_before,
        "{at}"
    );
    if read_before {
        // もう前の会話が読んだ。止まったTurnの記録に残る
        let turn =
            format!("SELECT count(*) FROM turns WHERE thread_id = '{old}' AND sent_at IS NOT NULL");
        assert_eq!(house.one(&turn), "2");
        // もう一度は届かないので、続きの会話に、番号で伝える
        say(&house, &new, "続けて");
        let first = format!("SELECT state FROM turns WHERE thread_id = '{new}' AND number = 1");
        house.until(&first, "completed");
        let about = house.one("SELECT reply_to FROM messages WHERE kind = 'reply'");
        let told = format!("- 返信。返した先は {about}（相手：acz:thread/{child}）");
        assert_eq!(house.arrivals(&told), 1);
    } else {
        house.until(
            &format!("SELECT state FROM turns WHERE thread_id = '{new}' AND number = 1"),
            "completed",
        );
        assert_eq!(house.requests("一つ目ができた"), 1);
    }
    assert_eq!(house.one(SEATED), new);
    stage.end(&house);
}

/// 前の会話を止めた後、移す前に落ちても、同じ操作IDで続きから行える。担当は、どの時点でも一つの会話だけにある
#[test]
fn acz_37_a_crash_after_the_stop_is_taken_up_again() {
    let script = Kind::Claude
        .begin(Script::new().with(launch(1)))
        .then("hold");
    let script = idle(script.with(launch(2)), 4);
    let house = house(&script);
    let stage = begin(&house, &Wmh::default(), &["wmh"]);
    house.say("始めて");
    house.wait_do("hold");
    let old = lead(&house);
    // 持ち主がいる間は、移す保存を行わない
    let alone = |runner: &acz_runner::Runner| runner.save_alone(house.who, |_| ());
    assert_eq!(stage.desk.talks.ask(alone), Some(Ok(None)));
    let operation = new_operation();
    std::thread::scope(|all| {
        let (house, old, operation) = (&house, &old, &operation);
        let moving = all
            .spawn(move || succeed(house, old, "continue", operation, json!({ "accept": true })));
        house.until(
            "SELECT count(*) FROM thread_holds WHERE reason = 'stopped'",
            "1",
        );
        stage.end(house);
        // 答えが届いていても、いなくてもよい
        let _ = moving.join();
    });
    let moved = house.one(NEW);
    assert_eq!(
        house.one(SEATED),
        if moved.is_empty() { &old } else { &moved }.to_string()
    );

    let stage = begin(&house, &Wmh::default(), &["wmh"]);
    let told = succeed(
        &house,
        &old,
        "continue",
        &operation,
        json!({ "accept": true }),
    )
    .unwrap();
    let new = id(&told);
    assert_eq!(told.body["again"], json!(!moved.is_empty()));
    assert_eq!(house.one("SELECT count(*) FROM threads"), "2");
    assert_eq!(house.one(SEATED), new);
    say(&house, &new, "続けて");
    house.until(&states(&new), "completed");
    stage.end(&house);
}

/// 失われるものと残るものは、止める前に示す。断られた会話は、止まらない。担当を替えると、登録できるまで待つ
#[test]
fn what_stays_behind_is_told_before_anything_stops() {
    let house = house(&idle(Script::new(), 4));
    let old = lead(&house);
    house.sql(&format!(
        r#"INSERT INTO notes (thread_id, version, content, author, reflected, at)
               VALUES ('{old}', 1, '{{"decided":[{{"id":1,"text":"日付順"}}],"last":1}}', 'user', 0, 'x');
           INSERT INTO thread_holds (thread_id, reason, at) VALUES ('{old}', 'cannot_start', 'x')"#
    ));
    let stage = begin(&house, &Wmh::default(), &["wmh"]);
    house.say("まだ読まれない");
    let operation = new_operation();
    let told = succeed(&house, &old, "replace", &operation, json!({})).unwrap();
    refused(&told, 409, "blocked");
    assert_eq!(told.body["needs"], json!(["accept"]));
    let detail = json!({ "inputs": 1, "unrecorded": 1, "background": false });
    assert_eq!(told.body["detail"], detail);
    let told = succeed(&house, &old, "continue", &operation, json!({})).unwrap();
    assert_eq!(
        told.body["detail"]["unrecorded"],
        json!(0),
        "続けるときは、同じ担当が持つ"
    );
    let told = succeed(
        &house,
        &old,
        "continue",
        &operation,
        json!({ "actor": "new" }),
    )
    .unwrap();
    refused(&told, 400, "invalid_input");
    let holds = "SELECT group_concat(reason) FROM thread_holds";
    assert_eq!(house.one(holds), "cannot_start", "止めていない");

    // 断られた後に、同じ操作IDで、承知して行える
    let ask = json!({ "accept": true, "actor_name": "次の担当" });
    let told = succeed(&house, &old, "replace", &operation, ask).unwrap();
    let new = id(&told);
    assert_eq!(told.body["inputs_left"], json!(1));
    let given = format!("SELECT count(*) FROM thread_actors WHERE thread_id = '{new}'");
    house.until(&given, "1");
    let shown = show(&house, &new);
    assert_eq!(shown["actor"]["name"], json!("次の担当"));
    let note = house.get(&format!("/api/v1/threads/{new}/note"));
    assert_eq!(note["unrecorded"], json!(1));
    let free = house.get("/api/v1/actors");
    assert_eq!(free["actors"][0]["ref"], json!(LEAD));
    assert_eq!(house.arrivals("まだ読まれない"), 0);

    // 残った入力は、利用者が続きの会話へ送れる。同じ操作IDでは、一度だけ
    let left = house.one(&format!(
        "SELECT id FROM turn_inputs WHERE thread_id = '{old}' AND kind = 'user' AND withdrawn_at IS NULL"
    ));
    let ask = json!({ "operation": new_operation(), "inputs": [left] });
    let carry = || house.change("POST", &format!("/api/v1/threads/{old}/carry"), &ask);
    let told = carry();
    assert_eq!(told.status, 200, "{told:?}");
    house.until(&states(&new), "completed");
    assert_eq!(carry().body["again"], json!(true));
    assert_eq!(house.arrivals("まだ読まれない"), 1);
    stage.end(&house);

    let stage = begin(&house, &Wmh::default(), &[]);
    for how in ["continue", "replace"] {
        let told = succeed(
            &house,
            &new,
            how,
            &new_operation(),
            json!({ "accept": true }),
        )
        .unwrap();
        refused(&told, 501, "unsupported");
    }
    assert_eq!(
        house.one("SELECT count(*) FROM thread_holds WHERE reason = 'stopped'"),
        "1"
    );
    stage.end(&house);
}

/// 起動した側が、`acz` で、自分の起動した会話を続ける。自分の会話は続けられない
#[test]
fn an_agent_continues_the_one_it_started() {
    let start = |more: &[&'static str]| {
        run(&[&["thread", "start", "--json", "--body", "頼む"], more].concat())
    };
    let script = Kind::Claude.begin(Script::new().with(launch(1)));
    let script = script
        .with(start(&["--profile", "担当"]))
        .with(wait("1.go"));
    let script = script
        .with(start(&["--continue", "<me.txt", "--accept"]))
        .with(start(&[
            "--continue",
            "<child.txt",
            "--actor",
            "new",
            "--accept",
        ]))
        .with(start(&["--continue", "<child.txt", "--accept"]));
    let script = idle(script.then("complete"), 4);
    let script = idle(idle(script.with(launch(2)), 4).with(launch(3)), 4);
    let house = house(&script);
    let wmh = Wmh::default();
    let stage = begin(&house, &wmh, &["wmh"]);
    house.say("始めて");
    house.until("SELECT count(*) FROM thread_actors", "2");
    let child = house.one(CHILD);
    house.until(
        &format!("SELECT state FROM turns WHERE thread_id = '{child}' AND number = 1"),
        "completed",
    );
    put(&house, "child.txt", &child);
    put(&house, "me.txt", &lead(&house));
    house.go("1.go");
    house.until(
        &format!("SELECT continued_by NOT NULL FROM threads WHERE id = '{child}'"),
        "1",
    );
    let new = house.one(NEW);
    house.until(
        &format!("SELECT state FROM turns WHERE thread_id = '{new}' AND number = 1"),
        "completed",
    );
    house.until(
        &format!(
            "SELECT state FROM turns WHERE thread_id = '{}' AND number = 1",
            lead(&house)
        ),
        "completed",
    );

    let all = house.records.of("command");
    let codes: Vec<i64> = all
        .iter()
        .map(|one| one["code"].as_i64().unwrap())
        .collect();
    assert_eq!((codes[0], codes[3]), (0, 0), "{all:?}");
    let error = |at: usize| {
        let out: Value = serde_json::from_str(all[at]["stdout"].as_str().unwrap()).unwrap();
        out["error"].clone()
    };
    assert_eq!(error(1)["code"], json!("blocked"));
    assert!(
        error(1)["message"].as_str().unwrap().contains("自分の会話"),
        "{}",
        error(1)
    );
    assert_eq!(error(2)["code"], json!("invalid_input"));
    let actors = "SELECT count(DISTINCT actor) || count(*) FROM thread_actors WHERE thread_id IN";
    assert_eq!(house.one(&format!("{actors} ('{child}', '{new}')")), "12");
    let held = format!(
        "SELECT thread_id FROM thread_actors WHERE detached_at IS NULL AND actor <> '{LEAD}'"
    );
    assert_eq!(house.one(&held), new);
    assert_eq!(wmh.made(), 1, "登録し直さない");
    let starter = format!("SELECT started_by FROM threads WHERE id = '{new}'");
    assert_eq!(house.one(&starter), lead(&house));
    stage.end(&house);
}
