//! 控えから広げたDBを、書き戻す前に直す（docs/DETAIL.md 11章「ACZを戻すとき」の1〜4）。
//!
//! 直すのは広げた写しだけで、今のDBは変えない。`main` が写しで、今のDBが読めれば `now` の名前でつなぐ。
//! 全部を一つのトランザクションで行う。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ai::AiValue;
use crate::id::{Ids, ms_of, rfc3339};
use crate::marks::{ACTORS, ERASED, Guarded, Mark, Redaction, VALUES, with_origins};
use crate::turns::{
    APPROVAL_MODE, APPROVAL_MODES, CheckList, PASS_NAMES, Redo, TurnError, common_names, mode_rank,
    narrowed, rewind_redo,
};
use crate::{StoreError, Ulid, erased};

/// 消した文の代わりに置く文字
pub(crate) const SIGN: &str = "［消去］";
/// 長さの上限を超えるときに置く文字
pub(crate) const SHORT_SIGN: &str = "■";

/// 当て直したこと。後で緩めたものも、厳しいまま戻っていることがあるので、利用者に示す
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Reapplied {
    /// AIに送ってよいかの値を、厳しい方にした。`table` は、会話（threads）、Turn（turns）、入力
    /// （turn_inputs）、渡したもの（given_items）、依頼（messages。`thread` は宛先）のどれか
    Value {
        table: String,
        thread: String,
        turn: Option<u64>,
        ai: String,
    },
    /// 会話を消した
    Talk { thread: String },
    /// 控えの後の巻き戻しで、取り消し済みにしたTurn
    Rewound { thread: String, turns: Vec<u64> },
    /// 文を消した。`columns` が空なら、行ごと
    Erased {
        table: String,
        row: String,
        columns: Vec<String>,
    },
    /// リポジトリを凍結した
    Frozen { repository: String },
    /// リポジトリのpushを禁止した
    PushDenied { repository: String },
    /// 覚えたブラウザを外した
    Browser { id: String },
    /// 今のDBから引き継いだ、守りに関わる設定の数
    Settings { table: String, count: u64 },
    /// 控えの後に登録したか、ほかの会話へ移っていた担当。控えの時点の結び付きに戻してある。`thread` は、戻した後に
    /// 使っている会話で、なければ空いている。`was` は、戻す前に使っていた会話で、もうないことがある
    Actor {
        actor: String,
        thread: Option<String>,
        was: Option<String>,
    },
}

impl Reapplied {
    /// 同じ種類で、同じ表のものか
    pub(crate) fn alike(&self, other: &Self) -> bool {
        let table = |of: &Self| match of {
            Self::Value { table, .. } | Self::Erased { table, .. } => Some(table.clone()),
            _ => None,
        };
        std::mem::discriminant(self) == std::mem::discriminant(other) && table(self) == table(other)
    }
}

/// 直した結果
#[derive(Debug, Default)]
pub(crate) struct Fixed {
    pub(crate) reapplied: BTreeSet<Reapplied>,
    /// 変わっていたことしか分からない設定の表
    pub(crate) changed: BTreeSet<String>,
    /// 区分と方針を選び直すリポジトリ
    pub(crate) repositories: BTreeSet<String>,
    /// 当て直したことの、印の形
    pub(crate) marks: Vec<Mark>,
    /// そのうち、元の今の値から決めたもの。`backup/` の印には、まだない
    pub(crate) spread: Vec<Mark>,
    /// 控えの後の消去。戻した控えに、もう残っていなくても、消したことを知らせる
    pub(crate) redactions: Vec<Redaction>,
}

/// ほかの製品の対象を指す列
const SOURCES: &[(&str, &str)] = &[
    ("given_items", "ref"),
    ("turn_inputs", "origin_ref"),
    ("messages", "task_ref"),
];

pub(crate) struct Fix<'a> {
    pub(crate) copy: &'a Connection,
    pub(crate) ids: &'a mut Ids,
    pub(crate) at: &'a str,
    /// 今のDBがつないであり、最新だと確かめてある。中身を写してよい
    pub(crate) now: bool,
    /// 今のDBがつないである。古いかもしれないので、中身は写さず、そこに残る厳しさだけを使う
    pub(crate) seen: bool,
    /// 今のDBにある、最も大きい番号。これより前にできた行は、今のDBが知っているはず
    pub(crate) newest: Option<Ulid>,
    /// 控えを取ってから、一度も戻していない。今のDBに行がなければ、消したことになる
    pub(crate) direct: bool,
    /// 控えの後に厳しくしたことを、すべては知らない
    pub(crate) unsure: bool,
    pub(crate) fixed: Fixed,
    /// 巻き戻しを当て直した会話で、もう一度届ける入力と、依頼か。番号を決めるときに、新しい待ちのTurnに入れる
    pub(crate) again: BTreeMap<String, Vec<(String, bool)>>,
    /// 途中で止まっていて、まだ消し終えていない消去の番号
    pub(crate) unfinished: BTreeSet<String>,
    /// 会話を消したので、相手に知らせるもの。知らせるThreadと、終わったメッセージ
    pub(crate) notices: Vec<(String, String)>,
}

/// `alias` の表の、行を指す条件。`?1` に、行を指す列の値の配列を渡す
pub(crate) fn at(alias: &str, keys: &[&str]) -> String {
    let each = keys
        .iter()
        .enumerate()
        .map(|(i, key)| format!("{alias}{key} IS json_extract(?1, '$[{i}]')"));
    each.collect::<Vec<_>>().join(" AND ")
}

pub(crate) fn key(alias: &str, keys: &[&str]) -> String {
    let keys: Vec<_> = keys.iter().map(|key| format!("{alias}.{key}")).collect();
    format!("json_array({})", keys.join(", "))
}

fn same(keys: &[&str]) -> String {
    let each = keys.iter().map(|key| format!("c.{key} IS n.{key}"));
    each.collect::<Vec<_>>().join(" AND ")
}

/// 値を後から変えることのある列。違うだけでは、消したとは言えないので、置き換えた文字があるかで見る。
/// ここにない列は書き換えないので、違えば消してある
const REWRITTEN: &[(&str, &[&str])] = &[
    ("repositories", &["push_refs"]),
    ("workspaces", &["name", "path", "path_key"]),
    ("profiles", &["name"]),
    ("threads", &["title", "model", "effort"]),
    ("sessions", &["end_reason"]),
    ("turns", &["model", "actual_model", "effort", "end_note"]),
    ("given_items", &["title"]),
    ("clearances", &["end_reason"]),
    ("approvals", &["answer", "findings"]),
    ("tool_classes", &["tool"]),
    ("path_rules", &["path_key", "path"]),
    ("outbox", &["result"]),
    ("erasures_elsewhere", &["result"]),
    ("browsers", &["name"]),
    ("notifications", &["body"]),
    ("settings", &["value"]),
];

fn rewritten(table: &str, column: &str) -> bool {
    let mut all = REWRITTEN.iter();
    all.any(|(t, columns)| *t == table && columns.contains(&column))
}

/// 行を消すことのある表。今のDBに行がなければ、消してある
const DELETED: &[&str] = &[
    "turn_inputs",
    "events",
    "notes",
    "given_items",
    "given_texts",
    "approvals",
    "notifications",
    "attachments",
];

/// 利用者が決めた設定。今のDBが最新なら、厳しい方をここで引き継ぐ
const INHERITED: &[&str] = &["scan_words", "path_rules", "tool_classes"];

