//! アプリの SQLite 保存層。イベントの追記と、その場で引ける投影を同じ DB に持つ。
//!
//! 複数の行にまたがる変更は 1 つのトランザクションで行う。DB ファイルは WAL で開き、
//! 複数の接続から同時に使える。

mod instructions;
mod lifecycle;
mod notifications;
mod resumes;
pub use resumes::{PassiveQuota, Resume, ResumePolicy, ResumeResult};
mod schema;
mod summaries;
mod templates;
pub use instructions::SavedInstruction;
pub use summaries::ThreadSummary;

use std::path::Path;
use std::time::Duration;

use acz_core_domain::{
    AgentRun, AgentRunStatus, ApprovalItem, ApprovalKind, ApprovalState, NewAgentRun,
    NewApprovalItem, NewProject, NewThread, NewThreadEvent, NewUsageRecord, Project, ProviderKind,
    Thread, ThreadEvent, ThreadRole, ThreadStatus, UsageRecord, UsageStatus, UsageTotals,
    event_kind, now_ms,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("保管済みのスレッドです")]
    ThreadArchived,
    #[error("テンプレートの指定が正しくありません")]
    InvalidTemplate,
    #[error("SQLite エラー: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{entity} が見つかりません: {id}")]
    NotFound { entity: &'static str, id: String },
    #[error("保存されている値を読めません: {0}")]
    Corrupt(String),
    #[error("DB の版 {found} はこのプログラムの版 {supported} より新しいため開けません")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error(transparent)]
    Approval(#[from] ApprovalConflict),
}

/// 承認・問いへの回答が確定できなかった理由。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApprovalConflict {
    #[error("すでに確定しています（状態: {state}、確定者: {resolved_by:?}）")]
    AlreadyResolved {
        state: ApprovalState,
        resolved_by: Option<String>,
    },
    #[error("版が合いません（指定: {expected}、現在: {current}）")]
    VersionMismatch { expected: i64, current: i64 },
}

pub type StoreResult<T> = Result<T, StoreError>;

pub struct Store {
    conn: Connection,
}

fn read_count<T: TryFrom<i64>>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    let value: i64 = row.get(column)?;
    T::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn parse_enum<T>(text: String, parse: fn(&str) -> Option<T>, column: &str) -> StoreResult<T> {
    parse(&text).ok_or_else(|| StoreError::Corrupt(format!("{column} = {text}")))
}

fn parse_json(text: String, column: &str) -> StoreResult<Value> {
    serde_json::from_str(&text).map_err(|e| StoreError::Corrupt(format!("{column}: {e}")))
}

