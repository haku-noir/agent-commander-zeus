//! 一時フォルダの、架空のリポジトリとデータだけで確かめる。どこにも通信しない。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use acz_cli::push::{OfferedRef, Where};
use acz_store::SystemSource;
use rusqlite::Connection;

use super::*;

mod counting;
mod freezing;
mod granting;
mod recovering;
mod reusing;
mod sending;

const WHO: ThreadId = ThreadId(1);
/// 固まったときに落とすためだけの上限。
const LIMIT: Duration = Duration::from_secs(900);

type Reach = dyn Fn(&str) + Send + Sync;

/// 決めた所に着いたときに行うこと。
#[derive(Clone, Default)]
pub(crate) struct Stop(Option<Arc<Reach>>);

impl Stop {
    fn new(reach: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(reach)))
    }

    pub fn at(&self, point: &str) {
        if let Some(reach) = &self.0 {
            reach(point);
        }
    }
}

/// `point` に着いたら知らせ、続けてよいと言われるまで待たせる。
fn gate(point: &'static str) -> (Stop, Receiver<()>, Sender<()>) {
    let (reached, seen) = channel();
    let (go, wait) = channel();
    let wait = std::sync::Mutex::new(wait);
    let stop = Stop::new(move |at| {
        if at == point {
            let _ = reached.send(());
            // 送る側が捨てられたら、もう待たない。
            let _ = wait.lock().unwrap().recv_timeout(LIMIT);
        }
    });
    (stop, seen, go)
}

struct Shelf(std::sync::Mutex<Option<Writer>>);

impl Books for Shelf {
    fn with<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Option<T> {
        self.0.lock().unwrap().as_mut().map(work)
    }
}

struct Place(
    PathBuf,
    #[expect(dead_code, reason = "持っている間だけ、フォルダがある")] Option<tempfile::TempDir>,
);

impl Place {
    /// `src`（コミットが一つ）と、空の `dst.git`。会話が二つあり、どちらも応答中。
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = Self(dir.path().into(), Some(dir));
        std::fs::write(place.at("user"), "").unwrap();
        drop(Writer::create(&place.data(), SystemSource).unwrap());
        place.sql(
            "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                 VALUES (printf('%026d', 1), 'x', 'folder', 'x', 'x', 'x');
             INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 1), 'x', 'x');
             INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
                 SELECT printf('%026d', value), printf('%026d', 1), printf('%026d', 1), '{\"all\":\"allow\"}', 'x'
                 FROM json_each('[1,2,3]');
             INSERT INTO turns (thread_id, number, state, created_at)
                 SELECT printf('%026d', value), 1, 'waiting', 'x' FROM json_each('[1,2,3]');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
                 SELECT printf('%026d', value), printf('%026d', value), 1, 'user', 'x', 'x' FROM json_each('[1,2,3]');
             UPDATE turns SET state = 'sent', sent_at = '2030-01-01T00:00:00.000Z', answer_order = 1,
                 tokens = json_array(printf('%026d', 7))
                 WHERE thread_id <> printf('%026d', 3);
             INSERT INTO settings VALUES ('allowed_addresses', '[\"dev@example.test\"]', 'x')",
        );
        place.repository("src");
        place.commit("src", "a.txt", "一行目\n");
        std::fs::create_dir(place.at("dst.git")).unwrap();
        place.git("dst.git", &["init", "-q", "--bare", "-b", "main"]);
        place
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn data(&self) -> DataRoot {
        DataRoot::new(self.at("Cosmos-Data")).unwrap()
    }

    fn db(&self) -> Connection {
        Connection::open(self.data().sky().join("acz.sqlite3")).unwrap()
    }

    fn sql(&self, sql: &str) {
        self.db().execute_batch(sql).unwrap();
    }

    /// 一つの値を、文字で読む。
    fn one(&self, sql: &str) -> String {
        let read = |row: &rusqlite::Row<'_>| row.get::<_, Option<String>>(0);
        let found = self
            .db()
            .query_row(&format!("SELECT CAST(({sql}) AS TEXT)"), [], read);
        found.unwrap().unwrap_or("なし".into())
    }

    fn git(&self, at: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.at(at))
            .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(["-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.at("none"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn repository(&self, name: &str) {
        std::fs::create_dir_all(self.at(name)).unwrap();
        self.git(name, &["init", "-q", "-b", "main"]);
    }

    fn commit(&self, at: &str, file: &str, text: &str) -> String {
        std::fs::write(self.at(at).join(file), text).unwrap();
        self.git(at, &["add", "-A"]);
        self.git(at, &["commit", "-q", "-m", "直した"]);
        self.git(at, &["rev-parse", "HEAD"])
    }

    fn parts(&self, limits: Push, clock: impl acz_store::Source + Send + 'static) -> Parts<Shelf> {
        let writer = Writer::open(&self.data(), clock).unwrap();
        Parts {
            books: Shelf(std::sync::Mutex::new(Some(writer))),
            data: self.data(),
            config: UserConfig {
                global: Some(self.at("user")),
                system: Some(self.at("none")),
            },
            limits,
        }
    }

    fn broker(&self) -> Broker<Shelf> {
        self.broker_with(patient(), Stop::default())
    }

    fn broker_with(&self, limits: Push, stop: Stop) -> Broker<Shelf> {
        Broker::build(self.parts(limits, SystemSource), stop).unwrap()
    }

    fn broker_at(
        &self,
        clock: impl acz_store::Source + Send + 'static,
        stop: Stop,
    ) -> Broker<Shelf> {
        Broker::build(self.parts(patient(), clock), stop).unwrap()
    }

    fn offer(&self, from: &str, url: &str, refs: &[&str]) -> PushOffer {
        let git_dir = self.git(from, &["rev-parse", "--absolute-git-dir"]);
        let refs = refs.iter().map(|text| {
            let (force, text) = match text.strip_prefix('+') {
                Some(text) => (true, text),
                None => (false, *text),
            };
            let (from, to) = text.split_once(':').unwrap();
            OfferedRef {
                from: from.into(),
                to: to.into(),
                force,
            }
        });
        PushOffer {
            at: Where {
                place: git_dir,
                base: self.at(from).to_string_lossy().into_owned(),
                url: url.into(),
            },
            by_hook: false,
            dry_run: false,
            leases: vec![],
            refs: refs.collect(),
        }
    }

    fn main(&self) -> PushOffer {
        self.offer("src", "../dst.git", &["refs/heads/main:refs/heads/main"])
    }
}

