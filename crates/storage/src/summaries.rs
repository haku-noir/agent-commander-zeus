use std::collections::HashMap;

use super::{
    AgentRun, Store, StoreResult, Thread, UsageTotals, Value, agent_run_row, event_kind, json,
    params, parse_json,
};

#[derive(Default)]
pub struct ThreadSummary {
    pub rate_limit_action: Option<String>,
    pub weekly_limit: u8,
    pub resume_scheduled_at: Option<i64>,
    pub template_id: Option<String>,
    pub template_name: Option<String>,
    pub open_approvals: usize,
    pub selection: Option<Value>,
    pub project_config: Value,
    pub latest_run: Option<AgentRun>,
    pub models: HashMap<String, String>,
    pub usage: UsageTotals,
}

impl Store {
    /// 一覧の追加情報を三つの問い合わせで取得する。ID は SQLite の変数の上限に依存しないよう一つにまとめる。
    pub fn thread_summaries(
        &self,
        threads: &[Thread],
    ) -> StoreResult<HashMap<String, ThreadSummary>> {
        let ids: Vec<_> = threads.iter().map(|t| &t.thread_id).collect();
        let mut result = HashMap::new();
        if ids.is_empty() {
            return Ok(result);
        }
        let ids = json!(ids).to_string();
        let mut stmt = self.conn.prepare(
            "SELECT t.thread_id, p.config_json,
                    (SELECT COUNT(*) FROM approval_items a WHERE a.thread_id=t.thread_id AND a.state='open'),
                    (SELECT payload_json FROM thread_events e WHERE e.thread_id=t.thread_id
                     AND e.kind IN (?2,?3) ORDER BY seq DESC LIMIT 1), l.template_id, tpl.name,
                    t.rate_limit_action,t.auto_resume_weekly_limit_percent,r.resume_at_ms
             FROM threads t JOIN projects p ON p.project_id=t.project_id
 LEFT JOIN rate_limit_resumes r ON r.thread_id=t.thread_id
 LEFT JOIN thread_template_links l ON l.thread_id=t.thread_id LEFT JOIN thread_templates tpl ON tpl.template_id=l.template_id
             WHERE t.deleted_at IS NULL AND t.thread_id IN (SELECT value FROM json_each(?1))",
        )?;
        let mut rows = stmt.query(params![
            ids,
            event_kind::THREAD_SPAWNED,
            event_kind::PROVIDER_SELECTED
        ])?;
        while let Some(row) = rows.next()? {
            let selection: Option<String> = row.get(3)?;
            result.insert(
                row.get::<_, String>(0)?,
                ThreadSummary {
                    project_config: parse_json(row.get(1)?, "projects.config_json")?,
                    open_approvals: super::read_count(row, 2)?,
                    template_id: row.get(4)?,
                    template_name: row.get(5)?,
                    rate_limit_action: row.get(6)?,
                    weekly_limit: row.get(7)?,
                    resume_scheduled_at: row.get(8)?,
                    selection: selection
                        .map(|s| parse_json(s, "thread_events.payload_json"))
                        .transpose()?,
                    ..Default::default()
                },
            );
        }

        // 各プロバイダの最新行だけを読み、rowid が最大の行をスレッド全体の最新とする。
        let mut stmt = self.conn.prepare(
            "SELECT run_id, thread_id, provider_kind, provider_id, model,
                    native_session_id, handoff_from_run_id, status, started_at, ended_at
             FROM agent_runs WHERE rowid IN (
                 SELECT MAX(rowid) FROM agent_runs WHERE thread_id IN (SELECT value FROM json_each(?1))
                 GROUP BY thread_id, provider_id
             ) ORDER BY rowid DESC",
        )?;
        for run in stmt.query_map([&ids], agent_run_row)? {
            let run = run??;
            if let Some(summary) = result.get_mut(&run.thread_id) {
                summary
                    .models
                    .insert(run.provider_id.clone(), run.model.clone());
                summary.latest_run.get_or_insert(run);
            }
        }

        let mut stmt = self.conn.prepare(
            "SELECT t.thread_id,
                    SUM(u.input_tokens), SUM(u.output_tokens), SUM(u.cache_read_tokens),
                    SUM(u.cache_write_tokens), SUM(u.cost_usd)
             FROM threads t
             LEFT JOIN agent_runs r ON r.thread_id=t.thread_id
             LEFT JOIN usage_records u ON u.run_id=r.run_id AND u.status='reported'
             WHERE t.deleted_at IS NULL AND t.thread_id IN (SELECT value FROM json_each(?1))
             GROUP BY t.thread_id",
        )?;
        let mut rows = stmt.query([&ids])?;
        while let Some(row) = rows.next()? {
            if let Some(summary) = result.get_mut(&row.get::<_, String>(0)?) {
                summary.usage = UsageTotals {
                    input_tokens: row.get(1)?,
                    output_tokens: row.get(2)?,
                    cache_read_tokens: row.get(3)?,
                    cache_write_tokens: row.get(4)?,
                    cost_usd: row.get(5)?,
                };
            }
        }
        Ok(result)
    }
}