impl Store {
    /// DB ファイルを開く。無ければ作り、スキーマを最新にする。
    pub fn open(path: &Path) -> StoreResult<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> StoreResult<Self> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let supported = schema::MIGRATIONS.len() as i64;
        if found > supported {
            return Err(StoreError::SchemaTooNew { found, supported });
        }
        for (index, sql) in schema::MIGRATIONS.iter().enumerate().skip(found as usize) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as i64 + 1)?;
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    fn write_tx(&mut self) -> StoreResult<Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    // ---- projects ----

    pub fn ensure_project(&mut self, new: NewProject) -> StoreResult<Project> {
        let tx = self.write_tx()?;
        let project = Self::ensure_project_tx(&tx, new)?;
        tx.commit()?;
        Ok(project)
    }

    fn ensure_project_tx(tx: &Transaction<'_>, new: NewProject) -> StoreResult<Project> {
        let key = acz_os_platform::workspace_path_key(&new.root_path);
        let id = tx
            .query_row(
                "SELECT project_id FROM projects WHERE root_key=?",
                [key],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let id = if let Some(id) = id {
            tx.execute(
                "UPDATE projects SET archived_at=NULL
                 WHERE project_id=? AND archived_at IS NOT NULL",
                [&id],
            )?;
            id
        } else {
            Self::insert_project(tx, new)?
        };
        Self::project_by_id(tx, &id)
    }

    pub fn create_project(&mut self, new: NewProject) -> StoreResult<Project> {
        let id = Self::insert_project(&self.conn, new)?;
        self.get_project(&id)
    }

    fn insert_project(conn: &Connection, new: NewProject) -> StoreResult<String> {
        let project_id = new_id();
        let now = now_ms();
        conn.execute(
            "INSERT INTO projects (project_id, name, root_path, config_json,
                                   created_at, updated_at, root_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
            params![
                project_id,
                new.name,
                new.root_path,
                new.config_json.to_string(),
                now,
                acz_os_platform::workspace_path_key(&new.root_path)
            ],
        )?;
        Ok(project_id)
    }

    pub fn get_project(&self, project_id: &str) -> StoreResult<Project> {
        Self::project_by_id(&self.conn, project_id)
    }

    fn project_by_id(conn: &Connection, project_id: &str) -> StoreResult<Project> {
        conn.query_row(
            &format!("{PROJECT_SELECT} WHERE project_id = ?1"),
            [project_id],
            project_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: project_id.to_string(),
        })?
    }

    pub fn list_projects(&self) -> StoreResult<Vec<Project>> {
        let mut stmt = self.conn.prepare(&format!(
            "{PROJECT_SELECT} WHERE archived_at IS NULL ORDER BY created_at, project_id"
        ))?;
        let rows = stmt.query_map([], project_row)?;
        rows.map(|row| row?).collect()
    }

    /// プロジェクトの設定を差し替える。
    pub fn set_project_config(&mut self, project_id: &str, config_json: &Value) -> StoreResult<()> {
        let changed = self.conn.execute(
            "UPDATE projects SET config_json = ?2, updated_at = ?3 WHERE project_id = ?1",
            params![project_id, config_json.to_string(), now_ms()],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            });
        }
        Ok(())
    }

    // ---- threads ----

    pub fn create_thread(&mut self, new: NewThread) -> StoreResult<Thread> {
        let thread_id = new_id();
        Self::insert_thread(&self.conn, &thread_id, new)
    }

    fn insert_thread(conn: &Connection, thread_id: &str, new: NewThread) -> StoreResult<Thread> {
        let now = now_ms();
        conn.execute(
            "INSERT INTO threads (thread_id, project_id, parent_thread_id, role, title, cwd,
                                  status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                thread_id,
                new.project_id,
                new.parent_thread_id,
                new.role.as_str(),
                new.title,
                new.cwd,
                ThreadStatus::Active.as_str(),
                now
            ],
        )?;
        Self::read_thread(conn, thread_id)
    }

    pub fn get_thread(&self, thread_id: &str) -> StoreResult<Thread> {
        Self::read_thread(&self.conn, thread_id)
    }

    fn read_thread(conn: &Connection, thread_id: &str) -> StoreResult<Thread> {
        conn.query_row(
            &format!("{THREAD_SELECT} WHERE t.deleted_at IS NULL AND t.thread_id = ?1"),
            [thread_id],
            thread_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound {
            entity: "thread",
            id: thread_id.to_string(),
        })?
    }

    /// スレッドの題を変える。
    ///
    /// `only_if` を指定すると、いまの題がそれと同じときだけ変える。変えなかったら `None`。
    pub fn rename_thread(
        &mut self,
        thread_id: &str,
        title: &str,
        only_if: Option<&str>,
    ) -> StoreResult<Option<Thread>> {
        let changed = self.conn.execute(
            "UPDATE threads SET title = ?2, updated_at = ?3
             WHERE deleted_at IS NULL AND thread_id = ?1 AND (?4 IS NULL OR title = ?4)",
            params![thread_id, title, now_ms(), only_if],
        )?;
        // 無いスレッドは、ここで `NotFound` になる。
        let thread = self.get_thread(thread_id)?;
        Ok((changed > 0).then_some(thread))
    }

    pub fn list_threads(&self) -> StoreResult<Vec<Thread>> {
        let mut stmt = self.conn.prepare(&format!(
            "{THREAD_SELECT} WHERE t.deleted_at IS NULL ORDER BY t.created_at, t.thread_id"
        ))?;
        let rows = stmt.query_map([], thread_row)?;
        rows.map(|row| row?).collect()
    }

    // ---- agent_runs ----

    /// プロバイダの実行を始める。
    pub fn start_agent_run(&mut self, new: NewAgentRun) -> StoreResult<AgentRun> {
        let run_id = new_id();
        let now = now_ms();
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO agent_runs (run_id, thread_id, provider_kind, provider_id, model,
                                     native_session_id, handoff_from_run_id, status, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                run_id,
                new.thread_id,
                new.provider_kind.as_str(),
                new.provider_id,
                new.model,
                new.native_session_id,
                new.handoff_from_run_id,
                AgentRunStatus::Running.as_str(),
                now
            ],
        )?;
        tx.commit()?;
        self.get_agent_run(&run_id)
    }

    /// 実行の状態を変える。`stopped` と `failed` では終了時刻も入れる。
    pub fn set_agent_run_status(
        &mut self,
        run_id: &str,
        status: AgentRunStatus,
    ) -> StoreResult<()> {
        let ended = matches!(status, AgentRunStatus::Stopped | AgentRunStatus::Failed);
        let changed = self.conn.execute(
            "UPDATE agent_runs SET status = ?2,
                    ended_at = CASE WHEN ?3 THEN COALESCE(ended_at, ?4) ELSE ended_at END
             WHERE run_id = ?1",
            params![run_id, status.as_str(), ended, now_ms()],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound {
                entity: "agent_run",
                id: run_id.to_string(),
            });
        }
        Ok(())
    }

    /// プロバイダ側のセッション ID を記録する。モデルが分かっていれば、それも記録する。
    pub fn set_agent_run_session(
        &mut self,
        run_id: &str,
        native_session_id: &str,
        model: Option<&str>,
    ) -> StoreResult<()> {
        self.conn.execute(
            "UPDATE agent_runs SET native_session_id = ?2, model = COALESCE(?3, model)
             WHERE run_id = ?1",
            params![run_id, native_session_id, model],
        )?;
        Ok(())
    }

    /// スレッドの、いちばん新しいプロバイダの実行。
    pub fn latest_agent_run(&self, thread_id: &str) -> StoreResult<Option<AgentRun>> {
        self.conn
            .query_row(
                "SELECT run_id, thread_id, provider_kind, provider_id, model,
                        native_session_id, handoff_from_run_id, status, started_at, ended_at
                 FROM agent_runs WHERE thread_id = ?1 ORDER BY rowid DESC LIMIT 1",
                [thread_id],
                agent_run_row,
            )
            .optional()?
            .transpose()
    }

    /// スレッドの、指定したプロバイダのいちばん新しい実行。
    pub fn latest_run_of_provider(
        &self,
        thread_id: &str,
        provider_id: &str,
    ) -> StoreResult<Option<AgentRun>> {
        self.conn
            .query_row(
                "SELECT run_id, thread_id, provider_kind, provider_id, model,
                        native_session_id, handoff_from_run_id, status, started_at, ended_at
                 FROM agent_runs WHERE thread_id = ?1 AND provider_id = ?2
                 ORDER BY rowid DESC LIMIT 1",
                [thread_id, provider_id],
                agent_run_row,
            )
            .optional()?
            .transpose()
    }

    pub fn get_agent_run(&self, run_id: &str) -> StoreResult<AgentRun> {
        self.conn
            .query_row(
                "SELECT run_id, thread_id, provider_kind, provider_id, model,
                        native_session_id, handoff_from_run_id, status, started_at, ended_at
                 FROM agent_runs WHERE run_id = ?1",
                [run_id],
                agent_run_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent_run",
                id: run_id.to_string(),
            })?
    }

    // ---- thread_events ----

    /// イベントを 1 件追記し、採番された `seq` を付けて返す。
    pub fn append_event(&mut self, new: NewThreadEvent) -> StoreResult<ThreadEvent> {
        Ok(self.append_events([new])?.remove(0))
    }

    /// 同時に確定する発言を一つのトランザクションで順に記録する。
    pub fn append_events(
        &mut self,
        rows: impl IntoIterator<Item = NewThreadEvent>,
    ) -> StoreResult<Vec<ThreadEvent>> {
        let mut events = Vec::new();
        let now = now_ms();
        let tx = self.write_tx()?;
        for new in rows {
            Self::read_thread(&tx, &new.thread_id)?;
            let seq = insert_event(
                &tx,
                &new.thread_id,
                new.run_id.as_deref(),
                &new.kind,
                &new.payload_json,
                now,
            )?;
            events.push(ThreadEvent {
                seq,
                thread_id: new.thread_id,
                run_id: new.run_id,
                kind: new.kind,
                payload_json: new.payload_json,
                created_at: now,
            });
        }
        tx.commit()?;
        Ok(events)
    }

    /// スレッドのイベントを `seq` の範囲（両端を含む）で、古い順に返す。
    pub fn read_events(
        &self,
        thread_id: &str,
        from_seq: i64,
        to_seq: i64,
        limit: i64,
    ) -> StoreResult<Vec<ThreadEvent>> {
        self.get_thread(thread_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT seq, thread_id, run_id, kind, payload_json, created_at
             FROM thread_events
             WHERE thread_id = ?1 AND seq >= ?2 AND seq <= ?3
             ORDER BY seq LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![thread_id, from_seq, to_seq, limit], event_row)?;
        rows.map(|row| row?).collect()
    }

    /// スレッドの `after_seq` より後のイベントを、古い順に返す。
    pub fn read_events_after(
        &self,
        thread_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> StoreResult<Vec<ThreadEvent>> {
        self.read_events(thread_id, after_seq.saturating_add(1), i64::MAX, limit)
    }

    /// 末尾から指定件数を古い順に返す。真ならさらに古い記録がある。
    pub fn read_latest_events(
        &self,
        thread_id: &str,
        limit: i64,
    ) -> StoreResult<(Vec<ThreadEvent>, bool)> {
        self.event_page(thread_id, None, limit)
    }

    /// 境界を含めずに遡る。seq はスレッド間で飛ぶので、余分な一件で残りを判定する。
    pub fn read_events_before(
        &self,
        thread_id: &str,
        before_seq: i64,
        limit: i64,
    ) -> StoreResult<(Vec<ThreadEvent>, bool)> {
        self.event_page(thread_id, Some(before_seq), limit)
    }

    fn event_page(
        &self,
        thread_id: &str,
        before: Option<i64>,
        limit: i64,
    ) -> StoreResult<(Vec<ThreadEvent>, bool)> {
        self.get_thread(thread_id)?;
        let limit = limit.max(0);
        let Some(end) = before.map_or(Some(i64::MAX), |seq| seq.checked_sub(1)) else {
            return Ok((Vec::new(), false));
        };
        let mut stmt = self.conn.prepare(
            "SELECT seq, thread_id, run_id, kind, payload_json, created_at
             FROM thread_events WHERE thread_id = ?1 AND seq <= ?2 ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![thread_id, end, limit.saturating_add(1)], event_row)?;
        let mut events: Vec<ThreadEvent> = rows.map(|row| row?).collect::<StoreResult<_>>()?;
        let more = events.len() as i64 > limit;
        if more {
            events.pop();
        }
        events.reverse();
        Ok((events, more))
    }

    /// スレッドの直近のイベントを、古い順に返す。
    pub fn read_recent_events(&self, thread_id: &str, limit: i64) -> StoreResult<Vec<ThreadEvent>> {
        self.get_thread(thread_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT seq, thread_id, run_id, kind, payload_json, created_at
             FROM thread_events WHERE thread_id = ?1 ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![thread_id, limit], event_row)?;
        let mut events: Vec<ThreadEvent> = rows.map(|row| row?).collect::<StoreResult<_>>()?;
        events.reverse();
        Ok(events)
    }

    /// スレッドの最初と最後のイベントの番号。イベントが無ければ `None`。
    pub fn event_seq_range(&self, thread_id: &str) -> StoreResult<Option<(i64, i64)>> {
        self.get_thread(thread_id)?;
        let range: (Option<i64>, Option<i64>) = self.conn.query_row(
            "SELECT MIN(seq), MAX(seq) FROM thread_events WHERE thread_id = ?1",
            [thread_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(range.0.zip(range.1))
    }

    /// スレッドの、指定した種類のイベントのうち最も新しいもの。
    pub fn latest_event_of_kind(
        &self,
        thread_id: &str,
        kinds: &[&str],
    ) -> StoreResult<Option<ThreadEvent>> {
        self.latest_event_of_kind_upto(thread_id, kinds, i64::MAX)
    }

    /// スレッドの、指定した種類のイベントのうち、`max_seq` 以前で最も新しいもの。
    /// どれだけ前のイベントでも見つける。
    pub fn latest_event_of_kind_upto(
        &self,
        thread_id: &str,
        kinds: &[&str],
        max_seq: i64,
    ) -> StoreResult<Option<ThreadEvent>> {
        self.get_thread(thread_id)?;
        if kinds.is_empty() {
            return Ok(None);
        }
        let marks = vec!["?"; kinds.len()].join(", ");
        let sql = format!(
            "SELECT seq, thread_id, run_id, kind, payload_json, created_at
             FROM thread_events
             WHERE thread_id = ? AND seq <= ? AND kind IN ({marks})
             ORDER BY seq DESC LIMIT 1"
        );
        let mut values: Vec<rusqlite::types::Value> =
            vec![thread_id.to_string().into(), max_seq.into()];
        values.extend(kinds.iter().map(|kind| kind.to_string().into()));
        self.conn
            .query_row(&sql, rusqlite::params_from_iter(values), event_row)
            .optional()?
            .transpose()
    }

    /// スレッドの、指定した種類のイベントを、古い順にすべて返す。
    pub fn events_of_kind(&self, thread_id: &str, kind: &str) -> StoreResult<Vec<ThreadEvent>> {
        self.get_thread(thread_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT seq, thread_id, run_id, kind, payload_json, created_at
             FROM thread_events WHERE thread_id = ?1 AND kind = ?2 ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![thread_id, kind], event_row)?;
        rows.map(|row| row?).collect()
    }

    /// スレッドで、指定したプロバイダを最後に選んだときの記録（起動、作成時の選択、切替）。
    pub fn latest_selection_of_provider(
        &self,
        thread_id: &str,
        provider: &str,
    ) -> StoreResult<Option<ThreadEvent>> {
        self.get_thread(thread_id)?;
        self.conn
            .query_row(
                "SELECT seq, thread_id, run_id, kind, payload_json, created_at
                 FROM thread_events
                 WHERE thread_id = ?1 AND kind IN (?2, ?3)
                   AND json_extract(payload_json, '$.provider') = ?4
                 ORDER BY seq DESC LIMIT 1",
                params![
                    thread_id,
                    event_kind::THREAD_SPAWNED,
                    event_kind::PROVIDER_SELECTED,
                    provider
                ],
                event_row,
            )
            .optional()?
            .transpose()
    }

    /// 利用者がフリーのスレッドを統括に変更した記録を、役割と同時に保存する。
    pub fn promote_thread(&mut self, thread_id: &str, actor: &str) -> StoreResult<Option<i64>> {
        let now = now_ms();
        let tx = self.write_tx()?;
        if tx.execute(
            "UPDATE threads SET role = 'coordinator', updated_at = ?2
             WHERE thread_id = ?1 AND role = 'free' AND parent_thread_id IS NULL
               AND status != 'archived'",
            params![thread_id, now],
        )? == 0
        {
            return Ok(None);
        }
        let seq = insert_event(
            &tx,
            thread_id,
            None,
            event_kind::THREAD_PROMOTED,
            &json!({"from": "free", "to": "coordinator", "changed_by": actor}),
            now,
        )?;
        tx.commit()?;
        Ok(Some(seq))
    }

    /// 会話を巻き戻す。
    ///
    /// 取り消した範囲を覚えているプロバイダ側のセッションは、続きから始められないように
    /// セッション ID を消し、同じトランザクションで巻き戻しの記録を追記する。
    /// 記録そのものは消さない（`thread_events` は追記だけ）。
    pub fn rewind_thread(
        &mut self,
        thread_id: &str,
        forget_providers: &[String],
        payload: Value,
        follow_up: Option<(&str, Value)>,
    ) -> StoreResult<ThreadEvent> {
        let now = now_ms();
        let tx = self.write_tx()?;
        for provider in forget_providers {
            tx.execute(
                "UPDATE agent_runs SET native_session_id = NULL
                 WHERE thread_id = ?1 AND provider_id = ?2",
                params![thread_id, provider],
            )?;
        }
        let kind = event_kind::CONVERSATION_REWOUND;
        let seq = insert_event(&tx, thread_id, None, kind, &payload, now)?;
        if let Some((kind, payload)) = &follow_up {
            insert_event(&tx, thread_id, None, kind, payload, now)?;
        }
        tx.commit()?;
        Ok(ThreadEvent {
            seq,
            thread_id: thread_id.to_string(),
            run_id: None,
            kind: kind.to_string(),
            payload_json: payload,
            created_at: now,
        })
    }

    /// スレッドを分岐する。
    ///
    /// 新しいスレッドを作り、分岐元の `at_seq` までの記録のうち、`kinds` の種類で、
    /// `skip`（両端を含まない範囲）に入らないものを写し、`tail` を追記する。
    /// すべてを 1 つのトランザクションで行う。写した記録の時刻は、元のままにする。
    pub fn fork_thread(
        &mut self,
        source_thread_id: &str,
        at_seq: i64,
        new: NewThread,
        kinds: &[&str],
        skip: &[(i64, i64)],
        tail: &[(&str, Value)],
    ) -> StoreResult<Thread> {
        let thread_id = new_id();
        let now = now_ms();
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO threads (thread_id, project_id, parent_thread_id, role, title, cwd,
                                  status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                thread_id,
                new.project_id,
                new.parent_thread_id,
                new.role.as_str(),
                new.title,
                new.cwd,
                ThreadStatus::Active.as_str(),
                now
            ],
        )?;
        if !kinds.is_empty() {
            let marks = vec!["?"; kinds.len()].join(", ");
            let skips: String = skip
                .iter()
                .map(|(after, before)| format!(" AND NOT (seq > {after} AND seq < {before})"))
                .collect();
            let sql = format!(
                "INSERT INTO thread_events (thread_id, run_id, kind, payload_json, created_at)
                 SELECT ?, NULL, kind, payload_json, created_at FROM thread_events
                 WHERE thread_id = ? AND seq <= ? AND kind IN ({marks}){skips}
                 ORDER BY seq"
            );
            let mut values: Vec<rusqlite::types::Value> = vec![
                thread_id.clone().into(),
                source_thread_id.to_string().into(),
                at_seq.into(),
            ];
            values.extend(kinds.iter().map(|kind| kind.to_string().into()));
            tx.execute(&sql, rusqlite::params_from_iter(values))?;
        }
        for (kind, payload) in tail {
            insert_event(&tx, &thread_id, None, kind, payload, now)?;
        }
        tx.commit()?;
        self.get_thread(&thread_id)
    }

    /// 添付の ID から、保存したときの記録を引く。
    pub fn find_attachment(&self, attachment_id: &str) -> StoreResult<Option<ThreadEvent>> {
        self.conn
            .query_row(
                "SELECT seq, thread_id, run_id, kind, payload_json, created_at
                 FROM thread_events
                 WHERE kind = 'attachment_uploaded' AND thread_id IN (SELECT thread_id FROM threads WHERE deleted_at IS NULL)
                   AND json_extract(payload_json, '$.id') = ?1
                 ORDER BY seq LIMIT 1",
                [attachment_id],
                event_row,
            )
            .optional()?
            .transpose()
    }

    // ---- usage_records ----

    /// スレッドの使用量の累計。値が報告された記録だけを足す。
    pub fn usage_totals(&self, thread_id: &str) -> StoreResult<UsageTotals> {
        Ok(self.conn.query_row(
            "SELECT SUM(u.input_tokens), SUM(u.output_tokens), SUM(u.cache_read_tokens),
                    SUM(u.cache_write_tokens), SUM(u.cost_usd)
             FROM usage_records u JOIN agent_runs r ON r.run_id = u.run_id
             WHERE r.thread_id = ?1 AND u.status = 'reported'",
            [thread_id],
            |r| {
                Ok(UsageTotals {
                    input_tokens: r.get(0)?,
                    output_tokens: r.get(1)?,
                    cache_read_tokens: r.get(2)?,
                    cache_write_tokens: r.get(3)?,
                    cost_usd: r.get(4)?,
                })
            },
        )?)
    }

    /// 使用量を 1 件記録する。
    pub fn record_usage(&mut self, new: NewUsageRecord) -> StoreResult<UsageRecord> {
        let tx = self.write_tx()?;
        let exists = tx
            .query_row(
                "SELECT 1 FROM agent_runs WHERE run_id = ?1",
                [&new.run_id],
                |_| Ok(()),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::NotFound {
                entity: "agent_run",
                id: new.run_id,
            });
        }
        let now = now_ms();
        tx.execute(
            "INSERT INTO usage_records (run_id, model, input_tokens, output_tokens,
                                        cache_read_tokens, cache_write_tokens, cost_usd,
                                        status, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new.run_id,
                new.model,
                new.input_tokens,
                new.output_tokens,
                new.cache_read_tokens,
                new.cache_write_tokens,
                new.cost_usd,
                new.status.as_str(),
                now
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(UsageRecord {
            id,
            run_id: new.run_id,
            model: new.model,
            input_tokens: new.input_tokens,
            output_tokens: new.output_tokens,
            cache_read_tokens: new.cache_read_tokens,
            cache_write_tokens: new.cache_write_tokens,
            cost_usd: new.cost_usd,
            status: new.status,
            recorded_at: now,
        })
    }

    // ---- approval_items ----

    pub fn create_approval(&mut self, new: NewApprovalItem) -> StoreResult<ApprovalItem> {
        let item_id = new_id();
        let now = now_ms();
        let tx = self.write_tx()?;
        if Self::read_thread(&tx, &new.thread_id)?.status == ThreadStatus::Archived {
            return Err(StoreError::NotFound {
                entity: "active thread",
                id: new.thread_id,
            });
        }
        tx.execute(
            "INSERT INTO approval_items (item_id, thread_id, run_id, kind, version, state,
                                         payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, 'open', ?5, ?6)",
            params![
                item_id,
                new.thread_id,
                new.run_id,
                new.kind.as_str(),
                new.payload_json.to_string(),
                now
            ],
        )?;
        insert_event(
            &tx,
            &new.thread_id,
            new.run_id.as_deref(),
            event_kind::APPROVAL_OPENED,
            &json!({ "item_id": item_id, "kind": new.kind.as_str() }),
            now,
        )?;
        tx.commit()?;
        self.get_approval(&item_id)
    }

    pub fn get_approval(&self, item_id: &str) -> StoreResult<ApprovalItem> {
        self.conn
            .query_row(
                &format!("{APPROVAL_SELECT} WHERE item_id = ?1"),
                [item_id],
                approval_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound {
                entity: "approval_item",
                id: item_id.to_string(),
            })?
    }

    /// 承認・問いを作成順に返す。`state` を指定するとその状態だけ。
    pub fn list_approvals(&self, state: Option<ApprovalState>) -> StoreResult<Vec<ApprovalItem>> {
        let mut stmt = self.conn.prepare(&format!(
            "{APPROVAL_SELECT} WHERE ?1 IS NULL OR state = ?1 ORDER BY created_at, item_id"
        ))?;
        let rows = stmt.query_map([state.map(ApprovalState::as_str)], approval_row)?;
        rows.map(|row| row?).collect()
    }

    /// スレッドの未回答の項目を、作成順に返す。
    pub fn open_approvals_of(&self, thread_id: &str) -> StoreResult<Vec<ApprovalItem>> {
        let mut stmt = self.conn.prepare(&format!(
            "{APPROVAL_SELECT} WHERE thread_id = ?1 AND state = 'open' ORDER BY created_at, item_id"
        ))?;
        let rows = stmt.query_map([thread_id], approval_row)?;
        rows.map(|row| row?).collect()
    }

    /// 未回答の項目の内容を差し替え、版を 1 上げる。古い版への回答はこの後は通らない。
    pub fn revise_approval(
        &mut self,
        item_id: &str,
        expected_version: i64,
        payload_json: Value,
    ) -> StoreResult<ApprovalItem> {
        let tx = self.write_tx()?;
        let changed = tx.execute(
            "UPDATE approval_items SET payload_json = ?3, version = version + 1
             WHERE item_id = ?1 AND state = 'open' AND version = ?2",
            params![item_id, expected_version, payload_json.to_string()],
        )?;
        if changed == 0 {
            return Err(explain_conflict(&tx, item_id, expected_version)?);
        }
        tx.commit()?;
        self.get_approval(item_id)
    }

    /// 回答を確定する。先に確定した 1 件だけが通る。
    ///
    /// 更新の条件は `state = 'open' AND version = ?` で、同じトランザクションの中で判定と
    /// 書き込みを行う。負けた側には、すでに確定済みか版が違うかを返す。
    pub fn answer_approval(
        &mut self,
        item_id: &str,
        expected_version: i64,
        resolution_json: Value,
        resolved_by: &str,
    ) -> StoreResult<ApprovalItem> {
        self.resolve_approval(
            item_id,
            expected_version,
            ApprovalState::Answered,
            Some(resolution_json),
            resolved_by,
        )
    }

    /// 未回答の項目を取り下げる。回答と同じ先勝ちの規則に従う。
    pub fn cancel_approval(
        &mut self,
        item_id: &str,
        expected_version: i64,
        resolved_by: &str,
    ) -> StoreResult<ApprovalItem> {
        self.resolve_approval(
            item_id,
            expected_version,
            ApprovalState::Cancelled,
            None,
            resolved_by,
        )
    }

    fn resolve_approval(
        &mut self,
        item_id: &str,
        expected_version: i64,
        state: ApprovalState,
        resolution_json: Option<Value>,
        resolved_by: &str,
    ) -> StoreResult<ApprovalItem> {
        let now = now_ms();
        let tx = self.write_tx()?;
        Self::resolve_tx(
            &tx,
            item_id,
            expected_version,
            state,
            resolution_json,
            resolved_by,
            now,
        )?;
        tx.commit()?;
        self.get_approval(item_id)
    }

    fn resolve_tx(
        tx: &Transaction<'_>,
        item_id: &str,
        expected_version: i64,
        state: ApprovalState,
        resolution_json: Option<Value>,
        resolved_by: &str,
        now: i64,
    ) -> StoreResult<()> {
        let changed = tx.execute(
            "UPDATE approval_items
             SET state = ?3, resolution_json = ?4, resolved_by = ?5, resolved_at = ?6
             WHERE item_id = ?1 AND state = 'open' AND version = ?2",
            params![
                item_id,
                expected_version,
                state.as_str(),
                resolution_json.as_ref().map(Value::to_string),
                resolved_by,
                now
            ],
        )?;
        if changed == 0 {
            return Err(explain_conflict(tx, item_id, expected_version)?);
        }
        let (thread_id, run_id): (String, Option<String>) = tx.query_row(
            "SELECT thread_id, run_id FROM approval_items WHERE item_id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        insert_event(
            tx,
            &thread_id,
            run_id.as_deref(),
            event_kind::APPROVAL_RESOLVED,
            &json!({ "item_id": item_id, "state": state.as_str(), "resolved_by": resolved_by }),
            now,
        )?;
        Ok(())
    }

    /// 試験用に、生の接続へ触れる口。不変条件を DB が守ることを確かめるために使う。
    #[doc(hidden)]
    pub fn raw_connection(&self) -> &Connection {
        &self.conn
    }
}

