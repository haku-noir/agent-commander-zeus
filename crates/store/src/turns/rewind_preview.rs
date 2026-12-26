//! 巻き戻しの前に示すもの（docs/DETAIL.md）。実際に巻き戻してから読み、確定させずに終える。

use acz_rules::{ThreadId, TurnNo};
use rusqlite::{Connection, params};
use serde_json::json;

use super::names::id;
use super::read::rows;
use super::rewind::{Undone, undo};
use super::{ChangeError, Moved, RewindSeen, TurnError, notes};
use crate::StoreError;
use crate::db::Writer;

/// 送ったか、送れたか分からないpush
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentPush {
    /// 許可の番号
    pub id: String,
    pub remote: String,
    /// `sent` か `unknown`
    pub state: String,
}

/// 巻き戻しで起きることと、戻らないもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindPreview {
    pub seen: RewindSeen,
    /// もう一度届くもの。元の順で、番号は元の入力
    pub again: Vec<Moved>,
    /// 取り下げる待ちの入力
    pub withdrawn: Vec<Moved>,
    /// 取り下げる、相手がまだ読んでいないもの
    pub called_off: Vec<Moved>,
    /// 取り下げる許可と問いの、種類と数
    pub approvals: Vec<(String, u64)>,
    /// 取り消すTurnで頼んだことへの返事のうち、待ちに残る数
    pub replies_waiting: u64,
    /// 現在地の版の番号と項目の数。今と、戻した後
    pub note: (i64, usize),
    pub note_after: (i64, usize),
    /// 取り消すTurnで変わったファイル。戻らない
    pub files: Vec<String>,
    /// 取り消すTurnで送ったpush。戻らない
    pub pushes: Vec<SentPush>,
    /// 取り消すTurnで起動した会話。残る
    pub started: Vec<String>,
    /// ほかの会話が受け取ったもの。会話と件数
    pub received: Vec<(String, u64)>,
    /// 答えを待っているWMHとKBPの対象の数。答えは、戻した後も届く
    pub awaited: u64,
}

/// 読んだ後、確定させずに終える
enum Look {
    Seen(Box<RewindPreview>),
    Failed(ChangeError),
}

impl From<StoreError> for Look {
    fn from(error: StoreError) -> Self {
        Self::Failed(error.into())
    }
}

impl Writer {
    /// 巻き戻す前に見る。何も変えない。行えないなら、行うときと同じわけで断る
    pub fn preview_rewind(
        &mut self,
        who: ThreadId,
        to: TurnNo,
    ) -> Result<RewindPreview, ChangeError> {
        let done = self.change(|tx| -> Result<(), Look> {
            let me = id(who.0);
            let note = notes::shown(tx.conn(), &me).map_err(|why| Look::Failed(why.into()))?;
            let undone = undo(tx, who, to, None).map_err(Look::Failed)?;
            let seen = look(tx.conn(), &me, undone, note);
            Err(Look::Seen(Box::new(
                seen.map_err(|why| Look::Failed(why.into()))?,
            )))
        });
        match done {
            Err(Look::Seen(preview)) => Ok(*preview),
            Err(Look::Failed(why)) => Err(why),
            Ok(()) => unreachable!("下読みは、いつも確定させずに終える"),
        }
    }
}

/// 巻き戻した後の形から、示すものを読む
fn look(
    conn: &Connection,
    me: &str,
    undone: Undone,
    note: (i64, usize),
) -> Result<RewindPreview, TurnError> {
    let turns = json!(undone.seen.turns).to_string();
    let of = params![me, turns];
    let sql = "SELECT count(*) FROM turn_inputs AS i
               JOIN turns AS t ON t.thread_id = i.thread_id AND t.number = i.turn
               JOIN messages AS x ON x.id = i.message_id
               JOIN messages AS m ON m.id = iif(x.kind = 'reply', x.reply_to, x.id)
               WHERE i.thread_id = ?1 AND t.state = 'waiting' AND i.withdrawn_at IS NULL
                   AND i.kind IN ('reply', 'closed', 'undelivered') AND m.from_thread = ?1
                   AND m.from_turn IN (SELECT value FROM json_each(?2))";
    let replies_waiting: i64 = conn.prepare_cached(sql)?.query_row(of, |row| row.get(0))?;
    let sql = "SELECT DISTINCT path FROM turn_files
               WHERE thread_id = ?1 AND turn IN (SELECT value FROM json_each(?2)) ORDER BY path";
    let files = rows(conn, sql, params![me, turns], |row| row.get(0))?;
    let sql = "SELECT id, remote, send_state FROM approvals
               WHERE thread_id = ?1 AND kind = 'push' AND send_state IN ('sent', 'unknown')
                   AND turn IN (SELECT value FROM json_each(?2)) ORDER BY id";
    let pushes = rows(conn, sql, params![me, turns], |row| {
        Ok(SentPush {
            id: row.get(0)?,
            remote: row.get(1)?,
            state: row.get(2)?,
        })
    })?;
    // 起動した会話は、初めに送った依頼を出したTurnで決まる
    let sql = "SELECT t.id FROM threads AS t WHERE t.started_by = ?1
               AND (SELECT m.from_turn FROM messages AS m
                    WHERE m.from_thread = ?1 AND m.to_thread = t.id ORDER BY m.id LIMIT 1)
                   IN (SELECT value FROM json_each(?2))
               ORDER BY t.id";
    let started = rows(conn, sql, params![me, turns], |row| row.get(0))?;
    // 届いて読まれたメッセージと、ほかの会話が読んだTurn
    let sql = "SELECT other, count(*) FROM (
                   SELECT m.to_thread AS other, m.id AS what FROM messages AS m
                   WHERE m.from_thread = ?1
                       AND m.from_turn IN (SELECT value FROM json_each(?2))
                       AND EXISTS (SELECT 1 FROM turn_inputs AS r
                           JOIN turns AS u ON u.thread_id = r.thread_id AND u.number = r.turn
                           WHERE r.message_id = m.id AND r.thread_id = m.to_thread
                               AND r.withdrawn_at IS NULL AND u.state <> 'waiting')
                   UNION
                   SELECT g.thread_id, g.ref FROM given_items AS g
                   WHERE g.thread_id <> ?1 AND g.how <> 'omitted' AND g.ref IN
                       (SELECT 'acz:thread/' || ?1 || '#turn=' || value FROM json_each(?2))
               ) GROUP BY other ORDER BY other";
    let received = rows(conn, sql, params![me, turns], |row| {
        Ok((row.get(0)?, row.get::<_, i64>(1)?.cast_unsigned()))
    })?;
    let sql = "SELECT count(*) FROM awaited WHERE thread_id = ?1 AND ended_at IS NULL";
    let awaited: i64 = conn
        .prepare_cached(sql)?
        .query_row([me], |row| row.get(0))?;
    Ok(RewindPreview {
        note,
        note_after: notes::shown(conn, me)?,
        seen: undone.seen,
        again: undone.again,
        withdrawn: undone.withdrawn,
        called_off: undone.called_off,
        approvals: undone.approvals,
        replies_waiting: replies_waiting.cast_unsigned(),
        files,
        pushes,
        started,
        received,
        awaited: awaited.cast_unsigned(),
    })
}
