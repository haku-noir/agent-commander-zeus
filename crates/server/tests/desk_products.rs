//! 初めの設定の2から4（12章）。WMHとKBPのデータを作り、担当を結ぶ。本物のサーバーと、偽の `wmh`、`kbp` で動かす。

mod common;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::{calls, script};
use serde_json::{Value, json};

use common::live::*;
use common::wmh::USER;

const NAME: &str = "架空野ぞろ太郎";
const PERSON: (&str, &str) = ("ACZ_FOR", "human");
const PROPOSAL: &str = "kbp:proposal/00000000000000000000000074@1";
const KEPT: &str = "SELECT ifnull((SELECT value FROM settings WHERE key = 'kbp_user'), '')";
/// KBPだけのときの、ACZ自身の自動処理の名前
const ITSELF: &str = "SELECT ifnull((SELECT value FROM settings WHERE key = 'kbp_automation'), '')";

/// 偽の `wmh` と `kbp` を設定に書いた、本物のサーバー。
fn house(wmh: &Value, kbp: &Value) -> House {
    let house = House::new(Kind::Claude, &Script::new());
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
    script(&house.at("conf"), "wmh", wmh);
    script(&house.at("conf"), "kbp", kbp);
    house
}

/// DBがまだないときの答え
fn none() -> Value {
    json!({ "error": ["unavailable", "DBがまだない"], "next": ["init"] })
}

fn items(all: Value) -> Value {
    json!({ "data": { "items": all } })
}

/// WMHの担当の一覧。人が一人
fn people() -> Value {
    items(
        json!([{ "ref": USER, "title": "架空の利用者", "state": "active", "actor_kind": "person" }]),
    )
}

/// KBPだけで作った領域。名前の担当が一人。`to` は、つながっているWMHの担当
fn alone(to: Value) -> Value {
    let name = format!("name:{NAME}");
    items(json!([{ "ref": name, "actor_kind": "person", "linked_to": to }]))
}

fn post(house: &House, product: &str, what: &str, mut body: Value) -> Told {
    if body["operation"].is_null() {
        body["operation"] = json!(new_operation());
    }
    house.change("POST", &format!("/api/v1/products/{product}/{what}"), &body)
}

#[track_caller]
fn ok(told: Told) -> Value {
    assert_eq!(told.status, 200, "{told:?}");
    told.body
}

/// `operation` の呼び出しの、引数の全部
fn sent(house: &House, product: &str, operation: &str) -> Vec<String> {
    let all = calls(&house.at("conf"), product).into_iter();
    let all = all.filter(|call| call["operation"] == operation);
    all.map(|call| {
        let words = call["argv"].as_array().unwrap().iter();
        let words: Vec<_> = words.map(|word| word.as_str().unwrap()).collect();
        words.join(" ")
    })
    .collect()
}

fn made(house: &House) -> [Value; 2] {
    let all = house.get("/api/v1/products");
    [0, 1].map(|at| all["products"][at]["data"].clone())
}

