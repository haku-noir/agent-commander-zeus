//! ほかの製品に知らせる変化（`acz changes`。製品間の約束5章）。

use rusqlite::params;
use serde_json::{Value, json};

use super::{More, OpenError, Opened, Reading, Shot, actor};
use crate::Ulid;
use crate::backup::position;
use crate::db::{Reader, generation};
use crate::follow::Known;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Visibility,
    Redacted,
    Lost,
}

impl ChangeKind {
    /// `,` で並べた種類。知らないものや空があれば `None`
    pub fn listed(text: &str) -> Option<Vec<Self>> {
        text.split(',').map(Self::named).collect()
    }

    fn named(text: &str) -> Option<Self> {
        let all = [Self::Visibility, Self::Redacted, Self::Lost];
        all.into_iter().find(|kind| kind.name() == text)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Visibility => "visibility",
            Self::Redacted => "redacted",
            Self::Lost => "lost",
        }
    }
}

/// どこからの、どの変化を読むか
#[derive(Debug, Clone, Copy)]
pub struct Since<'a> {
    /// 前の返事の位置。なければ、今の位置だけを返す
    pub after: Option<&'a str>,
    /// 絞る種類。なければ、すべて
    pub kinds: Option<&'a [ChangeKind]>,
    pub limit: u64,
}

/// 位置。`<世代>:<通し番号>`
fn place(text: &str) -> Option<(Ulid, u64)> {
    let (generation, seq) = text.split_once(':')?;
    let plain = !seq.is_empty() && seq.bytes().all(|b| b.is_ascii_digit());
    Some((generation.parse().ok()?, plain.then(|| seq.parse().ok())??))
}

impl Reader {
    /// `after` より後の変化。控えから戻す前の位置なら [`OpenError::Resync`]
    pub fn changes_after(&self, since: &Since<'_>, reading: &Reading) -> Result<Opened, OpenError> {
        if since.limit == 0 {
            return Err(OpenError::Invalid("--limit には1以上の数を渡してください"));
        }
        let conn = self.conn.unchecked_transaction()?;
        let (generation, last) = (generation(&conn)?, position(&conn)?);
        let mut all = Opened {
            data: json!({ "position": format!("{generation}:{last}"), "items": [] }),
            warnings: vec![],
            more: More {
                limited: 0,
                withheld: since.kinds.is_none().then_some(0),
                next: None,
            },
            shown: vec![],
        };
        let Some(after) = since.after else {
            return Ok(all);
        };
        let (of, after) = place(after).ok_or(OpenError::Invalid("位置の書き方が違います"))?;
        // 今より先の位置は、手で古いものに替えられたDBのもの
        if of != generation || after > last {
            return Err(OpenError::Resync);
        }
        let kinds = since.kinds.map(|all| {
            let names: Vec<_> = all.iter().map(|kind| kind.name()).collect();
            json!(names).to_string()
        });
        let sql = "SELECT seq, type, thread_id, first_turn, actor, op_id, at FROM changes
                   WHERE ?1 IS NULL OR type IN (SELECT value FROM json_each(?1)) ORDER BY seq";
        let mut read = conn.prepare(sql)?;
        let rows = read.query_map(params![kinds], |row| {
            let thread: String = row.get(2)?;
            let item = json!({
                "ref": format!("acz:thread/{thread}"), "type": row.get::<_, String>(1)?,
                "first_turn": row.get::<_, Option<i64>>(3)?, "source": null,
                "actor": actor(row.get(4)?), "op": row.get::<_, String>(5)?, "at": row.get::<_, String>(6)?,
            });
            Ok((row.get::<_, i64>(0)?.cast_unsigned(), thread, item))
        })?;
        // 値を求めるのは重いので、変化があるときだけ
        let mut shot = None;
        let (mut items, mut end, mut withheld) = (Vec::<Value>::new(), last, 0);
        for row in rows {
            let (seq, thread, item) = row?;
            // 参照だけでも、送れない会話があることが分かる。どのプロバイダにも送れなくなったことは、`index` には知らせる
            if reading.reader.is_ai() {
                if shot.is_none() {
                    shot = Some(Shot {
                        conn: &conn,
                        values: Known::read(&conn)?,
                        // 参照だけを返すので、要らない
                        unsure: None,
                        reading,
                    });
                }
                let seen = shot.as_ref().is_some_and(|shot| shot.shows(&thread));
                if !seen {
                    withheld += 1;
                    continue;
                }
            }
            if seq <= after {
                continue;
            }
            if items.len() as u64 >= since.limit {
                all.more.limited += 1;
                continue;
            }
            items.push(item);
            end = seq;
        }
        if all.more.limited == 0 {
            end = last;
        } else {
            all.more.next = Some(format!("{generation}:{end}"));
        }
        // 位置を変えて数えられないように、いつも全部の数
        all.more.withheld = all.more.withheld.map(|_| withheld);
        all.data = json!({ "position": format!("{generation}:{end}"), "items": items });
        Ok(all)
    }
}

impl Shot<'_> {
    /// 会話の参照を見せてよいか。消した会話は、値が失われているので、見せない
    fn shows(&self, thread: &str) -> bool {
        let erased = "SELECT 1 FROM threads WHERE id = ?1 AND deleted_at IS NOT NULL";
        let erased = self
            .conn
            .prepare_cached(erased)
            .and_then(|mut read| read.exists([thread]));
        erased.is_ok_and(|erased| !erased) && {
            let whole = self.values.thread(thread);
            whole.is_ok_and(|whole| self.allows(&whole))
        }
    }
}
