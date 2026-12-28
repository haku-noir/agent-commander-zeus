//! 利用者の判断を、WMHとKBPへ送る口（11章、12章）。本物のサーバーと、偽の `wmh`、`kbp` で動かす。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::peer::calls;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::{LEAD, USER};

const Q: &str = "wmh:question/00000000000000000000000071";
const TASK: &str = "wmh:task/00000000000000000000000072";
const REPORT: &str = "wmh:report/00000000000000000000000073";
const P: &str = "kbp:proposal/00000000000000000000000074";
const RECORD: &str = "00000000000000000000000075";
const INBOX: &str = "/api/v1/inbox";
const DECISIONS: &str = "/api/v1/decisions";

fn made(reference: &str, state: &str) -> Value {
    data(
        json!({ "items": [{ "ref": format!("{reference}@1"), "state": state, "version": 1, "rev": 4, "made": false, "title": "題" }] }),
    )
}

fn ask(op: &str, what: &str, reference: &str, expect: i64, input: Value) -> Value {
    json!({ "operation": op, "what": what, "ref": reference, "expect": expect, "position": "試験:1", "input": input })
}

fn decide(house: &House, body: &Value) -> Told {
    house.change("POST", DECISIONS, body)
}

fn until(what: &str, mut is: impl FnMut() -> bool) {
    let end = Instant::now() + LIMIT;
    while !is() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 画面が見ていた更新番号と版を、そのまま渡す。利用者の担当、画面の経路、`human` を付ける。送り直しても、一度だけ送る
#[test]
fn a_decision_is_sent_once_exactly_as_it_was_seen() {
    let mut reviewed = made(Q, "open");
    reviewed["warnings"] = json!([{ "code": "not_undone", "message": "今の状態は戻さない", "ref": Q, "next": "link remove", "extra": "出さない" }]);
    let wmh = json!({ "question conclude": made(Q, "resolved"), "task accept": made(TASK, "done"), "review": reviewed });
    let kbp = json!({ "proposal return": made(P, "returned") });
    let house = house(&wmh, &kbp);
    let _live = house.start();
    let version = format!("{P}@2");
    for (what, reference, input, name, words) in [
        (
            "question.conclude",
            Q,
            json!({ "choice": 2, "text": "下でよい" }),
            "wmh",
            vec!["question", "conclude", Q],
        ),
        (
            "task.accept",
            TASK,
            json!({ "report": REPORT, "meets_current": true }),
            "wmh",
            vec!["task", "accept", TASK],
        ),
        (
            "proposal.return",
            &version,
            json!({ "reason": "例が足りない" }),
            "kbp",
            vec!["proposal", "return", &version],
        ),
    ] {
        let op = new_operation();
        let body = ask(&op, what, reference, 3, input.clone());
        for _ in 0..2 {
            let told = decide(&house, &body);
            assert_eq!(told.status, 200, "{told:?}");
            assert_eq!(
                (&told.body["state"], &told.body["what"], &told.body["ref"]),
                (&json!("done"), &json!(what), &json!(reference))
            );
            let items = &told.body["items"][0];
            assert_eq!(
                (&items["rev"], &items["title"]),
                (&json!(4), &Value::Null),
                "題は残さない"
            );
        }
        let all = sent(&house, name, &words[..2].join(" "));
        let more = [
            "--expect",
            "3",
            "--channel",
            "screen",
            "--as",
            USER,
            "--for",
            "human",
            "--op",
            &op,
        ];
        let want: Vec<&str> = words.iter().copied().chain(more).collect();
        assert_eq!(all.len(), 1, "{what}");
        assert_eq!(
            (&all[0].0[..want.len()], &all[0].1),
            (
                &want.iter().map(|one| (*one).to_owned()).collect::<Vec<_>>()[..],
                &input
            )
        );
        let mut other = body;
        other["expect"] = json!(4);
        assert_eq!(decide(&house, &other).body["error"], json!("op_mismatch"));
    }
    // 代理の記録は、記録の番号で指す。対象も更新番号も渡さない
    let op = new_operation();
    let body = json!({ "operation": op, "what": "review.cancel", "ref": Q, "position": "試験:1", "input": { "record": RECORD, "reason": "まだ" } });
    let row = decide(&house, &body).body;
    // 相手の注意は、画面が使うものだけを行に残す
    assert_eq!(
        (&row["state"], &row["record"], &row["expect"], &row["input"]),
        (&json!("done"), &json!(RECORD), &Value::Null, &Value::Null)
    );
    assert_eq!(
        row["warnings"],
        json!([{ "code": "not_undone", "message": "今の状態は戻さない", "ref": Q, "next": "link remove" }])
    );
    let (words, input) = sent(&house, "wmh", "review").remove(0);
    assert_eq!(words[..3], ["review", "--channel", "screen"]);
    assert_eq!(
        input,
        json!({ "items": [{ "record": RECORD, "action": "cancel", "reason": "まだ" }] })
    );
    assert_eq!(
        house.one("SELECT count(*) FROM notifications WHERE kind = 'decision_not_made'"),
        "0"
    );
}

/// 結果の分からない判断は、待ちのまま、同じ操作IDで送り直す。その間、同じ対象には、版が違っても、次の判断を受けず、先のものを
/// 示す。ほかの対象と、もう一方の製品は待たせない
#[test]
fn acz_29_an_unknown_result_is_asked_again_and_blocks_the_next_decision() {
    let house = house(
        &json!({ "question answer": refuse("busy"), "goal achieve": made(TASK, "achieved") }),
        &json!({ "proposal accept": made(P, "accepted") }),
    );
    let _live = house.start();
    let op = new_operation();
    let first = ask(
        &op,
        "question.answer",
        Q,
        3,
        json!({ "kind": "counter", "text": "急ぎますか" }),
    );
    let told = decide(&house, &first);
    assert_eq!(
        (told.status, &told.body["state"]),
        (200, &json!("pending")),
        "{told:?}"
    );
    assert_eq!(told.body["trouble"], json!("架空のわけ"));
    let next = ask(
        &new_operation(),
        "question.conclude",
        &format!("{Q}@2"),
        4,
        json!({ "choice": 1 }),
    );
    let told = decide(&house, &next);
    assert_eq!(
        (told.status, &told.body["error"]),
        (409, &json!("blocked")),
        "{told:?}"
    );
    assert_eq!(told.body["detail"]["pending"]["op"], json!(op));
    let other = ask(
        &new_operation(),
        "proposal.accept",
        &format!("{P}@1"),
        1,
        json!({}),
    );
    assert_eq!(decide(&house, &other).body["state"], json!("done"));
    let open = house.get(&format!("{DECISIONS}?open=true"));
    assert_eq!(open["decisions"].as_array().unwrap().len(), 1, "{open}");
    let inbox = house.get(&format!("{INBOX}?product=wmh"));
    assert_eq!(
        inbox["products"][0]["sending"][0]["op"],
        json!(op),
        "{inbox}"
    );

    set(
        &house,
        &json!({ "question answer": made(Q, "open"), "question conclude": made(Q, "resolved") }),
        &json!({}),
    );
    house.until(
        "SELECT state FROM outbox WHERE command = 'question answer'",
        "done",
    );
    let all = sent(&house, "wmh", "question answer");
    assert!(
        all.len() >= 2 && all.iter().all(|one| *one == all[0]),
        "{all:?}"
    );
    assert_eq!(
        decide(&house, &next).body["state"],
        json!("done"),
        "断られた操作IDは、使われていない"
    );
}

/// 見た後に変わっていれば、送り直さず、利用者に返す。断られたときも同じ。画面が待っていなければ、知らせる
#[test]
fn a_decision_overtaken_by_a_change_comes_back_to_the_person() {
    let house = house(
        &json!({ "question conclude": refuse("conflict"), "task accept": refuse("not_permitted") }),
        &json!({}),
    );
    let live = house.start();
    for (what, reference, input, state) in [
        ("question.conclude", Q, json!({ "text": "下" }), "conflict"),
        ("task.accept", TASK, json!({ "report": REPORT }), "refused"),
    ] {
        let told = decide(&house, &ask(&new_operation(), what, reference, 3, input));
        assert_eq!(
            (&told.body["state"], &told.body["message"]),
            (&json!(state), &json!("架空のわけ")),
            "{told:?}"
        );
    }
    assert_eq!(sent(&house, "wmh", "question conclude").len(), 1);
    let told = "SELECT count(*) FROM notifications WHERE kind = 'decision_not_made'";
    assert_eq!(house.one(told), "0", "画面が見ている");
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    house.sql(&format!(
        r#"INSERT INTO outbox (op_id, product, command, input, actor, state, created_at)
             VALUES ('{}', 'wmh', 'question conclude', '{{"what":"question.conclude","ref":"{Q}","expect":3,"input":{{"choice":1}}}}', '{USER}', 'pending', 'x')"#,
        new_operation()
    ));
    let _live = house.start();
    house.until(told, "1");
    let body = "SELECT (body ->> 'state') || (body ->> 'ref') FROM notifications WHERE kind = 'decision_not_made'";
    assert_eq!(house.one(body), format!("conflict{Q}"));
}

/// 送る途中のどこで落ちても、始め直せば、同じ操作IDと同じ中身で送る
#[test]
fn acz_29_a_crash_while_sending_loses_no_decision() {
    let house = house(
        &json!({ "question conclude": { "hang": true } }),
        &json!({}),
    );
    let live = house.start();
    let op = new_operation();
    let body = ask(&op, "question.conclude", Q, 3, json!({ "choice": 1 }));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            house.call(
                "POST",
                &[("Authorization", &bearer(&house))],
                DECISIONS,
                Some(&body),
            )
        });
        until("送らない", || {
            !sent(&house, "wmh", "question conclude").is_empty()
        });
        live.kill();
    });
    assert_eq!(house.one("SELECT state FROM outbox"), "pending");
    set(
        &house,
        &json!({ "question conclude": made(Q, "resolved") }),
        &json!({}),
    );
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();
    house.until("SELECT state FROM outbox", "done");
    let all = sent(&house, "wmh", "question conclude");
    assert!(all.len() == 2 && all[0] == all[1], "{all:?}");
    assert!(all[0].0.contains(&op));
}

