//! リポジトリの凍結の印（docs/DETAIL.md 10章）。OSの設定は、`acz-broker` が組み合わせる。
//!
//! 効いているまとめての許しは、印を付けると、表の決まりで終わる。

use acz_rules::ThreadId;
use rusqlite::{OptionalExtension, params};

use super::names::number;
use super::push::{settle, tell};
use super::read::rows;
use super::{ChangeError, TurnError};
use crate::Ulid;
use crate::db::{WriteTx, Writer};

const REPOSITORY: ChangeError = ChangeError::NotThere("リポジトリ");

/// 登録してある作業場所の、リポジトリと場所
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryPlace {
    pub repository: String,
    pub path: String,
}

impl Writer {
    /// 凍結の印を付け、待っているpushの確認を取り下げて、会話に知らせる。もう凍結していても、同じに行う。
    ///
    /// その作業場所を使っている会話を返す。会話を止めるのは、呼んだ側
    pub fn freeze_repository(&mut self, repository: &str) -> Result<Vec<ThreadId>, ChangeError> {
        self.change(|tx| {
            let at = tx.now();
            let sql = "UPDATE repositories SET frozen_at = ifnull(frozen_at, ?2) WHERE id = ?1";
            if tx.conn().execute(sql, params![repository, at])? == 0 {
                return Err(REPOSITORY);
            }
            // 履歴が混じったpushは、別のリポジトリに登録してあることがある
            let sql = "SELECT id, thread_id FROM approvals
                       WHERE kind = 'push' AND state = 'waiting' AND (repository_id = ?1 OR EXISTS (
                           SELECT 1 FROM json_each(subject, '$.repositories'), repositories AS r
                           WHERE r.id = ?1 AND value IN (r.id, r.root_commit)))
                       ORDER BY id";
            let waiting: Vec<(String, String)> = rows(tx.conn(), sql, [repository], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
            for (push, who) in waiting {
                let push = Ulid::from_number(number(&push)?);
                settle(tx, push, "withdrawn", Some("リポジトリを凍結した"))?;
                tell(tx, ThreadId(number(&who)?), push)?;
            }
            Ok(threads_in(tx, repository)?)
        })
    }

    /// 凍結の印を消す。その作業場所を使っている会話を返す
    pub fn thaw_repository(&mut self, repository: &str) -> Result<Vec<ThreadId>, ChangeError> {
        self.change(|tx| {
            let sql = "UPDATE repositories SET frozen_at = NULL WHERE id = ?1";
            if tx.conn().execute(sql, [repository])? == 0 {
                return Err(REPOSITORY);
            }
            Ok(threads_in(tx, repository)?)
        })
    }

    /// 凍結の印があるか。リポジトリがなければ `None`
    pub fn is_frozen(&self, repository: &str) -> Result<Option<bool>, TurnError> {
        let sql = "SELECT frozen_at IS NOT NULL FROM repositories WHERE id = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        Ok(read.query_row([repository], |row| row.get(0)).optional()?)
    }

    pub fn frozen_repositories(&self) -> Result<Vec<String>, TurnError> {
        let sql = "SELECT id FROM repositories WHERE frozen_at IS NOT NULL ORDER BY id";
        rows(&self.conn, sql, [], |row| row.get(0))
    }

    /// 登録してある作業場所。片付けたものも入る。フォルダは残っているため
    pub fn repository_places(&self) -> Result<Vec<RepositoryPlace>, TurnError> {
        let sql = "SELECT repository_id, path FROM workspaces
                   WHERE repository_id IS NOT NULL ORDER BY repository_id, id";
        rows(&self.conn, sql, [], |row| {
            Ok(RepositoryPlace {
                repository: row.get(0)?,
                path: row.get(1)?,
            })
        })
    }

    /// リポジトリを見分ける番号。最初のコミットがまだ結び付いていなければ `None`
    pub fn repository_root(&self, repository: &str) -> Result<Option<String>, TurnError> {
        let sql = "SELECT root_commit FROM repositories WHERE id = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        let root = read.query_row([repository], |row| row.get(0)).optional()?;
        Ok(root.flatten())
    }
}

/// 片付けていない会話だけ
fn threads_in(tx: &WriteTx<'_>, repository: &str) -> Result<Vec<ThreadId>, TurnError> {
    let sql = "SELECT t.id FROM threads AS t JOIN workspaces AS w ON w.id = t.workspace_id
               WHERE w.repository_id = ?1 AND t.archived_at IS NULL AND t.deleted_at IS NULL
               ORDER BY t.id";
    let found: Vec<String> = rows(tx.conn(), sql, [repository], |row| row.get(0))?;
    found.iter().map(|id| Ok(ThreadId(number(id)?))).collect()
}
