//! 表の制約の試験。部品を通さず、SQLを直接流しても破れないことを見る。
//!
//! `ACZ-` の番号は、docs/DETAIL.md 14章の決まり。

use rusqlite::Connection;

use crate::db::FORMS;

mod ai;
pub(crate) mod erasing;
mod exporting;
mod given;
mod holes;
mod marking;
mod outside;
mod permits;
mod places;
mod ranges;
mod reapplying;
mod records;
mod talk;
mod whole;

/// 作業場所、Profile、三つのThread（a、b、c）が入ったDB
struct Db(Connection);

impl Db {
    fn new() -> Self {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        conn.execute_batch(FORMS[0]).unwrap();
        let db = Self(conn);
        db.accept(
            "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                 VALUES ('#w', '写真', 'folder', '<場所>', '<場所>', '@0');
             INSERT INTO profiles (id, name, created_at) VALUES ('#p', 'リード', '@0');
             INSERT INTO profile_versions VALUES ('#p', 1, '', '', '{}', '{}', '[]', '{}', '@0');",
        );
        for id in ["a", "b", "c"] {
            db.accept(&format!(
                "INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
                 VALUES ('#{id}', '題', '#w', '#p', '{{\"all\":\"allow\"}}', '@0')"
            ));
        }
        db
    }

    fn run(&self, sql: &str) -> rusqlite::Result<()> {
        let done = self.0.execute_batch(&fill(sql));
        if !self.0.is_autocommit() {
            self.0.execute_batch("ROLLBACK").unwrap();
        }
        done
    }

    #[track_caller]
    fn accept(&self, sql: &str) {
        if let Err(error) = self.run(sql) {
            panic!("通るはず: {error}\n{sql}");
        }
    }

    /// 断られ、わけに `reason` を含み、何も変わらないこと
    #[track_caller]
    fn refuse(&self, reason: &str, sql: &str) {
        let before = self.dump();
        match self.run(sql) {
            Ok(()) => panic!("断るはず: {sql}"),
            Err(error) => assert!(error.to_string().contains(reason), "{error}\n{sql}"),
        }
        assert_eq!(self.dump(), before, "変わった: {sql}");
    }

    /// `(わけ, SQL)` のどれも断ること
    #[track_caller]
    fn refuse_all(&self, cases: &[(&str, &str)]) {
        for (reason, sql) in cases {
            self.refuse(reason, sql);
        }
    }

    /// 表（table）かトリガー（trigger）の名前
    fn names(&self, kind: &str) -> Vec<String> {
        let sql = "SELECT name FROM sqlite_schema WHERE type = ?1 AND name NOT LIKE 'sqlite_%'
                   ORDER BY name";
        let mut names = self.0.prepare(sql).unwrap();
        let names = names.query_map([kind], |row| row.get(0)).unwrap();
        names.map(Result::unwrap).collect()
    }

