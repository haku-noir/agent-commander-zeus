//! 巻き戻し（T16）の保存。取り消すTurnの入力が何を頼りに届いたかを調べて規則に渡し、規則の外にある
//! 後始末（答え待ちの許可、まだ読まれていない依頼と知らせ、Session）を、同じ保存で行う。

use acz_rules::{
    InputId, Mail, MessageId, MessageOp, Op, Since, Source, SteerFate, ThreadId, Tie, TurnNo,
    TurnSet, TurnState, Withdrawer,
};
use rusqlite::{Connection, params};
use serde_json::json;

use super::names::{id, number};
use super::read::{full, rows};
use super::{Answer, Ask, ChangeError, Standing, TurnError, With, step, with};
use crate::db::{WriteTx, Writer};
use crate::{Applied, Item, Operation, StoreError};

/// Sessionを終えたわけ
const WHY: &str = "巻き戻した";

impl Writer {
    /// `to` より後に応答したTurnを取り消し済みにする。利用者だけの操作。戻した会話は止まるので、利用者が
    /// 確かめて再開する
    pub fn rewind(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        to: TurnNo,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = &id(who.0);
            match with::standing(tx.conn(), me)? {
                Standing::Open => {}
                Standing::Archived => return Err(ChangeError::Closed),
                Standing::Erased => return Err(ChangeError::NotThere("会話")),
            }
            // 続きの会話は、ここまでの現在地を引き継いでいる。前を取り消すと、引き継いだものと合わなくなる
            let sql = "SELECT 1 FROM threads WHERE id = ?1 AND continued_by IS NOT NULL";
            if exists(tx.conn(), sql, [me])? {
                return Err(ChangeError::Blocked(
                    "担当を続けたか替えた前の会話は、巻き戻せない",
                ));
            }
            let undone = undone_by(tx.conn(), me, to)?;
            let turns = json!(undone).to_string();
            let sql = "SELECT 1 FROM approvals WHERE thread_id = ?1 AND kind = 'push'
                       AND send_state = 'sending' AND turn IN (SELECT value FROM json_each(?2))";
            if exists(tx.conn(), sql, [me, &turns])? {
                return Err(ChangeError::Blocked(
                    "取り消すTurnのpushを送っている途中。終わってから巻き戻す",
                ));
            }
            let ties = ties(tx.conn(), who, &turns)?;
            let ask = Ask::Op(who, Op::Rewind { to, ties });
            let mut items = changed(step(tx, ask, &With::default())?);

            let at = tx.now();
            let sql = "UPDATE approvals SET state = 'withdrawn', decided_at = ?3
                       WHERE thread_id = ?1 AND state = 'waiting'
                       AND turn IN (SELECT value FROM json_each(?2))";
            run(tx, sql, params![me, turns, at])?;
            call_off(tx, who, &turns, &mut items)?;
            // プロバイダの会話には、取り消した分が残っている。次は、新しいSessionに、残った分を渡して始める
            let sql = "UPDATE sessions SET ended_at = ?2, end_reason = ?3, pid = NULL,
                              pid_started = NULL
                       WHERE thread_id = ?1 AND ended_at IS NULL";
            run(tx, sql, params![me, at, WHY])?;
            Ok(items)
        })
    }
}

