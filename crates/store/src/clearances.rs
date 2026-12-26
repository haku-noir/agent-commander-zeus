//! 利用者が見て渡してよいと許した範囲（`clearances`。9章「プロバイダを替えるとき」）。
//!
//! 効くかどうかは、値の計算が決める。許したときの「送れないわけ」を一緒に残し、今のわけがそれに収まる間だけ
//! 効く（[`compute`](acz_rules::compute)）。値が変わったときに終える仕組みは、持たない。
//!
//! 行が終わるのは、控えから戻したときだけ。会話を消すと、行も消える。

use std::collections::BTreeSet;

use acz_rules::{Clearance, Denial, Name, Provider, ThreadId, TurnNo};
use rusqlite::Connection;

use crate::StoreError;
use crate::values::{ranges, thread_id};

/// 保存する形の一つ。会話、Turnの番号、読んだものの名前。番号だけで、題や中身は入らない。
/// 会話の値は会話だけ、記録の足りないTurnは名前なし
type Kept = (u128, Option<u64>, Option<(u8, u128, u32)>);

/// 許したときの「送れないわけ」を、保存する文字にする
pub(crate) fn written(denials: &BTreeSet<Denial>) -> Result<String, StoreError> {
    let kept = |denial: &Denial| -> Kept {
        match *denial {
            Denial::Thread(thread) => (thread.0, None, None),
            Denial::Unrecorded(thread, turn) => (thread.0, Some(turn.0), None),
            Denial::Item(thread, turn, name) => {
                let name = (name.kind, name.row, name.part);
                (thread.0, Some(turn.0), Some(name))
            }
        }
    };
    Ok(serde_json::to_string(
        &denials.iter().map(kept).collect::<Vec<_>>(),
    )?)
}

/// 読めない形なら `None`
fn denials(text: &str) -> Option<BTreeSet<Denial>> {
    let kept: Vec<Kept> = serde_json::from_str(text).ok()?;
    let denial = |(thread, turn, name): Kept| {
        let thread = ThreadId(thread);
        match (turn.map(TurnNo), name) {
            (None, None) => Some(Denial::Thread(thread)),
            (Some(turn), None) => Some(Denial::Unrecorded(thread, turn)),
            (Some(turn), Some((kind, row, part))) => {
                Some(Denial::Item(thread, turn, Name { kind, row, part }))
            }
            (None, Some(_)) => None,
        }
    };
    kept.into_iter().map(denial).collect()
}

/// 終わっていない許し。今も効くかは、値の計算が決める
pub(crate) fn active(conn: &Connection) -> Result<Vec<Clearance>, StoreError> {
    let sql = "SELECT thread_id, provider, turns, denials FROM clearances WHERE ended_at IS NULL";
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([])?;
    let mut all = vec![];
    while let Some(row) = rows.next()? {
        // わけを読めない許しは、効かせない
        let Some(seen) = denials(&row.get::<_, String>(3)?) else {
            continue;
        };
        all.push(Clearance {
            thread: thread_id(&row.get::<_, String>(0)?),
            provider: Provider(row.get(1)?),
            turns: ranges(&row.get::<_, String>(2)?)?,
            seen: Some(seen),
        });
    }
    Ok(all)
}
