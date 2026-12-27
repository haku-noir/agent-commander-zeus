//! 送らない場所（`path_rules`）を、利用者が画面で足し、直し、外す（docs/DETAIL.md 9章）。**画面からだけ呼ぶ。** 外すと、
//! エージェントが読めるようになるため。
//!
//! 許可の判断は、問い合わせのたびにこの表を読むので、直した規則は、次の道具の呼び出しから効く。前に読んだ会話の値は、
//! 厳しくした分だけ、次の準備と切替で追いつく（[`super::guarded`]）。

use acz_os_platform::workspace_path_key;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::ChangeError;

use crate::db::{Reader, WriteTx, Writer};
use crate::redact::within;
use crate::{AiValue, Applied, Item, Operation, StoreError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PathRule {
    pub path: String,
    pub ai: AiValue,
    pub added_at: String,
}

/// 作業フォルダが、場所と重なる会話
#[derive(Debug, Clone, Serialize)]
pub struct NearTalk {
    pub id: String,
    pub title: Option<String>,
    pub provider: Option<String>,
    /// 利用者が会話に付けた値
    pub own: AiValue,
}

/// ある場所の周り
#[derive(Debug, Clone, Serialize)]
pub struct NearPlace {
    /// この場所の、今の規則
    pub rule: Option<PathRule>,
    /// この場所を中に含む、上の規則。この場所を外しても緩めても、残る
    pub above: Vec<PathRule>,
    /// 作業フォルダが、この場所の中にある会話
    pub inside: Vec<NearTalk>,
    /// 作業フォルダが、この場所を中に含む会話
    pub around: Vec<NearTalk>,
}

/// 照合キーの順
fn all(conn: &Connection) -> Result<Vec<(String, PathRule)>, StoreError> {
    let sql = "SELECT path_key, path, ai, added_at FROM path_rules ORDER BY path_key";
    let mut read = conn.prepare(sql)?;
    let found = read.query_map([], |row| {
        let rule = PathRule {
            path: row.get(1)?,
            ai: row.get(2)?,
            added_at: row.get(3)?,
        };
        Ok((row.get(0)?, rule))
    })?;
    Ok(found.collect::<Result<_, _>>()?)
}

impl Reader {
    pub fn path_rules(&self) -> Result<Vec<PathRule>, StoreError> {
        Ok(all(&self.conn)?.into_iter().map(|(_, rule)| rule).collect())
    }

    /// `path` は、リンクを解いた場所か、登録してある場所
    pub fn near_place(&self, path: &str) -> Result<NearPlace, StoreError> {
        let key = workspace_path_key(path);
        let tx = self.conn.unchecked_transaction()?;
        let (mut rule, mut above) = (None, vec![]);
        for (other, found) in all(&tx)? {
            if other == key {
                rule = Some(found);
            } else if within(&key, &other) {
                above.push(found);
            }
        }
        let sql = "SELECT t.id, t.title, t.provider, t.ai, w.path_key FROM threads AS t
                   JOIN workspaces AS w ON w.id = t.workspace_id
                   WHERE t.deleted_at IS NULL AND t.archived_at IS NULL ORDER BY t.created_at, t.id";
        let mut read = tx.prepare(sql)?;
        let mut found = read.query([])?;
        let (mut inside, mut around) = (vec![], vec![]);
        while let Some(row) = found.next()? {
            let work: String = row.get(4)?;
            let talk = NearTalk {
                id: row.get(0)?,
                title: row.get(1)?,
                provider: row.get(2)?,
                own: row.get(3)?,
            };
            if within(&work, &key) {
                inside.push(talk);
            } else if within(&key, &work) {
                around.push(talk);
            }
        }
        Ok(NearPlace {
            rule,
            above,
            inside,
            around,
        })
    }
}

/// 今の値が `seen` のときだけ通す。ほかの画面で直した規則を、知らずに緩めないため
fn expect(tx: &WriteTx<'_>, key: &str, seen: Option<&AiValue>) -> Result<(), ChangeError> {
    let sql = "SELECT ai FROM path_rules WHERE path_key = ?1";
    let now: Option<AiValue> = tx
        .conn()
        .query_row(sql, [key], |row| row.get(0))
        .optional()?;
    match now.as_ref() == seen {
        true => Ok(()),
        false => Err(ChangeError::Stale),
    }
}

impl Writer {
    /// 足すか、値を直す。`path` は、リンクを解いた場所。`seen` は、画面が見ていた値で、まだない場所なら `None`
    pub fn set_path_rule(
        &mut self,
        operation: &Operation<'_>,
        path: &str,
        ai: &AiValue,
        seen: Option<&AiValue>,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let key = workspace_path_key(path);
            expect(tx, &key, seen)?;
            let sql =
                "INSERT INTO path_rules (path_key, path, ai, added_at) VALUES (?1, ?2, ?3, ?4)
                       ON CONFLICT DO UPDATE SET ai = ?3";
            let at = tx.now();
            tx.conn().execute(sql, params![key, path, ai, at])?;
            Ok::<_, ChangeError>(Vec::<Item>::new())
        })
    }

    pub fn remove_path_rule(
        &mut self,
        operation: &Operation<'_>,
        path: &str,
        seen: &AiValue,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let key = workspace_path_key(path);
            expect(tx, &key, Some(seen))?;
            let sql = "DELETE FROM path_rules WHERE path_key = ?1";
            tx.conn().execute(sql, [&key])?;
            Ok::<_, ChangeError>(Vec::<Item>::new())
        })
    }
}
