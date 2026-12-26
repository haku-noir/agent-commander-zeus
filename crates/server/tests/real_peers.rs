//! 本物の `wmh` と `kbp` をつないで動かす。どちらもデータも設定も、一時フォルダに置く。
//!
//! 場所を渡したときだけ動く：
//! `ACZ_TEST_WMH=<wmh> ACZ_TEST_KBP=<kbp> cargo test -p acz-server --test real_peers -- --ignored`

mod common;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_os_platform::{configure_background, end_children_with_me};
use acz_server::desk::actors::{Answer, Registry};
use acz_server::desk::peers::{Peers, Product, Setup, Version};
use acz_store::{Programs, Registration, Ulid};
use serde_json::{Value, json};

use common::live::*;

const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

struct Real {
    house: House,
    programs: Programs,
}

fn program(name: &str) -> PathBuf {
    let place =
        std::env::var_os(name).unwrap_or_else(|| panic!("{name} に実行ファイルの場所を渡す"));
    let place = PathBuf::from(place);
    assert!(place.is_file(), "{} がない", place.display());
    place
}

impl Real {
    fn new() -> Self {
        let (wmh, kbp) = (program("ACZ_TEST_WMH"), program("ACZ_TEST_KBP"));
        let mut house = House::new(Kind::Claude, &Script::new());
        let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
        let set = format!(
            "[programs]\nwmh = '{}'\nkbp = '{}'\n",
            wmh.display(),
            kbp.display()
        );
        let rest = rest.replace("[programs]\n", &set);
        std::fs::write(house.at("conf/rest.toml"), rest).unwrap();
        // 渡し忘れがあっても、利用者のデータには届かない
        for name in [
            "LOCALAPPDATA",
            "APPDATA",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
        ] {
            let place = house.at("elsewhere").join(name);
            std::fs::create_dir_all(&place).unwrap();
            house
                .env
                .push((name.into(), place.to_string_lossy().into_owned()));
        }
        let (wmh, kbp) = (Some(wmh), Some(kbp));
        let programs = Programs {
            wmh,
            kbp,
            ..Programs::default()
        };
        Self { house, programs }
    }

    /// 端末から呼ぶ。
    fn run(&self, product: &str, args: &[&str], input: Value) -> Value {
        let program = match product {
            "wmh" => &self.programs.wmh,
            _ => &self.programs.kbp,
        };
        let mut command = Command::new(program.as_ref().unwrap());
        command.args(args).args(["--space", "main", "--json"]);
        if !input.is_null() {
            command.args(["--input", "-"]);
        }
        for ours in ["WMH", "KBP", "ACZ"] {
            for name in ["ACTOR", "FOR", "AI", "SOURCE"] {
                command.env_remove(format!("{ours}_{name}"));
            }
            command.env(format!("{ours}_DATA"), self.house.root.path());
            command.env(format!("{ours}_CONFIG"), self.house.at("conf"));
        }
        let folder = self.programs.wmh.as_ref().unwrap().parent().unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            [folder.into()]
                .into_iter()
                .chain(std::env::split_paths(&path)),
        );
        command
            .envs(self.house.env.iter().map(|(n, v)| (n, v)))
            .env("PATH", path.unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_background(&mut command);
        let mut child = command.spawn().unwrap();
        let text = input.to_string();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(said["ok"], true, "{product} {args:?} {said}");
        said["data"].clone()
    }

    fn init_wmh(&self) -> String {
        let data = self.house.root.path().to_string_lossy().into_owned();
        let made = self.run(
            "wmh",
            &["init", "--data", &data],
            json!({ "admin_name": "架空の利用者" }),
        );
        made["admin"].as_str().unwrap().into()
    }

    fn made(&self, product: &str, args: &[&str], input: Value) -> String {
        let made = self.run(product, args, input);
        made["items"][0]["ref"].as_str().unwrap().into()
    }

    fn actors(&self) -> Vec<Value> {
        let all = self.run("wmh", &["actor", "list"], Value::Null);
        all["items"].as_array().unwrap().clone()
    }

    #[track_caller]
    fn post(&self, path: &str, mut body: Value) -> Value {
        body["operation"] = json!(new_operation());
        let told = self.house.change("POST", path, &body);
        assert_eq!(told.status, 200, "{path} {told:?}");
        told.body
    }
}