#[test]
fn acz_with_wmh_the_data_is_made_in_order() {
    let new = json!({ "actor list": none(), "init": { "data": { "admin": USER } } });
    let refusing =
        json!({ "actor list": none(), "init": { "error": ["invalid_input", "名前が長い"] } });
    let house = house(&refusing, &new);
    let _live = house.start();
    assert_eq!(made(&house), [json!("missing"), json!("missing")]);

    // 要るものがそろわなければ、呼ばない
    for (product, body, code) in [
        ("wmh", json!({}), "blocked"),
        ("wmh", json!({ "user_actor": USER }), "blocked"),
        ("kbp", json!({}), "invalid_input"),
        (
            "kbp",
            json!({ "user_actor": USER, "user_name": NAME }),
            "invalid_input",
        ),
    ] {
        let told = post(&house, product, "init", body);
        assert_eq!(told.body["error"], code, "{told:?}");
    }
    assert!(sent(&house, "wmh", "init").is_empty() && sent(&house, "kbp", "init").is_empty());

    // 断られて、データがないままなら、そのわけを返す
    let ask = json!({ "user_name": NAME });
    let told = post(&house, "wmh", "init", ask.clone());
    assert_eq!(
        (told.status, &told.body["message"]),
        (409, &json!("名前が長い")),
        "{told:?}"
    );
    script(&house.at("conf"), "wmh", &new);
    let op = new_operation();
    let body = json!({ "operation": op, "user_name": NAME });
    let begun = ok(post(&house, "wmh", "init", body));
    assert_eq!(begun, json!({ "admin": USER }));
    let want = format!("init --admin-name {NAME} --op {op} --space main --json");
    assert_eq!(sent(&house, "wmh", "init").last(), Some(&want));

    // もうあれば、作らない
    script(&house.at("conf"), "wmh", &json!({ "actor list": people() }));
    assert_eq!(made(&house)[0], "ready");
    assert_eq!(
        ok(post(&house, "wmh", "init", ask)),
        json!({ "admin": null })
    );
    assert_eq!(sent(&house, "wmh", "init").len(), 2);

    let op = new_operation();
    let body = json!({ "operation": op, "user_actor": USER });
    assert_eq!(
        ok(post(&house, "kbp", "init", body)),
        json!({ "admin": USER })
    );
    let added = calls(&house.at("conf"), "wmh");
    let added = added.iter().find(|call| call["operation"] == "actor add");
    assert_eq!(
        added.unwrap()["input"],
        json!({ "name": "KBPの自動処理", "kind": "automation" })
    );
    let want =
        format!("init --admin {USER} --automation wmh:actor/{op} --op {op} --space main --json");
    assert_eq!(sent(&house, "kbp", "init"), [want]);
}

/// 調べた後に、ほかから作られていた
#[test]
fn acz_data_made_by_another_is_used() {
    let ready = items(json!([]));
    let kbp =
        json!({ "actor list": [none(), ready], "init": { "error": ["blocked", "DBはもうある"] } });
    let house = house(&json!({}), &kbp);
    let _live = house.start();
    let told = post(&house, "kbp", "init", json!({ "user_name": NAME }));
    assert_eq!(ok(told), json!({ "admin": null }));
}

