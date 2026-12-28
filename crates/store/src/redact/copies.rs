//! WMHとKBPで消された対象の、写しを消す（docs/DETAIL.md 11章「秘密を消す」）。
//!
//! 消すのは、行の参照から、その対象から来たと分かるものだけ。渡したものの題、会話に届けた知らせの文、利用者への知らせの題。
//! 消した時刻より、確かに後に写したものは残す。前か後かが分からなければ消す。
//! 中身を知らないので、発言の中の写しは探さない。印、`acz changes`、消去の記録は、[`Writer::redact`] と同じに残すので、
//! 控えから戻しても、消えたまま。

use rusqlite::params;
use serde_json::json;

use crate::db::Writer;
use crate::marks::{Redaction, note_redaction};
use crate::reapply::SIGN;
use crate::turns::{GIVEN_LATER, Object, READ_LATER, comparable, spellings};
use crate::{StoreError, TurnError};

/// `?1` は、消された対象を指す参照の並び（[`spellings`]）
const OWN: &str = "(SELECT value FROM json_each(?1))";

impl Writer {
    /// `reference` の写しのうち、`at` より後に写したと言えないものを消す。消したものがあれば真。もう一度呼んでも、二度は
    /// 消さない
    pub fn erase_copies(
        &mut self,
        reference: &str,
        at: Option<&str>,
        by: Option<&str>,
    ) -> Result<bool, TurnError> {
        let mut tx = self.begin()?;
        let own = spellings(tx.conn(), reference)?;
        tx.conn()
            .execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
        let row = params![own, SIGN, comparable(at)];
        let mut places: Vec<String> = vec![];
        for sql in [
            format!(
                "UPDATE given_items SET title = ?2 WHERE ref IN {OWN} AND title <> ?2
                             -- Taskを読めなかったTurnには、前に渡した題を写してある。消すものと同じ題なら、後の行も消す
                             AND title IN (SELECT title FROM given_items WHERE ref IN {OWN} AND NOT {GIVEN_LATER})
                         RETURNING 'given_items:' || thread_id || '/' || turn || '/' || position"
            ),
            format!(
                "UPDATE turn_inputs SET body = ?2 WHERE origin_ref IN {OWN} AND body <> ?2 AND NOT {READ_LATER} RETURNING 'turn_inputs:' || id"
            ),
            format!(
                "UPDATE notifications SET body = json_set(body, '$.title', ?2)
                         WHERE body ->> '$.ref' IN {OWN} AND body ->> '$.title' <> ?2 AND ?3 IS ?3
                             -- 題は、古い写しから取ることがあるので、時刻では決められない。今残した題と同じなら、残す
                             AND body ->> '$.title' NOT IN (
                                 SELECT title FROM given_items WHERE ref IN {OWN} AND title NOTNULL)
                         RETURNING 'notifications:' || id"
            ),
        ] {
            let mut read = tx.conn().prepare(&sql)?;
            let found = read.query_map(row, |row| row.get(0))?;
            places.extend(found.collect::<Result<Vec<String>, _>>()?);
        }
        if places.is_empty() {
            // 口を開けたことも、残さない
            return Ok(false);
        }
        let mut read = tx.conn().prepare(&format!(
            "SELECT thread_id, min(turn) FROM (
                 SELECT thread_id, turn, ref AS own FROM given_items WHERE title = ?2
                 UNION ALL SELECT thread_id, turn, origin_ref FROM turn_inputs WHERE body = ?2)
             WHERE own IN {OWN} GROUP BY thread_id"
        ))?;
        let talks = read.query_map(params![own, SIGN], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let talks: Vec<(String, Option<i64>)> = talks.collect::<Result<_, _>>()?;
        drop(read);
        let (op, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
        let redaction = Redaction {
            op: op.clone(),
            asked: false,
            found: true,
            by: by.map(str::to_owned),
            at: at.clone(),
            talks,
        };
        note_redaction(tx.conn(), &redaction)?;
        tx.conn().execute(
            "INSERT INTO erasures (op_id, places, reason, actor, at, finished_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![op, json!(places).to_string(), format!("元が消された：{}", Object::of(reference).base), by, at],
        )?;
        for (thread, first) in &redaction.talks {
            tx.conn().execute(
                "INSERT INTO changes (type, thread_id, first_turn, actor, op_id, at)
                     VALUES ('redacted', ?1, ?2, ?3, ?4, ?5)",
                params![thread, first, by, op, at],
            )?;
        }
        tx.conn().execute("DELETE FROM erase_gate", [])?;
        tx.commit()?;
        Ok(true)
    }
}
