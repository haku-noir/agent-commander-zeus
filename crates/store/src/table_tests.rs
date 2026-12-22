//! 表の制約の試験。部品を通さず、SQLを直接流しても破れないことを見る。
//!
//! `ACZ-` の番号は、docs/DETAIL.md 14章の決まり。

use rusqlite::Connection;

use crate::db::FORMS;

mod places;

/// 作業場所とProfileが入ったDB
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
             INSERT INTO profile_versions VALUES ('#p', 1, '', '{}', '{}', '[]', '{}', '@0');",
        );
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
}

/// `#名前` を26文字のIDに、`@数` を時刻にする
fn fill(sql: &str) -> String {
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
    let wanted = "meta profile_versions profiles repositories requests shared_instructions workspace_projects workspaces";
    let wanted: Vec<&str> = wanted.split_whitespace().collect();
    assert_eq!(db.names("table"), wanted);
    assert_eq!(wanted.len(), 8);
    let loose = "SELECT count(*) FROM pragma_table_list
                 WHERE schema = 'main' AND strict = 0 AND name NOT LIKE 'sqlite_%'";
    let loose: i64 = db.0.query_row(loose, [], |row| row.get(0)).unwrap();
    assert_eq!(loose, 0);
}
