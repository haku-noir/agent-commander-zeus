//! 一つのDBの中で、文字列を探して消す。今のDBと、控えを広げたDBの両方に使う。
//!
//! 探す列は、`marks.rs` の `ERASED` の一覧から決める。列を足したら、そこに足せば、ここでも探して消す。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Params, params};
use serde::Serialize;

use super::files::proof;
use super::needle::{Own, Secrets, Shape};
use super::told::Field;
use crate::StoreError;
use crate::ai::{Access, AiValue};
use crate::digest;
use crate::id::{ms_of, rfc3339};
use crate::marks::ERASED;
use crate::reapply::{at, blank, key};
use crate::results::Kept;

/// JSONの形でなければならない列
const JSON: &[(&str, &str)] = &[
    ("repositories", "push_refs"),
    ("profile_versions", "run"),
    ("profile_versions", "permissions"),
    ("profile_versions", "skills"),
    ("profile_versions", "context"),
    ("turn_inputs", "attachments"),
    ("events", "data"),
    ("notes", "content"),
    ("approvals", "subject"),
    ("approvals", "findings"),
    ("outbox", "input"),
    ("outbox", "result"),
    ("erasures", "outside"),
    ("erasures_elsewhere", "result"),
    ("settings", "value"),
];

/// 項目の名前をACZが決めた、JSONの列。`events.data` と `approvals.subject` の中には、道具の引数が入る
const OWN: &[(&str, &str, Own)] = &[
    ("repositories", "push_refs", Own::All),
    ("profile_versions", "run", Own::All),
    ("profile_versions", "permissions", Own::All),
    ("profile_versions", "skills", Own::All),
    ("profile_versions", "context", Own::All),
    ("turn_inputs", "attachments", Own::All),
    ("events", "data", Own::Top),
    ("notes", "content", Own::All),
    ("approvals", "subject", Own::Top),
    ("approvals", "findings", Own::All),
    ("outbox", "input", Own::All),
    ("outbox", "result", Own::All),
    ("erasures", "outside", Own::All),
    ("erasures_elsewhere", "result", Own::All),
    ("notifications", "body", Own::All),
    ("settings", "value", Own::All),
];

/// 行のThreadとTurnを読む式。Threadに付かない表は、ここにない
const TURN_OF: &[(&str, &str, &str)] = &[
    ("threads", "id", "NULL"),
    ("sessions", "thread_id", "NULL"),
    ("turns", "thread_id", "number"),
    ("turn_inputs", "thread_id", "turn"),
    ("messages", "from_thread", "from_turn"),
    ("events", "thread_id", "turn"),
    (
        "notes",
        "thread_id",
        "iif(written_thread IS NULL, written_turn, NULL)",
    ),
    ("given_items", "thread_id", "turn"),
    ("turn_files", "thread_id", "turn"),
    ("clearances", "thread_id", "NULL"),
    ("push_grants", "thread_id", "NULL"),
    ("approvals", "thread_id", "turn"),
    ("outbox", "thread_id", "NULL"),
    ("changes", "thread_id", "first_turn"),
    ("usage_records", "thread_id", "turn"),
    ("notifications", "thread_id", "NULL"),
    ("attachments", "thread_id", "NULL"),
];

/// 行を書いた時刻の列。ここにない表の行には、時刻がないか、書き換えた時刻が残らない
const WRITTEN: &[(&str, &str)] = &[
    ("turn_inputs", "created_at"),
    ("messages", "created_at"),
    ("events", "at"),
    ("notes", "at"),
    ("given_texts", "at"),
    ("approvals", "created_at"),
    ("profile_versions", "at"),
    ("shared_instructions", "at"),
    ("scan_words", "added_at"),
    ("tool_classes", "decided_at"),
    ("path_rules", "added_at"),
    ("outbox", "created_at"),
    // 変更の確認でも復元の確認でも、印を付けた時刻で扱う
    ("unsure_refs", "at"),
    ("changes", "at"),
    ("usage_records", "at"),
    ("notifications", "at"),
    ("attachments", "at"),
    ("browsers", "added_at"),
    ("settings", "updated_at"),
];

/// 見つかった所。文字列も、その前後の文も持たない
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Place {
    /// `acz:thread/…#turn=…` など。参照で指せない所なら `None`
    pub reference: Option<String>,
    pub table: String,
    /// 大きなツールの結果の全文は `result`、文章の添付の中身は `content`
    pub column: String,
    pub field: Field,
    /// 行の番号
    pub row: String,
    pub count: u64,
}