/// 書いていない操作と、足りないか余る中身は、製品を呼ばず、何も残さずに断る
#[test]
fn only_the_listed_decisions_reach_a_product() {
    let house = house(&json!({}), &json!({}));
    let _live = house.start();
    let version = format!("{P}@1");
    for (what, reference, expect, input) in [
        ("backup.restore", Q, json!(3), json!({})),
        ("task.accept", Q, json!(3), json!({ "report": REPORT })),
        ("proposal.accept", P, json!(3), json!({})),
        ("proposal.accept", Q, json!(3), json!({})),
        ("question.conclude", Q, Value::Null, json!({ "choice": 1 })),
        ("question.conclude", Q, json!(3), json!({})),
        (
            "question.conclude",
            Q,
            json!(3),
            json!({ "choice": 1, "decided_by": LEAD }),
        ),
        ("question.conclude", Q, json!(3), json!({ "choice": "1" })),
        (
            "proposal.reject",
            &version,
            json!(3),
            json!({ "reason": " " }),
        ),
        ("review.cancel", Q, Value::Null, json!({ "record": RECORD })),
        ("review.confirm", Q, json!(3), json!({ "record": RECORD })),
        ("review.erase", Q, Value::Null, json!({ "record": RECORD })),
    ] {
        let body = json!({ "operation": new_operation(), "what": what, "ref": reference, "expect": expect, "position": "試験:1", "input": input });
        let told = decide(&house, &body);
        assert_eq!(
            (told.status, &told.body["error"]),
            (400, &json!("invalid_input")),
            "{body}"
        );
    }
    let all = ["wmh", "kbp"].map(|name| calls(&house.at("conf"), name));
    let other = all.iter().flatten().filter(|call| {
        !["version", "changes", "links"].contains(&call["operation"].as_str().unwrap())
    });
    assert_eq!(other.count(), 0);
    assert_eq!(house.one("SELECT count(*) FROM outbox"), "0");
}