/// 初めの一つの、わけ。何も送っていないことも確かめる。
#[track_caller]
fn why(answer: &PushAnswer) -> &str {
    assert!(answer.results.iter().all(|r| !r.ok), "{answer:?}");
    &answer.results[0].why
}

const PUSHES: &str = "SELECT count(*) FROM approvals";
const WAITING: &str = "SELECT count(*) FROM approvals WHERE state = 'waiting'";

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < end, "{what}を待ったが、ならない");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// ACZ-31、ACZ-34：送るコミットを、番号で登録してから断る。登録のないリポジトリは、区分を決めないまま足す
#[test]
fn a_push_is_registered_with_its_commits_and_refused() {
    let place = Place::new();
    let head = place.git("src", &["rev-parse", "HEAD"]);
    let answer = place.broker().offer(WHO, &place.main());
    assert_eq!(why(&answer), ASKED);
    assert!(answer.say.contains(ASKED));
    assert_eq!(
        place.one("SELECT commits FROM approvals"),
        format!("[\"{head}\"]")
    );
    assert_eq!(
        place.one("SELECT json_array(state, turn, kind, findings, deletes_ref) FROM approvals"),
        r#"["waiting",1,"push","[]",0]"#
    );
    let refs =
        format!(r#"[{{"after":"{head}","before":null,"name":"refs/heads/main","step":"new"}}]"#);
    assert_eq!(place.one("SELECT subject ->> 'refs' FROM approvals"), refs);
    let flags = "SELECT json_array(subject -> 'first_host', subject -> 'by_hook', subject -> 'mixed') FROM approvals";
    assert_eq!(place.one(flags), "[false,false,false]");
    assert!(
        place
            .one("SELECT remote FROM approvals")
            .ends_with("/dst.git")
    );
    let repository = "SELECT json_array(id, root_commit, audience, push_policy) FROM repositories";
    assert_eq!(
        place.one(repository),
        format!(r#"["{head}","{head}",null,null]"#)
    );
    // 送り先には、何も届いていない
    assert_eq!(place.git("dst.git", &["for-each-ref"]), "");
}

/// ACZ-33：見つけた値、探す語、ブランチの名前は、エージェントへの文と、見つけたものの記録に出ない
#[test]
fn acz_33_only_kinds_and_places_come_back() {
    let place = Place::new();
    place.sql(
        "INSERT INTO scan_words VALUES (printf('%026d', 1), 'personal', '架空 太郎', 'x');
         INSERT INTO scan_words VALUES (printf('%026d', 2), 'video', 'Zorb Quill', 'x')",
    );
    let key = ["ghp_", &"a1".repeat(18)].concat();
    place.commit("src", "b.txt", &format!("一行目\n鍵 {key}\n架空太郎\n"));
    let offer = place.offer("src", "../dst.git", &["main:refs/heads/zorb-quill"]);
    let answer = place.broker().offer(WHO, &offer);
    let findings = place.one("SELECT findings FROM approvals");
    let told = format!("{answer:?}").replace("to: \"refs/heads/zorb-quill\"", "");
    for text in [&told, &findings] {
        for value in [key.as_str(), "架空太郎", "zorb"] {
            assert!(!text.contains(value), "{text}");
        }
        for wanted in ["key", "b.txt:2", "personal", "b.txt:3", "video"] {
            assert!(text.contains(wanted), "{wanted}: {text}");
        }
    }
}

/// ACZ-25：複製、worktree、混ぜた履歴のどれからでも、禁止と凍結が効く。登録も残さない
#[test]
fn acz_25_a_forbidden_repository_is_refused_from_every_copy() {
    let place = Place::new();
    let root = place.git("src", &["rev-parse", "HEAD"]);
    place.git("src", &["worktree", "add", "-q", "../wt", "-b", "side"]);
    std::fs::create_dir(place.at("copy")).unwrap();
    place.git("copy", &["clone", "-q", "../src", "."]);
    place.repository("mixed");
    place.commit("mixed", "own.txt", "x");
    place.git("mixed", &["fetch", "-q", "../src", "main"]);
    place.git(
        "mixed",
        &[
            "merge",
            "-q",
            "--allow-unrelated-histories",
            "-m",
            "m",
            "FETCH_HEAD",
        ],
    );
    place.git("copy", &["checkout", "-q", "--orphan", "pages"]);
    place.commit("copy", "p.txt", "x");
    let shallow = place.at("dst.git").join("../src");
    let shallow = shallow.to_string_lossy().replace('\\', "/");
    place.commit("src", "a.txt", "二つ目");
    std::fs::create_dir(place.at("shallow")).unwrap();
    let from = format!("file:///{}", shallow.trim_start_matches('/'));
    place.git("shallow", &["clone", "-q", "--depth", "1", &from, "."]);
    for (set, wanted) in [
        ("push_policy = 'deny'", PushDenied::Forbidden),
        (
            "audience = 'local', push_policy = 'deny'",
            PushDenied::Forbidden,
        ),
        (
            "push_policy = NULL, audience = 'private', frozen_at = 'x'",
            PushDenied::Frozen,
        ),
    ] {
        place.sql(&format!(
            "INSERT INTO repositories (id, root_commit) SELECT '{root}', '{root}'
                 WHERE NOT EXISTS (SELECT 1 FROM repositories);
             UPDATE repositories SET {set}"
        ));
        let broker = place.broker();
        for from in ["src", "wt", "copy", "mixed"] {
            let offer = place.offer(from, "../dst.git", &["HEAD:refs/heads/x"]);
            assert_eq!(
                why(&broker.offer(WHO, &offer)),
                denied(wanted),
                "{from} {set}"
            );
        }
        // 途中までの履歴では、どのリポジトリか分からないので断る
        let offer = place.offer("shallow", "../dst.git", &["HEAD:refs/heads/x"]);
        let unknown = denied(PushDenied::Unidentified);
        assert_eq!(why(&broker.offer(WHO, &offer)), unknown);
    }
    // 登録した作業場所なら、途中までの履歴でも、どのリポジトリか分かる
    let key = acz_os_platform::workspace_path_key(
        &place.git("shallow", &["rev-parse", "--show-toplevel"]),
    );
    place.sql(&format!(
        "UPDATE workspaces SET kind = 'git', path_key = '{key}', repository_id = '{root}'"
    ));
    let offer = place.offer("shallow", "../dst.git", &["HEAD:refs/heads/x"]);
    assert_eq!(
        why(&place.broker().offer(WHO, &offer)),
        denied(PushDenied::Frozen)
    );
    assert_eq!(place.one(PUSHES), "0");
}

/// 混ぜた履歴では、当たったリポジトリの全部を残す。許可するときに、その時の設定で見直すため
#[test]
fn every_repository_in_a_mixed_history_is_kept() {
    let place = Place::new();
    let one = place.git("src", &["rev-parse", "HEAD"]);
    place.repository("mixed");
    let two = place.commit("mixed", "own.txt", "x");
    place.git("mixed", &["fetch", "-q", "../src", "main"]);
    let merge = [
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-m",
        "m",
        "FETCH_HEAD",
    ];
    place.git("mixed", &merge);
    let broker = place.broker();
    let offer = place.offer("mixed", "../dst.git", &["main:refs/heads/x"]);
    let kept = "SELECT json_array(subject -> 'repositories', subject -> 'mixed') FROM approvals
                ORDER BY id DESC LIMIT 1";
    // どちらも登録がなければ、IDを割り当てた一行を作る。登録の後も、同じ内容とみなす
    let mut both = [one, two];
    both.sort();
    for _ in 0..2 {
        assert_eq!(why(&broker.offer(WHO, &offer)), ASKED);
        assert_eq!(place.one(PUSHES), "1");
    }
    assert!(place.one(kept).contains(&both[0]) && !place.one(kept).contains(&both[1]));
    assert_eq!(
        place.one("SELECT length(id) || root_commit FROM repositories"),
        format!("26{}", both[0])
    );
    place.sql(&format!(
        "INSERT INTO repositories (id, root_commit) VALUES ('{0}', '{0}')",
        both[1]
    ));
    assert_eq!(why(&broker.offer(WHO, &offer)), ASKED);
    assert!(both.iter().all(|root| place.one(kept).contains(root)));
    assert!(place.one(kept).ends_with("false]"));
}

/// 続けてのpushは一行にまとめ、新しいコミットなら、前の待ちを取り下げる。ほかのブランチと会話には触れない
#[test]
fn repeated_pushes_leave_one_question() {
    let place = Place::new();
    let broker = place.broker();
    let other = place.offer("src", "../dst.git", &["main:refs/heads/other"]);
    for _ in 0..2 {
        assert_eq!(why(&broker.offer(WHO, &place.main())), ASKED);
        assert_eq!(why(&broker.offer(WHO, &other)), ASKED);
        assert_eq!(why(&broker.offer(ThreadId(2), &place.main())), ASKED);
    }
    assert_eq!(
        (place.one(PUSHES), place.one(WAITING)),
        ("3".into(), "3".into())
    );
    let new = place.commit("src", "a.txt", "二つ目\n");
    assert_eq!(why(&broker.offer(WHO, &place.main())), ASKED);
    assert_eq!(
        (place.one(PUSHES), place.one(WAITING)),
        ("4".into(), "3".into())
    );
    let latest = "SELECT commits FROM approvals WHERE state = 'waiting' ORDER BY id DESC LIMIT 1";
    assert_eq!(place.one(latest), format!("[\"{new}\"]"));
    // 探す語が増えて結果が変われば、同じコミットでも、新しい確認に替える
    place.sql("INSERT INTO scan_words VALUES (printf('%026d', 1), 'personal', '二つ目', 'x')");
    assert_eq!(why(&broker.offer(WHO, &place.main())), ASKED);
    assert_eq!(
        (place.one(PUSHES), place.one(WAITING)),
        ("5".into(), "3".into())
    );
    // まだ応答したことのない会話は、尋ねられない
    let nobody = broker.offer(ThreadId(3), &place.main());
    assert_eq!(why(&nobody), Refused::NoThread.to_string());
}

/// ACZ-31：受けた後にブランチが動いても、調べるコミットと、確認に出るコミットは、受けたときのもの
#[test]
fn acz_31_a_branch_moved_while_scanning_changes_nothing() {
    for point in ["resolved", "scanning"] {
        let place = Place::new();
        let key = ["ghp_", &"b2".repeat(18)].concat();
        let first = place.commit("src", "a.txt", &format!("鍵 {key}\n"));
        let (stop, seen, go) = gate(point);
        let broker = place.broker_with(patient(), stop);
        let offer = place.main();
        let answer = std::thread::scope(|scope| {
            let running = scope.spawn(|| broker.offer(WHO, &offer));
            seen.recv_timeout(LIMIT).unwrap();
            // 鍵のないコミットに置き換え、元のブランチからは見えなくする
            place.git("src", &["reset", "-q", "--hard", "HEAD~1"]);
            place.commit("src", "a.txt", "何もない\n");
            drop(go);
            running.join().unwrap()
        });
        assert_eq!(why(&answer), ASKED);
        assert_eq!(
            place.one("SELECT commits FROM approvals"),
            format!("[\"{first}\"]")
        );
        let after = "SELECT subject ->> '$.refs[0].after' FROM approvals";
        assert_eq!(place.one(after), first);
        assert!(
            place
                .one("SELECT findings FROM approvals")
                .contains("a.txt:1"),
            "{point}"
        );
    }
}

/// 混んだPCでも、時間切れで落ちない上限。
fn patient() -> Push {
    Push {
        wait_scan: LIMIT,
        ask_remote: LIMIT,
        wait_send: LIMIT,
        ..Push::default()
    }
}

fn hurried() -> Push {
    Push {
        wait_scan: Duration::from_millis(50),
        ..patient()
    }
}

/// 上限を過ぎたら「調べている」と登録して断り、裏で続ける。同じpushが来ても、二つ目は始めない
#[test]
fn a_long_scan_goes_on_after_the_refusal() {
    let place = Place::new();
    let (stop, seen, go) = gate("scanning");
    let broker = place.broker_with(hurried(), stop);
    for _ in 0..2 {
        let answer = broker.offer(WHO, &place.main());
        assert_eq!(why(&answer), SCANNING);
        assert_eq!(place.one("SELECT findings FROM approvals"), "なし");
    }
    seen.recv_timeout(LIMIT).unwrap();
    assert!(seen.try_recv().is_err(), "二つ目を始めた");
    drop(go);
    until("検査の終わり", || {
        place.one("SELECT findings FROM approvals") == "[]"
    });
    assert_eq!(
        (place.one(PUSHES), place.one(WAITING)),
        ("1".into(), "1".into())
    );
}

/// 調べている間に取り下げられたら、結果を残さない。係が異常に終わっても、待ちを残さない
#[test]
fn a_scan_never_leaves_a_question_that_cannot_be_answered() {
    let place = Place::new();
    let (stop, seen, go) = gate("scanning");
    let broker = place.broker_with(hurried(), stop);
    assert_eq!(why(&broker.offer(WHO, &place.main())), SCANNING);
    seen.recv_timeout(LIMIT).unwrap();
    place.sql("UPDATE approvals SET state = 'withdrawn', decided_at = 'x'");
    drop(go);
    until("係の終わり", || Arc::strong_count(&broker.0) == 1);
    assert_eq!(place.one("SELECT findings FROM approvals"), "なし");
    drop(broker);

    let broken = Stop::new(|at| assert_ne!(at, "scanning", "試験のための異常"));
    let broker = place.broker_with(hurried(), broken.clone());
    // 間に合えば断り、間に合わなければ取り下げる
    let told = broker.offer(ThreadId(2), &place.main());
    assert!([SCANNING, &Refused::Broken.to_string()].contains(&why(&told)));
    until("係の終わり", || Arc::strong_count(&broker.0) == 1);
    assert_eq!(place.one(WAITING), "0");
}

// ── 落ちる ──

const ACT: &str = "ACZ_BROKER_TEST_PLACE";
const DO: &str = "ACZ_BROKER_TEST_DO";
const AT: &str = "ACZ_BROKER_TEST_STOP_AT";
const REACHED: &str = "<<reached>>";

/// 別のプロセスとして動き、決めた所で合図を出して、止められるまで待つ
#[test]
#[ignore = "ほかの試験が、子プロセスとして動かす"]
fn child() {
    let Some(root) = std::env::var_os(ACT) else {
        return;
    };
    let place = Place(root.into(), None);
    let wanted = std::env::var(AT).unwrap();
    let act = std::env::var(DO).unwrap();
    // 登録の前に落とすときは、待つ上限が先に来て登録されないようにする
    let limits = match (act.as_str(), wanted.as_str()) {
        ("offer", "scanning") | ("allow" | "recover" | "granted" | "ban" | "thaw", _) => patient(),
        _ => hurried(),
    };
    let stops_scan = act == "offer";
    let stop = Stop::new(move |at| {
        if at == wanted {
            println!("\n{REACHED}");
            std::io::stdout().flush().unwrap();
        }
        // 受けるだけのときの検査は、いつも途中で止まる
        if at == wanted || (at == "scanning" && stops_scan) {
            loop {
                std::thread::park();
            }
        }
    });
    let broker = place.broker_with(limits, stop);
    match act.as_str() {
        "allow" => assert_eq!(broker.allow(place.last()), Ok(Allowed::Sending)),
        "granted" => {
            let refs = ["main:refs/heads/main", "main:refs/heads/second"];
            broker.offer(WHO, &place.far(&refs));
        }
        "ban" => drop(broker.ban_frozen(&place.only_repository()).unwrap()),
        "thaw" => drop(broker.thaw(&place.only_repository()).unwrap()),
        "recover" => assert_eq!(broker.recover(RestartKind::Normal), Ok(1)),
        _ => {
            broker.offer(WHO, &place.main());
            println!("\n{REACHED}");
            std::io::stdout().flush().unwrap();
        }
    }
    loop {
        std::thread::park();
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// pushを受けている間に、`at` に着いた所で、強制終了する。
fn killed_at(place: &Place, at: &str) {
    killed_while(place, "offer", at);
}

/// `act` をしている間に、`at` に着いた所で、強制終了する。`held` なら、送り先の台本が止まった所。
fn killed_while(place: &Place, act: &str, at: &str) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::child",
            "--nocapture",
            "--include-ignored",
        ])
        .env(ACT, &place.0)
        .env(DO, act)
        .env(AT, at)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let mut running = Running(child);
    if at == "held" {
        until("台本が止まるの", || {
            assert_eq!(running.0.try_wait().unwrap(), None, "先に終わった");
            place.at("reached").exists()
        });
        return;
    }
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let reached = out
            .lines()
            .any(|line| line.is_ok_and(|line| line == REACHED));
        let _ = tell.send(reached);
    });
    let reached = told.recv_timeout(LIMIT).expect("その所に着かない");
    assert!(reached, "子プロセスが、合図を出さずに終わった");
}

