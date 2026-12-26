//! プロバイダを替える（docs/DETAIL.md 9章「プロバイダを替えるとき」）。
//!
//! 確かめる計算は全部の会話を読むので、保存の外で行う（[`Reader::switch_check`]）。替える保存の中では、計算した時と
//! 会話が同じことと、利用者の見た確かめが今のものであることだけを見る。

use acz_rules::{Op, SwitchCheck, ThreadId, TurnNo, TurnSet};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use super::actors::user_actor;
use super::freeze::{self, Resized};
use super::handover::{answered, seen};
use super::names::id;
use super::places::item;
use super::port;
use super::read::rows;
use super::save::ranges_text;
use super::with::OUTSIDE;
use super::{Ask, ChangeError, Fresh, Standing, TurnError, With, with};
use crate::db::{Reader, Writer};
use crate::values::Computed;
use crate::{AiValue, Applied, Operation, StoreError, clearances, digest};

/// 見せる、送れない元と、変わったファイルの数の上限
const SOURCES: usize = 10;
const FILES: usize = 100;

/// 送れない元になった、渡したもの
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwitchSource {
    pub turn: u64,
    pub title: String,
}

/// 替える前に、利用者に示すもの。番号はTurnの番号
#[derive(Debug, Clone, Serialize)]
pub struct SwitchView {
    pub from: String,
    pub to: String,
    /// 送れない最初のTurn。応答した順で見る
    pub first_blocked: Option<u64>,
    pub blocked: Vec<u64>,
    /// 利用者が見て渡してよいと選び、替えるときに許すTurn。`blocked` には入らない
    pub allow: Vec<u64>,
    /// 送れないもののうち、読んだものの記録が足りず、利用者が見ても渡せないもの
    pub unverified: Vec<u64>,
    /// 「ここまでで続ける」の、最後のTurn。送れるTurnが一つもなければ `None`
    pub until: Option<u64>,
    /// 替えたときに、会話から抜くTurnの範囲
    pub leave_out: Vec<(u64, u64)>,
    /// 会話の値そのものが、替える先に送れない
    pub thread_denied: bool,
    pub sources: Vec<SwitchSource>,
    /// 抜くTurnの間に変わったファイル
    pub files: Vec<String>,
    /// 抜くTurnの間に、作業場所の外のファイルも変わった
    pub outside: bool,
    /// この確かめの印。替えるときに返す
    pub check: String,
}

/// 確かめた結果と、その時の会話の様子
#[derive(Debug, Clone)]
pub struct Switching {
    pub view: SwitchView,
    last: (i64, i64),
    leave_out: TurnSet,
    allow: TurnSet,
    /// `allow` の「送れないわけ」。保存する形
    denials: String,
}

/// 利用者の選んだこと
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchChoice {
    /// 送れないものがないので、そのまま替える
    Go,
    /// 送れるところまでで続ける
    Cut,
    /// 替えない
    Stay,
}

