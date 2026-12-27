//! 会話を消す前に見せるものと、見たとおりに消すこと（docs/DETAIL.md 11章「会話を消すとき」）。
//!
//! 消すこと自体は [`Writer::erase_talk`]。ここは、見た後に増えていないかを、消すのと同じ確定の中で確かめる。減っていた分は、
//! 見たより少なく失うだけなので、断らない。

use std::collections::BTreeSet;

use acz_rules::ThreadId;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::archive::leaving;
use super::names::id;
use super::read::rows;
use super::with::{self, Notice};
use super::{Once, TurnError};
use crate::db::{Reader, WriteTx, Writer};
use crate::talk::unsettled;
use crate::{Applied, Item, Operation, StoreError, Ulid};

/// 消しても、写しか続きが残る会話
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Heir {
    pub thread: String,
    pub title: Option<String>,
    /// `fork`（分岐して写した）、`continued`（担当を続けたか替えて、続きをしている）
    pub kind: String,
}

/// 利用者が、消す前に見たもの。番号の並び
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EraseSeen {
    /// 終わりになる依頼と質問
    pub letters: BTreeSet<String>,
    /// まだ送っていない入力
    pub inputs: BTreeSet<String>,
    /// 未記録の決定の数
    pub unrecorded: usize,
    /// 相手の会話に残る依頼と返信
    pub sent: BTreeSet<String>,
    /// 写しか続きの残る会話
    pub heirs: BTreeSet<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum EraseError {
    #[error("会話がない")]
    Gone,
    #[error("応答している。先に止める")]
    Answering,
    #[error("見た後に増えた")]
    Grown,
    #[error(transparent)]
    Turn(#[from] TurnError),
}

impl From<StoreError> for EraseError {
    fn from(why: StoreError) -> Self {
        Self::Turn(why.into())
    }
}

/// 下読みの結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EraseRehearsal {
    /// もう行った操作。そのときの結果
    Again(Vec<Item>),
    /// 行える。保管した会話なら真
    Fine(bool),
}

enum Rehearse {
    Stop(bool),
    Failed(EraseError),
}

impl From<StoreError> for Rehearse {
    fn from(why: StoreError) -> Self {
        Self::Failed(why.into())
    }
}

fn heirs(conn: &Connection, me: &str) -> Result<Vec<Heir>, TurnError> {
    let sql = "SELECT id, title, 'fork' FROM threads WHERE forked_from = ?1 AND deleted_at IS NULL
               UNION ALL SELECT n.id, n.title, 'continued' FROM threads AS t JOIN threads AS n ON n.id = t.continued_by
                   WHERE t.id = ?1 AND n.deleted_at IS NULL ORDER BY 1";
    rows(conn, sql, [me], |row| {
        Ok(Heir {
            thread: row.get(0)?,
            title: row.get(1)?,
            kind: row.get(2)?,
        })
    })
}

fn now(conn: &Connection, me: &str) -> Result<(bool, EraseSeen), TurnError> {
    let found = leaving(conn, me)?;
    let sql = "SELECT id FROM messages WHERE from_thread = ?1";
    let sent: Vec<String> = rows(conn, sql, [me], |row| row.get(0))?;
    let seen = EraseSeen {
        letters: found.letters.into_iter().map(|one| one.id).collect(),
        inputs: found.inputs.into_iter().collect(),
        unrecorded: found.unrecorded,
        sent: sent.into_iter().collect(),
        heirs: heirs(conn, me)?.into_iter().map(|one| one.thread).collect(),
    };
    Ok((found.answering, seen))
}

/// 見たとおりに消せるか。保管した会話なら真
fn check(conn: &Connection, me: &str, seen: &EraseSeen) -> Result<bool, EraseError> {
    let sql = "SELECT archived_at NOTNULL FROM threads WHERE id = ?1 AND deleted_at IS NULL";
    let archived = conn.query_row(sql, [me], |row| row.get(0)).optional();
    let archived: bool = archived
        .map_err(StoreError::from)?
        .ok_or(EraseError::Gone)?;
    let (answering, now) = now(conn, me)?;
    if answering {
        return Err(EraseError::Answering);
    }
    let same = now.letters.is_subset(&seen.letters)
        && now.inputs.is_subset(&seen.inputs)
        && now.unrecorded <= seen.unrecorded
        && now.sent.is_subset(&seen.sent)
        && now.heirs.is_subset(&seen.heirs);
    match same {
        true => Ok(archived),
        false => Err(EraseError::Grown),
    }
}

impl Reader {
    /// 消した会話の写しか続きが残る会話
    pub fn heirs(&self, who: ThreadId) -> Result<Vec<Heir>, TurnError> {
        heirs(&self.conn, &id(who.0))
    }

    /// 消した会話
    pub fn erased_threads(&self) -> Result<Vec<Ulid>, StoreError> {
        let mut read = self
            .conn
            .prepare("SELECT id FROM threads WHERE deleted_at NOTNULL")?;
        let all = read.query_map([], |row| row.get::<_, String>(0))?;
        let all: Vec<String> = all.collect::<Result<_, _>>()?;
        Ok(all.iter().filter_map(|id| id.parse().ok()).collect())
    }

    /// 今の様子。消す口に、見たものとして渡す
    pub fn erase_seen(&self, who: ThreadId) -> Result<EraseSeen, TurnError> {
        now(&self.conn, &id(who.0)).map(|(_, seen)| seen)
    }
}

impl Writer {
    /// 会話を止める前に、消せるかを確かめる。何も変えない
    pub fn rehearse_erase(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        seen: &EraseSeen,
        accept_unsettled: bool,
    ) -> Result<EraseRehearsal, EraseError> {
        let me = id(who.0);
        let done = self.apply(operation, |tx| {
            let archived = check(tx.conn(), &me, seen).map_err(Rehearse::Failed)?;
            let left = unsettled(tx.conn(), &me)?;
            match left.is_empty() || accept_unsettled {
                true => Err(Rehearse::Stop(archived)),
                false => Err(Rehearse::Failed(TurnError::Unsettled(left).into())),
            }
        });
        match done {
            Ok(Applied::First(items) | Applied::Again(items)) => Ok(EraseRehearsal::Again(items)),
            Err(Rehearse::Stop(archived)) => Ok(EraseRehearsal::Fine(archived)),
            Err(Rehearse::Failed(why)) => Err(why),
        }
    }

    /// 見たとおりなら消す。増えていれば、何も変えない。`notice` は、同じ確定で残す
    pub fn erase_as_seen(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        by: Option<&str>,
        accept_unsettled: bool,
        seen: &EraseSeen,
        notice: Option<&Notice>,
    ) -> Result<Once, EraseError> {
        let me = id(who.0);
        self.erase_talk_if(
            operation,
            who,
            by,
            accept_unsettled,
            |tx: &mut WriteTx<'_>| {
                check(tx.conn(), &me, seen)?;
                if let Some(notice) = notice {
                    with::notify(tx, notice)?;
                }
                Ok(())
            },
        )
    }
}