/// 待ちの間に、相手が控えから戻った。同じ更新番号が別の中身を指し得るので、もう送らず、決め直してもらう。始め直した後の、
/// 初めの一回も同じ
#[test]
fn acz_29_a_decision_is_not_sent_into_a_restored_product() {
    for again in [false, true] {
        let house = house(&json!({ "question conclude": refuse("busy") }), &json!({}));
        let live = house.start();
        house.until(
            "SELECT count(*) FROM feed_positions WHERE purpose = 'inputs'",
            "2",
        );
        let body = ask(
            &new_operation(),
            "question.conclude",
            Q,
            3,
            json!({ "choice": 1 }),
        );
        assert_eq!(decide(&house, &body).body["state"], json!("pending"));
        let _live = match again {
            false => live,
            true => {
                live.kill();
                house.sql("UPDATE meta SET crashed_at = NULL");
                house.start()
            }
        };
        let restored = data(json!({ "position": "新:1", "items": [] }));
        let mut wmh = json!({ "changes --after 試験:1": refuse("resync"), "changes": restored, "question conclude": refuse("busy") });
        set(&house, &wmh, &json!({}));
        house.until("SELECT state FROM outbox", "missing");
        let before = sent(&house, "wmh", "question conclude").len();
        let told = "SELECT group_concat(body ->> 'state') FROM notifications WHERE kind = 'decision_not_made'";
        assert_eq!(house.one(told), "missing");
        let open = house.get(&format!("{DECISIONS}?open=true"));
        assert_eq!(open["decisions"][0]["state"], json!("missing"), "{open}");
        // 送り直すか決める前に見せる中身と、下したときの番号
        assert_eq!(
            (
                &open["decisions"][0]["expect"],
                &open["decisions"][0]["input"]
            ),
            (&json!(3), &json!({ "choice": 1 })),
        );
        // 戻った後に決め直したものは、巻き込まない。結果がすぐに分からなければ、送り直す
        let mut next = ask(
            &new_operation(),
            "question.conclude",
            Q,
            1,
            json!({ "choice": 2 }),
        );
        next["position"] = json!("新:1");
        if !again {
            assert_eq!(decide(&house, &next).body["state"], json!("pending"));
        }
        wmh["question conclude"] = made(Q, "resolved");
        set(&house, &wmh, &json!({}));
        if again {
            assert_eq!(decide(&house, &next).body["state"], json!("done"));
        }
        let last = "SELECT state FROM outbox ORDER BY created_at DESC, op_id DESC LIMIT 1";
        house.until(last, "done");
        let after = sent(&house, "wmh", "question conclude").split_off(before);
        assert!(
            after
                .iter()
                .all(|(_, input)| *input == json!({ "choice": 2 })),
            "{after:?}"
        );
    }
}