/// 消した所に置く値。列の制約に合う形にする。値のない列は、ないままにする
pub(crate) fn blank(table: &str, column: &str) -> String {
    let value = match (table, column) {
        ("threads", "title") => {
            return format!("iif(deleted_at IS NULL AND title IS NOT NULL, '{SIGN}', NULL)");
        }
        ("threads" | "turns" | "usage_records", _)
        | ("events", "result_head" | "result_tail" | "result_digest") => return "NULL".into(),
        // 大きな結果は、短い結果の形にする
        ("events", "text") => {
            return format!("iif(coalesce(text, result_head) IS NOT NULL, '{SIGN}', NULL)");
        }
        ("workspaces", "path_key") | ("profiles", "name") => format!("'{SIGN}' || id"),
        ("repositories", "push_refs")
        | ("profile_versions", "skills")
        | ("turn_inputs", "attachments")
        | ("approvals", "findings")
        | ("erasures", "outside") => "'[]'".into(),
        ("events", "data")
        | ("notes", "content")
        | ("approvals", "subject")
        | ("outbox", "input" | "result")
        | ("erasures_elsewhere", "result")
        | ("profile_versions", "run" | "permissions" | "context") => "'{}'".into(),
        ("settings", "value") => "'null'".into(),
        ("given_texts" | "attachments", "digest") => "randomblob(32)".into(),
        _ => format!("'{SIGN}'"),
    };
    format!("iif({column} IS NULL, NULL, {value})")
}

fn erased_of(table: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    let mut all = ERASED.iter();
    all.find(|(name, ..)| *name == table)
        .map(|(_, keys, columns)| (*keys, *columns))
}

