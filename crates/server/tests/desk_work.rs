//! WMHの仕事の一覧、任せた権利、起票と改訂、公開範囲の変更（12章「仕事」「任せる範囲」）。本物のサーバーと、偽の `wmh` で動かす。

mod common;

use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::{LEAD, USER};

const GOAL: &str = "wmh:goal/00000000000000000000000071";
const TASK: &str = "wmh:task/00000000000000000000000072";
const GRANT: &str = "00000000000000000000000073";
const LIST: &str = "/api/v1/outside/list";
const GRANTS: &str = "/api/v1/outside/grants";
const NAMES: &str = "/api/v1/outside/names";
const DECISIONS: &str = "/api/v1/decisions";
const TRY: &str = "/api/v1/decisions/try";

fn made(reference: &str) -> Value {
    data(json!({ "items": [{ "ref": reference, "state": "active", "rev": 4 }] }))
}

fn paged(data: Value, limited: u64, next: Value) -> Value {
    json!({ "data": data, "more": { "limited": limited, "withheld": null, "next": next } })
}

fn grant(id: &str, target: &str) -> Value {
    json!({ "id": id, "target": target, "right": "plan", "to": LEAD, "from": USER, "effective": true })
}

fn ask(what: &str, reference: &str, input: Value) -> Value {
    json!({ "operation": new_operation(), "what": what, "ref": reference, "expect": 3, "position": "試験:1", "input": input })
}

fn decide(house: &House, body: &Value) -> Told {
    house.change("POST", DECISIONS, body)
}

