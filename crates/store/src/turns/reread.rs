//! WMHとKBPの、値の読み直し（docs/DETAIL.md 11章「値の読み直し」）。
//!
//! 値を決めるのは、いつも `resolve` の答え。`changes` の位置は、どの参照が変わったかを知るためだけに持つ。
//!
//! ACZを控えから戻すと、覚えている値は、控えの後に厳しくなった分を知らない。`feed_positions` の `generation` が、今のDBの
//! 世代と違う製品は、参照を全部開き直すまで「読み終えていない」とし、その間は、どの会話も送らない。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::ThreadId;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use super::names::{id, number};
use super::read::rows;
use super::with::{self, Notice};
use super::{TurnError, actors};
use crate::db::{Reader, Writer};
use crate::id::ms_of;
use crate::values::Traced;
use crate::{OutsideOrigin, StoreError};

/// `feed_positions` の、値のための読み方
const VALUES: &str = "visibility";

/// 一つの製品を、どこまで読み直したか
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rereading {
    /// `changes` の位置。まだ取っていないか、`changes` を扱えない製品なら `None`
    pub position: Option<String>,
    /// 控えから戻した後に、読み終えていないか
    pub done: bool,
    /// 最後に読み終えた時刻。一度も読み終えていなければ `None`
    pub at: Option<String>,
}

/// 参照が指す対象。箇所（`#sec=…` など）は見ない。KBPの `resolve` は、渡された箇所を付けたまま、値のファイルに書く
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Object {
    /// 版を除いたもの。Gitの文書（`git:<リポジトリ>@<コミット>:<道>`）では、コミットを除いたもの
    pub base: String,
    pub version: Option<String>,
}

impl Object {
    pub fn of(reference: &str) -> Self {
        let whole = reference.split('#').next().unwrap_or(reference);
        let git = || {
            let (repository, rest) = whole.strip_prefix("git:")?.split_once('@')?;
            let (commit, path) = rest.split_once(':')?;
            Some((format!("git:{repository}:{path}"), commit.to_owned()))
        };
        let plain = || {
            let (base, version) = whole.rsplit_once('@')?;
            let number = version.parse::<u64>().is_ok();
            number.then(|| (base.to_owned(), version.to_owned()))
        };
        match if whole.starts_with("git:") {
            git()
        } else {
            plain()
        } {
            Some((base, version)) => Self {
                base,
                version: Some(version),
            },
            None => Self {
                base: whole.into(),
                version: None,
            },
        }
    }

    /// 同じ対象の、同じ版か。どちらかの版が分からなければ、同じとみなす
    fn may_be(&self, other: &Self) -> bool {
        self.base == other.base
            && (self.version == other.version || self.version.is_none() || other.version.is_none())
    }
}

/// 残してある参照のうち、`reference` の対象を指すもの。JSONの配列で返す
pub(crate) fn spellings(conn: &Connection, reference: &str) -> Result<String, TurnError> {
    let sql = "SELECT ref FROM given_items WHERE ref NOTNULL
               UNION SELECT origin_ref FROM turn_inputs WHERE origin_ref NOTNULL
               UNION SELECT body ->> '$.ref' FROM notifications WHERE body ->> '$.ref' NOTNULL";
    let wanted = Object::of(reference);
    let mut all: Vec<String> = rows(conn, sql, [], |row| row.get(0))?;
    all.retain(|one| wanted.may_be(&Object::of(one)));
    Ok(json!(all).to_string())
}

/// 渡したものが、`?3` より後に読んだと言えるか。読んだのは、Turnができた後なので、Turnができた時刻と比べる。
/// `source_checked_at` は、開き直すたびに新しくなるので、使えない
pub(crate) const GIVEN_LATER: &str = "ifnull((SELECT created_at FROM turns
    WHERE (thread_id, number) = (given_items.thread_id, given_items.turn)) > ?3, 0)";
/// 届いた文が、`?3` より後に読んだと言えるか
pub(crate) const READ_LATER: &str = "ifnull(turn_inputs.read_at > ?3, 0)";

/// 比べられる時刻。形が違えば `None` で、どれも後とは言えないことになる
pub(crate) fn comparable(at: Option<&str>) -> Option<&str> {
    at.filter(|at| ms_of(at).is_some())
}

/// 会話 `who` の値の元に、復元や変更の後に、まだ確かめていないものがあるか。外した製品の分は、待たない
pub(super) fn is_unconfirmed(conn: &Connection, who: ThreadId) -> Result<bool, TurnError> {
    if let Some(unsure) = Unsure::read(conn)?
        && !unsure.talk(who)?.is_empty()
    {
        return Ok(true);
    }
    let mut unread = vec![];
    for product in actors::linked(conn)? {
        if !rereading(conn, &product)?.done {
            unread.push(product);
        }
    }
    if unread.is_empty() {
        return Ok(false);
    }
    let from = Traced::read(conn)?.turns(who, None)?;
    // WMHのほかの参照（旧い参照とGitの参照も）は、KBPが受ける
    let of = |one: &OutsideOrigin| match one.reference.starts_with("wmh:") {
        true => "wmh",
        false => "kbp",
    };
    Ok(from
        .iter()
        .any(|one| unread.iter().any(|name| name == of(one))))
}

