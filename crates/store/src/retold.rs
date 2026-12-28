//! 控えの後に消したことと、厳しくしたことを、戻したDBの `acz changes` に書き足す（docs/DETAIL.md 11章「ACZを戻すとき」、
//! 製品間の約束5章）。
//!
//! 戻した控えに、会話やTurnがもうなくても、まだ受け取っていない製品が、写しを消し、送るのを止められるようにする。番号を
//! 示せなければ `NULL`（会話の全部）。会話もTurnも残っているものは、当て直した値から、[`crate::follow`] が知らせる。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;
use serde_json::Value;

use crate::StoreError;
use crate::marks::{Mark, tightened};
use crate::reapply::Fix;

/// 知らせる `visibility`。会話ごとに、いちばん後のもの
struct Told {
    op: Option<String>,
    actor: Option<String>,
    at: String,
    /// 前に戻したときに書き足したものか、伝え終えていないもの。もう調べられないので、いつも知らせる
    sure: bool,
}

impl Fix<'_> {
    /// 変化の続きに足し、足した後の位置を返す。更新番号と、失われた番号を決めた後に呼ぶ
    pub(crate) fn tell_others(&mut self, marks: &[Mark]) -> Result<Option<u64>, StoreError> {
        let redacted = self.tell_redacted()?;
        Ok(self.tell_tightened(marks)?.or(redacted))
    }

    /// 控えにある分は、もう知らせてある。消した会話の分も出す。`lost` と分かるだけでは、写しは残るため
    fn tell_redacted(&self) -> Result<Option<u64>, StoreError> {
        let mut last = None;
        for one in &self.fixed.redactions {
            for (thread, first) in &one.talks {
                let sql = "INSERT INTO main.changes (type, thread_id, first_turn, actor, op_id, at)
                           SELECT 'redacted', ?1, (SELECT number FROM main.turns WHERE thread_id = ?1 AND number = ?2),
                               ?3, ?4, ?5
                           WHERE NOT EXISTS (
                               SELECT 1 FROM main.changes WHERE type = 'redacted' AND op_id = ?4 AND thread_id = ?1)";
                let values = params![thread, first, one.by, one.op, one.at];
                if self.copy.execute(sql, values)? > 0 {
                    last = Some(self.copy.last_insert_rowid().cast_unsigned());
                }
            }
        }
        Ok(last)
    }

    fn tell_tightened(&mut self, marks: &[Mark]) -> Result<Option<u64>, StoreError> {
        let mut all = match self.seen {
            true => self.tightened_now()?,
            false => BTreeMap::new(),
        };
        // 最新のDBがあれば、変えたことは、すべてそこにある。印では、初めからの制限と見分けられない
        if !self.now {
            for thread in self.tightened_in(marks)? {
                all.entry(thread).or_insert_with(|| self.unknown());
            }
        }
        let mut last = None;
        for (thread, one) in all {
            let op = match one.op {
                Some(op) => op,
                None => self.ids.next()?.to_string(),
            };
            let sql = "INSERT INTO main.changes (type, thread_id, actor, op_id, at) VALUES ('visibility', ?1, ?2, ?3, ?4)";
            self.copy
                .execute(sql, params![thread, one.actor, op, one.at])?;
            last = Some(self.copy.last_insert_rowid().cast_unsigned());
        }
        Ok(last)
    }

    /// 厳しくしたことだけが分かり、いつ、だれがしたかは分からない
    fn unknown(&self) -> Told {
        Told {
            op: None,
            actor: None,
            at: self.at.to_owned(),
            sure: true,
        }
    }

    /// 今のDBの知らせのうち、控えになく、会話かTurnが失われるもの
    fn tightened_now(&self) -> Result<BTreeMap<String, Told>, StoreError> {
        let mut all: BTreeMap<String, Told> = BTreeMap::new();
        let mut read = self.copy.prepare(
            "SELECT thread_id, op_id, actor, at, first_turn IS NULL FROM now.changes
             WHERE type = 'visibility' AND (thread_id, op_id, at) NOT IN (
                 SELECT thread_id, op_id, at FROM main.changes WHERE type = 'visibility')
             ORDER BY seq",
        )?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let thread: String = row.get(0)?;
            let sure = row.get(4)? || all.get(&thread).is_some_and(|before| before.sure);
            let told = Told {
                op: row.get(1)?,
                actor: row.get(2)?,
                at: row.get(3)?,
                sure,
            };
            all.insert(thread, told);
        }
        // 渡した先として、これから厳しくするはずだったもの
        let mut read = self
            .copy
            .prepare("SELECT DISTINCT thread_id FROM now.value_moves")?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            all.entry(row.get(0)?)
                .or_insert_with(|| self.unknown())
                .sure = true;
        }
        let mut kept = BTreeMap::new();
        for (thread, one) in all {
            if self.loses(&thread, one.sure)? {
                kept.insert(thread, one);
            }
        }
        Ok(kept)
    }

    /// 会話 `thread` の、値に制限のあるものが、控えにないか。`sure` なら、値は問わない。すべて送れるなら、厳しくした後に
    /// 緩め直したもので、知らせない
    fn loses(&self, thread: &str, sure: bool) -> Result<bool, StoreError> {
        let there = "SELECT 1 FROM main.threads WHERE id = ?1";
        let there = self.copy.prepare_cached(there)?.exists([thread])?;
        let mut read = self.copy.prepare_cached(
            "SELECT ai FROM now.turns WHERE thread_id = ?1 AND answer_order NOTNULL
                 AND number NOT IN (SELECT number FROM main.turns WHERE thread_id = ?1)",
        )?;
        let lost = read.query_map([thread], |row| row.get(0))?;
        let mut values: Vec<Option<String>> = lost.collect::<Result<_, _>>()?;
        if sure {
            // 前に戻したときに失われたTurnは、今のDBにもない
            let lost = "SELECT 1 FROM main.lost_turns WHERE thread_id = ?1
                        UNION ALL SELECT 1 FROM now.lost_turns WHERE thread_id = ?1";
            return Ok(!there
                || !values.is_empty()
                || self.copy.prepare_cached(lost)?.exists([thread])?);
        }
        if there && values.is_empty() {
            return Ok(false);
        }
        // 使うときの値には、会話の値も入る。会話を消しても、値は残っている
        let own = "SELECT ai FROM now.threads WHERE id = ?1";
        let mut own = self.copy.prepare_cached(own)?;
        let own = own.query_map([thread], |row| row.get(0))?;
        values.extend(own.collect::<Result<Vec<Option<String>>, _>>()?);
        Ok(values.iter().any(|one| {
            let read = one.as_ref().and_then(|text| text.parse().ok());
            read.is_none_or(|value| tightened(None, &value))
        }))
    }

    /// 印のうち、会話かTurnが失われるもの
    fn tightened_in(&self, marks: &[Mark]) -> Result<BTreeSet<String>, StoreError> {
        let mut lost = self.copy.prepare(
            "SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM main.threads WHERE id = ?1)
                 OR iif(?2 IS NULL, EXISTS (SELECT 1 FROM main.lost_turns WHERE thread_id = ?1),
                        NOT EXISTS (SELECT 1 FROM main.turns WHERE thread_id = ?1 AND number = ?2))",
        )?;
        let mut all = BTreeSet::new();
        for mark in marks {
            let Mark::Value { table, row, .. } = mark else {
                continue;
            };
            let turn = match table.as_str() {
                "threads" => None,
                "turns" => row.get(1).and_then(Value::as_i64),
                // 渡したもの、入力、依頼の値は、同じ保存で、Turnの値にも入る
                _ => continue,
            };
            let Some(thread) = row.first().and_then(Value::as_str) else {
                continue;
            };
            if lost.exists(params![thread, turn])? {
                all.insert(thread.to_owned());
            }
        }
        Ok(all)
    }
}