/// 調べている途中で落ちても、始め直した後にやり直し、同じコミットの結果が残る
#[test]
fn a_scan_cut_off_by_a_kill_is_done_again() {
    for (at, left) in [("scanning", "0"), ("registered", "1"), ("答えた後", "1")] {
        let place = Place::new();
        let key = ["ghp_", &"c3".repeat(18)].concat();
        let first = place.commit("src", "a.txt", &format!("鍵 {key}\n"));
        killed_at(&place, at);
        // 登録の前に落ちたら、何も残らない。`git push` は、つながらずに失敗している
        assert_eq!(place.one(PUSHES), left, "{at}");
        // 落ちている間に、ブランチが動く
        place.git("src", &["reset", "-q", "--hard", "HEAD~1"]);
        let broker = place.broker();
        assert_eq!(
            broker.recover(RestartKind::Normal).unwrap().to_string(),
            left
        );
        let open = "SELECT count(*) FROM approvals WHERE state = 'waiting' AND findings IS NULL";
        until("やり直した検査の終わり", || {
            place.one(open) == "0"
        });
        assert_eq!(place.one(WAITING), left, "{at}");
        if left == "1" {
            assert_eq!(
                place.one("SELECT commits FROM approvals"),
                format!("[\"{first}\"]")
            );
            assert!(
                place
                    .one("SELECT findings FROM approvals")
                    .contains("a.txt:1")
            );
        }
        assert_eq!(broker.recover(RestartKind::Normal), Ok(0));
    }
}

