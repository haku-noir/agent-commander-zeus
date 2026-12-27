//! 覚えたブラウザ（`browsers`。docs/DETAIL.md 11章）。鍵そのものは置かない。**画面と端末のリンクからだけ呼ぶ。**

use rusqlite::params;

use super::ChangeError;
use super::places::item;
use crate::db::{Reader, Writer};
use crate::{Applied, Operation, StoreError, TurnError, Ulid};

/// 一覧の一行
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BrowserRow {
    pub id: String,
    pub name: String,
    pub added_at: String,
    pub last_used_at: String,
}

impl Reader {
    /// 覚えたブラウザ。足した順
    pub fn browsers(&self) -> Result<Vec<BrowserRow>, StoreError> {
        let sql = "SELECT id, name, added_at, last_used_at FROM browsers ORDER BY added_at, id";
        let mut read = self.conn.prepare(sql)?;
        let found = read.query_map([], |row| {
            Ok(BrowserRow {
                id: row.get(0)?,
                name: row.get(1)?,
                added_at: row.get(2)?,
                last_used_at: row.get(3)?,
            })
        })?;
        Ok(found.collect::<Result<_, _>>()?)
    }
}

impl Writer {
    /// 番号で足す。番号を出したブラウザ `by` が、もう外されていれば、足さずに `None`。
    /// 外すのと同じ書き込みの列で確かめるので、外した後に増えることはない
    pub fn add_browser_by(
        &mut self,
        by: Ulid,
        name: &str,
        digest: &[u8; 32],
    ) -> Result<Option<Ulid>, TurnError> {
        self.change(|tx| {
            let sql = "SELECT 1 FROM browsers WHERE id = ?1";
            if !tx.conn().prepare(sql)?.exists([by.to_string()])? {
                return Ok(None);
            }
            let (me, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
            tx.conn().execute(
                "INSERT INTO browsers (id, name, key_digest, added_at, last_used_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![me.to_string(), name, digest, at],
            )?;
            Ok(Some(me))
        })
    }

    /// 一覧から外す。鍵は、次の呼び出しから使えない
    pub fn remove_browser(
        &mut self,
        operation: &Operation<'_>,
        browser: Ulid,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = browser.to_string();
            let sql = "DELETE FROM browsers WHERE id = ?1";
            if tx.conn().execute(sql, [&me])? == 0 {
                return Err(ChangeError::NotThere("ブラウザ"));
            }
            Ok(vec![item("browser", &me, None, false)])
        })
    }
}
