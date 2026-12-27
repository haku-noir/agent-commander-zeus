//! 会話の保管と、その前に知らせるもの（docs/DETAIL.md 5章のM8、11章）。

use std::collections::BTreeSet;

use acz_rules::{MessageOp, ThreadId};
use rusqlite::{Connection, params};
use serde_json::json;

use super::actors::{RETIRE, current};
use super::decisions::{DecideError, NewDecision, insert};
use super::names::{id, number};
use super::port::run;
use super::read::rows;
use super::{Answer, Ask, TurnError, With, notes};
use crate::db::{Reader, Writer};
use crate::{Applied, Operation, StoreError};

/// 保管すると終わりになる、依頼か質問
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenLetter {
    pub id: String,
    /// `request` か `question`
    pub kind: String,
    /// この会話が出したものなら真。偽なら、この会話が受けたもの
    pub mine: bool,
    /// 相手の会話
    pub peer: String,
}

/// 保管する前に知らせるもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaving {
    /// 応答中なら、保管できない
    pub answering: bool,
    pub letters: Vec<OpenLetter>,
    /// 記録先のない、決まったことの数
    pub unrecorded: usize,
    /// まだ送っていない入力
    pub inputs: Vec<String>,
}

/// 利用者が、保管する前に見たもの
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Seen {
    pub letters: BTreeSet<String>,
    pub inputs: BTreeSet<String>,
    pub unrecorded: usize,
}

/// 担当を「活動の終わり」にする
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Retire {
    /// 今の、WMHの変化の位置。分からなければ `None`
    pub position: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// 見た後に、終わりになるものか、失うものが増えた
    #[error("見た後に増えた")]
    Grown,
    #[error("この会話には、担当がない")]
    NoActor,
    #[error(transparent)]
    Retire(#[from] DecideError),
    #[error(transparent)]
    Turn(#[from] TurnError),
}

impl From<StoreError> for ArchiveError {
    fn from(error: StoreError) -> Self {
        Self::Turn(error.into())
    }
}

pub(super) fn leaving(conn: &Connection, me: &str) -> Result<Leaving, TurnError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM turns WHERE thread_id = ?1 AND state = 'sent')";
    let answering = conn.query_row(sql, [me], |row| row.get(0))?;
    let sql = "SELECT id, kind, reply_thread = ?1,
                      CASE WHEN reply_thread = ?1 THEN to_thread ELSE reply_thread END
               FROM messages WHERE stage <> 'closed' AND kind IN ('request', 'question')
                 AND (reply_thread = ?1 OR to_thread = ?1)
               ORDER BY id";
    let letters = rows(conn, sql, [me], |row| {
        Ok(OpenLetter {
            id: row.get(0)?,
            kind: row.get(1)?,
            mine: row.get(2)?,
            peer: row.get(3)?,
        })
    })?;
    let sql = "SELECT i.id FROM turns AS t JOIN turn_inputs AS i
                   ON (i.thread_id, i.turn) = (t.thread_id, t.number)
               WHERE t.thread_id = ?1 AND t.state = 'waiting' AND i.withdrawn_at IS NULL
               ORDER BY i.id";
    let inputs = rows(conn, sql, params![me], |row| row.get(0))?;
    Ok(Leaving {
        answering,
        letters,
        unrecorded: notes::unrecorded(conn, me)?,
        inputs,
    })
}

impl Reader {
    pub fn leaving(&self, who: ThreadId) -> Result<Leaving, TurnError> {
        leaving(&self.conn, &id(who.0))
    }
}

impl Writer {
    /// 保管する。取り下げなど（M8）は、同じ確定で保存する。`seen` より増えていれば、何も変えない。返すのは、変わった
    /// 対象と、知らせが届く相手の会話
    pub fn archive(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        seen: &Seen,
    ) -> Result<(Applied, Vec<ThreadId>), ArchiveError> {
        self.archive_with(operation, who, seen, None)
    }

    /// `retire` があれば、会話の担当を「活動の終わり」にする操作も、同じ保存で残す。断られても、保管は戻さない
    pub fn archive_with(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        seen: &Seen,
        retire: Option<&Retire>,
    ) -> Result<(Applied, Vec<ThreadId>), ArchiveError> {
        let me = id(who.0);
        let mut peers = BTreeSet::new();
        let applied = self.apply(operation, |tx| -> Result<_, ArchiveError> {
            let now = leaving(tx.conn(), &me)?;
            let grown = now.unrecorded > seen.unrecorded
                || now
                    .letters
                    .iter()
                    .any(|one| !seen.letters.contains(&one.id))
                || now.inputs.iter().any(|one| !seen.inputs.contains(one));
            // 応答中なら、増えたことより先に、規則が断る
            if grown && !now.answering {
                return Err(ArchiveError::Grown);
            }
            for one in &now.letters {
                peers.insert(number(&one.peer)?);
            }
            if let Some(Retire { position }) = retire {
                let actor = current(tx.conn(), &me)?.ok_or(ArchiveError::NoActor)?;
                let op = tx.new_id().map_err(StoreError::from)?;
                let new = NewDecision {
                    product: "wmh",
                    command: RETIRE,
                    what: "actor.retire",
                    reference: &actor,
                    expect: None,
                    input: &json!({ "state": "retired" }),
                    position: position.as_deref(),
                };
                insert(tx, op, &new)?;
            }
            let remove =
                |_: &mut super::Fresh<'_, '_>| Ask::Message(MessageOp::Remove { thread: who });
            Ok(match run(tx, remove, &With::default())? {
                Answer::Changed { items, .. } => items,
                Answer::Recorded(_) => vec![],
            })
        })?;
        Ok((applied, peers.into_iter().map(ThreadId).collect()))
    }
}
