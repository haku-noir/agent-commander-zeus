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

/// KBPがWMHを読む担当の付け替え。利用者がWMHの管理者かを確かめてから呼び、断られたわけは直し方の分かる形にする。
/// 返事が届かなければ、同じ操作IDと中身で送り直し、担当は二人にならない
#[test]
fn acz_the_automation_actor_of_kbp_is_replaced() {
    let admin = |admin: bool| {
        items(
            json!([{ "ref": USER, "state": "active", "detail": { "kind": "person", "admin": admin } }]),
        )
    };
    let show = format!("show {USER}");
    let mut wmh = json!({ "actor list": people(), show.clone(): admin(true) });
    let done = items(
        json!([{ "ref": "wmh:actor/00000000000000000000000009", "state": "active",
        "version": null, "rev": null, "made": true }]),
    );
    let theirs = items(json!([{ "ref": USER, "actor_kind": "person" }]));
    let read = |result: &str| items(json!([{ "name": "WMH", "result": result }]));
    let mut kbp = json!({ "actor list": theirs, "actor automation": done.clone(),
        "sync WMH": read("read") });
    let house = house(&wmh, &kbp);
    let _live = house.start();
    let replace = |user: &str, op: &str| {
        let body = json!({ "operation": op, "user_actor": user });
        post(&house, "kbp", "automation", body)
    };
    let told_by = |told: &Told, status: u16, words: &str| {
        let said = told.body["message"].as_str().unwrap_or_default();
        assert!(told.status == status && said.contains(words), "{told:?}");
    };
    let link = json!({ "operation": new_operation(), "user_actor": USER });
    ok(post(&house, "wmh", "link", link));
    let added = || sent(&house, "wmh", "actor add").len();
    let called = || sent(&house, "kbp", "actor automation");
    let before = added();

    told_by(&replace(USER, &new_operation()), 409, "KBPをつないでいない");
    ok(post(&house, "kbp", "link", json!({})));
    let other = "wmh:actor/00000000000000000000000002";
    told_by(&replace(other, &new_operation()), 409, "利用者が替わった");
    let told = post(&house, "wmh", "automation", json!({ "user_actor": USER }));
    told_by(&told, 400, "KBPだけ");

    // 管理者でなければ、担当を作らず、KBPも呼ばず、選び直してもらう
    wmh[&show] = admin(false);
    script(&house.at("conf"), "wmh", &wmh);
    let told = replace(USER, &new_operation());
    told_by(&told, 409, "WMHの管理者ではない");
    assert_eq!(told.body["needs"], json!(["user_actor"]), "{told:?}");
    // 読めなければ、管理者でないとは言わない
    wmh[&show] = json!({ "error": ["unavailable", "混んでいる"] });
    script(&house.at("conf"), "wmh", &wmh);
    let told = replace(USER, &new_operation());
    told_by(&told, 503, "混んでいる");
    assert!(
        !told.body["message"].as_str().unwrap().contains("管理者"),
        "{told:?}"
    );
    // 利用者の担当が、戻したWMHにいない
    wmh["actor list"] = items(json!([]));
    script(&house.at("conf"), "wmh", &wmh);
    let told = replace(USER, &new_operation());
    told_by(&told, 409, "WMHにいないか");
    assert_eq!(told.body["needs"], json!(["user_actor"]), "{told:?}");
    assert_eq!((added(), called().len()), (before, 0));
    wmh = json!({ "actor list": people(), show.clone(): admin(true) });
    script(&house.at("conf"), "wmh", &wmh);

    // 読み直しが残っているかは、製品の様子と、全体の様子の両方に出る
    let left = || {
        let one = house.get("/api/v1/products")["products"][1]["unsearched"].clone();
        assert_eq!(house.get("/api/v1/state")["kbp_unsearched"], one);
        one.as_bool().unwrap()
    };

    // 断りの文は、本物の `kbp` のもの
    let unusable = "渡された自動処理の担当では、WMHを読めない。活動中の、自動処理の担当を渡す";
    for (code, why, words) in [
        ("unsupported", "知らない操作", "KBPを新しくすれば直せる"),
        ("invalid_input", unusable, "使えない担当"),
        ("invalid_input", unusable, "`wmh actor list --as"),
        ("not_found", "その担当はいない", "使えない担当"),
        (
            "not_permitted",
            "WMHの今の管理者だけができる",
            "有効な管理者と認めなかった",
        ),
        (
            "needs_person",
            "人が本人として行うときだけできる",
            "本人として",
        ),
        (
            "blocked",
            "WMHにつないでいないので、付け替える自動処理の担当がない",
            "WMHにつないでいない",
        ),
    ] {
        kbp["actor automation"] = json!({ "error": [code, why] });
        script(&house.at("conf"), "kbp", &kbp);
        told_by(&replace(USER, &new_operation()), 409, words);
        assert!(!left(), "断られたのに、読み直しが残っていると言う：{code}");
    }

    // 断られた付け替えの後には、読み直さない
    assert_eq!(sent(&house, "kbp", "sync WMH").len(), 0);

    // 返事が届かない。担当は作れていて、WMHの一覧に出る
    let first = called().len();
    kbp["actor automation"] = json!({ "raw": "" });
    script(&house.at("conf"), "kbp", &kbp);
    let op = new_operation();
    let before = added();
    told_by(&replace(USER, &op), 503, "返事を読めない");
    // 行われたかは分からないので、押し直せるように覚えておく
    assert!(left());
    assert_eq!(added(), before + 1);
    let made = format!("wmh:actor/{op}");
    let mut all = people();
    all["data"]["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "ref": made, "title": "KBPの自動処理",
        "state": "active", "actor_kind": "automation" }));
    wmh["actor list"] = all;
    script(&house.at("conf"), "wmh", &wmh);
    kbp["actor automation"] = done;
    script(&house.at("conf"), "kbp", &kbp);
    let told = ok(replace(USER, &op));
    assert_eq!(told["automation"], json!(made), "{told}");
    assert_eq!(added(), before + 1, "二人目を作らない");
    let want = format!(
        "actor automation --actor {made} --channel screen --as {USER} --for human --op {op} \
         --space main --json"
    );
    assert_eq!(called()[first..], [want.clone(), want]);
    // 付け替えた後、WMHの報告と文書を読み直す
    assert_eq!(told["unsearched"], json!(false), "{told}");
    assert!(!left());
    let index = format!("sync WMH --as {USER} --for human --space main --json");
    assert_eq!(sent(&house, "kbp", "sync WMH"), [index]);

    // 同じ控えにもう一度戻すと、作った担当もいなくなる。活動を終えた同じ名前の担当は選ばず、作り直す
    let mut all = people();
    all["data"]["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "ref": made, "title": "KBPの自動処理",
        "state": "retired", "actor_kind": "automation" }));
    wmh["actor list"] = all;
    script(&house.at("conf"), "wmh", &wmh);
    let again = new_operation();
    // 読み直せなくても、付け替えは済んでいる。残ったことを返す
    kbp["sync WMH"] = read("busy");
    script(&house.at("conf"), "kbp", &kbp);
    let told = ok(replace(USER, &again));
    assert_eq!(told["unsearched"], json!(true), "{told}");
    assert!(left());
    assert_eq!(
        told["automation"],
        json!(format!("wmh:actor/{again}")),
        "{told}"
    );
    assert_eq!(added(), before + 2);
    // 断られた付け替えは、残っている読み直しを消さない
    kbp["actor automation"] = json!({ "error": ["not_permitted", "WMHの今の管理者だけができる"] });
    script(&house.at("conf"), "kbp", &kbp);
    told_by(
        &replace(USER, &new_operation()),
        409,
        "有効な管理者と認めなかった",
    );
    assert!(left());

    // 今と同じ担当を渡すと、KBPは読み直しだけをして、`made` が偽で返す。`stale_source` が付いても、失敗ではない
    kbp["actor automation"] = json!({ "data": { "items": [{ "ref": made, "state": "active",
        "version": null, "rev": null, "made": false }] },
        "warnings": [{ "code": "stale_source", "message": "架空の知らせ" }] });
    // 読み直せない間と、時間が足りずに読み残した間は、残っている
    for sync in [
        json!({ "error": ["unavailable", "混んでいる"] }),
        json!({ "data": { "items": [{ "name": "WMH", "result": "read" }] },
            "warnings": [{ "code": "index_stale", "message": "架空の知らせ", "next": ["sync"] }] }),
    ] {
        kbp["sync WMH"] = sync;
        script(&house.at("conf"), "kbp", &kbp);
        let told = ok(replace(USER, &new_operation()));
        assert_eq!(told["unsearched"], json!(true), "{told}");
        assert!(left());
    }
    kbp["sync WMH"] = read("unchanged");
    script(&house.at("conf"), "kbp", &kbp);
    let told = ok(replace(USER, &new_operation()));
    assert_eq!(told["unsearched"], json!(false), "{told}");
    assert!(!left());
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