impl Fix<'_> {
    /// 印と、今のDBの両方から、厳しい方を当てる
    pub(crate) fn reapply(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        self.values(marks)?;
        self.sources()?;
        self.talks(marks)?;
        self.rewinds(marks)?;
        self.erase(marks)?;
        self.repositories(marks)?;
        self.browsers(marks)?;
        self.settings(marks)?;
        self.actors()?;
        self.redactions(marks)
    }

    /// 控えの後の消去の記録を引き継ぐ。送り直されたときに、新しい消去として動いて、後から書いた文章まで
    /// 消さないため
    fn redactions(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let mut all: BTreeMap<String, Redaction> = BTreeMap::new();
        for mark in marks {
            if let Mark::Redacted(one) = mark {
                all.insert(one.op.clone(), one.clone());
            }
        }
        if self.seen {
            for one in self.redactions_now()? {
                if !all.contains_key(&one.op) {
                    self.fixed.marks.push(Mark::Redacted(one.clone()));
                    all.insert(one.op.clone(), one);
                }
            }
        }
        for one in all.into_values() {
            if one.asked {
                let sql = "INSERT INTO main.requests (op_id, operation, digest, result, at)
                           SELECT ?1, 'redact', zeroblob(32), ?2, ?3
                           WHERE NOT EXISTS (SELECT 1 FROM main.requests WHERE op_id = ?1)";
                let result = serde_json::to_string(&one.items())?;
                if self.copy.execute(sql, params![one.op, result, one.at])? > 0 {
                    // 内容は分からないので、照合値のないものにする。初めからないものは、表の決まりで足せない
                    let sql = "UPDATE main.requests SET digest = NULL WHERE op_id = ?1";
                    self.copy.execute(sql, [&one.op])?;
                }
            }
            if one.found {
                let known = if self.now {
                    let sql = "SELECT places, reason, result, outside FROM now.erasures
                               WHERE op_id = ?1";
                    let read = |row: &rusqlite::Row<'_>| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    };
                    self.copy.query_row(sql, [&one.op], read).optional()?
                } else {
                    None
                };
                // 印には、場所も理由も結果も書いていない
                type Known = (String, Option<String>, Option<String>, Option<String>);
                let (places, reason, result, outside): Known =
                    known.unwrap_or_else(|| ("[]".into(), None, None, None));
                let finished = (!self.unfinished.contains(&one.op)).then_some(&one.at);
                self.copy.execute(
                    "INSERT INTO main.erasures
                         (op_id, places, reason, actor, at, finished_at, result, outside)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8
                     WHERE NOT EXISTS (SELECT 1 FROM main.erasures WHERE op_id = ?1)",
                    params![
                        one.op, places, reason, one.by, one.at, finished, result, outside
                    ],
                )?;
            }
            self.fixed.redactions.push(one);
        }
        if self.now {
            // ほかの製品で消したことは、ACZを戻しても変わらない。済んだものを、残りと言わない
            self.copy.execute(
                "INSERT INTO main.erasures_elsewhere SELECT * FROM now.erasures_elsewhere WHERE true
                 ON CONFLICT DO UPDATE SET state = excluded.state, result = excluded.result, updated_at = excluded.updated_at",
                [],
            )?;
        }
        Ok(())
    }

    /// 今のDBにある、消去の記録
    fn redactions_now(&self) -> Result<Vec<Redaction>, StoreError> {
        let mut talks: BTreeMap<String, Vec<(String, Option<i64>)>> = BTreeMap::new();
        let mut read = self.copy.prepare(
            "SELECT op_id, thread_id, first_turn FROM now.changes WHERE type = 'redacted'
             ORDER BY op_id, thread_id",
        )?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let of = talks.entry(row.get(0)?).or_default();
            of.push((row.get(1)?, row.get(2)?));
        }
        // 何も当たらなかった消去には、頼まれた操作の記録だけがある。頼んだ人は、そこには残らない
        let mut read = self.copy.prepare(
            "SELECT ifnull(e.op_id, r.op_id), r.op_id IS NOT NULL, e.op_id IS NOT NULL,
                    e.actor, ifnull(e.at, r.at)
             FROM (SELECT * FROM now.requests WHERE operation = 'redact') AS r
             FULL JOIN now.erasures AS e USING (op_id)",
        )?;
        let all = read.query_map([], |row| {
            let op: String = row.get(0)?;
            Ok(Redaction {
                talks: talks.remove(&op).unwrap_or_default(),
                op,
                asked: row.get(1)?,
                found: row.get(2)?,
                by: row.get(3)?,
                at: row.get(4)?,
            })
        })?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    /// 控えの後の消去を、変化の続きに足す。足した後の位置を返す。更新番号を決めた後に呼ぶ
    pub(crate) fn tell_redactions(&self) -> Result<Option<u64>, StoreError> {
        let mut last = None;
        for one in &self.fixed.redactions {
            for (thread, first) in &one.talks {
                // 控えにある分は、もう知らせてある。消した会話は、失われたことを知らせてある。消したTurnが控えにまだなければ、
                // 番号を書けないので、会話の全部とする。写しを持つ側が、広く見直すだけで済む
                let sql = "INSERT INTO main.changes (type, thread_id, first_turn, actor, op_id, at)
                           SELECT 'redacted', id, (SELECT number FROM main.turns WHERE thread_id = ?1 AND number = ?2),
                               ?3, ?4, ?5 FROM main.threads
                           WHERE id = ?1 AND deleted_at IS NULL AND NOT EXISTS (
                               SELECT 1 FROM main.changes WHERE type = 'redacted' AND op_id = ?4 AND thread_id = ?1)";
                let values = params![thread, first, one.by, one.op, one.at];
                if self.copy.execute(sql, values)? > 0 {
                    last = Some(self.copy.last_insert_rowid().cast_unsigned());
                }
            }
        }
        Ok(last)
    }

    fn strings(&self, sql: &str) -> Result<Vec<String>, StoreError> {
        let mut read = self.copy.prepare(sql)?;
        let found = read.query_map([], |row| row.get(0))?;
        Ok(found.collect::<Result<_, _>>()?)
    }

    fn values(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let mut found: Vec<(&str, String, AiValue)> = vec![];
        for mark in marks {
            if let Mark::Value { table, row, ai } = mark {
                found.push((table, Value::from(row.clone()).to_string(), ai.clone()));
            }
        }
        if self.seen {
            for (table, keys, column) in VALUES {
                let sql = format!(
                    "SELECT {}, n.{column} FROM main.{table} AS c JOIN now.{table} AS n ON {}
                     WHERE n.{column} IS NOT NULL AND n.{column} IS NOT c.{column}",
                    key("c", keys),
                    same(keys)
                );
                let mut read = self.copy.prepare(&sql)?;
                let rows = read.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for one in rows {
                    let (row, ai) = one?;
                    // 読めない値は、どこにも送れないものとして扱う
                    found.push((table, row, ai.parse().unwrap_or_else(|_| AiValue::closed())));
                }
            }
        }
        if self.seen {
            // 移したか送り直した入力の値は、元の入力にも当てる。写しにあるのは、元の方だけのことがある
            let mut read = self.copy.prepare(
                "WITH RECURSIVE up (leaf, id) AS (
                     SELECT id, moved_from FROM now.turn_inputs WHERE moved_from IS NOT NULL
                     UNION SELECT id, resent_from FROM now.turn_inputs WHERE resent_from IS NOT NULL
                     UNION SELECT up.leaf, i.moved_from FROM up JOIN now.turn_inputs AS i USING (id)
                         WHERE i.moved_from IS NOT NULL
                     UNION SELECT up.leaf, i.resent_from FROM up JOIN now.turn_inputs AS i USING (id)
                         WHERE i.resent_from IS NOT NULL)
                 SELECT json_array(up.id), i.enforced_ai FROM up JOIN now.turn_inputs AS i ON i.id = up.leaf
                 WHERE i.enforced_ai IS NOT NULL",
            )?;
            let rows = read.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for one in rows {
                let (row, ai) = one?;
                let ai = ai.parse().unwrap_or_else(|_| AiValue::closed());
                found.push(("turn_inputs", row, ai));
            }
        }
        self.tighten(found)
    }

    /// 戻って来た行の元が、その後に読み直したら送れなくなっていた。今のDBに同じ行がなくても、同じ元を指す行の、
    /// 最後に確かめた値から分かる。緩くなった分は使わない
    fn sources(&mut self) -> Result<(), StoreError> {
        if !self.seen {
            return Ok(());
        }
        let mut last: BTreeMap<String, (String, AiValue)> = BTreeMap::new();
        for (table, of) in SOURCES {
            let sql = format!(
                "SELECT {of}, source_checked_at, source_ai FROM now.{table}
                 WHERE {of} IS NOT NULL AND source_ai IS NOT NULL"
            );
            let mut read = self.copy.prepare(&sql)?;
            let mut rows = read.query([])?;
            while let Some(row) = rows.next()? {
                let (of, at): (String, String) = (row.get(0)?, row.get(1)?);
                if last.get(&of).is_none_or(|(before, _)| *before < at) {
                    let ai: String = row.get(2)?;
                    let ai = ai.parse().unwrap_or_else(|_| AiValue::closed());
                    last.insert(of, (at, ai));
                }
            }
        }
        let mut found = vec![];
        for (table, of) in SOURCES {
            let (_, keys, column) = VALUES
                .iter()
                .find(|(name, ..)| name == table)
                .expect("元を持つ表には、値がある");
            let sql = format!(
                "SELECT {}, c.{of}, c.source_checked_at FROM main.{table} AS c
                 WHERE c.{of} IS NOT NULL AND c.{column} IS NOT NULL",
                key("c", keys)
            );
            let mut read = self.copy.prepare(&sql)?;
            let mut rows = read.query([])?;
            while let Some(row) = rows.next()? {
                let (of, at): (String, Option<String>) = (row.get(1)?, row.get(2)?);
                if let Some((later, ai)) = last.get(&of)
                    && at.is_none_or(|at| at < *later)
                {
                    found.push((*table, row.get(0)?, ai.clone()));
                }
            }
        }
        let before = self.fixed.marks.len();
        self.tighten(found)?;
        let spread = with_origins(self.copy, self.fixed.marks.split_off(before))?;
        self.fixed.marks.extend(spread.iter().cloned());
        self.fixed.spread = spread;
        Ok(())
    }

    /// 写しの値を、`found` の値と合わせて、厳しい方にする
    fn tighten(&mut self, found: Vec<(&str, String, AiValue)>) -> Result<(), StoreError> {
        for (table, row, ai) in found {
            let Some((_, keys, column)) = VALUES.iter().find(|(name, ..)| *name == table) else {
                continue;
            };
            let place = match table {
                "threads" => "id, NULL",
                "turns" => "thread_id, number",
                "messages" => "to_thread, NULL",
                _ => "thread_id, turn",
            };
            let sql = format!(
                "SELECT {column}, {place} FROM {table} WHERE {}",
                at("", keys)
            );
            let old = self.copy.query_row(&sql, [&row], |row| {
                let turn = row.get::<_, Option<i64>>(2)?.map(|n| n as u64);
                Ok((row.get::<_, Option<String>>(0)?, row.get(1)?, turn))
            });
            let Some((old, thread, turn)) = old.optional()? else {
                continue;
            };
            let parsed = old
                .as_ref()
                .map(|old| old.parse().unwrap_or_else(|_| AiValue::closed()));
            let new = parsed
                .as_ref()
                .map_or(ai.clone(), |old: &AiValue| old.strictest(&ai));
            if parsed.as_ref() == Some(&new) {
                continue;
            }
            let sql = format!("UPDATE {table} SET {column} = ?2 WHERE {}", at("", keys));
            self.copy.execute(&sql, params![row, new])?;
            let ai = new.to_string();
            self.fixed.marks.push(Mark::Value {
                table: table.to_owned(),
                row: serde_json::from_str(&row)?,
                ai: new,
            });
            self.fixed.reapplied.insert(Reapplied::Value {
                table: table.to_owned(),
                thread,
                turn,
                ai,
            });
        }
        Ok(())
    }

    fn talks(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let mut gone: BTreeSet<String> = marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Gone { thread } => Some(thread.clone()),
                _ => None,
            })
            .collect();
        if self.seen {
            gone.extend(self.strings("SELECT id FROM now.threads WHERE deleted_at IS NOT NULL")?);
        }
        let sql = "SELECT 1 FROM threads WHERE id = ?1 AND deleted_at IS NULL";
        let mut there = self.copy.prepare_cached(sql)?;
        let mut left = vec![];
        for thread in gone {
            if there.exists([&thread])? {
                left.push(thread);
            }
        }
        // 先に全部の値を決める。相手の会話を先に消すと、そこから届いた分の値が分からない
        for thread in &left {
            erased::settle(self.copy, thread)?;
        }
        for thread in left {
            self.notices
                .extend(erase_talk(self.copy, &thread, self.at)?);
            self.fixed.marks.push(Mark::Gone {
                thread: thread.clone(),
            });
            let known = |mark: &Mark| matches!(mark, Mark::Unsure { thread: of } if *of == thread);
            if self.unsure
                || marks.iter().any(known)
                || (self.seen && erased::is_doubted(self.copy, "now", &thread)?)
            {
                erased::doubt(self.copy, &thread, self.at)?;
                self.fixed.marks.push(Mark::Unsure {
                    thread: thread.clone(),
                });
            }
            self.fixed.reapplied.insert(Reapplied::Talk { thread });
        }
        Ok(())
    }

    /// 控えの後の巻き戻しを当て直す。取り消すだけだと、届け直した入力は控えにないので、依頼と返信が抜ける。
    /// 何を届け直すかは、巻き戻しと同じ規則で決める。控えの後に始まったTurnは、控えにないので、何もしない
    fn rewinds(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let mut found: BTreeSet<(String, u64)> = marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Undone { thread, turn } => Some((thread.clone(), *turn)),
                _ => None,
            })
            .collect();
        if self.seen {
            let sql = "SELECT c.thread_id, c.number FROM main.turns AS c
                       JOIN now.turns AS n ON (n.thread_id, n.number) = (c.thread_id, c.number)
                       WHERE n.undone = 1 AND c.undone = 0";
            let mut read = self.copy.prepare(sql)?;
            let rows = read.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?;
            for one in rows {
                found.insert(one?);
            }
        }
        let mut newly: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for (thread, turn) in found {
            let args = params![thread, turn as i64];
            // 控えの時点で応答中だったもの。起動し直すと中断になるので、ここで中断にして取り消す
            self.copy.execute(
                "UPDATE turn_inputs SET steer_state = 'unknown'
                 WHERE thread_id = ?1 AND turn = ?2 AND steer_state = 'saving' AND EXISTS (
                     SELECT 1 FROM turns WHERE thread_id = ?1 AND number = ?2
                         AND state = 'sent' AND received_at IS NOT NULL)",
                args,
            )?;
            let cut = self.copy.execute(
                "UPDATE turns SET state = 'interrupted', why = 'server_crash', ended_at = ?3,
                        undone = 1
                 WHERE thread_id = ?1 AND number = ?2 AND state = 'sent' AND received_at IS NOT NULL",
                params![thread, turn as i64, self.at],
            )?;
            // 控えの時点で待ちだったものは、送っていない。後で閉じていても、取り消さない
            let ended = self.copy.execute(
                "UPDATE turns SET undone = 1 WHERE thread_id = ?1 AND number = ?2 AND undone = 0
                     AND state IN ('completed', 'interrupted') AND answer_order IS NOT NULL",
                args,
            )?;
            if cut + ended > 0 {
                newly.entry(thread).or_default().push(turn);
            }
        }
        for (thread, turns) in newly {
            for &turn in &turns {
                self.fixed.marks.push(Mark::Undone {
                    thread: thread.clone(),
                    turn,
                });
            }
            match rewind_redo(self.copy, &thread, &turns) {
                Ok(redo) => self.apply_redo(&thread, redo)?,
                Err(TurnError::Store(error)) => return Err(error),
                // 食い違った会話は、起動し直すときに止まる。ほかの会話は続けて戻す
                Err(_) => {}
            }
            let done = Reapplied::Rewound { thread, turns };
            self.fixed.reapplied.insert(done);
        }
        Ok(())
    }

    fn apply_redo(&mut self, thread: &str, redo: Redo) -> Result<(), StoreError> {
        for (turn, input) in redo.stale {
            self.withdraw_waiting(thread, turn, &input)?;
        }
        for one in redo.unread {
            self.withdraw_waiting(&one.to, one.turn, &one.input)?;
            self.copy.execute(
                "UPDATE messages SET stage = 'closed', ending = 'withdrawn', closed_at = ?2
                 WHERE id = ?1 AND stage <> 'closed'",
                params![one.message, self.at],
            )?;
        }
        if !redo.again.is_empty() {
            self.again.insert(thread.to_owned(), redo.again);
        }
        Ok(())
    }

    /// 待ちの入力を一つ外す。残りがなければ、Turnも終わる
    fn withdraw_waiting(&self, thread: &str, turn: u64, input: &str) -> Result<(), StoreError> {
        self.copy.execute(
            "UPDATE turn_inputs SET withdrawn_at = ?2 WHERE id = ?1",
            params![input, self.at],
        )?;
        self.copy.execute(
            "UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = ?3,
                    prep_id = NULL
             WHERE thread_id = ?1 AND number = ?2 AND state = 'waiting' AND NOT EXISTS (
                 SELECT 1 FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2
                     AND withdrawn_at IS NULL)",
            params![thread, turn as i64, self.at],
        )?;
        Ok(())
    }

    /// 当て直しで届け直す入力を、`number` からの新しい待ちのTurnに入れる。依頼は、一つのTurnに一件まで。
    /// 次に使う番号を返す
    pub(crate) fn deliver_again(&mut self, thread: &str, number: u64) -> Result<u64, StoreError> {
        let Some(inputs) = self.again.remove(thread) else {
            return Ok(number);
        };
        let sql =
            "SELECT 1 FROM threads WHERE id = ?1 AND deleted_at IS NULL AND archived_at IS NULL";
        if !self.copy.prepare_cached(sql)?.exists([thread])? {
            return Ok(number);
        }
        let mut next = number;
        // 開いているTurnと、依頼が入っているか
        let mut current: Option<(u64, bool)> = None;
        for (from, request) in inputs {
            let (turn, full) = match current {
                Some((turn, full)) if !(full && request) => (turn, full),
                _ => {
                    self.open_turn(thread, next)?;
                    next += 1;
                    (next - 1, false)
                }
            };
            current = Some((turn, full || request));
            let new = self.ids.next()?.to_string();
            self.copy.execute(
                "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, from_thread,
                     message_id, about_turn, approval_id, origin_ref, source_ai, source_checked_at,
                     enforced_ai, written_turn, written_reads, resent_from, created_at)
                 SELECT ?1, thread_id, ?2, kind, body, attachments, from_thread, message_id,
                     about_turn, approval_id, origin_ref, source_ai, source_checked_at, enforced_ai,
                     written_turn, written_reads, id, ?4 FROM turn_inputs WHERE id = ?3",
                params![new, turn as i64, from, self.at],
            )?;
        }
        Ok(next)
    }

    fn erase(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        // 同じ行の、いくつもの列をまとめる。`None` は行ごと
        let mut places: BTreeMap<(String, String), Option<BTreeSet<String>>> = BTreeMap::new();
        let mut add = |table: &str, row: String, column: Option<String>| {
            let place = places
                .entry((table.to_owned(), row))
                .or_insert_with(|| Some(BTreeSet::new()));
            match (column, &mut *place) {
                (None, _) => *place = None,
                (Some(column), Some(columns)) => _ = columns.insert(column),
                (Some(_), None) => {}
            }
        };
        for mark in marks {
            if let Mark::Erased {
                table,
                row,
                columns,
            } = mark
            {
                let row = Value::from(row.clone().unwrap_or_default()).to_string();
                if columns.is_empty() {
                    add(table, row.clone(), None);
                }
                for column in columns {
                    add(table, row.clone(), Some(column.clone()));
                }
            }
        }
        if self.seen {
            for (table, keys, columns) in ERASED.iter().filter(|(table, ..)| *table != "requests") {
                if INHERITED.contains(table) {
                    continue;
                }
                for column in *columns {
                    let signed = if rewritten(table, column) || !self.direct {
                        format!(
                            "AND (instr(n.{column}, '{SIGN}') OR instr(n.{column}, '{SHORT_SIGN}'))"
                        )
                    } else {
                        String::new()
                    };
                    if *table == "turn_files" {
                        continue;
                    }
                    let sql = format!(
                        "SELECT {} FROM main.{table} AS c JOIN now.{table} AS n ON {}
                         WHERE c.{column} IS NOT NULL AND c.{column} IS NOT n.{column} {signed}",
                        key("c", keys),
                        same(keys)
                    );
                    for row in self.strings(&sql)? {
                        add(table, row, Some((*column).to_owned()));
                    }
                }
                if self.direct && (DELETED.contains(table) || *table == "turn_files") {
                    let path = if *table == "turn_files" {
                        "AND n.path = c.path"
                    } else {
                        ""
                    };
                    let sql = format!(
                        "SELECT DISTINCT {} FROM main.{table} AS c WHERE NOT EXISTS (
                             SELECT 1 FROM now.{table} AS n WHERE {} {path})",
                        key("c", keys),
                        same(keys)
                    );
                    for row in self.strings(&sql)? {
                        let whole = (*table == "turn_files").then(|| "path".to_owned());
                        add(table, row, whole);
                    }
                }
            }
            let sql = "SELECT 1 FROM main.requests AS c JOIN now.requests AS n USING (op_id)
                       WHERE c.digest IS NOT NULL AND n.digest IS NULL";
            if self.copy.prepare(sql)?.exists([])? {
                add("requests", "[]".into(), Some("digest".into()));
            }
        }
        for ((table, row), columns) in places {
            let columns: Option<Vec<String>> = columns.map(|all| all.into_iter().collect());
            if self.erase_place(&table, &row, columns.as_deref())? {
                let at: Vec<Value> = serde_json::from_str(&row)?;
                self.fixed.marks.push(Mark::Erased {
                    table: table.clone(),
                    row: (!at.is_empty()).then_some(at),
                    columns: columns.clone().unwrap_or_default(),
                });
                self.fixed.reapplied.insert(Reapplied::Erased {
                    table,
                    row,
                    columns: columns.unwrap_or_default(),
                });
            }
        }
        Ok(())
    }

    /// 一つの所を消す。消すものがなければ偽
    fn erase_place(
        &self,
        table: &str,
        row: &str,
        columns: Option<&[String]>,
    ) -> Result<bool, StoreError> {
        let Some((keys, erasable)) = erased_of(table) else {
            return Ok(false);
        };
        if table == "requests" {
            // どれが秘密に関わるかは分からないので、すべて空にする
            let sql = "UPDATE requests SET digest = NULL WHERE digest IS NOT NULL";
            return Ok(self.copy.execute(sql, [])? > 0);
        }
        let here = at("", keys);
        if INHERITED.contains(&table) {
            // 名前そのものが秘密なので、行を消す。今のDBが最新なら、後で引き継ぐ
            let sql = format!("DELETE FROM {table} WHERE {here}");
            return Ok(self.copy.execute(&sql, [row])? > 0);
        }
        let delete = format!("DELETE FROM main.{table} WHERE {here}");
        if table == "turn_files" {
            let gone = self.copy.execute(&delete, [row])? > 0;
            if gone && self.now {
                let sql = format!(
                    "INSERT INTO main.turn_files SELECT * FROM now.turn_files WHERE {here}"
                );
                self.copy.execute(&sql, [row])?;
            } else if gone {
                let sql = format!(
                    "INSERT INTO turn_files VALUES (json_extract(?1, '$[0]'), json_extract(?1, '$[1]'), '{SIGN}')"
                );
                self.copy.execute(&sql, [row])?;
            }
            return Ok(gone);
        }
        let all: Vec<&str>;
        let columns: Vec<&str> = match columns {
            Some(columns) => columns
                .iter()
                .map(String::as_str)
                .filter(|column| erasable.contains(column))
                .collect(),
            None => {
                // ほかの行から指されていれば消せないので、中身だけを消す
                if let Some(gone) = self.or_undo(&delete, row)? {
                    return Ok(gone > 0);
                }
                all = erasable.to_vec();
                all
            }
        };
        if columns.is_empty() {
            return Ok(false);
        }
        // 大きな結果の列は、一つでも消すなら、大きさまでそろえて変える
        let large = table == "events" && columns.iter().any(|column| column.starts_with("result_"));
        let mut list = columns.join(", ");
        if large {
            list += ", result_size";
        }
        if self.now {
            let there = format!("SELECT 1 FROM now.{table} WHERE {here}");
            if self.copy.prepare(&there)?.exists([row])? {
                let sql = format!(
                    "UPDATE main.{table} SET ({list}) = (SELECT {list} FROM now.{table} WHERE {here})
                     WHERE {here}"
                );
                if let Some(copied) = self.or_undo(&sql, row)? {
                    return Ok(copied > 0);
                }
            }
        }
        let mut set: BTreeSet<&str> = columns.iter().copied().collect();
        if large {
            set.extend(["text", "result_head", "result_tail", "result_digest"]);
        }
        let mut set: Vec<String> = set
            .into_iter()
            .map(|column| format!("{column} = {}", blank(table, column)))
            .collect();
        if large {
            set.push("result_size = NULL".into());
        }
        if table == "outbox" && columns.contains(&"input") {
            // 中身を消したものを、空のまま送らない
            set.retain(|one| !one.starts_with("result = "));
            set.push(format!(
                "state = iif(state = 'pending', 'abandoned', state),
                 finished_at = ifnull(finished_at, '{}'), result = '{{}}'",
                self.at
            ));
        }
        let sql = format!("UPDATE {table} SET {} WHERE {here}", set.join(", "));
        Ok(self.copy.execute(&sql, [row])? > 0)
    }

    /// 制約で断られたら、なかったことにして `None`
    fn or_undo(&self, sql: &str, row: &str) -> Result<Option<usize>, StoreError> {
        self.copy.execute_batch("SAVEPOINT one")?;
        match self.copy.execute(sql, [row]) {
            Ok(done) => {
                self.copy.execute_batch("RELEASE one")?;
                Ok(Some(done))
            }
            Err(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
            {
                self.copy.execute_batch("ROLLBACK TO one; RELEASE one")?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn repositories(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let mut all: Vec<Mark> = marks
            .iter()
            .filter(|mark| matches!(mark, Mark::Repository { .. }))
            .cloned()
            .collect();
        if self.seen {
            for id in self.strings("SELECT id FROM now.repositories")? {
                let old = Guarded::read(self.copy, "main", &id)?;
                let now = Guarded::read(self.copy, "now", &id)?;
                all.extend(now.and_then(|now| now.tightened(id, old.as_ref())));
            }
        }
        self.fixed.marks.extend(all.iter().cloned());
        for mark in all {
            let Mark::Repository {
                id,
                frozen,
                deny,
                ask,
            } = mark
            else {
                continue;
            };
            let known = Guarded::read(self.copy, "main", &id)?;
            if known.is_none() {
                if !(frozen || deny) {
                    continue;
                }
                self.copy
                    .execute("INSERT INTO repositories (id) VALUES (?1)", [&id])?;
            }
            let denied = known.is_some_and(|known| known.denied());
            if frozen {
                let sql =
                    "UPDATE repositories SET frozen_at = ?2 WHERE id = ?1 AND frozen_at IS NULL";
                if self.copy.execute(sql, [&id, self.at])? > 0 {
                    let repository = id.clone();
                    self.fixed
                        .reapplied
                        .insert(Reapplied::Frozen { repository });
                }
            }
            if deny && !denied {
                let sql =
                    "UPDATE repositories SET push_policy = 'deny', push_refs = NULL WHERE id = ?1";
                self.copy.execute(sql, [&id])?;
                self.fixed.repositories.remove(&id);
                let repository = id.clone();
                self.fixed
                    .reapplied
                    .insert(Reapplied::PushDenied { repository });
            } else if ask && !deny && !denied {
                // 何を狭めたかは分からない。選ぶまでは、送れない
                let sql =
                    "UPDATE repositories SET audience = NULL, push_policy = NULL, push_refs = NULL
                           WHERE id = ?1";
                self.copy.execute(sql, [&id])?;
                self.fixed.repositories.insert(id);
            }
        }
        Ok(())
    }

    fn browsers(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let mut gone: Vec<String> = marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Browser { id } => Some(id.clone()),
                _ => None,
            })
            .collect();
        if self.seen {
            let sql = "SELECT id FROM main.browsers WHERE id NOT IN (SELECT id FROM now.browsers)";
            // 古いDBより後に足したものは、外したのではない
            let known =
                |id: &String| self.now || id.parse().is_ok_and(|id: Ulid| Some(id) <= self.newest);
            gone.extend(self.strings(sql)?.into_iter().filter(known));
        }
        for id in gone {
            if self
                .copy
                .execute("DELETE FROM browsers WHERE id = ?1", [&id])?
                > 0
            {
                self.fixed.marks.push(Mark::Browser { id: id.clone() });
                self.fixed.reapplied.insert(Reapplied::Browser { id });
            }
        }
        Ok(())
    }

    fn settings(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        for mark in marks {
            if let Mark::Changed { table } = mark
                && !(self.now && (table == ACTORS || INHERITED.contains(&table.as_str())))
            {
                self.fixed.changed.insert(table.clone());
            }
        }
        if self.seen {
            self.roles()?;
        }
        if !self.now {
            return self.widened(marks);
        }
        let mut inherit = |table: &str, count: usize| {
            if count > 0 {
                let (table, count) = (table.to_owned(), count as u64);
                self.fixed
                    .reapplied
                    .insert(Reapplied::Settings { table, count });
            }
        };
        let words =
            "INSERT INTO main.scan_words SELECT * FROM now.scan_words AS n WHERE NOT EXISTS (
                         SELECT 1 FROM main.scan_words AS c WHERE c.id = n.id OR c.word = n.word)";
        inherit("scan_words", self.copy.execute(words, [])?);
        let tools = "INSERT INTO main.tool_classes SELECT * FROM now.tool_classes AS n
                     WHERE class = 'external' AND NOT EXISTS (
                         SELECT 1 FROM main.tool_classes AS c WHERE c.tool = n.tool AND c.class = 'external')
                     ON CONFLICT (tool) DO UPDATE SET class = 'external'";
        inherit("tool_classes", self.copy.execute(tools, [])?);
        let paths =
            "INSERT INTO main.path_rules SELECT * FROM now.path_rules AS n WHERE NOT EXISTS (
                         SELECT 1 FROM main.path_rules AS c WHERE c.path_key = n.path_key)";
        let mut count = self.copy.execute(paths, [])?;
        let mut read = self.copy.prepare(
            "SELECT path_key, c.ai, n.ai FROM main.path_rules AS c JOIN now.path_rules AS n USING (path_key)
             WHERE c.ai <> n.ai",
        )?;
        let both = read.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for one in both.collect::<Result<Vec<_>, _>>()? {
            let value = |text: &str| text.parse().unwrap_or_else(|_| AiValue::closed());
            let (old, now): (AiValue, AiValue) = (value(&one.1), value(&one.2));
            let new = old.strictest(&now);
            if new != old {
                let sql = "UPDATE main.path_rules SET ai = ?2 WHERE path_key = ?1";
                count += self.copy.execute(sql, params![one.0, new])?;
            }
        }
        inherit("path_rules", count);
        for (table, sql) in [
            (
                "profile_versions",
                "SELECT 1 FROM now.profile_versions AS n WHERE NOT EXISTS (SELECT 1
                     FROM main.profile_versions AS c WHERE (c.profile_id, c.version) = (n.profile_id, n.version))",
            ),
            (
                "settings",
                "SELECT 1 WHERE EXISTS (SELECT key, value FROM now.settings
                         EXCEPT SELECT key, value FROM main.settings)
                     OR EXISTS (SELECT key, value FROM main.settings
                         EXCEPT SELECT key, value FROM now.settings)",
            ),
        ] {
            if self.copy.prepare(sql)?.exists([])? {
                self.fixed.changed.insert(table.to_owned());
            }
        }
        Ok(())
    }

    /// Profileの権限、渡す環境変数、検索を、控えと今のDBの両方で許しているものだけにした、新しい版を足す。今の
    /// DBで片付けたProfileは、片付ける。後で許したものも、控えになければ戻らない
    fn roles(&mut self) -> Result<(), StoreError> {
        let latest = |db: &str| {
            format!(
                "SELECT profile_id, version, run, permissions FROM {db}.profile_versions AS v
                 WHERE version = (SELECT max(version) FROM {db}.profile_versions
                                  WHERE profile_id = v.profile_id)"
            )
        };
        let sql = format!(
            "SELECT profile_id, max(c.version, n.version), c.version, c.run, c.permissions, n.run,
                 n.permissions FROM ({}) AS c JOIN ({}) AS n USING (profile_id)",
            latest("main"),
            latest("now")
        );
        let mut read = self.copy.prepare(&sql)?;
        type Both = (String, i64, i64, [String; 4]);
        let both = read.query_map([], |row| -> rusqlite::Result<Both> {
            let texts = [row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?];
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, texts))
        })?;
        let mut count = 0;
        for one in both.collect::<Result<Vec<_>, _>>()? {
            let (profile, last, version, [run, permissions, now_run, now_permissions]) = one;
            let left = narrowed((&run, &permissions), (&now_run, &now_permissions));
            let Some((run, permissions)) = left else {
                continue;
            };
            count += self.copy.execute(
                "INSERT INTO main.profile_versions (profile_id, version, instructions, with_kbp, run,
                     permissions, skills, context, at)
                 SELECT profile_id, ?3, instructions, with_kbp, ?4, ?5, skills, context, ?6
                 FROM main.profile_versions WHERE profile_id = ?1 AND version = ?2",
                params![profile, version, last + 1, run, permissions, self.at],
            )?;
        }
        count += self.copy.execute(
            "UPDATE main.profiles AS c SET archived_at = n.archived_at FROM now.profiles AS n
             WHERE n.id = c.id AND c.archived_at IS NULL AND n.archived_at IS NOT NULL",
            [],
        )?;
        self.narrowed("profile_versions", count);

        // 全部の会話に渡す名前、許すメールアドレス、尋ねてよいホスト。両方にあるものだけにする
        let names = |db: &str, key: &str| -> Result<Option<Vec<String>>, StoreError> {
            let sql = format!("SELECT value FROM {db}.settings WHERE key = ?1");
            let mut read = self.copy.prepare(&sql)?;
            let value = read.query_row([key], |row| row.get::<_, String>(0));
            // 読めなければ、何も足していないものとする
            Ok(value
                .optional()?
                .map(|value| serde_json::from_str(&value).unwrap_or_default()))
        };
        let mut count = 0;
        let lists = [CheckList::Addresses, CheckList::Hosts].map(CheckList::key);
        for key in [PASS_NAMES].into_iter().chain(lists) {
            let Some(was) = names("main", key)? else {
                continue;
            };
            let left = common_names(&was, &names("now", key)?.unwrap_or_default());
            if left != was {
                let sql = "UPDATE main.settings SET value = ?2, updated_at = ?3 WHERE key = ?1";
                let value = serde_json::to_string(&left)?;
                count += self.copy.execute(sql, params![key, value, self.at])?;
            }
        }
        count += self.approval_mode()?;
        self.narrowed("settings", count);
        Ok(())
    }

    /// 承認モードを、控えと今のDBの、多く尋ねる方にする
    fn approval_mode(&self) -> Result<usize, StoreError> {
        let rank = |db: &str| -> Result<usize, StoreError> {
            let sql = format!("SELECT value FROM {db}.settings WHERE key = ?1");
            let mut read = self.copy.prepare(&sql)?;
            let value = read.query_row([APPROVAL_MODE], |row| row.get::<_, String>(0));
            Ok(mode_rank(value.optional()?.as_deref()))
        };
        let now = rank("now")?;
        if now >= rank("main")? {
            return Ok(0);
        }
        let sql = "INSERT INTO main.settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                   ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at";
        let value = Value::from(APPROVAL_MODES[now]).to_string();
        Ok(self
            .copy
            .execute(sql, params![APPROVAL_MODE, value, self.at])?)
    }

    /// 担当と会話の結び付きは、控えの時点のまま使う。一人が一つの会話だけにあることは、表が守る。
    ///
    /// 控えの後に登録した担当は、WMHに残っている。登録の記録を写し、空いた担当として選べるようにする。答えを待って
    /// いたものは、同じ操作IDで呼び直すので、二人にはならない。どちらも、なくなった会話は指さない
    fn actors(&mut self) -> Result<(), StoreError> {
        // 写す前の、控えが知っている担当
        let known = self.holders("main")?;
        if self.now {
            self.copy.execute(
                "INSERT INTO main.outbox (op_id, product, command, input, actor, thread_id, state, result,
                     created_at, finished_at)
                 SELECT op_id, product, command, input, actor,
                     (SELECT id FROM main.threads WHERE id = n.thread_id AND deleted_at IS NULL), state,
                     result, created_at, finished_at
                 FROM now.outbox AS n WHERE product = 'wmh' AND command = 'actor add'
                 AND state IN ('pending', 'done')
                 AND NOT EXISTS (SELECT 1 FROM main.outbox AS c WHERE c.op_id = n.op_id)",
                [],
            )?;
        }
        if !self.seen {
            return Ok(());
        }
        for (actor, was) in self.holders("now")? {
            let thread = known.get(&actor);
            if thread != Some(&was) {
                let thread = thread.cloned().flatten();
                self.fixed
                    .reapplied
                    .insert(Reapplied::Actor { actor, thread, was });
            }
        }
        Ok(())
    }

    /// 担当ごとの、今の会話。登録しただけか、外してあれば、会話はない
    fn holders(&self, db: &str) -> Result<BTreeMap<String, Option<String>>, StoreError> {
        let sql = format!(
            "SELECT actor, max(iif(detached_at IS NULL, thread_id, NULL)) FROM {db}.thread_actors GROUP BY actor
             UNION SELECT result ->> '$.actor', NULL FROM {db}.outbox
             WHERE product = 'wmh' AND command = 'actor add' AND state = 'done'
             AND result ->> '$.actor' NOT NULL
             AND result ->> '$.actor' NOT IN (SELECT actor FROM {db}.thread_actors)"
        );
        let mut read = self.copy.prepare(&sql)?;
        let all = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    fn narrowed(&mut self, table: &str, count: usize) {
        if count > 0 {
            let (table, count) = (table.to_owned(), count as u64);
            let done = Reapplied::Settings { table, count };
            self.fixed.reapplied.insert(done);
        }
    }

    /// 秘密を消すときに広げた「送らない場所」。元の規則は、消した印で消してある。今のDBが読めれば、そこから
    /// 引き継ぐので、読めないときだけ使う
    fn widened(&mut self, marks: &[Mark]) -> Result<(), StoreError> {
        let first = ms_of(self.at).unwrap_or(0);
        let mut count = 0;
        for mark in marks {
            let Mark::Path { key, path, ai } = mark else {
                continue;
            };
            let sql = "SELECT ai FROM path_rules WHERE path_key = ?1";
            let known: Option<String> = self
                .copy
                .query_row(sql, [key], |row| row.get(0))
                .optional()?;
            let known = known.map(|ai| ai.parse().unwrap_or_else(|_| AiValue::closed()));
            let ai = known.map_or_else(|| ai.clone(), |known: AiValue| known.strictest(ai));
            // 消した印は、足した時刻で行を指すので、同じ時刻にしない
            let at = rfc3339(first + count);
            self.copy.execute(
                "INSERT INTO path_rules (path_key, path, ai, added_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (path_key) DO UPDATE SET ai = excluded.ai",
                params![key, path, ai, at],
            )?;
            count += 1;
        }
        if count > 0 {
            let table = "path_rules".to_owned();
            self.fixed
                .reapplied
                .insert(Reapplied::Settings { table, count });
        }
        Ok(())
    }

    /// 今までの続きを、何も使えなくする（手順の1と3）
    pub(crate) fn stop_everything(&self) -> Result<(), StoreError> {
        let run = |sql: &str| self.copy.execute(sql, [self.at]);
        run("UPDATE sessions SET ended_at = ?1, end_reason = '控えから戻した', pid = NULL, pid_started = NULL
             WHERE ended_at IS NULL")?;
        run("UPDATE push_grants SET revoked_at = ?1 WHERE revoked_at IS NULL")?;
        run(
            "UPDATE clearances SET ended_at = ?1, end_reason = '控えから戻した' WHERE ended_at IS NULL",
        )?;
        run("UPDATE approvals SET state = 'withdrawn', decided_at = ?1 WHERE state = 'waiting'")?;
        // 許可して、まだ送り始めていなかったpushは、控えの後に送り終えたかもしれない。二度送らないように、
        // 送れたか分からないものにし、送り先を見て決める。送り始めたことを経て変えるのは、表の決まり
        for (from, to) in [("NULL", "sending"), ("'sending'", "unknown")] {
            let sql = format!(
                "UPDATE approvals SET send_state = '{to}'
                 WHERE kind = 'push' AND state = 'allowed' AND send_state IS {from}"
            );
            self.copy.execute(&sql, [])?;
        }
        run(
            "INSERT INTO thread_holds (thread_id, reason, at)
             SELECT id, 'recovery', ?1 FROM threads WHERE deleted_at IS NULL AND NOT EXISTS (
                 SELECT 1 FROM thread_holds WHERE thread_id = threads.id AND reason = 'recovery')",
        )?;
        // 世代が変わるので、行のある製品も、読み終えていないことになる。行がなくても、同じにする
        run("INSERT INTO feed_positions (product, purpose, updated_at)
             SELECT column1, 'visibility', ?1 FROM (VALUES ('wmh'), ('kbp')) WHERE true
             ON CONFLICT DO NOTHING")?;
        Ok(())
    }

    /// 待ちのTurnを閉じて、その番号を失われたものにし、入力を `number` の新しいTurnへ移す。
    /// 移す入力がなければ、閉じるだけで、偽を返す
    pub(crate) fn move_waiting(
        &mut self,
        thread: &str,
        from: u64,
        number: u64,
    ) -> Result<bool, StoreError> {
        let mut read = self.copy.prepare_cached(
            "SELECT id FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2 AND withdrawn_at IS NULL
             ORDER BY id",
        )?;
        let inputs = read.query_map(params![thread, from as i64], |row| row.get(0))?;
        let inputs: Vec<String> = inputs.collect::<Result<_, _>>()?;
        self.copy.execute(
            "UPDATE turn_inputs SET withdrawn_at = ?3
             WHERE thread_id = ?1 AND turn = ?2 AND withdrawn_at IS NULL",
            params![thread, from as i64, self.at],
        )?;
        self.copy.execute(
            "UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = ?3, prep_id = NULL
             WHERE thread_id = ?1 AND number = ?2 AND state = 'waiting'",
            params![thread, from as i64, self.at],
        )?;
        self.lose(thread, from, from)?;
        if inputs.is_empty() {
            return Ok(false);
        }
        self.open_turn(thread, number)?;
        for from in inputs {
            let new = self.ids.next()?.to_string();
            copy_input(self.copy, &new, thread, number as i64, &from)?;
        }
        Ok(true)
    }

    pub(crate) fn open_turn(&self, thread: &str, number: u64) -> Result<(), StoreError> {
        self.copy.execute(
            "INSERT INTO turns (thread_id, number, state, created_at) VALUES (?1, ?2, 'waiting', ?3)",
            params![thread, number as i64, self.at],
        )?;
        Ok(())
    }

    pub(crate) fn lose(&self, thread: &str, first: u64, last: u64) -> Result<(), StoreError> {
        self.copy.execute(
            "INSERT INTO lost_turns (thread_id, first, last, at) VALUES (?1, ?2, ?3, ?4)",
            params![thread, first as i64, last as i64, self.at],
        )?;
        Ok(())
    }

    /// 相手の会話が消えて、終わったことを知らせる入力（5章のM8）
    pub(crate) fn tell_closed(
        &mut self,
        thread: &str,
        turn: u64,
        message: &str,
    ) -> Result<(), StoreError> {
        self.copy.execute(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, message_id, created_at)
             VALUES (?1, ?2, ?3, 'closed', ?4, ?5)",
            params![
                self.ids.next()?.to_string(),
                thread,
                turn as i64,
                message,
                self.at
            ],
        )?;
        Ok(())
    }
}

/// 取り下げた入力 `from` を、同じ中身のまま、別の待ちのTurnへ移す。移した行が、元を指す
pub(crate) fn copy_input(
    conn: &Connection,
    new: &str,
    thread: &str,
    turn: i64,
    from: &str,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, from_thread,
             message_id, about_turn, approval_id, origin_ref, source_ai, source_checked_at,
             enforced_ai, written_turn, written_reads, resent_from, moved_from, created_at)
         SELECT ?1, ?2, ?3, kind, body, attachments, from_thread, message_id, about_turn,
             approval_id, origin_ref, source_ai, source_checked_at, enforced_ai, written_turn, written_reads,
             resent_from, id, created_at FROM turn_inputs WHERE id = ?4",
        params![new, thread, turn, from],
    )?;
    Ok(())
}

