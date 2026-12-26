//! WMHとKBPで消された対象の、写しを消す（docs/DETAIL.md 11章「秘密を消す」）。
//!
//! 消すのは、行の参照から、その対象から来たと分かるものだけ。渡したものの題、会話に届けた知らせの文、利用者への知らせの題。
//! 中身を知らないので、発言の中の写しは探さない。印、`acz changes`、消去の記録は、[`Writer::redact`] と同じに残すので、
//! 控えから戻しても、消えたまま。

use rusqlite::params;
use serde_json::json;

use crate::db::Writer;
use crate::marks::{Redaction, note_erasure, note_redaction};
use crate::reapply::SIGN;
use crate::turns::base_of;
use crate::{StoreError, TurnError};

/// 参照が、消された対象を指すか。版が書いてあれば、その版と、版の分からないもの
fn same(column: &str) -> String {
    format!("({column} IN (?1, ?2) OR (?1 = ?2 AND {column} GLOB ?2 || '@*'))")
}

impl Writer {
    /// `reference` の写しを消す。消したものがあれば真。もう一度呼んでも、二度は消さない
    pub fn erase_copies(&mut self, reference: &str, by: Option<&str>) -> Result<bool, TurnError> {
        let base = base_of(reference);
        let mut tx = self.begin()?;
        tx.conn()
            .execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
        let row = params![reference, base, SIGN];
        let mut places: Vec<String> = vec![];
        for own in [
            format!(
                "UPDATE given_items SET title = ?3 WHERE {} AND title <> ?3
                         RETURNING 'given_items:' || thread_id || '/' || turn || '/' || position",
                same("ref")
            ),
            format!(
                "UPDATE turn_inputs SET body = ?3 WHERE {} AND body <> ?3 RETURNING 'turn_inputs:' || id",
                same("origin_ref")
            ),
            format!(
                "UPDATE notifications SET body = json_set(body, '$.title', ?3)
                         WHERE {} AND body ->> '$.title' <> ?3 RETURNING 'notifications:' || id",
                same("body ->> '$.ref'")
            ),
        ] {
            let mut read = tx.conn().prepare(&own)?;
            let found = read.query_map(row, |row| row.get(0))?;
            places.extend(found.collect::<Result<Vec<String>, _>>()?);
        }
        if places.is_empty() {
            // 口を開けたことも、残さない
            return Ok(false);
        }
        let mut read = tx.conn().prepare(&format!(
            "SELECT thread_id, min(turn) FROM (
                 SELECT thread_id, turn, ref AS own FROM given_items WHERE title = ?3
                 UNION ALL SELECT thread_id, turn, origin_ref FROM turn_inputs WHERE body = ?3)
             WHERE {} GROUP BY thread_id",
            same("own")
        ))?;
        let talks = read.query_map(row, |row| Ok((row.get(0)?, row.get(1)?)))?;
        let talks: Vec<(String, Option<i64>)> = talks.collect::<Result<_, _>>()?;
        drop(read);
        let (op, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
        note_erasure(tx.conn(), &op)?;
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
            params![op, json!(places).to_string(), format!("元が消された：{base}"), by, at],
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
