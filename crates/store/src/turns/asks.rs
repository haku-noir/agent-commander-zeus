//! 会話から利用者に尋ねる、知らせる（docs/DETAIL.md 5章「利用者に尋ねる、知らせる」）。
//!
//! 問いは、`approvals` の `ask` の行。`allowed` は答えた、`denied` は答えずに閉じた。取り下げは、実行の許可と
//! 同じ所で起きる（尋ねたTurnの中断と不明、会話の片付け、控えから戻したとき）。
//!
//! 答えは、利用者の発言として、待ちのTurnに入れる。入力は問いの行を指すので、何への答えかと、値の元が分かる。担当を
//! 続けるか替えた後は、問いは前の会話に残し、答えだけを、続きをする会話へ届ける（ACZ-48）。前の会話に入れると、止めた
//! 会話が動き出す。

use acz_rules::{Input, InputId, Op, Source, ThreadId, TurnNo};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::names::{id, number};
use super::places::{ChangeError, item};
use super::read::rows;
use super::succeed::end_of;
use super::with::{self, Content, Notice, With};
use super::{Ask, Standing, TurnError, agents, step};
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Operation, StoreError, Ulid};

/// 一つの会話で、答えを待てる問いの数
const WAITING: i64 = 5;
/// 一つの会話の知らせで、読まれていないものの数の上限
const UNREAD: i64 = 5;
/// エージェントからの知らせの、`notifications.kind`
pub const AGENT_NOTICE: &str = "agent";

/// 問いに答えた（閉じた）結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replied {
    Saved,
    /// もう同じ答えになっていた。何も変えていない
    Again,
    /// もう答えを待っていない
    Gone,
}

fn open(tx: &mut WriteTx<'_>, me: &str) -> Result<(), ChangeError> {
    match with::standing(tx.conn(), me)? {
        Standing::Open => Ok(()),
        Standing::Archived => Err(ChangeError::Closed),
        Standing::Erased => Err(ChangeError::NotThere("会話")),
    }
}

fn count(tx: &mut WriteTx<'_>, sql: &str, me: &str) -> Result<i64, TurnError> {
    Ok(tx.conn().query_row(sql, [me], |row| row.get(0))?)
}