/// 画面が待つ10秒では、混んだPCで終わらないことがある。結果が出るまで、同じ操作を送り直す
fn finished(house: &House, body: &Value) -> Told {
    let end = std::time::Instant::now() + LIMIT;
    loop {
        let told = decide(house, body);
        if told.body["state"] != json!("pending") {
            return told;
        }
        assert!(std::time::Instant::now() < end, "終わらない: {told:?}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// 一覧と、任せた権利。「取得できない」と、読み切れない分を、「ない」と返さない。書き方の違う絞り込みは、製品に渡さない
#[test]
fn a_list_is_whole_or_says_it_is_not() {
    let item = json!({ "ref": GOAL, "status": "ok", "title": "架空の目標", "rev": 3 });
    let page = paged(json!({ "items": [item], "restricted": [] }), 2, json!("次"));
    let more = [grant("a", TASK), grant("b", &format!("{GOAL}@2"))];
    let grants = json!([
        paged(json!({ "grants": [grant("c", GOAL)] }), 2, json!("続き")),
        paged(json!({ "grants": more }), 0, Value::Null)
    ]);
    let house = house(
        &json!({ "list goal": page, "list": page, "grant list": grants }),
        &json!({}),
    );
    let _live = house.start();
    let told = house.get(&format!(
        "{LIST}?kind=goal&state=active,candidate&assignee={LEAD}&limit=1"
    ));
    assert_eq!(
        (&told["state"], &told["position"]),
        (&json!("read"), &json!("試験:1"))
    );
    assert_eq!(
        told["page"],
        json!({ "items": [item], "limited": 2, "next": "次" })
    );
    let words = &sent(&house, "wmh", "list goal")[0].0;
    let words = words.join(" ");
    for part in [
        "--state active,candidate",
        "--limit 1",
        &format!("--assignee {LEAD}"),
        &format!("--as {USER} --for human"),
    ] {
        assert!(words.contains(part), "{words}");
    }
    let told = house.get(&format!("{GRANTS}?target={GOAL}&to={LEAD}"));
    let ids: Vec<_> = told["grants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["id"].clone())
        .collect();
    assert_eq!(ids, [json!("c"), json!("b")], "{told}");
    let cut = paged(json!({ "grants": [] }), 1, Value::Null);
    for (list, grants) in [
        (refuse("busy"), refuse("busy")),
        (data(json!({})), cut),
        (json!({ "raw": "壊れた答え" }), data(json!({}))),
    ] {
        set(
            &house,
            &json!({ "list goal": list, "grant list": grants }),
            &json!({}),
        );
        let told = house.get(&format!("{LIST}?kind=goal"));
        assert_eq!(
            (&told["state"], &told["page"]),
            (&json!("unavailable"), &Value::Null),
            "{told}"
        );
        let told = house.get(GRANTS);
        assert_eq!(
            (&told["state"], &told["grants"]),
            (&json!("unavailable"), &Value::Null),
            "{told}"
        );
    }
    let before = sent(&house, "wmh", "list goal").len();
    for odd in [
        "kind=secret",
        "kind=goal&state=--as",
        "kind=goal&goal=x",
        "kind=goal&depth=all",
        "kind=goal&limit=0",
        "kind=goal&after=--op",
        "kind=goal&more=1",
    ] {
        let told = house.change("GET", &format!("{LIST}?{odd}"), &Value::Null);
        assert_eq!(told.status, 400, "{odd} {told:?}");
    }
    assert_eq!(sent(&house, "wmh", "list goal").len(), before);
}

/// 参照の題は、50件ずつ尋ねて返す。一つでも読めなければ、全部を読めないとする。WMHの参照でないものは渡さない
#[test]
fn the_titles_of_records_are_asked_for_together() {
    let named = json!({ "ref": GOAL, "status": "ok", "title": "架空の目標", "state": "active", "summary": "要約" });
    let house = house(
        &json!({ "resolve": data(json!({ "items": [named] })) }),
        &json!({}),
    );
    let _live = house.start();
    let ids = (100..160).map(|one| format!("wmh:task/{one:026}"));
    let refs: Vec<String> = ids.chain([format!("{GOAL}@2"), LEAD.into()]).collect();
    let told = house.get(&format!("{NAMES}?ref={}", refs.join(",")));
    assert_eq!(told["state"], json!("read"), "{told}");
    assert_eq!(
        told["items"][0],
        json!({ "ref": GOAL, "status": "ok", "title": "架空の目標", "state": "active" })
    );
    let calls = sent(&house, "wmh", "resolve");
    let asked = |words: &[String]| words.iter().filter(|word| word.starts_with("wmh:")).count();
    // 利用者の参照は `--as` でも渡る
    assert_eq!(
        calls
            .iter()
            .map(|(words, _)| asked(words) - 1)
            .collect::<Vec<_>>(),
        [50, 12]
    );
    set(&house, &json!({ "resolve": refuse("busy") }), &json!({}));
    let told = house.get(&format!("{NAMES}?ref={GOAL}"));
    assert_eq!(
        (&told["state"], &told["items"]),
        (&json!("unavailable"), &Value::Null),
        "{told}"
    );
    let before = sent(&house, "wmh", "resolve").len();
    let many = vec![GOAL; 201].join(",");
    for odd in [
        "",
        "--as",
        "kbp:entry/00000000000000000000000071",
        "wmh:secret/1",
        &many,
    ] {
        let told = house.change("GET", &format!("{NAMES}?ref={odd}"), &Value::Null);
        assert_eq!(told.status, 400, "{odd} {told:?}");
    }
    assert_eq!(sent(&house, "wmh", "resolve").len(), before);
}

/// 起票には参照も更新番号も渡さず、直すときは渡す。送り直しても一度だけ。結果を待つ起票があっても、別の起票は受ける
#[test]
fn new_work_is_made_once_and_edited_as_it_was_seen() {
    let house = house(
        &json!({ "task add": made(TASK), "task edit": made(TASK), "goal add": refuse("busy"), "question ask": made(GOAL) }),
        &json!({}),
    );
    let _live = house.start();
    let fresh = |what: &str, input: Value| json!({ "operation": new_operation(), "what": what, "position": "試験:1", "input": input });
    let input = json!({ "title": "架空の作業", "conditions": ["条件"], "goals": [GOAL], "ready": true, "ai": { "all": "allow", "except": { "codex": "deny" } } });
    let body = fresh("task.add", input.clone());
    for _ in 0..2 {
        let told = decide(&house, &body);
        assert_eq!(
            (&told.body["state"], &told.body["items"][0]["ref"]),
            (&json!("done"), &json!(TASK)),
            "{told:?}"
        );
    }
    let all = sent(&house, "wmh", "task add");
    assert_eq!((all.len(), &all[0].1), (1, &input));
    assert_eq!(all[0].0[..4], ["task", "add", "--channel", "screen"]);
    let told = decide(
        &house,
        &ask(
            "task.edit",
            TASK,
            json!({ "summary": "", "parent": null, "reason": "わけ" }),
        ),
    );
    assert_eq!(told.body["state"], json!("done"), "{told:?}");
    assert_eq!(
        sent(&house, "wmh", "task edit")[0].0[..5],
        ["task", "edit", TASK, "--expect", "3"]
    );
    for _ in 0..2 {
        let told = decide(&house, &fresh("goal.add", json!({ "title": "架空の目標" })));
        assert_eq!(told.body["state"], json!("pending"), "{told:?}");
    }
    let mut odd = vec![
        fresh("task.add", json!({ "summary": "題がない" })),
        fresh("task.edit", json!({ "title": "参照がない" })),
        ask("task.add", TASK, json!({ "title": "参照がある" })),
        ask("task.edit", TASK, json!({ "reason": "直すものがない" })),
        ask("task.edit", TASK, json!({ "title": null })),
        ask("task.edit", TASK, json!({ "ai": { "all": "allow" } })),
        ask("goal.edit", GOAL, json!({ "criteria": ["行ではない"] })),
        ask("visibility", TASK, json!({ "ai": { "all": "ときどき" } })),
        ask("visibility", TASK, json!({ "reason": "値がない" })),
        ask(
            "run.settle",
            TASK,
            json!({ "to": "unknown", "reason": "わけ" }),
        ),
        ask("grant.take-over", TASK, json!({})),
    ];
    odd[3]["expect"] = json!(3);
    for body in &odd {
        assert_eq!(decide(&house, body).status, 400, "{body}");
    }
}

/// 公開範囲を緩める前に、何が送れるようになるかを返す。見ずに緩めることも、見た後に増えたまま緩めることもできない。厳しくするのは、
/// すぐ行える
#[test]
fn nothing_is_loosened_before_it_is_shown() {
    let closed = json!({ "all": "allow", "except": { "codex": "deny" } });
    let of = |reference: &str| json!({ "ref": reference, "status": "ok", "title": "架空の題", "state": "active", "rev": 3, "ai": closed, "external": "none" });
    let both = data(json!({ "items": [{ "ref": GOAL }, { "ref": format!("{TASK}@1") }] }));
    let shows = |all: &[Value]| data(json!({ "items": all }));
    let mut wmh = json!({ "visibility --dry-run": both, "visibility": both, "show": shows(&[of(GOAL), of(TASK)]) });
    let house = house(&wmh, &json!({}));
    let _live = house.start();
    let look = |input: &Value| {
        let told = house.change(
            "POST",
            TRY,
            &json!({ "what": "visibility", "ref": GOAL, "expect": 3, "input": input }),
        );
        assert_eq!(told.status, 200, "{told:?}");
        told.body
    };
    let opens = |told: &Value| {
        let items = told["changes"]["items"].as_array().unwrap().iter();
        items.map(|one| one["opens"].clone()).collect::<Vec<_>>()
    };
    let open = json!({ "ai": { "all": "allow", "except": {} } });
    let mut linked = open.clone();
    linked["linked"] = json!(true);
    linked["external"] = json!("limited");
    assert_eq!(
        opens(&look(&open)),
        [json!(["codex"]), json!([])],
        "結んだ記録には、緩む分は伝わらない"
    );
    let told = look(&linked);
    assert_eq!(
        opens(&told),
        [json!(["codex", "external"]), json!(["codex", "external"])],
        "{told}"
    );
    assert_eq!(
        (
            &told["changes"]["loosens"],
            &told["changes"]["items"][0]["title"]
        ),
        (&json!(true), &json!("架空の題"))
    );
    assert_eq!(
        look(&json!({ "ai": closed }))["changes"]["loosens"],
        json!(false)
    );

    let told_seen = told["changes"]["seen"].clone();
    let mut body = ask("visibility", GOAL, linked);
    let told = decide(&house, &body);
    assert_eq!(
        (&told.body["error"], &told.body["needs"]),
        (&json!("blocked"), &json!(["seen"])),
        "{told:?}"
    );
    let seen = told_seen;
    let opened = json!(["codex", "external"]);
    assert_eq!(
        seen,
        json!({ "items": { GOAL: opened, format!("{TASK}@1"): opened }, "hidden": 0 })
    );
    // 見せていないものか、見せていない先が一つでも増えれば、断る
    for less in [
        json!({ "items": { GOAL: opened }, "hidden": 0 }),
        json!({ "items": { GOAL: opened, format!("{TASK}@1"): ["codex"] }, "hidden": 0 }),
    ] {
        body["seen"] = less;
        assert_eq!(
            decide(&house, &body).body["error"],
            json!("conflict"),
            "{body}"
        );
    }
    // 参照を示せないものがあれば、指した対象がもう緩くても、緩むとみなす
    let (mut open_now, input) = (
        of(GOAL),
        json!({ "ai": { "all": "allow", "except": {} }, "linked": true }),
    );
    open_now["ai"] = json!({ "all": "allow", "except": {} });
    let some = |hidden: u64| json!({ "data": { "items": [{ "ref": GOAL }] }, "more": { "limited": 0, "withheld": hidden, "next": null } });
    let mut hiding =
        json!({ "visibility --dry-run": some(1), "visibility": both, "show": shows(&[open_now]) });
    set(&house, &hiding, &json!({}));
    let told = look(&input);
    assert_eq!(
        (&told["changes"]["loosens"], &told["changes"]["seen"]),
        (&json!(true), &json!({ "items": {}, "hidden": 1 })),
        "{told}"
    );
    let mut hidden = ask("visibility", GOAL, input);
    assert_eq!(decide(&house, &hidden).body["needs"], json!(["seen"]));
    hidden["seen"] = told["changes"]["seen"].clone();
    hiding["visibility --dry-run"] = some(2);
    set(&house, &hiding, &json!({}));
    assert_eq!(decide(&house, &hidden).body["error"], json!("conflict"));
    let dry = "--dry-run".to_owned();
    assert!(
        sent(&house, "wmh", "visibility")
            .iter()
            .all(|(words, _)| words.contains(&dry))
    );
    hiding["visibility --dry-run"] = some(1);
    set(&house, &hiding, &json!({}));
    assert_eq!(finished(&house, &hidden).body["state"], json!("done"));
    set(&house, &wmh, &json!({}));
    body["seen"] = seen;
    assert_eq!(finished(&house, &body).body["state"], json!("done"));
    // 済んだ後は、もう緩まない。送り直しは、確かめ直さずに同じ結果を返す
    wmh["visibility --dry-run"] = refuse("busy");
    set(&house, &wmh, &json!({}));
    assert_eq!(finished(&house, &body).body["state"], json!("done"));
    let told = decide(&house, &ask("visibility", GOAL, open.clone()));
    assert_eq!(
        told.body["error"],
        json!("unavailable"),
        "確かめられなければ、緩めない: {told:?}"
    );
    wmh["visibility --dry-run"] = refuse("conflict");
    set(&house, &wmh, &json!({}));
    assert_eq!(look(&open)["changes"]["refused"]["code"], json!("conflict"));
    wmh["visibility --dry-run"] = both;
    set(&house, &wmh, &json!({}));
    assert_eq!(
        finished(&house, &ask("visibility", GOAL, json!({ "ai": closed }))).body["state"],
        json!("done")
    );
}

/// 任せる前に、もう任せてあるものを返す。取り消すのは、見ていた対象の権利だけ
#[test]
fn a_right_is_given_and_revoked_as_it_was_seen() {
    let shown = data(
        json!({ "items": [{ "ref": GOAL, "status": "ok", "title": "架空の目標", "state": "active" }] }),
    );
    let house = house(
        &json!({ "grant give": made(GOAL), "grant revoke": made(GOAL), "show": shown, "grant list": data(json!({ "grants": [grant(GRANT, GOAL)] })) }),
        &json!({}),
    );
    let _live = house.start();
    let input = json!({ "right": "accept", "to": LEAD, "may_delegate": false });
    let told = house
        .change(
            "POST",
            TRY,
            &json!({ "what": "grant.give", "ref": GOAL, "expect": 3, "input": input }),
        )
        .body;
    assert_eq!(
        (
            &told["changes"]["loosens"],
            &told["changes"]["given"][0]["id"]
        ),
        (&json!(true), &json!(GRANT)),
        "{told}"
    );
    assert_eq!(
        finished(&house, &ask("grant.give", GOAL, input)).body["state"],
        json!("done")
    );
    let revoke = |target: &str, grant: &str| {
        finished(
            &house,
            &ask(
                "grant.revoke",
                target,
                json!({ "grant": grant, "reason": "わけ" }),
            ),
        )
        .body
    };
    assert_eq!(revoke(TASK, GRANT)["error"], json!("invalid_input"));
    assert_eq!(
        revoke(GOAL, "00000000000000000000000079")["error"],
        json!("conflict")
    );
    assert!(sent(&house, "wmh", "grant revoke").is_empty());
    assert_eq!(revoke(GOAL, GRANT)["state"], json!("done"));
    assert_eq!(
        sent(&house, "wmh", "grant revoke")[0].0[..4],
        ["grant", "revoke", "--expect", "3"]
    );
    let told = house.change(
        "POST",
        TRY,
        &json!({ "what": "task.cancel", "ref": TASK, "expect": 3, "input": { "reason": "x" } }),
    );
    assert_eq!(told.status, 400);
}

/// 秘密らしい文字列で断られたら、秘密でないときの行い方も示す
#[test]
fn a_secret_like_refusal_says_how_to_go_on() {
    let refused = json!({ "error": ["blocked", "summary に、鍵の形をした文字列がある"], "next": ["task edit --secret-checked"] });
    let house = house(&json!({ "task edit": refused }), &json!({}));
    let _live = house.start();
    let told = decide(
        &house,
        &ask("task.edit", TASK, json!({ "summary": "架空" })),
    )
    .body;
    let said = told["message"].as_str().unwrap();
    // 打てる形の全部。画面で入れた値は、写さない
    let how = format!(
        "端末で `wmh task edit {TASK} --expect 3 --as {USER} --input input.json --secret-checked` として行う。input.json は {{\"summary\": …}} の形"
    );
    assert!(said.contains(&how), "{told}");
    assert!(!said.contains("架空"), "{told}");
}