/// 更新が 0 行だった理由を調べて、返すべきエラーにする。
fn explain_conflict(
    tx: &Transaction<'_>,
    item_id: &str,
    expected_version: i64,
) -> StoreResult<StoreError> {
    let current: Option<(String, i64, Option<String>)> = tx
        .query_row(
            "SELECT state, version, resolved_by FROM approval_items WHERE item_id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((state, version, resolved_by)) = current else {
        return Ok(StoreError::NotFound {
            entity: "approval_item",
            id: item_id.to_string(),
        });
    };
    let state = parse_enum(state, ApprovalState::parse, "approval_items.state")?;
    Ok(if state != ApprovalState::Open {
        ApprovalConflict::AlreadyResolved { state, resolved_by }.into()
    } else {
        ApprovalConflict::VersionMismatch {
            expected: expected_version,
            current: version,
        }
        .into()
    })
}

fn insert_event(
    tx: &Transaction<'_>,
    thread_id: &str,
    run_id: Option<&str>,
    kind: &str,
    payload: &Value,
    now: i64,
) -> StoreResult<i64> {
    tx.execute(
        "INSERT INTO thread_events (thread_id, run_id, kind, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![thread_id, run_id, kind, payload.to_string(), now],
    )?;
    Ok(tx.last_insert_rowid())
}

