//! 約束の例の元になる、架空の「写真整理アプリ」の会話が入ったDB。
#![allow(dead_code)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Mutex;

use acz_fake_provider::harness::Folder;
use acz_store::{DataRoot, SystemSource, Writer};
use rusqlite::{Connection, params};
use serde_json::Value;

pub const DIR: &str = "01QAP30VM0SK2MJHHSDZYQQ1XE";
pub const LEAD: &str = "01QAP30VM0P3WHJWZ8S2GTZJ0Y";
const GONE: &str = "01QAP30VM0GQ6T1MZB0W4K7E2D";
const PLAIN: &str = "01QAP30VM0K5V9C3R8N2X6J1TF";
/// LEADから質問され、codexに送れないTurn（LEADの11）を、送り手に持つ
pub const WORK: &str = "01QAP30VM0NM418HTA2QJPQM4A";
pub const MSG: &str = "01QAP4F2T0R9D5W3E7H1K8B6CQ";
const ASKED: &str = "01QAP6A5B0J7M3X9V1C4D8N2ST";
pub const GEN: &str = "01QAP30VM0H4N8P2C6F0Q9D7ZA";
const PROFILE: &str = "01QAP30VM0B2Y7Q4Z9S5A1G3HN";
const SPACE: &str = "01QAP30VM0E8J3M6X1T5R9V2WC";
const USER: &str = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";
pub const ALLOW: &str = r#"{"all":"allow"}"#;
pub const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

/// 約束の例のうち、`op` が `wanted` のもの
pub fn examples(wanted: impl Fn(&str) -> bool) -> Vec<Value> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/acz-io/examples");
    let mut all = BTreeMap::new();
    for file in fs::read_dir(here).unwrap() {
        let text = fs::read_to_string(file.unwrap().path()).unwrap();
        let example: Value = serde_json::from_str(&text).unwrap();
        all.insert(example["name"].as_str().unwrap().to_owned(), example);
    }
    all.retain(|_, one| wanted(one["op"].as_str().unwrap()));
    all.into_values().collect()
}

pub fn at(hour: u32, minute: u32) -> String {
    format!("2030-04-01T{hour:02}:{minute:02}:00.000Z")
}

/// 作った順に大きくなる番号
pub fn id(number: u32) -> String {
    format!("01QB{number:022}")
}

pub struct World {
    pub root: DataRoot,
    conn: Connection,
    ids: Cell<u32>,
    /// 中を開いているもの（`conn`）より後に捨てる
    dir: Folder,
}

impl World {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn run(&self, sql: &str) {
        let done = self.conn.execute_batch(sql);
        done.unwrap_or_else(|error| panic!("{error}\n{sql}"));
    }

    fn id(&self) -> String {
        self.ids.set(self.ids.get() + 1);
        id(self.ids.get())
    }

    /// 例 `name` の答えになるDB。例どうしは、同じ状態になっていない
    pub fn of(name: &str) -> Self {
        let mut world = Self::made(name);
        let db = world.root.sky().join("acz.sqlite3");
        if ["resolve.unavailable", "resolve.busy"].contains(&name) {
            // 開いたままでは、ファイルを動かせない
            world.conn = Connection::open_in_memory().unwrap();
        }
        match name {
            "resolve.lost-turn" => {
                world.lost(LEAD, 19, 1018);
                world.turn(LEAD, 1019, (12, 4), Some(ALLOW), &["戻した後"]);
            }
            "changes.redacted" => {
                world.change(58, "redacted", LEAD, Some(7), Some(USER), at(10, 41));
            }
            "resolve.unavailable" => {
                fs::remove_file(&db).unwrap();
                fs::create_dir(&db).unwrap();
            }
            "resolve.busy" => fs::rename(&db, world.root.sky().join("restore.part")).unwrap(),
            "resolve.internal" => world.run("DROP TABLE given_items"),
            _ => {}
        }
        world
    }

    pub fn new() -> Self {
        Self::made("")
    }

