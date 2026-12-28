//! `acz setup`（12章「初めの設定」）。本物のサーバーと `acz` を、偽の `wmh`、`kbp`、プロバイダで動かす。

mod common;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::{calls, script};
use serde_json::{Value, json};

use common::live::*;
use common::wmh::USER;

const NAME: &str = "架空野ぞろ太郎";
/// `--data` も `ACZ_DATA` も書かない。場所は、`cosmos.toml` か、OSの決まった場所から決まる
const UNSAID: [(&str, &str); 1] = [("ACZ_DATA", "")];
const LINKED: &str = "SELECT value FROM settings WHERE key = 'linked_products'";

/// DBがまだないときの答え
fn none() -> Value {
    json!({ "error": ["unavailable", "DBがまだない"], "next": ["init"] })
}

fn items(all: Value) -> Value {
    json!({ "data": { "items": all } })
}

/// データがまだない所で、偽の製品を設定に書いて、準備の状態で始める
fn fresh(products: &[(&str, Value)]) -> (House, Live) {
    let house = House::empty(Kind::Claude, &Script::new(), "");
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let programs: String = products
        .iter()
        .map(|(name, says)| {
            script(&house.at("conf"), name, says);
            let program = binary(&format!("fake-{name}"));
            format!("{name} = '{program}'\n")
        })
        .collect();
    let rest = rest.replace("[programs]\n", &format!("[programs]\n{programs}"));
    std::fs::write(house.at("conf/rest.toml"), rest).unwrap();
    let live = house.started("待ち受け（準備）: ", || {
        house.configure();
        house.spawn_with(&[], &[])
    });
    (house, live)
}

fn setup(house: &House, args: &[&str], input: &str) -> (Option<i32>, String, String) {
    let args = [&["setup"], args].concat();
    house.acz_with(&args, &UNSAID, input)
}

#[track_caller]
fn done(house: &House, args: &[&str], input: &str) -> String {
    let (status, out, err) = setup(house, args, input);
    assert_eq!(status, Some(0), "{out}{err}");
    out
}

fn sent(house: &House, product: &str, operation: &str) -> Vec<Value> {
    let all = calls(&house.at("conf"), product).into_iter();
    all.filter(|call| call["operation"] == operation).collect()
}

#[test]
fn acz_setup_goes_through_the_steps_and_goes_on_from_where_it_stopped() {
    let person = json!([{ "ref": USER, "title": "架空の利用者", "state": "active", "actor_kind": "person" }]);
    let wmh = json!({ "actor list": [none(), none(), items(person.clone())],
                      "init": { "data": { "admin": USER } } });
    // KBPの担当は、製品の様子を2回読んだ後、作る前にもう一度読まれる
    let kbp = json!({ "actor list": [none(), none(), none(), items(person)],
                      "init": { "data": { "admin": USER } } });
    let (house, _live) = fresh(&[("wmh", wmh), ("kbp", kbp)]);

    // 答えがないまま、データを作らない
    let (status, out, err) = setup(&house, &[], "");
    assert_eq!(status, Some(2), "{out}{err}");
    assert!(err.contains("--path"), "{err}");
    assert!(!house.at("conf/cosmos.toml").exists());

    // 場所は決まった所、WMHの名前、WMHをつなぐ、KBPをつなぐ、プロバイダ
    let input = format!("\n{NAME}\n\n\ncodex\n");
    let out = done(&house, &[], &input);
    for words in [
        "データを作った",
        "WMHのデータを作った",
        "WMHをつないだ",
        "KBPのデータを作った",
        "KBPをつないだ",
        "承認モード：危険な操作を確認",
        "（codex）",
        "作業場所：まだない",
    ] {
        assert!(out.contains(words), "{words} がない\n{out}");
    }
    assert!(!out.contains("（claude）"), "{out}");
    assert_eq!(sent(&house, "wmh", "init").len(), 1);
    assert_eq!(sent(&house, "kbp", "init").len(), 1);

    // もう一度実行すれば、済んだところは尋ねない
    let out = done(&house, &[], "\n");
    assert!(
        out.contains("WMH ") && out.contains("つないでいる"),
        "{out}"
    );
    for words in ["データがまだない", "作った", "つないだ", "つなぎますか"] {
        assert!(!out.contains(words), "{words}\n{out}");
    }
    assert_eq!(sent(&house, "wmh", "init").len(), 1);

    // WMHを控えから戻して、KBPがWMHを読む担当がいなくなった。返事が届かなければ、同じ操作IDと中身で送り直す
    // ACZの自動処理の担当は、偽の `wmh` が、登録の操作IDを番号にして答えたもの
    let added = sent(&house, "wmh", "actor add");
    // 上の2回目の実行は、固定の一覧のせいで作り直しているので、最後のものが今の担当
    let added = added
        .iter()
        .rfind(|call| call["input"]["name"] == "ACZの自動処理");
    let argv = added.unwrap()["argv"].as_array().unwrap();
    let at = argv.iter().position(|word| word == "--op").unwrap();
    let ours = format!("wmh:actor/{}", argv[at + 1].as_str().unwrap());
    let theirs = "wmh:actor/00000000000000000000000009";
    let admin = json!({ "ref": USER, "detail": { "admin": true } });
    let wmh = json!({
        "actor list": items(json!([
            { "ref": USER, "title": "架空の利用者", "state": "active", "actor_kind": "person" },
            { "ref": ours, "title": "ACZの自動処理", "state": "active", "actor_kind": "automation" },
        ])),
        format!("show {USER}"): items(json!([admin])),
    });
    let kbp = json!({
        "actor list": items(json!([{ "ref": theirs, "actor_kind": "automation", "automation": true }])),
        "actor automation": [{ "error": ["unavailable", "混んでいる"] }, items(json!([
            { "ref": theirs, "state": "active", "version": null, "rev": null, "made": true }]))],
        "sync WMH": [items(json!([{ "name": "WMH", "result": "busy" }])),
            items(json!([{ "name": "WMH", "result": "unchanged" }]))],
    });
    script(&house.at("conf"), "wmh", &wmh);
    script(&house.at("conf"), "kbp", &kbp);
    let out = done(&house, &[], "\n");
    assert!(out.contains("検索に出るまで、もう少しかかる"), "{out}");
    let all = sent(&house, "kbp", "actor automation");
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all[0]["argv"], all[1]["argv"]);

    // 担当は直ったが、読み直しが残っている。もう一度実行すると、続ける
    let mut wmh = wmh;
    let found = wmh["actor list"]["data"]["items"].as_array_mut().unwrap();
    found.push(
        json!({ "ref": theirs, "title": "KBPの自動処理", "state": "active",
        "actor_kind": "automation" }),
    );
    script(&house.at("conf"), "wmh", &wmh);
    let out = done(&house, &[], "\n");
    assert!(out.contains("読み直しを続けますか"), "{out}");
    assert!(out.contains("KBPをつなぎ直した"), "{out}");
    let out = done(&house, &[], "\n");
    assert!(!out.contains("読み直し"), "{out}");
}