impl Writer {
    /// 利用者に、一つ尋ねる。尋ねた所（Turnと、それまでに読んだ数）は、この保存の中で決める。呼ぶ前に、
    /// 文と選べる答えの大きさを確かめる
    pub fn ask_question(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        question: &str,
        choices: &[String],
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            open(tx, &me)?;
            let point = agents::writing_point(tx, who, "ask")?;
            let (turn, reads) = point.ok_or(ChangeError::Blocked(
                "応答していない会話からは、尋ねられない",
            ))?;
            let sql = "SELECT count(*) FROM approvals
                       WHERE thread_id = ?1 AND state = 'waiting' AND kind = 'ask'";
            if count(tx, sql, &me)? >= WAITING {
                let say = "答えを待っている問いが、もう5件ある。応答を終えて、答えを待つ";
                return Err(ChangeError::Blocked(say));
            }
            let (made, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
            let subject = json!({ "question": question, "choices": choices, "reads": reads });
            let sql =
                "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
                       VALUES (?1, ?2, ?3, 'ask', ?4, 'waiting', ?5)";
            let row = params![made.to_string(), me, turn, subject.to_string(), at];
            tx.conn().execute(sql, row).map_err(StoreError::from)?;
            Ok(vec![item("thread", &me, None, true)])
        })
    }

    /// ACZ自身の知らせ。`once` が同じものは、二度は出さない。出したら真
    pub fn tell_once(&mut self, notice: &Notice) -> Result<bool, TurnError> {
        self.change(|tx| with::notify(tx, notice))
    }

    /// 利用者に知らせる。答えは来ない
    pub fn notify_user(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        text: &str,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            open(tx, &me)?;
            let sql = "SELECT count(*) FROM notifications
                       WHERE thread_id = ?1 AND kind = 'agent' AND read_at IS NULL";
            if count(tx, sql, &me)? >= UNREAD {
                let say = "この会話の知らせが、読まれないまま5件ある。利用者が読むまで出せない";
                return Err(ChangeError::Blocked(say));
            }
            let notice = Notice {
                kind: AGENT_NOTICE.into(),
                thread: Some(who),
                body: json!({ "text": text }),
                once: None,
            };
            with::notify(tx, &notice)?;
            Ok(vec![item("thread", &me, None, true)])
        })
    }

    /// 問いに答える。`text` がなければ、答えずに閉じる（何も届けない）。一度だけ決まる
    pub fn reply_question(
        &mut self,
        approval: Ulid,
        text: Option<&str>,
    ) -> Result<Replied, TurnError> {
        self.change(|tx| {
            let sql =
                "SELECT thread_id, state, answer FROM approvals WHERE id = ?1 AND kind = 'ask'";
            let found = tx.conn().query_row(sql, [approval.to_string()], |row| {
                let answer: Option<String> = row.get(2)?;
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, answer))
            });
            let Some((thread, state, answer)) = found.optional()? else {
                return Ok(Replied::Gone);
            };
            let to = if text.is_some() { "allowed" } else { "denied" };
            if state != "waiting" {
                let same = state == to && answer.as_deref() == text;
                return Ok(if same { Replied::Again } else { Replied::Gone });
            }
            let at = tx.now();
            let sql = "UPDATE approvals SET state = ?2, answer = ?3, decided_at = ?4 WHERE id = ?1";
            tx.conn()
                .execute(sql, params![approval.to_string(), to, text, at])?;
            if let Some(text) = text {
                let who = ThreadId(number(&end_of(tx.conn(), &thread)?)?);
                let input = InputId(tx.new_id().map_err(StoreError::from)?.number());
                let arrive = Op::Arrive {
                    input: Input::new(input, Source::User),
                    duplicate: false,
                };
                let with = With {
                    input: Some(Content {
                        body: Some(text.into()),
                        ask: Some(approval),
                        ..Content::default()
                    }),
                    ..With::default()
                };
                step(tx, Ask::Op(who, arrive), &with)?;
            }
            Ok(Replied::Saved)
        })
    }
}

impl Reader {
    /// 利用者が許可を断ったときに書いた言葉のうち、プロバイダに伝えていないもの。道具の名前と言葉。
    ///
    /// Claudeには、断る答えに言葉を添えられるので、その場で伝わっている。ほかのプロバイダには欄がない。前に送った
    /// Turnより後に決まったものだけを返すので、次の入力に一度添えれば、二度は出ない
    pub fn unsaid_denials(&self, who: ThreadId) -> Result<Vec<(String, String)>, TurnError> {
        let sql = "SELECT ifnull(a.subject ->> '$.tool', ''), a.answer
                   FROM approvals AS a
                   JOIN turns AS t ON (t.thread_id, t.number) = (a.thread_id, a.turn)
                   JOIN sessions AS s ON s.id = t.session_id
                   WHERE a.thread_id = ?1 AND a.state = 'denied' AND a.kind IN ('run', 'tool', 'external')
                     AND ifnull(a.answer, '') <> '' AND s.provider <> 'claude'
                     AND a.decided_at >= (SELECT sent_at FROM turns
                         WHERE thread_id = ?1 AND answer_order IS NOT NULL
                         ORDER BY answer_order DESC LIMIT 1)
                   ORDER BY a.decided_at, a.id";
        rows(&self.conn, sql, [id(who.0)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    }

    /// このTurnで尋ねた問いのうち、取り下げたものの数
    pub fn dropped_questions(&self, who: ThreadId, turn: TurnNo) -> Result<u64, TurnError> {
        let sql = "SELECT count(*) FROM approvals
                   WHERE thread_id = ?1 AND turn = ?2 AND kind = 'ask' AND state = 'withdrawn'";
        let row = params![id(who.0), turn.0.cast_signed()];
        let found: i64 = self.conn.query_row(sql, row, |row| row.get(0))?;
        Ok(found.unsigned_abs())
    }
}