fn rereading(conn: &Connection, product: &str) -> Result<Rereading, TurnError> {
    let sql = "SELECT position, generation IS (SELECT generation FROM meta), updated_at FROM feed_positions
               WHERE product = ?1 AND purpose = ?2";
    let mut find = conn.prepare_cached(sql)?;
    let found = find.query_row([product, VALUES], |row| {
        Ok(Rereading {
            position: row.get(0)?,
            done: row.get(1)?,
            at: row.get(2)?,
        })
    });
    let none = Rereading {
        position: None,
        done: true,
        at: None,
    };
    Ok(found.optional()?.unwrap_or(none))
}

impl Reader {
    /// 行がなければ、控えから戻したことがない
    pub fn rereading(&self, product: &str) -> Result<Rereading, TurnError> {
        rereading(&self.conn, product)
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

    /// この対象を渡したか、開いた会話とTurn。版が書いてあれば、その版と、版の分からないもの。`at` より後に読んだと言える
    /// ものは除く
    pub fn given_in(
        &self,
        reference: &str,
        at: Option<&str>,
    ) -> Result<BTreeSet<(String, i64)>, TurnError> {
        let sql = format!(
            "WITH own AS (SELECT value FROM json_each(?1))
             SELECT thread_id, turn FROM given_items
                 WHERE how <> 'omitted' AND ref IN own AND ?2 IS ?2 AND NOT {GIVEN_LATER}
             UNION SELECT thread_id, turn FROM turn_inputs WHERE origin_ref IN own AND NOT {READ_LATER}"
        );
        let own = spellings(&self.conn, reference)?;
        let values = params![own, None::<String>, comparable(at)];
        let all = rows(&self.conn, &sql, values, |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(all.into_iter().collect())
    }
}

impl Reader {
    /// 渡したか開いたものの、最後に覚えた題。利用者に示すときだけに使う
    pub fn last_title(&self, reference: &str) -> Result<Option<String>, TurnError> {
        let sql = "SELECT title FROM given_items WHERE ref = ?1 AND title NOTNULL
                   ORDER BY source_checked_at DESC LIMIT 1";
        let mut find = self.conn.prepare_cached(sql)?;
        Ok(find.query_row([reference], |row| row.get(0)).optional()?)
    }

    /// 復元や変更の後に、確かめ直せていない参照
    pub fn unsure_refs(&self, product: &str) -> Result<Vec<String>, TurnError> {
        let sql = "SELECT ref FROM unsure_refs WHERE product = ?1 ORDER BY ref";
        rows(&self.conn, sql, [product], |row| row.get(0))
    }

    /// 別プロセスからの読み取りでも、消去の確認中の文を渡さない
    pub fn erasing_products(&self) -> Result<Vec<String>, TurnError> {
        rows(
            &self.conn,
            "SELECT product FROM feed_positions WHERE purpose = 'erasing'",
            [],
            |row| row.get(0),
        )
    }

    /// 問い合わせ開始時の印。待つ間に同じ参照の新しい印が付くことがある
    pub fn pending_ids(&self) -> Result<Vec<(String, String)>, TurnError> {
        rows(&self.conn, "SELECT ref, id FROM unsure_refs", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
    }

    /// 変更を知ってから保留した印か。復元後の印と区別して知らせる
    pub fn pending_change(&self, refs: &[String]) -> Result<bool, TurnError> {
        let sql =
            "SELECT 1 FROM unsure_refs WHERE changed AND ref IN (SELECT value FROM json_each(?1))";
        Ok(self
            .conn
            .prepare_cached(sql)?
            .exists([json!(refs).to_string()])?)
    }

    /// 会話 `who` の値の元にある、確かめ直せていない参照と、その製品。ほかの会話から、依頼や返信で渡ったものも見る
    pub fn unsure_in(&self, who: ThreadId) -> Result<Vec<(String, String)>, TurnError> {
        let tx = self.conn.unchecked_transaction()?;
        match Unsure::read(&tx)? {
            Some(unsure) => unsure.talk(who),
            None => Ok(vec![]),
        }
    }
}

/// つないだ製品の、確かめ直せていない参照。値を尋ねられた範囲が、それを元に持つかを調べる
pub(crate) struct Unsure<'c> {
    conn: &'c Connection,
    /// 参照と製品
    refs: BTreeMap<String, String>,
    pub(crate) traced: Traced<'c>,
}

impl<'c> Unsure<'c> {
    /// 一つもなければ `None`。ふだんは、ここで終わる
    pub(crate) fn read(conn: &'c Connection) -> Result<Option<Self>, TurnError> {
        let linked = actors::linked(conn)?;
        let all = rows(conn, "SELECT ref, product FROM unsure_refs", [], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        // 外した製品の分は、待たない。つなぎ直せば、また数える
        let all = all
            .into_iter()
            .filter(|(_, product)| linked.contains(product));
        let refs: BTreeMap<_, _> = all.collect();
        if refs.is_empty() {
            return Ok(None);
        }
        let traced = Traced::read(conn)?;
        Ok(Some(Self { conn, refs, traced }))
    }

    pub(crate) fn contains(&self, reference: &str) -> bool {
        self.refs.contains_key(reference)
    }

    fn among(&self, all: Vec<OutsideOrigin>) -> Vec<(String, String)> {
        let of = |one: OutsideOrigin| self.refs.get_key_value(&one.reference);
        let of = all.into_iter().filter_map(of);
        of.map(|(reference, product)| (product.clone(), reference.clone()))
            .collect()
    }

    /// 会話の全体。担当を続けて写した現在地は、まだ渡していなくても、書いた会話の元を見る
    pub(crate) fn talk(&self, who: ThreadId) -> Result<Vec<(String, String)>, TurnError> {
        let mut own = self.traced.turns(who, None)?;
        let sql = "SELECT written_thread, written_turn FROM notes WHERE thread_id = ?1 ORDER BY version DESC LIMIT 1";
        let note = self.conn.query_row(sql, [id(who.0)], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<i64>>(1)?,
            ))
        });
        if let Some((Some(writer), Some(turn))) = note.optional()? {
            let writer = ThreadId(number(&writer)?);
            own.extend(self.traced.turns(writer, Some((turn, turn)))?);
        }
        let mut found = self.among(own);
        found.sort();
        found.dedup();
        Ok(found)
    }