/// 続けて落ちたときと、もう調べられないときは、取り下げて、利用者と会話に知らせる
#[test]
fn a_scan_that_cannot_be_done_again_is_withdrawn_and_told() {
    for (kind, broken) in [
        (RestartKind::CrashedTwice, false),
        // 会話の中身が食い違っていて届けられなくても、待ちの確認は残さず、利用者には知らせる
        (RestartKind::CrashedTwice, true),
        (RestartKind::Normal, false),
    ] {
        let place = Place::new();
        killed_at(&place, "registered");
        if kind == RestartKind::Normal {
            std::fs::rename(place.at("src"), place.at("moved")).unwrap();
        }
        if broken {
            place.sql("UPDATE turns SET tokens = '[\"番号ではない\"]' WHERE state = 'sent'");
        }
        let broker = place.broker();
        assert_eq!(broker.recover(kind), Ok(1));
        until("取り下げ", || place.one(WAITING) == "0");
        let state = "SELECT state || ':' || (findings IS NULL) || ':' || (answer IS NOT NULL) FROM approvals";
        assert_eq!(place.one(state), "withdrawn:1:1");
        let told =
            "SELECT count(*) FROM turn_inputs AS i JOIN approvals AS a ON a.id = i.approval_id
                    WHERE i.kind = 'push' AND i.thread_id = a.thread_id";
        assert_eq!(place.one(told), if broken { "0" } else { "1" });
        let notice = "SELECT count(*) FROM notifications WHERE kind = 'push_not_scanned'";
        assert_eq!(place.one(notice), "1");
    }
}

