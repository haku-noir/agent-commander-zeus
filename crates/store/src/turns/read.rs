//! DBの行から、規則の `Board` を作る。形の検査は、規則の `Thread::new` と `Board::new` が行う。
//!
//! 普段は、判断に要るTurnだけを読む（[`Depth::Needed`]）。会話が長くなっても、読む量を増やさないため。
//! 全部を読んだときと答えが同じことを、`tests/turns.rs` の性質の試験で確かめる。読まなかった終わったTurnの
//! 壊れには気づかないが、その壊れ方は表の制約でも防いである。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{
    Board, Body, BrokenBoard, Cycle, Hold, Holds, Input, InputId, Inputs, Marks, Message,
    MessageId, MessageKind, Nudge, Pair, PrepId, Saving, Seat, Sending, Sent, Stage, Steer, Thread,
    ThreadId, Token, Tokens, Turn, TurnNo, TurnSet, TurnState,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::names::{self, id, number, unknown};
use super::succeed::LINE;
use super::{Mismatch, Past, TurnError, Want};
use crate::StoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Depth {
    /// 判断に要る分だけ
    Needed,
    /// 全部。起動し直すときの確かめと、試験で使う
    Whole,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Parts {
    pub seats: Vec<Seat>,
    pub messages: Vec<Message>,
    pub counts: Vec<(Pair, u32)>,
    pub told: Vec<Cycle>,
    /// 食い違うので、止まったものとして扱ったThread。操作するThreadは入らない
    pub stopped: Stopped,
}

pub(super) type Stopped = BTreeMap<ThreadId, Mismatch>;

pub(super) fn board(
    conn: &Connection,
    want: &Want,
    depth: Depth,
) -> Result<(Board, Stopped), TurnError> {
    let Parts {
        seats,
        messages,
        counts,
        told,
        stopped,
    } = parts(conn, want, depth)?;
    let board = Board::new(seats, messages, counts, told).map_err(Mismatch::Board)?;
    Ok((board, stopped))
}

pub(super) fn parts(conn: &Connection, want: &Want, depth: Depth) -> Result<Parts, TurnError> {
    let mut messages = messages(conn, want.message, depth)?;
    let mut ids: BTreeSet<ThreadId> = want.threads.iter().copied().collect();
    let open = messages.iter().filter(|m| m.open().is_some());
    ids.extend(open.flat_map(|m| [m.reply_to, m.to]));
    if depth == Depth::Whole {
        ids.extend(threads(conn)?);
    }
    let nothing = Want::default();
    let mut seats = Vec::new();
    let mut stopped = Stopped::new();
    let acting = want.threads.first();
    for who in ids {
        let mine = acting == Some(&who);
        // ないThreadは、規則が「ない」と断る
        let found = match thread(conn, who, if mine { want } else { &nothing }, depth) {
            // 食い違ったThreadが一つあっても、ほかのThreadは続けられるようにする
            Err(TurnError::Mismatch(found)) if !mine && depth == Depth::Needed => {
                stopped.insert(who, found);
                Some(stand_in(conn, who)?)
            }
            found => found?,
        };
        if let Some(thread) = found {
            let asking = asking(conn, who)?;
            seats.push(Seat { thread, asking });
        }
    }
    if depth == Depth::Needed {
        set_aside(&mut messages, &seats, acting, &mut stopped)?;
    }
    let told = if want.told || depth == Depth::Whole {
        let sql = "SELECT once FROM notifications WHERE once >= ?1 AND once < 'cycle;' ORDER BY id";
        let keys = rows(conn, sql, [names::CYCLE], |row| text(row, 0))?;
        let read = keys.iter().map(|key| names::read_cycle(key));
        read.collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    Ok(Parts {
        seats,
        messages,
        counts: counts(conn)?,
        told,
        stopped,
    })
}

/// 片付けたThreadとの、終わっていないメッセージを外す。操作するThreadのものなら、誤りにする
fn set_aside(
    messages: &mut Vec<Message>,
    seats: &[Seat],
    acting: Option<&ThreadId>,
    stopped: &mut Stopped,
) -> Result<(), TurnError> {
    let gone = |who| {
        seats
            .iter()
            .any(|s| s.thread.id() == who && s.thread.gone())
    };
    let mut mine = None;
    messages.retain(|m| {
        let ends = [m.reply_to, m.to];
        if m.open().is_none() || !ends.into_iter().any(gone) {
            return true;
        }
        for who in ends {
            let found = Mismatch::Board(BrokenBoard::MissingEnd(m.id));
            if acting == Some(&who) {
                mine = Some(found);
            } else {
                stopped.entry(who).or_insert(found);
            }
        }
        false
    });
    mine.map_or(Ok(()), |found| Err(found.into()))
}

/// 片付けたか。使った番号の、最も大きいもの
fn head(conn: &Connection, me: &str) -> Result<Option<(bool, u64)>, TurnError> {
    let mut found = conn.prepare_cached(
        "SELECT archived_at IS NOT NULL OR deleted_at IS NOT NULL,
                max(ifnull((SELECT max(number) FROM turns WHERE thread_id = ?1), 0),
                    ifnull((SELECT max(last) FROM lost_turns WHERE thread_id = ?1), 0))
         FROM threads WHERE id = ?1",
    )?;
    let found = found.query_row([me], |row| Ok((row.get(0)?, whole(row, 1)?)));
    Ok(found.optional()?)
}

/// 食い違ったThreadの代わり。「起動できない」で止まり、中身がない。届いたものは、新しい番号の待ちに積む
fn stand_in(conn: &Connection, who: ThreadId) -> Result<Thread, TurnError> {
    let (gone, last) = head(conn, &id(who.0))?.unwrap_or_default();
    let holds = [Hold::CannotStart].into_iter().collect();
    let made = Thread::new(who, vec![], TurnNo(last + 1), holds, gone);
    made.map_err(|broken| Mismatch::Thread(who, broken).into())
}

fn threads_of(conn: &Connection, sql: &str) -> Result<Vec<ThreadId>, TurnError> {
    let found = rows(conn, sql, [], |row| text(row, 0))?;
    found.iter().map(|one| Ok(ThreadId(number(one)?))).collect()
}

pub(super) fn threads(conn: &Connection) -> Result<Vec<ThreadId>, TurnError> {
    threads_of(conn, "SELECT id FROM threads ORDER BY id")
}

/// 待ちのTurnがあるThread
pub(super) fn waiting(conn: &Connection) -> Result<Vec<ThreadId>, TurnError> {
    let sql = "SELECT DISTINCT thread_id FROM turns WHERE state = 'waiting' ORDER BY thread_id";
    threads_of(conn, sql)
}

/// 利用上限で止まっているThread
pub(super) fn limited(conn: &Connection) -> Result<Vec<ThreadId>, TurnError> {
    let sql = "SELECT thread_id FROM thread_holds WHERE reason = 'usage_limit' ORDER BY thread_id";
    threads_of(conn, sql)
}

/// 番を持つThread
pub(super) fn holders(conn: &Connection) -> Result<Vec<ThreadId>, TurnError> {
    let sql = "SELECT DISTINCT holder FROM messages WHERE stage <> 'closed' ORDER BY holder";
    threads_of(conn, sql)
}

/// 送信済みのTurn
pub(super) fn sent(conn: &Connection) -> Result<Vec<(ThreadId, u64)>, TurnError> {
    let sql = "SELECT thread_id, number FROM turns INDEXED BY turns_one_active
               WHERE (state = 'sent' OR prep_id IS NOT NULL) AND state = 'sent' ORDER BY thread_id";
    let found = rows(conn, sql, [], |row| Ok((text(row, 0)?, whole(row, 1)?)))?;
    let read = found
        .into_iter()
        .map(|(who, no)| Ok((ThreadId(number(&who)?), no)));
    read.collect()
}

/// 中断か不明なら、その名前
pub(super) fn ended_state(
    conn: &Connection,
    who: ThreadId,
    turn: u64,
) -> Result<Option<String>, TurnError> {
    let sql = "SELECT state FROM turns WHERE thread_id = ?1 AND number = ?2
               AND state IN ('interrupted', 'unknown')";
    let mut found = conn.prepare_cached(sql)?;
    let found = found.query_row(params![id(who.0), turn.cast_signed()], |row| text(row, 0));
    Ok(found.optional()?)
}

/// 全部を読んで、食い違ったThreadを探す
pub(super) fn check(conn: &Connection, all: &[ThreadId]) -> Result<Stopped, TurnError> {
    let nothing = Want::default();
    let (_, mut broken) = board(conn, &nothing, Depth::Needed)?;
    for who in all {
        match thread(conn, *who, &nothing, Depth::Whole) {
            Ok(_) => {}
            Err(TurnError::Mismatch(found)) => _ = broken.insert(*who, found),
            Err(error) => return Err(error),
        }
    }
    Ok(broken)
}

pub(super) fn rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, TurnError> {
    let mut found = conn.prepare_cached(sql)?;
    let found = found.query_map(params, read)?;
    Ok(found.collect::<Result<_, _>>()?)
}

fn text(row: &Row<'_>, at: usize) -> rusqlite::Result<String> {
    row.get(at)
}

/// 番号、順番、数。どれも負にならない
fn whole(row: &Row<'_>, at: usize) -> rusqlite::Result<u64> {
    let found: i64 = row.get(at)?;
    u64::try_from(found).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(at, found))
}

fn counts(conn: &Connection) -> Result<Vec<(Pair, u32)>, TurnError> {
    let sql = "SELECT a, b, count FROM thread_pairs ORDER BY a, b";
    let found = rows(conn, sql, [], |row| {
        Ok((text(row, 0)?, text(row, 1)?, row.get(2)?))
    })?;
    let pair = |(a, b, count): (String, String, u32)| {
        let pair = Pair::new(ThreadId(number(&a)?), ThreadId(number(&b)?));
        Ok((pair, count))
    };
    found.into_iter().map(pair).collect()
}

/// 利用者の答えを待っているか：答えのないWMHの問いか、許可待ち。続きをしている会話なら、前の会話で尋ねたことの答えも
/// 待っている。WMHとKBPに何を出したかが、まだ分からない間も、待っているとみなす
pub(super) fn asking(conn: &Connection, who: ThreadId) -> Result<bool, TurnError> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM approvals WHERE thread_id = ?1 AND state = 'waiting')
         OR EXISTS (SELECT 1 FROM awaited WHERE thread_id = ?1 AND ended_at IS NULL
                    AND target_ref GLOB 'wmh:question/*')
         OR EXISTS ({LINE} SELECT 1 FROM line JOIN approvals ON thread_id = line.id
                    WHERE state = 'waiting' AND kind = 'ask')
         OR {} OR {}",
        super::feed::is_unsure("wmh"),
        super::feed::is_unsure("kbp"),
    );
    let mut found = conn.prepare_cached(&sql)?;
    Ok(found.query_row([id(who.0)], |row| row.get(0))?)
}