    /// 会話のうち、この範囲のTurn。ほかの範囲が確かめ直せていなくても、数えない。製品が、この範囲の答えだけを待っていること
    /// があるため
    pub(crate) fn is_in_turns(&self, who: ThreadId, range: (i64, i64)) -> Result<bool, TurnError> {
        Ok(!self.among(self.traced.turns(who, Some(range))?).is_empty())
    }

    pub(crate) fn is_in_message(&self, message: &str) -> Result<bool, TurnError> {
        Ok(!self.among(self.traced.message(message)?).is_empty())
    }
}

impl Writer {
    /// 消去の確認は途中で落ちても、読み終えるまで続く
    pub fn checking_copies(&mut self, product: &str, checking: bool) -> Result<(), TurnError> {
        self.change(|tx| {
            if checking {
                let now = tx.now();
                tx.conn().execute("INSERT OR IGNORE INTO feed_positions (product,purpose,position,updated_at) VALUES (?1,'erasing','',?2)",params![product,now])?;
            } else {
                tx.conn().execute("DELETE FROM feed_positions WHERE product=?1 AND purpose='erasing'",[product])?;
            }
            Ok(())
        })
    }

    /// 通知を受けた参照を足す。ほかの印と読み終えた位置は動かさない
    pub fn pending_sources(&mut self, product: &str, refs: &[String]) -> Result<(), TurnError> {
        self.change(|tx| {
            for reference in refs {
                let id = tx.new_id().map_err(StoreError::from)?.to_string();
                let sql = "INSERT INTO unsure_refs (id, product, ref, at, changed) VALUES (?1, ?2, ?3, ?4, 1)
                           ON CONFLICT(ref) DO UPDATE SET id = excluded.id, at = excluded.at";
                let at = tx.now();
                tx.conn().execute(sql, params![id, product, reference, at])?;
            }
            Ok(())
        })
    }

    /// 問い合わせの前からある印だけを外す
    pub fn settle_ids(&mut self, ids: &[String]) -> Result<(), TurnError> {
        self.change(|tx| {
            tx.conn().execute(
                "DELETE FROM unsure_refs WHERE id IN (SELECT value FROM json_each(?1))",
                [json!(ids).to_string()],
            )?;
            Ok(())
        })
    }

    /// 値か、なくなったことが分かった参照を、確かめ直せていないものから外す
    pub fn no_longer_unsure(&mut self, all: &[String]) -> Result<(), TurnError> {
        let all = json!(all).to_string();
        self.change(|tx| {
            let sql = "DELETE FROM unsure_refs WHERE ref IN (SELECT value FROM json_each(?1))";
            tx.conn().execute(sql, [all])?;
            Ok(())
        })
    }

    /// 読み終えた所を残す。`done` なら、控えから戻した後の読み直しも終えた。`unsure` は、そのときに確かめられなかった参照の
    /// すべて。知らせと、一度に保存する
    pub fn reread_to(
        &mut self,
        product: &str,
        position: Option<&str>,
        done: bool,
        unsure: Option<&[String]>,
        notices: &[Notice],
    ) -> Result<(), TurnError> {
        self.change(|tx| {
            if let Some(unsure) = unsure {
                let sql = "DELETE FROM unsure_refs WHERE product = ?1 AND changed = 0";
                tx.conn().execute(sql, [product])?;
                for reference in unsure {
                    let (id, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
                    let sql = "INSERT INTO unsure_refs (id, product, ref, at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(ref) DO UPDATE SET changed = 0";
                    tx.conn().execute(sql, params![id, product, reference, at])?;
                }
            }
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
