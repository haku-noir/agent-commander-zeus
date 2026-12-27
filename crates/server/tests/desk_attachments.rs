//! 添付を上げて読む口。本物のサーバーを動かし、画面と同じ呼び方をする。

mod common;

use std::fs::File;
use std::io::Read;
use std::time::{Duration, SystemTime};

use acz_fake_provider::harness::Script;
use acz_rules::ThreadId;
use acz_store::{MOST_ATTACHMENT, NewThread, SystemSource, Writer, stage_attachment};
use rusqlite::Connection;
use serde_json::{Value, json};

use common::live::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0";

/// 答え。`headers` は、名前を指定して読む。
struct Got {
    status: u16,
    answer: ureq::Response,
}

impl Got {
    fn header(&self, name: &str) -> &str {
        self.answer.header(name).unwrap_or_default()
    }

    fn json(self) -> Value {
        serde_json::from_reader(self.answer.into_reader()).unwrap_or(Value::Null)
    }

    fn bytes(self) -> Vec<u8> {
        let mut body = vec![];
        self.answer.into_reader().read_to_end(&mut body).unwrap();
        body
    }
}

fn send(house: &House, method: &str, path: &str, key: &str, body: &[u8]) -> Got {
    let url = format!("http://127.0.0.1:{}{path}", house.port());
    let mut request = ureq::request(method, &url).timeout(LIMIT);
    if !key.is_empty() {
        request = request.set("Authorization", &format!("Bearer {key}"));
    }
    let answer = match method {
        "GET" => request.call(),
        _ => request.send_bytes(body),
    };
    let answer = match answer {
        Ok(answer) | Err(ureq::Error::Status(_, answer)) => answer,
        Err(error) => panic!("{path} {error}"),
    };
    Got {
        status: answer.status(),
        answer,
    }
}

fn upload(house: &House, operation: &str, name: &str, body: &[u8]) -> (u16, Value) {
    let path = format!(
        "{}?operation={operation}&name={name}",
        house.thread("attachments")
    );
    let got = send(house, "POST", &path, &house.key, body);
    (got.status, got.json())
}

fn read(house: &House, id: &str, key: &str) -> Got {
    send(house, "GET", &format!("/api/v1/attachments/{id}"), key, &[])
}

#[test]
fn a_file_is_put_and_read_back() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    // `図 1.png`
    let name = "%E5%9B%B3%201.png";
    let operation = new_operation();
    let (status, put) = upload(&house, &operation, name, PNG);
    assert_eq!(status, 200, "{put}");
    assert_eq!(
        (
            &put["name"],
            &put["media_type"],
            &put["bytes"],
            &put["again"]
        ),
        (
            &json!("図 1.png"),
            &json!("image/png"),
            &json!(PNG.len()),
            &json!(false)
        )
    );
    let id = put["id"].as_str().unwrap();
    let (status, again) = upload(&house, &operation, name, PNG);
    assert_eq!(
        (status, &again["id"], &again["again"]),
        (200, &put["id"], &json!(true))
    );
    let (status, other) = upload(&house, &operation, name, b"text");
    assert_eq!(
        (status, &other["error"]),
        (409, &json!("op_mismatch")),
        "{other}"
    );
    assert_eq!(house.one("SELECT count(*) FROM attachments"), "1");

    // 画像4種だけを、そのままの形で返す
    let got = read(&house, id, &house.key);
    assert_eq!(got.status, 200);
    for (header, value) in [
        ("content-type", "image/png"),
        ("content-disposition", ""),
        ("x-content-type-options", "nosniff"),
        ("cache-control", "no-store"),
        ("content-security-policy", "default-src 'none'; sandbox"),
    ] {
        assert_eq!(got.header(header), value, "{header}");
    }
    assert_eq!(got.bytes(), PNG);

    // HTMLとSVGは、文章として受けて、保存だけにする
    for body in [
        &b"<!doctype html><script>fetch('/api/v1/state')</script>"[..],
        b"<svg xmlns='http://www.w3.org/2000/svg' onload='x()'/>",
    ] {
        let (status, put) = upload(&house, &new_operation(), "a.html", body);
        assert_eq!((status, &put["media_type"]), (200, &json!("text/plain")));
        let got = read(&house, put["id"].as_str().unwrap(), &house.key);
        assert_eq!(got.header("content-type"), "application/octet-stream");
        assert_eq!(
            got.header("content-disposition"),
            "attachment; filename=\"a.html\"; filename*=UTF-8''a.html"
        );
        assert_eq!(
            got.header("content-security-policy"),
            "default-src 'none'; sandbox"
        );
        assert_eq!(got.bytes(), body);
    }

    // 鍵がなければ、上げることも読むこともできない
    assert_eq!(read(&house, id, "").status, 401);
    let local = std::fs::read_to_string(house.root.sky().join("local.key")).unwrap();
    assert_eq!(read(&house, id, &local).status, 401);
    let none = "00000000000000000000000009";
    assert_eq!(read(&house, none, &house.key).status, 404);
}

