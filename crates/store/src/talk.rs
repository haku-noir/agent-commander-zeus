//! 会話を消す前に、利用者に示すもの（docs/DETAIL.md 11章「会話を消すとき」）。
//! 消すのは [`crate::Writer::erase_talk`]。WMHとKBPに残るものは、それぞれの製品に聞く。

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::backup::Files;
use crate::config::DataRoot;
use crate::{Reader, StoreError, Ulid};

/// 会話の外に関わるもの
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TalkTraces {
    /// 応答中。先に止めないと、消せない
    pub answering: bool,
    /// 終わっていない依頼と質問。消すと終わりになり、相手に知らせる
    pub open: Vec<Reaching>,
    /// ほかの会話へ送ったもの。相手の会話に残る
    pub sent: Vec<Reaching>,
    /// ほかの製品へ送って、結果がまだ分からない操作。終わるまで消せない
    pub unsettled: Vec<Unsettled>,
    /// 会話が残っているかもしれない控えの番号と、作った時刻。控えの期限まで残る。
    /// 使えない控えは、いつのものか分からないので、時刻を `None` にする
    pub backups: Vec<(String, Option<String>)>,
}

/// 結果の分からない、送る操作。中身は入れない
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsettled {
    pub op: String,
    pub product: String,
    pub command: String,
}

/// 会話の、結果の分からない送る操作
pub(crate) fn unsettled(conn: &Connection, thread: &str) -> Result<Vec<Unsettled>, StoreError> {
    let sql = "SELECT op_id, product, command FROM outbox
               WHERE thread_id = ?1 AND state = 'pending' ORDER BY op_id";
    let mut read = conn.prepare(sql)?;
    let all = read.query_map([thread], |row| {
        Ok(Unsettled {
            op: row.get(0)?,
            product: row.get(1)?,
            command: row.get(2)?,
        })
    })?;
    Ok(all.collect::<Result<_, _>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reaching {
    /// `acz:message/…`
    pub message: String,
    /// `request`、`question`、`notice`、`reply`
    pub kind: String,
    /// 相手の会話
    pub other: String,
}

/// 消す前に示すものを集める。読むだけで、鍵は要らない。会話がなければ `None`
pub fn talk_traces(root: &DataRoot, thread: Ulid) -> Result<Option<TalkTraces>, StoreError> {
    let reader = Reader::open(root)?;
    let (conn, me) = (&reader.conn, thread.to_string());
    let sql = "SELECT created_at FROM threads WHERE id = ?1 AND deleted_at IS NULL";
    let made: Option<String> = conn.query_row(sql, [&me], |row| row.get(0)).optional()?;
    let Some(made) = made else { return Ok(None) };
    let reaching = |sql: &str| -> Result<Vec<Reaching>, StoreError> {
        let mut read = conn.prepare(sql)?;
        let all = read.query_map([&me], |row| {
            Ok(Reaching {
                message: format!("acz:message/{}", row.get::<_, String>(0)?),
                kind: row.get(1)?,
                other: format!("acz:thread/{}", row.get::<_, String>(2)?),
            })
        })?;
        Ok(all.collect::<Result<_, _>>()?)
    };
    let sql = "SELECT 1 FROM turns WHERE thread_id = ?1 AND state = 'sent'";
    let backups = Files::new(root).list()?.into_iter();
    let backups = backups.map(|one| (one.id.to_string(), one.info.ok().map(|info| info.at)));
    Ok(Some(TalkTraces {
        answering: conn.prepare(sql)?.exists([&me])?,
        open: reaching(
            "SELECT id, kind, iif(to_thread = ?1, reply_thread, to_thread) FROM messages
             WHERE stage <> 'closed' AND ?1 IN (reply_thread, to_thread) ORDER BY id",
        )?,
        sent: reaching(
            "SELECT id, kind, to_thread FROM messages WHERE from_thread = ?1 ORDER BY id",
        )?,
        unsettled: unsettled(conn, &me)?,
        backups: backups
            .filter(|(_, at)| at.as_ref().is_none_or(|at| *at >= made))
            .collect(),
    }))
}
