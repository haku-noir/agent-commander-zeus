//! 実行係の試験の土台。データは一時フォルダに置き、DBの中身はSQLで見る。
#![allow(dead_code)]

pub mod actor;
pub mod check;
pub mod cli;
pub mod halt;
pub mod play;
pub mod puppet;
pub mod watched;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Folder;
pub use acz_fake_provider::harness::LIMIT;
use acz_provider_traits::link::{Aside, Connector, EnvVars};
use acz_rules::{Input, Op, Source, ThreadId, TurnNo, TurnSet};
use acz_runner::{
    AskAlways, Gate, News, OpenAs, Opening, Parts, PrepareError, Ready, Remind, Reminder, Runner,
    Scene, ToPrepare, Waits, plain_text,
};
use acz_store::{Content, DataRoot, SystemSource, Ulid, With, Writer};
use rusqlite::{Connection, OpenFlags};

pub const A: ThreadId = ThreadId(1);
pub const B: ThreadId = ThreadId(2);

pub const QUICK: Waits = Waits {
    rescan: Duration::from_millis(200),
    flush: Duration::from_millis(50),
    exit: Duration::from_secs(20),
    stop: Duration::from_secs(20),
    prepare: Duration::from_secs(60),
    keep: Duration::ZERO,
    unused: Duration::from_secs(600),
    vague: Duration::from_secs(600),
    pour: Duration::from_secs(20),
};

/// データを置くフォルダ。作った側だけが、捨てるときに消す。
pub struct Dir(PathBuf, Option<Folder>);

impl Dir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// 会話が入ったデータ。
pub struct Place {
    pub dir: Dir,
    root: DataRoot,
}

