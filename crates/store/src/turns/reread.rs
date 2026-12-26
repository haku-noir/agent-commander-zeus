//! WMHとKBPの、値の読み直し（docs/DETAIL.md 11章「値の読み直し」）。
//!
//! 値を決めるのは、いつも `resolve` の答え。`changes` の位置は、どの参照が変わったかを知るためだけに持つ。
//!
//! ACZを控えから戻すと、覚えている値は、控えの後に厳しくなった分を知らない。`feed_positions` の `generation` が、今のDBの
//! 世代と違う製品は、参照を全部開き直すまで「読み終えていない」とし、その間は、どの会話も送らない。

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};

use super::read::rows;
use super::with::{self, Notice};
use super::{TurnError, actors};
use crate::OutsideOrigin;
use crate::db::{Reader, Writer};

/// `feed_positions` の、値のための読み方
const VALUES: &str = "visibility";

/// 一つの製品を、どこまで読み直したか
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rereading {
    /// `changes` の位置。まだ取っていないか、`changes` を扱えない製品なら `None`
    pub position: Option<String>,
    /// 控えから戻した後に、読み終えていないか
    pub done: bool,
}

/// 版を除いた参照
pub fn base_of(reference: &str) -> &str {
    match reference.rsplit_once('@') {
        Some((base, version)) if version.parse::<u64>().is_ok() => base,
        _ => reference,
    }
}

impl Reader {
    /// 行がなければ、控えから戻したことがない
    pub fn rereading(&self, product: &str) -> Result<Rereading, TurnError> {
        let sql = "SELECT position, generation IS (SELECT generation FROM meta) FROM feed_positions
                   WHERE product = ?1 AND purpose = ?2";
        let mut find = self.conn.prepare_cached(sql)?;
        let found = find.query_row([product, VALUES], |row| {
            Ok(Rereading {
                position: row.get(0)?,
                done: row.get(1)?,
            })
        });
        let none = Rereading {
            position: None,
            done: true,
        };
        Ok(found.optional()?.unwrap_or(none))
    }

    /// つないである製品のうち、控えから戻した後に、まだ読み終えていないもの
    pub fn unread_products(&self) -> Result<Vec<String>, TurnError> {
        let mut unread = vec![];
        for product in actors::linked(&self.conn)? {
            if !self.rereading(&product)?.done {
                unread.push(product);
            }
        }
        Ok(unread)
    }

    /// どの会話かを問わず、覚えている値の元になった、`product` の対象のすべて。旧い参照とGitの参照は、KBPが受ける
    pub fn outside_refs(&self, product: &str) -> Result<Vec<OutsideOrigin>, TurnError> {
        let sql = "SELECT ref, max(at) FROM (
                       SELECT ref, source_checked_at AS at FROM given_items
                           WHERE how <> 'omitted' AND ref IS NOT NULL
                       UNION ALL SELECT origin_ref, source_checked_at FROM turn_inputs WHERE origin_ref IS NOT NULL
                       UNION ALL SELECT task_ref || iif(task_version = 0, '', '@' || task_version), source_checked_at
                           FROM messages WHERE task_ref IS NOT NULL)
                   WHERE ref NOT GLOB 'acz:*' AND (ref GLOB 'wmh:*') = (?1 = 'wmh') GROUP BY ref";
        rows(&self.conn, sql, [product], |row| {
            Ok(OutsideOrigin {
                reference: row.get(0)?,
                checked_at: row.get(1)?,
            })
        })
    }

    /// この対象を渡したか、開いた会話とTurn。版が書いてあれば、その版と、版の分からないもの
    pub fn given_in(&self, reference: &str) -> Result<BTreeSet<(String, i64)>, TurnError> {
        let sql = "SELECT thread_id, turn FROM given_items
                       WHERE how <> 'omitted' AND (ref IN (?1, ?2) OR (?1 = ?2 AND ref GLOB ?2 || '@*'))
                   UNION SELECT thread_id, turn FROM turn_inputs
                       WHERE origin_ref IN (?1, ?2) OR (?1 = ?2 AND origin_ref GLOB ?2 || '@*')";
        let base = base_of(reference);
        let all = rows(&self.conn, sql, [reference, base], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(all.into_iter().collect())
    }
}

impl Writer {
    /// 読み終えた所を残す。`done` なら、控えから戻した後の読み直しも終えた。知らせと、一度に保存する
    pub fn reread_to(
        &mut self,
        product: &str,
        position: Option<&str>,
        done: bool,
        notices: &[Notice],
    ) -> Result<(), TurnError> {
        self.change(|tx| {
            let sql = "INSERT INTO feed_positions (product, purpose, position, generation, updated_at)
                       VALUES (?1, ?2, ?3, iif(?4, (SELECT generation FROM meta), NULL), ?5)
                       ON CONFLICT DO UPDATE SET position = excluded.position, updated_at = excluded.updated_at,
                           generation = ifnull(excluded.generation, generation)";
            let now = tx.now();
            tx.conn()
                .execute(sql, params![product, VALUES, position, done, now])?;
            for notice in notices {
                with::notify(tx, notice)?;
            }
            Ok(())
        })
    }
}