// ── メッセージ ──

struct MessageRow {
    id: String,
    kind: String,
    from: String,
    reply_to: String,
    to: String,
    stage: String,
    ending: Option<String>,
    /// 理解の確認が、まだ済んでいない
    confirm: bool,
    accepted: bool,
    reminded: bool,
    silent: bool,
    halted: bool,
}

/// 終わっていないものと、`also`。返信の行は、依頼か質問の段階に反映してあるので読まない
fn messages(
    conn: &Connection,
    also: Option<MessageId>,
    depth: Depth,
) -> Result<Vec<Message>, TurnError> {
    let columns = "SELECT id, kind, from_thread, reply_thread, to_thread, stage, ending,
                   confirm = 1 AND confirmed_at IS NULL, accepted_at IS NOT NULL,
                   reminded_at IS NOT NULL, silence_told_at IS NOT NULL, halted_turn IS NOT NULL
                   FROM messages";
    let read = |row: &Row<'_>| {
        Ok(MessageRow {
            id: row.get(0)?,
            kind: row.get(1)?,
            from: row.get(2)?,
            reply_to: row.get(3)?,
            to: row.get(4)?,
            stage: row.get(5)?,
            ending: row.get(6)?,
            confirm: row.get(7)?,
            accepted: row.get(8)?,
            reminded: row.get(9)?,
            silent: row.get(10)?,
            halted: row.get(11)?,
        })
    };
    let mut found = if depth == Depth::Whole {
        let sql = format!("{columns} WHERE kind <> 'reply'");
        rows(conn, &sql, [], read)?
    } else {
        rows(
            conn,
            &format!("{columns} WHERE stage <> 'closed'"),
            [],
            read,
        )?
    };
    if let Some(also) = also {
        let also = id(also.0);
        if !found.iter().any(|m| m.id == also) {
            let sql = format!("{columns} WHERE id = ?1 AND kind <> 'reply'");
            found.extend(rows(conn, &sql, [also], read)?);
        }
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found.iter().map(message).collect()
}