const PROJECT_SELECT: &str = "SELECT project_id, name, root_path, config_json, created_at,
    updated_at FROM projects";

fn project_row(r: &Row<'_>) -> rusqlite::Result<StoreResult<Project>> {
    let config: String = r.get(3)?;
    Ok(
        parse_json(config, "projects.config_json").and_then(|config_json| {
            Ok(Project {
                project_id: r.get(0)?,
                name: r.get(1)?,
                root_path: r.get(2)?,
                config_json,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            })
        }),
    )
}

const THREAD_SELECT: &str = "SELECT t.thread_id, t.project_id, t.parent_thread_id, t.role,
    t.title, t.cwd, t.status, t.created_at, t.updated_at FROM threads t";

fn thread_row(r: &Row<'_>) -> rusqlite::Result<StoreResult<Thread>> {
    let role: String = r.get(3)?;
    let status: String = r.get(6)?;
    let thread_id = r.get(0)?;
    let project_id = r.get(1)?;
    let parent_thread_id = r.get(2)?;
    let title = r.get(4)?;
    let cwd = r.get(5)?;
    let created_at = r.get(7)?;
    let updated_at = r.get(8)?;
    Ok((|| {
        Ok(Thread {
            thread_id,
            project_id,
            parent_thread_id,
            role: parse_enum(role, ThreadRole::parse, "threads.role")?,
            title,
            cwd,
            status: parse_enum(status, ThreadStatus::parse, "threads.status")?,
            created_at,
            updated_at,
        })
    })())
}

