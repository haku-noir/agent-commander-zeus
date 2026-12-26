//! 利用者が見て渡してよいと許した範囲（`clearances`。9章「プロバイダを替えるとき」）。
//!
//! 許しは、利用者が見たものにだけ効く。許した後に、範囲の内容の元が新しく送れなくなったら終える。緩めただけでは
//! 終えない。終えた許しは戻らないので、もう一度確かめてもらう。
//!
//! 会話の値が厳しくなったときは、表のトリガーが終える。会話を消すと、許しの行も消える。

use acz_rules::{Clearance, Provider, TurnNo, Visibility};
use rusqlite::{Connection, params};

use crate::StoreError;
use crate::values::{ranges, thread_id};

/// 効いている許し
pub(crate) fn active(conn: &Connection) -> Result<Vec<Clearance>, StoreError> {
    let sql = "SELECT thread_id, provider, turns FROM clearances WHERE ended_at IS NULL";
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([])?;
    let mut all = vec![];
    while let Some(row) = rows.next()? {
        all.push(Clearance {
            thread: thread_id(&row.get::<_, String>(0)?),
            provider: Provider(row.get(1)?),
            turns: ranges(&row.get::<_, String>(2)?)?,
        });
    }
    Ok(all)
}

/// Turnの値か、Turnに足したものが、`before`（`None` はどこにも送れた）から `after` に変わる。
/// 新しく送れなくなるプロバイダの許しのうち、このTurnの内容が届きうるものを終える。
///
/// このTurnより後に応答したTurnは、このTurnの内容を引き継いでいるかもしれないので、それを含む許しも終える。
pub(crate) fn end_if_newly_denied(
    conn: &Connection,
    thread: &str,
    turn: i64,
    before: Option<&Visibility>,
    after: &Visibility,
) -> Result<(), StoreError> {
    let sql =
        "SELECT id, provider, turns FROM clearances WHERE thread_id = ?1 AND ended_at IS NULL";
    let mut find = conn.prepare_cached(sql)?;
    let found = find.query_map([thread], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let found = found.collect::<Result<Vec<_>, _>>()?;
    for (clearance, provider, turns) in found {
        let to = Provider(provider);
        if !before.is_none_or(|value| value.allows(&to)) || after.allows(&to) {
            continue;
        }
        // 応答した順が分からなければ、終える側にする
        let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND ifnull(answer_order >=
                       (SELECT answer_order FROM turns WHERE thread_id = ?1 AND number = ?2), 1)";
        let turns = ranges(&turns)?;
        let mut later = conn.prepare_cached(sql)?;
        let mut rows = later.query(params![thread, turn])?;
        let mut reaches = false;
        while let Some(row) = rows.next()? {
            reaches |= turns.contains(TurnNo(row.get::<_, i64>(0)?.cast_unsigned()));
        }
        if reaches {
            let sql = "UPDATE clearances SET ended_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                       end_reason = '元が厳しくなった' WHERE id = ?1";
            conn.execute(sql, [clearance])?;
        }
    }
    Ok(())
}
