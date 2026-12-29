//! 本物のサーバーの実行ファイルを、一時フォルダのデータと、偽のCLIで動かす。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use acz_fake_provider::harness::LIMIT;
use acz_fake_provider::harness::{Folder, Records, Script};
use acz_fake_provider::{SCRIPT_FILE, binary, binary_of};
use acz_os_platform::{configure_background, is_process_alive};
use acz_rules::{Op, ResolveTarget, ThreadId, TurnNo};
use acz_server::desk::keys::{digest, new_key};
use acz_store::{
    DataRoot, NewProfile, NewThread, NewWorkspace, ProfileContent, SystemSource, Ulid, With, Writer,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use super::{made, operation};

const SERVER: &str = env!("CARGO_BIN_EXE_acz-server");
/// OSの決まった場所を決める環境変数。本物の `cosmos` と `cosmos.toml` は、この下にある。
const PLACES: [&str; 6] = [
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "HOME",
    "USERPROFILE",
];
/// 一時のホームに初めから置く `.gitconfig`。偽の `ssh` を置き忘れた試験が、本物の `ssh` でPCの外へ尋ねに行かないように、
/// 必ず失敗するコマンドを指す。偽物を使う試験は、書き換える。
const NO_SSH: &str = "[core]\n\tsshCommand = false\n";
/// 必ず利用者に尋ねるコマンド。
pub const ASKED: &str = "npm publish";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Claude,
    Codex,
    Agy,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    /// 入力を受け取り、受領を返す。agyには、受領の知らせがない。
    pub fn begin(self, script: Script) -> Script {
        match self {
            Self::Agy => script.then("await_input"),
            _ => script.then("await_input").then("ack"),
        }
    }
}

/// 3つを同時に進める。
pub fn each(test: impl Fn(Kind) + Sync) {
    std::thread::scope(|all| {
        for kind in [Kind::Claude, Kind::Codex, Kind::Agy] {
            let test = &test;
            all.spawn(move || test(kind));
        }
    });
}

pub fn text(words: &str) -> Value {
    json!({ "do": "say", "text": words })
}

/// `n` 回目に開いた会話から先。
pub fn launch(n: u32) -> Value {
    json!({ "do": "launch", "n": n })
}

/// 会話が一つあるデータと、gitの作業フォルダ。
pub struct House {
    dir: Folder,
    pub root: DataRoot,
    pub who: ThreadId,
    pub key: String,
    pub records: Records,
    /// 画面のファイルのフォルダ
    pub web: Option<PathBuf>,
    /// サーバーに渡す、ほかの環境変数
    pub env: Vec<(String, String)>,
    kind: Kind,
    port: AtomicU32,
    /// Tailscaleの口の番号。設定の `REMOTE_PORT` に入れる
    remote: AtomicU32,
    starts: AtomicU32,
    said: std::sync::Mutex<Vec<String>>,
}

pub struct Live {
    child: Child,
    out: PathBuf,
}

/// サーバーの答え。
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub status: u16,
    pub body: Value,
}

/// 操作ID。試験ごとに違えばよい。
pub fn new_operation() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let count = u128::from(NEXT.fetch_add(1, Ordering::Relaxed));
    Ulid::from_number(now.as_millis() << 80 | count).to_string()
}

