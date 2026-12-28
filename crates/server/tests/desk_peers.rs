//! `wmh` と `kbp` を呼ぶ部品と、つなぐ口（11章「呼び出しと、画面からの操作」）。偽の実行ファイルを、本当に起動する。

mod common;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use acz_fake_provider::binary;
use acz_fake_provider::harness::{Folder, Script};
use acz_fake_provider::peer::{calls, script};
use acz_os_platform::{end_children_with_me, is_process_alive};
use acz_server::desk::actors::{Answer, Registry};
use acz_server::desk::peers::{Call, Failed, Peers, Product, Setup, Version};
use acz_store::{DataRoot, Programs, Registration, Ulid};
use serde_json::{Value, json};

use common::live::*;
use common::wmh::USER;

const AUTOMATION: &str = "wmh:actor/00000000000000000000000009";

/// サーバーが引き継いだ、前の名乗り。
const LEFT: [&str; 6] = [
    "WMH_ACTOR",
    "WMH_AI",
    "WMH_FOR",
    "WMH_SOURCE",
    "KBP_ACTOR",
    "ACZ_AI",
];

/// 偽の `wmh` と `kbp` だけがある所。
struct Place {
    folder: Folder,
    peers: Peers,
}

impl Place {
    fn new(limit: Duration, linked: &[Product], wmh: &Value) -> Self {
        // サーバーと同じく、起動の途中でこのプロセスが終わっても、子を残さない
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| end_children_with_me().unwrap());
        let folder = Folder::new();
        let at = |name: &str| folder.path().join(name);
        for name in ["cosmos", "conf"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        script(&at("conf"), "wmh", wmh);
        let setup = Setup {
            data: DataRoot::new(at("cosmos")).unwrap(),
            config: at("conf"),
            programs: Programs {
                wmh: Some(binary("fake-wmh").into()),
                kbp: Some(at("none").join("kbp")),
                ..Programs::default()
            },
            path: OsString::new(),
            limit,
        };
        let peers = Peers::start(setup, linked).unwrap();
        Self { folder, peers }
    }

    fn conf(&self) -> PathBuf {
        self.folder.path().join("conf")
    }

    fn call(&self, words: &[&str]) -> Result<Value, Failed> {
        let call = Call {
            words,
            by: None,
            reader: None,
            op: None,
            input: None,
            until: Instant::now() + LIMIT,
        };
        self.peers.call(Product::Wmh, call).map(|reply| reply.data)
    }

    fn registration(&self) -> Registration {
        Registration {
            op: Ulid::from_number(77),
            name: "担当1".into(),
            by: USER.into(),
        }
    }
}