impl Place {
    pub fn new() -> Self {
        let dir = Folder::new();
        let place = Self::of(Dir(dir.path().into(), Some(dir)));
        drop(Writer::create(&place.root, SystemSource).unwrap());
        place.raw(
            "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                 VALUES (printf('%026d', 1), '写真', 'folder', '<場所>', '<場所>', 'x');
             INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 1), 'リード', 'x');
             INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
                 SELECT printf('%026d', value), printf('%026d', 1), printf('%026d', 1),
                        '{\"all\":\"allow\"}', 'x' FROM json_each('[1,2,3,4,5,6,7,8,9]');",
        );
        place
    }

    /// ほかのプロセスが作ったデータ。捨てても消さない。
    pub fn at(dir: &Path) -> Self {
        Self::of(Dir(dir.into(), None))
    }

    fn of(dir: Dir) -> Self {
        let root = DataRoot::new(dir.path().join("cosmos")).unwrap();
        Self { dir, root }
    }

    fn db(&self) -> std::path::PathBuf {
        self.root.sky().join("acz.sqlite3")
    }

    pub fn raw(&self, sql: &str) {
        Connection::open(self.db())
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }

    pub fn direct(&self) -> Connection {
        Connection::open(self.db()).unwrap()
    }

    /// 一つの値を、文字で読む。
    pub fn one(&self, sql: &str) -> String {
        one(&self.db(), sql)
    }

    pub fn writer(&self) -> Writer {
        Writer::open(&self.root, SystemSource).unwrap()
    }

    #[track_caller]
    pub fn until(&self, sql: &str, want: &str) {
        let end = Instant::now() + LIMIT;
        // 開くたびに、DBの定義をすべて読み直す。毎回開くと、同時に待つ試験だけでCPUを使い切り、偽のCLIが
        // 始まるのが遅れて、関係のない所で待ちの上限に達する
        let conn = look_at(&self.db());
        loop {
            let got = value(&conn, sql);
            if got == want {
                return;
            }
            assert!(
                Instant::now() < end,
                "{sql}\n  ほしい: {want}\n  今: {got}\n{}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 落ちたときに見せる、今の全体。
    pub fn picture(&self) -> String {
        let all = |sql: &str| self.one(&format!("SELECT group_concat(x, char(10)) FROM ({sql})"));
        [
            all(
                "SELECT CAST(thread_id AS INTEGER) || '#' || number || ' ' || state || ' '
                     || ifnull(why, '') || ' ' || ifnull(end_note, '') || iif(prep_id IS NULL, '', ' 準備中')
                     AS x FROM turns",
            ),
            all("SELECT CAST(thread_id AS INTEGER) || ' hold ' || reason AS x FROM thread_holds"),
            all("SELECT 'approval ' || turn || state || ifnull(handed, '') AS x FROM approvals"),
            all("SELECT 'notice ' || kind || body AS x FROM notifications"),
            all(
                "SELECT turn || ' ' || kind || ' ' || ifnull(text, '') || ' ' || ifnull(data, '') AS x
                 FROM events",
            ),
        ]
        .join("\n---\n")
    }

    /// 何も待っていないのに動いていない会話がないこと。見張りが何も片付けていないこと。
    #[track_caller]
    pub fn assert_nothing_is_stuck(&self) {
        let stuck = "SELECT count(*) FROM turns AS t WHERE state = 'sent' OR prep_id IS NOT NULL
             OR (state = 'waiting' AND NOT EXISTS (
                 SELECT 1 FROM thread_holds AS h WHERE h.thread_id = t.thread_id)
             AND NOT EXISTS (SELECT 1 FROM turns AS u
                 WHERE u.thread_id = t.thread_id AND u.state = 'unknown'))";
        self.until(stuck, "0");
        let waiting = "SELECT count(*) FROM approvals WHERE state = 'waiting'";
        assert_eq!(self.one(waiting), "0", "{}", self.picture());
        self.assert_no_rescue();
    }

    /// 解除の時刻を過ぎた上限が、続きを作るか、続けないと知らせるまで待つ。その前は、待ちがあっても、わけの
    /// ある待ちに見えるので、「固まっていない」だけを見ると早すぎる。
    #[track_caller]
    pub fn until_limits_are_over(&self) {
        let left =
            "SELECT count(*) FROM thread_holds AS h JOIN turns AS t ON t.thread_id = h.thread_id
            WHERE h.reason = 'usage_limit' AND t.why = 'usage_limit' AND t.resumed = 0
            AND t.answer_order = (SELECT max(answer_order) FROM turns WHERE thread_id = t.thread_id)
            AND NOT EXISTS (SELECT 1 FROM threads WHERE id = t.thread_id AND archived_at NOTNULL)
            AND NOT EXISTS (SELECT 1 FROM thread_holds AS o WHERE o.thread_id = t.thread_id
                            AND o.reason <> 'usage_limit')
            AND NOT EXISTS (SELECT 1 FROM turns AS u WHERE u.thread_id = t.thread_id
                            AND u.state = 'unknown')
            AND NOT EXISTS (SELECT 1 FROM notifications AS n WHERE n.thread_id = t.thread_id
                            AND n.kind = 'limit_not_resumed' AND n.body ->> 'turn' = t.number)";
        self.until(left, "0");
        self.assert_nothing_is_stuck();
    }

    #[track_caller]
    pub fn assert_no_rescue(&self) {
        let rescued = "SELECT count(*) FROM notifications WHERE kind = 'rescued'";
        assert_eq!(self.one(rescued), "0", "{}", self.picture());
    }

    /// 会話の、Turnごとの状態。
    pub fn states(&self, who: ThreadId) -> String {
        self.one(&states(who))
    }
}

pub fn states(who: ThreadId) -> String {
    format!(
        "SELECT group_concat(state || ifnull(':' || why, ''), ' ') FROM (
             SELECT * FROM turns WHERE thread_id = printf('%026d', {}) ORDER BY number)",
        who.0
    )
}

fn look_at(db: &std::path::Path) -> Connection {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn
}

fn one(db: &std::path::Path, sql: &str) -> String {
    value(&look_at(db), sql)
}

fn value(conn: &Connection, sql: &str) -> String {
    let value: rusqlite::types::Value = conn.query_row(sql, [], |row| row.get(0)).unwrap();
    use rusqlite::types::Value;
    match value {
        Value::Null => String::new(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) => n.to_string(),
        Value::Text(text) => text,
        Value::Blob(_) => "<blob>".into(),
    }
}

type Prepare = dyn Fn(&ToPrepare, OpenAs) -> Result<OpenAs, PrepareError> + Send + Sync;

/// 入力の文章をそのまま渡す準備。
pub struct Plain {
    pub open: OpenAs,
    /// 準備の途中に挟むこと。
    pub prepare: Box<Prepare>,
    pub before_write: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
    pub opening: Box<dyn Fn() -> Opening + Send + Sync>,
    pub remind: Box<Reminds>,
}

type Reminds = dyn Fn(Remind<'_>) -> Result<Reminder, String> + Send + Sync;

pub fn open_as(provider: &str, place: &Place, env: Vec<(String, String)>) -> OpenAs {
    OpenAs {
        provider: provider.into(),
        cwd: place.dir.path().into(),
        model: Some("m1".into()),
        effort: None,
        instructions: None,
        env: EnvVars::new(env),
        writable: vec![],
        web_search: false,
        stamp: String::new(),
    }
}

impl Plain {
    pub fn new(open: OpenAs) -> Self {
        Self {
            open,
            prepare: Box::new(|_, open| Ok(open)),
            before_write: Box::new(|| Ok(())),
            opening: Box::new(Opening::default),
            remind: Box::new(|_| Ok(Reminder::default())),
        }
    }
}

impl Scene for Plain {
    fn prepare(&self, turn: &ToPrepare) -> Result<Ready, PrepareError> {
        let open = (self.prepare)(turn, self.open.clone())?;
        let session = turn.session(&open.provider).map(|one| one.id);
        Ok(Ready {
            open,
            session,
            why_new: turn.lost.clone(),
            input: plain_text(&turn.inputs),
            given: vec![],
            left_out: TurnSet::default(),
            workspace: "00000000000000000000000001".parse::<Ulid>().unwrap(),
            profile: None,
            shared: None,
            local: None,
        })
    }

    fn opening(&self, _: ThreadId) -> Opening {
        (self.opening)()
    }

    fn aside(&self, _: &str) -> Option<Aside> {
        Some(Aside {
            cwd: self.open.cwd.clone(),
            env: self.open.env.clone(),
        })
    }

    fn before_write(&self, _: ThreadId, _: TurnNo) -> Result<(), String> {
        (self.before_write)()
    }

    fn remind(&self, to: Remind<'_>) -> Result<Reminder, String> {
        (self.remind)(to)
    }
}

/// 知らせが来たときに、DBで見たこと。
pub type Seen = Arc<Mutex<Vec<String>>>;

pub struct Setup {
    pub connectors: HashMap<String, Arc<dyn Connector>>,
    pub scene: Plain,
    pub gate: Arc<dyn Gate>,
    pub waits: Waits,
    /// 決めなければ、OSの時計。
    pub clock: Option<play::Clock>,
    /// 知らせのたびに、持ち主のスレッドで呼ぶ。
    pub on_news: Box<dyn Fn(&News) + Send + Sync>,
}

impl Setup {
    pub fn new(name: &str, connector: Arc<dyn Connector>, scene: Plain) -> Self {
        Self {
            connectors: [(name.to_string(), connector)].into(),
            scene,
            gate: Arc::new(AskAlways),
            waits: QUICK,
            clock: None,
            on_news: Box::new(|_| {}),
        }
    }

    /// 始める。許可を尋ねたときと、完了したときに、もうDBにある記録を `Seen` に残す。
    pub fn start(self, place: &Place) -> (Runner, Seen) {
        let seen = Seen::default();
        let (db, log) = (place.db(), seen.clone());
        let on_news = self.on_news;
        let news = move |news: News| {
            on_news(&news);
            // 待っている側は、固まったとしか分からないので、わけを出す
            if let News::Fatal { why } | News::OwnerFailed { what: why, .. } = &news {
                eprintln!("実行係か持ち主が止まった: {why}");
            }
            let have =
                "SELECT group_concat(kind || ifnull(':' || trim(text), ''), ' ') FROM events";
            let what = match &news {
                News::Asked { .. } => "asked",
                News::Changed { items, .. }
                    if items
                        .iter()
                        .any(|i| i.state.as_deref() == Some("completed")) =>
                {
                    "completed"
                }
                News::Rescued { .. } => "rescued",
                News::OwnerFailed { .. } => "failed",
                News::Fatal { .. } => "fatal",
                News::Loose { .. } => "loose",
                _ => return,
            };
            log.lock()
                .unwrap()
                .push(format!("{what}: {}", one(&db, have)));
        };
        let parts = Parts {
            connectors: self.connectors,
            scene: Arc::new(self.scene),
            gate: self.gate,
            news: Box::new(news),
            waits: self.waits,
        };
        let writer = match self.clock {
            Some(clock) => Writer::open(&place.root, clock).unwrap(),
            None => place.writer(),
        };
        let (runner, _) = Runner::start(writer, parts).unwrap();
        (runner, seen)
    }
}

/// 利用者の入力（T1）。
pub fn say(runner: &Runner, who: ThreadId, body: &str) {
    let content = Content {
        body: Some(body.into()),
        ..Content::default()
    };
    let with = With {
        input: Some(content),
        ..With::default()
    };
    let arrive = |new: &mut acz_store::Fresh<'_, '_>| {
        let input: Input = new.input(Source::User);
        let duplicate = false;
        Op::Arrive { input, duplicate }
    };
    let answer = runner.save(|writer| writer.turn(who, arrive, &with));
    answer.unwrap().unwrap();
}

/// 答えを待っている、いちばん古い許可。
pub fn waiting_approval(place: &Place) -> Ulid {
    place.until(
        "SELECT count(*) > 0 FROM approvals WHERE state = 'waiting'",
        "1",
    );
    let id = place.one("SELECT min(id) FROM approvals WHERE state = 'waiting'");
    id.parse().unwrap()
}