fn agent_run_row(r: &Row<'_>) -> rusqlite::Result<StoreResult<AgentRun>> {
    let kind: String = r.get(2)?;
    let status: String = r.get(7)?;
    let run = AgentRun {
        run_id: r.get(0)?,
        thread_id: r.get(1)?,
        provider_kind: ProviderKind::Acp,
        provider_id: r.get(3)?,
        model: r.get(4)?,
        native_session_id: r.get(5)?,
        handoff_from_run_id: r.get(6)?,
        status: AgentRunStatus::Running,
        started_at: r.get(8)?,
        ended_at: r.get(9)?,
    };
    Ok((|| {
        Ok(AgentRun {
            provider_kind: parse_enum(kind, ProviderKind::parse, "agent_runs.provider_kind")?,
            status: parse_enum(status, AgentRunStatus::parse, "agent_runs.status")?,
            ..run
        })
    })())
}

fn event_row(r: &Row<'_>) -> rusqlite::Result<StoreResult<ThreadEvent>> {
    let payload: String = r.get(4)?;
    let event = ThreadEvent {
        seq: r.get(0)?,
        thread_id: r.get(1)?,
        run_id: r.get(2)?,
        kind: r.get(3)?,
        payload_json: Value::Null,
        created_at: r.get(5)?,
    };
    Ok(
        parse_json(payload, "thread_events.payload_json").map(|payload_json| ThreadEvent {
            payload_json,
            ..event
        }),
    )
}

