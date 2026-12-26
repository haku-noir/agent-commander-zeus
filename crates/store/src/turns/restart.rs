//! 実行係の始まりと終わり。起動し直しの後始末（T10）は、ここだけで行う。

use std::collections::BTreeMap;

use acz_rules::{Hold, Op, RestartKind, ThreadId, TurnNo};
use rusqlite::params;

use super::names::{id, number};
use super::read::{self, Depth};
use super::with::{self, Notice};
use super::{Ask, Mismatch, Standing, TurnError, Want, With, freeze, save, step, time, value_file};
use crate::Ulid;
use crate::db::{WriteTx, Writer};

/// 続けて落ちたとみなす間（ミリ秒）
const TWICE_WITHIN: i64 = 10 * 60 * 1000;

/// 起動し直した結果
#[derive(Debug, PartialEq, Eq)]
pub struct Started {
    /// 続けて落ちていれば `CrashedTwice`。どのThreadも、利用者が確かめるまで止まっている
    pub kind: RestartKind,
    /// 食い違って止めたThread
    pub broken: Vec<(ThreadId, Mismatch)>,
}

impl Writer {
    /// 実行係を始める。前に落ちていれば、その回数を数え、全部のThreadの後始末（T10）を一つの確定で行う。
    /// 途中で落ちても、もう一度行える。
    ///
    /// 先に、残ったプロセスを止める（[`Writer::processes`]）。止められなかったSessionを `remaining` に
    /// 渡すと、そのThreadは「起動できない」で止まる。
    ///
    /// ここでだけ、全部を読んで確かめる。食い違ったThreadは「起動できない」で止めて利用者に知らせ、返す。
    /// ほかのThreadは続けられる。同じ食い違いで止めるのは一度だけなので、利用者が確かめて外せば、次に
    /// 起動し直しても止めない。判断に要る所が食い違ったものは、外しても、操作のたびに誤りになる。
    pub fn start_run(&mut self, remaining: &[Ulid]) -> Result<Started, TurnError> {
        let started = self.change(|tx| {
            let kind = count_crash(tx)?;
            // 前の応答が開いたものを残す。残すまで、次は始まらない（ACZ-40）
            value_file::take_in_all(tx)?;
            let broken = restart(tx, kind, None, remaining)?;
            // 控えから戻したときは、凍結の印だけが付き直していることがある
            freeze::fit_holds(tx)?;
            Ok::<_, TurnError>(Started { kind, broken })
        })?;
        self.clear_read_values()?;
        Ok(started)
    }

    /// 落ちずに終える。この後に始めても、落ちたとは数えない
    pub fn end_run(&mut self) -> Result<(), TurnError> {
        self.change(|tx| {
            let at = tx.now();
            tx.conn().execute(
                "UPDATE meta SET run_ended_at = ?1, crashed_at = NULL WHERE run_started_at IS NOT NULL",
                [at],
            )?;
            Ok(())
        })
    }

    /// 一つのThreadだけの後始末。そのThreadを受け持つ所が続けられなくなり、プロセスも止めた後に呼ぶ。
    /// 食い違っていれば、`start_run` と同じに止めて返す
    pub fn restart_thread(&mut self, who: ThreadId) -> Result<Option<Mismatch>, TurnError> {
        self.change(|tx| {
            value_file::take_in(tx, who, true)?;
            let broken = restart(tx, RestartKind::Normal, Some(who), &[])?;
            Ok(broken.into_iter().map(|(_, found)| found).next())
        })
    }

    /// 起動の種類を試験が決める
    #[cfg(test)]
    pub(crate) fn restart(
        &mut self,
        kind: RestartKind,
    ) -> Result<Vec<(ThreadId, Mismatch)>, TurnError> {
        self.change(|tx| restart(tx, kind, None, &[]))
    }
}

/// 前の始まりに終わりがなければ、落ちている。落ちた時刻は分からないので、始め直した時刻の間で数える
fn count_crash(tx: &mut WriteTx<'_>) -> Result<RestartKind, TurnError> {
    let at = tx.now();
    let now = time::read(&at)?;
    let sql = "SELECT run_started_at IS NOT NULL AND run_ended_at IS NULL, crashed_at FROM meta";
    let (crashed, before): (bool, Option<String>) = tx
        .conn()
        .query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let before = before.map(|at| time::read(&at)).transpose()?;
    let again = before.is_some_and(|before| now.0.saturating_sub(before.0) <= TWICE_WITHIN);
    tx.conn().execute(
        "UPDATE meta SET run_started_at = ?1, run_ended_at = NULL, crashed_at = iif(?2, ?1, NULL)",
        params![at, crashed],
    )?;
    Ok(match crashed && again {
        true => RestartKind::CrashedTwice,
        false => RestartKind::Normal,
    })
}