impl Reader {
    /// この会話を `to` に替えられるかを確かめる。開いている会話がなければ `None`。
    ///
    /// `allow` は、利用者が見て渡してよいと選んだTurn。そのうち、今は送れなくて、記録の足りているものを、
    /// 許したとして確かめる。
    pub fn switch_check(
        &self,
        who: ThreadId,
        to: &str,
        allow: &[u64],
    ) -> Result<Option<Switching>, TurnError> {
        let me = &id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let sql = "SELECT ifnull(provider, '') FROM threads
                   WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL";
        let from: Option<String> = tx.query_row(sql, [me], |row| row.get(0)).optional()?;
        let Some(from) = from else {
            return Ok(None);
        };
        let (answered, left_out) = answered(&tx, me)?;
        // 替える先のSessionが覚えているTurnは、抜いたままにできない
        let sql = "SELECT s.id FROM sessions AS s JOIN threads AS t ON t.id = s.thread_id
                   WHERE s.thread_id = ?1 AND s.provider = ?2 AND s.ended_at IS NULL
                   AND s.workspace_id = t.workspace_id ORDER BY s.id DESC LIMIT 1";
        let session: Option<String> = tx.query_row(sql, [me, to], |row| row.get(0)).optional()?;
        let current = match session {
            Some(session) => left_out.minus(&seen(&tx, me, &session)?),
            None => left_out,
        };
        let mut all = Computed::read(&tx)?;
        let mut check = all.check(who, to, &current);
        let allow: TurnSet = match &check {
            Some(check) => answered
                .iter()
                .copied()
                .filter(|no| allow.contains(&no.0))
                .filter(|no| check.blocked().contains(no) && !check.unverified().contains(no))
                .collect(),
            None => TurnSet::default(),
        };
        let mut denials = String::new();
        if !allow.is_empty() {
            denials = clearances::written(&all.denials(who, to, &allow))?;
            all.allow(who, to, allow.clone());
            check = all.check(who, to, &current);
        }
        let inside = |no: &&TurnNo| answered.contains(no);
        let numbers =
            |turns: &[TurnNo]| -> Vec<u64> { turns.iter().filter(inside).map(|no| no.0).collect() };
        let blocked = check
            .as_ref()
            .map_or_else(Vec::new, |c| numbers(c.blocked()));
        let leave_out: TurnSet = match &check {
            Some(check) => answered
                .iter()
                .copied()
                .filter(|no| check.leave_out().contains(*no))
                .collect(),
            None => answered.iter().copied().collect(),
        };
        let until = check.as_ref().and_then(SwitchCheck::sendable_until);
        let sources = sources(&tx, me, to, &blocked)?;
        let (files, outside) = files(&tx, me, &leave_out)?;
        let view = SwitchView {
            from,
            to: to.into(),
            first_blocked: blocked.first().copied(),
            allow: allow.iter().map(|no| no.0).collect(),
            unverified: check
                .as_ref()
                .map_or_else(Vec::new, |c| numbers(c.unverified())),
            until: until.filter(|_| !blocked.is_empty()).map(|no| no.0),
            leave_out: leave_out.ranges().iter().map(|(a, b)| (a.0, b.0)).collect(),
            // 記録を読めない会話は、確かめられないので、替えない
            thread_denied: check.as_ref().is_none_or(SwitchCheck::thread_denied),
            files,
            outside,
            sources,
            blocked,
            check: String::new(),
        };
        let last = last(&tx, me)?;
        let mut switching = Switching {
            view,
            last,
            leave_out,
            allow,
            denials,
        };
        // わけが変わっていれば、見たものが違う
        let seen = json!([&switching.view, last, &switching.denials]).to_string();
        switching.view.check = digest::hex(&digest::of(seen.as_bytes()));
        Ok(Some(switching))
    }
}

