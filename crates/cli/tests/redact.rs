//! `acz redact` を、本物の `acz` を起こして確かめる。サーバーは動いていない。会話も鍵も架空。

mod world;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use acz_cli::redact::carry_out;
use acz_store::{BackupReason, SystemSource, Writer};
use serde_json::{Value, json};
use world::{ALLOW, DIR, LEAD, WORK, World, at, id};

const USER: &str = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";
const OP: &str = "01QAP8QZ00M6V3H9Q2E7J5S0YD";
const KEY: &str = "hidden-word-77";
/// 短い文字列。もとの会話にはない。
const SHORT: &str = "Q7z";

struct Said {
    code: Option<i32>,
    out: String,
    err: String,
}

impl Said {
    #[track_caller]
    fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|_| panic!("{} {}", self.out, self.err))
    }

    #[track_caller]
    fn error(&self) -> String {
        let code = self.json()["error"]["code"].clone();
        code.as_str()
            .unwrap_or_else(|| panic!("{}", self.out))
            .into()
    }
}

/// `word` を標準入力に渡して動かす。`None` なら、渡さず、開いたままにする。
#[track_caller]
fn acz(world: &World, env: &[(&str, &str)], args: &[&str], word: Option<&[u8]>) -> Said {
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command.args(args).current_dir(world.path());
    for name in ["ACZ_FOR", "ACZ_AI", "ACZ_TOKEN", "ACZ_URL"] {
        command.env_remove(name);
    }
    command
        .env("ACZ_DATA", world.root.path())
        .env("ACZ_CONFIG", world.path())
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let held = match word {
        Some(word) => {
            // 読まずに断ることもある
            let _ = input.write_all(word);
            drop(input);
            None
        }
        None => Some(input),
    };
    let out = child.wait_with_output().unwrap();
    drop(held);
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (out, err) = (out.status.code(), (text(out.stdout), text(out.stderr)));
    let (code, (out, err)) = (out, err);
    // 操作IDは、行う前に知らせる
    Said { code, out, err }
}

/// 利用者として消す。
#[track_caller]
fn redact(world: &World, word: &str, more: &[&str]) -> Said {
    let args = [&["redact", "--match", "-", "--as", USER, "--json"], more].concat();
    acz(world, &[("ACZ_FOR", "human")], &args, Some(word.as_bytes()))
}

fn folder(world: &World) -> std::path::PathBuf {
    world.path().join("work")
}

/// 例の場面。`word` は、LEADのTurn 7の発言に一つ、道具の結果に二つ、別の会話から送った依頼に一つある
fn written(word: &str) -> World {
    let world = World::new();
    let start = at(9, 0);
    fs::create_dir(folder(&world)).unwrap();
    fs::write(folder(&world).join(".env"), format!("KEY={word}\n")).unwrap();
    let work = folder(&world).to_string_lossy().into_owned();
    world.run(&format!(
        "UPDATE workspaces SET path = '{work}', path_key = '{work}'"
    ));
    world.event(LEAD, 7, "agent", Some(&format!("鍵は {word} です")));
    world.event(LEAD, 7, "tool_result", Some(&format!("{word}\n{word}")));
    world.turn(WORK, 14, (10, 5), Some(ALLOW), &["頼みました"]);
    world.run(&format!(
        "INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at)
             SELECT iif(id = '{LEAD}', '{0}', '{3}'), id, provider, workspace_id, '{start}' FROM threads
             WHERE id IN ('{LEAD}', '{WORK}');
         UPDATE turns SET session_id = (SELECT id FROM sessions AS s WHERE s.thread_id = turns.thread_id);
         INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, enforced_ai, source_ai,
                 source_checked_at, body, written_reads, stage, created_at)
             VALUES ('{1}', 'request', '{WORK}', 14, '{WORK}', '{DIR}', NULL, NULL, NULL, '鍵は {word}', 0,
                 'open', '{2}');
         INSERT INTO turn_files VALUES ('{LEAD}', 7, '.env'), ('{WORK}', 14, 'notes.md')",
        id(5001),
        id(5002),
        at(10, 5),
        id(5004)
    ));
    world
}

fn backups(world: &World, count: usize) {
    let mut writer = Writer::open(&world.root, SystemSource).unwrap();
    for _ in 0..count {
        let started = writer
            .start_backup(Some(USER), BackupReason::Daily)
            .unwrap();
        started.finish().unwrap();
    }
}