/// 版の答えと、担当の登録。同じ操作IDの送り直しでは、一人だけ増える
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_real_wmh_registers_one_actor_for_one_operation() {
    let real = Real::new();
    let admin = real.init_wmh();
    let setup = Setup {
        data: real.house.root.clone(),
        config: real.house.at("conf"),
        programs: real.programs.clone(),
        path: std::env::var_os("PATH").unwrap(),
        limit: Duration::from_secs(10),
    };
    end_children_with_me().unwrap();
    let peers = Peers::start(setup, &Product::ALL).unwrap();
    for product in Product::ALL {
        let state = peers.state(product);
        assert!(matches!(state.version, Version::Fits(_)), "{state:?}");
    }
    let mut ask = Registration {
        op: new_operation().parse().unwrap(),
        name: "担当1".into(),
        by: admin,
    };
    let before = real.actors().len();
    let began = Instant::now();
    let first = peers.add(&ask);
    eprintln!("登録にかかった時間：{:?}", began.elapsed());
    assert!(matches!(first, Answer::Made(_)), "{first:?}");
    assert_eq!(peers.add(&ask), first);
    assert_eq!(real.actors().len(), before + 1);
    ask.name = "別の名前".into();
    let other = peers.add(&ask);
    assert!(matches!(other, Answer::Refused { code, .. } if code == "op_mismatch"));
    (ask.op, ask.by) = (
        Ulid::from_number(5),
        format!("wmh:actor/{}", Ulid::from_number(6)),
    );
    let nobody = peers.add(&ask);
    assert!(matches!(nobody, Answer::Refused { code, .. } if code == "not_found"));
}

/// つないでから、担当のある会話を作り、エージェントが本物の `wmh` と `kbp` で制限のあるものを読む。読んだ値が、Turnに
/// 残る
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn what_an_agent_reads_with_the_real_products_tightens_its_turn() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let live = house.start();
    let people = house.get("/api/v1/products/wmh/people");
    assert_eq!(people["people"][0]["ref"], admin.as_str());
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let index = json!({ "name": "索引作り", "kind": "automation" });
    let index = real.made("wmh", &["actor", "add", "--as", &admin], index);
    let data = house.root.path().to_string_lossy().into_owned();
    real.run(
        "kbp",
        &["init", "--data", &data],
        json!({ "admin": admin, "automation": index }),
    );
    real.post("/api/v1/products/kbp/link", json!({}));

    let no_codex: Value = serde_json::from_str(NO_CODEX).unwrap();
    let task = json!({ "title": "架空の仕事", "purpose": "並べる", "conditions": ["並ぶ"], "ai": no_codex });
    let task = real.made("wmh", &["task", "add", "--as", &admin], task);
    let task = task.split('@').next().unwrap();
    let entry =
        json!({ "body": "架空の気づき", "ai": { "all": "allow", "except": { "agy": "deny" } } });
    let entry = real.made("kbp", &["capture", "--as", &admin], entry);

    let run = |argv: &[&str]| json!({ "do": "run", "argv": argv });
    let wait = |file: &str| json!({ "do": "wait", "file": file });
    let script = Kind::Claude.begin(Script::new());
    let script = script
        .with(run(&["wmh", "show", task, "--json"]))
        .with(wait("1.go"));
    let script = script.with(run(&["kbp", "show", &entry, "--json"]));
    house.set_script(&script.then("complete"));

    let new = json!({ "workspace": house.one("SELECT id FROM workspaces"), "actor": "new",
        "actor_name": "担当1", "provider": "claude" });
    let made = real.post("/api/v1/threads", new);
    let thread = made["items"][0]["ref"].as_str().unwrap();
    let thread = thread.rsplit('/').next().unwrap();
    let actor = format!("SELECT actor FROM thread_actors WHERE thread_id = '{thread}'");
    let end = Instant::now() + LIMIT;
    while house.one(&format!("SELECT count(*) FROM ({actor})")) == "0" {
        assert!(Instant::now() < end, "{}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }
    let actor = house.one(&actor);
    let found: Vec<_> = real.actors();
    let found = found
        .iter()
        .find(|one| one["ref"] == actor.as_str())
        .unwrap();
    assert_eq!(
        (&found["title"], &found["actor_kind"]),
        (&json!("担当1"), &json!("agent"))
    );

    let words = json!({ "text": "読んで" });
    real.post(&format!("/api/v1/threads/{thread}/inputs"), words);
    let value = format!("SELECT ai FROM turns WHERE thread_id = '{thread}'");
    house.until(&value, NO_CODEX);
    house.go("1.go");
    let state = format!("SELECT state FROM turns WHERE thread_id = '{thread}'");
    house.until(&state, "completed");
    for one in house.records.of("command") {
        assert_eq!(one["code"], 0, "{one}");
        assert!(one["stdout"].as_str().unwrap().contains("架空の"), "{one}");
    }
    let both = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
    assert_eq!(house.one(&value), both);
    let opened = "SELECT group_concat(ref) FROM (SELECT * FROM given_items WHERE how = 'opened' ORDER BY position)";
    let opened = house.one(opened);
    assert!(opened.contains(task) && opened.contains(&entry), "{opened}");
    drop(live);
    // 渡し忘れて、決まった場所に作ったものがない
    for (name, place) in &house.env {
        assert_eq!(std::fs::read_dir(place).unwrap().count(), 0, "{name}");
    }
}
