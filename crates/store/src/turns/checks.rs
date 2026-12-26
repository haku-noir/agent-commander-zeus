//! pushの検査の設定（docs/DETAIL.md 10章）。作者欄で許すメールアドレス、尋ねてよいホスト、探す語。
//! 変えるのは、利用者だけ。
//!
//! 探す語は、この表のほか、どこにも出さない（ACZ-33）。誤りには、何番目かだけを書く。

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use super::places::{item, write_setting};
use super::read::rows;
use super::{ChangeError, TurnError};
use crate::db::{Reader, Writer};
use crate::{Applied, Item, Operation, StoreError, Ulid};

/// 検査のたびに、全部の語から探す式を作る。英字の語は、数の2乗に近い重さになる
pub const MOST_WORDS: usize = 1000;
/// 参照に使う名前
const WORD: &str = "scan_word";

/// 文字の一覧を持つ設定
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckList {
    /// 作者欄で許したメールアドレス
    Addresses,
    /// 利用者が足した、知っているホスト
    Hosts,
}

impl CheckList {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Addresses => "allowed_addresses",
            Self::Hosts => "push_hosts",
        }
    }
}

/// 足す語
#[derive(Clone, PartialEq, Eq)]
pub struct NewWord {
    /// ほかの人の動画に由来する語なら真。偽なら、利用者の名前など
    pub video: bool,
    pub word: String,
}

impl std::fmt::Debug for NewWord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut shown = f.debug_struct("NewWord");
        shown.field("video", &self.video).finish_non_exhaustive()
    }
}

/// 探す語の一行。語そのものは返さない
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WordRow {
    pub id: String,
    /// `personal`、`video`
    pub kind: String,
    pub added_at: String,
}

fn kind(video: bool) -> &'static str {
    if video { "video" } else { "personal" }
}

/// なければ空
pub(super) fn list(conn: &Connection, which: CheckList) -> Result<Vec<String>, TurnError> {
    let sql = "SELECT value FROM settings WHERE key = ?1";
    let mut read = conn.prepare_cached(sql)?;
    let value: Option<String> = read.query_row([which.key()], |row| row.get(0)).optional()?;
    let list = value.map(|value| serde_json::from_str::<Option<_>>(&value));
    Ok(list
        .transpose()
        .map_err(StoreError::from)?
        .flatten()
        .unwrap_or_default())
}

impl Reader {
    pub fn check_list(&self, which: CheckList) -> Result<Vec<String>, TurnError> {
        list(&self.conn, which)
    }

    /// 足した順
    pub fn scan_words(&self) -> Result<Vec<WordRow>, TurnError> {
        let sql = "SELECT id, kind, added_at FROM scan_words ORDER BY id";
        rows(&self.conn, sql, [], |row| {
            Ok(WordRow {
                id: row.get(0)?,
                kind: row.get(1)?,
                added_at: row.get(2)?,
            })
        })
    }
}

impl Writer {
    /// もうあるものは、そのままにする。書き方は、呼ぶ側がそろえておく
    pub fn add_to_checks(
        &mut self,
        operation: &Operation<'_>,
        which: CheckList,
        new: &[String],
    ) -> Result<Applied, TurnError> {
        self.apply(operation, |tx| {
            let before = list(tx.conn(), which)?;
            let mut after = [&before, new].concat();
            after.sort();
            after.dedup();
            if after != before {
                write_setting(tx, which.key(), &json!(after))?;
            }
            Ok(vec![])
        })
    }

    pub fn remove_from_checks(
        &mut self,
        operation: &Operation<'_>,
        which: CheckList,
        old: &str,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let mut all = list(tx.conn(), which)?;
            let before = all.len();
            all.retain(|one| one != old);
            if all.len() == before {
                return Err(ChangeError::NotThere(match which {
                    CheckList::Addresses => "アドレス",
                    CheckList::Hosts => "ホスト",
                }));
            }
            write_setting(tx, which.key(), &json!(all))?;
            Ok(vec![])
        })
    }

    /// 探す語を、まとめて足す。一つでも足せなければ、何も足さない。結果は、渡した順に並べる。もうある語なら、その行を返す。
    ///
    /// 操作IDの記録の照合値は、語を消した後も残り、短い語なら当てられるので、語を入れずに、種類の並びだけから作る。
    /// 送り直しの内容は、その操作で足した行の語と比べる。行を消した後は、比べられない
    pub fn add_scan_words(
        &mut self,
        id: Ulid,
        caller: &str,
        new: &[NewWord],
    ) -> Result<Applied, ChangeError> {
        let kinds: Value = new.iter().map(|one| kind(one.video)).collect();
        let operation = Operation {
            id,
            name: "add_scan_words",
            caller,
            input: &kinds,
        };
        let done = self.apply(&operation, |tx| {
            let count = "SELECT count(*) FROM scan_words";
            let before: i64 = tx.conn().query_row(count, [], |row| row.get(0))?;
            let at = tx.now();
            let mut items = vec![];
            for (place, one) in new.iter().enumerate() {
                let sql = "SELECT id, kind FROM scan_words WHERE word = ?1";
                let known = tx.conn().query_row(sql, [&one.word], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                });
                if let Some((known, of)) = known.optional()? {
                    if of != kind(one.video) {
                        return Err(ChangeError::OtherKind { at: place });
                    }
                    items.push(item(WORD, &known, None, false));
                    continue;
                }
                let me = tx.new_id().map_err(StoreError::from)?.to_string();
                tx.conn().execute(
                    "INSERT INTO scan_words (id, kind, word, added_at) VALUES (?1, ?2, ?3, ?4)",
                    params![me, kind(one.video), one.word, at],
                )?;
                items.push(item(WORD, &me, None, true));
            }
            let after: i64 = tx.conn().query_row(count, [], |row| row.get(0))?;
            if after > before && after > MOST_WORDS as i64 {
                return Err(ChangeError::TooManyWords {
                    now: before.unsigned_abs(),
                });
            }
            Ok(items)
        })?;
        if let Applied::Again(items) = &done {
            for (item, one) in items.iter().zip(new) {
                if self.scan_word_differs(item, &one.word)? {
                    return Err(StoreError::OpMismatch.into());
                }
            }
        }
        Ok(done)
    }

    /// その行が残っていて、語が違う
    fn scan_word_differs(&self, item: &Item, word: &str) -> Result<bool, TurnError> {
        let id = item.reference.rsplit('/').next().unwrap_or_default();
        let sql = "SELECT 1 FROM scan_words WHERE id = ?1 AND word <> ?2";
        Ok(self.conn.prepare_cached(sql)?.exists([id, word])?)
    }

    pub fn remove_scan_word(
        &mut self,
        operation: &Operation<'_>,
        word: Ulid,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = word.to_string();
            let sql = "DELETE FROM scan_words WHERE id = ?1";
            if tx.conn().execute(sql, [&me])? == 0 {
                return Err(ChangeError::NotThere("探す語"));
            }
            Ok(vec![Item {
                state: Some("removed".into()),
                ..item(WORD, &me, None, false)
            }])
        })
    }
}