/// 画面が見てから判断を下すまでに、相手が控えから戻った。一度も送らずに、読み直してもらう。位置は、対象と一緒に返したものだけを
/// 受ける
#[test]
fn acz_29_what_was_seen_before_a_restore_is_never_decided() {
    let show = data(json!({ "items": [{ "ref": Q, "status": "ok", "rev": 3 }] }));
    let mut wmh = json!({ "show": show, "inbox": data(json!({ "items": [] })), "question conclude": made(Q, "resolved") });
    let house = house(&wmh, &json!({}));
    let _live = house.start();
    let read = |path: &str| house.get(path)["position"].clone();
    let look = format!("/api/v1/outside?ref={Q}");
    assert_eq!(read(&look), json!("試験:1"));
    // 位置は、対象より先に取る。後に取ると、間に戻ったことに気付けない
    read(&look);
    let all = calls(&house.at("conf"), "wmh");
    let shows = |call: &&Value| call["operation"] == "show";
    let last: Vec<_> = all.iter().skip_while(|call| !shows(call)).skip(1).collect();
    let second = last.iter().position(shows).unwrap();
    assert!(
        last[..second]
            .iter()
            .any(|call| call["operation"] == "changes"),
        "{last:?}"
    );
    let inbox = house.get(&format!("{INBOX}?product=wmh"));
    assert_eq!(inbox["products"][0]["position"], json!("試験:1"), "{inbox}");
    wmh["changes --after 試験:1"] = refuse("resync");
    wmh["changes"] = data(json!({ "position": "新:1", "items": [] }));
    set(&house, &wmh, &json!({}));
    let mut body = ask(
        &new_operation(),
        "question.conclude",
        Q,
        3,
        json!({ "choice": 1 }),
    );
    let told = decide(&house, &body);
    assert_eq!(
        (&told.body["state"], &told.body["code"]),
        (&json!("conflict"), &json!("resync")),
        "{told:?}"
    );
    assert!(sent(&house, "wmh", "question conclude").is_empty());
    for odd in [
        Value::Null,
        json!(1),
        json!(""),
        json!("--op"),
        json!("新:1 x"),
    ] {
        body["position"] = odd;
        body["operation"] = json!(new_operation());
        assert_eq!(
            decide(&house, &body).body["error"],
            json!("invalid_input"),
            "{body}"
        );
    }
    body["position"] = read(&look);
    body["operation"] = json!(new_operation());
    assert_eq!(decide(&house, &body).body["state"], json!("done"));
    // 変化を扱えない版なら、`null` を返し、そのまま受ける
    wmh["changes"] = refuse("unsupported");
    set(&house, &wmh, &json!({}));
    body["position"] = read(&look);
    body["operation"] = json!(new_operation());
    assert_eq!(body["position"], Value::Null);
    assert_eq!(decide(&house, &body).body["state"], json!("done"));
    // 位置を取れなければ、対象も「取得できない」
    wmh["changes"] = refuse("busy");
    set(&house, &wmh, &json!({}));
    assert_eq!(house.get(&look)["state"], json!("unavailable"));
}