// ── 送り先 ──

/// 鍵を名前の所に書いた送り先は、何も残さずに断る。文にも出さない
#[test]
fn a_key_written_in_the_destination_is_never_kept() {
    let place = Place::new();
    let broker = place.broker();
    let key = ["ghp_", &"d4".repeat(18)].concat();
    let plain = "e5".repeat(15);
    for url in [
        format!("https://{key}@example.test/a.git"),
        format!("https://{}@example.test/a.git", key.replace('_', "%5F")),
        format!("https://{plain}@example.test/a.git"),
        format!("https://dev:{plain}@example.test/a.git"),
        format!("{key}@example.test:a.git"),
        format!("ssh://{plain}@example.test/a.git"),
        format!("https://example.test/{key}/a.git"),
        format!("example.test:{key}/a.git"),
        format!("https://example.test/{}/a.git", key.replace('_', "%5F")),
    ] {
        let mut offer = place.main();
        offer.at.url = url;
        let listed = broker
            .list(&PushList {
                at: offer.at.clone(),
            })
            .refused
            .unwrap();
        let answer = broker.offer(WHO, &offer);
        for text in [listed, format!("{answer:?}")] {
            assert!(text.contains("鍵が書いてある"), "{text}");
            assert!(!text.contains("example") && !text.contains("d4d4") && !text.contains("e5e5"));
        }
    }
    // 普通の長い名前は、場所の側にあっても断らない
    let mut offer = place.main();
    offer.at.url = "https://example.test/my-organization-2030/project-a1b2c3d4e5f6.git".into();
    assert!(broker.list(&PushList { at: offer.at }).refused.is_none());
    // 短縮を広げて、初めて鍵が現れるもの
    std::fs::write(
        place.at("user"),
        format!("[url \"https://{plain}@example.test/\"]\n\tinsteadOf = short:\n"),
    )
    .unwrap();
    let mut offer = place.main();
    offer.at.url = "short:a.git".into();
    assert!(why(&broker.offer(WHO, &offer)).contains("鍵が書いてある"));
    assert_eq!(
        (
            place.one(PUSHES),
            place.one("SELECT count(*) FROM repositories")
        ),
        ("0".into(), "0".into())
    );
}

