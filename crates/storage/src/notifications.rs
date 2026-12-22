use super::*;
use acz_core_domain::Notification;

const SELECT: &str = "SELECT n.notification_id,n.thread_id,t.title,n.level,n.title,n.body,
 n.created_at,n.read_at FROM notifications n LEFT JOIN threads t USING(thread_id)";

fn row(r: &Row<'_>) -> rusqlite::Result<Notification> {
    Ok(Notification {
        notification_id: r.get(0)?,
        thread_id: r.get(1)?,
        thread_title: r.get(2)?,
        level: r.get(3)?,
        title: r.get(4)?,
        body: r.get(5)?,
        created_at: r.get(6)?,
        read_at: r.get(7)?,
    })
}

impl Store {
    pub fn create_notification(
        &mut self,
        thread_id: &str,
        level: &str,
        title: &str,
        body: &str,
    ) -> StoreResult<(String, i64)> {
        let id = format!("n-{}", new_id());
        let now = now_ms();
        self.conn.execute("INSERT INTO notifications(notification_id,thread_id,level,title,body,created_at) VALUES(?,?,?,?,?,?)",params![id,thread_id,level,title,body,now])?;
        Ok((id, now))
    }
    pub fn list_notifications(
        &self,
        unread_only: bool,
        limit: i64,
    ) -> StoreResult<Vec<Notification>> {
        let filter = if unread_only {
            "WHERE n.read_at IS NULL"
        } else {
            ""
        };
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT} {filter} ORDER BY n.created_at DESC,n.notification_id DESC LIMIT ?"
        ))?;
        Ok(stmt.query_map([limit], row)?.collect::<Result<_, _>>()?)
    }
    pub fn unread_notification_count(&self) -> StoreResult<u64> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM notifications WHERE read_at IS NULL",
            [],
            |r| read_count(r, 0),
        )?)
    }
    pub fn mark_notification_read(&mut self, id: &str) -> StoreResult<Notification> {
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE notifications SET read_at=? WHERE notification_id=? AND read_at IS NULL",
            params![now_ms(), id],
        )?;
        let n = tx
            .query_row(&format!("{SELECT} WHERE n.notification_id=?"), [id], row)
            .optional()?
            .ok_or_else(|| StoreError::NotFound {
                entity: "notification",
                id: id.into(),
            })?;
        tx.commit()?;
        Ok(n)
    }
    pub fn mark_all_notifications_read(&mut self) -> StoreResult<u64> {
        Ok(self.conn.execute(
            "UPDATE notifications SET read_at=? WHERE read_at IS NULL",
            [now_ms()],
        )? as u64)
    }
}
