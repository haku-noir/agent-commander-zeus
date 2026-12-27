//! 利用者が画面で下した判断を、WMHとKBPへ送る（docs/DETAIL.md 11章「画面からの操作」、ACZ-29）。
//!
//! 送る前に、操作IDと中身を `outbox` に残す。結果が分かるまで、同じ操作IDで送り直すので、どこで落ちても、二度は行われず、
//! 忘れない。見ていた更新番号も一緒に残し、送り直すときも替えない。相手が先に変わっていれば、相手が断る。
//!
//! 結果の分からない判断がある対象には、次の判断を受けない。先の結果しだいで、意味が変わるため。
//!
//! 相手が控えから戻ったら、待ちの判断は、もう送らない（[`restored`]）。同じ更新番号が、利用者の見ていない中身を指すことが
//! あるため。

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

use super::TurnError;
use super::actors::user_actor;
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
    /// 判断した利用者。`wmh:actor/<ID>`
    pub by: String,
}

/// 相手の答え
#[derive(Debug, Clone, PartialEq)]
pub enum Decided {
    /// 変わった対象
    Done(Value),
    /// 見た後に、相手で変わっていた。見直して、決め直す
    Conflict {
        code: String,
        message: String,
    },
    Refused {
        code: String,
        message: String,
    },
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
    pub at: String,
    pub finished_at: Option<String>,
}

const ROW: &str =
    "op_id, product, input ->> '$.what', input ->> '$.ref', state, result ->> '$.code',
    result ->> '$.message', result -> '$.items', created_at, finished_at";

fn row(row: &Row<'_>) -> rusqlite::Result<DecisionRow> {
    let items: Option<String> = row.get(7)?;
    Ok(DecisionRow {
        op: row.get(0)?,
        product: row.get(1)?,
        what: row.get(2)?,
        reference: row.get(3)?,
        state: row.get(4)?,
        code: row.get(5)?,
        message: row.get(6)?,
        items: items.and_then(|items| serde_json::from_str(&items).ok()),
        at: row.get(8)?,
        finished_at: row.get(9)?,
    })
}

/// この対象への、結果の分からない判断。版が違っても、同じ対象とみなす
fn unsettled(conn: &Connection, new: &NewDecision<'_>) -> Result<Option<Ulid>, TurnError> {
    let sql = format!(
        "SELECT op_id, input ->> '$.ref' FROM outbox WHERE product = ?1 AND state = 'pending' AND {MINE}
         ORDER BY created_at, op_id"
    );
    let all: Vec<(String, Option<String>)> = rows(conn, &sql, [new.product], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    let own = Object::of(new.reference).base;
    let same = |(_, one): &(String, Option<String>)| {
        one.as_ref().is_none_or(|one| Object::of(one).base == own)
    };
    let found = all.into_iter().find(same);
    found
        .map(|(op, _)| Ok(Ulid::from_number(number(&op)?)))
        .transpose()
}

/// `product` が控えから戻った。結果の分からない判断を `missing` にし、決め直してもらう。変えた数を返す
pub(super) fn restored(tx: &mut WriteTx<'_>, product: &str) -> Result<usize, TurnError> {
    let sql = format!(
        "UPDATE outbox SET state = 'missing', result = '{{\"code\":\"restored\"}}', finished_at = ?2
         WHERE product = ?1 AND state = 'pending' AND {MINE}
         RETURNING op_id, input ->> '$.what', input ->> '$.ref'"
    );
    let now = tx.now();
    type Read = (String, Option<String>, Option<String>);
    let all: Vec<Read> = rows(tx.conn(), &sql, [product, &now], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    for (op, what, reference) in &all {
        let notice = Notice {
            kind: "decision_not_made".into(),
            thread: None,
            body: json!({ "what": what, "ref": reference, "product": product, "state": "missing", "code": "restored" }),
            once: Some(format!("decision_not_made:{op}")),
        };
        with::notify(tx, &notice)?;
    }
    Ok(all.len())
}

impl Writer {
    /// 送る前に、`product` が控えから戻っていたと分かった
    pub fn decisions_restored(&mut self, product: &str) -> Result<usize, TurnError> {
        self.change(|tx| restored(tx, product))
    }

    /// 判断を残す。送るのは、呼ぶ側
    pub fn decide(
        &mut self,
        operation: &Operation<'_>,
        new: &NewDecision<'_>,
    ) -> Result<Applied, DecideError> {
        self.apply(operation, |tx| {
            let by = user_actor(tx.conn())?.ok_or(DecideError::NoUser)?;
            if let Some(op) = unsettled(tx.conn(), new)? {
                return Err(DecideError::Unsettled(op));
            }
            let input = json!({ "what": new.what, "ref": new.reference, "expect": new.expect, "input": new.input });
            let row = params![
                operation.id.to_string(),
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
            Ok(vec![])
        })
    }

    /// 相手の答えを残す。もう答えのあるものなら、何もせずに偽。送っている間に `missing` になったものには、答えを残す。`tell` なら、行われなかったことを利用者に知らせる
    pub fn decided(&mut self, op: Ulid, answer: &Decided, tell: bool) -> Result<bool, TurnError> {
        self.change(|tx| {
            let short = |message: &str| message.chars().take(SAID).collect::<String>();
            let (state, result) = match answer {
                Decided::Done(items) => ("done", json!({ "items": items })),
                Decided::Conflict { code, message } => {
                    ("conflict", json!({ "code": code, "message": short(message) }))
                }
                Decided::Refused { code, message } => {
                    ("refused", json!({ "code": code, "message": short(message) }))
                }
            };
            let sql = "UPDATE outbox SET state = ?2, result = ?3, finished_at = ?4
                       WHERE op_id = ?1 AND state IN ('pending', 'missing')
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

impl Reader {
    /// `product` への、結果の分からない判断。下した順
    pub fn to_decide(&self, product: &str) -> Result<Vec<ToDecide>, TurnError> {
        let sql = format!(
            "SELECT op_id, command, input, actor FROM outbox
             WHERE product = ?1 AND state = 'pending' AND {MINE} ORDER BY created_at, op_id"
        );
        type Read = (String, String, String, String);
        let all: Vec<Read> = rows(&self.conn, &sql, [product], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        let read = |(op, command, input, by): Read| {
            let mut input: Value = serde_json::from_str(&input).map_err(StoreError::from)?;
            Ok(ToDecide {
                op: Ulid::from_number(number(&op)?),
                command,
                reference: input["ref"].as_str().unwrap_or_default().into(),
                expect: input["expect"].as_i64(),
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