/// `only` があれば、そのThreadだけ
fn restart(
    tx: &mut WriteTx<'_>,
    kind: RestartKind,
    only: Option<ThreadId>,
    remaining: &[Ulid],
) -> Result<Vec<(ThreadId, Mismatch)>, TurnError> {
    let mut sent = read::sent(tx.conn())?;
    sent.retain(|(who, _)| only.is_none_or(|only| only == *who));
    let threads = match only {
        Some(who) => vec![who],
        None => read::threads(tx.conn())?,
    };
    let mut broken: BTreeMap<_, _> = match only {
        None => read::check(tx.conn(), &threads)?,
        Some(who) => match read::thread(tx.conn(), who, &Want::default(), Depth::Whole) {
            Err(TurnError::Mismatch(found)) => [(who, found)].into_iter().collect(),
            found => found.map(|_| BTreeMap::new())?,
        },
    };
    for who in threads {
        // 消した会話には、始めるものも、止めるものもない
        if with::standing(tx.conn(), &id(who.0))? == Standing::Erased {
            continue;
        }
        let ask = Ask::Op(who, Op::Restart(kind));
        // 途中まで書いてから食い違いが分かったときも、そのThreadの分だけを戻す
        tx.conn().execute_batch("SAVEPOINT one_thread")?;
        match step(tx, ask, &With::default()) {
            Ok(_) => {}
            Err(TurnError::Mismatch(found)) => {
                tx.conn().execute_batch("ROLLBACK TO one_thread")?;
                broken.entry(who).or_insert(found);
            }
            Err(error) => return Err(error),
        }
        tx.conn().execute_batch("RELEASE one_thread")?;
    }
    for (who, turn) in sent {
        if let Some(state) = read::ended_state(tx.conn(), who, turn)? {
            with::notify(tx, &Notice::turn_ended(who, TurnNo(turn), &state))?;
        }
    }
    for (who, found) in &broken {
        if with::notify(tx, &with::mismatch(*who, found))? {
            save::stop(tx, *who, Hold::CannotStart)?;
        }
    }
    forget_processes(tx, only, remaining)?;
    Ok(broken.into_iter().collect())
}

/// プロセスが待っていた許可を取り下げ、番号を空ける。完了したTurnにも、裏の処理の許可が残っている
fn forget_processes(
    tx: &mut WriteTx<'_>,
    only: Option<ThreadId>,
    remaining: &[Ulid],
) -> Result<(), TurnError> {
    let at = tx.now();
    let only = only.map(|who| id(who.0));
    let remaining: Vec<_> = remaining.iter().map(ToString::to_string).collect();
    let remaining = serde_json::json!(remaining).to_string();
    let conn = tx.conn();
    conn.execute(
        "UPDATE approvals SET state = 'withdrawn', decided_at = ?1
         WHERE state = 'waiting' AND kind IN ('run', 'tool', 'external')
         AND thread_id = ifnull(?2, thread_id)",
        params![at, only],
    )?;
    conn.execute(
        "UPDATE approvals SET handed = 'unknown'
         WHERE state IN ('allowed', 'denied') AND handed IS NULL
         AND kind IN ('run', 'tool', 'external') AND thread_id = ifnull(?1, thread_id)",
        [&only],
    )?;
    conn.execute(
        "UPDATE sessions SET pid = NULL, pid_started = NULL
         WHERE pid IS NOT NULL AND thread_id = ifnull(?1, thread_id)
         AND id NOT IN (SELECT value FROM json_each(?2))",
        params![only, remaining],
    )?;
    let left: Vec<(String, String, i64, i64)> = {
        let mut left = conn.prepare(
            "SELECT id, thread_id, pid, pid_started FROM sessions
             WHERE pid IS NOT NULL AND thread_id = ifnull(?1, thread_id)",
        )?;
        let left = left.query_map([&only], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        left.collect::<Result<_, _>>()?
    };
    for (session, who, pid, started) in left {
        let who = ThreadId(number(&who)?);
        with::notify(tx, &with::process_remains(who, &session, pid, started))?;
        save::stop(tx, who, Hold::CannotStart)?;
    }
    Ok(())
}
