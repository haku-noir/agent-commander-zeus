//! 分岐の保存。写すTurnは規則（[`acz_rules::fork`]）が決め、番号と応答した順を変えずに、新しい会話へ写す。
//! 元の会話は、何も変えない。
//!
//! 写した各Turnには、渡したものの先頭に、元のTurnを指す1件を足す。元を後から厳しくした分は、ほかの会話のTurnを
//! 読んだときと同じ道で伝わる。先頭に置くので、途中で書いたもの（現在地と問い）の「読んだものの数」は、1つ増える。
//!
//! 終わったTurnを足す形は、ほかの保存にはないので、`fork_gate` を開けている間だけ許す。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{BindScene, Chooser, ForkRefusal, ThreadId, Turn, TurnNo, TurnSet};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::names::id;
use super::places::item;
use super::read::{full, rows};
use super::save::ranges_text;
use super::{ChangeError, Choosing, Standing, TurnError, actors, with};
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Operation, StoreError, values};

/// 分岐先に写さないもの。元の会話にある数。利用者に示す
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ForkLeft {
    /// 待ちの入力のあるTurn
    pub waiting: u64,
    /// 受けて、まだ返していない依頼と質問
    pub to_answer: u64,
    /// 送るか聞き返すかして、返事を待っている依頼と質問
    pub awaiting: u64,
    /// 答えを待っている問いと許可
    pub approvals: u64,
    /// 利用者が見て渡してよいと許した範囲
    pub clearances: u64,
    /// この会話だけの、まとめてのpushの許し
    pub grants: u64,
    /// 担当
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// 答えを待っているWMHとKBPの対象
    pub awaited: u64,
}

impl Reader {
    /// `who` を分岐したときに、写さないもの。`now` は、pushの許しが効いているかを見る時刻
    pub fn fork_left(&self, who: ThreadId, now: &str) -> Result<ForkLeft, TurnError> {
        let me = id(who.0);
        let count = |sql: &str| -> Result<u64, TurnError> {
            let found: i64 = self.conn.query_row(sql, [&me], |row| row.get(0))?;
            Ok(found.cast_unsigned())
        };
        let sql = "SELECT count(*) FROM push_grants
                   WHERE thread_id = ?1 AND revoked_at IS NULL AND ?2 < expires_at";
        let grants: i64 = self
            .conn
            .query_row(sql, params![me, now], |row| row.get(0))?;
        let sql = "SELECT actor FROM thread_actors WHERE thread_id = ?1 AND detached_at IS NULL";
        let actor = self.conn.query_row(sql, [&me], |row| row.get(0));
        Ok(ForkLeft {
            waiting: count(
                "SELECT count(*) FROM turns WHERE thread_id = ?1 AND state = 'waiting'",
            )?,
            to_answer: count(
                "SELECT count(*) FROM messages
                 WHERE holder = ?1 AND kind IN ('request', 'question')",
            )?,
            awaiting: count(
                "SELECT count(*) FROM messages WHERE (to_thread = ?1 OR reply_thread = ?1)
                 AND holder <> ?1 AND kind IN ('request', 'question')",
            )?,
            approvals: count(
                "SELECT count(*) FROM approvals WHERE thread_id = ?1 AND state = 'waiting'",
            )?,
            clearances: count(
                "SELECT count(*) FROM clearances WHERE thread_id = ?1 AND ended_at IS NULL",
            )?,
            grants: grants.cast_unsigned(),
            actor: actor.optional()?,
            awaited: count(
                "SELECT count(*) FROM awaited WHERE thread_id = ?1 AND ended_at IS NULL",
            )?,
        })
    }
}

/// 読んだ後、確定させずに終える
enum Look {
    Seen(TurnNo, u64),
    Failed(ChangeError),
}

impl From<StoreError> for Look {
    fn from(error: StoreError) -> Self {
        Self::Failed(error.into())
    }
}