/// 守りに関わる設定のうち、消すと変わるもの
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Guard {
    pub table: String,
    pub row: String,
    pub effect: Effect,
    /// 守りが緩む。目立つように示す
    pub loosens: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// なくなる。検査で探す語、道具の分類、広げられない「送らない場所」
    Removed,
    /// 送らない場所を、上のフォルダへ広げる
    Widened { to: String },
    /// 中の文字列が置き換わる。緩むかどうかは分からない
    Changed,
}

/// 大きなツールの結果のうち、文字列を含むもの
#[derive(Debug)]
pub(super) struct Swap {
    pub(super) count: u64,
    /// 消した後の結果。全文を読めないファイルなら `None`
    pub(super) new: Option<Kept>,
    /// 当たった所の並びの照合値（[`proof`]）。全文を読めなければ `None`
    pub(super) proof: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct Swaps {
    /// 読んで確かめた結果
    pub(super) known: HashSet<[u8; 32]>,
    pub(super) hits: HashMap<[u8; 32], Swap>,
}

/// 文章の添付のうち、文字列を含むもの
#[derive(Debug, Clone, Default)]
pub(super) struct Paper {
    /// 中に当たった数。前に置き換え終えていれば0
    pub(super) count: u64,
    /// 今の、または置き換えた後の、大きさと照合値
    pub(super) bytes: u64,
    pub(super) digest: [u8; 32],
    /// 今のDBに行がある
    pub(super) in_row: bool,
}

pub(super) struct Finder<'a> {
    pub(super) secrets: &'a Secrets,
    keyed: Secrets,
    pub(super) swaps: &'a Swaps,
    pub(super) papers: &'a BTreeMap<String, Paper>,
}

/// 一つの所
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    table: &'static str,
    column: &'static str,
    field: Field,
    /// 行を指す列の値の、JSONの配列
    row: String,
    thread: Option<String>,
    turn: Option<i64>,
    count: u64,
}

#[derive(Debug, Default)]
pub(super) struct Found {
    hits: Vec<Hit>,
    /// 続いた発言の境目にまたがるもの。`events` の番号の並び
    runs: Vec<Vec<String>>,
}

/// 行を指す列
fn keys_of(table: &str) -> &'static [&'static str] {
    let mut all = ERASED.iter();
    let found = all.find(|(name, ..)| *name == table);
    found.map_or(&[], |(_, keys, _)| keys)
}

/// 照合値の列。文章ではないので、中を探さない
fn is_digest(column: &str) -> bool {
    column.ends_with("digest")
}

fn shape(table: &str, column: &str) -> Shape {
    let own = OWN.iter().find(|one| (one.0, one.1) == (table, column));
    Shape {
        json: JSON.contains(&(table, column)),
        own: own.map_or(Own::None, |(.., own)| *own),
    }
}

/// 照合キーのある、場所の名前
fn is_path(table: &str, column: &str) -> bool {
    column == "path" && matches!(table, "workspaces" | "path_rules")
}

impl Hit {
    fn row_name(&self) -> String {
        let row: Vec<serde_json::Value> = serde_json::from_str(&self.row).unwrap_or_default();
        let parts = row.iter().map(|part| match part {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        });
        parts.collect::<Vec<_>>().join("/")
    }

    fn reference(&self) -> Option<String> {
        let first = self.row_name();
        let first = first.split('/').next().unwrap_or_default();
        Some(match (&self.thread, self.turn, self.table) {
            (Some(thread), Some(turn), _) => format!("acz:thread/{thread}#turn={turn}"),
            (Some(thread), None, _) => format!("acz:thread/{thread}"),
            (None, _, "profiles" | "profile_versions") => format!("acz:profile/{first}"),
            (None, _, "workspaces") => format!("acz:workspace/{first}"),
            (None, _, "shared_instructions") if first != "null" => format!("acz:workspace/{first}"),
            _ => return None,
        })
    }

    fn place(&self) -> Place {
        Place {
            reference: self.reference(),
            table: self.table.to_owned(),
            column: self.column.to_owned(),
            field: self.field,
            row: self.row_name(),
            count: self.count,
        }
    }
}

impl Found {
    pub(super) fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    pub(super) fn places(&self) -> Vec<Place> {
        self.hits.iter().map(Hit::place).collect()
    }

    /// 見つかった所と、その行を書いた時刻
    pub(super) fn with_times(
        &self,
        conn: &Connection,
    ) -> Result<Vec<(Place, Option<String>)>, StoreError> {
        let mut all = vec![];
        for hit in &self.hits {
            let time = WRITTEN.iter().find(|(table, _)| *table == hit.table);
            let time = match time {
                None => None,
                Some((table, column)) => {
                    let sql = format!(
                        "SELECT {column} FROM {table} WHERE {}",
                        at("", keys_of(table))
                    );
                    let mut read = conn.prepare_cached(&sql)?;
                    read.query_row([&hit.row], |row| row.get(0)).optional()?
                }
            };
            all.push((hit.place(), time));
        }
        Ok(all)
    }

