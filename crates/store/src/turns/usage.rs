//! 使用量の合計。会話ごと、プロバイダごと、PCの暦の日ごと。
//!
//! プロバイダが知らせなかった値は、0として足さない。どれも分からなければ `None` のままにする。

use std::collections::BTreeMap;

use serde::Serialize;

use super::TurnError;
use crate::db::Reader;
use crate::local_day;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Total {
    /// 応答の数
    pub responses: u64,
    /// そのうち、入力か出力の数が分からない応答の数。合計には、分かる分だけが入っている
    pub unknown: u64,
    pub input_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    /// 会話のIDごと。消した会話は入れない（ほかの二つの合計には入る）
    pub threads: BTreeMap<String, Total>,
    pub providers: BTreeMap<String, Total>,
    /// `2026-12-26` の形の、PCの暦の日ごと
    pub days: BTreeMap<String, Total>,
}

fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        (a, b) => a.or(b),
    }
}

impl Total {
    fn add(&mut self, one: &Response) {
        self.responses += 1;
        self.unknown += u64::from(one.unknown);
        self.input_tokens = sum(self.input_tokens, one.tokens[0]);
        self.cached_tokens = sum(self.cached_tokens, one.tokens[1]);
        self.output_tokens = sum(self.output_tokens, one.tokens[2]);
    }
}

/// 一つのTurnの分
struct Response {
    thread: String,
    turn: i64,
    deleted: bool,
    provider: Option<String>,
    at: Option<String>,
    /// 入力、キャッシュ、出力
    tokens: [Option<u64>; 3],
    unknown: bool,
}

impl Totals {
    fn add(&mut self, one: &Response) {
        if !one.deleted {
            self.threads.entry(one.thread.clone()).or_default().add(one);
        }
        if let Some(provider) = &one.provider {
            self.providers.entry(provider.clone()).or_default().add(one);
        }
        // 応答中のTurnで、まだ何も知らされていなければ、日がない
        if let Some(at) = &one.at {
            let day = local_day(at).to_string();
            self.days.entry(day).or_default().add(one);
        }
    }
}

impl Reader {
    pub fn usage_totals(&self) -> Result<Totals, TurnError> {
        // 届いたTurnが、応答一つ。使用量の行は、一つのTurnに複数あり得る
        let sql = "SELECT t.thread_id, t.number, h.deleted_at IS NOT NULL,
                          ifnull(u.provider, s.provider), ifnull(u.at, t.ended_at),
                          u.input_tokens, u.cached_tokens, u.output_tokens
                   FROM turns AS t
                   JOIN threads AS h ON h.id = t.thread_id
                   LEFT JOIN sessions AS s ON s.id = t.session_id
                   LEFT JOIN usage_records AS u ON u.thread_id = t.thread_id AND u.turn = t.number
                   WHERE t.received_at IS NOT NULL
                   ORDER BY t.thread_id, t.number";
        let mut read = self.conn.prepare_cached(sql)?;
        let mut rows = read.query([])?;
        let mut totals = Totals::default();
        let mut last: Option<Response> = None;
        while let Some(row) = rows.next()? {
            let count = |at| -> rusqlite::Result<Option<u64>> {
                Ok(row.get::<_, Option<i64>>(at)?.map(i64::cast_unsigned))
            };
            let tokens = [count(5)?, count(6)?, count(7)?];
            let unknown = tokens[0].is_none() || tokens[2].is_none();
            let (thread, turn): (String, i64) = (row.get(0)?, row.get(1)?);
            match &mut last {
                Some(same) if same.turn == turn && same.thread == thread => {
                    for (total, more) in same.tokens.iter_mut().zip(tokens) {
                        *total = sum(*total, more);
                    }
                    same.unknown |= unknown;
                }
                _ => {
                    let next = Response {
                        thread,
                        turn,
                        deleted: row.get(2)?,
                        provider: row.get(3)?,
                        at: row.get(4)?,
                        tokens,
                        unknown,
                    };
                    if let Some(done) = last.replace(next) {
                        totals.add(&done);
                    }
                }
            }
        }
        if let Some(done) = last {
            totals.add(&done);
        }
        Ok(totals)
    }
}
