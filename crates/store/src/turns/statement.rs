//! 代理の記録の、元の発言（docs/DETAIL.md 12章「代理の記録の見せ方」、ACZ-45）。

use acz_rules::{OriginRefusal, ThreadId, TurnNo, proxy_origin};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::TurnError;
use super::names::id;
use super::read::rows;
use crate::db::Reader;

/// 代理の記録の発端にある、利用者の発言
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Statement {
    /// `said`（利用者の発言がある）、`none`（ない）、`undone`（取り消した応答）、`undelivered`（送っていないか、届いたか
    /// 分からない）、`lost`（会話を消したか、控えから戻して失った）、`not_found`
    pub state: &'static str,
    /// 書いたままの発言。`undone` でも返す
    pub words: Vec<Words>,
    /// 分岐して写した応答なら、元の応答
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Words {
    pub text: String,
    /// 問いへの答えなら、尋ねた文
    pub question: Option<String>,
    pub at: String,
}

impl Reader {
    /// 発端のTurnの、利用者の発言。あるかは、エージェントが記録する前の確かめ（10章）と、同じ規則で決める
    pub fn statement(&self, who: ThreadId, turn: TurnNo) -> Result<Statement, TurnError> {
        let me = id(who.0);
        let empty = |state| Statement {
            state,
            words: vec![],
            from: None,
        };
        let no = turn.0.cast_signed();
        let lost = "SELECT 1 FROM lost_turns WHERE thread_id = ?1 AND ?2 BETWEEN first AND last";
        let lost = self.conn.prepare_cached(lost)?.exists(params![me, no])?;
        let sql = "SELECT deleted_at NOTNULL FROM threads WHERE id = ?1";
        let gone: Option<bool> = self
            .conn
            .query_row(sql, [&me], |row| row.get(0))
            .optional()?;
        match gone {
            None => return Ok(empty("not_found")),
            Some(gone) if gone || lost => return Ok(empty("lost")),
            Some(_) => {}
        }
        let state = match proxy_origin(self.origin_turn(who, Some(turn))?.as_ref()) {
            Ok(()) => "said",
            Err(OriginRefusal::NoUserWords) => "none",
            Err(OriginRefusal::Undone) => "undone",
            Err(OriginRefusal::NotDelivered) => return Ok(empty("undelivered")),
            Err(OriginRefusal::NoSuchTurn) => return Ok(empty("not_found")),
        };
        let sql = "SELECT i.body, q.subject ->> '$.question', i.created_at
                   FROM turn_inputs AS i LEFT JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
                   WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.kind = 'user' AND i.withdrawn_at IS NULL
                       AND i.body NOTNULL AND (i.delivery = 'with_turn' OR i.steer_state = 'read') ORDER BY i.id";
        let words = rows(&self.conn, sql, params![me, no], |row| {
            Ok(Words {
                text: row.get(0)?,
                question: row.get(1)?,
                at: row.get(2)?,
            })
        })?;
        let sql = "SELECT forked_from FROM threads WHERE id = ?1 AND forked_turn >= ?2";
        let from: Option<String> = self
            .conn
            .query_row(sql, params![me, no], |row| row.get(0))
            .optional()?;
        Ok(Statement {
            state,
            words,
            from: from.map(|from| format!("acz:thread/{from}#turn={no}")),
        })
    }
}