    /// 消した記録に書く場所。`events:12` のように、表と番号だけ
    pub(super) fn names(&self) -> BTreeSet<String> {
        let name = |hit: &Hit| format!("{}:{}", hit.table, hit.row_name());
        self.hits.iter().map(name).collect()
    }

    /// 消した行の更新番号を進める。前に読んだ番号で、古い文を書き戻せないようにするため
    pub(super) fn raise(&self, conn: &Connection) -> Result<(), StoreError> {
        let rows = self.hits.iter().filter_map(|hit| {
            let table = match hit.table {
                "profile_versions" => "profiles",
                table @ ("threads" | "workspaces" | "profiles" | "messages") => table,
                _ => return None,
            };
            let row = hit.row_name();
            Some((table, row.split('/').next()?.to_owned()))
        });
        for (table, id) in rows.collect::<BTreeSet<_>>() {
            let sql = format!("UPDATE {table} SET rev = rev + 1 WHERE id = ?1");
            conn.execute(&sql, [id])?;
        }
        Ok(())
    }

    /// 関わるThreadと、最初のTurn。Turnに関わらなければ `None`。消す前に呼ぶ
    pub(super) fn threads(
        &self,
        conn: &Connection,
    ) -> Result<BTreeMap<String, Option<i64>>, StoreError> {
        let mut found: BTreeMap<String, Option<i64>> = BTreeMap::new();
        let mut add = |thread: String, turn: Option<i64>| {
            let first = found.entry(thread).or_default();
            *first = [*first, turn].into_iter().flatten().min();
        };
        for hit in &self.hits {
            if let Some(thread) = &hit.thread {
                add(thread.clone(), hit.turn);
            }
            // 本文は一か所にあり、ほかのTurnが指している
            let users = match hit.table {
                "messages" => "SELECT thread_id, turn FROM turn_inputs WHERE message_id = ?1",
                "given_texts" => "SELECT thread_id, turn FROM given_items WHERE text_id = ?1",
                "attachments" => {
                    "SELECT thread_id, turn FROM turn_inputs AS i, json_each(i.attachments) AS a
                     WHERE a.value = ?1"
                }
                _ => continue,
            };
            let mut read = conn.prepare_cached(users)?;
            let mut rows = read.query([hit.row_name()])?;
            while let Some(row) = rows.next()? {
                add(row.get(0)?, row.get(1)?);
            }
        }
        // 消した会話は、もう `lost` と知らせてある
        let mut gone = conn.prepare("SELECT id FROM threads WHERE deleted_at IS NOT NULL")?;
        for thread in gone.query_map([], |row| row.get::<_, String>(0))? {
            found.remove(&thread?);
        }
        Ok(found)
    }
}