impl Writer {
    /// 分岐する前に見る。何も変えない。行えないなら、行うときと同じわけで断る。返すのは、分岐点と、写すTurnの数
    pub fn preview_fork(
        &mut self,
        who: ThreadId,
        at: Option<TurnNo>,
    ) -> Result<(TurnNo, u64), ChangeError> {
        let done = self.change(|tx| -> Result<(), Look> {
            let (at, copied) = check(tx, &id(who.0), at).map_err(Look::Failed)?;
            Err(Look::Seen(at, copied.len() as u64))
        });
        match done {
            Err(Look::Seen(at, turns)) => Ok((at, turns)),
            Err(Look::Failed(why)) => Err(why),
            Ok(()) => unreachable!("下読みは、いつも確定させずに終える"),
        }
    }

    /// 会話を分岐する。利用者だけの操作。`at` を省くと、最後に応答したTurnから分ける。元の担当、待ちの入力、許しは
    /// 写さない
    pub fn fork(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        at: Option<TurnNo>,
    ) -> Result<Applied, ChangeError> {
        self.fork_with(operation, who, at, &Choosing::default())
    }

    /// 担当も選んで分岐する。選べるのは、新しい担当か、担当なし
    pub fn fork_with(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        at: Option<TurnNo>,
        choosing: &Choosing,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let from = id(who.0);
            let (at, copied) = check(tx, &from, at)?;
            let new = tx.new_id().map_err(StoreError::from)?;
            let to = new.to_string();
            copy(tx, &from, &to, at, &copied)?;
            let new = ThreadId(new.number());
            actors::choose(tx, new, BindScene::Fork, Chooser::User, choosing)?;
            Ok::<_, ChangeError>(vec![item("thread", &to, Some(1), true)])
        })
    }
}

/// 分岐できるかを確かめて、分岐点と、写すTurn（応答した順）を返す
fn check(
    tx: &mut WriteTx<'_>,
    from: &str,
    at: Option<TurnNo>,
) -> Result<(TurnNo, Vec<Turn>), ChangeError> {
    if with::standing(tx.conn(), from)? == Standing::Erased {
        return Err(ChangeError::NotThere("会話"));
    }
    let sql = "SELECT w.archived_at IS NOT NULL, r.frozen_at IS NOT NULL
               FROM threads AS t JOIN workspaces AS w ON w.id = t.workspace_id
               LEFT JOIN repositories AS r ON r.id = w.repository_id WHERE t.id = ?1";
    let place = tx.conn().query_row(sql, [from], |row| {
        Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?))
    });
    match place.map_err(StoreError::from)? {
        (true, _) => return Err(ChangeError::NotThere("作業場所")),
        (_, true) => return Err(ChangeError::Frozen),
        _ => {}
    }
    // 元のTurnの値を読むので、伝え残した分を先に片付ける
    tx.follow_all()?;
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 ORDER BY number";
    let numbers = rows(tx.conn(), sql, [from], |row| {
        Ok(row.get::<_, i64>(0)?.cast_unsigned())
    })?;
    let mut turns = full(tx.conn(), from, &numbers)?;
    let forked = acz_rules::fork(&turns, at).map_err(|why| match why {
        ForkRefusal::Answering => ChangeError::Blocked("応答している間は、分岐できない"),
        ForkRefusal::Undecided => {
            ChangeError::Blocked("届いたか分からないやり取りを決めてから、分岐する")
        }
        ForkRefusal::NoSuchTurn => ChangeError::NotThere("Turn"),
        ForkRefusal::CannotForkAt => ChangeError::Blocked("そのやり取りからは分岐できない"),
    })?;
    turns.retain(|turn| forked.turns.contains(&turn.no));
    turns.sort_by_key(|turn| turn.sending.as_ref().map(|s| s.order));
    Ok((forked.at, turns))
}

