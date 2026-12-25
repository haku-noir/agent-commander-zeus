//! 会話のエージェントが読む、今の現在地（`acz note show`。6章、9章）。

use acz_rules::{CanGive, ThreadId};
use rusqlite::OptionalExtension;

use super::status::store;
use super::{OpenError, is_open};
use crate::Ulid;
use crate::ai::{Access, AiValue};
use crate::db::Reader;
use crate::turns::{NoteRow, note_answering, note_with_origin};
use crate::values::Computed;

/// 返す現在地と、会話の値のファイルに書くもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteShown {
    pub note: NoteRow,
    /// 参照と値。読んだことから、後の応答の値が決まる
    pub shown: Vec<(String, AiValue)>,
}

impl Reader {
    /// `provider` に送れないときと、`untold` で、制限のあるものを返せないときは `None`。わけは返さない。
    ///
    /// 値は、書いた所（Turnと、それまでに読んだ数）からたどる。今応答しているTurnで書いたものは、そのTurnが読んだ
    /// ものだけでできているので、参照を書き足さない
    pub fn note_for_agent(
        &self,
        who: ThreadId,
        provider: &str,
        untold: bool,
    ) -> Result<Option<NoteShown>, OpenError> {
        let tx = self.conn.unchecked_transaction()?;
        let me = Ulid::from_number(who.0).to_string();
        let (note, origin) = note_with_origin(&tx, &me).map_err(store)?;
        let mut shown = vec![];
        if note.version == 0 {
            return Ok(Some(NoteShown { note, shown }));
        }
        let sql = "SELECT ai FROM threads WHERE id = ?1";
        let own: Option<String> = tx.query_row(sql, [&me], |row| row.get(0)).optional()?;
        let own: AiValue = own
            .and_then(|own| own.parse().ok())
            .unwrap_or_else(AiValue::closed);
        let mut value = own.clone();
        let mut given = own.of(provider) == Access::Allow;
        if let Some((turn, reads)) = origin {
            let values = Computed::read(&tx)?;
            value = value.strictest(&values.written(&me, turn, Some(reads)));
            given &= values.can_give_written(&me, turn, Some(reads), who, provider) == CanGive::Yes;
            if note_answering(&tx, &me).map_err(store)? != Some(turn) {
                shown.push((format!("acz:thread/{me}#turn={turn}"), value.clone()));
            }
        }
        if !given || (untold && !is_open(&value)) {
            return Ok(None);
        }
        Ok(Some(NoteShown { note, shown }))
    }
}
