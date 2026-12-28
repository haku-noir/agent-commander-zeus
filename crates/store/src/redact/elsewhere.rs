//! 同じ文字列を、WMH、KBP、ACZから消す操作の様子（docs/DETAIL.md 11章「秘密を消す」）。
//!
//! 文字列も、その照合値も受けない。わけに文字列が入っていないことは、呼ぶ側が先に確かめる。

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::db::{Reader, Writer};
use crate::{StoreError, TurnError, Ulid};

/// 覚えている消去を、一度に返す数
const SHOWN: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideState {
    /// まだ呼んでいない
    Waiting,
    /// 行われたか分からない
    Unknown,
    Done,
    /// 消したが、残っている所がある
    Pending,
    /// 見せた時と違うので、何も消していない
    Changed,
    /// 断られた。何も消していない
    Refused,
}

impl SideState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Unknown => "unknown",
            Self::Done => "done",
            Self::Pending => "pending",
            Self::Changed => "changed",
            Self::Refused => "refused",
        }
    }
}

/// 一つの製品の分
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErasingSide {
    pub product: String,
    pub state: String,
    /// 初めに見せた件数
    pub shown: Option<u64>,
    pub result: Option<Value>,
    pub updated_at: String,
}

impl ErasingSide {
    pub fn is_done(&self) -> bool {
        self.state == SideState::Done.name()
    }

    /// 終わって、疑いもない
    fn is_clean(&self) -> bool {
        let doubted = |result: &Value| {
            let marked = |key| !matches!(result[key], Value::Null | Value::Bool(false));
            ["again", "unchecked", "unsure"].into_iter().any(marked)
        };
        self.is_done() && !self.result.as_ref().is_some_and(doubted)
    }

    /// 残っているかもしれないと知って、利用者が閉じた
    pub fn is_closed(&self) -> bool {
        self.result
            .as_ref()
            .is_some_and(|one| one["closed"] == true)
    }
}

/// 消した回数。減ることはない。控えから戻すと変わるが、そのときは世代も変わる
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Erasures {
    /// 利用者が文字列を消した回数。何も当たらなかったものと、ほかの製品にだけあったものも入る
    pub words: i64,
    /// 中身がなくなった回数。会話を消したとき、WMHとKBPで消されて写しを消したときも
    pub places: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Everywhere {
    pub op: String,
    pub reason: String,
    pub at: String,
    /// 消す順
    pub products: Vec<ErasingSide>,
}

impl Reader {
    /// 新しい順
    pub fn everywhere(&self) -> Result<Vec<Everywhere>, TurnError> {
        self.erasing("WHERE op_id IN (SELECT DISTINCT op_id FROM erasures_elsewhere ORDER BY op_id DESC LIMIT ?1)", SHOWN.to_string())
    }

    /// 消した回数。画面が、前に読んだものを捨てて読み直すかを決める
    pub fn erased(&self) -> Result<Erasures, TurnError> {
        let sql = "SELECT (SELECT count(*) FROM requests WHERE operation = 'redact'),
                       (SELECT count(*) FROM erasures) + (SELECT count(*) FROM changes WHERE type = 'lost')";
        let read = |row: &rusqlite::Row<'_>| {
            Ok(Erasures {
                words: row.get(0)?,
                places: row.get(1)?,
            })
        };
        Ok(self.conn.query_row(sql, [], read)?)
    }

    /// ACZの中の消去が、この操作IDで確定しているか。何も当たらなかったものも覚えている
    pub fn has_redacted(&self, op: Ulid) -> Result<bool, TurnError> {
        let sql = "SELECT 1 FROM requests WHERE op_id = ?1";
        Ok(self.conn.prepare_cached(sql)?.exists([op.to_string()])?)
    }

    pub fn everywhere_of(&self, op: Ulid) -> Result<Option<Everywhere>, TurnError> {
        Ok(self.erasing("WHERE op_id = ?1", op.to_string())?.pop())
    }

    /// 添付の保存した名前と、置いた会話。消すかを選ぶ利用者に示す
    pub fn attachment_place(
        &self,
        id: &str,
    ) -> Result<Option<(String, Option<String>)>, TurnError> {
        let sql = "SELECT name, thread_id FROM attachments WHERE id = ?1";
        let found = self
            .conn
            .query_row(sql, [id], |row| Ok((row.get(0)?, row.get(1)?)));
        Ok(found.optional()?)
    }

    fn erasing(&self, only: &str, with: String) -> Result<Vec<Everywhere>, TurnError> {
        let sql = format!(
            "SELECT op_id, reason, at, product, state, shown, result, updated_at FROM erasures_elsewhere {only}
             ORDER BY at DESC, op_id DESC, product = 'acz', product = 'kbp'"
        );
        let mut read = self.conn.prepare_cached(&sql)?;
        let mut rows = read.query([with])?;
        let mut all: Vec<Everywhere> = vec![];
        while let Some(row) = rows.next()? {
            let op: String = row.get(0)?;
            let result: Option<String> = row.get(6)?;
            let result = result.map(|text| serde_json::from_str(&text));
            let side = ErasingSide {
                product: row.get(3)?,
                state: row.get(4)?,
                shown: row.get::<_, Option<i64>>(5)?.map(i64::unsigned_abs),
                result: result.transpose().map_err(StoreError::from)?,
                updated_at: row.get(7)?,
            };
            match all.last_mut().filter(|last| last.op == op) {
                Some(last) => last.products.push(side),
                None => all.push(Everywhere {
                    op,
                    reason: row.get(1)?,
                    at: row.get(2)?,
                    products: vec![side],
                }),
            }
        }
        Ok(all)
    }

    /// この操作IDは、ACZが3製品から消したもの。製品の変化を、知らせずに済ませるため
    pub fn is_own_erasure(&self, op: &str) -> Result<bool, TurnError> {
        let sql = "SELECT 1 FROM erasures_elsewhere WHERE op_id = ?1";
        Ok(self.conn.prepare_cached(sql)?.exists([op])?)
    }
}

