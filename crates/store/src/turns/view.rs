//! 実行係が、準備と見張りのために読む口。

use acz_rules::{CanGive, InputId, ThreadId, TurnNo};
use rusqlite::params;

use super::names::{id, number};
use super::with::{self, Notice};
use super::{TurnError, pushed, read};
use crate::db::{Reader, Writer};
use crate::values::Computed;
use crate::{StoreError, Ulid};

/// Turnに入っている、取り下げていない入力
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputText {
    pub id: InputId,
    /// `turn_inputs.kind` の名前
    pub kind: String,
    /// 依頼と返信では、メッセージの本文。ACZの知らせには、本文がない。例外は、確認したpushの結果
    pub body: Option<String>,
    pub attachments: Vec<Ulid>,
}

/// 終わっていないものがあり、誰かが受け持っているはずのThread
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watched {
    pub thread: ThreadId,
    /// 送信済みのTurnがある
    pub answering: bool,
}

/// 会話が、まだ続けられるか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Open,
    Archived,
    /// 消したか、ない。中身は、もう何も足せない
    Erased,
}

impl Writer {
    pub fn standing(&self, who: ThreadId) -> Result<Standing, TurnError> {
        with::standing(&self.conn, &id(who.0))
    }

    /// 届いた順に返す
    pub fn turn_inputs(&self, who: ThreadId, turn: TurnNo) -> Result<Vec<InputText>, TurnError> {
        let mut read = self.conn.prepare_cached(
            "SELECT i.id, i.kind, ifnull(i.body, m.body), i.attachments, i.approval_id
             FROM turn_inputs AS i LEFT JOIN messages AS m ON m.id = i.message_id
             WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.withdrawn_at IS NULL
             AND i.delivery = 'with_turn' ORDER BY i.id",
        )?;
        let mut rows = read.query(params![id(who.0), turn.0.cast_signed()])?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            let attachments: String = row.get(3)?;
            let attachments: Vec<String> =
                serde_json::from_str(&attachments).map_err(StoreError::from)?;
            let attachments = attachments
                .iter()
                .map(|a| Ok(Ulid::from_number(number(a)?)));
            // pushの結果の文は、渡すときの状態から作る
            let push: Option<String> = row.get(4)?;
            let body = match push {
                Some(push) => Some(pushed::words(&self.conn, &push)?),
                None => row.get(2)?,
            };
            found.push(InputText {
                id: InputId(number(&row.get::<_, String>(0)?)?),
                kind: row.get(1)?,
                body,
                attachments: attachments.collect::<Result<_, TurnError>>()?,
            });
        }
        Ok(found)
    }

    /// 準備中か送信済みのTurnか、プロセスが待っている許可のあるThread
    pub fn watched(&self) -> Result<Vec<Watched>, TurnError> {
        let mut read = self.conn.prepare_cached(
            "SELECT thread_id, max(sent) FROM (
                 SELECT thread_id, state = 'sent' AS sent FROM turns
                 WHERE state = 'sent' OR prep_id IS NOT NULL
                 UNION ALL SELECT thread_id, 0 FROM approvals
                 WHERE state = 'waiting' AND kind IN ('run', 'tool', 'external'))
             GROUP BY thread_id ORDER BY thread_id",
        )?;
        let mut rows = read.query([])?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            found.push(Watched {
                thread: ThreadId(number(&row.get::<_, String>(0)?)?),
                answering: row.get(1)?,
            });
        }
        Ok(found)
    }

    /// 状態を変えずに、利用者へ知らせる。鍵があり、もう知らせてあるか、消した会話のことなら偽
    pub fn tell_user(&mut self, notice: &Notice) -> Result<bool, TurnError> {
        self.change(|tx| with::notify(tx, notice))
    }
}

impl Reader {
    /// このTurnの依頼、質問、返信、連絡のうち、このプロバイダに渡してはいけないもの。送れないものと、
    /// 確かめられないものの両方（ACZ-23、ACZ-24）。
    ///
    /// 値の計算は、全部の会話を読む。やり取りの入力がなければ、計算しない
    pub fn unsendable(
        &self,
        who: ThreadId,
        turn: TurnNo,
        provider: &str,
    ) -> Result<Vec<InputId>, TurnError> {
        let sql = "SELECT id, message_id FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2
                   AND withdrawn_at IS NULL AND kind IN ('request', 'question', 'reply', 'notice')
                   ORDER BY id";
        // 届いたものと、それを書いたTurnの値を、同じ時点で読む
        let tx = self.conn.unchecked_transaction()?;
        let turn = turn.0.cast_signed();
        let letters: Vec<(String, String)> =
            read::rows(&tx, sql, params![id(who.0), turn], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        if letters.is_empty() {
            return Ok(vec![]);
        }
        let all = Computed::read(&tx)?;
        let held = letters.iter();
        let held = held.filter(|(_, message)| all.can_give(message, who, provider) != CanGive::Yes);
        held.map(|(input, _)| Ok(InputId(number(input)?))).collect()
    }
}
