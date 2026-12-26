//! フォルダの一覧の口。本物のサーバーで確かめる。内容は架空。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

/// 覚えたブラウザから読む。場所は、問い合わせの値にする。
#[track_caller]
fn read(house: &House, path: &str, place: Option<&str>) -> (u16, Value) {
    let query = place.map(|place| {
        let bytes = place.bytes().map(|b| format!("%{b:02X}"));
        format!("?path={}", bytes.collect::<String>())
    });
    let path = format!("{path}{}", query.unwrap_or_default());
    let key = format!("Bearer {}", house.key);
    let told = house.call("GET", &[("Authorization", &key)], &path, None);
    let told = told.unwrap_or_else(|| panic!("{}", house.picture()));
    (told.status, told.body)
}

fn folder<'a>(shown: &'a Value, name: &str) -> &'a Value {
    let folders = shown["folders"].as_array().unwrap();
    let found = folders.iter().find(|one| one["name"] == json!(name));
    found.unwrap_or_else(|| panic!("{name} がない: {shown}"))
}

#[test]
fn folders_are_listed_and_the_places_of_the_products_cannot_be_chosen() {
    let kind = Kind::Claude;
    let house = House::new(kind, &kind.begin(Script::new()).then("hold"));
    std::fs::write(house.at("秘密のファイル.txt"), "中身").unwrap();
    let _live = house.start();
    let at = |name: &str| house.at(name).to_string_lossy().into_owned();

    let (status, start) = read(&house, "/api/v1/folders", None);
    assert_eq!((status, &start["path"]), (200, &Value::Null), "{start}");
    assert!(!start["folders"].as_array().unwrap().is_empty());

    let root = house
        .at("work")
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let (status, shown) = read(&house, "/api/v1/folders", Some(&root));
    assert_eq!(
        (status, &shown["choosable"]),
        (200, &json!(true)),
        "{shown}"
    );
    assert!(!shown.to_string().contains("秘密のファイル"), "{shown}");
    assert_eq!(folder(&shown, "work")["choosable"], json!(true));
    for name in ["cosmos", "conf"] {
        let one = folder(&shown, name);
        let why = (&one["choosable"], &one["why"]);
        assert_eq!(why, (&json!(false), &json!("products")), "{shown}");
    }
    // 選べない所は、中を見せず、登録もできない
    let sky = house.root.sky().to_string_lossy().into_owned();
    for path in [at("cosmos"), at("conf"), sky] {
        let (status, inside) = read(&house, "/api/v1/folders", Some(&path));
        assert_eq!(
            (status, &inside["why"]),
            (200, &json!("products")),
            "{inside}"
        );
        assert_eq!(inside["folders"], json!([]), "{inside}");
        let body = json!({ "operation": new_operation(), "path": path });
        let told = house.change("POST", "/api/v1/workspaces", &body);
        assert_eq!(told.body["error"], json!("blocked"), "{path} {told:?}");
    }
    let (status, told) = read(&house, "/api/v1/folders", Some(r"\\server\share"));
    if cfg!(windows) {
        assert_eq!((status, &told["why"]), (200, &json!("network")), "{told}");
    }
    let (status, _) = read(&house, "/api/v1/folders", Some(&at("ない")));
    assert_eq!(status, 404);
    for wrong in ["work", &at("work/../cosmos")] {
        let (status, _) = read(&house, "/api/v1/folders", Some(wrong));
        assert_eq!(status, 400, "{wrong}");
    }
}