fn copy(
    tx: &mut WriteTx<'_>,
    from: &str,
    to: &str,
    at: TurnNo,
    copied: &[Turn],
) -> Result<(), ChangeError> {
    let numbers: Vec<u64> = copied.iter().map(|turn| turn.no.0).collect();
    let numbers = serde_json::to_string(&numbers).map_err(StoreError::from)?;
    thread(tx, from, to, at, copied)?;
    let open = "INSERT INTO fork_gate (id, thread_id) VALUES (1, ?1)";
    tx.conn().execute(open, [to]).map_err(StoreError::from)?;
    turns(tx, from, to, copied)?;
    inputs(tx, from, to, &numbers)?;
    let seqs = events(tx, from, to, &numbers)?;
    given(tx, from, to, &numbers)?;
    note(tx, from, to, at, &numbers, &seqs)?;
    let close = "DELETE FROM fork_gate";
    tx.conn().execute(close, []).map_err(StoreError::from)?;
    Ok(())
}

/// 会話の行。置き場所、指定、会話の値は元と同じ
fn thread(
    tx: &mut WriteTx<'_>,
    from: &str,
    to: &str,
    at: TurnNo,
    copied: &[Turn],
) -> Result<(), StoreError> {
    let sql = "SELECT left_out FROM threads WHERE id = ?1";
    let left: Option<String> = tx.conn().query_row(sql, [from], |row| row.get(0))?;
    let left = match left {
        Some(left) => {
            let left = values::ranges(&left)?;
            let kept = copied.iter().map(|turn| turn.no);
            Some(ranges_text(&kept.filter(|no| left.contains(*no)).collect()))
        }
        None => None,
    };
    let now = tx.now();
    tx.conn().execute(
        "INSERT INTO threads (id, title, workspace_id, profile_id, provider, model, effort, ai,
             created_at, forked_from, forked_turn, left_out)
         SELECT ?2, title, workspace_id, profile_id, provider, model, effort, ai, ?3, id, ?4, ?5
         FROM threads WHERE id = ?1",
        params![from, to, now, at.0.cast_signed(), left],
    )?;
    Ok(())
}

/// Turnの行。`copied` は応答した順。
///
/// - 会話に入っていたTurnは、必ず書く。元に記録がなければ、先に応答したすべて。
/// - 値には、元のTurnを読んだ分（元の会話自身の値も入る）を合わせる。
/// - 止まったTurnは、続きを始めないと決まったものにする。分岐しただけで、続きを送らない。
fn turns(tx: &mut WriteTx<'_>, from: &str, to: &str, copied: &[Turn]) -> Result<(), StoreError> {
    let mut before = BTreeSet::new();
    for turn in copied {
        let no = turn.no.0.cast_signed();
        let context = turn.sending.as_ref().and_then(|s| s.context.as_ref());
        let held = |one: &TurnNo| context.is_none_or(|set: &TurnSet| set.contains(*one));
        let included: TurnSet = before.iter().copied().filter(held).collect();
        before.insert(turn.no);

        let reference = origin(from, no);
        let read = values::of_reference(tx.conn(), to, Some(&reference), None)?;
        let read = read.map(|read| values::to_rules(&read));
        let sql = "SELECT ai FROM turns WHERE thread_id = ?1 AND number = ?2";
        let own: Option<String> = tx
            .conn()
            .query_row(sql, params![from, no], |row| row.get(0))?;
        let own = values::read(own);
        let value = acz_rules::combine(own.iter().chain(&read));
        tx.conn().execute(
            "INSERT INTO turns (thread_id, number, state, why, stopped_by, returned, created_at,
                 sent_at, received_at, ended_at, model, actual_model, effort, profile_id,
                 profile_version, resumed, answer_order, included, end_note, ai, ai_start)
             SELECT ?2, number, state, why, stopped_by, returned, created_at, sent_at, received_at,
                 ended_at, model, actual_model, effort, profile_id, profile_version,
                 ifnull(why IN ('planned_stop', 'usage_limit'), 0), answer_order, ?4, end_note, ?5,
                 ai_start
             FROM turns WHERE thread_id = ?1 AND number = ?3",
            params![
                from,
                to,
                no,
                ranges_text(&included),
                values::from_rules(&value)
            ],
        )?;
    }
    Ok(())
}

/// 元のTurnを指す参照
fn origin(from: &str, turn: i64) -> String {
    format!("acz:thread/{from}#turn={turn}")
}

