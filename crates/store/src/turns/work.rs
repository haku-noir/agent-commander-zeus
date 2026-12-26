//! 会話の今の仕事を、WMHとKBPから集めるために、DBから読むもの（docs/DETAIL.md 8章）。

use acz_rules::ThreadId;
use rusqlite::{OptionalExtension, params};

use super::names::id;
use super::read::rows;
use super::{Checked, TurnError, time};
use crate::db::Reader;
use crate::{AiValue, Ulid};

/// 会話が受けている依頼のTask
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTask {
    /// 版を付けない参照
    pub reference: String,
    /// 依頼したときの版
    pub asked: i64,
}

/// 前に会話に渡したTask
#[derive(Debug, Clone)]
pub struct GivenTask {
    /// 版の付いた参照
    pub reference: String,
    pub title: String,
    pub value: Checked,
}

impl Reader {
    /// 会話の「今の仕事」のTask。終わっていない依頼のうち、いちばん後に受け取ったもの。準備中のTurnの依頼も入れる。まだ
    /// 待ちのTurnにある依頼は、今の仕事ではない
    pub fn open_task(&self, who: ThreadId) -> Result<Option<OpenTask>, TurnError> {
        let sql = "SELECT m.task_ref, m.task_version FROM messages AS m
                   JOIN turn_inputs AS i ON i.message_id = m.id AND i.thread_id = m.to_thread
                       AND i.kind = 'request' AND i.withdrawn_at IS NULL
                   JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                   WHERE m.to_thread = ?1 AND m.kind = 'request' AND m.stage <> 'closed'
                       AND (t.answer_order IS NOT NULL OR t.prep_id IS NOT NULL)
                   ORDER BY t.answer_order IS NOT NULL, t.answer_order DESC, i.id DESC LIMIT 1";
        let mut find = self.conn.prepare_cached(sql)?;
        let found = find.query_row([id(who.0)], |row| Ok((row.get(0)?, row.get(1)?)));
        let found: Option<(Option<String>, Option<i64>)> = found.optional()?;
        // いちばん新しい依頼にTaskがなければ、その前の依頼のTaskは、今の仕事ではない
        let found = found.and_then(|(reference, asked)| reference.zip(asked));
        Ok(found.map(|(reference, asked)| OpenTask { reference, asked }))
    }

    /// `me` が返す依頼に付いているTask
    pub fn task_of_message(
        &self,
        message: Ulid,
        me: ThreadId,
    ) -> Result<Option<OpenTask>, TurnError> {
        let sql = "SELECT task_ref, task_version FROM messages
                   WHERE id = ?1 AND ?2 IN (to_thread, reply_thread) AND task_ref NOT NULL";
        let mut find = self.conn.prepare_cached(sql)?;
        let found = find.query_row(params![message.to_string(), id(me.0)], |row| {
            Ok(OpenTask {
                reference: row.get(0)?,
                asked: row.get(1)?,
            })
        });
        Ok(found.optional()?)
    }

    /// この会話に、最後に渡したTask。`session` を書けば、そのSessionに渡したものだけを見る。`reference` は、版を付けない参照
    pub fn given_task(
        &self,
        who: ThreadId,
        reference: &str,
        session: Option<Ulid>,
    ) -> Result<Option<GivenTask>, TurnError> {
        let sql = "SELECT g.ref, ifnull(g.title, ''), g.enforced_ai, g.source_ai, g.source_checked_at FROM given_items AS g
                   JOIN turns AS t ON (t.thread_id, t.number) = (g.thread_id, g.turn)
                   WHERE g.thread_id = ?1 AND g.section = 'task' AND g.how = 'given'
                       AND substr(g.ref, 1, length(?2) + 1) = ?2 || '@' AND t.received_at IS NOT NULL
                       AND (?3 IS NULL OR t.session_id = ?3)
                   ORDER BY t.answer_order DESC, g.position DESC LIMIT 1";
        let mut find = self.conn.prepare_cached(sql)?;
        let found = find.query_row(
            params![id(who.0), reference, session.map(|id| id.to_string())],
            |row| {
                let texts: [Option<String>; 3] = [row.get(2)?, row.get(3)?, row.get(4)?];
                Ok((row.get(0)?, row.get(1)?, texts))
            },
        );
        // 読めない値は、どこにも送れないものとして扱う
        let value = |text: Option<String>| text.and_then(|text| text.parse::<AiValue>().ok());
        let found = found.optional()?;
        let found = found.map(|(reference, title, [enforced, source, at])| GivenTask {
            reference,
            title,
            value: Checked {
                source: value(source).zip(at.and_then(|at| time::read(&at).ok())),
                enforced: value(enforced),
            },
        });
        Ok(found)
    }

    /// このSessionに渡してある知識の参照。版が付いている
    pub fn given_knowledge(&self, who: ThreadId, session: Ulid) -> Result<Vec<String>, TurnError> {
        let sql = "SELECT DISTINCT g.ref FROM given_items AS g
                   JOIN turns AS t ON (t.thread_id, t.number) = (g.thread_id, g.turn)
                   WHERE g.thread_id = ?1 AND t.session_id = ?2
                       AND g.section = 'knowledge' AND g.how = 'given'
                       AND g.ref NOT NULL AND t.received_at IS NOT NULL";
        rows(&self.conn, sql, [id(who.0), session.to_string()], |row| {
            row.get(0)
        })
    }

    /// 知識を探す手がかりにする文。会話の題と、準備中か、最後に応答したTurnの、利用者の入力と依頼
    pub fn words_of_work(&self, who: ThreadId) -> Result<(Option<String>, String), TurnError> {
        let me = id(who.0);
        let sql = "SELECT title FROM threads WHERE id = ?1";
        let title = self.conn.query_row(sql, [&me], |row| row.get(0));
        let sql = "SELECT iif(i.kind = 'user', i.body, m.body) FROM turn_inputs AS i
                   LEFT JOIN messages AS m ON m.id = i.message_id
                   WHERE i.thread_id = ?1 AND i.withdrawn_at IS NULL AND i.kind IN ('user', 'request', 'question')
                       AND i.turn = (SELECT number FROM turns WHERE thread_id = ?1
                           AND (prep_id IS NOT NULL OR answer_order IS NOT NULL)
                           ORDER BY prep_id IS NOT NULL DESC, answer_order DESC LIMIT 1)
                   ORDER BY i.id";
        let all: Vec<Option<String>> = rows(&self.conn, sql, [&me], |row| row.get(0))?;
        let all: Vec<String> = all.into_iter().flatten().collect();
        Ok((title.optional()?.flatten(), all.join("\n\n")))
    }

    /// 前に受けた操作か。相手の製品に尋ねる前に見る。送り直しなら、尋ねずに、前の結果を返す
    pub fn knows_operation(&self, op: Ulid) -> Result<bool, TurnError> {
        let sql = "SELECT 1 FROM requests WHERE op_id = ?1";
        Ok(self.conn.prepare_cached(sql)?.exists([op.to_string()])?)
    }
}