/// KBPだけのときは、名前で名乗る。WMHを足すと、その名前を担当につないで、名前は忘れる
#[test]
fn acz_kbp_alone_is_used_by_name_until_wmh_comes() {
    let kbp = |list: Value, link: Value| {
        json!({ "actor list": list, "actor link": link,
                "init": { "data": { "admin": format!("name:{NAME}") } },
                "inbox": items(json!([])),
                "proposal return": items(json!([{ "ref": PROPOSAL, "state": "returned", "rev": 2 }])) })
    };
    let wmh = json!({ "actor list": people(), "inbox": items(json!([])) });
    let house = house(&wmh, &kbp(none(), json!({})));
    let _live = house.start();
    let change = |list: Value, link: Value| script(&house.at("conf"), "kbp", &kbp(list, link));
    let begun = ok(post(&house, "kbp", "init", json!({ "user_name": NAME })));
    assert_eq!(begun, json!({ "admin": format!("name:{NAME}") }));
    change(alone(Value::Null), json!({}));

    let told = post(&house, "kbp", "link", json!({}));
    assert_eq!(told.body["needs"], json!(["user_name"]), "{told:?}");
    let told = post(&house, "kbp", "link", json!({ "user_name": "架空の別人" }));
    assert_eq!(told.body["error"], "invalid_input", "{told:?}");
    ok(post(&house, "kbp", "link", json!({ "user_name": NAME })));
    assert_eq!(house.one(KEPT), format!("\"{NAME}\""));
    // ACZの自動処理は、利用者の名前で名乗って作る。もうあれば、作らない
    assert_eq!(house.one(ITSELF), "\"ACZの自動処理\"");
    let added = sent(&house, "kbp", "actor add");
    assert_eq!(added.len(), 1, "{added:?}");
    assert!(
        added[0].contains(&format!("--as name:{NAME} ")),
        "{added:?}"
    );
    let input = calls(&house.at("conf"), "kbp");
    let input = input.iter().find(|call| call["operation"] == "actor add");
    assert_eq!(
        input.unwrap()["input"],
        json!({ "name": "ACZの自動処理", "kind": "automation" })
    );
    let mut both = alone(Value::Null);
    let ours =
        json!({ "ref": "name:ACZの自動処理", "actor_kind": "automation", "state": "active" });
    both["data"]["items"].as_array_mut().unwrap().push(ours);
    change(both, json!({}));
    ok(post(&house, "kbp", "link", json!({ "user_name": NAME })));
    assert_eq!(sent(&house, "kbp", "actor add").len(), 1);
    let all = house.get("/api/v1/products");
    assert_eq!(
        (&all["user_actor"], &all["kbp_user"]),
        (&Value::Null, &json!(NAME))
    );

    // 利用者として読むときと、判断を送るときに、名前で名乗る
    let by_name = format!("--as name:{NAME} ");
    house.get("/api/v1/inbox");
    let read = sent(&house, "kbp", "inbox");
    assert!(read.last().unwrap().contains(&by_name), "{read:?}");
    let body = json!({ "operation": new_operation(), "what": "proposal.return", "ref": PROPOSAL,
                       "expect": 1, "position": "試験:1", "input": { "reason": "例が足りない" } });
    let told = ok(house.change("POST", "/api/v1/decisions", &body));
    assert_eq!(told["state"], "done", "{told}");
    let decided = sent(&house, "kbp", "proposal return");
    assert!(decided[0].contains(&by_name), "{decided:?}");
    // 変化は、ACZの名前で、`index` として読む
    let itself = "--as name:ACZの自動処理 --for index ";
    let heard = sent(&house, "kbp", "changes");
    assert!(
        !heard.is_empty() && heard.iter().all(|one| one.contains(itself)),
        "{heard:?}"
    );

    // 人の名前なので、書き出しに入り、秘密を消すときに探される。送った控え（`outbox`）は、書き出さないが、探す
    let actor = "SELECT actor FROM outbox WHERE product = 'kbp'";
    assert_eq!(house.one(actor), format!("name:{NAME}"));
    let export = |to: &str| {
        let to = house.at(to);
        let args = [
            "export",
            "--to",
            &to.to_string_lossy(),
            "--op",
            &new_operation(),
        ];
        let (code, out, err) = house.acz(&args, &[PERSON]);
        assert_eq!(code, Some(0), "{out}{err}");
        std::fs::read_to_string(to.join("acz.jsonl")).unwrap()
    };
    let written = export("out");
    let with = |kind: &str| {
        let mut lines = written.lines();
        lines.any(|line| line.contains(kind) && line.contains(NAME))
    };
    assert!(with("\"kbp_user\""), "{written}");
    let args = ["redact", "--match", "-", "--json"];
    let (code, out, err) = house.acz_with(&args, &[PERSON], NAME);
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(!house.one(actor).contains(NAME), "{out}");
    assert!(!house.one(KEPT).contains(NAME), "{out}");
    assert!(!export("after").contains(NAME));
    ok(post(&house, "kbp", "link", json!({ "user_name": NAME })));

    // WMHを足すと、担当で名乗る
    ok(post(&house, "wmh", "link", json!({ "user_actor": USER })));
    house.get("/api/v1/inbox");
    let read = sent(&house, "kbp", "inbox");
    assert!(
        read.last().unwrap().contains(&format!("--as {USER} ")),
        "{read:?}"
    );

    // つなげなければ、名前を残す
    change(
        alone(json!("wmh:actor/00000000000000000000000008")),
        json!({}),
    );
    let told = post(&house, "kbp", "link", json!({}));
    assert_eq!(told.body["error"], "blocked", "{told:?}");
    change(
        alone(Value::Null),
        json!({ "error": ["unavailable", "混んでいる"] }),
    );
    let told = post(&house, "kbp", "link", json!({}));
    assert_eq!(told.status, 503, "{told:?}");
    assert_eq!(house.one(KEPT), format!("\"{NAME}\""));
    assert_eq!(house.one(ITSELF), "\"ACZの自動処理\"");

    change(alone(Value::Null), items(json!([])));
    let op = new_operation();
    ok(post(&house, "kbp", "link", json!({ "operation": op })));
    let want = format!(
        "actor link --name {NAME} --actor {USER} --automation wmh:actor/{op} --as name:{NAME} \
         --op {op} --space main --json"
    );
    assert_eq!(sent(&house, "kbp", "actor link").last(), Some(&want));
    assert_eq!((house.one(KEPT), house.one(ITSELF)), ("".into(), "".into()));
    // つないだ後の一覧には、WMHの担当がいる。送り直しは、同じ答え
    change(
        items(json!([{ "ref": USER, "actor_kind": "person" }])),
        json!({}),
    );
    let told = ok(post(&house, "kbp", "link", json!({ "operation": op })));
    assert_eq!(told["again"], true, "{told}");
}