/// 会話を消すと空にする表。消した後は、表の制約（`*_not_erased`）が、行を足させない。添付は、ほかの会話の
/// 入力も指していれば残すので、ここには入れないが、足せないのは同じ
pub(crate) const EMPTIED: [&str; 9] = [
    "turn_inputs",
    "events",
    "notes",
    "given_items",
    "turn_files",
    "clearances",
    "approvals",
    "notifications",
    "thread_holds",
];

/// 会話の中身を消し、番号と日時だけを残す（docs/DETAIL.md 11章「会話を消すとき」）。
///
/// 口（`erase_gate`）を開けてから呼ぶ。終わっていない依頼と質問は終わりにし、知らせるThreadと
/// メッセージの組を返す。知らせる入力は、呼ぶ側が作る。
pub(crate) fn erase_talk(
    conn: &Connection,
    thread: &str,
    at: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    erased::settle(conn, thread)?;
    let notices = close_messages(conn, thread, at)?;
    let run = |sql: &str| conn.execute(sql, [thread]);
    // この会話だけが使っていた文も、後で消す
    let mut texts = conn.prepare(
        "SELECT DISTINCT text_id FROM given_items WHERE thread_id = ?1 AND text_id IS NOT NULL",
    )?;
    let texts = texts.query_map([thread], |row| row.get(0))?;
    let texts: Vec<String> = texts.collect::<Result<_, _>>()?;

    for column in ["resent_from", "moved_from"] {
        run(&format!(
            "UPDATE turn_inputs SET {column} = NULL WHERE thread_id <> ?1 AND {column} IN (
                 SELECT id FROM turn_inputs WHERE thread_id = ?1)"
        ))?;
        run(&format!(
            "UPDATE turn_inputs SET {column} = NULL WHERE thread_id = ?1 AND {column} IS NOT NULL"
        ))?;
    }
    // 続きをする会話へ届けた答えが指す問いは、尋ねた所（値の元）だけを残す
    let answered = "id IN (SELECT approval_id FROM turn_inputs WHERE thread_id <> ?1 AND approval_id NOT NULL)";
    run(&format!(
        "UPDATE approvals SET subject = json_object('reads', subject ->> '$.reads'), answer = NULL
         WHERE thread_id = ?1 AND {answered}"
    ))?;
    for table in EMPTIED {
        let kept = match table {
            "approvals" => format!("AND NOT ({answered})"),
            _ => String::new(),
        };
        run(&format!("DELETE FROM {table} WHERE thread_id = ?1 {kept}"))?;
    }
    for file in lone_attachments(conn, thread)? {
        conn.execute("DELETE FROM attachments WHERE id = ?1", [file])?;
    }
    for text in texts {
        conn.execute(
            "DELETE FROM given_texts WHERE id = ?1 AND NOT EXISTS (
                 SELECT 1 FROM given_items WHERE text_id = ?1)",
            [text],
        )?;
    }
    let done = |sql: &str| conn.execute(sql, [thread, at]);
    // 待ちは送らなかったもの、応答中は途中で止めたもの、不明は利用者が決めたものとして閉じる
    done(
        "UPDATE turns SET state = 'interrupted', ended_at = ?2, prep_id = NULL, why = CASE state
             WHEN 'waiting' THEN 'withdrawn' WHEN 'sent' THEN 'stopped' ELSE 'decided' END
         WHERE thread_id = ?1 AND state IN ('waiting', 'sent', 'unknown')",
    )?;
    run(
        "UPDATE turns SET model = NULL, actual_model = NULL, effort = NULL, end_note = NULL
         WHERE thread_id = ?1",
    )?;
    run("UPDATE usage_records SET model = NULL WHERE thread_id = ?1")?;
    run("UPDATE changes SET source = NULL WHERE thread_id = ?1")?;
    // 結果の分からないものは、分からないまま終わりにする。空の中身では送らない
    done("UPDATE outbox SET state = 'abandoned', finished_at = ?2, result = '{\"ended\":\"talk_erased\"}', input = '{}'
          WHERE thread_id = ?1 AND state = 'pending'")?;
    run(
        "UPDATE outbox SET input = '{}', result = '{}' WHERE thread_id = ?1 AND state <> 'abandoned'",
    )?;
    done("UPDATE push_grants SET revoked_at = ?2 WHERE thread_id = ?1 AND revoked_at IS NULL")?;
    done("UPDATE awaited SET ended_at = ?2 WHERE thread_id = ?1 AND ended_at IS NULL")?;
    done("UPDATE thread_actors SET detached_at = ?2 WHERE thread_id = ?1 AND detached_at IS NULL")?;
    done(
        "UPDATE sessions SET ended_at = ?2, end_reason = '会話を消した', pid = NULL, pid_started = NULL
         WHERE thread_id = ?1 AND ended_at IS NULL",
    )?;
    done(
        "UPDATE threads SET deleted_at = ?2, title = NULL, model = NULL, effort = NULL WHERE id = ?1",
    )?;
    // やり取りの本文は、相手の会話に残す。どちらも消えて、ほかの会話の入力も指していなければ、残す理由がない
    run(
        "UPDATE messages SET body = '' WHERE ?1 IN (from_thread, reply_thread, to_thread) AND body <> ''
         AND NOT EXISTS (SELECT 1 FROM threads WHERE deleted_at IS NULL
                         AND id IN (from_thread, reply_thread, to_thread))
         AND NOT EXISTS (SELECT 1 FROM turn_inputs WHERE message_id = messages.id)",
    )?;
    Ok(notices)
}

