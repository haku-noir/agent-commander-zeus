//! 消した会話の値（docs/DETAIL.md 11章「会話を消すとき」）。
//!
//! 題と本文を消しても、AIに送ってよいかの値は残し、`acz resolve` の `lost` に付ける。消した会話を発端や根拠にした、
//! ほかの製品の記録が、緩い値のまま残らないようにするため。値の元（入力と、渡したもの）は消えるので、まだ決めていない
//! 値は、消す前に決めておく。
//!
//! 値を確かめられないまま消した会話は、番号を設定に覚え、値を付けない。確かめられない値を渡すと、送れなかったものが
//! 送れるように見えるため。

use acz_rules::combine;
use rusqlite::{Connection, OptionalExtension, params};

use crate::StoreError;
use crate::follow::{forget, read_by};
use crate::open::Range;
use crate::values;

/// 値を確かめられないまま消した会話の番号の、JSONの配列
const UNSURE: &str = "erased_unsure";

/// まだ送っていないTurnの値を決める。入力を外すか消す前に呼ぶ
pub(crate) fn settle(conn: &Connection, thread: &str) -> Result<(), StoreError> {
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order IS NULL";
    let mut read = conn.prepare_cached(sql)?;
    let unsent = read.query_map([thread], |row| row.get(0))?;
    let unsent: Vec<i64> = unsent.collect::<Result<_, _>>()?;
    for turn in unsent {
        let value = combine(&read_by(conn, thread, turn)?);
        values::tighten(conn, (thread, turn), &value, &value)?;
    }
    // 渡した先はない。残すと、消した会話を見直しに行く
    forget(conn, thread)
}

/// 値を確かめられないまま消したことを残す。控えから戻しても忘れないように、呼ぶ側が、印にも付ける
pub(crate) fn doubt(conn: &Connection, thread: &str, at: &str) -> Result<(), StoreError> {
    let sql = "INSERT INTO main.settings (key, value, updated_at) VALUES (?1, json_array(?2), ?3)
               ON CONFLICT DO UPDATE SET value = json_insert(value, '$[#]', ?2), updated_at = ?3";
    conn.execute(sql, params![UNSURE, thread, at])?;
    Ok(())
}

/// 値を確かめられないまま消したか。`db` は、つないであるDBの名前
pub(crate) fn is_doubted(conn: &Connection, db: &str, thread: &str) -> Result<bool, StoreError> {
    let sql = format!("SELECT value FROM {db}.settings WHERE key = ?1");
    let mut find = conn.prepare_cached(&sql)?;
    let known: Option<String> = find.query_row([UNSURE], |row| row.get(0)).optional()?;
    let Some(known) = known else {
        return Ok(false);
    };
    // 読めなければ、どの会話かが分からない
    let known: Option<Vec<String>> = serde_json::from_str(&known).ok();
    Ok(known.is_none_or(|known| known.iter().any(|one| one == thread)))
}

/// 消した会話の、範囲（なければ全体）に残っている値が、消した時のものか。失われたTurnが一つでもあれば偽
pub(crate) fn is_known(
    conn: &Connection,
    thread: &str,
    range: Option<&Range>,
) -> Result<bool, StoreError> {
    let (first, last) = range.map_or((1, i64::MAX), Range::ends);
    let sql = "SELECT NOT EXISTS (SELECT 1 FROM lost_turns WHERE thread_id = ?1 AND first <= ?3 AND last >= ?2)
                   AND NOT EXISTS (SELECT 1 FROM turns
                       WHERE thread_id = ?1 AND number BETWEEN ?2 AND ?3 AND ai IS NULL)";
    let whole: bool = conn.query_row(sql, params![thread, first, last], |row| row.get(0))?;
    Ok(whole && !is_doubted(conn, "main", thread)?)
}
