//! まとめての許し（docs/DETAIL.md 10章、ACZ-41）。作る、延ばす、取り消すのは、利用者だけ。
//!
//! 効いているかは、送ると保存する確定の中で、その時の設定と時刻で見る。

use std::time::Duration;

use acz_rules::{ThreadId, Time};
use rusqlite::{Connection, OptionalExtension, params};

use super::names::id;
use super::places::item;
use super::{ChangeError, TurnError, time};
use crate::db::{WriteTx, Writer};
use crate::{Applied, Operation, StoreError, Ulid};

/// 利用者が選んだ、許しの範囲
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Together {
    /// 8時間まで
    pub length: Duration,
    /// どの会話からのpushにも効く。偽なら、そのpushの会話だけ
    pub every_thread: bool,
}

const LONGEST: Duration = Duration::from_secs(8 * 3600);

impl Together {
    pub(super) fn fits(&self) -> bool {
        (Duration::from_secs(1)..=LONGEST).contains(&self.length)
    }
}

/// 許す場所。`branch` は、`refs/heads/main` のように、名前の全体
pub(super) struct Place<'a> {
    pub repository: &'a str,
    pub remote: &'a str,
    pub branch: &'a str,
}

/// `at` に効いている許し
pub(super) fn in_effect(
    conn: &Connection,
    place: &Place<'_>,
    who: ThreadId,
    at: &str,
) -> Result<Option<String>, TurnError> {
    let sql = "SELECT id FROM push_grants WHERE (repository_id, remote, branch) = (?1, ?2, ?3)
               AND (thread_id IS NULL OR thread_id = ?4) AND revoked_at IS NULL
               AND granted_at <= ?5 AND ?5 < expires_at ORDER BY expires_at DESC, id LIMIT 1";
    let place = params![place.repository, place.remote, place.branch, id(who.0), at];
    Ok(conn.query_row(sql, place, |row| row.get(0)).optional()?)
}

/// 新しい許しを作る。同じ場所の、これに含まれる許しは終わらせる
pub(super) fn grant(
    tx: &mut WriteTx<'_>,
    place: &Place<'_>,
    who: Option<&str>,
    (length, at): (Duration, &str),
) -> Result<Ulid, TurnError> {
    let made = tx.new_id().map_err(StoreError::from)?;
    let length = i64::try_from(length.as_millis()).unwrap_or(i64::MAX);
    let until = time::write(Time(time::read(at)?.0.saturating_add(length)))?;
    tx.conn().execute(
        "UPDATE push_grants SET revoked_at = ?5 WHERE (repository_id, remote, branch) = (?1, ?2, ?3)
         AND (?4 IS NULL OR thread_id = ?4) AND revoked_at IS NULL AND expires_at > ?5",
        params![place.repository, place.remote, place.branch, who, at],
    )?;
    tx.conn().execute(
        "INSERT INTO push_grants (id, repository_id, remote, branch, thread_id, granted_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![made.to_string(), place.repository, place.remote, place.branch, who, at, until],
    )?;
    Ok(made)
}

impl Writer {
    /// 利用者が、時間を選び直すか、どの会話にも広げる。今からの新しい許しに替える。
    ///
    /// もう効いていないか、今の設定ではまとめて許せなければ、何も変えずに [`ChangeError::NotInEffect`]
    pub fn renew_push_grant(
        &mut self,
        operation: &Operation<'_>,
        old: Ulid,
        how: Together,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let at = tx.now();
            let sql = "SELECT g.repository_id, g.remote, g.branch, g.thread_id
                       FROM push_grants AS g JOIN repositories AS r ON r.id = g.repository_id
                       WHERE g.id = ?1 AND g.revoked_at IS NULL AND ?2 < g.expires_at
                       AND r.audience = 'private' AND r.frozen_at IS NULL
                       AND ifnull(r.push_policy, '') <> 'deny'";
            let found = tx
                .conn()
                .query_row(sql, params![old.to_string(), at], |row| {
                    let text = |at: usize| row.get::<_, String>(at);
                    Ok((
                        text(0)?,
                        text(1)?,
                        text(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                });
            let found = found.optional()?.filter(|_| how.fits());
            let Some((repository, remote, branch, who)) = found else {
                return Err(ChangeError::NotInEffect);
            };
            let place = Place {
                repository: &repository,
                remote: &remote,
                branch: &branch,
            };
            let who = who.filter(|_| !how.every_thread);
            let made = grant(tx, &place, who.as_deref(), (how.length, &at))?;
            Ok(vec![item("push_grant", &made.to_string(), None, true)])
        })
    }

    /// 利用者が取り消した。もう効いていなければ偽。送り始めたものは、止まらない
    pub fn revoke_push_grant(&mut self, grant: Ulid) -> Result<bool, TurnError> {
        self.change(|tx| {
            let at = tx.now();
            let changed = tx.conn().execute(
                "UPDATE push_grants SET revoked_at = ?2
                 WHERE id = ?1 AND revoked_at IS NULL AND ?2 < expires_at",
                params![grant.to_string(), at],
            )?;
            Ok(changed == 1)
        })
    }
}