#[test]
fn what_cannot_be_put_is_refused() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    let put = |body: &[u8]| {
        let (status, told) = upload(&house, &new_operation(), "a", body);
        (
            status,
            told["error"].as_str().unwrap_or_default().to_owned(),
        )
    };
    let invalid = (400, "invalid_input".to_owned());
    assert_eq!(put(b""), invalid);
    assert_eq!(put(b"MZ\x90\0\x03\0"), invalid);
    let large = vec![b'a'; MOST_ATTACHMENT + 1];
    assert_eq!(put(&large), (413, "invalid_input".into()));
    assert_eq!(put(&large[1..]).0, 200);
    // 鍵が正しくなければ、大きさを見る前に断る。本文は読み捨てるので、答えは届く
    let path = format!(
        "{}?operation={}&name=a",
        house.thread("attachments"),
        new_operation()
    );
    for key in ["", "made-up"] {
        assert_eq!(send(&house, "POST", &path, key, &large).status, 401);
    }
    // ほかの口の上限は、変わらない。大きく超えると接続が切れることがあるので、1バイトだけ超える
    let over = vec![b' '; (2 << 20) + 1];
    let inputs = send(&house, "POST", &house.thread("inputs"), &house.key, &over);
    assert_eq!(inputs.status, 413);

    let path = format!(
        "/api/v1/threads/00000000000000000000000009/attachments?operation={}&name=a",
        new_operation()
    );
    assert_eq!(send(&house, "POST", &path, &house.key, b"a").status, 404);
    assert_eq!(house.one("SELECT count(*) FROM attachments"), "1");
    let left = std::fs::read_dir(house.root.sky().join("attachments")).unwrap();
    assert_eq!(left.count(), 1);
}

/// 使わなかった添付は、起動したときに片付ける
#[test]
fn an_unused_file_is_gone_after_a_day_and_a_start() {
    let house = House::new(Kind::Claude, &Script::new());
    let live = house.start();
    let (_, old) = upload(&house, &new_operation(), "old", b"old");
    let (_, young) = upload(&house, &new_operation(), "young", b"young");
    live.kill();
    let id = old["id"].as_str().unwrap();
    let db = Connection::open(house.root.sky().join("acz.sqlite3")).unwrap();
    let sql = "UPDATE attachments SET at = '2000-01-01T00:00:00.000Z' WHERE id = ?1";
    assert_eq!(db.execute(sql, [id]).unwrap(), 1);
    drop(db);
    let file = house.root.sky().join(format!("attachments/{id}.txt"));
    let then = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let open = File::options().write(true).open(&file).unwrap();
    open.set_modified(then).unwrap();
    drop(open);

    let _live = house.start();
    assert_eq!(read(&house, id, &house.key).status, 404);
    assert!(!file.exists());
    let young = young["id"].as_str().unwrap();
    assert_eq!(read(&house, young, &house.key).status, 200);
}

/// 上げて、番号を返す
#[track_caller]
fn put(house: &House, name: &str, body: &[u8]) -> String {
    let (status, put) = upload(house, &new_operation(), name, body);
    assert_eq!(status, 200, "{put}");
    put["id"].as_str().unwrap().into()
}

fn say(house: &House, operation: &str, words: &str, files: &[&str], now: bool) -> Told {
    let body = json!({ "operation": operation, "text": words, "now": now,
                       "attachment_ids": files });
    house.change("POST", &house.thread("inputs"), &body)
}

/// CLIに届いた、`words` を含む行
#[track_caller]
fn arrived(house: &House, words: &str) -> String {
    let all = house.records.of("stdin");
    let found = all.iter().map(Value::to_string);
    let found = found
        .map(|one| one.replace("\\n", "\n"))
        .find(|one| one.contains(words));
    found.unwrap_or_else(|| panic!("{words} が届いていない: {all:?}"))
}

/// どのプロバイダにも、名前と場所が届く。直に受ける形は中身も、小さい文章は本文も載る
#[test]
fn a_sent_file_reaches_every_provider() {
    each(|kind| {
        let script = kind
            .begin(Script::new())
            .with(text("見た"))
            .then("complete");
        let house = House::new(kind, &script);
        let _live = house.start();
        let ids = [
            put(&house, "a.png", PNG),
            put(&house, "memo.txt", "覚え書きの中身".as_bytes()),
            put(&house, "sjis.csv", b"\x82\xa0,1\n"),
            put(&house, "big.txt", &[b'z'; 70 * 1024]),
        ];
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let told = say(&house, &new_operation(), "これを見て", &ids, false);
        assert_eq!(told.status, 200, "{told:?}");
        house.until(STATES, "completed");
        let input = arrived(&house, "これを見て");
        for words in [
            "[添付ファイル: a.png (image/png) パス: ",
            "[添付ファイル: memo.txt (text/plain) パス: ",
            "覚え書きの中身",
            "[添付ファイル: sjis.csv (application/x-unknown-text) パス: ",
            "[添付ファイル: big.txt (text/plain) パス: ",
        ] {
            assert!(input.contains(words), "{kind:?} {words}がない\n{input}");
        }
        assert!(!input.contains("zzzzzzzzzz"), "{kind:?} 大きい文章の本文");
        // 画像そのもの。codexは、ファイルの場所で受ける
        let image = match kind {
            Kind::Codex => "localImage",
            _ => "iVBORw0KGgo",
        };
        assert!(input.contains(image), "{kind:?}\n{input}");

        let turns = house.get(&house.thread("turns"));
        let files = &turns["turns"][0]["inputs"][0]["attachments"];
        let first = json!({ "id": ids[0], "name": "a.png", "media_type": "image/png",
                            "bytes": PNG.len() });
        assert_eq!(
            (&files[0], files[3]["name"].as_str()),
            (&first, Some("big.txt"))
        );
    });
}

