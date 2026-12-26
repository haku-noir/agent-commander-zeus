//! Sessionを読む口。書くのは [`Writer::start_session`] と [`Writer::change_session`]、
//! Turnの変更と一度に書くときは [`With::sessions`](super::With::sessions)。

use acz_rules::ThreadId;
use rusqlite::{Row, params};

use super::TurnError;
use super::names::{id, number};
use crate::Ulid;
use crate::db::Writer;

/// 終わっていないSession
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: Ulid,
    pub thread: ThreadId,
    pub provider: String,
    /// プロバイダ側のID。最初の入力を送るまで、分からないことがある。なければ、再開できない
    pub name: Option<String>,
    pub workspace: Ulid,
    /// 指示欄に入れた版：Profile、全体の指示、Workspaceの指示
    pub profile: Option<(Ulid, i64)>,
    pub shared: Option<i64>,
    pub local: Option<(Ulid, i64)>,
    /// 動いているプロセスの番号と、OSの返す開始時刻
    pub process: Option<(u32, i64)>,
    pub needs_context: bool,
}

impl Writer {
    /// プロセスの番号が残っているSession。始める前に、番号と開始時刻の両方が合うものだけを止める
    pub fn processes(&self) -> Result<Vec<Session>, TurnError> {
        self.sessions("pid IS NOT NULL", params![])
    }

    /// 続けられる、いちばん新しいSession
    pub fn session(&self, who: ThreadId, provider: &str) -> Result<Option<Session>, TurnError> {
        let mine = "thread_id = ?1 AND provider = ?2";
        let mut found = self.sessions(mine, params![id(who.0), provider])?;
        Ok(found.pop())
    }

    /// 終わっていないSession。プロバイダごとに、いちばん新しいもの
    pub fn open_sessions(&self, who: ThreadId) -> Result<Vec<Session>, TurnError> {
        let all = self.sessions("thread_id = ?1", params![id(who.0)])?;
        let newest = |one: &&Session| {
            let mut same = all.iter().filter(|other| other.provider == one.provider);
            same.all(|other| other.id <= one.id)
        };
        Ok(all.iter().filter(newest).cloned().collect())
    }

    fn sessions(
        &self,
        wanted: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Session>, TurnError> {
        let sql = format!(
            "SELECT id, thread_id, provider, provider_session_id, workspace_id, profile_id,
                    profile_version, shared_version, workspace_version, pid, pid_started,
                    needs_context, instructed_from
             FROM sessions WHERE ended_at IS NULL AND {wanted} ORDER BY id"
        );
        let mut read = self.conn.prepare_cached(&sql)?;
        let mut rows = read.query(params)?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            found.push(session(row)?);
        }
        Ok(found)
    }
}

fn session(row: &Row<'_>) -> Result<Session, TurnError> {
    let ulid = |text: String| Ok::<_, TurnError>(Ulid::from_number(number(&text)?));
    let profile: Option<String> = row.get(5)?;
    let version: Option<i64> = row.get(6)?;
    let pid: Option<u32> = row.get(9)?;
    let local: Option<String> = row.get(12)?;
    Ok(Session {
        id: ulid(row.get(0)?)?,
        thread: ThreadId(number(&row.get::<_, String>(1)?)?),
        provider: row.get(2)?,
        name: row.get(3)?,
        workspace: ulid(row.get(4)?)?,
        profile: profile.map(ulid).transpose()?.zip(version),
        shared: row.get(7)?,
        local: local.map(ulid).transpose()?.zip(row.get(8)?),
        process: pid.zip(row.get(10)?),
        needs_context: row.get(11)?,
    })
}
