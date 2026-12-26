//! 画面の「くわしく」で読む、応答一つの中身。渡したもの、変わったファイル、使った量。
//!
//! 会話の値（送ってよいか）は、返さない。

use acz_rules::ThreadId;
use rusqlite::params;
use serde::Serialize;

use super::TurnError;
use super::names::id;
use super::read::rows;
use super::screen::{EventRow, Page, TurnRow, event_rows};
use crate::db::Reader;

/// 渡したもの、省いたもの、開いたものの一つ
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GivenRow {
    /// `given`、`omitted`、`opened`
    pub how: String,
    /// まとまりの記号。`acz`（添えた文）、`rules:…`、`task`、`knowledge`、`talk` など
    pub section: Option<String>,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub title: Option<String>,
    /// 版や範囲
    pub range: Option<String>,
    pub bytes: Option<u64>,
    /// まとめて省いた件数。省いたもののほかは1
    pub count: u64,
    /// 省いたわけと、渡し方の記号
    pub reason: Option<String>,
    /// ほかに原本がない文章
    pub text: Option<String>,
}

/// 使った量。プロバイダが知らせなかった項目は `None`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsedRow {
    pub provider: String,
    pub model: Option<String>,
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnDetail {
    /// 渡した順
    pub items: Vec<GivenRow>,
    /// 作業場所からの相対。外のものは `..` だけ
    pub files: Vec<String>,
    /// 知らされた順。知らされていなければ空
    pub usage: Vec<UsedRow>,
}

/// 応答一つと、その記録
#[derive(Debug, Clone, Serialize)]
pub struct WholeTurn {
    pub turn: TurnRow,
    /// 書いた順
    pub events: Vec<EventRow>,
    /// まだ後がある
    pub more: bool,
}

impl Reader {
    /// その応答がなければ（消した会話も）偽
    fn has_turn(&self, me: &str, no: i64) -> Result<bool, TurnError> {
        let found = "SELECT 1 FROM turns AS t JOIN threads AS h ON h.id = t.thread_id
                     WHERE t.thread_id = ?1 AND t.number = ?2 AND h.deleted_at IS NULL";
        Ok(self.conn.prepare_cached(found)?.exists(params![me, no])?)
    }

    /// `after` より後の記録を、`limit` 件まで添える。その応答がなければ `None`
    pub fn whole_turn(
        &self,
        who: ThreadId,
        turn: u64,
        after: i64,
        limit: usize,
    ) -> Result<Option<WholeTurn>, TurnError> {
        let (me, no) = (id(who.0), i64::try_from(turn).unwrap_or(0));
        if !self.has_turn(&me, no)? {
            return Ok(None);
        }
        let (found, _) = self.turn_rows(who, Page::After(no - 1), 1)?;
        let Some(row) = found.into_iter().find(|one| one.number == turn) else {
            return Ok(None);
        };
        let sql = "SELECT seq, id, turn, kind, at, text, data, result_head, result_tail, result_size
                   FROM events WHERE thread_id = ?1 AND turn = ?2 AND seq > ?3 ORDER BY seq LIMIT ?4";
        let most = limit as i64 + 1;
        let mut events = event_rows(&self.conn, sql, params![me, no, after, most])?;
        let more = events.len() > limit;
        events.truncate(limit);
        Ok(Some(WholeTurn {
            turn: row,
            events,
            more,
        }))
    }

    /// その応答がなければ（消した会話も）`None`
    pub fn turn_detail(&self, who: ThreadId, turn: u64) -> Result<Option<TurnDetail>, TurnError> {
        let (me, no) = (id(who.0), i64::try_from(turn).unwrap_or(0));
        if !self.has_turn(&me, no)? {
            return Ok(None);
        }
        let sql =
            "SELECT g.how, g.section, g.ref, g.title, g.range, g.bytes, g.count, g.reason, t.text
                   FROM given_items AS g LEFT JOIN given_texts AS t ON t.id = g.text_id
                   WHERE g.thread_id = ?1 AND g.turn = ?2 ORDER BY g.position";
        let items = rows(&self.conn, sql, params![me, no], |row| {
            Ok(GivenRow {
                how: row.get(0)?,
                section: row.get(1)?,
                reference: row.get(2)?,
                title: row.get(3)?,
                range: row.get(4)?,
                bytes: row.get::<_, Option<i64>>(5)?.map(i64::cast_unsigned),
                count: row.get::<_, i64>(6)?.cast_unsigned(),
                reason: row.get(7)?,
                text: row.get(8)?,
            })
        })?;
        let sql = "SELECT path FROM turn_files WHERE thread_id = ?1 AND turn = ?2 ORDER BY path";
        let files = rows(&self.conn, sql, params![me, no], |row| row.get(0))?;
        let sql = "SELECT provider, model, input_tokens, cached_tokens, output_tokens
                   FROM usage_records WHERE thread_id = ?1 AND turn = ?2 ORDER BY id";
        let usage = rows(&self.conn, sql, params![me, no], |row| {
            let count = |at| {
                let read = row.get::<_, Option<i64>>(at);
                read.map(|read| read.map(i64::cast_unsigned))
            };
            Ok(UsedRow {
                provider: row.get(0)?,
                model: row.get(1)?,
                input: count(2)?,
                cached: count(3)?,
                output: count(4)?,
            })
        })?;
        Ok(Some(TurnDetail {
            items,
            files,
            usage,
        }))
    }
}