fn message(row: &MessageRow) -> Result<Message, TurnError> {
    let wrong = |what| unknown(what, &row.id);
    let thread = |id: &str| Ok::<_, TurnError>(ThreadId(number(id)?));
    let marks = Marks {
        nudge: match (row.reminded, row.silent) {
            (false, false) => Nudge::None,
            (true, false) => Nudge::Reminded,
            (true, true) => Nudge::SilentTold,
            (false, true) => return Err(wrong("催促の印")),
        },
        halted: row.halted,
    };
    let accepted = row.accepted;
    Ok(Message {
        id: MessageId(number(&row.id)?),
        kind: match row.kind.as_str() {
            "request" => MessageKind::Request {
                confirm: row.confirm,
            },
            "question" => MessageKind::Question,
            "notice" => MessageKind::Notice,
            _ => return Err(wrong("メッセージの種類")),
        },
        from: thread(&row.from)?,
        reply_to: thread(&row.reply_to)?,
        to: thread(&row.to)?,
        stage: match (row.stage.as_str(), &row.ending) {
            ("open", None) => Stage::Receiver { accepted, marks },
            ("asked", None) => Stage::Sender { accepted, marks },
            ("closed", Some(ending)) => Stage::Done(names::read_ending(ending)?),
            _ => return Err(wrong("メッセージの段階")),
        },
    })
}

