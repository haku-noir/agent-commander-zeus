//! `acz backup` と `acz export` を、本物の `acz` を起こして確かめる。サーバーは動いていない。会話は架空。

mod world;

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use acz_store::{SystemSource, Writer};
use serde_json::{Value, json};
use world::{ALLOW, LEAD, World, at, id};

const USER: &str = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";
const OTHER: &str = "wmh:actor/01QAP386009DMAPE27ZVD7TV32";
const OP: &str = "01QAP8QZ00M6V3H9Q2E7J5S0YD";
const BACK: &str = "01QAP8QZ008RD88JRDCYAPSZCP";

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
    fn data(&self) -> Value {
        let answer = self.json();
        assert_eq!(answer["ok"], true, "{answer} {}", self.err);
        answer["data"].clone()
    }

    #[track_caller]
    fn error(&self) -> (String, i32) {
        let answer = self.json();
        let code = answer["error"]["code"].as_str();
        let code = code.unwrap_or_else(|| panic!("{answer}"));
        (code.into(), self.code.unwrap())
    }
}

/// 断りが、足りないか直すと言った項目。名前と説明の組であること。
#[track_caller]
fn lacks(said: &Said) -> Vec<String> {
    let missing = said.json()["error"]["missing"].clone();
    let each = missing.as_array().unwrap().iter().map(|one| {
        let message = one["message"].as_str().unwrap_or_default();
        assert!(!message.is_empty(), "{missing}");
        one["field"].as_str().unwrap().to_owned()
    });
    each.collect()
}

fn run(world: &World, env: &[(&str, &str)], args: &[&str]) -> Said {
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command.args(args).current_dir(world.path());
    for name in ["ACZ_FOR", "ACZ_AI", "ACZ_TOKEN", "ACZ_URL"] {
        command.env_remove(name);
    }
    command
        .env("ACZ_DATA", world.root.path())
        .env("ACZ_CONFIG", world.path())
        .envs(env.iter().copied())
        .stdin(Stdio::null());
    let out = command.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    Said {
        code: out.status.code(),
        out: text(out.stdout),
        err: text(out.stderr),
    }
}