fn exists(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<bool, TurnError> {
    Ok(conn.prepare_cached(sql)?.exists(params)?)
}

fn run(tx: &WriteTx<'_>, sql: &str, params: impl rusqlite::Params) -> Result<(), ChangeError> {
    let done = tx.conn().prepare_cached(sql).map_err(StoreError::from);
    done?.execute(params).map_err(StoreError::from)?;
    Ok(())
}

fn changed(answer: Answer) -> Vec<Item> {
    match answer {
        Answer::Changed { items, .. } => items,
        Answer::Recorded(_) => vec![],
    }
}

/// 控えから戻して巻き戻しを当て直すときに、入力をどうするか
#[derive(Debug, Default)]
pub(crate) struct Redo {
    /// もう一度届ける入力と、依頼か。元の順
    pub again: Vec<(String, bool)>,
    /// 取り下げる待ちの入力の、Turnの番号とID
    pub stale: Vec<(u64, String)>,
    /// 取り下げる、相手がまだ読んでいないもの
    pub unread: Vec<Unread>,
}

/// 当て直し。`newly` は、今取り消し済みにしたTurn。何を届け直すかは、巻き戻しと同じ規則で決める
pub(crate) fn redo(conn: &Connection, me: &str, newly: &[u64]) -> Result<Redo, TurnError> {
    let who = ThreadId(number(me)?);
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND undone = 1";
    let gone = rows(conn, sql, [me], |row| row.get::<_, i64>(0))?;
    let gone: TurnSet = gone
        .into_iter()
        .map(|no| TurnNo(no.cast_unsigned()))
        .collect();
    let ties = ties(conn, who, &json!(newly).to_string())?;
    let tie = |id: InputId| {
        let found = ties.iter().find(|tie| tie.input == id).copied();
        found.unwrap_or(Tie {
            input: id,
            since: Since::Nothing,
            open: false,
            resent: false,
        })
    };
    let mut redo = Redo {
        unread: unread(conn, me, &json!(newly).to_string())?,
        ..Redo::default()
    };
    let mut undone = full(conn, me, newly)?;
    undone.sort_by_key(|turn| turn.sending.as_ref().map(|sending| sending.order));
    for turn in &undone {
        let (TurnState::Completed(body) | TurnState::Interrupted { body, .. }) = &turn.state else {
            continue;
        };
        let steers = body.steers.iter().filter(|s| s.fate != SteerFate::Resent);
        for input in body.inputs.iter().copied().chain(steers.map(|s| s.input)) {
            if tie(input.id).delivers_again(input.source, &gone) {
                let request = matches!(input.source, Source::Thread(_, Mail::Request(_)));
                redo.again.push((id(input.id.0), request));
            }
        }
    }
    // 「再開」を作った元は、最後に応答した、続きを始めた印のあるTurn
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND resumed = 1
               ORDER BY answer_order DESC LIMIT 1";
    let from = rows(conn, sql, [me], |row| row.get::<_, i64>(0))?;
    let resumed = from
        .first()
        .is_some_and(|no| gone.contains(TurnNo(no.cast_unsigned())));
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND state = 'waiting'";
    let waiting = rows(conn, sql, [me], |row| {
        Ok(row.get::<_, i64>(0)?.cast_unsigned())
    })?;
    for turn in full(conn, me, &waiting)? {
        let TurnState::Waiting { inputs, .. } = &turn.state else {
            continue;
        };
        for input in inputs.as_slice() {
            if tie(input.id).goes_with(input.source, &gone, resumed) {
                redo.stale.push((turn.no.0, id(input.id.0)));
            }
        }
    }
    Ok(redo)
}

/// `to` まで戻すと取り消すTurn。`to` が戻り先にできなければ、規則が断るので、ここでは空でよい
pub(super) fn undone_by(conn: &Connection, me: &str, to: TurnNo) -> Result<Vec<u64>, TurnError> {
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND undone = 0
               AND state IN ('completed', 'interrupted') AND answer_order >
                   (SELECT answer_order FROM turns WHERE thread_id = ?1 AND number = ?2)
               ORDER BY number";
    rows(conn, sql, params![me, to.0.cast_signed()], |row| {
        Ok(row.get::<_, i64>(0)?.cast_unsigned())
    })
}

/// 依頼か質問、問いか push が、この会話のどこから出たか
struct Found {
    id: String,
    kind: String,
    /// 指しているメッセージの、送ったThread、Turn、終わったか。返信の入力なら、返した先のもの
    sent: Option<(String, i64, bool)>,
    /// 指している許可の、ThreadとTurn
    asked: Option<(String, i64)>,
    /// その依頼か質問を、初めに読んだTurn
    received: Option<i64>,
    resent: bool,
}

/// 取り消すTurnと、待ちのTurnの入力が、何を頼りに届いたか
fn ties(conn: &Connection, who: ThreadId, turns: &str) -> Result<Vec<Tie>, TurnError> {
    let me = id(who.0);
    let sql = "SELECT i.id, i.kind, m.from_thread, m.from_turn, m.stage = 'closed',
                   a.thread_id, a.turn,
                   (SELECT r.turn FROM turn_inputs AS r
                    JOIN turns AS t ON t.thread_id = r.thread_id AND t.number = r.turn
                    WHERE r.message_id = i.message_id AND r.thread_id = ?1
                        AND r.kind IN ('request', 'question') AND t.answer_order IS NOT NULL
                    ORDER BY t.answer_order LIMIT 1),
                   EXISTS (SELECT 1 FROM turn_inputs AS r WHERE r.resent_from = i.id)
               FROM turn_inputs AS i
               JOIN turns AS mine ON mine.thread_id = i.thread_id AND mine.number = i.turn
               LEFT JOIN messages AS m ON m.id = (SELECT iif(x.kind = 'reply', x.reply_to, x.id)
                                                  FROM messages AS x WHERE x.id = i.message_id)
               LEFT JOIN approvals AS a ON a.id = i.approval_id
               WHERE i.thread_id = ?1 AND i.withdrawn_at IS NULL
                   AND (mine.state = 'waiting' OR i.turn IN (SELECT value FROM json_each(?2)))";
    let found = rows(conn, sql, params![me, turns], |row| {
        let sent: Option<String> = row.get(2)?;
        let asked: Option<String> = row.get(5)?;
        Ok(Found {
            id: row.get(0)?,
            kind: row.get(1)?,
            sent: match sent {
                Some(from) => Some((from, row.get(3)?, row.get(4)?)),
                None => None,
            },
            asked: match asked {
                Some(of) => Some((of, row.get(6)?)),
                None => None,
            },
            received: row.get(7)?,
            resent: row.get(8)?,
        })
    })?;
    found.iter().map(|one| tie(&me, one)).collect()
}

fn tie(me: &str, found: &Found) -> Result<Tie, TurnError> {
    let turn = |no: i64| Since::Turn(TurnNo(no.cast_unsigned()));
    // 自分が出したもの。前の会話で出したものは、この会話より前
    let mine = |from: &str, no: i64| if from == me { turn(no) } else { Since::Before };
    let received = || found.received.map_or(Since::Nothing, turn);
    let since = match (found.kind.as_str(), &found.sent, &found.asked) {
        // 問いへの答えと、pushの結果
        (_, _, Some((of, no))) => mine(of, *no),
        ("reply" | "silent" | "halted" | "undelivered", Some((from, no, _)), _) => mine(from, *no),
        ("closed", Some((from, no, _)), _) if from == me => turn(*no),
        ("closed" | "withdrawn" | "reminder", _, _) => received(),
        _ => Since::Nothing,
    };
    Ok(Tie {
        input: InputId(number(&found.id)?),
        since,
        open: found.sent.as_ref().is_some_and(|(_, _, closed)| !closed),
        resent: found.resent,
    })
}

/// 取り消すTurnで出して、相手がまだ読んでいない依頼、質問、知らせ
#[derive(Debug)]
pub(crate) struct Unread {
    pub message: String,
    pub notice: bool,
    /// 受け手と、その待ちの入力
    pub to: String,
    pub turn: u64,
    pub input: String,
}

fn unread(conn: &Connection, me: &str, turns: &str) -> Result<Vec<Unread>, TurnError> {
    let sql = "SELECT m.id, m.kind = 'notice', m.to_thread, i.turn, i.id FROM messages AS m
               JOIN turn_inputs AS i ON i.message_id = m.id AND i.thread_id = m.to_thread
                   AND i.kind = m.kind AND i.withdrawn_at IS NULL
               JOIN turns AS t ON t.thread_id = i.thread_id AND t.number = i.turn
                   AND t.state = 'waiting'
               WHERE m.from_thread = ?1 AND m.from_turn IN (SELECT value FROM json_each(?2))
                   AND (m.kind = 'notice' OR (m.stage <> 'closed' AND m.reply_thread = ?1))
                   AND NOT EXISTS (SELECT 1 FROM turn_inputs AS r
                       JOIN turns AS u ON u.thread_id = r.thread_id AND u.number = r.turn
                       WHERE r.message_id = m.id AND r.thread_id = m.to_thread AND r.kind = m.kind
                           AND r.withdrawn_at IS NULL AND u.state <> 'waiting')
               ORDER BY m.id";
    rows(conn, sql, params![me, turns], |row| {
        Ok(Unread {
            message: row.get(0)?,
            notice: row.get(1)?,
            to: row.get(2)?,
            turn: row.get::<_, i64>(3)?.cast_unsigned(),
            input: row.get(4)?,
        })
    })
}

/// まだ読まれていないものを取り下げる。読んだものは、そのまま
fn call_off(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    turns: &str,
    items: &mut Vec<Item>,
) -> Result<(), ChangeError> {
    for one in unread(tx.conn(), &id(who.0), turns)? {
        let ask = if one.notice {
            let to = ThreadId(number(&one.to)?);
            let input = InputId(number(&one.input)?);
            let by = Withdrawer::Thread(who);
            Ask::Op(to, Op::Withdraw { input, by })
        } else {
            let id = MessageId(number(&one.message)?);
            Ask::Message(MessageOp::Withdraw { id, by: who })
        };
        for item in changed(step(tx, ask, &With::default())?) {
            if !items.contains(&item) {
                items.push(item);
            }
        }
    }
    Ok(())
}
