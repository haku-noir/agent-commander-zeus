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
use crate::{Applied, Item, Operation, StoreError, Ulid};

/// Sessionを終えたわけ
const WHY: &str = "巻き戻した";

/// 巻き戻しの前に見たもの。行うときに、そのまま渡す。今と違えば、何も変えずに断る
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindSeen {
    /// 会話の更新番号と、DBの世代
    pub rev: i64,
    pub generation: Ulid,
    /// 取り消すTurn
    pub turns: Vec<u64>,
    /// もう一度届ける、元の入力
    pub again: Vec<String>,
    /// 取り下げる、待ちの入力と、相手がまだ読んでいないメッセージ
    pub withdrawn: Vec<String>,
}

/// 巻き戻しで動くもの一つ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// 入力かメッセージの番号
    pub id: String,
    pub kind: String,
    /// 相手の会話
    pub peer: Option<String>,
}

/// 巻き戻しで変えたもの
pub(super) struct Undone {
    pub items: Vec<Item>,
    pub seen: RewindSeen,
    /// もう一度届けるもの。元の順で、番号は元の入力
    pub again: Vec<Moved>,
    /// 取り下げた待ちの入力
    pub withdrawn: Vec<Moved>,
    /// 取り下げた、相手がまだ読んでいないもの
    pub called_off: Vec<Moved>,
    /// 取り下げた許可と問いの、種類と数
    pub approvals: Vec<(String, u64)>,
}

/// 巻き戻しの下読み
#[derive(Debug, PartialEq, Eq)]
pub enum RewindRehearsal {
    /// もう行った操作。そのときの結果
    Again(Vec<Item>),
    /// 行える
    Fine,
}

/// 下読みを、確定させずに終える
enum Rehearse {
    Stop,
    Failed(ChangeError),
}

impl From<StoreError> for Rehearse {
    fn from(error: StoreError) -> Self {
        Self::Failed(error.into())
    }
}

impl Writer {
    /// `to` より後に応答したTurnを取り消し済みにする。利用者だけの操作。戻した会話の待ちの入力は、利用者が確かめて
    /// 再開するまで送らない。`seen` があれば、見たものと同じときだけ行う。返す会話は、まだ読んでいないものを
    /// 取り下げた相手
    pub fn rewind(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        to: TurnNo,
        seen: Option<&RewindSeen>,
    ) -> Result<(Applied, Vec<ThreadId>), ChangeError> {
        let mut peers = Vec::new();
        let applied = self.apply(operation, |tx| {
            let done = undo(tx, who, to, seen)?;
            let called_off = done.called_off.iter().filter_map(|one| one.peer.as_deref());
            for peer in called_off {
                let peer = ThreadId(number(peer)?);
                if !peers.contains(&peer) {
                    peers.push(peer);
                }
            }
            Ok::<_, ChangeError>(done.items)
        })?;
        Ok((applied, peers))
    }

    /// 下読み。断るなら、会話を止めてCLIを閉じる前に断る。もう行っていれば、そのときの結果
    pub fn rehearse_rewind(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        to: TurnNo,
        seen: &RewindSeen,
    ) -> Result<RewindRehearsal, ChangeError> {
        let done = self.apply(operation, |tx| {
            undo(tx, who, to, Some(seen)).map_err(Rehearse::Failed)?;
            Err(Rehearse::Stop)
        });
        match done {
            Ok(Applied::First(items) | Applied::Again(items)) => Ok(RewindRehearsal::Again(items)),
            Err(Rehearse::Stop) => Ok(RewindRehearsal::Fine),
            Err(Rehearse::Failed(why)) => Err(why),
        }
    }
}

/// 巻き戻しの本体。行うのも、下読みも、前に見る答えも、これで決める
pub(super) fn undo(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    to: TurnNo,
    seen: Option<&RewindSeen>,
) -> Result<Undone, ChangeError> {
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

    // 変える前に覚える
    let sql = "SELECT rev FROM threads WHERE id = ?1";
    let rev: i64 = one(tx.conn(), sql, [me])?;
    let generation = crate::db::generation(tx.conn())?;
    let sql = "SELECT ifnull(max(number), 0) FROM turns WHERE thread_id = ?1";
    let last: i64 = one(tx.conn(), sql, [me])?;
    let sql = "SELECT i.id FROM turn_inputs AS i
               JOIN turns AS t ON t.thread_id = i.thread_id AND t.number = i.turn
               WHERE i.thread_id = ?1 AND t.state = 'waiting' AND i.withdrawn_at IS NULL";
    let waiting: Vec<String> = rows(tx.conn(), sql, [me], |row| row.get(0))?;
    let sql = "SELECT kind, count(*) FROM approvals WHERE thread_id = ?1 AND state = 'waiting'
               AND turn IN (SELECT value FROM json_each(?2)) GROUP BY kind ORDER BY kind";
    let approvals = rows(tx.conn(), sql, [me, &turns], |row| {
        Ok((row.get(0)?, row.get::<_, i64>(1)?.cast_unsigned()))
    })?;

    let ties = ties(tx.conn(), who, &turns)?;
    let ask = Ask::Op(who, Op::Rewind { to, ties });
    let mut items = changed(step(tx, ask, &With::default())?);

    let at = tx.now();
    let sql = "UPDATE approvals SET state = 'withdrawn', decided_at = ?3
               WHERE thread_id = ?1 AND state = 'waiting'
               AND turn IN (SELECT value FROM json_each(?2))";
    run(tx, sql, params![me, turns, at])?;
    let called_off = call_off(tx, who, &turns, &mut items)?;
    // プロバイダの会話には、取り消した分が残っている。次は、新しいSessionに、残った分を渡して始める
    let sql = "UPDATE sessions SET ended_at = ?2, end_reason = ?3, pid = NULL,
                      pid_started = NULL
               WHERE thread_id = ?1 AND ended_at IS NULL";
    run(tx, sql, params![me, at, WHY])?;

    let sql = "SELECT id, kind, from_thread FROM turn_inputs
               WHERE id IN (SELECT value FROM json_each(?1)) AND withdrawn_at IS NOT NULL
               ORDER BY id";
    let withdrawn = moved(tx.conn(), sql, [json!(waiting).to_string()])?;
    let sql = "SELECT resent_from, kind, from_thread FROM turn_inputs
               WHERE thread_id = ?1 AND turn > ?2 AND resent_from IS NOT NULL ORDER BY turn, id";
    let again = moved(tx.conn(), sql, params![me, last])?;

    let ids = |moved: &[Moved]| moved.iter().map(|one| one.id.clone()).collect::<Vec<_>>();
    let mut gone = ids(&withdrawn);
    gone.extend(ids(&called_off));
    let now = RewindSeen {
        rev,
        generation,
        turns: undone,
        again: ids(&again),
        withdrawn: gone,
    };
    // 見た後に、動くものが変わっていたら、何も変えない（保存ごと戻る）
    if seen.is_some_and(|seen| *seen != now) {
        return Err(ChangeError::Stale);
    }
    Ok(Undone {
        items,
        seen: now,
        again,
        withdrawn,
        called_off,
        approvals,
    })
}

