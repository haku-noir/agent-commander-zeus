//! 本物の `git push` から、`git-remote-acz` とフックを通して、仲介役に届くこと。
//!
//! 送り先は、一時フォルダの架空のリポジトリだけ。サーバーの代わりに、この中の小さなHTTPの口を使う。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use acz_broker::{Books, Broker, Equipment, Parts, agent_environment, check_equipment};
use acz_cli::push::{LIST_PATH, OFFER_PATH};
use acz_fake_provider::harness::Folder;
use acz_rules::ThreadId;
use acz_store::{DataRoot, Push, SystemSource, Together, Writer};
use acz_workspace_git::UserConfig;
use rusqlite::Connection;

const HELPER: &str = env!("CARGO_BIN_EXE_git-remote-acz");
const KEY: &str = "session-of-the-test";

struct Shelf(Mutex<Writer>);

impl Books for Shelf {
    fn with<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Option<T> {
        Some(work(&mut self.0.lock().unwrap()))
    }
}

struct Place {
    url: String,
    /// 口に届いた、要求の場所
    asked: Arc<Mutex<Vec<String>>>,
    broker: Broker<Shelf>,
    /// 真なら、仲介役に渡した後、答えずに切る
    silent: Arc<AtomicBool>,
    /// 口を聞くスレッドと、終わらせる合図。仲介役の控え（DBを開いている）を持つので、終わらせてから捨てる
    listening: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
    /// 中を開いているもの（`broker`）より後に捨てる
    dir: Folder,
}

impl Drop for Place {
    fn drop(&mut self) {
        let Some((closing, listening)) = self.listening.take() else {
            return;
        };
        closing.store(true, Ordering::SeqCst);
        // 次の接続を待っているスレッドを起こす
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        let _ = listening.join();
    }
}

struct Pushed {
    ok: bool,
    said: String,
}

impl Place {
    fn new() -> Self {
        let dir = Folder::new();
        std::fs::write(dir.path().join("user"), "").unwrap();
        let data = DataRoot::new(dir.path().join("cosmos")).unwrap();
        let writer = Writer::create(&data, SystemSource).unwrap();
        let broker = Broker::new(Parts {
            books: Shelf(Mutex::new(writer)),
            data,
            config: UserConfig {
                global: Some(dir.path().join("user")),
                system: Some(dir.path().join("none")),
            },
            limits: Push {
                wait_scan: Duration::from_secs(60),
                ask_remote: Duration::from_secs(60),
                wait_send: Duration::from_secs(60),
                ..Push::default()
            },
        })
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(vec![]));
        let silent = Arc::new(AtomicBool::new(false));
        let (seen, mine, cut) = (asked.clone(), broker.clone(), silent.clone());
        let closing = Arc::new(AtomicBool::new(false));
        let closed = closing.clone();
        let listening = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if closed.load(Ordering::SeqCst) {
                    break;
                }
                let _ = answer(stream.unwrap(), &mine, &seen, &cut);
            }
        });
        let place = Self {
            url,
            asked,
            broker,
            silent,
            listening: Some((closing, listening)),
            dir,
        };
        place.sql(
            "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                 VALUES (printf('%026d', 1), 'x', 'folder', 'x', 'x', 'x');
             INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 1), 'x', 'x');
             INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
                 VALUES (printf('%026d', 1), printf('%026d', 1), printf('%026d', 1), '{\"all\":\"allow\"}', 'x');
             INSERT INTO turns (thread_id, number, state, created_at)
                 VALUES (printf('%026d', 1), 1, 'waiting', 'x');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
                 VALUES (printf('%026d', 1), printf('%026d', 1), 1, 'user', 'x', 'x');
             UPDATE turns SET state = 'sent', sent_at = '2030-01-01T00:00:00.000Z', answer_order = 1,
                 tokens = json_array(printf('%026d', 7));
             INSERT INTO settings VALUES ('allowed_addresses', '[\"dev@example.test\"]', 'x')",
        );
        for (name, bare) in [("work/src", false), ("dst.git", true), ("other.git", true)] {
            std::fs::create_dir_all(place.at(name)).unwrap();
            let mut args = vec!["init", "-q", "-b", "main"];
            args.extend(bare.then_some("--bare"));
            assert!(place.git(name, &args, &[]).ok);
        }
        place.commit("一つ目");
        place
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn db(&self) -> Connection {
        Connection::open(self.at("cosmos/main/sky/acz.sqlite3")).unwrap()
    }

    fn sql(&self, sql: &str) {
        self.db().execute_batch(sql).unwrap();
    }

    fn one(&self, sql: &str) -> String {
        let read = |row: &rusqlite::Row<'_>| row.get::<_, Option<String>>(0);
        let sql = format!("SELECT CAST(({sql}) AS TEXT)");
        let found = self.db().query_row(&sql, [], read).unwrap();
        found.unwrap_or("なし".into())
    }

    fn git(&self, at: &str, args: &[&str], environment: &[(String, String)]) -> Pushed {
        let out = Command::new("git")
            .current_dir(self.at(at))
            .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.at("none"))
            .env("GIT_TERMINAL_PROMPT", "0")
            // どの試験も、外へは通信しない。
            .env("GIT_ALLOW_PROTOCOL", "file:acz")
            .envs(environment.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        Pushed {
            ok: out.status.success(),
            said: String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
        }
    }

    fn commit(&self, text: &str) {
        std::fs::write(self.at("work/src/a.txt"), text).unwrap();
        assert!(self.git("work/src", &["add", "-A"], &[]).ok);
        assert!(self.git("work/src", &["commit", "-q", "-m", "x"], &[]).ok);
    }

    /// エージェントのプロセスに渡すのと同じ環境変数。
    fn environment(&self) -> Vec<(String, String)> {
        let mut all = agent_environment(Path::new(HELPER));
        let mut path = vec![Path::new(HELPER).parent().unwrap().to_path_buf()];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let path = std::env::join_paths(path).unwrap();
        all.push(("PATH".into(), path.into_string().unwrap()));
        all.push(("ACZ_URL".into(), self.url.clone()));
        all.push(("ACZ_TOKEN".into(), KEY.into()));
        all
    }

    fn push(&self, args: &[&str]) -> Pushed {
        let args = [&["push"], args].concat();
        self.git("work/src", &args, &self.environment())
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// 送り先に、何も届いていない。
    #[track_caller]
    fn nothing_arrived(&self) {
        for name in ["dst.git", "other.git"] {
            assert_eq!(self.git(name, &["for-each-ref"], &[]).said, "", "{name}");
        }
    }
}

