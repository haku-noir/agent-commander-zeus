//! 利用者が画面で下した判断を、WMHとKBPへ送る（docs/DETAIL.md 11章「画面からの操作」、ACZ-29）。
//!
//! 送る前に、操作IDと中身を `outbox` に残す。結果が分かるまで、同じ操作IDで送り直すので、どこで落ちても、二度は行われず、
//! 忘れない。見ていた更新番号も一緒に残し、送り直すときも替えない。相手が先に変わっていれば、相手が断る。
//!
//! 結果の分からない判断がある対象には、次の判断を受けない。先の結果しだいで、意味が変わるため。
//!
//! 判断には、下したときの、相手の変化の位置を付ける。送り直す前に、その位置が通じるかを確かめ、相手が控えから戻っていれば、
//! もう送らない（[`Decided::Restored`]）。同じ更新番号が、利用者の見ていない中身を指すことがあるため。

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

use super::TurnError;
use super::actors::acting;
use super::names::number;
use super::read::rows;
use super::reread::Object;
use super::with::{self, Notice};
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Operation, StoreError, Ulid};

/// `outbox` のうち、判断の分。担当の登録は、会話を待たせるので、別に扱う
const MINE: &str = "command <> 'actor add'";
/// 断られたわけの文を残す長さ（文字）
const SAID: usize = 500;

#[derive(Debug, Clone, Copy)]
pub struct NewDecision<'a> {
    pub product: &'a str,
    /// 約束の操作の名前。例：`question conclude`
    pub command: &'a str,
    /// 画面での名前。例：`question.conclude`
    pub what: &'a str,
    pub reference: &'a str,
    /// 利用者が見ていた更新番号。受けない操作では `None`
    pub expect: Option<i64>,
    pub input: &'a Value,
    /// 下したときの、相手の変化の位置。分からなければ `None`
    pub position: Option<&'a str>,
}

