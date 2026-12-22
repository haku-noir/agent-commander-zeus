use super::*;

impl Store {
    // 取り下げた項目だけをコミット後に配信できるよう、ID を返す。
    fn archive_tx(
        tx: &Transaction<'_>,
        id: &str,
        delete: bool,
        actor: &str,
    ) -> StoreResult<Vec<String>> {
        let now = now_ms();
        tx.execute("DELETE FROM rate_limit_resumes WHERE thread_id=?", [id])?;
        let open = tx
            .prepare(
                "SELECT item_id, version FROM approval_items WHERE thread_id=? AND state='open'",
            )?
            .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut cancelled = Vec::new();
        for (item, version) in open {
            Self::resolve_tx(
                tx,
                &item,
                version,
                ApprovalState::Cancelled,
                None,
                actor,
                now,
            )?;
            cancelled.push(item);
        }
        tx.execute(
            "UPDATE threads SET status='archived', resume_generation=resume_generation+1, deleted_at=?1, updated_at=?2
             WHERE thread_id=?3 AND deleted_at IS NULL AND (status <> 'archived' OR ?1 IS NOT NULL)",
            params![delete.then_some(now), now, id],
        )?;
        Ok(cancelled)
    }

    pub fn archive_thread(&mut self, id: &str, actor: &str) -> StoreResult<(Thread, Vec<String>)> {
        let tx = self.write_tx()?;
        let items = Self::archive_tx(&tx, id, false, actor)?;
        let thread = Self::read_thread(&tx, id)?;
        tx.commit()?;
        Ok((thread, items))
    }

    pub fn unarchive_thread(&mut self, id: &str) -> StoreResult<Thread> {
        let tx = self.write_tx()?;
        let thread = Self::read_thread(&tx, id)?;
        tx.execute(
            "UPDATE projects SET archived_at=NULL WHERE project_id=? AND archived_at IS NOT NULL",
            [thread.project_id],
        )?;
        tx.execute(
            "UPDATE threads SET status='idle', updated_at=?
             WHERE thread_id=? AND status='archived'",
            params![now_ms(), id],
        )?;
        let thread = Self::read_thread(&tx, id)?;
        tx.commit()?;
        Ok(thread)
    }

    pub fn delete_thread(&mut self, id: &str, actor: &str) -> StoreResult<Vec<String>> {
        let tx = self.write_tx()?;
        Self::read_thread(&tx, id)?;
        let items = Self::archive_tx(&tx, id, true, actor)?;
        tx.commit()?;
        Ok(items)
    }

    pub fn delete_project_and_archive_threads(
        &mut self,
        id: &str,
        actor: &str,
    ) -> StoreResult<Vec<(String, Vec<String>)>> {
        let tx = self.write_tx()?;
        if tx.execute(
            "UPDATE projects SET archived_at=? WHERE project_id=? AND archived_at IS NULL",
            params![now_ms(), id],
        )? == 0
        {
            return Err(StoreError::NotFound {
                entity: "project",
                id: id.into(),
            });
        }
        let ids = tx
            .prepare(
                "SELECT thread_id FROM threads
                 WHERE project_id=? AND deleted_at IS NULL AND status <> 'archived'",
            )?
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut archived = Vec::new();
        for thread in ids {
            let items = Self::archive_tx(&tx, &thread, false, actor)?;
            archived.push((thread, items));
        }
        tx.commit()?;
        Ok(archived)
    }
}