const APPROVAL_SELECT: &str = "SELECT item_id, thread_id, run_id, kind, version, state,
    payload_json, resolution_json, resolved_by, created_at, resolved_at FROM approval_items";

fn approval_row(r: &Row<'_>) -> rusqlite::Result<StoreResult<ApprovalItem>> {
    let kind: String = r.get(3)?;
    let state: String = r.get(5)?;
    let payload: String = r.get(6)?;
    let resolution: Option<String> = r.get(7)?;
    let item = ApprovalItem {
        item_id: r.get(0)?,
        thread_id: r.get(1)?,
        run_id: r.get(2)?,
        kind: ApprovalKind::Question,
        version: r.get(4)?,
        state: ApprovalState::Open,
        payload_json: Value::Null,
        resolution_json: None,
        resolved_by: r.get(8)?,
        created_at: r.get(9)?,
        resolved_at: r.get(10)?,
    };
    Ok((|| {
        Ok(ApprovalItem {
            kind: parse_enum(kind, ApprovalKind::parse, "approval_items.kind")?,
            state: parse_enum(state, ApprovalState::parse, "approval_items.state")?,
            payload_json: parse_json(payload, "approval_items.payload_json")?,
            resolution_json: resolution
                .map(|text| parse_json(text, "approval_items.resolution_json"))
                .transpose()?,
            ..item
        })
    })())
}