#[derive(Debug, thiserror::Error)]
pub enum DecideError {
    #[error("利用者の、WMHの担当を、まだ結んでいない")]
    NoUser,
    #[error("この対象への、前の判断の結果が、まだ分からない")]
    Unsettled(Ulid),
    #[error(transparent)]
    Turn(#[from] TurnError),
}

impl From<StoreError> for DecideError {
    fn from(why: StoreError) -> Self {
        Self::Turn(why.into())
    }
}

/// 送る判断
#[derive(Debug, Clone, PartialEq)]
pub struct ToDecide {
    pub op: Ulid,
    pub command: String,
    pub reference: String,
    pub expect: Option<i64>,
    pub input: Value,
    pub position: Option<String>,
    /// 判断した利用者。`wmh:actor/<ID>`
    pub by: String,
}

/// 相手の答え
#[derive(Debug, Clone, PartialEq)]
pub enum Decided {
    /// 変わった対象と、相手の注意（戻せなかったものなど）の並び
    Done {
        items: Value,
        warnings: Vec<Value>,
    },
    /// 見た後に、相手で変わっていた。見直して、決め直す
    Conflict {
        code: String,
        message: String,
    },
    Refused {
        code: String,
        message: String,
    },
    /// 前に送った結果が分からないまま、相手が控えから戻っていた
    Restored,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecisionRow {
    pub op: String,
    pub product: String,
    pub what: Option<String>,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    /// `pending`、`done`、`conflict`、`refused`、`missing`
    pub state: String,
    pub code: Option<String>,
    pub message: Option<String>,
    /// 変わった対象
    pub items: Option<Value>,
    /// 行われたときの、相手の注意（`code`、`message`、`ref`、`next`）
    pub warnings: Option<Value>,
    /// 代理の記録を確かめた判断なら、その記録の番号
    pub record: Option<String>,
    /// 判断を下したときの更新番号
    pub expect: Option<i64>,
    /// 送る中身。`missing` だけ。送り直す前に、利用者に示す
    pub input: Option<Value>,
    pub at: String,
    pub finished_at: Option<String>,
}

/// 行われた後に消えたものは、終わったときの結果を持ったままなので、記号がない
const ROW: &str = "op_id, product, input ->> '$.what', input ->> '$.ref', state,
    iif(state = 'missing', ifnull(result ->> '$.code', 'lost'), result ->> '$.code'),
    result ->> '$.message', result -> '$.items', created_at, finished_at, result -> '$.warnings',
    input ->> '$.input.items[0].record', input ->> '$.expect', iif(state = 'missing', input -> '$.input', NULL)";

fn row(row: &Row<'_>) -> rusqlite::Result<DecisionRow> {
    let json = |at| {
        let text: Option<String> = row.get(at)?;
        Ok::<_, rusqlite::Error>(text.and_then(|text| serde_json::from_str(&text).ok()))
    };
    Ok(DecisionRow {
        op: row.get(0)?,
        product: row.get(1)?,
        what: row.get(2)?,
        reference: row.get(3)?,
        state: row.get(4)?,
        code: row.get(5)?,
        message: row.get(6)?,
        items: json(7)?,
        warnings: json(10)?,
        record: row.get(11)?,
        expect: row.get(12)?,
        input: json(13)?,
        at: row.get(8)?,
        finished_at: row.get(9)?,
    })
}

/// この対象への、結果の分からない判断。版が違っても、同じ対象とみなす
fn unsettled(conn: &Connection, product: &str, reference: &str) -> Result<Option<Ulid>, TurnError> {
    let sql = format!(
        "SELECT op_id, input ->> '$.ref' FROM outbox WHERE product = ?1 AND state = 'pending' AND {MINE}
         ORDER BY created_at, op_id"
    );
    let all: Vec<(String, Option<String>)> =
        rows(conn, &sql, [product], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let own = Object::of(reference).base;
    let same = |(_, one): &(String, Option<String>)| {
        one.as_ref().is_none_or(|one| Object::of(one).base == own)
    };
    let found = all.into_iter().find(same);
    found
        .map(|(op, _)| Ok(Ulid::from_number(number(&op)?)))
        .transpose()
}

/// 判断を、待ちとして残す。ほかの変更と、同じ保存で行える
pub(super) fn insert(
    tx: &mut WriteTx<'_>,
    op: Ulid,
    new: &NewDecision<'_>,
) -> Result<(), DecideError> {
    let by = acting(tx.conn(), new.product)?.ok_or(DecideError::NoUser)?;
    // これから作るもの（`wmh:task`）どうしは、別のもの
    let is_made = new.reference.contains('/');
    if is_made && let Some(op) = unsettled(tx.conn(), new.product, new.reference)? {
        return Err(DecideError::Unsettled(op));
    }
    let input = json!({ "what": new.what, "ref": new.reference, "expect": new.expect, "input": new.input,
                       "position": new.position });
    let row = params![
        op.to_string(),
        new.product,
        new.command,
        input.to_string(),
        by,
        tx.now()
    ];
    tx.conn()
        .execute(
            "INSERT INTO outbox (op_id, product, command, input, actor, state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
            row,
        )
        .map_err(StoreError::from)?;
    Ok(())
}

impl Writer {
    /// 判断を残す。送るのは、呼ぶ側
    pub fn decide(
        &mut self,
        operation: &Operation<'_>,
        new: &NewDecision<'_>,
    ) -> Result<Applied, DecideError> {
        self.apply(operation, |tx| {
            insert(tx, operation.id, new)?;
            Ok(vec![])
        })
    }

    /// 相手の答えを残す。もう答えのあるものなら、何もせずに偽。`tell` なら、行われなかったことを利用者に知らせる
    pub fn decided(&mut self, op: Ulid, answer: &Decided, tell: bool) -> Result<bool, TurnError> {
        self.change(|tx| {
            let short = |message: &str| message.chars().take(SAID).collect::<String>();
            let (state, result) = match answer {
                Decided::Done { items, warnings } => {
                    let mut result = json!({ "items": items });
                    if !warnings.is_empty() {
                        result["warnings"] = json!(warnings);
                    }
                    ("done", result)
                }
                Decided::Conflict { code, message } => {
                    ("conflict", json!({ "code": code, "message": short(message) }))
                }
                Decided::Refused { code, message } => {
                    ("refused", json!({ "code": code, "message": short(message) }))
                }
                Decided::Restored => ("missing", json!({ "code": "restored" })),
            };
            let sql = "UPDATE outbox SET state = ?2, result = ?3, finished_at = ?4
                       WHERE op_id = ?1 AND state = 'pending'
                       RETURNING input ->> '$.what', input ->> '$.ref', product";
            let row = params![op.to_string(), state, result.to_string(), tx.now()];
            let found = tx.conn().query_row(sql, row, |row| {
                Ok(json!({ "what": row.get::<_, Option<String>>(0)?, "ref": row.get::<_, Option<String>>(1)?,
                           "product": row.get::<_, String>(2)?, "state": state, "code": result["code"] }))
            });
            let Some(body) = found.optional()? else {
                return Ok(false);
            };
            if tell && state != "done" {
                let notice = Notice {
                    kind: "decision_not_made".into(),
                    thread: None,
                    body,
                    once: Some(format!("decision_not_made:{op}")),
                };
                with::notify(tx, &notice)?;
            }
            Ok(true)
        })
    }
}

/// 消えた操作を、送り直すか、送らないと決められない
#[derive(Debug, thiserror::Error)]
pub enum AgainError {
    #[error("送り直せるのは、相手が控えから戻って、消えたか分からなくなった判断だけ")]
    NotMissing,
    #[error("見ていた後に、内容が変わっている。今の様子を見て、決め直す")]
    Changed,
    #[error(transparent)]
    Decide(#[from] DecideError),
}

impl From<StoreError> for AgainError {
    fn from(why: StoreError) -> Self {
        Self::Decide(why.into())
    }
}

impl From<TurnError> for AgainError {
    fn from(why: TurnError) -> Self {
        Self::Decide(why.into())
    }
}

/// `missing` の判断の、製品、対象、下したときに見ていた更新番号
fn missing(conn: &Connection, op: Ulid) -> Result<(String, String, Option<i64>), AgainError> {
    let sql = format!(
        "SELECT product, input ->> '$.ref', input ->> '$.expect' FROM outbox
         WHERE op_id = ?1 AND state = 'missing' AND {MINE}"
    );
    let found = conn.query_row(&sql, [op.to_string()], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    });
    let found = found.optional().map_err(StoreError::from)?;
    found.ok_or(AgainError::NotMissing)
}

impl Writer {
    /// 消えた判断を、同じ操作IDと同じ中身で、また待ちにする。`expect` は、利用者が今見た更新番号。下したときと違えば、同じ判断を
    /// 当ててよいか分からないので断る。`position` は、今の、相手の変化の位置
    pub fn decide_again(
        &mut self,
        operation: &Operation<'_>,
        op: Ulid,
        expect: Option<i64>,
        position: Option<&str>,
    ) -> Result<Applied, AgainError> {
        self.apply(operation, |tx| {
            let (product, reference, seen) = missing(tx.conn(), op)?;
            if seen != expect {
                return Err(AgainError::Changed);
            }
            let is_made = reference.contains('/');
            if is_made && let Some(first) = unsettled(tx.conn(), &product, &reference)? {
                return Err(DecideError::Unsettled(first).into());
            }
            let position = json!({ "position": position }).to_string();
            let sql = "UPDATE outbox SET state = 'pending', result = ?2, finished_at = NULL WHERE op_id = ?1";
            let row = params![op.to_string(), position];
            tx.conn().execute(sql, row).map_err(StoreError::from)?;
            Ok(vec![])
        })
    }

    /// 消えた判断を、もう送らないと決める。中身は、記録として残す
    pub fn drop_decision(
        &mut self,
        operation: &Operation<'_>,
        op: Ulid,
    ) -> Result<Applied, AgainError> {
        self.apply(operation, |tx| {
            missing(tx.conn(), op)?;
            let sql = "UPDATE outbox SET state = 'abandoned', result = '{\"ended\":\"dropped\"}', finished_at = ?2
                       WHERE op_id = ?1";
            let row = params![op.to_string(), tx.now()];
            tx.conn().execute(sql, row).map_err(StoreError::from)?;
            Ok(vec![])
        })
    }
}

/// 行われたと分かっている操作
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub op: Ulid,
    pub reference: String,
    /// 代理の記録を確かめたものなら、その記録の番号
    pub record: Option<String>,
}

impl Reader {
    /// `product` で行われた操作。新しく作ったものは、作った対象で確かめる。相手が控えから戻ったときに、残っているかを確かめる
    pub fn sent_decisions(&self, product: &str) -> Result<Vec<Sent>, TurnError> {
        let sql = format!(
            "SELECT op_id, of, record FROM (
                 SELECT op_id, input ->> '$.input.items[0].record' AS record,
                     iif(input ->> '$.ref' LIKE '%/%', input ->> '$.ref', result ->> '$.items[0].ref') AS of
                 FROM outbox WHERE product = ?1 AND state = 'done' AND {MINE})
             WHERE of LIKE '%/%' ORDER BY op_id"
        );
        type Read = (String, String, Option<String>);
        let all: Vec<Read> = rows(&self.conn, &sql, [product], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let read = |(op, reference, record): Read| {
            let op = Ulid::from_number(number(&op)?);
            Ok(Sent {
                op,
                reference,
                record,
            })
        };
        all.into_iter().map(read).collect()
    }