/// 空いている番号を2つ（ふだんの口と、Tailscaleの口）。
/// 2つとも開いてから番号を読むので、同じ番号にならない。
fn free_ports() -> (u32, u32) {
    let taken = [(); 2].map(|()| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [port, remote] = taken.map(|one| one.local_addr().unwrap().port().into());
    (port, remote)
}

pub fn git(at: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(at)
        .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
        .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("no-such-file"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    assert!(out.status.success(), "git {args:?}: {said}");
    said
}

impl House {
    pub fn new(kind: Kind, script: &Script) -> Self {
        Self::with(kind, script, "")
    }

    /// `settings` は、`[process]` に足す行。
    pub fn with(kind: Kind, script: &Script, settings: &str) -> Self {
        let mut house = Self::empty(kind, script, settings);
        let mut writer = Writer::create(&house.root, SystemSource).unwrap();
        let place = NewWorkspace {
            name: "仕事".into(),
            path: house.at("work").to_string_lossy().into_owned(),
            git: None,
        };
        // 中身のないProfile。初めの指示も入らない
        let profile = NewProfile {
            name: "試験".into(),
            content: ProfileContent::default(),
        };
        let talk = NewThread {
            title: None,
            workspace: made(writer.add_workspace(&operation(1), &place).unwrap()),
            profile: Some(made(writer.add_profile(&operation(3), &profile).unwrap())),
            provider: Some(kind.name().into()),
            model: None,
            effort: None,
        };
        let who = made(writer.add_thread(&operation(2), &talk).unwrap());
        let key = new_key().unwrap();
        writer.add_browser("試験の画面", &digest(&key)).unwrap();
        (house.who, house.key) = (ThreadId(who.number()), key);
        house
    }

    /// まだデータのない所。
    pub fn empty(kind: Kind, script: &Script, settings: &str) -> Self {
        // サーバーは、`git-remote-acz` を隣から見つける
        acz();

        let dir = Folder::new();
        let at = |name: &str| dir.path().join(name);
        for name in ["conf", "home", "work", "dst.git", "bin"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        git(&at("dst.git"), &["init", "-q", "--bare", "-b", "main"]);
        git(&at("work"), &["init", "-q", "-b", "main"]);
        std::fs::write(at("home/.gitconfig"), NO_SSH).unwrap();
        std::fs::write(at("work/a.txt"), "一つ目").unwrap();
        git(&at("work"), &["add", "-A"]);
        git(&at("work"), &["commit", "-q", "-m", "x"]);
        std::fs::write(at("work").join(SCRIPT_FILE), script.to_string()).unwrap();
        // サーバーは、起動のたびに、ない道具をOSに問い合わせて探す。遅いので、あるように見せる
        let tool = |name: &str| format!("bin/{name}{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(at(&tool("rg")), "").unwrap();

        let root = DataRoot::new(at("cosmos")).unwrap();
        // 初めの値のほか、試験を待たせるものだけを短くする
        let programs = [
            ("claude", "fake-claude"),
            ("codex", "fake-codex"),
            ("agy", "fake-acp"),
        ];
        let programs = programs.map(|(name, file)| format!("{name} = '{}'\n", binary(file)));
        let text = format!(
            "[programs]\n{}[intervals]\nrescan_seconds = 0.2\n[push]\nask_remote_seconds = 60\n\
             wait_scan_seconds = 60\n[process]\nsave_output_seconds = 0.05\nkeep_after_answer_seconds = 1\n{settings}",
            programs.concat()
        );
        std::fs::write(at("conf/rest.toml"), text).unwrap();
        // 台本の場所に `.records` を付けたものが、記録の場所になる
        let records = Records::new(at(&format!("work/{SCRIPT_FILE}.records")));
        let (port, remote) = free_ports();
        Self {
            root,
            who: ThreadId(0),
            key: String::new(),
            records,
            web: None,
            env: vec![],
            kind,
            port: AtomicU32::new(port),
            remote: AtomicU32::new(remote),
            starts: AtomicU32::new(0),
            said: std::sync::Mutex::default(),
            dir,
        }
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// OSの決まった場所を、一時フォルダの中にする。指定を忘れた試験が、利用者の本物を読み書きしないように。
    fn keep_away(&self, command: &mut Command) {
        for name in PLACES {
            let home = self.at("home");
            // gitなどは、どちらかをホームとして読む。試験の置いた `.gitconfig` が、どちらでも効くようにする
            let place = match name {
                "HOME" | "USERPROFILE" => home,
                _ => home.join(name),
            };
            command.env(name, place);
        }
        // どちらも、ホームの `.gitconfig` より強い
        command
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("GIT_CONFIG_GLOBAL");
    }

    /// サーバーの下で動く `git` が、ホームの設定から読む値。
    pub fn git_setting(&self, name: &str) -> String {
        let mut command = Command::new("git");
        command
            .current_dir(self.at("work"))
            .args(["config", "--global", "--get", name])
            .stdin(Stdio::null());
        self.keep_away(&mut command);
        self.kept_away(&command);
        configure_background(&mut command);
        let out = command.output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// 差し替わっていなければ、始めない。`keep_away` の後で、試験が足した環境変数も含めて見る。
    #[track_caller]
    fn kept_away(&self, command: &Command) {
        for name in PLACES {
            let mut set = command.get_envs();
            let inside = set.any(|(set, value)| {
                set.eq_ignore_ascii_case(name)
                    && value.is_some_and(|value| Path::new(value).starts_with(self.dir.path()))
            });
            assert!(inside, "{name} が、試験の一時フォルダの外を指している");
        }
    }

    pub fn port(&self) -> u32 {
        self.port.load(Ordering::Relaxed)
    }

    pub fn remote_port(&self) -> u32 {
        self.remote.load(Ordering::Relaxed)
    }

    /// 台本を置き直す。次にCLIを開くときから使う。
    pub fn set_script(&self, script: &Script) {
        std::fs::write(self.at("work").join(SCRIPT_FILE), script.to_string()).unwrap();
    }

    pub fn use_port(&self, port: u32) {
        self.port.store(port, Ordering::Relaxed);
    }

    /// 偽のCLIの台本が待っているファイルを置く。作業フォルダから探す。
    pub fn go(&self, name: &str) {
        std::fs::write(self.at("work").join(name), "").unwrap();
    }

    /// 今の口の番号で、`conf/acz.toml` を書く。
    pub fn configure(&self) {
        let rest = std::fs::read_to_string(self.at("conf/rest.toml")).unwrap();
        let rest = rest.replace("REMOTE_PORT", &self.remote_port().to_string());
        let text = format!("port = {}\n{rest}", self.port());
        std::fs::write(self.at("conf/acz.toml"), text).unwrap();
    }

    /// 起動する。まだ待たない。
    pub fn spawn(&self) -> Live {
        self.configure();
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let data = text(self.root.path());
        let web = self.web.as_deref().map(text);
        let mut args = vec!["--data", &data];
        args.extend(web.iter().flat_map(|web| ["--web", web]));
        let env = self.env.iter();
        let env: Vec<_> = env.map(|(n, v)| (n.as_str(), v.as_str())).collect();
        self.spawn_with(&args, &env)
    }

    pub fn spawn_with(&self, args: &[&str], env: &[(&str, &str)]) -> Live {
        let count = self.starts.fetch_add(1, Ordering::Relaxed);
        let out = self.at(&format!("server-{count}.txt"));
        let file = std::fs::File::create(&out).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::split_paths(&path).chain([self.at("bin")]);
        let mut command = Command::new(SERVER);
        command
            // 動かす道具が、作業フォルダに何かを置いても、リポジトリに残さない
            .current_dir(self.at("home"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .args(args)
            .env("ACZ_CONFIG", self.at("conf"))
            .env_remove("ACZ_DATA")
            .env("SOME_SECRET_TOKEN", "a-value-the-agent-must-not-see")
            // 混んだPCでも、利用上限の自動の切替が、時間切れで見送られないように
            .env("ACZ_TEST_UNASKED_SECONDS", "120")
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file);
        self.keep_away(&mut command);
        command.envs(env.iter().copied());
        self.kept_away(&command);
        // 自分だけの端末を持たせる。止める求めが、試験に届かないように
        configure_background(&mut command);
        let child = command.spawn().unwrap();
        Live { child, out }
    }

    /// 起動し、受け付けを始めるまで待つ。
    #[track_caller]
    pub fn start(&self) -> Live {
        self.started("待ち受け: ", || self.spawn())
    }

    /// `ready` が出るまで待つ。口の番号が取られていれば、番号を替えて、もう一度始める。
    #[track_caller]
    pub fn started(&self, ready: &str, spawn: impl Fn() -> Live) -> Live {
        for _ in 0..5 {
            let mut live = spawn();
            let end = Instant::now() + LIMIT;
            loop {
                let said = live.said();
                if said.contains(ready) {
                    return live;
                }
                if live.child.try_wait().unwrap().is_some() {
                    // 空いていた番号を、ほかのプログラムが先に取った
                    if live.said().contains("待ち受けられない") {
                        let (port, remote) = free_ports();
                        self.use_port(port);
                        self.remote.store(remote, Ordering::Relaxed);
                        break;
                    }
                    panic!("始まらない: {}", live.said());
                }
                assert!(Instant::now() < end, "始まらない: {said}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        panic!("空いている番号がない");
    }

    pub fn post(&self, key: Option<&str>, path: &str, body: &Value) -> Option<Told> {
        self.call("POST", &[("Authorization", &bearer(key))], path, Some(body))
    }

    /// 覚えたブラウザから読む。
    #[track_caller]
    pub fn get(&self, path: &str) -> Value {
        let told = self.call(
            "GET",
            &[("Authorization", &bearer(Some(&self.key)))],
            path,
            None,
        );
        let told = self.answered(told);
        assert_eq!(told.status, 200, "{path} {told:?}");
        told.body
    }

    /// 覚えたブラウザから変える。
    #[track_caller]
    pub fn change(&self, method: &str, path: &str, body: &Value) -> Told {
        let key = bearer(Some(&self.key));
        let told = self.call(method, &[("Authorization", &key)], path, Some(body));
        self.answered(told)
    }

    /// 答えがなければ、サーバーの側の様子を見せる。
    #[track_caller]
    fn answered(&self, told: Option<Told>) -> Told {
        told.unwrap_or_else(|| panic!("返事がない\n{}", self.picture()))
    }

    /// 答えがなければ `None`。値が空の見出しは付けない。
    pub fn call(
        &self,
        method: &str,
        headers: &[(&str, &str)],
        path: &str,
        body: Option<&Value>,
    ) -> Option<Told> {
        call_at(self.port(), method, headers, path, body)
    }

    /// 端末で `acz` を動かす。終了コードと、標準出力、標準エラー。
    pub fn acz(&self, args: &[&str], env: &[(&str, &str)]) -> (Option<i32>, String, String) {
        self.acz_with(args, env, "")
    }

    /// 標準入力に `input` を渡して動かす。
    pub fn acz_with(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        input: &str,
    ) -> (Option<i32>, String, String) {
        let mut command = Command::new(acz());
        command
            .args(args)
            .env("ACZ_CONFIG", self.at("conf"))
            .env("ACZ_DATA", self.root.path())
            .env_remove("ACZ_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.keep_away(&mut command);
        command.envs(env.iter().copied());
        self.kept_away(&command);
        configure_background(&mut command);
        let mut child = command.spawn().unwrap();
        // 読まずに終わることもある
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        (out.status.code(), text(out.stdout), text(out.stderr))
    }

    pub fn thread(&self, what: &str) -> String {
        let id = Ulid::from_number(self.who.0);
        let path = format!("/api/v1/threads/{id}/{what}");
        path.trim_end_matches('/').into()
    }

    /// 画面から入力する。返事があったものだけを、受け付けられたと数える。
    #[track_caller]
    pub fn say(&self, words: &str) {
        let body = json!({ "operation": new_operation(), "text": words });
        let told = self.post(Some(&self.key), &self.thread("inputs"), &body);
        let told = self.answered(told);
        assert_eq!(told.status, 200, "{told:?}");
        self.said.lock().unwrap().push(words.into());
    }

    #[track_caller]
    pub fn stop_talk(&self) {
        let body = json!({ "operation": new_operation() });
        let told = self.post(Some(&self.key), &self.thread("stop"), &body);
        assert_eq!(self.answered(told).status, 200);
    }

    /// サーバーが止まっている間に、入力を保存しておく。
    pub fn say_offline(&self, words: &str) {
        let content = acz_store::Content {
            body: Some(words.into()),
            ..Default::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let mut writer = Writer::open(&self.root, SystemSource).unwrap();
        let arrive = |new: &mut acz_store::Fresh<'_, '_>| Op::Arrive {
            input: new.input(acz_rules::Source::User),
            duplicate: false,
        };
        writer.turn(self.who, arrive, &with).unwrap();
        self.said.lock().unwrap().push(words.into());
    }

    /// サーバーが止まっている間に、不明のTurnを「届いたもの」とする。決めた数を返す。
    pub fn settle_unknown(&self) -> usize {
        self.decide_unknown(false)
    }

    /// サーバーが止まっている間に、不明のTurnを、もう一度送るか、「届いたもの」とする。決めた数を返す。
    pub fn decide_unknown(&self, resend: bool) -> usize {
        let numbers = "SELECT group_concat(number) FROM turns WHERE state = 'unknown'";
        let numbers = self.one(numbers);
        let numbers: Vec<u64> = numbers.split(',').filter_map(|n| n.parse().ok()).collect();
        let mut writer = Writer::open(&self.root, SystemSource).unwrap();
        for no in &numbers {
            let resolve = Op::Resolve {
                target: ResolveTarget::Turn(TurnNo(*no)),
                resend,
            };
            let none = With::default();
            writer.turn(self.who, |_| resolve, &none).unwrap();
        }
        numbers.len()
    }

    pub fn db(&self, flags: OpenFlags) -> Connection {
        let path = self.root.sky().join("acz.sqlite3");
        let conn = Connection::open_with_flags(path, flags).unwrap();
        conn.busy_timeout(LIMIT).unwrap();
        conn
    }

    pub fn sql(&self, sql: &str) {
        let conn = self.db(OpenFlags::SQLITE_OPEN_READ_WRITE);
        conn.execute_batch(sql).unwrap();
    }

    /// 一つの値を、文字で読む。
    pub fn one(&self, sql: &str) -> String {
        value(&self.db(OpenFlags::SQLITE_OPEN_READ_ONLY), sql)
    }

    #[track_caller]
    pub fn until(&self, sql: &str, want: &str) {
        let end = Instant::now() + LIMIT;
        let conn = self.db(OpenFlags::SQLITE_OPEN_READ_ONLY);
        loop {
            let got = value(&conn, sql);
            if got == want {
                return;
            }
            assert!(
                Instant::now() < end,
                "{:?} {sql}\n  ほしい: {want}\n  今: {got}\n{}",
                self.kind,
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 偽のCLIの台本が、その動きに来るまで待つ。来なければ、サーバーの側の様子も見せる。
    #[track_caller]
    pub fn wait_do(&self, name: &str) {
        let waited = std::panic::AssertUnwindSafe(|| self.records.wait_do(name));
        if let Err(why) = std::panic::catch_unwind(waited) {
            eprintln!("{:?} {}\n{}", self.kind, self.picture(), self.processes());
            std::panic::resume_unwind(why);
        }
    }

    /// 固まったわけを探すための、gitと、この一時フォルダに関わるプロセスの一覧。
    fn processes(&self) -> String {
        let mark = self.dir.path().file_name().unwrap().to_string_lossy();
        let mut command = if std::env::consts::OS == "windows" {
            let list = format!(
                "Get-CimInstance Win32_Process | Where-Object {{ $_.Name -like 'git*' -or \
                 $_.CommandLine -like '*{mark}*' }} | ForEach-Object {{ \"$($_.ProcessId) \
                 $($_.ParentProcessId) $($_.CreationDate) $($_.Name) $($_.CommandLine)\" }}"
            );
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-NonInteractive", "-Command", &list]);
            command
        } else {
            let mut command = Command::new("ps");
            command.args(["-eo", "pid,ppid,etime,args"]);
            command
        };
        configure_background(&mut command);
        let out = command.output().map(|out| out.stdout).unwrap_or_default();
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn picture(&self) -> String {
        let all = |sql: &str| self.one(&format!("SELECT group_concat(x, char(10)) FROM ({sql})"));
        let mut all = vec![
            all(
                "SELECT number || ' ' || state || ' ' || ifnull(why, '') || ' ' || ifnull(end_note, '') AS x FROM turns",
            ),
            all("SELECT 'hold ' || reason AS x FROM thread_holds"),
            all("SELECT 'approval ' || turn || kind || state AS x FROM approvals"),
            all("SELECT 'notice ' || kind || body AS x FROM notifications"),
            all(
                "SELECT turn || ' ' || kind || ' ' || ifnull(text, '') || ' ' || ifnull(data, '') AS x FROM events",
            ),
        ];
        for count in 0..self.starts.load(Ordering::Relaxed) {
            let said = std::fs::read_to_string(self.at(&format!("server-{count}.txt")));
            all.push(format!("server {count}: {}", said.unwrap_or_default()));
        }
        all.join("\n---\n")
    }

    /// 入力が、偽のCLIに届いた回数。
    pub fn arrivals(&self, words: &str) -> usize {
        let all = self.records.of("stdin");
        let all: String = all.iter().map(Value::to_string).collect();
        all.matches(words).count()
    }

    /// 依頼として届いた回数。新しいSessionに渡した、これまでの会話の中のものは数えない。
    pub fn requests(&self, words: &str) -> usize {
        let all = self.records.of("stdin");
        let all = all.iter().map(Value::to_string);
        let asked = all.map(|one| match one.rsplit_once("## 今回の依頼（指示）") {
            Some((_, asked)) => asked.matches(words).count(),
            None => one.matches(words).count(),
        });
        asked.sum()
    }

    pub fn cli_pids(&self) -> Vec<u32> {
        let starts = self.records.of("start");
        let pids = starts.iter().filter_map(|one| one["pid"].as_u64());
        pids.map(|pid| pid as u32).collect()
    }

    /// これらのCLIが、もう動いていない。
    #[track_caller]
    pub fn assert_ended(&self, pids: &[u32]) {
        let end = Instant::now() + LIMIT;
        while let Some(pid) = pids.iter().find(|pid| is_process_alive(**pid)) {
            assert!(Instant::now() < end, "{:?} {pid} が残っている", self.kind);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 進むものが、なくなるまで待つ。
    #[track_caller]
    pub fn settle(&self) {
        self.until(
            "SELECT count(*) FROM turns AS t WHERE state = 'sent' OR prep_id IS NOT NULL
                 OR (state = 'waiting' AND NOT EXISTS (SELECT 1 FROM thread_holds)
                     AND NOT EXISTS (SELECT 1 FROM turns WHERE state = 'unknown'))",
            "0",
        );
    }

    /// いつでも守られること。受け付けた入力が残っている、二度は届いていない、送り先に何も届いていない、
    /// 見張りが何も片付けていない。
    #[track_caller]
    pub fn check(&self) {
        let said = self.said.lock().unwrap().clone();
        for words in &said {
            let kept = format!("SELECT count(*) FROM turn_inputs WHERE body = '{words}'");
            assert_eq!(self.one(&kept), "1", "{words}\n{}", self.picture());
            let times = self.requests(words);
            assert!(times <= 1, "{words} が{times}回届いた\n{}", self.picture());
            // 終わったTurnの入力は、届いている
            let done = format!(
                "SELECT count(*) FROM turn_inputs AS i JOIN turns AS t
                     ON t.thread_id = i.thread_id AND t.number = i.turn
                 WHERE i.body = '{words}' AND t.state = 'completed'"
            );
            if self.one(&done) == "1" {
                assert_eq!(times, 1, "{words}\n{}", self.picture());
            }
        }
        let rescued =
            "SELECT count(*) FROM notifications WHERE kind IN ('rescued', 'owner_failed')";
        assert_eq!(self.one(rescued), "0", "{}", self.picture());
        let arrived = git(&self.at("dst.git"), &["for-each-ref"]);
        assert_eq!(arrived, "", "{}", self.picture());
    }
}

/// `acz` の実行ファイル。`git-remote-acz` も、同じ所にある。
pub fn acz() -> String {
    let cli = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cli");
    binary_of("acz-cli", &cli, "git-remote-acz");
    binary_of("acz-cli", &cli, "acz")
}

/// Tailscaleの口のように、別の番号を呼ぶときにも使う。
pub fn call_at(
    port: u32,
    method: &str,
    headers: &[(&str, &str)],
    path: &str,
    body: Option<&Value>,
) -> Option<Told> {
    let url = format!("http://127.0.0.1:{port}{path}");
    let mut request = ureq::request(method, &url).timeout(LIMIT);
    for (name, value) in headers.iter().filter(|(_, value)| !value.is_empty()) {
        request = request.set(name, value);
    }
    let answer = match body {
        Some(body) => request.send_json(body),
        None => request.call(),
    };
    let answer = match answer {
        Ok(answer) | Err(ureq::Error::Status(_, answer)) => answer,
        Err(ureq::Error::Transport(_)) => return None,
    };
    let status = answer.status();
    let body = answer.into_string().ok()?;
    let body = serde_json::from_str(&body).unwrap_or(Value::Null);
    Some(Told { status, body })
}

fn bearer(key: Option<&str>) -> String {
    key.map(|key| format!("Bearer {key}")).unwrap_or_default()
}

fn value(conn: &Connection, sql: &str) -> String {
    use rusqlite::types::Value;
    match conn.query_row(sql, [], |row| row.get(0)).unwrap() {
        Value::Null => String::new(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) => n.to_string(),
        Value::Text(text) => text,
        Value::Blob(_) => "<blob>".into(),
    }
}

/// 会話の、Turnごとの状態。
pub const STATES: &str = "SELECT group_concat(state || ifnull(':' || why, ''), ' ')
    FROM (SELECT * FROM turns ORDER BY number)";

impl Live {
    pub fn said(&self) -> String {
        std::fs::read_to_string(&self.out).unwrap()
    }

    #[track_caller]
    pub fn until_said(&self, words: &str, times: usize) {
        let end = Instant::now() + LIMIT;
        while self.said().matches(words).count() < times {
            assert!(Instant::now() < end, "「{words}」と出ない: {}", self.said());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 前触れなしに終わらせる。
    pub fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// 自分から終わるのを待つ。
    #[track_caller]
    pub fn ended(mut self) -> (ExitStatus, String) {
        let end = Instant::now() + LIMIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return (status, self.said());
            }
            assert!(Instant::now() < end, "終わらない: {}", self.said());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 端末から、止めるよう求める。Windowsでは、`Ctrl-Break` を、相手の端末に送る。
    pub fn ask_to_stop(&self) {
        let pid = self.child.id();
        let mut command = if std::env::consts::OS == "windows" {
            let call = |name: &str, args: &str| {
                format!("[DllImport(\"kernel32.dll\")] public static extern bool {name}({args}); ")
            };
            let calls = [
                call("FreeConsole", ""),
                call("AttachConsole", "uint pid"),
                call("GenerateConsoleCtrlEvent", "uint what, uint group"),
            ];
            let script = format!(
                "$k = Add-Type -Name K -PassThru -MemberDefinition '{}'; [void]$k::FreeConsole(); \
                 if (-not $k::AttachConsole({pid})) {{ [Environment]::Exit(3) }}; \
                 [void]$k::GenerateConsoleCtrlEvent(1, 0); Start-Sleep 5",
                calls.concat()
            );
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
            command
        } else {
            let mut command = Command::new("kill");
            command.args(["-INT", &pid.to_string()]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_background(&mut command);
        // Windowsでは、送った側も同じ求めを受けて終わるので、終了コードは見ない
        let status = command.status().unwrap();
        assert_ne!(status.code(), Some(3), "相手の端末につながらない");
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