/// 入力。会話の文章になるものだけを写し、ACZの知らせと取り下げたものは写さない。送り直した入力の元は、送り直した
/// 方を写すなら、写さない。答えた問いは、答えに添える文のために、行ごと写す。
fn inputs(tx: &mut WriteTx<'_>, from: &str, to: &str, numbers: &str) -> Result<(), ChangeError> {
    let sql = "SELECT i.id, q.id, q.turn IN (SELECT value FROM json_each(?2))
               FROM turn_inputs AS i
               LEFT JOIN approvals AS q ON q.id = i.approval_id AND q.thread_id = i.thread_id
               WHERE i.thread_id = ?1 AND i.turn IN (SELECT value FROM json_each(?2))
                   AND i.kind IN ('user', 'request', 'question', 'reply', 'notice', 'wmh', 'kbp')
                   AND i.withdrawn_at IS NULL AND NOT EXISTS (
                       SELECT 1 FROM turn_inputs AS r INDEXED BY turn_inputs_resent
                       WHERE r.resent_from = i.id
                           AND r.thread_id = ?1 AND r.turn IN (SELECT value FROM json_each(?2)))
               ORDER BY i.id";
    let found = rows(tx.conn(), sql, params![from, numbers], |row| {
        let asked: Option<String> = row.get(1)?;
        let asked_here: Option<bool> = row.get(2)?;
        Ok((row.get::<_, String>(0)?, asked, asked_here.unwrap_or(false)))
    })?;
    let mut questions = BTreeMap::new();
    for (input, asked, copied) in found {
        // 尋ねたTurnを写さなければ、問いは指さない。そのTurnの値は、元のTurnを指す1件が持つ
        let approval = match &asked {
            Some(asked) if copied => Some(match questions.get(asked) {
                Some(made) => String::clone(made),
                None => {
                    let made = question(tx, to, asked)?;
                    questions.insert(asked.clone(), made.clone());
                    made
                }
            }),
            _ => None,
        };
        let new = tx.new_id().map_err(StoreError::from)?.to_string();
        let own = asked.is_some();
        tx.conn()
            .execute(
                "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, from_thread,
                     message_id, approval_id, origin_ref, source_ai, source_checked_at,
                     enforced_ai, read_at, written_turn, written_reads, created_at)
                 SELECT ?1, ?2, turn, kind, body, attachments, from_thread, message_id,
                     iif(?5, ?4, approval_id), origin_ref, source_ai, source_checked_at,
                     enforced_ai, read_at, written_turn, written_reads, created_at
                 FROM turn_inputs WHERE id = ?3",
                params![new, to, input, approval, own],
            )
            .map_err(StoreError::from)?;
    }
    Ok(())
}

/// 答えた問いを写して、番号を返す
fn question(tx: &mut WriteTx<'_>, to: &str, asked: &str) -> Result<String, StoreError> {
    let new = tx.new_id()?.to_string();
    tx.conn().execute(
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, answer, created_at,
             decided_at)
         SELECT ?1, ?2, turn, kind, json_set(subject, '$.reads', (subject ->> '$.reads') + 1),
             state, answer, created_at, decided_at
         FROM approvals WHERE id = ?3",
        params![new, to, asked],
    )?;
    Ok(new)
}

/// 会話の記録と、変わったファイルの名前。記録の、元の通し番号と、写した通し番号の組を返す
fn events(
    tx: &mut WriteTx<'_>,
    from: &str,
    to: &str,
    numbers: &str,
) -> Result<Vec<(i64, i64)>, ChangeError> {
    let sql = "SELECT seq FROM events WHERE thread_id = ?1
               AND turn IN (SELECT value FROM json_each(?2)) ORDER BY seq";
    let found = rows(tx.conn(), sql, params![from, numbers], |row| {
        row.get::<_, i64>(0)
    })?;
    let mut seqs = Vec::with_capacity(found.len());
    for old in found {
        let new = tx.new_id().map_err(StoreError::from)?.to_string();
        tx.conn()
            .prepare_cached(
                "INSERT INTO events (id, thread_id, turn, kind, at, text, data, result_head,
                     result_tail, result_size, result_digest)
                 SELECT ?1, ?2, turn, kind, at, text, data, result_head, result_tail, result_size,
                     result_digest
                 FROM events WHERE seq = ?3",
            )
            .and_then(|mut put| put.execute(params![new, to, old]))
            .map_err(StoreError::from)?;
        seqs.push((old, tx.conn().last_insert_rowid()));
    }
    tx.conn()
        .execute(
            "INSERT INTO turn_files (thread_id, turn, path)
             SELECT ?2, turn, path FROM turn_files
             WHERE thread_id = ?1 AND turn IN (SELECT value FROM json_each(?3))",
            params![from, to, numbers],
        )
        .map_err(StoreError::from)?;
    Ok(seqs)
}

