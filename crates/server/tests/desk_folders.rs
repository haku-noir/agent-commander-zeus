//! フォルダの一覧、作業場所の差分、編集の衝突の口。本物のサーバーで確かめる。内容は架空。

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

#[test]
fn a_diff_and_the_files_two_talks_both_edit_are_shown() {
    let kind = Kind::Claude;
    let house = House::new(kind, &kind.begin(Script::new()).then("hold"));
    let (work, second) = (house.at("work"), house.at("second"));
    let second_text = second.to_string_lossy().into_owned();
    git(
        &work,
        &["worktree", "add", "-q", "-b", "second", &second_text],
    );
    let _live = house.start();
    let change = |path: &str, mut body: Value| {
        body["operation"] = json!(new_operation());
        let told = house.change("POST", path, &body);
        assert_eq!(told.status, 200, "{told:?}");
        let reference = told.body["items"][0]["ref"].as_str().unwrap().to_owned();
        reference.rsplit('/').next().unwrap().to_owned()
    };
    let other = change("/api/v1/workspaces", json!({ "path": second_text }));
    let new = json!({ "workspace": other, "provider": "claude" });
    let other_talk = change("/api/v1/threads", new);
    let talk = house.one("SELECT id FROM threads ORDER BY id LIMIT 1");
    let place = house.one("SELECT workspace_id FROM threads ORDER BY id LIMIT 1");

    let (status, told) = read(&house, "/api/v1/conflicts", None);
    assert_eq!((status, &told["conflicts"]), (200, &json!([])), "{told}");

    std::fs::write(work.join("a.txt"), "こちらで直した").unwrap();
    std::fs::write(second.join("a.txt"), "あちらで直した").unwrap();
    let (_, told) = read(&house, "/api/v1/conflicts", None);
    let conflicts = told["conflicts"].as_array().unwrap();
    let [conflict] = conflicts.as_slice() else {
        panic!("一つ: {told}")
    };
    assert_eq!(conflict["path"], json!("a.txt"));
    let mut threads = [talk, other_talk];
    threads.sort();
    assert_eq!(conflict["threads"], json!(threads));
    assert_eq!(told["unread"], json!([]));

    let (status, diff) = read(&house, &format!("/api/v1/workspaces/{place}/diff"), None);
    assert_eq!(status, 200, "{diff}");
    let files = diff["files"].as_array().unwrap();
    let edited = files
        .iter()
        .find(|one| one["path"] == json!("a.txt"))
        .unwrap();
    let patch = edited["patch"].as_str().unwrap();
    assert!(patch.contains("+こちらで直した"), "{patch}");
    assert!(!patch.contains("あちら"), "{patch}");
    let script = files.iter().find(|one| one["code"] == json!("??")).unwrap();
    assert!(
        script["size"].as_u64().is_some() && script["patch"].is_null(),
        "{script}"
    );
    assert_eq!(diff["cut"], json!(false));

    let none = "/api/v1/workspaces/00000000000000000000000009/diff";
    assert_eq!(read(&house, none, None).0, 404);

    // 保管した会話は、数えない
    let leaving = format!("/api/v1/threads/{}/archive", threads[1]);
    let (_, mut seen) = read(&house, &leaving, None);
    let body = json!({ "letters": [], "inputs": seen["inputs"].take(), "unrecorded": 0 });
    change(&leaving, body);
    let (_, told) = read(&house, "/api/v1/conflicts", None);
    assert_eq!(told["conflicts"], json!([]), "{told}");

    // Gitのない作業場所は、読めなかった所に数えない
    let plain = house.at("plain");
    std::fs::create_dir(&plain).unwrap();
    let body = json!({ "path": plain.to_string_lossy() });
    let plain = change("/api/v1/workspaces", body);
    change(
        "/api/v1/threads",
        json!({ "workspace": plain, "provider": "claude" }),
    );
    let (_, told) = read(&house, "/api/v1/conflicts", None);
    assert_eq!(told["unread"], json!([]), "{told}");
    let (_, told) = read(&house, &format!("/api/v1/workspaces/{plain}/diff"), None);
    assert_eq!(told["error"], json!("blocked"), "{told}");

    // 設定で、登録した場所より上を読ませようとしても、読まない
    let above = work.parent().unwrap().to_string_lossy().into_owned();
    git(&work, &["config", "core.worktree", &above]);
    let (_, told) = read(&house, &format!("/api/v1/workspaces/{place}/diff"), None);
    assert_eq!(told["error"], json!("blocked"), "{told}");
    let (_, told) = read(&house, "/api/v1/conflicts", None);
    assert_eq!(told["unread"], json!([place]), "{told}");
}