#[test]
fn acz_setup_with_kbp_alone_goes_by_name() {
    let by_name = format!("name:{NAME}");
    let alone = items(json!([{ "ref": by_name, "actor_kind": "person", "linked_to": null }]));
    let kbp = json!({ "actor list": [none(), none(), none(), alone],
                      "init": { "data": { "admin": by_name } } });
    let (house, _live) = fresh(&[("kbp", kbp)]);
    let path = house.at("elsewhere/cosmos");
    let path = path.to_string_lossy();

    // つなぐかは尋ねる。「いいえ」なら、つながない
    let args = ["--path", &path, "--name", NAME];
    let out = done(&house, &args, "n\n\n");
    assert!(out.contains("KBPのデータを作った"), "{out}");
    assert!(!out.contains("KBPをつないだ"), "{out}");
    let cosmos = std::fs::read_to_string(house.at("conf/cosmos.toml")).unwrap();
    assert!(cosmos.contains("elsewhere"), "{cosmos}");
    let out = done(&house, &["--name", NAME], "\n\n");
    assert!(out.contains("KBPをつないだ"), "{out}");
    let added = sent(&house, "kbp", "actor add");
    assert_eq!(added.len(), 1, "{added:?}");
    let root = acz_store::DataRoot::new(house.at("elsewhere/cosmos")).unwrap();
    let db = rusqlite::Connection::open(root.sky().join("acz.sqlite3")).unwrap();
    let linked: String = db.query_row(LINKED, [], |row| row.get(0)).unwrap();
    assert_eq!(linked, r#"["kbp"]"#);
}

#[test]
fn acz_setup_is_only_for_the_person_at_the_terminal() {
    let house = House::new(Kind::Claude, &Script::new());
    // 動いていなければ、始めるように言う
    let (status, out, err) = setup(&house, &[], "");
    assert_eq!(status, Some(3), "{out}{err}");
    assert!(err.contains("acz-server"), "{err}");
    let _live = house.start();
    let agent = [UNSAID[0], ("ACZ_TOKEN", "x")];
    let (status, out, err) = house.acz_with(&["setup"], &agent, "");
    assert_eq!((status, out.as_str()), (Some(1), ""), "{err}");
    assert!(err.contains("needs_person"), "{err}");

    // 端末の口は、画面の鍵を受けない
    let key = format!("Bearer {}", house.key);
    for path in [
        "",
        "/products",
        "/providers",
        "/profiles",
        "/state",
        "/workspaces",
    ] {
        let path = format!("/terminal/v1/setup{path}");
        for headers in [vec![], vec![("Authorization", key.as_str())]] {
            let told = house.call("GET", &headers, &path, None).unwrap();
            assert_eq!(told.status, 401, "{path} {told:?}");
        }
    }
    // 端末の鍵は、受ける
    let local = std::fs::read_to_string(house.root.sky().join("local.key")).unwrap();
    let local = format!("Bearer {}", local.trim());
    let headers = [("Authorization", local.as_str())];
    let told = house
        .call("GET", &headers, "/terminal/v1/setup/state", None)
        .unwrap();
    assert_eq!(told.status, 200, "{told:?}");
}
