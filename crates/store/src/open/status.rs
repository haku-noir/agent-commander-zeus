//! 会話の一覧（`acz thread status`。5章）。

use acz_rules::{Reader as For, ThreadId};
use rusqlite::{Connection, OptionalExtension};

use super::{OpenError, Reading, Shot, TITLE, covers, line, unsure};
use crate::ai::AiValue;
use crate::db::Reader;
use crate::follow::Known;
use crate::turns::{HoldRow, TurnError, related};
use crate::{StoreError, Ulid};

/// 一覧に出す、一つの会話
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRow {
    pub id: String,
    pub title: Option<String>,
    pub provider: Option<String>,
    /// 作業場所の名前。フォルダの場所は返さない
    pub workspace: String,
    /// 尋ねた会話から見た関係。`relations` の名前
    pub relations: Vec<&'static str>,
    pub archived: bool,
    pub answering: bool,
    pub waiting: bool,
    pub holds: Vec<HoldRow>,
    /// 利用者が決めるまで次を送らない、不明のTurnがある
    pub unknown: bool,
    pub at: String,
    /// 会話全体の値
    pub ai: AiValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Statuses {
    /// 最後に動いた順
    pub rows: Vec<StatusRow>,
    /// 尋ねた会話の今の値より厳しくなるので、題を出さないもの。番号の順
    pub restricted: Vec<String>,
    /// 送れないので、あることだけを数えたもの
    pub withheld: u64,
    pub limited: u64,
    pub next: Option<String>,
}

/// 会話が最後に動いた時刻。
///
/// 送ったTurnと、取り下げていない入力だけから求める。Turnの作られた時刻は使わない。送れないものが届いて、取り下げ
/// られただけで、動いたように見えるため
pub(super) fn moved_at(conn: &Connection, id: &str) -> Result<String, StoreError> {
    let sql = "SELECT max(created_at, ifnull(archived_at, ''),
            ifnull((SELECT max(at) FROM notes WHERE thread_id = ?1), ''),
            ifnull((SELECT max(max(sent_at, ifnull(received_at, ''), ifnull(ended_at, '')))
                    FROM turns WHERE thread_id = ?1 AND sent_at IS NOT NULL), ''),
            ifnull((SELECT max(created_at) FROM turn_inputs
                    WHERE thread_id = ?1 AND withdrawn_at IS NULL), ''))
        FROM threads WHERE id = ?1";
    Ok(conn
        .prepare_cached(sql)?
        .query_row([id], |row| row.get(0))?)
}

pub(super) fn store(error: TurnError) -> OpenError {
    match error {
        TurnError::Store(error) => error.into(),
        _ => StoreError::Damaged.into(),
    }
}

impl Reader {
    /// ほかの会話の様子を、最後に動いた順に返す。`me` は、尋ねた会話。保管したものは入らない。
    /// `after` は、前の返事の `next`
    pub fn statuses(
        &self,
        me: ThreadId,
        limit: usize,
        after: Option<Ulid>,
        reading: &Reading,
    ) -> Result<Statuses, OpenError> {
        let tx = self.conn.unchecked_transaction()?;
        let shot = Shot {
            conn: &tx,
            values: Known::whole(&tx)?,
            unsure: unsure(&tx, reading)?,
            reading,
        };
        let me = Ulid::from_number(me.0).to_string();
        let now = shot.now(&me)?;
        let sql = "SELECT id FROM threads WHERE deleted_at IS NULL AND archived_at IS NULL
                   AND id <> ?1 ORDER BY id";
        let mut read = tx.prepare(sql)?;
        let all = read.query_map([&me], |row| row.get(0))?;
        let mut found = Statuses::default();
        let mut open = vec![];
        for id in all {
            let id: String = id?;
            let whole = shot.values.thread(&id)?;
            if !shot.allows(&whole) {
                found.withheld += 1;
            } else if !covers(&now, &whole) || shot.untold(&whole) || shot.is_talk_unsure(&id)? {
                found.restricted.push(id);
            } else {
                open.push((moved_at(&tx, &id)?, id));
            }
        }
        open.sort_by(|a, b| b.cmp(a));
        let from = match after.map(|after| after.to_string()) {
            None => 0,
            Some(after) => {
                let at = open.iter().position(|(_, id)| *id == after);
                at.ok_or(OpenError::Invalid("`--after` には、前の返事の続きを渡す"))? + 1
            }
        };
        let rows = open[from..].iter().take(limit);
        found.rows = rows
            .map(|(_, id)| shot.status(&me, id)?.ok_or(OpenError::NotFound))
            .collect::<Result<_, _>>()?;
        found.limited = (open.len() - from - found.rows.len()) as u64;
        let last = found.rows.last().filter(|_| found.limited > 0);
        found.next = last.map(|row| row.id.clone());
        Ok(found)
    }