/// データのどのファイルにも、文字列がない。圧縮した控えは、広げて見るのを、もう一度探すことに任せる
#[track_caller]
fn assert_gone(world: &World, word: &str) {
    fn look(folder: &Path, word: &[u8], found: &mut Vec<String>) {
        for file in fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {
                look(&path, word, found);
            } else if fs::read(&path)
                .unwrap_or_default()
                .windows(word.len())
                .any(|part| part == word)
            {
                found.push(path.display().to_string());
            }
        }
    }
    let mut found = vec![];
    look(world.root.path(), word.as_bytes(), &mut found);
    assert!(found.is_empty(), "{found:?}");
    let again = redact(world, word, &["--dry-run"]).json();
    assert_eq!(again["data"]["found"], json!([]));
    // 会話に見つからなければ、どのファイルを見ればよいか分からない。調べたとは言わない
    assert_eq!(again["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(again["warnings"][0]["code"], "not_checked");
}

/// 約束の例のとおりに答える。例に、渡す文字列は書かれていない
#[test]
fn every_example_of_the_contract_is_answered_as_written() {
    let check = |example: &Value| {
        let name = example["name"].as_str().unwrap();
        let word = match name {
            "redact.count-needed" => SHORT,
            _ => KEY,
        };
        let world = written(word);
        match name {
            "redact.ok" => backups(&world, 9),
            "redact.op-mismatch" => {
                let done = redact(&world, KEY, &["--op", OP, "--reason", "鍵を貼り付けていた"]);
                assert_eq!(done.json()["data"]["pending"], false, "{}", done.out);
                world.event(LEAD, 7, "agent", Some(&format!("また {KEY}")));
            }
            "redact.outside-threads" => {
                let done = redact(&world, KEY, &[]);
                assert_eq!(done.json()["ok"], true, "{}", done.out);
                world.run(&format!(
                    "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at, decided_at)
                         VALUES ('{0}', '{WORK}', 14, 'run', json_object('command', 'echo {KEY}'), 'denied',
                             '{1}', '{1}');
                     INSERT INTO settings VALUES ('sample', '\"{KEY}\"', '{1}')",
                    id(5003),
                    at(10, 0)
                ));
            }
            _ => {}
        }
        let env = example["env"].as_object().unwrap().iter();
        let env: Vec<_> = env
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect();
        let argv = example["argv"].as_array().unwrap()[1..].iter();
        let argv: Vec<_> = argv.map(|a| a.as_str().unwrap()).collect();
        // エージェントからは、標準入力を読む前に断る
        let word = (name != "redact.agent").then_some(word.as_bytes());
        let got = acz(&world, &env, &argv, word);
        assert_eq!(
            got.json(),
            example["stdout"],
            "{name}\n{}{}",
            got.out,
            got.err
        );
        assert_eq!(got.code.map(i64::from), example["exit"].as_i64(), "{name}");
        for text in [&got.out, &got.err] {
            assert!(
                !text.contains(KEY) && !text.contains(SHORT),
                "{name}: {text}"
            );
        }
    };
    let mut examples = world::examples(|op| op == "redact");
    // 3製品から消す例は、WMHとKBPをつなぐ必要があるので、serverの試験（desk_everywhere）で確かめる
    examples.retain(|one| {
        !one["name"]
            .as_str()
            .unwrap()
            .starts_with("redact.everywhere-")
    });
    assert_eq!(examples.len(), 6);
    std::thread::scope(|scope| {
        for example in &examples {
            scope.spawn(move || check(example));
        }
    });
}

/// ACZ-46、ACZ-56。消した後は、どこにもない。送り直しには、最初と同じ `data` を返す。操作IDは、行う前に知らせる
#[test]
fn acz_46_nothing_is_left_and_the_same_is_told_again() {
    let world = written(KEY);
    backups(&world, 2);
    let more = ["--op", OP, "--reason", &format!("{KEY} を貼った")];
    let first = redact(&world, KEY, &more);
    assert_eq!(first.err, format!("op: {OP}\n"));
    assert_eq!(
        (&first.json()["data"]["erased"], first.code),
        (&json!(true), Some(0))
    );
    // 作業フォルダのものは消えないので、`sky/` だけを見る
    assert_gone(&world, KEY);
    let again = redact(&world, KEY, &more);
    assert_eq!(again.json()["data"], first.json()["data"]);
    assert_eq!(again.json()["warnings"][0]["code"], "revoke_secret");
    // 理由が違えば、同じ操作ではない
    let other = redact(&world, KEY, &["--op", OP]);
    assert_eq!(
        (other.error().as_str(), other.code),
        ("op_mismatch", Some(1))
    );
    // 見つからなかった消去も、操作IDを覚える
    let nothing = "01QAP8QZ00M6V3H9Q2E7J5S0YE";
    let none = redact(&world, KEY, &["--op", nothing]).json();
    assert_eq!(none["warnings"][0]["code"], "not_checked");
    assert_eq!(none["data"]["found"], json!([]));
    assert_eq!(
        (&none["data"]["erased"], &none["data"]["pending"]),
        (&json!(false), &json!(false))
    );
    world.event(LEAD, 7, "agent", Some(&format!("また {KEY}")));
    assert_eq!(
        redact(&world, KEY, &["--op", nothing]).error(),
        "op_mismatch"
    );
}

/// 人が本人として行う操作。どの断りでも、何も消さず、文字列を出さない
#[test]
fn what_is_refused_erases_nothing_and_shows_nothing() {
    let world = written(KEY);
    let person = ("ACZ_FOR", "human");
    let plain = ["redact", "--match", "-", "--as", USER, "--json"];
    let with = |more: &[&'static str]| [&plain[..], more].concat();
    let refused = |env: &[(&str, &str)], args: &[&str], word: &[u8], code: &str| {
        let got = acz(&world, env, args, Some(word));
        assert_eq!(got.error(), code, "{env:?} {args:?}");
        for text in [&got.out, &got.err] {
            assert!(!text.contains(KEY), "{args:?}: {text}");
        }
    };
    let key = KEY.as_bytes();
    // エージェントのプロセス。読む相手を名乗り替えても、鍵があれば断る
    for env in [
        &[("ACZ_TOKEN", "made-up")][..],
        &[("ACZ_TOKEN", ""), person],
        &[("ACZ_FOR", "ai:claude")],
        &[("ACZ_FOR", "ai")],
        &[("ACZ_FOR", "index")],
        &[("ACZ_FOR", "Human")],
    ] {
        refused(env, &plain, key, "needs_person");
    }
    for args in [
        &["redact", "--match", KEY, "--as", USER, "--json"][..],
        &["redact", "--as", USER, "--json"],
        &["redact", "--match", "--as", USER, "--json"],
        &["redact", KEY, "--match", "-", "--as", USER, "--json"],
        &["redact", "--match", "-", "--json"],
        &["redact", "--match", "-", "--as", KEY, "--json"],
        &["redact", "--match", "-", "--as", "acz:thread/1", "--json"],
        &with(&["--count", KEY]),
        &with(&["--continues", KEY]),
        &with(&["--op", KEY]),
        &with(&["--secret", KEY]),
        &with(&["--hidden-word-77"]),
    ] {
        refused(&[person], args, key, "invalid_input");
    }
    let long = "x".repeat(64 * 1024 + 1);
    for word in [
        &b""[..],
        b"\n",
        b" ",
        b"x",
        b"\xff\xfehidden-word-77",
        long.as_bytes(),
    ] {
        refused(&[person], &plain, word, "invalid_input");
    }
    refused(&[person], &with(&["--space", "other"]), key, "unsupported");
    // 設定に結んである利用者のほかは、消せない
    let other = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HJ";
    let args = ["redact", "--match", "-", "--as", other, "--json"];
    refused(&[person], &args, key, "not_permitted");
    let refused_count = redact(&world, KEY, &["--count", "3"]).json();
    let say = refused_count["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(say.contains("今は4件"), "{say}");
    let found = redact(&world, KEY, &["--dry-run"]).json();
    let sum = found["data"]["found"].as_array().unwrap().iter();
    let sum: u64 = sum.map(|one| one["count"].as_u64().unwrap()).sum();
    assert_eq!(sum, 4);
    // 端末の利用者には、`ACZ_FOR` がない。その件数を渡せば、消える
    let done = acz(&world, &[], &with(&["--count", "4"]), Some(key)).json();
    assert_eq!(done["data"]["erased"], true);
    assert_gone(&world, KEY);
}

/// 利用者の担当が決まっていなければ、`--as` を省ける。決まっていれば、打ち込む前に断る
#[test]
fn the_actor_may_be_left_out_only_while_none_is_set() {
    let world = written(KEY);
    let plain = ["redact", "--match", "-", "--json"];
    // 標準入力は開いたまま。読みに行けば、終わらない
    let got = acz(&world, &[], &plain, None).json();
    assert_eq!(got["error"]["code"], "invalid_input");
    assert_eq!(got["error"]["missing"][0]["field"], "as");

    // サーバーに頼んだときも使う中身も、同じに断る
    let ask = |by: Value| {
        let ask = json!({ "operation": OP, "word": KEY, "by": by, "reason": null, "dry_run": true,
                          "count": null, "accept_unreachable": false, "continues": null });
        let mut writer = Writer::open(&world.root, SystemSource).unwrap();
        let ask = serde_json::from_value(ask).unwrap();
        serde_json::to_value(carry_out(ask, Some(USER), &mut writer)).unwrap()
    };
    assert_eq!(ask(Value::Null)["refused"]["missing"][0]["field"], "as");
    assert!(ask(json!(USER))["done"].is_object());

    world.run("DELETE FROM settings WHERE key = 'user_actor'");
    let first = [&plain[..], &["--count", "4", "--op", OP]].concat();
    let done = acz(&world, &[], &first, Some(KEY.as_bytes())).json();
    assert_eq!(done["data"]["erased"], true, "{done}");
    assert_gone(&world, KEY);
    let conn = rusqlite::Connection::open(world.root.sky().join("acz.sqlite3")).unwrap();
    let sql = "SELECT count(*) FROM erasures WHERE actor IS NULL
               AND (SELECT count(*) FROM changes WHERE type = 'redacted' AND actor IS NULL) > 0";
    let kept: i64 = conn.query_row(sql, [], |row| row.get(0)).unwrap();
    assert_eq!(kept, 1);
    // 同じ操作IDを、担当を名乗って送り直すのは、別の内容
    let named = [&first[..], &["--as", USER]].concat();
    let again = acz(&world, &[], &named, Some(KEY.as_bytes()));
    assert_eq!(again.error(), "op_mismatch");
    let same = acz(&world, &[], &first, Some(KEY.as_bytes())).json();
    assert_eq!(same["ok"], true, "{same}");
}

/// 端末によって付く、初めの印と終わりの改行は、文字列に入れない
#[test]
fn a_mark_and_a_newline_of_the_terminal_are_not_the_word() {
    let world = written(KEY);
    let got = redact(&world, &format!("\u{feff}{KEY}\r\n"), &[]).json();
    assert_eq!(got["data"]["found"].as_array().unwrap().len(), 3);
    let codes = got["warnings"].as_array().unwrap().iter();
    let codes: Vec<_> = codes.map(|one| one["code"].as_str().unwrap()).collect();
    assert_eq!(codes, ["revoke_secret", "newline_trimmed"]);
}

/// 消しても残る所を、消す前にも、消した後と同じに並べる。作業フォルダを調べ切れていなければ、そう示す
#[test]
fn what_stays_is_shown_before_erasing() {
    let world = written(KEY);
    world.run(&format!(
        "INSERT INTO turn_files VALUES ('{LEAD}', 7, '../out.txt')"
    ));
    let before = redact(&world, KEY, &["--dry-run"]).json();
    let after = redact(&world, KEY, &[]).json();
    assert_eq!(before["data"]["outside"], after["data"]["outside"]);
    let kinds = before["data"]["outside"].as_array().unwrap().iter();
    let kinds: Vec<_> = kinds.map(|one| one["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["provider_history", "workspace_file"]);
    assert_eq!(before["warnings"][0]["code"], "not_checked");
    assert_eq!(after["warnings"][1], before["warnings"][0]);
}

/// つないだ製品の中に残り得ることを、見るだけのとき、見つからないとき、消した後のどれでも伝える。つないでいなければ、言わない
#[test]
fn a_linked_product_is_told_as_not_erased() {
    let world = written(KEY);
    let told = |said: &Value| {
        let all = said["warnings"].as_array().unwrap().iter();
        let all = all.filter(|one| one["code"] == "not_checked");
        let all = all.map(|one| one["message"].as_str().unwrap().to_owned());
        all.filter(|one| one.contains(" redact`")).count()
    };
    assert_eq!(told(&redact(&world, KEY, &["--dry-run"]).json()), 0);
    world.run(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
    for (word, more) in [
        (KEY, &["--dry-run"][..]),
        ("どこにもない文字列", &[]),
        (KEY, &[]),
    ] {
        let said = redact(&world, word, more).json();
        assert_eq!(told(&said), 2, "{said}");
    }
}

/// 使えない控えがあれば断り、承知したら続ける。残っている間は `pending`
#[test]
fn an_unusable_backup_is_accepted_knowingly() {
    let world = written(KEY);
    backups(&world, 2);
    let folder = world.root.sky().join("backup");
    let bodies = fs::read_dir(folder)
        .unwrap()
        .map(|file| file.unwrap().path());
    let body = bodies
        .filter(|path| path.to_string_lossy().ends_with(".sqlite3.gz"))
        .min();
    fs::write(body.unwrap(), "x").unwrap();
    let got = redact(&world, KEY, &[]);
    assert_eq!(got.error(), "blocked");
    assert!(got.out.contains("--accept-unreachable"));
    let got = redact(&world, KEY, &["--accept-unreachable"]).json();
    let data = &got["data"];
    assert_eq!(
        (&data["erased"], &data["pending"], &data["backups_erased"]),
        (&json!(true), &json!(true), &json!(1))
    );
    assert!(got["warnings"].to_string().contains("unusable_backup"));
    assert_eq!(data["outside"][2]["kind"], "unusable_backup");
}

/// サーバーではないものが鍵を持っている間は、待たずに `busy`。データがなければ `unavailable`
#[test]
fn busy_and_missing_data_are_told_apart() {
    let world = written(KEY);
    let writer = Writer::open(&world.root, SystemSource).unwrap();
    let got = redact(&world, KEY, &[]);
    assert_eq!((got.error().as_str(), got.code), ("busy", Some(3)));
    drop(writer);
    let empty = world.path().join("empty");
    let empty = empty.to_string_lossy();
    let got = redact(&world, KEY, &["--data", &empty]);
    assert_eq!((got.error().as_str(), got.code), ("unavailable", Some(3)));
}

/// ACZ-46。消している途中で落ちても、同じ操作IDで行えば終わる。答えは、一度で終えたときと同じ
#[test]
fn acz_46_a_kill_while_erasing_is_finished_by_the_same_operation() {
    let whole = |world: &World| {
        backups(world, 4);
        let done = redact(world, KEY, &["--op", OP]).json();
        assert_eq!(done["data"]["pending"], false, "{done}");
        done["data"].clone()
    };
    let wanted = whole(&written(KEY));
    // 途中の印が置かれたら落とす。その後の、控えが一つずつ直るところでも落とす
    for changed in 0..3 {
        let world = written(KEY);
        backups(&world, 4);
        let folder = world.root.sky().join("backup");
        let bodies = || -> Vec<_> {
            let files = fs::read_dir(&folder)
                .unwrap()
                .map(|file| file.unwrap().path());
            let bodies = files.filter(|path| path.to_string_lossy().ends_with(".sqlite3.gz"));
            // 置き直している途中のものは、読めないことがある
            bodies
                .filter_map(|path| Some((fs::read(&path).ok()?, path)))
                .collect()
        };
        let before = bodies();
        let mut child = Command::new(env!("CARGO_BIN_EXE_acz"))
            .args(["redact", "--match", "-", "--as", USER, "--json", "--op", OP])
            .env_remove("ACZ_TOKEN")
            .env_remove("ACZ_FOR")
            .env("ACZ_DATA", world.root.path())
            .env("ACZ_CONFIG", world.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(KEY.as_bytes())
            .unwrap();
        let marker = world.root.sky().join("erasing.json");
        while child.try_wait().unwrap().is_none() {
            let now = bodies().iter().filter(|one| !before.contains(one)).count();
            if marker.exists() && now >= changed {
                child.kill().unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // 落とすより先に終わることもある。そのときは、送り直しになる
        let again = redact(&world, KEY, &["--op", OP]).json();
        assert_eq!(again["data"], wanted, "{changed}");
        assert_gone(&world, KEY);
    }
}