    /// 送った操作が残っているかを、確かめ終えた位置。まだ取っていなければ `None`
    pub fn sent_position(&self, product: &str) -> Result<Option<String>, TurnError> {
        let sql = "SELECT position FROM feed_positions WHERE product = ?1 AND purpose = 'sent'";
        let mut find = self.conn.prepare_cached(sql)?;
        Ok(find.query_row([product], |row| row.get(0)).optional()?)
    }
}

impl Writer {
    /// 送った操作を確かめ終えた。`lost` は、相手から消えていたもの。印と、位置と、知らせを、一度に残す
    pub fn sent_checked(
        &mut self,
        product: &str,
        position: &str,
        lost: &[Ulid],
        notices: &[Notice],
    ) -> Result<(), TurnError> {
        self.change(|tx| {
            // 結果は残す。行われたことがある、という記録なので
            let sql = "UPDATE outbox SET state = 'missing' WHERE op_id = ?1 AND state = 'done'";
            for op in lost {
                tx.conn().execute(sql, [op.to_string()])?;
            }
            let sql = "INSERT INTO feed_positions (product, purpose, position, updated_at) VALUES (?1, 'sent', ?2, ?3)
                       ON CONFLICT DO UPDATE SET position = excluded.position, updated_at = excluded.updated_at";
            let now = tx.now();
            tx.conn().execute(sql, params![product, position, now])?;
            for notice in notices {
                with::notify(tx, notice)?;
            }
            Ok(())
        })
    }
}

impl Reader {
    /// `product` への、結果の分からない判断。下した順
    pub fn to_decide(&self, product: &str) -> Result<Vec<ToDecide>, TurnError> {
        let sql = format!(
            "SELECT op_id, command, input, actor, result ->> '$.position' FROM outbox
             WHERE product = ?1 AND state = 'pending' AND {MINE} ORDER BY created_at, op_id"
        );
        type Read = (String, String, String, String, Option<String>);
        let all: Vec<Read> = rows(&self.conn, &sql, [product], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
        let read = |(op, command, input, by, again): Read| {
            let mut input: Value = serde_json::from_str(&input).map_err(StoreError::from)?;
            Ok(ToDecide {
                op: Ulid::from_number(number(&op)?),
                command,
                reference: input["ref"].as_str().unwrap_or_default().into(),
                expect: input["expect"].as_i64(),
                // 送り直すものは、送り直すと決めた時の位置
                position: again.or_else(|| input["position"].as_str().map(Into::into)),
                input: input["input"].take(),
                by,
            })
        };
        all.into_iter().map(read).collect()
    }

    pub fn decision(&self, op: Ulid) -> Result<Option<DecisionRow>, TurnError> {
        let sql = format!("SELECT {ROW} FROM outbox WHERE op_id = ?1 AND {MINE}");
        Ok(self
            .conn
            .query_row(&sql, [op.to_string()], row)
            .optional()?)
    }

    /// 新しい順。`open` なら、まだ終わっていないものだけ
    pub fn decisions(&self, open: bool, limit: usize) -> Result<Vec<DecisionRow>, TurnError> {
        let sql = format!(
            "SELECT {ROW} FROM outbox WHERE {MINE} AND (NOT ?1 OR state IN ('pending', 'missing'))
             ORDER BY created_at DESC, op_id DESC LIMIT ?2"
        );
        rows(&self.conn, &sql, params![open, limit as i64], row)
    }
}