/// 会話 `thread` を消すと、どの会話からも使われなくなる添付。分岐などで、別の会話の入力が指しているものは残す。
/// それが消えるときに、一緒に消す
pub(crate) fn lone_attachments(conn: &Connection, thread: &str) -> Result<Vec<String>, StoreError> {
    let mut read = conn.prepare(
        "SELECT id FROM attachments
         WHERE (thread_id = ?1 OR thread_id IN (SELECT id FROM threads WHERE deleted_at IS NOT NULL))
         AND id NOT IN (SELECT a.value FROM turn_inputs AS i, json_each(i.attachments) AS a
                        WHERE i.thread_id <> ?1 AND a.type = 'text')",
    )?;
    let all = read.query_map([thread], |row| row.get(0))?;
    Ok(all.collect::<Result<_, _>>()?)
}

/// 終わっていない依頼と質問を終わりにする（5章のM8）。相手がまだ受け取っていなければ、待ちから外す
fn close_messages(
    conn: &Connection,
    thread: &str,
    at: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    let mut read = conn.prepare(
        "SELECT id, reply_thread, to_thread FROM messages
         WHERE stage <> 'closed' AND (reply_thread = ?1 OR to_thread = ?1) ORDER BY id",
    )?;
    let open = read.query_map([thread], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut notices = vec![];
    for one in open.collect::<Result<Vec<_>, _>>()? {
        let (message, sender, receiver) = one;
        let mut told = true;
        if sender == thread {
            let unread: Option<(String, bool)> = conn
                .query_row(
                    "SELECT i.id, i.resent_from IS NOT NULL FROM turn_inputs AS i JOIN turns AS t
                         ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                     WHERE i.message_id = ?1 AND i.thread_id = ?2 AND i.kind IN ('request', 'question')
                     AND i.withdrawn_at IS NULL AND t.state = 'waiting'",
                    [&message, &receiver],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((input, resent)) = unread {
                // 送り直しなら、元は読まれたかもしれない
                told = resent;
                conn.execute(
                    "UPDATE turn_inputs SET withdrawn_at = ?2 WHERE id = ?1",
                    [&input, at],
                )?;
            }
        }
        conn.execute(
            "UPDATE messages SET stage = 'closed', ending = 'thread_gone', closed_at = ?2 WHERE id = ?1",
            [&message, at],
        )?;
        if told {
            let peer = if sender == thread { receiver } else { sender };
            notices.push((peer, message));
        }
    }
    Ok(notices)
}