/// 保管するときに、担当を「活動の終わり」にできる。WMHが断っても、保管は済んだままで、断られたことを知らせる。担当のない会話
/// では、尋ねない
#[test]
fn an_actor_is_retired_when_its_talk_is_archived() {
    for (say, told) in [(made(LEAD, "retired"), "0"), (refuse("not_permitted"), "1")] {
        let house = house(&json!({ "actor edit": say }), &json!({}));
        let _live = house.start();
        let path = house.thread("archive");
        assert_eq!(house.get(&path)["retire"], json!(false));
        let ask = |retire: bool| json!({ "operation": new_operation(), "letters": [], "inputs": [], "unrecorded": 0, "retire": retire });
        let refused = house.change("POST", &path, &ask(true));
        assert_eq!(refused.body["error"], json!("blocked"), "{refused:?}");
        house.sql(&format!(
            "INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{LEAD}', 'x' FROM threads"
        ));
        assert_eq!(house.get(&path)["retire"], json!(true));
        let done = house.change("POST", &path, &ask(true));
        assert_eq!(done.status, 200, "{done:?}");
        house.until("SELECT count(*) FROM outbox WHERE state = 'pending'", "0");
        let (words, input) = sent(&house, "wmh", "actor edit").remove(0);
        assert_eq!(
            words[..7],
            ["actor", "edit", LEAD, "--channel", "screen", "--as", USER]
        );
        assert_eq!(input, json!({ "state": "retired" }));
        assert_eq!(house.one("SELECT count(archived_at) FROM threads"), "1");
        let notices = "SELECT count(*) FROM notifications WHERE kind = 'decision_not_made' AND body ->> 'what' = 'actor.retire'";
        assert_eq!(house.one(notices), told);
        if told != "0" {
            continue;
        }
        // 終わりにした担当は選べない。WMHで活動中に戻せば、また選べる
        let workspace = house.one("SELECT workspace_id FROM threads LIMIT 1");
        for (state, free, status) in [("retired", 0, 409), ("active", 1, 200)] {
            let listed =
                json!([{ "ref": LEAD, "title": "架空", "state": state, "actor_kind": "agent" }]);
            let list = data(json!({ "items": listed }));
            set(&house, &json!({ "actor list": list }), &json!({}));
            let shown = house.get("/api/v1/actors")["actors"].clone();
            assert_eq!(shown.as_array().unwrap().len(), free, "{state} {shown}");
            let new = json!({ "operation": new_operation(), "workspace": workspace, "provider": "claude", "actor": LEAD });
            let made = house.change("POST", "/api/v1/threads", &new);
            assert_eq!(made.status, status, "{state} {made:?}");
        }
    }
}