    fn dump(&self) -> Vec<String> {
        let mut all = vec![];
        for table in self.names("table") {
            let mut rows = self.0.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let width = rows.column_count();
            let mut rows = rows.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let cells: Vec<_> = (0..width).map(|at| row.get_ref_unwrap(at)).collect();
                all.push(format!("{table} {cells:?}"));
            }
        }
        all
    }

    /// 相手から読んだ値と、使う値を、別々に持つこと。`row` は、参照があり、まだ値のない行
    #[track_caller]
    fn keeps_two_values(&self, table: &str, row: &str) {
        let (allow, deny) = ("{\"all\":\"allow\"}", "{\"all\":\"deny\"}");
        let set = |set: &str| format!("UPDATE {table} SET {set} WHERE {row}");
        let read =
            |value: &str, at: &str| format!("source_ai = '{value}', source_checked_at = '{at}'");

        // 読んだ値があるのに、使う値を決めないままにはできない。使う値だけを厳しくすることはできる
        self.refuse("read_value_is_enforced", &set(&read(deny, "@5")));
        self.accept(&set(&format!("enforced_ai = '{deny}'")));
        self.refuse("消せない", &set("enforced_ai = NULL"));
        self.accept(&set(&read(deny, "@5")));

        // 相手が控えから戻って緩んだ値を読んでも、使う値は残る
        self.accept(&set(&read(allow, "@6")));
        let sql = format!("SELECT source_ai, enforced_ai FROM {table} WHERE {row}");
        let kept: (String, String) = self
            .0
            .query_row(&fill(&sql), [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        assert_eq!((kept.0.as_str(), kept.1.as_str()), (allow, deny));

        // どちらも、確かめたことがない形には戻せない
        self.refuse(
            "消せない",
            &set("source_ai = NULL, source_checked_at = NULL"),
        );
        self.refuse(
            "消せない",
            &set("source_ai = NULL, source_checked_at = NULL, enforced_ai = NULL"),
        );
        self.refuse("source_value_has_time", &set("source_checked_at = NULL"));
        self.refuse("json_extract(source_ai", &set("source_ai = '{}'"));
        self.refuse("json_extract(enforced_ai", &set("enforced_ai = '{}'"));
    }

    /// 待ちのTurnと、利用者の入力 `i<Thread><番号>`
    #[track_caller]
    fn waiting(&self, thread: &str, number: u32) {
        self.accept(&format!(
            "INSERT INTO turns (thread_id, number, state, created_at)
                 VALUES ('#{thread}', {number}, 'waiting', '@1');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
                 VALUES ('#i{thread}{number}', '#{thread}', {number}, 'user', '入力', '@1');"
        ));
    }

    /// 送信済みで、受領済みのTurn
    #[track_caller]
    fn answering(&self, thread: &str, number: u32) {
        self.waiting(thread, number);
        self.accept(&format!(
            "{SEND} WHERE thread_id = '#{thread}' AND number = {number}"
        ));
        self.accept(&format!(
            "{RECEIVE} WHERE thread_id = '#{thread}' AND number = {number}"
        ));
    }

    #[track_caller]
    fn completed(&self, thread: &str, number: u32) {
        self.answering(thread, number);
        self.accept(&format!(
            "{COMPLETE} WHERE thread_id = '#{thread}' AND number = {number}"
        ));
    }

    /// 入力の入った待ちのTurnを、完了まで進める
    #[track_caller]
    fn completed_as_is(&self, thread: &str, number: u32) {
        for update in [SEND, RECEIVE, COMPLETE] {
            self.accept(&format!(
                "{update} WHERE thread_id = '#{thread}' AND number = {number}"
            ));
        }
    }

    /// Threadごとに終わったTurnが一つあり、aからbへの依頼 `m` がある
    fn with_request() -> Self {
        let db = Self::new();
        ["a", "b", "c"].iter().for_each(|id| db.completed(id, 1));
        db.accept(&message("m", "request", "a", "b", "", ""));
        db
    }
}

const SEND: &str =
    "UPDATE turns SET state = 'sent', sent_at = '@2', tokens = '[\"x\"]', prep_id = NULL,
         answer_order = (SELECT ifnull(max(answer_order), 0) + 1 FROM turns AS other
                         WHERE other.thread_id = turns.thread_id)";
const RECEIVE: &str = "UPDATE turns SET received_at = '@3'";
const COMPLETE: &str = "UPDATE turns SET state = 'completed', ended_at = '@4'";

/// 1番目のTurnで書いたメッセージ。`columns` と `values` で列を足す
fn message(id: &str, kind: &str, from: &str, to: &str, columns: &str, values: &str) -> String {
    let (stage, ending, closed) = match kind {
        "notice" => ("closed", "'notice'", "'@5'"),
        "reply" => ("closed", "NULL", "'@5'"),
        _ => ("open", "NULL", "NULL"),
    };
    format!(
        "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads, stage,
             ending, closed_at, created_at{columns})
         VALUES ('#{id}', '{kind}', '#{from}', 1, '#{from}', '#{to}', '本文', 0, '{stage}', {ending}, {closed},
             '@5'{values})"
    )
}

/// `#名前` を26文字のIDに、`@数` を時刻にする
pub(crate) fn fill(sql: &str) -> String {
    let mut parts = sql.split_inclusive(['#', '@']);
    let mut out = String::new();
    let mut mark = None;
    for part in &mut parts {
        let (text, next) = match part.strip_suffix(['#', '@']) {
            Some(text) => (text, part.chars().last()),
            None => (part, None),
        };
        let end = text
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(text.len());
        match mark {
            Some('#') => out += &format!("{:0>26}", &text[..end]),
            Some(_) => out += &format!("2030-01-01T00:00:{:0>2}.000Z", &text[..end]),
            None => out += &text[..end],
        }
        out += &text[end..];
        mark = next;
    }
    out
}

#[test]
fn every_table_of_the_design_is_there_and_strict() {
    let db = Db::new();
    let wanted =
        "approvals attachments awaited browsers changes clearances delivered erase_gate erasures erasures_elsewhere events
        feed_positions fork_gate given_items given_texts lost_turns messages meta notes notifications outbox
        path_rules profile_versions profiles push_grants repositories requests scan_words sessions
        settings shared_instructions thread_actors thread_holds thread_pairs threads tool_classes
        turn_files turn_inputs turns unsure_refs usage_records value_moves workspace_projects workspaces";
    let wanted: Vec<&str> = wanted.split_whitespace().collect();
    assert_eq!(db.names("table"), wanted);
    assert_eq!(wanted.len(), 44);
    let loose = "SELECT count(*) FROM pragma_table_list
                 WHERE schema = 'main' AND strict = 0 AND name NOT LIKE 'sqlite_%'";
    let loose: i64 = db.0.query_row(loose, [], |row| row.get(0)).unwrap();
    assert_eq!(loose, 0);
}