fn argv(call: &Value) -> String {
    let all = call["argv"].as_array().unwrap().iter();
    all.map(|word| word.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 名乗りは引数だけで渡す。引き継いだものは、渡らない。同じ操作IDの送り直しでは、担当は一人
#[test]
fn a_call_says_who_it_is_only_by_arguments() {
    let place = Place::new(LIMIT, &[Product::Wmh], &json!({}));
    let ask = place.registration();
    let made = Answer::Made(format!("wmh:actor/{}", ask.op));
    assert_eq!(place.peers.add(&ask), made);
    assert_eq!(place.peers.add(&ask), made);
    let all = calls(&place.conf(), "wmh");
    let words: Vec<_> = all.iter().map(argv).collect();
    let add = format!(
        "actor add --as {USER} --op {} --input - --space main --json",
        ask.op
    );
    assert_eq!(words, ["version --space main --json", &add, &add]);
    assert_eq!(all[1]["input"], json!({ "name": "担当1", "kind": "agent" }));
    let mut names: Vec<_> = all[1]["env"].as_object().unwrap().keys().cloned().collect();
    names.sort();
    let want = ["ACZ", "KBP", "WMH"]
        .iter()
        .flat_map(|own| ["CONFIG", "DATA", "SPACE"].map(|what| format!("{own}_{what}")));
    assert_eq!(names, want.collect::<Vec<_>>());
    let data = place.folder.path().join("cosmos");
    assert_eq!(Path::new(all[1]["env"]["KBP_DATA"].as_str().unwrap()), data);
}

/// 長くかかる操作は、上限を延ばして、つなぐ前にも呼べる。ほかの呼び出しは、いつもの上限で打ち切る
#[test]
fn a_long_call_may_take_longer_than_the_usual_limit() {
    let limit = Duration::from_secs(3);
    let slow = json!({ "init": { "wait_ms": 4000, "data": { "made": 1 } } });
    let place = Place::new(limit, &[], &slow);
    let init = Call {
        words: &["init"],
        by: None,
        reader: None,
        op: None,
        input: None,
        until: Instant::now() + LIMIT,
    };
    // 版を確かめる呼び出しも、いつもの上限で切れる。混んだPCでは間に合わないことがあるので、先に確かめ終えておく
    let end = Instant::now() + LIMIT;
    while !matches!(place.peers.version(Product::Wmh, end), Version::Fits(_)) {
        assert!(Instant::now() < end, "版を確かめられない");
    }
    let cut = place.peers.call(Product::Wmh, init);
    assert!(matches!(cut, Err(Failed::Unknown(_))), "{cut:?}");
    let done = place.peers.call_long(Product::Wmh, init).unwrap();
    assert_eq!(done.data, json!({ "made": 1 }));
}

/// 登録の答えの読み分け。言い切れないものは、分からないとする
#[test]
fn an_answer_that_is_not_sure_is_told_as_unknown() {
    let refuse = |code: &str, exit: i64| json!({ "error": [code, "架空のわけ"], "exit": exit });
    for (say, want) in [
        (refuse("busy", 3), None),
        (refuse("unavailable", 3), None),
        (refuse("internal", 4), None),
        (json!({ "raw": "落ちた" }), None),
        (json!({ "raw": "" }), None),
        (json!({ "data": { "items": [] } }), None),
        (
            json!({ "data": { "items": [{ "ref": "wmh:task/1" }] } }),
            None,
        ),
        // 成功と言いながら、異常に終わった
        (
            json!({ "data": { "items": [{ "ref": USER }] }, "exit": 4 }),
            None,
        ),
        (
            json!({ "raw": format!(r#"{{"contract":"0.9","ok":false,"ok":true,"space":"main","data":{{"items":[{{"ref":"{USER}"}}]}}}}"#) }),
            None,
        ),
        (refuse("not_permitted", 1), Some("not_permitted")),
        (refuse("op_mismatch", 1), Some("op_mismatch")),
        (refuse("unsupported", 2), Some("unsupported")),
        (
            json!({ "data": {}, "contract": "0.8" }),
            Some("unsupported"),
        ),
    ] {
        let place = Place::new(LIMIT, &[Product::Wmh], &json!({ "actor add": say }));
        let got = place.peers.add(&place.registration());
        match (want, &got) {
            (None, Answer::Unknown(why)) => assert!(!why.is_empty()),
            (Some(want), Answer::Refused { code, .. }) => assert_eq!(code, want),
            _ => panic!("{say} → {got:?}"),
        }
    }
}

/// 終わらない相手は、子孫ごと止めて、決めた時間で返る。多すぎる返事も読まない
#[test]
fn a_call_that_does_not_end_is_stopped_with_its_children() {
    let limit = Duration::from_secs(5);
    let slow = json!({ "list": { "hang": true }, "find": { "flood": 17 << 20 } });
    let place = Place::new(limit, &[], &slow);
    let end = Instant::now() + LIMIT;
    // 混んでいて、上限までに子を作れなかったら、もう一度呼ぶ
    let child = loop {
        let began = Instant::now();
        let got = place.call(&["list"]);
        assert!(began.elapsed() < limit + Duration::from_secs(20));
        let child = std::fs::read_to_string(place.conf().join("fake-wmh.child"));
        match (got, child) {
            (Err(Failed::Unknown(why)), Ok(child)) if !child.is_empty() => {
                assert!(why.contains("決めた時間"), "{why}");
                break child;
            }
            (Err(Failed::Unknown(_) | Failed::NotCalled(_)), _) => {}
            (got, _) => panic!("返らないはず: {got:?}"),
        }
        assert!(Instant::now() < end, "子ができない");
    };
    let child: u32 = child.parse().unwrap();
    let end = Instant::now() + LIMIT;
    while is_process_alive(child) {
        assert!(Instant::now() < end, "子が残っている");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(place.call(&["find"]), Err(Failed::Unknown(_))));
}

/// ACZ-49。合わない版の相手は、呼ばない。エージェントにも使わせない。ないものは「ない」ではなく、わけを返す
#[test]
fn acz_49_a_product_of_another_version_is_never_called() {
    for contract in ["0.8", "0.10", "1.0"] {
        let other = json!({ "version": { "data": { "product": "0.1.0", "contract": contract } } });
        let place = Place::new(LIMIT, &[Product::Wmh, Product::Kbp], &other);
        let Version::Other(why) = place.peers.state(Product::Wmh).version else {
            panic!("合わないはず");
        };
        assert!(why.contains("更新する") && why.contains(contract), "{why}");
        let connected = place.peers.connected();
        assert!(connected.is_linked("wmh") && connected.names().is_empty());
        assert!(matches!(
            place.call(&["list"]),
            Err(Failed::OtherVersion(_))
        ));
        let got = place.peers.add(&place.registration());
        assert!(matches!(got, Answer::Refused { code, .. } if code == "unsupported"));
        let all = calls(&place.conf(), "wmh");
        assert!(all.iter().all(|call| call["operation"] == "version"));
        // 実行ファイルがない
        let state = place.peers.state(Product::Kbp);
        assert!(state.linked && matches!(state.version, Version::Unknown(_)));
    }
}

/// 確かめた後に、相手の版が替わった。返事で気付いたら、確かめ直すまで使わない
#[test]
fn acz_49_a_version_that_changed_is_noticed_by_the_answer() {
    let fits = json!({ "data": { "product": "0.1.0", "contract": "0.9" } });
    let other = json!({ "data": { "product": "0.2.0", "contract": "0.10" } });
    let changed = json!({ "version": [fits, other], "list": { "contract": "0.10", "data": {} } });
    let place = Place::new(LIMIT, &[Product::Wmh], &changed);
    let connected = place.peers.connected();
    assert_eq!(connected.names(), ["wmh"]);
    assert!(matches!(
        place.call(&["list"]),
        Err(Failed::OtherVersion(_))
    ));
    let end = Instant::now() + LIMIT;
    while connected.contains("wmh") {
        assert!(Instant::now() < end, "使えるまま");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn list(automation: bool) -> Value {
    let actor = |reference: &str, title: &str, kind: &str, state: &str| json!({ "ref": reference, "title": title, "state": state, "actor_kind": kind, "ai": {} });
    let first = json!([
        actor(USER, "架空の利用者", "person", "active"),
        actor(
            "wmh:actor/00000000000000000000000003",
            "辞めた人",
            "person",
            "retired"
        ),
    ]);
    let mut second = vec![actor(
        "wmh:actor/00000000000000000000000004",
        "担当",
        "agent",
        "active",
    )];
    if automation {
        second.push(actor(AUTOMATION, "ACZの自動処理", "automation", "active"));
    }
    let more = json!({ "limited": 2, "withheld": 0, "next": "p2" });
    // 一覧は、二つに分けて返す
    json!({
        "actor list": { "data": { "items": first }, "more": more },
        "actor list --after p2": { "data": { "items": second } },
    })
}

/// 偽の `wmh` と `kbp` を設定に書いた、本物のサーバー。
fn house(wmh: &Value, kbp: &Value) -> House {
    let mut house = House::new(Kind::Claude, &idle());
    // エージェントのプロセスから、サーバーを起動した
    for name in LEFT {
        house.env.push((name.into(), "残っている".into()));
    }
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

fn idle() -> Script {
    (0..4).fold(Script::new(), |script, _| {
        Kind::Claude.begin(script).then("complete")
    })
}

fn link(house: &House, product: &str, body: Value) -> Told {
    let mut body = body;
    if body["operation"].is_null() {
        body["operation"] = json!(new_operation());
    }
    house.change("POST", &format!("/api/v1/products/{product}/link"), &body)
}

fn product(house: &House, at: usize) -> Value {
    house.get("/api/v1/products")["products"][at].clone()
}

/// 初めの設定。人を選んでつなぐと、ACZの担当ができ、次に開くCLIから、名乗りと値のファイルが渡る。始め直しても続く
#[test]
fn a_person_links_the_products_and_the_agents_get_their_names() {
    let house = house(
        &list(false),
        &json!({ "kinds": { "data": { "kinds": [] } } }),
    );
    let live = house.start();
    let row = product(&house, 0);
    assert_eq!(
        (&row["linked"], &row["state"]),
        (&json!(false), &json!("fits"))
    );
    let people = house.get("/api/v1/products/wmh/people");
    assert_eq!(
        people,
        json!({ "people": [{ "ref": USER, "name": "架空の利用者" }] })
    );

    // 人でない担当、いない担当、書かないのは断る
    for (user, code) in [
        (
            json!("wmh:actor/00000000000000000000000003"),
            "invalid_input",
        ),
        (
            json!("wmh:actor/00000000000000000000000004"),
            "invalid_input",
        ),
        (
            json!("wmh:actor/00000000000000000000000005"),
            "invalid_input",
        ),
        (Value::Null, "blocked"),
    ] {
        let told = link(&house, "wmh", json!({ "user_actor": user }));
        assert_eq!(told.body["error"], code, "{told:?}");
    }
    assert_eq!(
        house.one("SELECT count(*) FROM settings WHERE key LIKE '%actor'"),
        "0"
    );

    let op = new_operation();
    for again in [false, true] {
        let told = link(
            &house,
            "wmh",
            json!({ "operation": op, "user_actor": USER }),
        );
        assert_eq!(
            (told.status, &told.body["again"]),
            (200, &json!(again)),
            "{told:?}"
        );
    }
    assert_eq!(link(&house, "kbp", json!({})).status, 200);
    let all = house.get("/api/v1/products");
    assert_eq!(all["user_actor"], USER);
    assert_eq!(all["automation_actor"], format!("wmh:actor/{op}"));
    let added = calls(&house.at("conf"), "wmh");
    for call in &added {
        let env = call["env"].as_object().unwrap();
        assert!(LEFT.iter().all(|name| !env.contains_key(*name)), "{env:?}");
    }
    let added: Vec<_> = added
        .iter()
        .filter(|call| call["operation"] == "actor add")
        .collect();
    assert_eq!(
        added[0]["input"],
        json!({ "name": "ACZの自動処理", "kind": "automation" })
    );

    house.say("一つ目");
    house.until(STATES, "completed");
    let env = &house.records.of("start")[0]["env"];
    let own = format!("acz:thread/{}", Ulid::from_number(house.who.0));
    assert_eq!(env["KBP_ACTOR"], own.as_str());
    assert!(env["WMH_ACTOR"].is_null(), "担当のない会話");
    for name in ["WMH", "KBP"] {
        assert_eq!(env[format!("{name}_AI")], env["ACZ_AI"]);
        assert_eq!(env[format!("{name}_FOR")], "ai:claude");
        assert_eq!(env[format!("{name}_SPACE")], "main");
        assert_eq!(env[format!("{name}_DATA")], env["ACZ_DATA"]);
        assert_eq!(env[format!("{name}_CONFIG")], env["ACZ_CONFIG"]);
    }
    live.kill();

    let _live = house.start();
    assert_eq!(product(&house, 0)["usable"], true);
    let body = json!({ "operation": new_operation() });
    let told = house.change("POST", "/api/v1/products/kbp/unlink", &body);
    assert_eq!(told.status, 200);
    assert_eq!(product(&house, 1)["linked"], false);
    assert_eq!(
        house.one("SELECT value FROM settings WHERE key = 'linked_products'"),
        r#"["wmh"]"#
    );
}

/// もうある自動処理の担当は、作り直さない
#[test]
fn the_automation_is_not_made_twice() {
    let house = house(&list(true), &json!({}));
    let _live = house.start();
    assert_eq!(
        link(&house, "wmh", json!({ "user_actor": USER })).status,
        200
    );
    assert_eq!(
        house.get("/api/v1/products")["automation_actor"],
        AUTOMATION
    );
    let all = calls(&house.at("conf"), "wmh");
    assert!(all.iter().all(|call| call["operation"] != "actor add"));
}

/// つないだ後に版が合わなくなったら、更新する製品を示し、渡さない。合わないものは、つなげない
#[test]
fn acz_49_a_linked_product_that_no_longer_fits_is_not_given() {
    let house = house(
        &list(true),
        &json!({ "version": { "contract": "0.8", "data": {} } }),
    );
    let live = house.start();
    let told = link(&house, "kbp", json!({}));
    assert_eq!(
        (told.status, &told.body["error"]),
        (501, &json!("unsupported"))
    );
    assert_eq!(
        link(&house, "wmh", json!({ "user_actor": USER })).status,
        200
    );
    live.kill();
    script(
        &house.at("conf"),
        "wmh",
        &json!({ "version": { "contract": "0.8", "data": {} } }),
    );
    let live = house.start();
    assert!(live.said().contains("WMH を更新する"), "{}", live.said());
    let row = product(&house, 0);
    assert_eq!(
        (&row["linked"], &row["usable"], &row["state"]),
        (&json!(true), &json!(false), &json!("other"))
    );
    house.say("一つ目");
    house.until(STATES, "completed");
    let env = &house.records.of("start")[0]["env"];
    assert!(env["WMH_AI"].is_null() && env["WMH_FOR"].is_null(), "{env}");
}