/// 相手が控えから戻って、行われた判断が消えた。利用者に示し、今の様子を見て選んだときだけ、同じ操作IDで送り直す。送らないとも
/// 決められる
#[test]
fn acz_29_a_decision_lost_in_a_restore_is_offered_again() {
    let mut wmh =
        json!({ "question conclude": made(Q, "resolved"), "task accept": made(TASK, "done") });
    let house = house(&wmh, &json!({}));
    let live = house.start();
    house.until(
        "SELECT count(*) FROM feed_positions WHERE purpose = 'sent'",
        "2",
    );
    let ops = [new_operation(), new_operation()];
    let bodies = [
        ask(&ops[0], "question.conclude", Q, 3, json!({ "choice": 1 })),
        ask(&ops[1], "task.accept", TASK, 5, json!({ "report": REPORT })),
    ];
    for body in &bodies {
        assert_eq!(decide(&house, body).body["state"], json!("done"));
    }
    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    wmh["changes --after 試験:1"] = refuse("resync");
    wmh["changes"] = data(json!({ "position": "新:1", "items": [] }));
    wmh["history"] =
        json!({ "data": { "events": [] }, "more": { "limited": 0, "withheld": 0, "next": null } });
    set(&house, &wmh, &json!({}));
    let _live = house.start();
    house.until("SELECT count(*) FROM outbox WHERE state = 'missing'", "2");
    assert_eq!(
        house.one("SELECT body ->> 'count' FROM notifications WHERE kind = 'decisions_lost'"),
        "2"
    );
    let open = house.get(&format!("{DECISIONS}?open=true"))["decisions"].clone();
    assert_eq!(
        (open.as_array().unwrap().len(), &open[0]["code"]),
        (2, &json!("lost")),
        "{open}"
    );
    assert_eq!(
        sent(&house, "wmh", "question conclude").len(),
        1,
        "自動では送らない"
    );
    let post = |op: &str, what: &str, more: Value| {
        let mut body = more;
        body["operation"] = json!(new_operation());
        house.change("POST", &format!("{DECISIONS}/{op}/{what}"), &body)
    };
    let changed = post(
        &ops[0],
        "resend",
        json!({ "expect": 4, "position": "新:1" }),
    );
    assert_eq!(
        (changed.status, &changed.body["error"]),
        (409, &json!("conflict")),
        "{changed:?}"
    );
    let again = post(
        &ops[0],
        "resend",
        json!({ "expect": 3, "position": "新:1" }),
    );
    assert_eq!(again.body["state"], json!("done"), "{again:?}");
    let all = sent(&house, "wmh", "question conclude");
    assert!(all.len() == 2 && all[0] == all[1], "{all:?}");
    let dropped = post(&ops[1], "drop", json!({}));
    assert_eq!(dropped.body["state"], json!("abandoned"), "{dropped:?}");
    assert_eq!(
        post(
            &ops[1],
            "resend",
            json!({ "expect": 5, "position": "新:1" })
        )
        .body["error"],
        json!("blocked")
    );
    assert_eq!(sent(&house, "wmh", "task accept").len(), 1);
    let open = house.get(&format!("{DECISIONS}?open=true"));
    assert_eq!(open["decisions"], json!([]));
}