/// 最後のTurnの番号と、最後に応答した順
fn last(conn: &Connection, me: &str) -> Result<(i64, i64), TurnError> {
    let sql = "SELECT ifnull(max(number), 0), ifnull(max(answer_order), 0) FROM turns
               WHERE thread_id = ?1";
    Ok(conn.query_row(sql, [me], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

/// 送れないTurnで渡したもののうち、題があって、`to` に送れないもの
fn sources(
    conn: &Connection,
    me: &str,
    to: &str,
    blocked: &[u64],
) -> Result<Vec<SwitchSource>, TurnError> {
    let sql = "SELECT turn, title, enforced_ai FROM given_items
               WHERE thread_id = ?1 AND how <> 'omitted' AND title IS NOT NULL
               AND enforced_ai IS NOT NULL ORDER BY turn, position";
    let found = rows(conn, sql, [me], |row| {
        Ok((
            row.get::<_, i64>(0)?.cast_unsigned(),
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let denied = |value: &str| !value.parse().is_ok_and(|value: AiValue| value.allows(to));
    let found = found
        .into_iter()
        .filter(|(turn, _, value)| blocked.contains(turn) && denied(value))
        .map(|(turn, title, _)| SwitchSource { turn, title });
    Ok(found.take(SOURCES).collect())
}

fn files(conn: &Connection, me: &str, turns: &TurnSet) -> Result<(Vec<String>, bool), TurnError> {
    let sql = "SELECT turn, path FROM turn_files WHERE thread_id = ?1 ORDER BY path, turn";
    let found = rows(conn, sql, [me], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let inside = |turn: i64| turns.contains(TurnNo(turn.cast_unsigned()));
    let mut all: Vec<String> = found
        .into_iter()
        .filter(|(turn, _)| inside(*turn))
        .map(|(_, path)| path)
        .collect();
    all.dedup();
    let before = all.len();
    all.retain(|path| path != OUTSIDE);
    let outside = all.len() < before;
    all.truncate(FILES);
    Ok((all, outside))
}

impl Writer {
    /// プロバイダを替える。`found` は、保存の外で確かめた結果。`check` は、利用者の見た確かめの印。
    /// 替えただけでは送らない。上限で中断したTurnがあれば、「再開」の入力を作る
    pub fn switch_provider(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        choice: SwitchChoice,
        check: &str,
        found: Option<&Switching>,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            match with::standing(tx.conn(), &me)? {
                Standing::Open => {}
                Standing::Archived => return Err(ChangeError::Closed),
                Standing::Erased => return Err(ChangeError::NotThere("会話")),
            }
            if choice != SwitchChoice::Stay {
                let found = found.ok_or(ChangeError::NotThere("会話"))?;
                let sql = "SELECT 1 FROM turns WHERE thread_id = ?1
                           AND (state = 'sent' OR prep_id IS NOT NULL)";
                if tx.conn().prepare(sql)?.exists([&me])? {
                    return Err(ChangeError::Busy);
                }
                let sql = "SELECT ifnull(provider, '') FROM threads WHERE id = ?1";
                let from: String = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
                if from != found.view.from
                    || last(tx.conn(), &me)? != found.last
                    || check != found.view.check
                {
                    return Err(ChangeError::Stale);
                }
                if found.view.thread_denied {
                    return Err(ChangeError::Denied);
                }
                if choice == SwitchChoice::Go && !found.view.blocked.is_empty() {
                    return Err(ChangeError::Unsendable);
                }
                let to = &found.view.to;
                // 会話だけのモデルと努力度は、ほかのプロバイダでは意味が違うので、消す
                let sql = "UPDATE threads SET left_out = ?3, rev = rev + 1,
                               model = iif(provider IS ?2, model, NULL),
                               effort = iif(provider IS ?2, effort, NULL),
                               provider = ?2
                           WHERE id = ?1";
                let left_out = ranges_text(&found.leave_out);
                tx.conn().execute(sql, params![me, to, left_out])?;
                if !found.allow.is_empty() {
                    let actor = user_actor(tx.conn())?.unwrap_or_else(|| operation.caller.into());
                    let sql = "INSERT INTO clearances
                                   (id, thread_id, provider, turns, denials, actor, at)
                               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
                    let (new, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
                    let turns = ranges_text(&found.allow);
                    let row = params![new, me, to, turns, found.denials, actor, at];
                    tx.conn().execute(sql, row)?;
                }
                if from != *to || !found.allow.is_empty() {
                    freeze::try_again(tx, &Resized::Thread(&me))?;
                }
                if from != *to {
                    let resume =
                        |_: &mut Fresh<'_, '_>| Ask::Op(who, Op::Resume { switched: true });
                    match port::run(tx, resume, &With::default()) {
                        // 中断したTurnがないか、ほかに止める理由がある
                        Ok(_) | Err(TurnError::Refused(..)) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            let sql = "SELECT rev FROM threads WHERE id = ?1";
            let rev: i64 = tx
                .conn()
                .query_row(sql, [&me], |row| row.get(0))
                .map_err(StoreError::from)?;
            Ok(vec![item("thread", &me, Some(rev), false)])
        })
    }
}
