//! 利用上限で中断したThreadと、自動で続けるかの設定。続けるかを決めるのは実行係で、続きの入力は
//! [`Op::Resume`](acz_rules::Op::Resume) が作る。

use acz_rules::{Hold, NextStep, Reason, ThreadId, Time, TurnNo, after_limit, next_step};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::names::id;
use super::read::{self, Depth};
use super::{TurnError, Want, time};
use crate::StoreError;
use crate::db::Writer;

pub(super) const AUTO_RESUME: &str = "auto_resume";

/// 解除を待って続けられるThread。ほかに止める理由のあるものと、解除の時刻が分からないものは入らない
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limited {
    pub thread: ThreadId,
    /// 中断したTurn
    pub turn: TurnNo,
    /// 上限に達したSessionのプロバイダ
    pub provider: Option<String>,
    pub until: Time,
    /// 上限で終わった時刻
    pub limited_at: Time,
    /// そのとき会話に残した、利用枠の値（種類が `limit` の記録）。残していなければ `None`
    pub quota: Option<Value>,
    /// 続けて上限で終わった回数。1から
    pub in_a_row: u32,
}

impl Writer {
    pub fn limited(&self) -> Result<Vec<Limited>, TurnError> {
        let mut found = vec![];
        for who in read::limited(&self.conn)? {
            let thread = match read::thread(&self.conn, who, &Want::default(), Depth::Needed) {
                Ok(Some(thread)) => thread,
                Ok(None) | Err(TurnError::Mismatch(_)) => continue,
                Err(error) => return Err(error),
            };
            let until = thread.holds().as_slice().iter().find_map(|h| match h {
                Hold::UsageLimit { until } => *until,
                _ => None,
            });
            let (Some(turn), Some(until)) = (after_limit(&thread), until) else {
                continue;
            };
            // 時刻だけで外れる理由がすべて外れた先で見る
            let free = match next_step(&thread, Time(i64::MAX)) {
                NextStep::Prepare(_) => true,
                NextStep::Wait(reasons) => reasons
                    .iter()
                    .all(|r| matches!(r, Reason::NothingWaiting | Reason::Preparing(_))),
            };
            if !free {
                continue;
            }
            let (me, no) = (id(who.0), turn.0.cast_signed());
            let sql = "SELECT turns.ended_at, sessions.provider,
                           (SELECT data FROM events WHERE thread_id = ?1 AND turn = ?2
                            AND kind = 'limit' ORDER BY seq DESC LIMIT 1)
                       FROM turns LEFT JOIN sessions ON sessions.id = session_id
                       WHERE turns.thread_id = ?1 AND number = ?2";
            let mut read = self.conn.prepare_cached(sql)?;
            let (ended, provider, quota): (String, Option<String>, Option<String>) = read
                .query_row(params![me, no], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
            let quota = quota.map(|text| serde_json::from_str(&text));
            found.push(Limited {
                thread: who,
                turn,
                provider,
                until,
                limited_at: time::read(&ended)?,
                quota: quota.transpose().map_err(StoreError::from)?,
                in_a_row: self.limits_in_a_row(&me)?,
            });
        }
        Ok(found)
    }

    /// 最後に応答したTurnから、さかのぼって数える
    fn limits_in_a_row(&self, me: &str) -> Result<u32, TurnError> {
        let sql = "SELECT count(*) FROM turns WHERE thread_id = ?1 AND undone = 0
                       AND answer_order > ifnull((SELECT max(answer_order) FROM turns
                           WHERE thread_id = ?1 AND undone = 0 AND why IS NOT 'usage_limit'), 0)";
        let mut read = self.conn.prepare_cached(sql)?;
        Ok(read.query_row([me], |row| row.get(0))?)
    }

    /// 利用上限が解けたときに、自動で続けるか。決めていなければ続ける。読めない値なら、続けない
    pub fn auto_resume(&self) -> Result<bool, TurnError> {
        auto_resume(&self.conn)
    }

    pub fn set_auto_resume(&mut self, on: bool) -> Result<(), TurnError> {
        self.change(|tx| {
            let at = tx.now();
            tx.conn().execute(
                "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET value = ?2, updated_at = ?3",
                params![AUTO_RESUME, on.to_string(), at],
            )?;
            Ok(())
        })
    }
}

pub(super) fn auto_resume(conn: &Connection) -> Result<bool, TurnError> {
    let sql = "SELECT value FROM settings WHERE key = ?1";
    let mut read = conn.prepare_cached(sql)?;
    let value: Option<String> = read.query_row([AUTO_RESUME], |row| row.get(0)).optional()?;
    Ok(value.is_none_or(|value| value == "true"))
}
