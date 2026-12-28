//! 本物の `wmh` と `kbp` をつなぐ試験の土台。場所は `ACZ_TEST_WMH` と `ACZ_TEST_KBP` で渡す。データも設定も、一時フォルダに置く。

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use acz_fake_provider::harness::Script;
use acz_os_platform::configure_background;
use acz_store::Programs;
use serde_json::{Value, json};

use super::live::*;

pub struct Real {
    pub house: House,
    pub programs: Programs,
}

fn program(name: &str) -> PathBuf {
    let place =
        std::env::var_os(name).unwrap_or_else(|| panic!("{name} に実行ファイルの場所を渡す"));
    let place = PathBuf::from(place);
    assert!(place.is_file(), "{} がない", place.display());
    place
}

impl Real {
    pub fn new() -> Self {
        Self::on(
            House::new(Kind::Claude, &Script::new()),
            Some(program("ACZ_TEST_WMH")),
            program("ACZ_TEST_KBP"),
        )
    }

    /// 何もないPCの形。ACZのデータも、まだない。
    pub fn empty() -> Self {
        let house = House::empty(Kind::Claude, &Script::new(), "");
        Self::on(
            house,
            Some(program("ACZ_TEST_WMH")),
            program("ACZ_TEST_KBP"),
        )
    }

    /// WMHを使わない利用者の形。
    pub fn kbp_alone() -> Self {
        Self::on(
            House::new(Kind::Claude, &Script::new()),
            None,
            program("ACZ_TEST_KBP"),
        )
    }

    fn on(mut house: House, wmh: Option<PathBuf>, kbp: PathBuf) -> Self {
        let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
        let line = |name: &str, path: &PathBuf| format!("{name} = '{}'\n", path.display());
        let wmh_line = wmh.as_ref().map(|path| line("wmh", path));
        let set = format!(
            "[programs]\n{}{}",
            wmh_line.unwrap_or_default(),
            line("kbp", &kbp)
        );
        let rest = rest.replace("[programs]\n", &set);
        // 混んだPCでも、準備の間に読み終えられるように。速さは、別に測る
        let rest = rest.replace("[intervals]\n", "[intervals]\nprepare_wait_seconds = 30\n");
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
        let kbp = Some(kbp);
        let programs = Programs {
            wmh,
            kbp,
            ..Programs::default()
        };
        Self { house, programs }
    }

    /// 端末から呼ぶ。
    pub fn run(&self, product: &str, args: &[&str], input: Value) -> Value {
        match input.is_null() {
            true => self.run_with(product, args, "null"),
            false => self.run_with(
                product,
                &[args, &["--input", "-"]].concat(),
                &input.to_string(),
            ),
        }
    }

    /// 標準入力に、文字列をそのまま渡す。
    pub fn run_with(&self, product: &str, args: &[&str], text: &str) -> Value {
        let program = match product {
            "wmh" => &self.programs.wmh,
            _ => &self.programs.kbp,
        };
        let mut command = Command::new(program.as_ref().unwrap());
        command.args(args).args(["--space", "main", "--json"]);
        for ours in ["WMH", "KBP", "ACZ"] {
            for name in ["ACTOR", "FOR", "AI", "SOURCE"] {
                command.env_remove(format!("{ours}_{name}"));
            }
            command.env(format!("{ours}_DATA"), self.house.root.path());
            command.env(format!("{ours}_CONFIG"), self.house.at("conf"));
        }
        // `kbp` は、`PATH` の `wmh` に尋ねる
        let beside = self.programs.wmh.as_ref().or(program.as_ref());
        let folder = beside.unwrap().parent().unwrap();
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

    pub fn init_wmh(&self) -> String {
        let data = self.house.root.path().to_string_lossy().into_owned();
        let made = self.run(
            "wmh",
            &["init", "--data", &data],
            json!({ "admin_name": "架空の利用者" }),
        );
        made["admin"].as_str().unwrap().into()
    }

    pub fn made(&self, product: &str, args: &[&str], input: Value) -> String {
        let made = self.run(product, args, input);
        made["items"][0]["ref"].as_str().unwrap().into()
    }

    pub fn actors(&self) -> Vec<Value> {
        let all = self.run("wmh", &["actor", "list"], Value::Null);
        all["items"].as_array().unwrap().clone()
    }

    /// 画面が対象を見たときの、相手の位置
    pub fn position(&self, reference: &str) -> Value {
        let told = self.house.get(&format!("/api/v1/outside?ref={reference}"));
        assert!(told["position"].is_string(), "{told}");
        told["position"].clone()
    }

    #[track_caller]
    pub fn post(&self, path: &str, mut body: Value) -> Value {
        body["operation"] = json!(new_operation());
        let told = self.house.change("POST", path, &body);
        assert_eq!(told.status, 200, "{path} {told:?}");
        told.body
    }
}