/// 渡したもの。初めに、元のTurnを指す1件を足し、元の行は後ろへ1つずらす
fn given(tx: &mut WriteTx<'_>, from: &str, to: &str, numbers: &str) -> Result<(), StoreError> {
    let sql = "SELECT value FROM json_each(?1)";
    let turns: Vec<i64> = {
        let mut read = tx.conn().prepare(sql)?;
        let turns = read.query_map([numbers], |row| row.get(0))?;
        turns.collect::<Result<_, _>>()?
    };
    for turn in turns {
        let reference = origin(from, turn);
        let value = values::of_reference(tx.conn(), to, Some(&reference), None)?;
        tx.conn()
            .prepare_cached(
                "INSERT INTO given_items (thread_id, turn, position, how, section, ref, enforced_ai)
                 VALUES (?1, ?2, 1, 'given', 'fork', ?3, ?4)",
            )?
            .execute(params![to, turn, reference, value])?;
    }
    tx.conn().execute(
        "INSERT INTO given_items (thread_id, turn, position, how, section, ref, text_id, range,
             bytes, count, reason, title, source_ai, source_checked_at, enforced_ai)
         SELECT ?2, turn, position + 1, how, section, ref, text_id, range, bytes, count, reason,
             title, source_ai, source_checked_at, enforced_ai
         FROM given_items WHERE thread_id = ?1 AND turn IN (SELECT value FROM json_each(?3))",
        params![from, to, numbers],
    )?;
    Ok(())
}

/// 現在地は、分岐点で使えた版を一つ写す。取り消していない、分岐点より後のTurnを始める前の版のうち、新しいもの。
/// 値の元が、写さないTurnなら使わない。版の番号は変えない（渡したものの一覧が、番号で指す）
fn note(
    tx: &mut WriteTx<'_>,
    from: &str,
    to: &str,
    at: TurnNo,
    numbers: &str,
    seqs: &[(i64, i64)],
) -> Result<(), StoreError> {
    let sql = format!(
        "SELECT version, reflected FROM notes WHERE thread_id = ?1 AND {live}
             AND (written_thread IS NOT NULL OR written_turn IS NULL
                  OR written_turn IN (SELECT value FROM json_each(?2)))
             AND notes.at < ifnull((SELECT min(later.sent_at) FROM turns AS later
                 WHERE later.thread_id = ?1 AND later.undone = 0 AND later.answer_order > (
                     SELECT answer_order FROM turns WHERE thread_id = ?1 AND number = ?3)),
                 '~')
         ORDER BY version DESC LIMIT 1",
        live = super::notes::LIVE,
    );
    let found = tx
        .conn()
        .query_row(&sql, params![from, numbers, at.0.cast_signed()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        });
    let Some((version, reflected)) = found.optional()? else {
        return Ok(());
    };
    // 反映した位置は、写した記録の通し番号に直す
    let before = seqs.partition_point(|(old, _)| *old <= reflected);
    let reflected = before.checked_sub(1).map_or(0, |last| seqs[last].1);
    tx.conn().execute(
        "INSERT INTO notes (thread_id, version, content, author, written_thread, written_turn,
             written_reads, reflected, at)
         SELECT ?2, version, content, author, written_thread, written_turn,
             written_reads + iif(written_thread IS NULL, 1, 0), ?4, at
         FROM notes WHERE thread_id = ?1 AND version = ?3",
        params![from, to, version, reflected],
    )?;
    Ok(())
}