/// 使用量の状態を、与えられた値から決める補助。全欄が無ければ `NotReported`。
pub fn usage_status_for(
    input: Option<i64>,
    output: Option<i64>,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
    cost_usd: Option<f64>,
) -> UsageStatus {
    let negative = [input, output, cache_read, cache_write]
        .iter()
        .any(|v| v.is_some_and(|n| n < 0))
        || cost_usd.is_some_and(|c| c < 0.0 || !c.is_finite());
    if negative {
        UsageStatus::Invalid
    } else if input.is_none()
        && output.is_none()
        && cache_read.is_none()
        && cache_write.is_none()
        && cost_usd.is_none()
    {
        UsageStatus::NotReported
    } else {
        UsageStatus::Reported
    }
}

impl Store {
    /// 正常終了したターンの最後の返信を、プロバイダの履歴位置に結び付ける。
    pub fn save_history_point(&mut self, seq: i64, run: &str, turn: &str) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO history_points(seq,run_id,native_id,turn_id)
             SELECT ?1,run_id,native_session_id,?3 FROM agent_runs WHERE run_id=?2 AND native_session_id IS NOT NULL",
            params![seq,run,turn])?;
        Ok(())
    }

    /// 指定位置の最後の記録が完了点で、同じスレッド・プロバイダに属するときだけ使う。
    pub fn history_point(
        &self,
        thread: &str,
        at: i64,
        provider: &str,
    ) -> StoreResult<Option<(String, String)>> {
        Ok(self.conn.query_row(
            "SELECT h.native_id,h.turn_id FROM history_points h JOIN agent_runs r ON r.run_id=h.run_id
             WHERE r.thread_id=?1 AND r.provider_id=?3 AND h.seq=(
                SELECT max(seq) FROM thread_events WHERE thread_id=?1 AND seq<=?2 AND kind<>'history_restored'
             )",params![thread,at,provider],|row|Ok((row.get(0)?,row.get(1)?))).optional()?)
    }
}
