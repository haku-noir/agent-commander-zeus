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
    /// やり取りに関わる入力なら、そのやり取り
    pub about: Option<About>,
    /// 利用者の発言が、`acz ask` への答えなら、尋ねた文
    pub question: Option<String>,
}

/// 入力の元になった、依頼、質問、連絡
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// `acz reply` に渡す番号。返信の入力でも、返した先の番号
    pub message: Ulid,
    /// `messages.kind` の名前
    pub kind: String,
    /// この会話が受けた側か。偽なら、送った側
    pub received: bool,
    /// 書いた会話。ACZの知らせにはない
    pub from: Option<Ulid>,
    /// 返信の種類
    pub reply_as: Option<String>,
    /// 着手の前に、理解を返してほしい
    pub confirm: bool,
    /// 終わったわけ
    pub ending: Option<String>,
    /// 途中で止まった、相手のTurn
    pub halted: Option<u64>,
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
            "SELECT i.id, i.kind,
                 iif(i.kind IN ('request', 'question', 'reply', 'notice'), m.body, i.body),
                 i.attachments, iif(i.kind = 'push', i.approval_id, NULL), o.id, o.kind, i.from_thread,
                 m.reply_as, o.confirm = 1 AND o.confirmed_at IS NULL, o.ending, i.about_turn,
                 o.to_thread = i.thread_id, q.subject ->> '$.question'
             FROM turn_inputs AS i LEFT JOIN messages AS m ON m.id = i.message_id
             LEFT JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
             LEFT JOIN messages AS o ON o.id = ifnull(m.reply_to, m.id)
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
            let ulid = |text: String| Ok::<_, TurnError>(Ulid::from_number(number(&text)?));
            let about = match row.get::<_, Option<String>>(5)? {
                None => None,
                Some(message) => Some(About {
                    message: ulid(message)?,
                    kind: row.get(6)?,
                    from: row.get::<_, Option<String>>(7)?.map(ulid).transpose()?,
                    received: row.get(12)?,
                    reply_as: row.get(8)?,
                    confirm: row.get(9)?,
                    ending: row.get(10)?,
                    halted: row.get::<_, Option<i64>>(11)?.map(i64::cast_unsigned),
                }),
            };
            found.push(InputText {
                about,
                question: row.get(13)?,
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
    /// このTurnの依頼、質問、返信、連絡と、`acz ask` への答えのうち、このプロバイダに渡してはいけないもの。
    /// 送れないものと、確かめられないものの両方（ACZ-23、ACZ-24）。
    ///
    /// 答えには、エージェントが書いた選べる答えが入り得るので、尋ねた所の値で確かめる。
    ///
    /// 値の計算は、全部の会話を読む。確かめるものがなければ、計算しない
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
        let sql = "SELECT i.id, q.turn, q.subject ->> '$.reads' FROM turn_inputs AS i
                   JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
                   WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.withdrawn_at IS NULL ORDER BY i.id";
        let answers: Vec<(String, i64, Option<i64>)> =
            read::rows(&tx, sql, params![id(who.0), turn], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        if letters.is_empty() && answers.is_empty() {
            return Ok(vec![]);
        }
        let all = Computed::read(&tx)?;
        let letters = letters.iter();
        let letters =
            letters.filter(|(_, message)| all.can_give(message, who, provider) != CanGive::Yes);
        let me = id(who.0);
        let answers = answers.iter().filter(|(_, asked, reads)| {
            all.can_give_written(&me, *asked, *reads, who, provider) != CanGive::Yes
        });
        let held = letters.map(|(input, _)| input);
        let held = held.chain(answers.map(|(input, ..)| input));
        held.map(|input| Ok(InputId(number(input)?))).collect()
    }

    /// `message` の、`me` でない方の会話。`me` のものでなければ `None`
    pub fn other_end(&self, message: Ulid, me: ThreadId) -> Result<Option<ThreadId>, TurnError> {
        let sql = "SELECT iif(to_thread = ?2, reply_thread, to_thread) FROM messages
                   WHERE id = ?1 AND ?2 IN (to_thread, reply_thread)";
        let found: Vec<String> = read::rows(
            &self.conn,
            sql,
            params![message.to_string(), id(me.0)],
            |row| row.get(0),
        )?;
        let found = found.first().map(|who| number(who).map(ThreadId));
        found.transpose()
    }
}