/// 値を入れてみて、制約に断られたら、なかったことにする
fn attempt(conn: &Connection, sql: &str, values: impl Params) -> Result<bool, StoreError> {
    conn.execute_batch("SAVEPOINT one")?;
    let done = conn
        .prepare_cached(sql)
        .and_then(|mut one| one.execute(values));
    match done {
        Ok(_) => {
            conn.execute_batch("RELEASE one")?;
            Ok(true)
        }
        Err(error)
            if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
        {
            conn.execute_batch("ROLLBACK TO one; RELEASE one")?;
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

/// 送らない場所の規則
struct PathRule {
    key: String,
    path: String,
    ai: AiValue,
    at: String,
}

impl<'a> Finder<'a> {
    pub(super) fn new(
        secrets: &'a Secrets,
        swaps: &'a Swaps,
        papers: &'a BTreeMap<String, Paper>,
    ) -> Self {
        Self {
            secrets,
            keyed: secrets.keyed(),
            swaps,
            papers,
        }
    }

    fn of(&self, column: &str) -> &Secrets {
        if column == "path_key" {
            &self.keyed
        } else {
            self.secrets
        }
    }

    /// 消せる列のすべてから探す
    pub(super) fn scan(&self, conn: &Connection) -> Result<Found, StoreError> {
        let mut found = Found::default();
        for (table, keys, columns) in ERASED {
            let columns: Vec<&'static str> =
                columns.iter().copied().filter(|c| !is_digest(c)).collect();
            if columns.is_empty() {
                continue;
            }
            let (_, thread, turn) = TURN_OF
                .iter()
                .find(|(name, ..)| name == table)
                .unwrap_or(&("", "NULL", "NULL"));
            let (more, order) = match *table {
                "events" => (", id, kind, result_digest", "ORDER BY thread_id, turn, seq"),
                "attachments" => (", id, digest", ""),
                _ => ("", ""),
            };
            let sql = format!(
                "SELECT {}, {thread}, {turn}, {}{more} FROM {table} AS t {order}",
                key("t", keys),
                columns.join(", ")
            );
            let mut read = conn.prepare(&sql)?;
            let mut rows = read.query([])?;
            let mut run = Run::default();
            while let Some(row) = rows.next()? {
                let kind: Option<String> = match *table {
                    "events" => row.get("kind")?,
                    _ => None,
                };
                let mut hit = |column, count| {
                    if count > 0 {
                        found.hits.push(Hit {
                            table,
                            column,
                            field: Field::of(table, column, kind.as_deref()),
                            row: row.get(0)?,
                            thread: row.get(1)?,
                            turn: row.get(2)?,
                            count,
                        });
                    }
                    Ok::<_, StoreError>(())
                };
                let mut whole = false;
                if *table == "events" {
                    let digest: Option<[u8; 32]> = row.get("result_digest")?;
                    if let Some(digest) = digest {
                        whole = self.swaps.known.contains(&digest);
                        if let Some(swap) = self.swaps.hits.get(&digest) {
                            whole = true;
                            hit("result", swap.count)?;
                        }
                    }
                    if digest.is_some() && !whole {
                        // 全文は失われている。残っている先頭と末尾を見る
                        whole = true;
                        let (head, tail): (String, String) =
                            (row.get("result_head")?, row.get("result_tail")?);
                        let cut = self.secrets.edges(&head, &tail).is_some();
                        hit("result", u64::from(cut))?;
                    }
                }
                if *table == "attachments" {
                    let id: String = row.get("id")?;
                    let digest: [u8; 32] = row.get("digest")?;
                    // 記録が、もう消した後の中身を指していれば、済んでいる
                    let paper = self.papers.get(&id).filter(|paper| paper.digest != digest);
                    hit("content", paper.map_or(0, |paper| paper.count))?;
                }
                for (n, column) in columns.iter().enumerate() {
                    if whole && column.starts_with("result_") {
                        continue;
                    }
                    let Some(text) = text_at(row, 3 + n)? else {
                        continue;
                    };
                    let count = if is_path(table, column) {
                        self.keyed.in_path(text).len() as u64
                    } else {
                        self.of(column).count(text, shape(table, column))
                    };
                    hit(column, count)?;
                }
                if let Some(kind) = kind {
                    let text: Option<String> = row.get("text").unwrap_or_default();
                    let here = (row.get(1)?, row.get(2)?);
                    run.next(self.secrets, &mut found, here, kind, row.get("id")?, text);
                }
            }
            run.end(self.secrets, &mut found);
        }
        Ok(found)
    }

    /// 当たった所ごとの照合値（[`proof`]）。DBの外に置いた結果と添付は、DBより先に変わるので、含めない
    pub(super) fn proofs(
        &self,
        conn: &Connection,
        found: &Found,
    ) -> Result<Vec<String>, StoreError> {
        let mut all = BTreeSet::new();
        for hit in &found.hits {
            if matches!(hit.column, "result" | "content") {
                continue;
            }
            let (table, column) = (hit.table, hit.column);
            let sql = format!(
                "SELECT {column} FROM {table} WHERE {}",
                at("", keys_of(table))
            );
            let mut read = conn.prepare_cached(&sql)?;
            let mut rows = read.query([&hit.row])?;
            while let Some(row) = rows.next()? {
                let text = text_at(row, 0)?.unwrap_or_default();
                let spots = if is_path(table, column) {
                    self.keyed.in_path(text)
                } else {
                    self.of(column).spots(text, shape(table, column))
                };
                if !spots.is_empty() {
                    all.insert(proof(&(table, column, &hit.row, spots))?);
                }
            }
        }
        for run in &found.runs {
            let texts = texts_of(conn, run)?;
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            all.insert(proof(&(run, self.secrets.across(&texts)))?);
        }
        Ok(all.into_iter().collect())
    }

    /// 文字列の入らないはずの列で、偶然に重なっている所。ACZの決めた言葉や番号なので、消せない
    pub(super) fn fixed(&self, conn: &Connection) -> Result<Vec<(String, u64)>, StoreError> {
        let sql = "SELECT s.name, c.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
                   WHERE s.type = 'table' AND s.name NOT LIKE 'sqlite_%' AND c.type = 'TEXT' AND c.hidden = 0";
        let mut read = conn.prepare(sql)?;
        let all = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let all: Vec<(String, String)> = all.collect::<Result<_, _>>()?;
        let mut found = vec![];
        for (table, column) in all {
            let erased = ERASED
                .iter()
                .any(|(name, _, columns)| *name == table && columns.contains(&column.as_str()));
            if erased {
                continue;
            }
            let sql = format!("SELECT {column} FROM {table} WHERE {column} IS NOT NULL");
            let mut read = conn.prepare(&sql)?;
            let mut rows = read.query([])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                count += self
                    .secrets
                    .count(text_at(row, 0)?.unwrap_or_default(), false);
            }
            if count > 0 {
                found.push((format!("{table}.{column}"), count));
            }
        }
        // ACZの決めた項目の名前
        for (table, column, _) in OWN {
            let mut read = conn.prepare(&format!("SELECT {column} FROM {table}"))?;
            let mut rows = read.query([])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                let text = text_at(row, 0)?.unwrap_or_default();
                count += self.secrets.count_own(text, shape(table, column));
            }
            if count > 0 {
                found.push((format!("{table}.{column}"), count));
            }
        }
        Ok(found)
    }

    /// 消すと変わる守り
    pub(super) fn guards(
        &self,
        conn: &Connection,
        found: &Found,
    ) -> Result<Vec<Guard>, StoreError> {
        let mut guards = vec![];
        let mut add = |table: &str, row: String, effect, loosens| {
            let table = table.to_owned();
            guards.push(Guard {
                table,
                row,
                effect,
                loosens,
            });
        };
        for hit in &found.hits {
            let row = hit.row_name();
            match (hit.table, hit.column) {
                ("scan_words", _) => add(hit.table, row, Effect::Removed, true),
                ("profile_versions", "permissions") | ("settings", _) => {
                    add(hit.table, row, Effect::Changed, false);
                }
                ("tool_classes", _) => {
                    let sql =
                        "SELECT 1 FROM tool_classes WHERE decided_at = ?1 AND class = 'external'";
                    let external = conn.prepare_cached(sql)?.exists([&row])?;
                    add(hit.table, row, Effect::Removed, external);
                }
                _ => {}
            }
        }
        for rule in self
            .path_rules(conn)?
            .iter()
            .filter(|rule| self.names_it(rule))
        {
            let (effect, loosens) = match self.wider(&rule.path).filter(|_| rule.ai.denies()) {
                Some((to, _)) => (Effect::Widened { to }, false),
                None => (Effect::Removed, rule.ai.denies()),
            };
            add("path_rules", rule.at.clone(), effect, loosens);
        }
        guards.sort();
        guards.dedup();
        Ok(guards)
    }

    fn path_rules(&self, conn: &Connection) -> Result<Vec<PathRule>, StoreError> {
        let mut read = conn.prepare("SELECT path_key, path, ai, added_at FROM path_rules")?;
        let all = read.query_map([], |row| {
            let ai: String = row.get(2)?;
            Ok(PathRule {
                key: row.get(0)?,
                path: row.get(1)?,
                // 読めない値は、どこにも送れないものとして扱う
                ai: ai.parse().unwrap_or_else(|_| AiValue::closed()),
                at: row.get(3)?,
            })
        })?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    fn names_it(&self, rule: &PathRule) -> bool {
        !self.keyed.in_path(&rule.path).is_empty() || self.keyed.count(&rule.key, false) > 0
    }

    /// 文字列より手前で終わる、いちばん近い上のフォルダと、その照合キー。文字列に区切りが入っていると、
    /// 上のフォルダに、文字列の前半だけが残ることがあるので、含まないだけでは足りない
    fn wider(&self, path: &str) -> Option<(String, String)> {
        let start = self.keyed.in_path(path);
        let start = start.first().map_or(path.len(), |hit| hit.start);
        let whole = acz_os_platform::workspace_path_key(path);
        let start_of_key = self.keyed.first(&whole).unwrap_or(whole.len());
        let mut all = std::path::Path::new(path).ancestors().skip(1);
        all.find_map(|up| {
            let up = up.to_str().filter(|up| !up.is_empty())?;
            let key = acz_os_platform::workspace_path_key(up);
            let clean = up.len() <= start && key.len() <= start_of_key;
            clean.then(|| (up.to_owned(), key))
        })
    }
}

/// 続いた発言の文
fn texts_of(conn: &Connection, ids: &[String]) -> Result<Vec<String>, StoreError> {
    let mut read = conn.prepare_cached("SELECT text FROM events WHERE id = ?1")?;
    let texts = ids.iter().map(|id| read.query_row([id], |row| row.get(0)));
    Ok(texts.collect::<Result<_, _>>()?)
}

/// 列の文字列。写さずに読む
fn text_at<'r>(row: &'r rusqlite::Row<'_>, at: usize) -> Result<Option<&'r str>, StoreError> {
    let read = row.get_ref(at)?.as_str_or_null();
    read.map_err(|error| rusqlite::Error::from(error).into())
}

/// 同じTurnの、同じ種類の発言。プロバイダが、一つの発言を分けて知らせることがある。間に、使用量や考えたこと
/// など、ほかの記録が入っていてもつなぐ
#[derive(Default)]
struct Run {
    /// ThreadとTurn
    here: Option<(String, i64)>,
    /// 種類ごとの、番号と文
    all: BTreeMap<String, Vec<(String, String)>>,
}

impl Run {
    fn next(
        &mut self,
        secrets: &Secrets,
        found: &mut Found,
        here: (String, i64),
        kind: String,
        id: String,
        text: Option<String>,
    ) {
        if self.here.as_ref() != Some(&here) {
            self.end(secrets, found);
            self.here = Some(here);
        }
        if let Some(text) = text.filter(|_| kind != "tool_result") {
            self.all.entry(kind).or_default().push((id, text));
        }
    }

    fn end(&mut self, secrets: &Secrets, found: &mut Found) {
        let Some((thread, turn)) = self.here.take() else {
            return;
        };
        for (kind, all) in std::mem::take(&mut self.all) {
            let texts: Vec<&str> = all.iter().map(|(_, text)| text.as_str()).collect();
            let parts = secrets.across(&texts);
            if parts.iter().all(Vec::is_empty) {
                continue;
            }
            for ((id, _), parts) in all.iter().zip(&parts) {
                if !parts.is_empty() {
                    found.hits.push(Hit {
                        table: "events",
                        column: "text",
                        field: Field::of("events", "text", Some(&kind)),
                        row: serde_json::json!([id]).to_string(),
                        thread: Some(thread.clone()),
                        turn: Some(turn),
                        count: parts.len() as u64,
                    });
                }
            }
            found.runs.push(all.into_iter().map(|(id, _)| id).collect());
        }
    }
}

impl Finder<'_> {
    /// 見つかった所を消す。口（`erase_gate`）を開け、一つのトランザクションの中で呼ぶ。
    /// 操作IDの記録の照合値は、どれが関わるか分からないので、すべて空にする
    pub(super) fn erase(
        &self,
        conn: &Connection,
        found: &Found,
        at: &str,
    ) -> Result<Vec<Wide>, StoreError> {
        conn.execute(
            "UPDATE requests SET digest = NULL WHERE digest IS NOT NULL",
            [],
        )?;
        let mut files = BTreeSet::new();
        for hit in &found.hits {
            #[cfg(test)]
            if super::skipped(hit.table, hit.column) {
                continue;
            }
            match (hit.table, hit.column) {
                ("events", "result") => self.swap(conn, hit)?,
                ("attachments", "content") | ("path_rules", _) => {}
                ("scan_words" | "tool_classes", column) => self.drop_rows(conn, hit, column)?,
                ("turn_files", _) => _ = files.insert(hit.row.as_str()),
                ("given_texts", _) => self.given_text(conn, hit)?,
                ("workspaces", "path" | "path_key") => self.workspace(conn, hit)?,
                (table, column) => self.cell(conn, table, column, &hit.row)?,
            }
        }
        for row in files {
            self.turn_files(conn, row)?;
        }
        for run in &found.runs {
            self.run(conn, run)?;
        }
        for (id, paper) in self.papers {
            let sql =
                "UPDATE attachments SET bytes = ?2, digest = ?3 WHERE id = ?1 AND digest <> ?3";
            conn.execute(sql, params![id, paper.bytes as i64, paper.digest])?;
        }
        self.widen(conn, at)
    }

    /// 候補を順に入れてみて、入ったものを使う。どれも入らなければ、列ごと決まった値にする
    fn put(
        &self,
        conn: &Connection,
        table: &str,
        column: &str,
        row: &str,
        mut all: Vec<String>,
    ) -> Result<(), StoreError> {
        let here = at("", keys_of(table));
        if (table, column) == ("profiles", "name") {
            // 一意の列。同じになったら、番号を足して分ける
            let id: Vec<String> = serde_json::from_str(row)?;
            let both = |one: String| [one.clone(), format!("{one} {}", id[0])];
            all = all.into_iter().flat_map(both).collect();
        }
        let sql = format!("UPDATE {table} SET {column} = ?2 WHERE {here}");
        for one in all {
            if attempt(conn, &sql, params![row, one])? {
                return Ok(());
            }
        }
        let sql = format!(
            "UPDATE {table} SET {column} = {} WHERE {here}",
            blank(table, column)
        );
        conn.execute(&sql, [row])?;
        Ok(())
    }

    fn cell(
        &self,
        conn: &Connection,
        table: &str,
        column: &str,
        row: &str,
    ) -> Result<(), StoreError> {
        let sql = format!(
            "SELECT {column} FROM {table} WHERE {}",
            at("", keys_of(table))
        );
        let text: Option<String> = conn
            .prepare_cached(&sql)?
            .query_row([row], |row| row.get(0))?;
        let Some(text) = text else { return Ok(()) };
        let shape = shape(table, column);
        let all = self.of(column).erased(&text, shape);
        // 続いた発言の境目だけに当たったものは、後でまとめて消す
        if all.is_empty() && self.of(column).count(&text, shape) == 0 {
            return Ok(());
        }
        self.put(conn, table, column, row, all)
    }

    /// 作業場所の、場所と照合キー。そろえて変えないと、その場所を引けなくなる
    fn workspace(&self, conn: &Connection, hit: &Hit) -> Result<(), StoreError> {
        let id = hit.row_name();
        let sql = "SELECT path FROM workspaces WHERE id = ?1";
        let path: String = conn.query_row(sql, [&id], |row| row.get(0))?;
        let all = self.keyed.erased_path(&path).into_iter();
        // キーだけに当たったら、場所から作り直す。それでも当たるなら、番号だけの名前にする
        let own = all.filter(|one| !one.is_empty());
        let both = own.flat_map(|one| [one.clone(), format!("{one} {id}")]);
        for one in both.chain([format!("■ {id}"), id.clone()]) {
            let key = acz_os_platform::workspace_path_key(&one);
            let clean = self.keyed.count(&key, false) == 0;
            let sql = "UPDATE workspaces SET path = ?2, path_key = ?3 WHERE id = ?1";
            if clean && attempt(conn, sql, params![id, one, key])? {
                break;
            }
        }
        Ok(())
    }

    /// 名前そのものが秘密なので、行を消す
    fn drop_rows(&self, conn: &Connection, hit: &Hit, column: &str) -> Result<(), StoreError> {
        let sql = format!("SELECT {column} FROM {}", hit.table);
        let mut read = conn.prepare(&sql)?;
        let all = read.query_map([], |row| row.get(0))?;
        let all: Vec<String> = all.collect::<Result<_, _>>()?;
        let sql = format!("DELETE FROM {} WHERE {column} = ?1", hit.table);
        for one in all.iter().filter(|one| self.secrets.count(one, false) > 0) {
            conn.execute(&sql, [one])?;
        }
        Ok(())
    }

    fn turn_files(&self, conn: &Connection, row: &str) -> Result<(), StoreError> {
        let here = at("", &["thread_id", "turn"]);
        let mut read = conn.prepare_cached(&format!("SELECT path FROM turn_files WHERE {here}"))?;
        let all = read.query_map([row], |row| row.get(0))?;
        let all: Vec<String> = all.collect::<Result<_, _>>()?;
        for path in all {
            let new = self.secrets.erased(&path, false);
            let Some(new) = new.first() else { continue };
            let sql = format!("UPDATE turn_files SET path = ?2 WHERE {here} AND path = ?3");
            // 同じ名前になったら、一つにまとめる
            if !attempt(conn, &sql, params![row, new, path])? {
                let sql = format!("DELETE FROM turn_files WHERE {here} AND path = ?2");
                conn.execute(&sql, params![row, path])?;
            }
        }
        Ok(())
    }

    /// 引き継ぎ文。照合値も直し、同じ文になったら一つにまとめる
    fn given_text(&self, conn: &Connection, hit: &Hit) -> Result<(), StoreError> {
        let id = hit.row_name();
        let sql = "SELECT text FROM given_texts WHERE id = ?1";
        let text: String = conn.query_row(sql, [&id], |row| row.get(0))?;
        let new = self.secrets.erased(&text, false);
        let new = new.first().map_or("", String::as_str);
        let digest = digest::of(new.as_bytes());
        let sql = "SELECT id FROM given_texts WHERE digest = ?1 AND id <> ?2";
        let same: Option<String> = conn
            .query_row(sql, params![digest, id], |row| row.get(0))
            .optional()?;
        if let Some(same) = same {
            let sql = "UPDATE given_items SET text_id = ?1 WHERE text_id = ?2";
            conn.execute(sql, [&same, &id])?;
            conn.execute("DELETE FROM given_texts WHERE id = ?1", [&id])?;
        } else {
            let sql = "UPDATE given_texts SET text = ?2, digest = ?3 WHERE id = ?1";
            conn.execute(sql, params![id, new, digest])?;
        }
        Ok(())
    }

    /// 大きなツールの結果を、消した後のものに替える
    fn swap(&self, conn: &Connection, hit: &Hit) -> Result<(), StoreError> {
        let id = hit.row_name();
        let sql =
            "SELECT result_digest, result_head, result_tail, result_size FROM events WHERE id = ?1";
        let (digest, head, tail, size): ([u8; 32], String, String, i64) =
            conn.query_row(sql, [&id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
        let sql =
            "UPDATE events SET text = ?2, result_head = ?3, result_tail = ?4, result_size = ?5,
                       result_digest = ?6 WHERE id = ?1";
        let new = self
            .swaps
            .hits
            .get(&digest)
            .and_then(|swap| swap.new.as_ref());
        if let Some(new) = new {
            let (text, head, tail, size, digest) = new.columns();
            conn.execute(sql, params![id, text, head, tail, size, digest])?;
            return Ok(());
        }
        // 全文は失われたまま。元の照合値も残さない
        let edges = self.secrets.edges(&head, &tail).unwrap_or((head, tail));
        let lost = digest::of(&[&digest[..], id.as_bytes()].concat());
        let lost = digest::of(&lost);
        conn.execute(
            sql,
            params![id, None::<String>, edges.0, edges.1, size, lost],
        )?;
        Ok(())
    }

    fn run(&self, conn: &Connection, ids: &[String]) -> Result<(), StoreError> {
        let texts = texts_of(conn, ids)?;
        let parts = self
            .secrets
            .across(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        for ((id, text), parts) in ids.iter().zip(&texts).zip(parts) {
            if !parts.is_empty() {
                let row = serde_json::json!([id]).to_string();
                let all = self.secrets.replaced(text, &parts);
                self.put(conn, "events", "text", &row, all)?;
            }
        }
        Ok(())
    }

    /// 送らない場所を、文字列を含まない、いちばん近い上のフォルダへ広げる。広げられなければ消す。
    ///
    /// 広げた先の値は、そこと、その上と下にある規則のどれよりも緩くしない。重なる規則のうち、近い方、遠い方、
    /// 最も厳しいもののどれを使う読み方でも、前に送れなかった場所が送れるようにはならない
    fn widen(&self, conn: &Connection, at: &str) -> Result<Vec<Wide>, StoreError> {
        let rules = self.path_rules(conn)?;
        let mut wider: BTreeMap<String, (String, AiValue)> = BTreeMap::new();
        for rule in rules.iter().filter(|rule| self.names_it(rule)) {
            conn.execute("DELETE FROM path_rules WHERE path_key = ?1", [&rule.key])?;
            // 何も止めない規則は、広げると、上の規則を緩めることがある
            let Some((path, key)) = self.wider(&rule.path).filter(|_| rule.ai.denies()) else {
                continue;
            };
            let ai = rules
                .iter()
                .filter(|one| one.ai.denies() && (within(&one.key, &key) || within(&key, &one.key)))
                .fold(rule.ai.clone(), |ai, one| ai.strictest(&one.ai));
            let known = wider.entry(key).or_insert_with(|| (path, ai.clone()));
            known.1 = known.1.strictest(&ai);
        }
        let first = ms_of(at).unwrap_or(0);
        let mut made = vec![];
        for (n, (key, (path, ai))) in wider.into_iter().enumerate() {
            // 消した印は、足した時刻で行を指すので、同じ時刻にしない
            let at = rfc3339(first + n as u64);
            conn.execute(
                "INSERT INTO path_rules (path_key, path, ai, added_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (path_key) DO UPDATE SET ai = excluded.ai",
                params![key, path, ai, at],
            )?;
            made.push(Wide { key, path, ai });
        }
        Ok(made)
    }

    /// 控えの後の印に書いた、広げた先。後から消す文字列が、これに当たることもある
    pub(super) fn in_mark(&self, wide: &Wide) -> bool {
        !self.keyed.in_path(&wide.path).is_empty() || self.keyed.count(&wide.key, false) > 0
    }

    /// 印の中の場所を、さらに上へ広げる。広げられなければ `None`
    pub(super) fn wider_mark(&self, wide: &Wide) -> Option<Wide> {
        let (path, key) = self.wider(&wide.path)?;
        let ai = wide.ai.clone();
        Some(Wide { key, path, ai })
    }
}

/// 広げた「送らない場所」。控えから戻した後にも残すため、印にも書く
#[derive(Debug, Clone)]
pub(super) struct Wide {
    pub(super) key: String,
    pub(super) path: String,
    pub(super) ai: AiValue,
}

/// `key` が、`folder` か、その中にあるか
pub(crate) fn within(key: &str, folder: &str) -> bool {
    let rest = key.strip_prefix(folder.trim_end_matches('/'));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl AiValue {
    /// 送れないプロバイダがあるか
    pub fn denies(&self) -> bool {
        self.all() == Access::Deny || self.except().any(|(_, access)| access == Access::Deny)
    }
}
