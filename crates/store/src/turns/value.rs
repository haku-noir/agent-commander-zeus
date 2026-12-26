//! 会話を、どのプロバイダに送ってよいか。利用者が決める値（docs/DETAIL.md 9章「値の付け方」）。

use acz_rules::ThreadId;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::names::id;
use super::places::item;
use super::with;
use super::{ChangeError, Standing};
use crate::db::{Reader, Writer};
use crate::follow::Known;
use crate::open::person;
use crate::values::{covers, to_rules};
use crate::{AiValue, Applied, OpenError, Operation, StoreError};

/// 会話の値
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadValue {
    /// 利用者が決めた値
    pub own: AiValue,
    /// 読んだ資料と、届いた依頼や返信の値も合わせたもの。`own` を緩めても、これより緩くはならない
    pub whole: AiValue,
}

impl Reader {
    /// 消した会話と、ない会話は `None`
    pub fn thread_value(&self, who: ThreadId) -> Result<Option<ThreadValue>, OpenError> {
        let me = id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let sql = "SELECT ai FROM threads WHERE id = ?1 AND deleted_at IS NULL";
        let own: Option<AiValue> = tx.query_row(sql, [&me], |row| row.get(0)).optional()?;
        let value = |own| {
            let whole = Known::read(&tx)?.thread(&me)?;
            Ok(ThreadValue { own, whole })
        };
        own.map(value).transpose()
    }
}

impl Writer {
    /// 利用者が、会話の値を決める。厳しくした分は、渡した先の会話へ、同じ操作として伝わる。緩めても、読んだ資料の値と、
    /// もう渡した先の値は、緩まない。**画面からだけ呼ぶ。** エージェントに緩めさせないため。保管した会話でも変えられる
    pub fn set_thread_value(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        value: &AiValue,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            if with::standing(tx.conn(), &me)? == Standing::Erased {
                return Err(ChangeError::NotThere("会話"));
            }
            let old = "SELECT ai FROM threads WHERE id = ?1";
            let old: AiValue = tx.conn().query_row(old, [&me], |row| row.get(0))?;
            // 前に厳しくした分が、まだ渡した先に届いていないうちに緩めると、届かないまま消える。渡した先を「送れない」と
            // 読んだ相手に、知らせないまま値が戻る
            if !covers(&to_rules(value), &to_rules(&old)) {
                tx.follow_all()?;
            }
            let conn = tx.conn();
            let sql = "UPDATE threads SET ai = ?2, rev = rev + 1 WHERE id = ?1 AND ai IS NOT ?2";
            if conn.execute(sql, params![me, value])? > 0 {
                // 前の見直しが残っていても、この会話の変化は、利用者のものとして知らせる
                let sql = "UPDATE value_moves SET op_id = ?2, actor = ?3 WHERE thread_id = ?1";
                let by = person(conn).map_err(|error| match error {
                    OpenError::Store(error) => ChangeError::from(error),
                    _ => StoreError::Damaged.into(),
                })?;
                conn.execute(sql, params![me, operation.id.to_string(), by])?;
            }
            let sql = "SELECT rev FROM threads WHERE id = ?1";
            let rev: i64 = conn.query_row(sql, [&me], |row| row.get(0))?;
            Ok(vec![item("thread", &me, Some(rev), false)])
        })
    }
}