/// リンクを作る。Windowsでは、権限の要らないジャンクション
fn link(from: &Path, to: &Path) {
    // `/` は、`mklink` の指定とみなされる
    let native = |path: &Path| {
        path.to_string_lossy()
            .replace('/', std::path::MAIN_SEPARATOR_STR)
    };
    let windows = Command::new("cmd")
        .args(["/c", "mklink", "/J", &native(from), &native(to)])
        .output();
    if windows.is_err() {
        let unix = Command::new("ln").arg("-s").args([to, from]).status();
        assert!(unix.unwrap().success());
    }
    let real = |path: &Path| std::fs::canonicalize(path).unwrap();
    assert_eq!(real(from), real(to), "リンクになっていない");
}

/// 3製品のデータの中へは、どう書いても送れない
#[test]
fn a_destination_inside_the_data_is_refused_however_it_is_written() {
    let place = Place::new();
    std::fs::create_dir(place.at("Cosmos-Data/main/inside.git")).unwrap();
    place.git("Cosmos-Data/main/inside.git", &["init", "-q", "--bare"]);
    link(&place.at("linked"), &place.at("Cosmos-Data/main"));
    // `.git` が、中を指すファイルのもの
    std::fs::create_dir(place.at("pointer")).unwrap();
    let inside = place.at("Cosmos-Data/main/inside.git");
    let text = format!("gitdir: {}\n", inside.to_string_lossy().replace('\\', "/"));
    std::fs::write(place.at("pointer/.git"), text).unwrap();
    // 中身の置き場所だけが、中を指すもの
    std::fs::create_dir(place.at("half.git")).unwrap();
    place.git("half.git", &["init", "-q", "--bare"]);
    std::fs::remove_dir_all(place.at("half.git/objects")).unwrap();
    link(&place.at("half.git/objects"), &inside.join("objects"));

    let mut urls: Vec<String> = [
        "../Cosmos-Data/main/inside.git",
        "../Cosmos-Data/main/inside",
        "../dst.git/../Cosmos-Data/main/inside.git",
        "../linked/inside.git",
        "../pointer",
        "../half.git",
    ]
    .map(String::from)
    .to_vec();
    // 大文字と小文字を分けない場所と、短い名前のある場所だけ
    if place.at("cosmos-data").exists() {
        urls.push("../COSMOS-data/MAIN/Inside.git".into());
    }
    let ask = format!("for %I in (\"{}\") do @echo %~sI", inside.display());
    let short = Command::new("cmd").args(["/c", &ask]).output();
    let short = short.map(|out| String::from_utf8_lossy(&out.stdout).trim().replace('"', ""));
    urls.extend(short.ok().filter(|short| Path::new(short).exists()));
    let broker = place.broker();
    for url in urls {
        let offer = place.offer("src", &url, &["main:refs/heads/main"]);
        assert_eq!(
            why(&broker.offer(WHO, &offer)),
            Refused::InData.to_string(),
            "{url}"
        );
        assert_eq!(
            broker.list(&PushList { at: offer.at }).refused,
            Some(Refused::InData.to_string())
        );
    }
    assert_eq!(place.one(PUSHES), "0");
}

