use super::*;

#[derive(Debug, Clone)]
pub struct ResumePolicy {
    pub action: Option<String>,
    pub weekly_limit: u8,
    pub attempts: i64,
    pub generation: i64,
}

#[derive(Debug, PartialEq, Clone)]
pub struct Resume {
    pub thread_id: String,
    pub provider: String,
    pub weekly_required: bool,
    pub resume_at_ms: i64,
    pub attempts: i64,
    pub generation: i64,
    /// 利用枠を読みに行けないプロバイダの、予約の根拠。
    pub passive: Option<PassiveQuota>,
}

/// 知らせで届いた利用枠のうち、再開の判断に使う値。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PassiveQuota {
    pub weekly_used_percent: f64,
    pub snapshot_observed_at_ms: i64,
}

pub enum ResumeResult {
    Obsolete,
    Rescheduled,
    Started(i64),
    Skipped { seq: i64, notification_id: String },
}

impl Store {
    pub fn record_limit(&mut self, id: &str, run: &str, payload: Value) -> StoreResult<i64> {
        let tx = self.write_tx()?;
        Self::read_thread(&tx, id)?;
        tx.execute(
            "UPDATE agent_runs SET status='rate_limited'
             WHERE run_id=? AND thread_id=? AND status='running'",
            params![run, id],
        )?;
        let seq = insert_event(
            &tx,
            id,
            Some(run),
            event_kind::RATE_LIMIT_REACHED,
            &payload,
            now_ms(),
        )?;
        tx.commit()?;
        Ok(seq)
    }

    pub fn resume_policy(&self, id: &str) -> StoreResult<ResumePolicy> {
        Ok(self.conn.query_row(
            "SELECT rate_limit_action, auto_resume_weekly_limit_percent,
                    resume_attempts, resume_generation
             FROM threads WHERE thread_id=? AND deleted_at IS NULL",
            [id],
            |r| {
                Ok(ResumePolicy {
                    action: r.get(0)?,
                    weekly_limit: r.get(1)?,
                    attempts: r.get(2)?,
                    generation: r.get(3)?,
                })
            },
        )?)
    }

    pub fn set_resume_policy(
        &mut self,
        id: &str,
        action: &str,
        limit: Option<u8>,
    ) -> StoreResult<bool> {
        let tx = self.write_tx()?;
        Self::read_thread(&tx, id)?;
        if tx.execute(
            "UPDATE threads SET rate_limit_action=?,
             auto_resume_weekly_limit_percent=COALESCE(?,auto_resume_weekly_limit_percent),
             resume_generation=resume_generation+1, updated_at=?
             WHERE thread_id=? AND status<>'archived'",
            params![action, limit, now_ms(), id],
        )? == 0
        {
            return Ok(false);
        }
        tx.execute("DELETE FROM rate_limit_resumes WHERE thread_id=?", [id])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn cancel_resume(&mut self, id: &str) -> StoreResult<bool> {
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE threads SET resume_generation=resume_generation+1 WHERE thread_id=?",
            [id],
        )?;
        let removed = tx.execute("DELETE FROM rate_limit_resumes WHERE thread_id=?", [id])?;
        tx.commit()?;
        Ok(removed == 1)
    }