fn one<T: rusqlite::types::FromSql>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<T, TurnError> {
    let mut read = conn.prepare_cached(sql)?;
    Ok(read.query_row(params, |row| row.get(0))?)
}

/// 番号、種類、相手の会話の3列を読む
fn moved(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Moved>, TurnError> {
    rows(conn, sql, params, |row| {
        Ok(Moved {
            id: row.get(0)?,
            kind: row.get(1)?,
            peer: row.get(2)?,
        })
    })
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
    /// 指しているメッセージの宛先
    to: Option<String>,
}

/// 取り消すTurnと、待ちのTurnの入力が、何を頼りに届いたか
fn ties(conn: &Connection, who: ThreadId, turns: &str) -> Result<Vec<Tie>, TurnError> {
    let me = id(who.0);
    // 分岐した会話には、分岐元が出したものも、同じ番号のTurnで写っている
    let sql = "WITH RECURSIVE line (id) AS (VALUES (?1)
                   UNION SELECT t.forked_from FROM threads AS t JOIN line ON t.id = line.id
                       WHERE t.forked_from IS NOT NULL)
               SELECT id FROM line";
    let line: Vec<String> = rows(conn, sql, [&me], |row| row.get(0))?;
    let sql = "SELECT i.id, i.kind, m.from_thread, m.from_turn, m.stage = 'closed',
                   a.thread_id, a.turn,
                   (SELECT r.turn FROM turn_inputs AS r
                    JOIN turns AS t ON t.thread_id = r.thread_id AND t.number = r.turn
                    WHERE r.message_id = i.message_id AND r.thread_id = ?1
                        AND r.kind IN ('request', 'question') AND t.answer_order IS NOT NULL
                    ORDER BY t.answer_order LIMIT 1),
                   EXISTS (SELECT 1 FROM turn_inputs AS r WHERE r.resent_from = i.id),
                   m.to_thread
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
            to: row.get(9)?,
        })
    })?;
    found.iter().map(|one| tie(&me, &line, one)).collect()
}

fn tie(me: &str, line: &[String], found: &Found) -> Result<Tie, TurnError> {
    let turn = |no: i64| Since::Turn(TurnNo(no.cast_unsigned()));
    // 自分が出したもの。前の会話で出したものは、この会話より前
    let own = |from: &str| line.iter().any(|one| one == from);
    let mine = |from: &str, no: i64| if own(from) { turn(no) } else { Since::Before };
    let received = || found.received.map_or(Since::Nothing, turn);
    let since = match (found.kind.as_str(), &found.sent, &found.asked) {
        // 問いへの答えと、pushの結果
        (_, _, Some((of, no))) => mine(of, *no),
        ("reply" | "silent" | "halted" | "undelivered", Some((from, no, _)), _) => mine(from, *no),
        ("closed", Some((from, no, _)), _) if own(from) => turn(*no),
        ("closed" | "withdrawn" | "reminder", _, _) => received(),
        _ => Since::Nothing,
    };
    Ok(Tie {
        input: InputId(number(&found.id)?),
        since,
        // 分岐で写った依頼と質問は、分岐元が受けたもので、この会話には届け直さない
        open: found.sent.as_ref().is_some_and(|(_, _, closed)| !closed)
            && (!matches!(found.kind.as_str(), "request" | "question")
                || found.to.as_deref() == Some(me)),
        resent: found.resent,
    })
}

/// 取り消すTurnで出して、相手がまだ読んでいない依頼、質問、知らせ
#[derive(Debug)]
pub(crate) struct Unread {
    pub message: String,
    pub kind: String,
    /// 受け手と、その待ちの入力
    pub to: String,
    pub turn: u64,
    pub input: String,
}

fn unread(conn: &Connection, me: &str, turns: &str) -> Result<Vec<Unread>, TurnError> {
    let sql = "SELECT m.id, m.kind, m.to_thread, i.turn, i.id FROM messages AS m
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
            kind: row.get(1)?,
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
) -> Result<Vec<Moved>, ChangeError> {
    let mut called_off = Vec::new();
    for one in unread(tx.conn(), &id(who.0), turns)? {
        called_off.push(Moved {
            id: one.message.clone(),
            kind: one.kind.clone(),
            peer: Some(one.to.clone()),
        });
        let ask = if one.kind == "notice" {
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
    Ok(called_off)
}