/// 初めてのホストには尋ねず、履歴の全部を調べ、印を残す
#[test]
fn a_first_host_is_not_asked_and_is_marked() {
    let place = Place::new();
    let key = ["ghp_", &"f6".repeat(18)].concat();
    place.commit("src", "a.txt", &format!("鍵 {key}\n"));
    place.commit("src", "a.txt", "消した\n");
    // 元のリポジトリの設定に書いてあっても、知っているホストにはならない
    let url = "https://first.example.test/a.git";
    place.git("src", &["remote", "add", "origin", url]);
    let broker = place.broker();
    let mut offer = place.main();
    offer.at.url = url.into();
    let begun = Instant::now();
    let listed = broker.list(&PushList {
        at: offer.at.clone(),
    });
    assert!(listed.refs.is_empty() && listed.say.contains("初めて"));
    assert_eq!(why(&broker.offer(WHO, &offer)), ASKED);
    assert!(begun.elapsed() < LIMIT);
    assert_eq!(
        place.one("SELECT subject ->> 'first_host' FROM approvals"),
        "1"
    );
    assert_eq!(place.one("SELECT remote FROM approvals"), url);
    assert!(
        place
            .one("SELECT findings FROM approvals")
            .contains("a.txt:1")
    );
}

/// 知っているのは、設定で足したホストと、前に送れたホストだけ。確認を求めただけでは足りない
#[test]
fn a_host_is_known_only_by_the_person() {
    let place = Place::new();
    let broker = place.broker();
    let known = |url: &str| {
        let to = acz_workspace_git::Destination::read(url, Path::new("")).unwrap();
        broker.0.is_known(&to).unwrap()
    };
    let mut offer = place.main();
    offer.at.url = "https://sent.example.test/a.git".into();
    assert_eq!(why(&broker.offer(WHO, &offer)), ASKED);
    assert!(!known("https://sent.example.test/a.git"));
    place.sql(
        "UPDATE approvals SET state = 'allowed', decided_at = 'x', send_state = 'sending';
         INSERT INTO settings VALUES ('push_hosts', '[\"set.example.test\", \"port.example.test:8443\"]', 'x')",
    );
    assert!(
        !known("https://sent.example.test/a.git"),
        "送れたと分かるまでは、知らない"
    );
    place.sql("UPDATE approvals SET send_state = 'sent'");
    for url in [
        "https://sent.example.test/b.git",
        "git@sent.example.test:c.git",
        "ssh://git@set.example.test/a",
        "https://port.example.test:8443/a",
    ] {
        assert!(known(url), "{url}");
    }
    for url in [
        "https://port.example.test/a",
        "https://sent.example.test:8443/a",
        "https://x.set.example.test/a",
        "https://set.example.test.other/a",
    ] {
        assert!(!known(url), "{url}");
    }
}

// ── いろいろなpush ──