    pub fn complete_turn(&mut self, id: &str, run: &str) -> StoreResult<()> {
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE agent_runs SET status='idle'
             WHERE run_id=? AND thread_id=? AND status='running'",
            params![run, id],
        )?;
        tx.execute(
            "UPDATE threads SET resume_attempts=0 WHERE thread_id=? AND resume_attempts<>0",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn schedule_resume(
        &mut self,
        id: &str,
        generation: i64,
        provider: &str,
        at: i64,
        weekly_required: bool,
        passive: Option<PassiveQuota>,
    ) -> StoreResult<bool> {
        let tx = self.write_tx()?;
        if tx.execute(
            "UPDATE threads SET resume_generation=resume_generation+1
          WHERE thread_id=? AND resume_generation=? AND status<>'archived' AND deleted_at IS NULL
          AND rate_limit_action='auto_resume' AND resume_attempts<3",
            params![id, generation],
        )? == 0
        {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO rate_limit_resumes
               (thread_id,provider,resume_at_ms,attempts,created_at,updated_at,weekly_required,
                weekly_used_percent,snapshot_observed_at_ms)
             SELECT thread_id,?1,?2,resume_attempts,?3,?3,?5,?6,?7 FROM threads WHERE thread_id=?4
             ON CONFLICT(thread_id) DO UPDATE SET provider=excluded.provider,
               resume_at_ms=excluded.resume_at_ms, attempts=excluded.attempts,
               updated_at=excluded.updated_at, weekly_required=excluded.weekly_required,
               weekly_used_percent=excluded.weekly_used_percent,
               snapshot_observed_at_ms=excluded.snapshot_observed_at_ms",
            params![
                provider,
                at,
                now_ms(),
                id,
                weekly_required,
                passive.map(|q| q.weekly_used_percent),
                passive.map(|q| q.snapshot_observed_at_ms)
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// 手動入力等で消えた行は作り直さず、期限が来た同じ予約だけを延ばす。
    pub fn reschedule_resume(
        &mut self,
        r: &Resume,
        now: i64,
        at: i64,
        quota: PassiveQuota,
    ) -> StoreResult<ResumeResult> {
        let tx = self.write_tx()?;
        let changed = tx.execute(
            "UPDATE rate_limit_resumes SET resume_at_ms=?7, updated_at=?8, weekly_required=1,
                weekly_used_percent=?9, snapshot_observed_at_ms=?10
             WHERE thread_id=?1 AND provider=?2 AND resume_at_ms=?3 AND attempts=?4
               AND resume_at_ms<=?5 AND ?7>?5 AND EXISTS(
                   SELECT 1 FROM threads WHERE thread_id=?1 AND resume_generation=?6
                   AND status<>'archived' AND deleted_at IS NULL AND rate_limit_action='auto_resume'
                   AND resume_attempts=?4 AND resume_attempts<3)
               AND NOT EXISTS(SELECT 1 FROM approval_items WHERE thread_id=?1 AND state='open')",
            params![
                r.thread_id,
                r.provider,
                r.resume_at_ms,
                r.attempts,
                now,
                r.generation,
                at,
                now_ms(),
                quota.weekly_used_percent,
                quota.snapshot_observed_at_ms
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 1 {
            ResumeResult::Rescheduled
        } else {
            ResumeResult::Obsolete
        })
    }

    pub fn due_resumes(&self, now: i64) -> StoreResult<Vec<Resume>> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id,provider,resume_at_ms,attempts,resume_generation,weekly_required,
                    weekly_used_percent,snapshot_observed_at_ms
             FROM rate_limit_resumes JOIN threads USING(thread_id)
             WHERE resume_at_ms<=? ORDER BY resume_at_ms",
        )?;
        Ok(stmt
            .query_map([now], |r| {
                let percent: Option<f64> = r.get(6)?;
                let observed: Option<i64> = r.get(7)?;
                Ok(Resume {
                    thread_id: r.get(0)?,
                    provider: r.get(1)?,
                    resume_at_ms: r.get(2)?,
                    attempts: r.get(3)?,
                    generation: r.get(4)?,
                    weekly_required: r.get(5)?,
                    passive: percent.zip(observed).map(
                        |(weekly_used_percent, snapshot_observed_at_ms)| PassiveQuota {
                            weekly_used_percent,
                            snapshot_observed_at_ms,
                        },
                    ),
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// 見送り理由は、同じ入力について一度だけ、会話と通知箱に同時に残す。
    fn skip_tx(tx: &Transaction<'_>, id: &str, reason: &str) -> StoreResult<ResumeResult> {
        let duplicate: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM thread_events WHERE thread_id=?1 AND kind='system_notice'
          AND json_extract(payload_json,'$.resume_skip')=?2 AND seq>COALESCE(
          (SELECT MAX(seq) FROM thread_events WHERE thread_id=?1 AND kind='user_message'),0))",
            params![id, reason],
            |r| r.get(0),
        )?;
        if duplicate {
            return Ok(ResumeResult::Obsolete);
        }
        let now = now_ms();
        let text = format!("自動再開を見送りました。{reason}");
        let seq = insert_event(
            tx,
            id,
            None,
            event_kind::SYSTEM_NOTICE,
            &json!({"text":text,"resume_skip":reason}),
            now,
        )?;
        let notification_id = format!("n-{}", new_id());
        tx.execute(
            "INSERT INTO notifications(notification_id,thread_id,level,title,body,created_at)
          VALUES(?,?,'warn','自動再開の見送り',?,?)",
            params![notification_id, id, text, now],
        )?;
        Ok(ResumeResult::Skipped {
            seq,
            notification_id,
        })
    }

    pub fn skip_resume(
        &mut self,
        id: &str,
        generation: i64,
        reason: &str,
    ) -> StoreResult<ResumeResult> {
        let tx = self.write_tx()?;
        if tx.execute(
            "UPDATE threads SET resume_generation=resume_generation+1
             WHERE thread_id=? AND resume_generation=? AND status<>'archived'",
            params![id, generation],
        )? == 0
        {
            return Ok(ResumeResult::Obsolete);
        }
        tx.execute("DELETE FROM rate_limit_resumes WHERE thread_id=?", [id])?;
        let result = Self::skip_tx(&tx, id, reason)?;
        tx.commit()?;
        Ok(result)
    }

    /// 同じ時刻に取り直した予約も世代で区別する。発言と回数は消費に成功したときだけ確定する。
    pub fn consume_resume(
        &mut self,
        r: &Resume,
        now: i64,
        skip: Option<&str>,
    ) -> StoreResult<ResumeResult> {
        let id = &r.thread_id;
        let tx = self.write_tx()?;
        if tx.execute(
            "DELETE FROM rate_limit_resumes
             WHERE thread_id=?1 AND provider=?2 AND resume_at_ms=?3 AND attempts=?4
               AND resume_at_ms<=?5 AND EXISTS(
                   SELECT 1 FROM threads WHERE thread_id=?1 AND resume_generation=?6)",
            params![
                id,
                r.provider,
                r.resume_at_ms,
                r.attempts,
                now,
                r.generation
            ],
        )? == 0
        {
            return Ok(ResumeResult::Obsolete);
        }
        let allowed:bool=tx.query_row(
            "SELECT status<>'archived' AND deleted_at IS NULL AND rate_limit_action IS 'auto_resume'
               AND resume_attempts<3 AND resume_attempts=?2 AND NOT EXISTS(
                   SELECT 1 FROM approval_items WHERE thread_id=?1 AND state='open')
             FROM threads WHERE thread_id=?1",
            params![id,r.attempts],|row|row.get(0),
        )?;
        let result = if let Some(reason) =
            skip.or((!allowed).then_some("設定や承認待ちの状態が変わりました。"))
        {
            Self::skip_tx(&tx, id, reason)?
        } else {
            tx.execute(
                "UPDATE threads SET resume_attempts=resume_attempts+1 WHERE thread_id=?",
                [id],
            )?;
            let seq = insert_event(
                &tx,
                id,
                None,
                event_kind::USER_MESSAGE,
                &json!({
                    "speaker":"auto_resume","auto_resume":true,"provider":r.provider,
                    "text":"利用上限が解除されたため自動で再開しました。直前の作業の続きを進めてください。"
                }),
                now_ms(),
            )?;
            ResumeResult::Started(seq)
        };
        tx.execute(
            "UPDATE threads SET resume_generation=resume_generation+1 WHERE thread_id=?",
            [id],
        )?;
        tx.commit()?;
        Ok(result)
    }
}