/// 標準入力に `input` を渡す、利用者の呼び出し
fn piped(world: &World, args: &[&str], input: &str) -> Said {
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command.args(args).current_dir(world.path());
    for name in ["ACZ_AI", "ACZ_TOKEN", "ACZ_URL"] {
        command.env_remove(name);
    }
    command
        .env("ACZ_FOR", "human")
        .env("ACZ_DATA", world.root.path())
        .env("ACZ_CONFIG", world.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(input.as_bytes()).unwrap();
    drop(pipe);
    let out = child.wait_with_output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    Said {
        code: out.status.code(),
        out: text(out.stdout),
        err: text(out.stderr),
    }
}

#[track_caller]
fn acz(world: &World, args: &[&str]) -> Said {
    run(world, &[], &[args, &["--json"]].concat())
}

fn create(world: &World, more: &[&str]) -> Value {
    let args = [&["backup", "create", "--as", USER], more].concat();
    acz(world, &args).data()["backup"].clone()
}

/// 控えの後に作った会話
fn added(world: &World) -> String {
    let new = id(7001);
    world.run(&format!(
        "INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
             SELECT '{new}', '控えの後', workspace_id, profile_id, '{ALLOW}', '{0}' FROM threads
             WHERE id = '{LEAD}'",
        at(11, 0)
    ));
    new
}

fn threads(world: &World) -> i64 {
    let conn = rusqlite::Connection::open(world.root.sky().join("acz.sqlite3")).unwrap();
    let sql = "SELECT count(*) FROM threads";
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn a_backup_is_made_once_listed_and_checked() {
    let world = World::new();
    let made = acz(&world, &["backup", "create", "--as", USER, "--op", OP]);
    assert!(made.err.contains(&format!("op: {OP}")), "{}", made.err);
    let backup = made.data()["backup"].clone();
    let number = backup["id"].as_str().unwrap().to_owned();
    assert_eq!(backup["by"], USER);
    assert_eq!(backup["reason"], "asked");
    assert_eq!(backup["place"], format!("backup/{number}.sqlite3.gz"));
    assert_eq!(backup["threads"].as_i64(), Some(threads(&world)));
    // 同じ操作IDの送り直しは、同じ控え
    assert_eq!(create(&world, &["--op", OP]), backup);
    let other = acz(&world, &["backup", "create", "--as", OTHER, "--op", OP]);
    // 設定に利用者の担当があるので、ほかの担当は受けない
    assert_eq!(other.error(), ("not_permitted".into(), 1));

    let list = acz(&world, &["backup", "list"]).data();
    assert_eq!(list["backups"], json!([backup]));
    let checked = acz(&world, &["backup", "verify", &number]).data();
    assert_eq!(
        (&checked["good"], &checked["problems"]),
        (&json!(true), &json!([]))
    );
    let shown = run(&world, &[], &["backup", "list"]);
    assert!(
        shown.out.contains(&number) && shown.out.contains("会話"),
        "{}",
        shown.out
    );
    let none = acz(&world, &["backup", "verify", &id(1)]);
    assert_eq!(none.error(), ("not_found".into(), 1));

    // DBが壊れていても、一覧と確かめはできる
    fs::write(world.root.sky().join("acz.sqlite3"), "壊れている").unwrap();
    let list = acz(&world, &["backup", "list"]).data();
    assert_eq!(list["backups"][0]["id"], number.as_str());
    let checked = acz(&world, &["backup", "verify", &number]).data();
    assert_eq!(checked["good"], true);
    // 控えの本体が変われば、使えないと答える
    let body = world
        .root
        .sky()
        .join("backup")
        .join(format!("{number}.sqlite3.gz"));
    let mut bytes = fs::read(&body).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&body, bytes).unwrap();
    let checked = acz(&world, &["backup", "verify", &number]).data();
    assert_eq!(checked["good"], false, "{checked}");
    assert_eq!(checked["problems"].as_array().map(Vec::len), Some(1));
}

#[test]
fn a_restore_is_tried_first_and_done_once() {
    let world = World::new();
    let number = create(&world, &[])["id"].as_str().unwrap().to_owned();
    let new = added(&world);
    let before = threads(&world);

    let base = ["backup", "restore", &number, "--as", USER, "--op", BACK];
    let tried = acz(&world, &[&base[..], &["--dry-run"]].concat()).data();
    assert_eq!(threads(&world), before);
    assert_eq!(tried["database"], "readable");
    assert_eq!(tried["resync"], true);
    assert_eq!(tried["complete"], true);
    assert_eq!(
        (&tried["position"], &tried["previous_place"]),
        (&Value::Null, &Value::Null)
    );
    let thread = format!("acz:thread/{new}");
    assert_eq!(tried["lost_threads"], json!([thread]));
    let shown = run(&world, &[], &[&base[..], &["--dry-run"]].concat());
    assert!(shown.out.contains("まだ何も変えていない"), "{}", shown.out);
    assert!(shown.out.contains(&thread), "{}", shown.out);

    let done = acz(&world, &base).data();
    assert_eq!(threads(&world), before - 1);
    assert_eq!(done["lost_threads"], tried["lost_threads"]);
    assert!(done["position"].is_string() && done["previous_place"].is_string());
    assert!(done.get("database").is_none());
    // 送り直しは、戻し直さずに、同じ結果を返す
    added(&world);
    assert_eq!(acz(&world, &base).data(), done);
    assert_eq!(threads(&world), before);
    let only = acz(
        &world,
        &["backup", "restore", &number, "--as", USER, "--only", "wmh"],
    );
    // この控えを取ったときは、WMHをつないでいなかった
    assert_eq!(only.error(), ("invalid_input".into(), 2));
}

/// 利用者の担当が決まっていなければ、`--as` を省け、`by` は `null`。名乗った送り直しとは、取り違えない。
/// DBが読めなければ、決まっていないとは言えないので、省けない
#[test]
fn the_actor_may_be_left_out_only_while_none_is_set() {
    let world = World::new();
    world.run("DELETE FROM settings WHERE key = 'user_actor'");
    let plain = ["backup", "create", "--op", OP];
    let made = acz(&world, &plain).data()["backup"].clone();
    assert_eq!(made["by"], Value::Null);
    assert_eq!(acz(&world, &plain).data()["backup"], made);
    let named = acz(&world, &[&plain[..], &["--as", USER]].concat());
    assert_eq!(named.error().0, "op_mismatch");
    let wrong = acz(&world, &["backup", "create", "--as", "acz:thread/1"]);
    assert_eq!(wrong.error(), ("invalid_input".into(), 2));

    let out = [
        "export",
        "--to",
        "out",
        "--op",
        "01QAP8QZ00M6V3H9Q2E7J5S0YE",
    ];
    let done = acz(&world, &out).data();
    assert_eq!(acz(&world, &out).data(), done);
    let named = acz(&world, &[&out[..], &["--as", USER]].concat());
    assert_eq!(named.error().0, "op_mismatch");

    let number = made["id"].as_str().unwrap();
    let back = ["backup", "restore", number, "--op", BACK];
    acz(&world, &[&back[..], &["--dry-run"]].concat()).data();
    let done = acz(&world, &back).data();
    assert_eq!(done["backup"]["by"], Value::Null);
    assert_eq!(acz(&world, &back).data(), done);
    let named = acz(&world, &[&back[..], &["--as", USER]].concat());
    assert_eq!(named.error().0, "op_mismatch");

    // 壊れたDBは、名乗れば戻せる
    fs::write(world.root.sky().join("acz.sqlite3"), "壊れた").unwrap();
    let short = acz(&world, &["backup", "restore", number]);
    assert_eq!(short.error(), ("invalid_input".into(), 2), "{}", short.out);
    assert_eq!(lacks(&short), ["as"]);
    assert!(short.out.contains("読めず"), "{}", short.out);
    let tried = ["backup", "restore", number, "--as", USER, "--dry-run"];
    assert_eq!(acz(&world, &tried).data()["database"], "broken");
}

/// ほかの場所へ写した控えからも戻せる。`--input` でも渡せる
#[test]
fn a_backup_copied_elsewhere_can_be_given() {
    let world = World::new();
    let number = create(&world, &[])["id"].as_str().unwrap().to_owned();
    let away = world.path().join("away");
    fs::create_dir(&away).unwrap();
    for kind in ["sqlite3.gz", "json"] {
        let name = format!("{number}.{kind}");
        fs::rename(
            world.root.sky().join("backup").join(&name),
            away.join(&name),
        )
        .unwrap();
    }
    let place = format!("away/{number}.sqlite3.gz");
    let input = world.path().join("in.json");
    fs::write(&input, json!({ "place": place }).to_string()).unwrap();
    let base = ["backup", "restore", "--as", USER];
    // 移したので、ここにはない
    let here = acz(&world, &[&base[..], &[&number]].concat());
    assert_eq!(here.error(), ("not_found".into(), 1));
    let both = acz(&world, &[&base[..], &[&number, "--place", &place]].concat());
    assert_eq!(both.error(), ("invalid_input".into(), 2));
    let done = acz(&world, &[&base[..], &["--input", "in.json"]].concat()).data();
    assert_eq!(done["backup"]["id"], number.as_str());
}

#[test]
fn an_export_goes_to_a_new_folder_and_is_answered_again() {
    let world = World::new();
    let base = ["export", "--to", "out", "--as", USER, "--op", OP];
    let done = acz(&world, &base).data();
    let folder = world.path().join("out");
    let lines = fs::read(folder.join("acz.jsonl")).unwrap();
    assert_eq!(done["bytes"].as_u64(), Some(lines.len() as u64));
    assert_eq!(done["sha256"].as_str().map(str::len), Some(64));
    assert!(done["objects"].as_u64() > Some(0));
    assert_eq!(acz(&world, &base).data(), done);

    let again = acz(&world, &["export", "--to", "out", "--as", USER]);
    assert_eq!(again.error(), ("invalid_input".into(), 2));
    assert_eq!(lacks(&again), ["to"]);
    let inside = world.root.path().join("out").to_string_lossy().into_owned();
    let inside = acz(&world, &["export", "--to", &inside, "--as", USER]);
    assert_eq!(inside.error(), ("invalid_input".into(), 2));
}

/// どれも利用者だけ。`--dry-run` は、戻すときだけ。サーバーがないのに、ほかが鍵を持っていれば、断る
#[test]
fn who_may_ask_and_when() {
    let world = World::new();
    let number = create(&world, &[])["id"].as_str().unwrap().to_owned();
    let all: [&[&str]; 5] = [
        &["backup", "create", "--as", USER],
        &["backup", "list"],
        &["backup", "verify", &number],
        &["backup", "restore", &number, "--as", USER],
        &["export", "--to", "out", "--as", USER],
    ];
    for args in all {
        let args = [args, &["--json"]].concat();
        for env in [("ACZ_TOKEN", "x"), ("ACZ_FOR", "ai:claude")] {
            let got = run(&world, &[env], &args);
            assert_eq!(got.error(), ("needs_person".into(), 1), "{args:?} {env:?}");
        }
    }
    // 読む相手を狭めても、できることは増えない。人の環境でなければ、引数を見る前に断る
    let mut narrowed: Vec<Vec<&str>> = all.iter().map(|args| args.to_vec()).collect();
    narrowed.push(vec!["redact", "--match", "-", "--as", USER]);
    for args in narrowed {
        let args = [&args[..], &["--for", "ai", "--json"]].concat();
        let got = run(&world, &[("ACZ_FOR", "ai:claude")], &args);
        assert_eq!(got.error(), ("needs_person".into(), 1), "{args:?}");
    }
    for args in [&["open", "--print"][..], &["setup"]] {
        for env in [
            ("ACZ_TOKEN", "x"),
            ("ACZ_FOR", "ai:claude"),
            ("ACZ_FOR", "ai"),
        ] {
            let got = run(&world, &[env], args);
            assert!(
                got.err.starts_with("needs_person"),
                "{args:?} {env:?} {}",
                got.err
            );
            assert!(got.out.is_empty(), "{}", got.out);
        }
    }
    assert!(!world.path().join("out").exists());
    for args in [all[0], all[1], all[4]] {
        let got = acz(&world, &[args, &["--dry-run"]].concat());
        assert_eq!(got.error(), ("unsupported".into(), 2), "{args:?}");
    }
    // 操作IDは、試すだけのときも、省いたときも告げて、返事に入れる。渡されていれば、断るときも同じ
    let told = |got: &Said| {
        let op = got.json()["op"].as_str().map(str::to_owned);
        let lines = op.iter().map(|op| format!("op: {op}\n"));
        assert_eq!(got.err, lines.collect::<String>(), "{}", got.out);
        op
    };
    let tried = [all[3], &["--dry-run"]].concat();
    let made = told(&acz(&world, &tried)).expect("番号を作る");
    assert_ne!(told(&acz(&world, &tried)), Some(made));
    let given = [&tried[..], &["--op", BACK]].concat();
    assert_eq!(told(&acz(&world, &given)).as_deref(), Some(BACK));
    for (args, op) in [(&tried, None), (&given, Some(BACK))] {
        let args = [&args[..], &["--json"]].concat();
        let got = run(&world, &[("ACZ_FOR", "ai:claude")], &args);
        assert_eq!(got.error(), ("needs_person".into(), 1));
        assert_eq!(told(&got).as_deref(), op);
    }
    // 足りない項目は、名前を挙げる
    let short: [(&[&str], &str); 7] = [
        (&["backup", "create"], "as"),
        (&["backup", "restore", &number], "as"),
        (&["export", "--to", "out"], "as"),
        (&["export", "--as", USER], "to"),
        (&["backup", "verify"], "backup"),
        (&["backup", "restore", "--as", USER], "backup"),
        (&["backup", "restore"], "backup"),
    ];
    for (args, field) in short {
        let got = acz(&world, args);
        assert_eq!(got.error(), ("invalid_input".into(), 2), "{args:?}");
        assert_eq!(lacks(&got), [field], "{args:?}");
    }

    let held = Writer::open(&world.root, SystemSource).unwrap();
    for args in [all[0], all[2], all[3], all[4]] {
        let got = acz(&world, args);
        assert_eq!(got.error(), ("busy".into(), 3), "{args:?} {}", got.out);
    }
    let told = acz(&world, all[3]).json()["error"]["message"].clone();
    assert!(told.as_str().unwrap().contains("Ctrl+C"), "{told}");
    acz(&world, all[1]).data();
    drop(held);
}

/// 約束の例 `changes.after-restore`。控えを取り、会話が進み、控えの後のTurnの文章を消してから戻して、本物の `acz` に
/// 変化を読ませる。例が約束の写しに入るまでは、`drafts/` の写しと比べる。
///
/// 世代と消した時刻は実行ごとに変わる。位置の番号は、この試験で再現する履歴と例の差を明示して比べる
#[test]
fn the_example_of_changes_after_a_restore_is_answered_as_written() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let name = "acz-io/examples/changes.after-restore.json";
    let copied = here.join("../../contracts").join(name);
    let draft = here.join("tests/drafts/changes.after-restore.json");
    let path = if copied.exists() { copied } else { draft };
    let example: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();

    let world = World::before_backup();
    let number = create(&world, &[])["id"].as_str().unwrap().to_owned();
    world.later();
    // LEADのTurn 7の入力にある、鍵の形の文
    let erase = ["redact", "--match", "-", "--as", USER, "--op", OP, "--json"];
    let erased = piped(&world, &erase, "made-up").data();
    assert_eq!(erased["erased"], true, "{erased}");
    let restore = ["backup", "restore", &number, "--as", USER, "--op", BACK];
    let restored = acz(&world, &restore).data();
    let (generation, _) = restored["position"]
        .as_str()
        .unwrap()
        .split_once(':')
        .unwrap();

    let after = format!("{generation}:0");
    let argv = example["argv"].as_array().unwrap()[1..].iter();
    let argv: Vec<_> = argv.map(|one| one.as_str().unwrap()).collect();
    let asked = argv.iter().position(|one| *one == "--after").unwrap() + 1;
    let mut argv = argv;
    argv[asked] = &after;
    let env = example["env"].as_object().unwrap().iter();
    let env: Vec<_> = env
        .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
        .collect();
    let said = run(&world, &env, &argv);
    let mut got = said.json();
    let mut wanted = example["stdout"].clone();

    let position = got["data"]["position"].as_str().unwrap();
    // この履歴では復元の位置が59で、復元後に2件の通知が続く。例の末尾は62。
    assert_eq!(position, format!("{generation}:61"), "{got:#}");
    let expected = wanted["data"]["position"].as_str().unwrap();
    let (example_generation, sequence) = expected.split_once(':').unwrap();
    assert_eq!(
        example["argv"][asked + 1],
        format!("{example_generation}:0")
    );
    assert!(matches!(sequence, "61" | "62"), "{expected}");
    wanted["data"]["position"] = got["data"]["position"].clone();
    // 消した時刻は、流した時になる
    let at = got["data"]["items"][0]["at"].take();
    assert!(at.as_str().is_some_and(|at| at.ends_with('Z')), "{at}");
    wanted["data"]["items"][0]["at"] = Value::Null;
    assert_eq!(got, wanted, "{got:#}");
    assert_eq!(said.code.map(i64::from), example["exit"].as_i64());
}