/// 本文がなくても送れる。この会話のものでない番号、同じ番号の繰り返し、9個は断る
#[test]
fn what_can_be_attached_to_an_input() {
    let script = Kind::Claude
        .begin(Script::new())
        .with(text("見た"))
        .then("complete");
    let house = House::new(Kind::Claude, &script);
    // 別の会話に上げたもの
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let seen = "SELECT workspace_id || ' ' || profile_id FROM threads";
    let seen = house.one(seen);
    let (workspace, profile) = seen.split_once(' ').unwrap();
    let talk = NewThread {
        title: None,
        workspace: workspace.parse().unwrap(),
        profile: Some(profile.parse().unwrap()),
        provider: Some("claude".into()),
        model: None,
        effort: None,
    };
    let other = writer.add_thread(&common::operation(77), &talk);
    let other = ThreadId(common::made(other.unwrap()).number());
    let staged = stage_attachment(&house.root, PNG).unwrap().unwrap();
    let added = writer.add_attachment(
        new_operation().parse().unwrap(),
        "test",
        other,
        "b.png",
        &staged,
    );
    let theirs = added.unwrap().id.to_string();
    drop(writer);

    let _live = house.start();
    let mine = put(&house, "a.png", PNG);

    let unknown = new_operation();
    let nine: Vec<String> = (0..9).map(|_| put(&house, "a.png", PNG)).collect();
    let nine: Vec<&str> = nine.iter().map(String::as_str).collect();
    for files in [
        &[theirs.as_str()][..],
        &[unknown.as_str()],
        &["ない番号"],
        &[mine.as_str(), mine.as_str()],
        &nine,
    ] {
        let told = say(&house, &new_operation(), "見て", files, false);
        assert_eq!(told.status, 400, "{files:?} {told:?}");
    }
    let told = say(&house, &new_operation(), " ", &[], false);
    assert_eq!(told.status, 400, "{told:?}");
    assert_eq!(house.one("SELECT count(*) FROM turn_inputs"), "0");

    let operation = new_operation();
    let told = say(&house, &operation, "", &nine[..8], false);
    assert_eq!(told.status, 200, "{told:?}");
    let again = say(&house, &operation, "", &nine[..8], false);
    assert_eq!(
        (again.status, &again.body["again"]),
        (200, &json!(true)),
        "{again:?}"
    );
    // 同じ操作IDで、添付だけを替えたら、別の入力
    let other = say(&house, &operation, "", &nine[..7], false);
    assert_eq!(other.body["error"], json!("op_mismatch"), "{other:?}");
    house.until(STATES, "completed");
    assert_eq!(house.one("SELECT count(*) FROM turn_inputs"), "1");
}

/// 応答中の「差し込む」に添付があれば、差し込まずに、次の応答の入力にする
#[test]
fn a_file_is_not_slipped_into_an_answer() {
    let wait = json!({ "do": "wait", "file": "go" });
    let script = Kind::Claude
        .begin(Script::new())
        .with(wait)
        .with(text("一番の返答"))
        .then("complete");
    let script = Kind::Claude
        .begin(script)
        .with(text("二番の返答"))
        .then("complete");
    let house = House::new(Kind::Claude, &script);
    let _live = house.start();
    house.say("一番の依頼");
    house.until("SELECT count(received_at) FROM turns", "1");
    let mine = put(&house, "a.png", PNG);
    let told = say(&house, &new_operation(), "これも", &[&mine], true);
    assert_eq!(
        (told.status, &told.body["steer"]),
        (200, &json!("waiting")),
        "{told:?}"
    );
    let why = told.body["why"].as_str().unwrap_or_default();
    assert!(why.contains("差し込めない"), "{told:?}");
    let steered = "SELECT count(*) FROM turn_inputs WHERE delivery = 'steer'";
    assert_eq!(house.one(steered), "0");
    house.go("go");
    house.until(STATES, "completed completed");
    assert!(arrived(&house, "これも").contains("a.png"));
}