/// 一つの要求に答える。鍵が違えば断る。
fn answer(
    stream: TcpStream,
    broker: &Broker<Shelf>,
    seen: &Mutex<Vec<String>>,
    silent: &AtomicBool,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let (mut path, mut length, mut trusted) = (String::new(), 0, false);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix("POST ") {
            path = rest.split(' ').next().unwrap_or_default().into();
        }
        let (name, value) = line.split_once(": ").unwrap_or_default();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().unwrap(),
            "authorization" => trusted = value == format!("Bearer {KEY}"),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    seen.lock().unwrap().push(path.clone());
    let told = match path.as_str() {
        _ if !trusted => Err("401 Unauthorized"),
        LIST_PATH => Ok(serde_json::to_string(
            &broker.list(&serde_json::from_slice(&body)?),
        )?),
        OFFER_PATH => {
            let offered = broker.offer(ThreadId(1), &serde_json::from_slice(&body)?);
            Ok(serde_json::to_string(&offered)?)
        }
        _ => Err("404 Not Found"),
    };
    if path == OFFER_PATH && silent.load(Ordering::SeqCst) {
        return Ok(());
    }
    let (status, body) = match told {
        Ok(body) => ("200 OK", body),
        Err(status) => (status, String::new()),
    };
    write!(
        reader.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

const PUSHES: &str = "SELECT count(*) FROM approvals";
const LATEST: &str = "SELECT subject FROM approvals ORDER BY id DESC LIMIT 1";

/// 普通のpushも、スクリプトの中のpushも、`--no-verify` も、送る直前に受ける。終了コードは失敗
#[test]
fn a_real_push_reaches_the_broker_and_fails() {
    let place = Place::new();
    let refused = place.push(&["../../dst.git", "main"]);
    assert!(!refused.ok, "{}", refused.said);
    assert!(
        refused.said.contains("ACZ: 確認を求めた"),
        "{}",
        refused.said
    );
    assert!(
        refused.said.contains("! [remote rejected] main -> main"),
        "{}",
        refused.said
    );
    assert_eq!(place.asked(), [LIST_PATH, OFFER_PATH]);
    assert_eq!(place.one(PUSHES), "1");

    place.commit("二つ目");
    let script = "git push --no-verify ../../dst.git main:x main:y";
    let out = Command::new("git")
        .current_dir(place.at("work/src"))
        .args(["-c", &format!("alias.go=!{script}"), "go"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", place.at("none"))
        .envs(place.environment())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(place.asked(), [LIST_PATH, OFFER_PATH]);
    assert!(place.one(LATEST).contains("refs/heads/y"));
    place.nothing_arrived();
}

/// 強制、削除、タグ、試し、送るものがないとき
#[test]
fn each_real_push_is_told_to_the_broker_as_it_is() {
    let place = Place::new();
    // 仲介役を通さずに、送り先を先に作っておく
    assert!(
        place
            .git(
                "work/src",
                &["push", "-q", "../../dst.git", "main", "main:gone"],
                &[]
            )
            .ok
    );
    let same = place.push(&["../../dst.git", "main"]);
    assert!(same.ok, "{}", same.said);
    assert_eq!(place.one(PUSHES), "0");

    place.commit("二つ目");
    assert!(
        place
            .git("work/src", &["commit", "-q", "--amend", "-m", "y"], &[])
            .ok
    );
    assert!(
        place
            .git("work/src", &["tag", "-a", "v1", "-m", "t"], &[])
            .ok
    );
    let dry = place.push(&["--dry-run", "../../dst.git", "main"]);
    assert!(dry.ok, "{}", dry.said);
    assert_eq!(place.one(PUSHES), "0");
    for (args, wanted) in [
        (&["../../dst.git", "main"][..], "\"step\":\"forward\""),
        (&["../../dst.git", ":gone"], "\"step\":\"delete\""),
        (&["../../dst.git", "v1"], "refs/tags/v1"),
    ] {
        assert!(!place.push(args).ok);
        assert!(
            place.one(LATEST).contains(wanted),
            "{args:?} {}",
            place.one(LATEST)
        );
    }
    // 早送りでないもの。`--force-with-lease` は、強制として受ける
    assert!(
        place
            .git("work/src", &["reset", "-q", "--hard", "HEAD~1"], &[])
            .ok
    );
    assert!(
        place
            .git("work/src", &["commit", "-q", "--amend", "-m", "z"], &[])
            .ok
    );
    let count = place.one(PUSHES);
    assert!(!place.push(&["../../dst.git", "main"]).ok);
    assert_eq!(place.one(PUSHES), count);
    let old = place.git("dst.git", &["rev-parse", "main"], &[]).said;
    let lease = format!("--force-with-lease=main:{}", old.trim());
    assert!(!place.push(&[&lease, "../../dst.git", "main"]).ok);
    assert!(place.one(LATEST).contains("\"step\":\"forced\""));
    // 検査しない文を送る指定は、受けない
    assert!(
        !place
            .push(&["--push-option=x", "../../dst.git", "main:o"])
            .ok
    );
    assert!(!place.one(LATEST).contains("refs/heads/o"));
    let refs = place.git(
        "dst.git",
        &["for-each-ref", "--format=%(refname) %(objectname)"],
        &[],
    );
    let kept = format!("refs/heads/gone {0}\nrefs/heads/main {0}\n", old.trim());
    assert_eq!(refs.said, kept);
}

/// まとめて許した範囲なら、本物の `git push` が成功で終わる。答えを聞けなければ、失敗で終わり、
/// 「断られた」とも「送っていない」とも言わない
#[test]
fn a_granted_push_ends_well_and_a_lost_answer_is_unsure() {
    let place = Place::new();
    assert!(!place.push(&["../../dst.git", "main"]).ok);
    place.sql("UPDATE repositories SET audience = 'private', push_policy = 'confirm'");
    let push = place.one("SELECT id FROM approvals").parse().unwrap();
    let how = Together {
        length: Duration::from_secs(3600),
        every_thread: false,
    };
    place.broker.allow_together(push, how).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(300);
    while place.one("SELECT send_state FROM approvals") == "sending" {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    let there = || place.git("dst.git", &["rev-parse", "main"], &[]).said;
    let here = || place.git("work/src", &["rev-parse", "main"], &[]).said;
    assert_eq!(there(), here());

    place.commit("二つ目");
    let sent = place.push(&["../../dst.git", "main"]);
    assert!(sent.ok && sent.said.contains("届いた"), "{}", sent.said);
    assert_eq!(there(), here());

    place.commit("三つ目");
    place.silent.store(true, Ordering::SeqCst);
    let lost = place.push(&["../../dst.git", "main"]);
    assert!(
        !lost.ok && lost.said.contains("送ったか分からない"),
        "{}",
        lost.said
    );
    for word in ["送っていない", "rejected"] {
        assert!(!lost.said.contains(word), "{}", lost.said);
    }
    // 実際には届いている。もう一度pushすれば、送るものがないので、成功で終わる
    place.silent.store(false, Ordering::SeqCst);
    assert_eq!(there(), here());
    assert!(place.push(&["../../dst.git", "main"]).ok);
    assert_eq!(place.one("SELECT count(*) FROM approvals"), "3");
}

/// `pushurl` は、送り先の読み替えをすり抜ける。フックが受けて止める
#[test]
fn a_push_url_is_caught_by_the_hook() {
    let place = Place::new();
    for args in [
        ["config", "remote.origin.url", "../../dst.git"],
        ["config", "remote.origin.pushurl", "../../other.git"],
    ] {
        assert!(place.git("work/src", &args, &[]).ok);
    }
    let refused = place.push(&["origin", "main"]);
    assert!(!refused.ok, "{}", refused.said);
    assert!(
        refused.said.contains("ACZ: 確認を求めた"),
        "{}",
        refused.said
    );
    assert_eq!(place.asked(), [OFFER_PATH]);
    assert!(place.one(LATEST).contains("\"by_hook\":true"));
    assert!(
        place
            .one("SELECT remote FROM approvals")
            .ends_with("/other.git")
    );
    place.nothing_arrived();
}

/// ACZにつながらない、鍵が違う、環境変数がない、のどれでも、読み替えもフックも、送らずに失敗する
#[test]
fn without_acz_nothing_is_sent() {
    let place = Place::new();
    for args in [
        ["config", "remote.hooked.url", "../../dst.git"],
        ["config", "remote.hooked.pushurl", "../../other.git"],
    ] {
        assert!(place.git("work/src", &args, &[]).ok);
    }
    // 空いていた番号。もう誰も待ち受けていない
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let closed = format!("http://{}", closed.unwrap());
    for (name, value) in [
        ("ACZ_URL", closed.as_str()),
        ("ACZ_URL", ""),
        ("ACZ_URL", "http://example.test"),
        ("ACZ_TOKEN", "other"),
        ("ACZ_TOKEN", ""),
    ] {
        let mut environment = place.environment();
        environment.retain(|(known, _)| known != name);
        environment.push((name.into(), value.into()));
        for to in ["../../dst.git", "hooked"] {
            let failed = place.git("work/src", &["push", to, "main"], &environment);
            assert!(!failed.ok, "{name}={value} {to}: {}", failed.said);
            assert!(failed.said.contains("送っていない"), "{}", failed.said);
            assert!(!failed.said.contains(KEY));
        }
    }
    // 実行ファイルがなくても、送られない
    let gone = agent_environment(&place.at("bin/git-remote-acz"));
    for to in ["../../dst.git", "hooked"] {
        assert!(!place.git("work/src", &["push", to, "main"], &gone).ok);
    }
    assert_eq!(place.one(PUSHES), "0");
    place.nothing_arrived();
}

/// 鍵の入った送り先は、断る文にも、Gitの文にも出ない
#[test]
fn a_key_in_the_destination_is_not_shown() {
    let place = Place::new();
    let key = ["ghp_", &"a7".repeat(18)].concat();
    let url = format!("https://{key}@example.test/a.git");
    let refused = place.push(&[&url, "main"]);
    assert!(!refused.ok);
    assert!(!refused.said.contains("a7a7"), "{}", refused.said);
    assert_eq!(place.asked(), [LIST_PATH]);
    assert_eq!(place.one(PUSHES), "0");
}

/// 始めるときの確かめ
#[test]
fn the_equipment_is_checked_without_a_server() {
    let place = Place::new();
    let data = DataRoot::new(place.at("cosmos")).unwrap();
    let whole = Equipment {
        helper: true,
        hook: true,
    };
    assert_eq!(check_equipment(&data, Path::new(HELPER)), whole);
    assert!(!check_equipment(&data, &place.at("none")).helper);
    assert!(place.asked().is_empty());
}