// ── Thread ──

/// 中身まで読むTurnの番号。待ち、送信済み、不明、最後に送ったものと、操作の指すもの
const NEEDED: &str = "
    SELECT number FROM turns WHERE thread_id = ?1 AND state = 'waiting'
    UNION SELECT number FROM turns WHERE thread_id = ?1 AND (state = 'sent' OR prep_id IS NOT NULL)
    UNION SELECT number FROM turns WHERE thread_id = ?1 AND state = 'unknown'
    UNION SELECT number FROM turns WHERE thread_id = ?1 AND answer_order =
        (SELECT max(answer_order) FROM turns WHERE thread_id = ?1)
    UNION SELECT number FROM turns WHERE thread_id = ?1 AND number = ?2
    UNION SELECT turn FROM turn_inputs WHERE id = ?3 AND thread_id = ?1 AND withdrawn_at IS NULL
    UNION SELECT turn FROM turn_inputs WHERE ?4 AND thread_id = ?1 AND steer_state = 'unknown'";

pub(super) fn thread(
    conn: &Connection,
    who: ThreadId,
    want: &Want,
    depth: Depth,
) -> Result<Option<Thread>, TurnError> {
    let me = id(who.0);
    let Some((gone, last)) = head(conn, &me)? else {
        return Ok(None);
    };
    let numbers = if depth == Depth::Whole || want.whole {
        let sql = "SELECT number FROM turns WHERE thread_id = ?1";
        rows(conn, sql, [&me], |row| whole(row, 0))?
    } else {
        let turn = want.turn.map(|no| no.0.cast_signed());
        let input = want.input.map(|input| id(input.0));
        let late = want.past == Past::Late;
        rows(conn, NEEDED, params![me, turn, input, late], |row| {
            whole(row, 0)
        })?
    };
    let mut turns = full(conn, &me, &numbers)?;
    if depth == Depth::Needed && want.past != Past::None {
        // 会話に入っているTurnの記録がなければ、先に応答したものすべてから作る
        let unrecorded = |t: &Turn| {
            matches!(t.state, TurnState::Sent(_))
                && t.sending.as_ref().is_some_and(|s| s.context.is_none())
        };
        let all = want.past == Past::Answered || turns.iter().any(unrecorded);
        turns.extend(outlines(conn, &me, all, &numbers)?);
        turns.sort_by_key(|t| t.no);
    }
    let holds = rows(
        conn,
        // 足した順。同じ理由は、足し直すと後ろへ移る
        "SELECT reason, peer, until, tries FROM thread_holds WHERE thread_id = ?1 ORDER BY rowid",
        [&me],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let holds: Result<Holds, _> = holds.iter().map(names::read_hold).collect();
    let made = Thread::new(who, turns, TurnNo(last + 1), holds?, gone);
    let made = made.map_err(|broken| Mismatch::Thread(who, broken))?;
    Ok(Some(made))
}

/// 終わったTurnの、番号、応答した順、取り消しの印だけ。規則は、終わったTurnの中身を、操作が指すときと
/// 不明の差し込みのほかでは見ない。それらは中身まで読んであるので、残りは空の完了として渡す
fn outlines(conn: &Connection, me: &str, all: bool, read: &[u64]) -> Result<Vec<Turn>, TurnError> {
    let sql = "SELECT number, answer_order, undone FROM turns
               WHERE thread_id = ?1 AND answer_order IS NOT NULL AND (?2 OR undone = 1)
               ORDER BY number";
    let mut found = rows(conn, sql, params![me, all], |row| {
        Ok(Turn {
            no: TurnNo(whole(row, 0)?),
            state: TurnState::Completed(Body::default()),
            sending: Some(Sending {
                order: whole(row, 1)?,
                context: None,
            }),
            undone: row.get(2)?,
        })
    })?;
    found.retain(|t| !read.contains(&t.no.0));
    Ok(found)
}

struct TurnRow {
    no: u64,
    state: String,
    why: Option<String>,
    stopped_by: Option<String>,
    prep: Option<String>,
    returned: bool,
    tokens: Option<String>,
    received: bool,
    resumed: bool,
    order: Option<u64>,
    included: Option<String>,
    undone: bool,
    /// 送り直した入力（T11）が入ったことがあるか。取り下げたものも数える
    resent: bool,
}

struct InputRow {
    input: Input,
    token: Option<Token>,
    steer: Option<String>,
    carried: bool,
}

pub(super) fn full(conn: &Connection, me: &str, numbers: &[u64]) -> Result<Vec<Turn>, TurnError> {
    let numbers = serde_json::to_string(numbers).map_err(StoreError::from)?;
    let mut inputs = inputs(conn, me, &numbers)?;
    let sql = "SELECT number, state, why, stopped_by, prep_id, returned, tokens,
                      received_at IS NOT NULL, resumed, answer_order, included, undone,
                      EXISTS (SELECT 1 FROM turn_inputs AS i WHERE i.thread_id = ?1 AND i.turn = number
                              AND i.resent_from IS NOT NULL)
               FROM turns WHERE thread_id = ?1 AND number IN (SELECT value FROM json_each(?2))
               ORDER BY number";
    let found = rows(conn, sql, params![me, numbers], |row| {
        Ok(TurnRow {
            no: whole(row, 0)?,
            state: row.get(1)?,
            why: row.get(2)?,
            stopped_by: row.get(3)?,
            prep: row.get(4)?,
            returned: row.get(5)?,
            tokens: row.get(6)?,
            received: row.get(7)?,
            resumed: row.get(8)?,
            order: row.get::<_, Option<i64>>(9)?.map(i64::cast_unsigned),
            included: row.get(10)?,
            undone: row.get(11)?,
            resent: row.get(12)?,
        })
    })?;
    let made = found
        .into_iter()
        .map(|row| turn(me, inputs.remove(&row.no).unwrap_or_default(), row));
    made.collect()
}

/// 取り下げていない入力を、Turnごとに、届いた順（IDの順）に並べる
fn inputs(
    conn: &Connection,
    me: &str,
    numbers: &str,
) -> Result<BTreeMap<u64, Vec<InputRow>>, TurnError> {
    // 本文は大きいので、索引（turn_inputs_turn）だけで読む
    let sql = "SELECT id, turn, kind, from_thread, CASE kind WHEN 'reply'
                      THEN (SELECT reply_to FROM messages WHERE messages.id = message_id)
                      WHEN 'push' THEN approval_id ELSE message_id END,
                      about_turn, token, steer_state, carried, resent_from
               FROM turn_inputs WHERE thread_id = ?1
               AND turn IN (SELECT value FROM json_each(?2)) AND withdrawn_at IS NULL ORDER BY id";
    type Found = (
        (String, u64, String, Option<String>, Option<String>),
        (Option<i64>, Option<String>, Option<String>, bool),
        Option<String>,
    );
    let found: Vec<Found> = rows(conn, sql, params![me, numbers], |row| {
        let who = (
            row.get(0)?,
            whole(row, 1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        Ok((
            who,
            (row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?),
            row.get(9)?,
        ))
    })?;
    let mut all: BTreeMap<u64, Vec<InputRow>> = BTreeMap::new();
    for ((id, turn, kind, from, message), (about, token, steer, carried), resent) in found {
        let about = about.map(i64::cast_unsigned);
        let source = names::read_source(&kind, from.as_deref(), message.as_deref(), about)?;
        let mut input = Input::new(InputId(number(&id)?), source);
        let resent = resent.map(|id| number(&id)).transpose()?;
        input.resent_from = resent.map(InputId);
        all.entry(turn).or_default().push(InputRow {
            input,
            token: token.map(|t| number(&t)).transpose()?.map(Token),
            steer,
            carried,
        });
    }
    Ok(all)
}

fn turn(me: &str, inputs: Vec<InputRow>, row: TurnRow) -> Result<Turn, TurnError> {
    let wrong = |what: &str| TurnError::from(Mismatch::Row(format!("{me} の {}：{what}", row.no)));
    let (with, steers): (Vec<_>, Vec<_>) = inputs.into_iter().partition(|i| i.steer.is_none());
    let tokens = || {
        let tokens = row.tokens.as_deref().ok_or_else(|| wrong("番号がない"))?;
        let tokens: Vec<String> = serde_json::from_str(tokens).map_err(StoreError::from)?;
        let tokens = tokens.iter().map(|t| Ok(Token(number(t)?)));
        let tokens = tokens.collect::<Result<_, TurnError>>()?;
        Tokens::from_vec(tokens).ok_or_else(|| wrong("番号がない"))
    };
    let some = |inputs: &[InputRow]| {
        let inputs = inputs.iter().map(|i| i.input).collect();
        let inputs = Inputs::from_vec(inputs).ok_or_else(|| wrong("入力がない"));
        inputs.map(|inputs| inputs.had_resent(row.resent))
    };
    // 差し込みがあるのは、応答を始めたTurnだけ
    let started = matches!(row.state.as_str(), "completed" | "interrupted") || row.received;
    if !started && !steers.is_empty() {
        return Err(wrong("応答していないTurnに、差し込みがある"));
    }
    let mut body = Body::default();
    let mut saving = Vec::new();
    if started {
        body.inputs = with.iter().map(|i| i.input).collect();
        for steer in steers {
            let input = steer.input;
            let token = steer.token.ok_or_else(|| wrong("差し込みの番号がない"))?;
            let carried = steer.carried;
            match steer.steer.as_deref() {
                Some("saving") => saving.push(Saving {
                    input,
                    token,
                    carried,
                }),
                fate => body.steers.push(Steer {
                    input,
                    token,
                    fate: names::read_fate(fate.unwrap_or_default())?,
                }),
            }
        }
    }
    if row.state != "sent" && !saving.is_empty() {
        return Err(wrong("終わったのに、結果の決まっていない差し込みがある"));
    }
    let state = match (row.state.as_str(), row.why.as_deref()) {
        ("waiting", None) => TurnState::Waiting {
            inputs: some(&with)?,
            prep: match &row.prep {
                Some(prep) => Some(PrepId(number(prep)?)),
                None => None,
            },
            returned: row.returned,
        },
        ("sent", None) if row.received => TurnState::Sent(Sent::Received {
            body,
            tokens: tokens()?,
            saving,
        }),
        ("sent", None) => {
            let tokens = tokens()?;
            // 入力が番号を持つのは、読まれなかった差し込みをまとめたTurnだけ。番号と同じ順に並べる
            let carried = with.iter().any(|i| i.token.is_some());
            let mut with = with;
            if carried {
                let place = |i: &InputRow| {
                    let mut tokens = tokens.as_slice().iter();
                    tokens.position(|t| Some(*t) == i.token)
                };
                if with.iter().any(|i| place(i).is_none()) {
                    return Err(wrong("入力の番号が、Turnの番号にない"));
                }
                with.sort_by_key(place);
            }
            TurnState::Sent(Sent::Unreceived {
                inputs: some(&with)?,
                tokens,
                returned: row.returned,
                carried,
            })
        }
        ("completed", None) => TurnState::Completed(body),
        ("interrupted", Some("withdrawn")) => TurnState::Withdrawn,
        ("interrupted", Some(why)) => TurnState::Interrupted {
            body,
            why: names::read_why(why, row.stopped_by.as_deref(), row.resumed)?,
        },
        ("unknown", None) => TurnState::Unknown {
            inputs: some(&with)?,
        },
        _ => return Err(wrong("知らない状態")),
    };
    let context = match &row.included {
        Some(ranges) => {
            let ranges: Vec<(u64, u64)> = serde_json::from_str(ranges).map_err(StoreError::from)?;
            let ranges = ranges.into_iter().map(|(a, b)| (TurnNo(a), TurnNo(b)));
            Some(TurnSet::from_ranges(ranges))
        }
        None => None,
    };
    Ok(Turn {
        no: TurnNo(row.no),
        state,
        sending: row.order.map(|order| Sending { order, context }),
        undone: row.undone,
    })
}