/// 自動処理の担当がWMHにいなければ、`products` が知らせる。ACZの分は `wmh`、KBPがWMHを読む分は `kbp`
#[test]
fn acz_a_lost_automation_actor_is_told() {
    let theirs = "wmh:actor/00000000000000000000000009";
    // 名前の担当は、WMHを読まないので、WMHにいなくてよい
    let reads = json!([{ "ref": theirs, "actor_kind": "automation", "automation": true },
        { "ref": "name:架空の自動処理", "actor_kind": "automation", "automation": true }]);
    let house = house(
        &json!({ "actor list": people() }),
        &json!({ "actor list": items(reads) }),
    );
    let _live = house.start();
    let lost = || {
        let all = house.get("/api/v1/products");
        [0, 1].map(|at| all["products"][at]["automation_lost"].clone())
    };
    let op = new_operation();
    let body = json!({ "operation": op, "user_actor": USER });
    ok(post(&house, "wmh", "link", body));
    // つないでいないKBPは、言わない
    assert_eq!(lost(), [json!(true), json!(false)]);
    ok(post(&house, "kbp", "link", json!({})));
    assert_eq!(lost(), [json!(true), json!(true)]);

    let automation = |reference: &str, state: &str| json!({ "ref": reference, "title": "自動処理", "state": state, "actor_kind": "automation" });
    let mut all = people();
    let list = all["data"]["items"].as_array_mut().unwrap();
    list.push(automation(&format!("wmh:actor/{op}"), "active"));
    list.push(automation(theirs, "active"));
    script(&house.at("conf"), "wmh", &json!({ "actor list": all }));
    assert_eq!(lost(), [json!(false), json!(false)]);

    // 活動を終えた担当は、いないのと同じ
    all["data"]["items"][2]["state"] = json!("retired");
    script(&house.at("conf"), "wmh", &json!({ "actor list": all }));
    assert_eq!(lost(), [json!(false), json!(true)]);

    // 読めなければ、いないとは言わない
    let broken = json!({ "actor list": { "error": ["unavailable", "混んでいる"] } });
    script(&house.at("conf"), "wmh", &broken);
    assert_eq!(lost(), [json!(false), json!(false)]);
    // データの有無は読めて、次の一覧が読めないときも同じ
    let so_far = sent(&house, "wmh", "actor list").len();
    let mut answers = vec![people(); so_far + 1];
    answers.push(json!({ "error": ["unavailable", "混んでいる"] }));
    script(&house.at("conf"), "wmh", &json!({ "actor list": answers }));
    assert_eq!(lost(), [json!(false), json!(false)]);
}