impl Writer {
    /// どの製品も `waiting` で始める。`sides` は、製品と、見せた件数。もう始めてあれば偽。同じ操作IDが、ほかのことに
    /// 使われていれば断る
    pub fn begin_everywhere(
        &mut self,
        op: Ulid,
        reason: &str,
        sides: &[(&str, Option<u64>)],
    ) -> Result<bool, StoreError> {
        let mut tx = self.begin()?;
        let op = op.to_string();
        let is_in = |table: &str| {
            let sql = format!("SELECT 1 FROM {table} WHERE op_id = ?1");
            let found = tx.conn().query_row(&sql, [&op], |_| Ok(())).optional();
            found.map(|found| found.is_some())
        };
        if is_in("erasures_elsewhere")? {
            return Ok(false);
        }
        if is_in("requests")? || is_in("erasures")? || is_in("outbox")? {
            return Err(StoreError::OpMismatch);
        }
        let at = tx.now();
        for (product, shown) in sides {
            let sql = "INSERT INTO erasures_elsewhere (op_id, product, state, shown, reason, at, updated_at)
                       VALUES (?1, ?2, 'waiting', ?3, ?4, ?5, ?5)";
            let shown = shown.map(|shown| i64::try_from(shown).unwrap_or(i64::MAX));
            tx.conn()
                .execute(sql, params![op, product, shown, reason, at])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// 済んだと言えない製品の `result` に、閉じた印を足す。様子は変えない。後で続ければ、書き直されて印はなくなる
    pub fn close_everywhere(&mut self, one: &Everywhere) -> Result<(), StoreError> {
        let tx = self.begin()?;
        for side in one.products.iter().filter(|side| !side.is_clean()) {
            let mut result = side.result.clone().unwrap_or_else(|| json!({}));
            result["closed"] = json!(true);
            let sql = "UPDATE erasures_elsewhere SET result = ?3 WHERE op_id = ?1 AND product = ?2";
            let row = params![one.op, side.product, result.to_string()];
            tx.conn().execute(sql, row)?;
        }
        tx.commit()
    }

    /// 製品の様子を書く。`result` には、文字列を入れない
    pub fn note_side(
        &mut self,
        op: Ulid,
        product: &str,
        state: SideState,
        result: Option<&Value>,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin()?;
        let sql = "UPDATE erasures_elsewhere SET state = ?3, result = ?4, updated_at = ?5
                   WHERE op_id = ?1 AND product = ?2";
        let result = result.map(Value::to_string);
        let row = params![op.to_string(), product, state.name(), result, tx.now()];
        tx.conn().execute(sql, row)?;
        tx.commit()
    }
}
