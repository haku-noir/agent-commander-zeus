//! 道具の許可を利用者に尋ねる間の、保存と答え。pushの許可は、送る手順が別なので、ここでは扱わない。

use acz_rules::{ThreadId, Time, TurnNo};
use rusqlite::params;
use serde_json::Value;

use super::names::{id, number};
use super::with::{self, Records};
use super::{Mismatch, Standing, TurnError, time};
use crate::db::{WriteTx, Writer};
use crate::{StoreError, Ulid};

/// 答えを、プロバイダのプロセスが待っている許可
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKind {
    /// 実行の許可
    Run,
    /// 道具の分類
    Tool,
    /// 公開と課金
    External,
}

impl ApprovalKind {
    fn name(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Tool => "tool",
            Self::External => "external",
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewApproval {
    /// どのTurnの問い合わせか。終わったTurnの、裏の処理からのものでもよい
    pub turn: TurnNo,
    pub kind: ApprovalKind,
    /// 尋ねる内容。オブジェクト
    pub subject: Value,
}

/// 決めたことを、プロバイダに返せたか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handed {
    Yes,
    /// 相手がもう待っていないか、書けなかった。決めたことは使われていない
    No,
    /// 書いている途中で失敗した
    Unknown,
}

/// 答えを待っている許可
#[derive(Debug, Clone, PartialEq)]
pub struct Approval {
    pub id: Ulid,
    pub thread: ThreadId,
    pub turn: TurnNo,
    pub kind: ApprovalKind,
    pub subject: Value,
    pub asked_at: Time,
}

impl Writer {
    /// 利用者に尋ねる。`before` は、まだ保存していない出力で、同じ確定で先に書く。尋ねているのに、
    /// その道具の呼び出しが会話にない形を作らないため。
    ///
    /// 保管したか消した会話なら、何も保存せずに `None` を返す。答える人がいないので、プロバイダには拒否を返す
    pub fn ask_person(
        &mut self,
        who: ThreadId,
        new: &NewApproval,
        before: &Records,
    ) -> Result<Option<Ulid>, TurnError> {
        self.change(|tx| {
            if with::standing(tx.conn(), &id(who.0))? != Standing::Open {
                return Ok(None);
            }
            with::records(tx, who, new.turn, before)?;
            let (made, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
            tx.conn().execute(
                "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'waiting', ?6)",
                params![
                    made.to_string(),
                    id(who.0),
                    new.turn.0.cast_signed(),
                    new.kind.name(),
                    new.subject.to_string(),
                    at
                ],
            )?;
            Ok(Some(made))
        })
    }

    /// 利用者の答えを保存する。もう答えを待っていなければ、何も変えずに偽を返す。
    /// 保存した後にプロバイダへ返し、返せたかを [`Writer::hand_over`] で残す
    pub fn answer_approval(
        &mut self,
        approval: Ulid,
        allow: bool,
        answer: Option<&str>,
    ) -> Result<bool, TurnError> {
        let state = if allow { "allowed" } else { "denied" };
        self.change(|tx| decide(tx, approval, state, answer))
    }

    /// もう答えられなくなった許可を取り下げる。もう決まっていれば、何も変えずに偽を返す
    pub fn withdraw_approval(&mut self, approval: Ulid) -> Result<bool, TurnError> {
        self.change(|tx| decide(tx, approval, "withdrawn", None))
    }

    /// 決めたことを、プロバイダに返せたか。一度だけ残す
    pub fn hand_over(&mut self, approval: Ulid, handed: Handed) -> Result<(), TurnError> {
        let handed = match handed {
            Handed::Yes => "yes",
            Handed::No => "no",
            Handed::Unknown => "unknown",
        };
        self.change(|tx| {
            let sql = "UPDATE approvals SET handed = ?2 WHERE id = ?1 AND handed IS NULL";
            match tx
                .conn()
                .execute(sql, params![approval.to_string(), handed])?
            {
                1 => Ok(()),
                _ => Err(Mismatch::Row(format!("返した許可がない: {approval}")).into()),
            }
        })
    }

    /// プロセスが答えを待っている許可を、尋ねた順に
    pub fn waiting_approvals(&self) -> Result<Vec<Approval>, TurnError> {
        let mut read = self.conn.prepare_cached(
            "SELECT id, thread_id, turn, kind, subject, created_at FROM approvals
             WHERE state = 'waiting' AND kind IN ('run', 'tool', 'external') ORDER BY id",
        )?;
        let mut rows = read.query([])?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            let subject: String = row.get(4)?;
            found.push(Approval {
                id: Ulid::from_number(number(&row.get::<_, String>(0)?)?),
                thread: ThreadId(number(&row.get::<_, String>(1)?)?),
                turn: TurnNo(row.get::<_, i64>(2)?.cast_unsigned()),
                kind: match row.get::<_, String>(3)?.as_str() {
                    "tool" => ApprovalKind::Tool,
                    "external" => ApprovalKind::External,
                    _ => ApprovalKind::Run,
                },
                subject: serde_json::from_str(&subject).map_err(StoreError::from)?,
                asked_at: time::read(&row.get::<_, String>(5)?)?,
            });
        }
        Ok(found)
    }
}

fn decide(
    tx: &mut WriteTx<'_>,
    approval: Ulid,
    state: &str,
    answer: Option<&str>,
) -> Result<bool, TurnError> {
    let at = tx.now();
    let changed = tx.conn().execute(
        "UPDATE approvals SET state = ?2, answer = ?3, decided_at = ?4
         WHERE id = ?1 AND state = 'waiting' AND kind IN ('run', 'tool', 'external')",
        params![approval.to_string(), state, answer, at],
    )?;
    Ok(changed == 1)
}