    /// 作るのに時間がかかるので、同じ中身のものは、一度だけ作って写す
    fn made(name: &str) -> Self {
        static MADE: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());
        let special = [
            "changes.automation",
            "resolve.erased",
            "thread-read.lost-turn",
        ];
        let name = match name {
            "resolve.index-source-pending" | "thread-read.ai-source-pending" => "source-pending",
            name if special.contains(&name) => name,
            _ => "",
        };
        let mut made = MADE.lock().unwrap();
        let bytes = made.entry(name.into()).or_insert_with(|| {
            let world = Self::fill(name);
            let merge = "PRAGMA wal_checkpoint(TRUNCATE)";
            world.conn.query_row(merge, [], |_| Ok(())).unwrap();
            fs::read(world.root.sky().join("acz.sqlite3")).unwrap()
        });
        let dir = Folder::new();
        let root = DataRoot::new(dir.path().join("cosmos")).unwrap();
        fs::create_dir_all(root.sky()).unwrap();
        fs::write(root.sky().join("acz.sqlite3"), bytes).unwrap();
        // 後で足す行の番号
        Self::over(dir, root, 1000)
    }

    fn over(dir: Folder, root: DataRoot, first: u32) -> Self {
        let conn = Connection::open(root.sky().join("acz.sqlite3")).unwrap();
        // 一つずつディスクに届けると、作るのに何秒もかかる
        let quick = "PRAGMA foreign_keys = ON; PRAGMA synchronous = OFF";
        conn.execute_batch(quick).unwrap();
        let ids = Cell::new(first);
        Self {
            dir,
            root,
            conn,
            ids,
        }
    }

    fn fill(name: &str) -> Self {
        let world = Self::first_half(name);
        world.second_half(name);
        world.run("COMMIT");
        world
    }

    /// 控えを取る時点の会話。LEADはTurn 6まで。続き（[`World::later`]）は、まだない。
    /// `changes.after-restore` の例は、控えの後に消し、控えの後に厳しくした会話を戻す
    pub fn before_backup() -> Self {
        let world = Self::first_half("");
        world.run("COMMIT");
        world
    }

    /// [`World::before_backup`] の後に、会話が進み、[`World::new`] と同じになる
    pub fn later(&self) {
        self.run("BEGIN");
        self.second_half("");
        self.run("COMMIT");
    }

    /// 保存のまとまりは、呼んだ側が終える
    fn first_half(name: &str) -> Self {
        let dir = Folder::new();
        let root = DataRoot::new(dir.path().join("cosmos")).unwrap();
        drop(Writer::create(&root, SystemSource).unwrap());
        let world = Self::over(dir, root, 0);
        world.run("BEGIN");
        world.base(name == "resolve.erased");
        for no in 1..=18 {
            let (hour, minute, said): (u32, u32, &[&str]) = match no {
                1 => (
                    9,
                    1,
                    &["まず、何枚くらいの写真を、どう探したいかを教えてください。"],
                ),
                8 => (9, 42, &["前の応答"]),
                9 => (9, 44, &[]),
                12 => (
                    9,
                    52,
                    &[
                        "新しい順に決めたと、代わりに記録しました。",
                        "違っていれば直してください。",
                    ],
                ),
                no => (9, 1 + no, &["応答"]),
            };
            if no == 4 {
                world.ask();
            }
            if (no, name) == (13, "thread-read.lost-turn") {
                world.restored(13);
                continue;
            }
            world.turn(DIR, no.into(), (hour, minute), Some(ALLOW), said);
            if no == 9 {
                world.end(DIR, 9, at(9, 45), true);
                world.run("UPDATE turns SET undone = 1 WHERE number = 9");
            }
        }
        world.lead(1..=6);
        world.given(LEAD, 4, "wmh:task/01QAP4EMF01XGQQACED87M4S8Q@1", ALLOW);
        world.run("UPDATE given_items SET title = '撮った日で並べ替える'");
        world
    }

    fn second_half(&self, name: &str) {
        let world = self;
        if name == "source-pending" {
            world.lead(7..=10);
            world.run(&format!(
                "INSERT INTO turns (thread_id, number, state, model, created_at)
                     VALUES ('{LEAD}', 11, 'waiting', 'claude-opus-5-6', '{0}');
                 INSERT INTO turn_inputs (id, thread_id, turn, kind, body, from_thread, message_id, origin_ref, created_at)
                     VALUES ('{1}', '{LEAD}', 11, 'resume', NULL, NULL, NULL, NULL, '{0}');
                 INSERT INTO settings (key, value, updated_at)
                     VALUES ('linked_products', '[\"kbp\"]', '{0}')
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at;
                 INSERT INTO unsure_refs (id, product, ref, at, changed)
                     VALUES ('{2}', 'kbp', 'kbp:knowledge/pending@1', '{0}', 1)",
                at(9, 57),
                world.id(),
                world.id(),
            ));
            world.given(LEAD, 11, "wmh:report/1", NO_CODEX);
            world.given(LEAD, 11, "kbp:knowledge/pending@1", ALLOW);
            world.lead(12..=18);
        } else {
            world.lead(7..=18);
            // ここから後は、codexに送れない
            world.given(LEAD, 11, "wmh:report/1", NO_CODEX);
        }
        world.work();
        world.turn(PLAIN, 1, (10, 0), Some(ALLOW), &["応答"]);
        let automation = "wmh:actor/01QAP3BV6033TKGKARQJRVQ85W";
        let tightened_by = (name == "changes.automation").then_some(automation);
        world.change(55, "visibility", LEAD, Some(11), tightened_by, at(9, 59));
        world.change(56, "visibility", PLAIN, Some(1), Some(USER), at(10, 22));
        world.change(57, "lost", GONE, None, Some(USER), at(10, 29));
    }

    /// `answered` なら、消した会話に、消す前の応答がある
    fn base(&self, answered: bool) {
        let start = at(9, 0);
        let other = id(0);
        self.run(&format!(
            "UPDATE meta SET generation = '{GEN}';
             INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                 VALUES ('{SPACE}', '写真整理アプリ', 'folder', '<場所>', '<場所>', '{start}');
             INSERT INTO profiles (id, name, created_at)
                 VALUES ('{PROFILE}', 'リード', '{start}'), ('{other}', 'ディレクター', '{start}');
             INSERT INTO settings (key, value, updated_at) VALUES ('user_actor', '\"{USER}\"', '{start}')"
        ));
        for (thread, title, profile, rev, value) in [
            (DIR, "写真整理アプリの相談", other.as_str(), 1, ALLOW),
            (LEAD, "撮った日で並べ替える", PROFILE, 18, ALLOW),
            (WORK, "撮影日を読み取る", PROFILE, 1, ALLOW),
            (GONE, "消す会話", PROFILE, 1, ALLOW),
            (PLAIN, "別の相談", PROFILE, 1, NO_CODEX),
        ] {
            self.run(&format!(
                "INSERT INTO threads (id, title, workspace_id, profile_id, provider, ai, rev, created_at)
                     VALUES ('{thread}', '{title}', '{SPACE}', '{profile}', 'claude', '{value}', {rev}, '{start}')"
            ));
        }
        if answered {
            // 番号と値は、消した後も残る
            self.turn(GONE, 3, (9, 10), Some(ALLOW), &[]);
            self.turn(GONE, 4, (9, 11), Some(NO_CODEX), &[]);
        }
        self.run(&format!(
            "UPDATE threads SET title = NULL, deleted_at = '{start}' WHERE id = '{GONE}';
             INSERT INTO thread_actors VALUES
                 ('{DIR}', 'wmh:actor/01QAP32P707WWXBGT8WPVST1Q8', '{start}', NULL),
                 ('{LEAD}', 'wmh:actor/01QAP34GT0EBFWZC64E2P2AQ6Y', '{start}', NULL),
                 ('{WORK}', 'wmh:actor/01QAP36BD0GTZ9MNBP5MRPMC16', '{start}', NULL);
             INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('{LEAD}', 1, json('{{\"last\":1,\"goal\":[{{\"id\":1,
                 \"text\":\"撮影日の読み取りと一覧の並べ替えを分けて進める\"}}]}}'), 'user', NULL, NULL, 0, '{start}')"
        ));
    }

    /// DIRのTurn 3から、LEADへの依頼
    fn ask(&self) {
        self.run(&format!(
            "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, task_ref,
                 task_version, source_ai, source_checked_at, enforced_ai, body, written_reads, stage,
                 accepted_at, created_at)
             VALUES ('{MSG}', 'request', '{DIR}', 3, '{DIR}', '{LEAD}',
                 'wmh:task/01QAP4EMF01XGQQACED87M4S8Q', 1, '{ALLOW}', '{0}', '{ALLOW}',
                 '写真を撮った日で並べ替えられるようにしてください。', 0, 'open', '{1}', '{0}')",
            at(9, 25),
            at(9, 26)
        ));
    }

    fn lead(&self, turns: RangeInclusive<i64>) {
        for no in turns {
            let (time, said) = match no {
                4 => (
                    (9, 25),
                    "撮影日を読み取る作業と、一覧に並べ替えを付ける作業に分けました。".into(),
                ),
                7 => ((9, 40), "受け取りました。記録には残しません。".into()),
                10 => ((9, 56), "報告を読み、受入条件と照らします。".into()),
                11 => (
                    (9, 57),
                    "撮影日のない写真の扱いが確かめられていないので、差し戻しました。".into(),
                ),
                18 => ((10, 29), "Turn 18の応答".into()),
                no => ((10, no as u32), format!("Turn {no}の応答")),
            };
            self.turn(LEAD, no, time, Some(ALLOW), &[&said]);
        }
    }

    /// LEADのTurn 11からの質問と、その答え。書いたのは、LEADが、codexに送れないものを読む前
    fn work(&self) {
        self.run(&format!(
            "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads,
                 stage, created_at)
             VALUES ('{ASKED}', 'question', '{LEAD}', 11, '{LEAD}', '{WORK}',
                 '撮影日のない写真を、どう並べるつもりですか。', 0, 'open', '{}')",
            at(9, 57)
        ));
        let said = ["一覧の最後にまとめる案です。"];
        self.turn(WORK, 13, (9, 58), Some(ALLOW), &said);
    }

    pub fn given(&self, thread: &str, turn: i64, reference: &str, value: &str) {
        let sql = "INSERT INTO given_items (thread_id, turn, position, how, ref, source_ai, source_checked_at,
                       enforced_ai)
                   SELECT ?1, ?2, count(*) + 1, 'opened', ?3, ?4, ?5, ?4 FROM given_items
                   WHERE thread_id = ?1 AND turn = ?2";
        let row = params![thread, turn, reference, value, at(9, 30)];
        self.conn.execute(sql, row).unwrap();
    }

    /// 送って、応答し終えたTurn。`value` がなければ、値を書いていない
    pub fn turn(
        &self,
        thread: &str,
        no: i64,
        (hour, minute): (u32, u32),
        value: Option<&str>,
        said: &[&str],
    ) {
        let start = at(hour, minute);
        // LEADのTurn 10だけは、始めと終わりが同じ分
        let end = at(hour, minute + u32::from((thread, no) != (LEAD, 10)));
        let made = "NULL, NULL, NULL";
        let person = |text: &str| format!("'user', '{text}', {made}");
        let input = match (thread, no) {
            (DIR, 1) => person("写真を整理するアプリを作りたい。"),
            (DIR, 9) => person("古い順にしてください。"),
            (DIR, 12) => person("並べ替えの初めの順は、新しい順にしてください。"),
            (LEAD, 7) => {
                person("写真の置き場所の鍵は token=made-up です。使い終わったら消します。")
            }
            (LEAD, 4) => format!("'request', NULL, '{DIR}', '{MSG}', NULL"),
            (WORK, 13) => format!("'question', NULL, '{LEAD}', '{ASKED}', NULL"),
            (LEAD, 10) => {
                "'wmh', '実装担当から、結果が届きました。', NULL, NULL, 'wmh:report/1'".into()
            }
            (LEAD, 11) => format!("'resume', NULL, {made}"),
            _ => person("続けて"),
        };
        let value = value.map_or("NULL".into(), |value| format!("'{value}'"));
        let mine = format!("thread_id = '{thread}' AND number = {no}");
        self.run(&format!(
            "INSERT INTO turns (thread_id, number, state, model, created_at)
                 VALUES ('{thread}', {no}, 'waiting', 'claude-opus-5-6', '{start}');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, from_thread, message_id, origin_ref, created_at)
                 VALUES ('{}', '{thread}', {no}, {input}, '{start}');
             UPDATE turn_inputs SET source_ai = '{ALLOW}', source_checked_at = '{start}', enforced_ai = '{ALLOW}'
                 WHERE origin_ref IS NOT NULL;
             UPDATE turns SET state = 'sent', sent_at = '{start}', tokens = '[\"t\"]', answer_order = {no}, ai = {value}
                 WHERE {mine};
             UPDATE turns SET received_at = '{start}' WHERE {mine};",
            self.id()
        ));
        for text in said {
            let sql = "INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES (?1, ?2, ?3, 'agent', ?4, ?5)";
            let time = if (thread, no) == (LEAD, 11) {
                &start
            } else {
                &end
            };
            let row = params![self.id(), thread, no, time, text];
            self.conn.execute(sql, row).unwrap();
        }
        if (thread, no) != (DIR, 9) {
            self.end(thread, no, end, false);
        }
    }

    fn end(&self, thread: &str, no: i64, at: String, stopped: bool) {
        let state = if stopped {
            "state = 'interrupted', why = 'stopped'"
        } else {
            "state = 'completed'"
        };
        self.run(&format!(
            "UPDATE turns SET {state}, ended_at = '{at}' WHERE thread_id = '{thread}' AND number = {no}"
        ));
    }

    /// 控えで待ちだったTurn。入力は、戻したときに新しい番号へ移してある
    fn restored(&self, no: i64) {
        let time = at(9, 30);
        self.run(&format!(
            "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{DIR}', {no}, 'waiting', '{time}');
             UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = '{time}'
                 WHERE thread_id = '{DIR}' AND number = {no};
             INSERT INTO lost_turns VALUES ('{DIR}', {no}, {no}, '{time}')"
        ));
    }

    pub fn event(&self, thread: &str, turn: i64, kind: &str, text: Option<&str>) {
        let sql = "INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
        let row = params![self.id(), thread, turn, kind, at(11, 1), text];
        self.conn.execute(sql, row).unwrap();
    }

    pub fn lost(&self, thread: &str, first: i64, last: i64) {
        let sql = "INSERT INTO lost_turns VALUES (?1, ?2, ?3, ?4)";
        self.conn
            .execute(sql, params![thread, first, last, at(12, 0)])
            .unwrap();
    }

    pub fn change(
        &self,
        seq: i64,
        kind: &str,
        thread: &str,
        first: Option<i64>,
        actor: Option<&str>,
        at: String,
    ) {
        let op = match seq {
            55 => "01QAP6CF80Z3W7K2N5T9B4H1RM",
            56 => "01QAP7QH50X8D2J6C0V4P9S3EG",
            57 => "01QAP85E30F1Y5M9R7A3W6Q2KT",
            _ => "01QAP8QZ00M6V3H9Q2E7J5S0YD",
        };
        let sql = "INSERT INTO changes (seq, type, thread_id, first_turn, actor, op_id, at)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
        let row = params![seq, kind, thread, first, actor, op, at];
        self.conn.execute(sql, row).unwrap();
    }
}
