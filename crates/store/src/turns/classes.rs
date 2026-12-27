//! 道具の分類（`tool_classes`）を、利用者が画面で決める（docs/DETAIL.md 10章）。**画面からだけ呼ぶ。** 「読むだけ」に
//! すると、尋ねずに通るようになるため。
//!
//! 分類を消す口はない。分類がない道具は、「外へ書く・課金がある」道具と同じく、毎回尋ねる。

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::ChangeError;
use crate::db::{Reader, Writer};
use crate::{Applied, Item, Operation, StoreError};

fn all<T>(
    conn: &Connection,
    sql: &str,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, StoreError> {
    let mut found = conn.prepare(sql)?;
    let found = found.query_map([], read)?;
    Ok(found.collect::<Result<_, _>>()?)
}

impl Reader {
    /// 分類した道具の鍵と、外へ書くか課金があるか
    pub fn tool_classes(&self) -> Result<Vec<(String, bool)>, StoreError> {
        let sql = "SELECT tool, class = 'external' FROM tool_classes";
        all(&self.conn, sql, |row| Ok((row.get(0)?, row.get(1)?)))
    }

    /// 許可を尋ねたことのある、MCPの道具（サーバーと道具の名前）
    pub fn asked_tools(&self) -> Result<Vec<(String, String)>, StoreError> {
        let sql = "SELECT DISTINCT json_extract(node.value, '$.server'), json_extract(node.value, '$.tool')
                   FROM approvals AS a, json_tree(a.subject, '$.act') AS node
                   WHERE node.type = 'object' AND json_extract(node.value, '$.do') = 'mcp'";
        all(&self.conn, sql, |row| Ok((row.get(0)?, row.get(1)?)))
    }
}

impl Writer {
    /// `seen` は、画面が見ていた分類（`external` かどうか）で、まだ分類がなければ `None`
    pub fn set_tool_class(
        &mut self,
        operation: &Operation<'_>,
        tool: &str,
        external: bool,
        seen: Option<bool>,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let sql = "SELECT class = 'external' FROM tool_classes WHERE tool = ?1";
            let now: Option<bool> = tx
                .conn()
                .query_row(sql, [tool], |row| row.get(0))
                .optional()?;
            if now != seen {
                return Err(ChangeError::Stale);
            }
            let sql = "INSERT INTO tool_classes (tool, class, decided_at) VALUES (?1, ?2, ?3)
                       ON CONFLICT DO UPDATE SET class = ?2, decided_at = ?3";
            let class = if external { "external" } else { "read" };
            let at = tx.now();
            tx.conn().execute(sql, params![tool, class, at])?;
            Ok::<_, ChangeError>(Vec::<Item>::new())
        })
    }
}