    /// 選んで開いた、一つの会話の様子。保管したものも返す
    pub fn status(
        &self,
        me: ThreadId,
        of: Ulid,
        reading: &Reading,
    ) -> Result<StatusRow, OpenError> {
        let tx = self.conn.unchecked_transaction()?;
        let shot = Shot {
            conn: &tx,
            values: Known::whole(&tx)?,
            unsure: unsure(&tx, reading)?,
            reading,
        };
        let (me, of) = (Ulid::from_number(me.0).to_string(), of.to_string());
        let row = shot.status(&me, &of)?;
        // 送れない会話は、ない会話と同じ
        let row = row.filter(|row| shot.allows(&row.ai));
        let row = row.ok_or(OpenError::NotFound)?;
        if shot.untold(&row.ai) {
            return Err(OpenError::Untold);
        }
        match shot.is_talk_unsure(&of)? {
            true => Err(OpenError::Pending),
            false => Ok(row),
        }
    }

    /// 会話が、あって、この相手に送れるか。ない会話でも、同じだけ計算する。答えるまでの時間から、あることを
    /// 知らせないため
    pub fn is_readable(&self, who: ThreadId, reader: &For) -> Result<bool, OpenError> {
        let reading = Reading::by(reader.clone());
        let tx = self.conn.unchecked_transaction()?;
        let shot = Shot {
            conn: &tx,
            values: Known::whole(&tx)?,
            unsure: None,
            reading: &reading,
        };
        let id = Ulid::from_number(who.0).to_string();
        let talk = shot.talk(&id)?;
        Ok(talk.is_some_and(|talk| !talk.erased && shot.allows(&talk.whole)))
    }
}

impl Shot<'_> {
    /// 会話の今の値。応答しているTurnのもの。なければ、最後に応答したもの
    fn now(&self, me: &str) -> Result<AiValue, OpenError> {
        let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order IS NOT NULL
                   ORDER BY answer_order DESC LIMIT 1";
        let last: Option<i64> = self
            .conn
            .query_row(sql, [me], |row| row.get(0))
            .optional()?;
        Ok(match last {
            Some(last) => self.values.turn(me, last)?,
            None => self.values.thread(me)?,
        })
    }

    /// 消した会話と、ない会話は `None`。返してよいかは、まだ見ていない
    fn status(&self, me: &str, id: &str) -> Result<Option<StatusRow>, OpenError> {
        let ai = self.values.thread(id)?;
        let sql = "SELECT t.title, t.provider, w.name, t.archived_at IS NOT NULL,
                EXISTS (SELECT 1 FROM turns WHERE thread_id = t.id AND state = 'sent'),
                EXISTS (SELECT 1 FROM turns WHERE thread_id = t.id AND state = 'waiting')
            FROM threads AS t JOIN workspaces AS w ON w.id = t.workspace_id
            WHERE t.id = ?1 AND t.deleted_at IS NULL";
        let found = self.conn.prepare_cached(sql)?.query_row([id], |row| {
            let title: Option<String> = row.get(0)?;
            Ok(StatusRow {
                id: id.into(),
                title: title.and_then(|title| line(&title, TITLE)),
                provider: row.get(1)?,
                workspace: row.get(2)?,
                relations: vec![],
                archived: row.get(3)?,
                answering: row.get(4)?,
                waiting: row.get(5)?,
                holds: vec![],
                unknown: false,
                at: String::new(),
                ai: ai.clone(),
            })
        });
        let Some(mut row) = found.optional()? else {
            return Ok(None);
        };
        row.at = moved_at(self.conn, id)?;
        row.relations = related(self.conn, me, id).map_err(store)?;
        (row.holds, row.unknown) = crate::turns::held(self.conn, id).map_err(store)?;
        Ok(Some(row))
    }
}
