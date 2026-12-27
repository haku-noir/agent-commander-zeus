//! 担当を移した後、前の会話に残った利用者の入力を、続きの会話へ送る（docs/DETAIL.md 7章）。利用者だけの操作。
//!
//! 利用者の入力は値を持てないので、前の会話が続きの会話より厳しくなっていれば、送らない。

use acz_rules::{InputId, Op, Source, ThreadId, Withdrawer};
use rusqlite::{Connection, params};
use serde_json::json;

use super::names::{id, number};
use super::places::{ChangeError, item};
use super::port::run;
use super::read::rows;
use super::succeed::end_of;
use super::{Ask, Content, Standing, TurnError, With, with};
use crate::ai::AiValue;
use crate::db::{WriteTx, Writer};
use crate::{Applied, Item, Operation, Ulid};

/// `?1` の会話に残る入力のうち、`?2` に挙げたもの。順番は、担当を移すときと同じ
const LEFT: &str = "SELECT i.id, i.body, i.attachments FROM turn_inputs AS i
    JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
    WHERE i.thread_id = ?1 AND t.state = 'waiting' AND i.withdrawn_at IS NULL
        AND i.kind = 'user' AND i.approval_id IS NULL AND i.id IN (SELECT value FROM json_each(?2))
    ORDER BY NOT EXISTS (SELECT 1 FROM turn_inputs AS r
        WHERE (r.thread_id, r.turn) = (i.thread_id, i.turn) AND r.resent_from IS NOT NULL), i.turn, i.id";

impl Writer {
    /// `from` に残る入力を、続きの今の会話へ移す。取り下げるのと、作るのは、一つの保存。一つでも残っていなければ、
    /// 何も移さない
    pub fn carry(
        &mut self,
        operation: &Operation<'_>,
        from: ThreadId,
        inputs: &[InputId],
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| carry(tx, from, inputs))
    }
}

/// 利用者が会話に付けた値
fn own(conn: &Connection, who: &str) -> Result<AiValue, TurnError> {
    let sql = "SELECT ai FROM threads WHERE id = ?1";
    Ok(conn.query_row(sql, [who], |row| row.get(0))?)
}

fn carry(
    tx: &mut WriteTx<'_>,
    from: ThreadId,
    inputs: &[InputId],
) -> Result<Vec<Item>, ChangeError> {
    let me = id(from.0);
    let to = end_of(tx.conn(), &me)?;
    if to == me {
        return Err(ChangeError::Blocked("この会話には、続きがない"));
    }
    if !matches!(with::standing(tx.conn(), &to)?, Standing::Open) {
        return Err(ChangeError::Blocked("続きの会話は、保管したか消してある"));
    }
    let (former, later) = (own(tx.conn(), &me)?, own(tx.conn(), &to)?);
    if later.strictest(&former) != later.strictest(&later) {
        let say = "前の会話は、続きの会話より厳しい「送ってよい先」になっている。続きの会話を同じだけ厳しくしてから送る";
        return Err(ChangeError::Blocked(say));
    }
    let named: Vec<String> = inputs.iter().map(|one| id(one.0)).collect();
    let named = json!(named).to_string();
    let found: Vec<(String, Option<String>, String)> =
        rows(tx.conn(), LEFT, params![me, named], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    if found.is_empty() || found.len() != inputs.len() {
        return Err(ChangeError::Stale);
    }
    let to = ThreadId(number(&to)?);
    for (old, body, attachments) in found {
        let input = InputId(number(&old)?);
        let by = Withdrawer::User;
        let withdraw = |_: &mut super::Fresh<'_, '_>| Ask::Op(from, Op::Withdraw { input, by });
        run(tx, withdraw, &With::default())?;
        let named: Vec<String> =
            serde_json::from_str(&attachments).map_err(crate::StoreError::from)?;
        let files = named.iter().map(|file| number(file).map(Ulid::from_number));
        let files = files.collect::<Result<Vec<_>, _>>()?;
        let content = Content {
            body,
            attachments: files,
            moved_from: Some(Ulid::from_number(input.0)),
            ..Content::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let arrive = |fresh: &mut super::Fresh<'_, '_>| {
            let input = fresh.input(Source::User);
            let duplicate = false;
            Ask::Op(to, Op::Arrive { input, duplicate })
        };
        run(tx, arrive, &with)?;
    }
    let thread = |who: ThreadId| item("thread", &id(who.0), None, false);
    Ok(vec![thread(to), thread(from)])
}