#[test]
fn each_way_of_pushing_is_told_apart() {
    let place = Place::new();
    let one = place.git("src", &["rev-parse", "HEAD"]);
    // 送り先を、先に進めておく
    place.git("src", &["push", "-q", "../dst.git", "main", "main:gone"]);
    let two = place.commit("src", "a.txt", "二つ目\n");
    place.git("src", &["tag", "-a", "v1", "-m", "x"]);
    place.git("src", &["checkout", "-q", "-b", "side", &one]);
    let side = place.commit("src", "a.txt", "別の道\n");
    place.git("src", &["push", "-q", "../dst.git", "side"]);
    let broker = place.broker();
    let last = "SELECT json_group_array(value ->> 'step') FROM json_each((SELECT subject -> 'refs'
                FROM approvals ORDER BY id DESC LIMIT 1))";
    let go = |refs: &[&str], change: &dyn Fn(&mut PushOffer)| {
        let mut offer = place.offer("src", "../dst.git", refs);
        change(&mut offer);
        broker.offer(WHO, &offer)
    };
    let plain = |_: &mut PushOffer| {};
    for (refs, steps) in [
        // 強制と書いても、早送りなら置き換えない
        (&["+main:refs/heads/main"][..], r#"["forward"]"#),
        (&["main:refs/heads/main"], r#"["forward"]"#),
        (
            &["main:refs/heads/new", "v1:refs/tags/v1"],
            r#"["new","new"]"#,
        ),
        (&["+main:refs/heads/side"], r#"["forced"]"#),
        (&[":refs/heads/gone"], r#"["delete"]"#),
        (
            &["main:refs/heads/main", ":refs/heads/gone"],
            r#"["forward","delete"]"#,
        ),
    ] {
        assert_eq!(why(&go(refs, &plain)), ASKED, "{refs:?}");
        assert_eq!(place.one(last), steps, "{refs:?}");
    }
    let whole = "SELECT json_array(deletes_ref, commits IS NULL) FROM approvals
                 WHERE json_array_length(subject, '$.refs') = 1 AND deletes_ref = 1";
    assert_eq!(place.one(whole), "[1,1]");
    // 一つでも断るものがあれば、全部を断る
    let rejected = denied(PushDenied::NotForward { at: 0 });
    let both = go(&["main:refs/heads/more", "main:refs/heads/side"], &plain);
    assert_eq!(why(&both), rejected);
    assert_eq!(both.results.len(), 2);

    let lease = |text: String| move |offer: &mut PushOffer| offer.leases.push(text.clone());
    let held = lease(format!("refs/heads/side:{side}"));
    // 強制と書いたものと同じ内容なので、同じ確認になる
    let before = place.one(PUSHES);
    assert_eq!(why(&go(&["main:refs/heads/side"], &held)), ASKED);
    assert_eq!(place.one(PUSHES), before);
    for wrong in [
        format!("refs/heads/side:{two}"),
        "refs/heads/side:".into(),
        "x".into(),
    ] {
        let answer = go(&["main:refs/heads/side"], &lease(wrong));
        assert_eq!(why(&answer), Refused::Lease.to_string());
    }
    // フックでは、強制と書いたか分からない
    assert_eq!(
        why(&go(&[&format!("{two}:refs/heads/side")], &|o| o.by_hook = true)),
        ASKED
    );
    assert_eq!(place.one(last), r#"["forced"]"#);

    let count = place.one(PUSHES);
    for (refs, wanted) in [
        (&["none:refs/heads/x"][..], Refused::NoSource),
        (&["main:x"], Refused::Name),
        (&["main:refs/heads/x", "side:refs/heads/x"], Refused::Name),
        (&[":refs/heads/none"], Refused::NothingToDelete),
        (&[], Refused::Rule(PushDenied::Nothing)),
    ] {
        let answer = go(refs, &plain);
        assert!(
            answer
                .results
                .iter()
                .all(|r| !r.ok && r.why == wanted.to_string()),
            "{answer:?}"
        );
    }
    // 送るものがなければ、成功で終わる。試しなら、断るものだけを断る
    let same = go(&["side:refs/heads/side"], &plain);
    assert!(same.results[0].ok);
    let dry = |offer: &mut PushOffer| offer.dry_run = true;
    assert!(go(&["main:refs/heads/dry"], &dry).results[0].ok);
    assert_eq!(why(&go(&["main:refs/heads/side"], &dry)), rejected);
    assert_eq!(place.one(PUSHES), count);
}

/// データを使えないときと、探す語が使えないときは、確かめられないので送らない
#[test]
fn without_the_settings_nothing_goes_on() {
    let place = Place::new();
    let broker = place.broker();
    place.sql("INSERT INTO scan_words VALUES (printf('%026d', 1), 'personal', '-', 'x')");
    assert_eq!(
        why(&broker.offer(WHO, &place.main())),
        Refused::Words.to_string()
    );
    place.sql("DELETE FROM scan_words; INSERT INTO settings VALUES ('push_hosts', '{}', 'x')");
    let mut offer = place.main();
    offer.at.url = "https://example.test/a".into();
    assert_eq!(why(&broker.offer(WHO, &offer)), Refused::Books.to_string());
    *broker.0.books.0.lock().unwrap() = None;
    assert_eq!(
        why(&broker.offer(WHO, &place.main())),
        Refused::Books.to_string()
    );
    assert!(broker.recover(RestartKind::Normal).is_err());
}
