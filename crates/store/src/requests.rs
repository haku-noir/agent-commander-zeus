//! 受けた操作ID。変更と操作IDの記録を、一度に保存する（製品間の約束の3章）。

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::StoreError;
use crate::db::{WriteTx, Writer};
use crate::id::Ulid;

/// 操作IDを付けた、一回の操作
#[derive(Debug, Clone)]
pub struct Operation<'a> {
    pub id: Ulid,
    /// 操作の名前。例：`send`
    pub name: &'a str,
    /// 呼んだ人かThreadの参照。Turnの番号やSessionの鍵は入れない。落ちた後の送り直しでは変わるため
    pub caller: &'a str,
    /// 内容。発端は、照合しない決まりなので入れない
    pub input: &'a Value,
}

/// 変わった対象。本文は入れない
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    #[serde(rename = "ref")]
    pub reference: String,
    pub state: Option<String>,
    pub version: Option<u64>,
    pub rev: Option<u64>,
    /// 新しく作ったか
    pub created: bool,
}

/// 操作の結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// 今、変えた
    First(Vec<Item>),
    /// 前に受けた操作の送り直し。何も変えず、最初の結果を返す
    Again(Vec<Item>),
}

impl Writer {
    /// 前に受けた操作なら、最初の結果。長くかかる仕事の前に、送り直しかを見る
    pub fn done_before(
        &mut self,
        operation: &Operation<'_>,
    ) -> Result<Option<Vec<Item>>, StoreError> {
        recorded(&self.begin()?, operation.id, &operation.digest())
    }

    /// 操作を一度だけ行う。変更と操作IDの記録は、両方残るか、どちらも残らない。
    /// `change` が断れば何も残さないので、同じ操作IDで送り直せる
    pub fn apply<E: From<StoreError>>(
        &mut self,
        operation: &Operation<'_>,
        change: impl FnOnce(&mut WriteTx<'_>) -> Result<Vec<Item>, E>,
    ) -> Result<Applied, E> {
        let digest = operation.digest();
        let mut tx = self.begin()?;
        if let Some(items) = recorded(&tx, operation.id, &digest)? {
            return Ok(Applied::Again(items));
        }
        #[cfg(test)]
        crate::stop::at("apply:begun");
        let items = change(&mut tx)?;
        #[cfg(test)]
        crate::stop::at("apply:changed");
        record(&mut tx, operation, &digest, &items)?;
        #[cfg(test)]
        crate::stop::at("apply:recorded");
        tx.commit()?;
        #[cfg(test)]
        crate::stop::at("apply:committed");
        Ok(Applied::First(items))
    }
}

impl Operation<'_> {
    /// 内容の照合値。項目の境目がずれて同じ並びにならないよう、JSONの配列にしてから計算する
    pub(crate) fn digest(&self) -> [u8; 32] {
        let all = serde_json::json!([self.name, self.caller, self.input]);
        Sha256::digest(all.to_string()).into()
    }
}

/// 前に受けていれば、その結果。内容が違えば断る。
/// 秘密を消して照合値がなくなっていれば、比べられないので、最初の結果を返す
pub(crate) fn recorded(
    tx: &WriteTx<'_>,
    id: Ulid,
    digest: &[u8; 32],
) -> Result<Option<Vec<Item>>, StoreError> {
    let found: Option<(Option<[u8; 32]>, String)> = tx
        .conn()
        .query_row(
            "SELECT digest, result FROM requests WHERE op_id = ?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match found {
        None => Ok(None),
        Some((Some(first), _)) if first != *digest => Err(StoreError::OpMismatch),
        Some((_, result)) => Ok(Some(serde_json::from_str(&result)?)),
    }
}

pub(crate) fn record(
    tx: &mut WriteTx<'_>,
    operation: &Operation<'_>,
    digest: &[u8; 32],
    items: &[Item],
) -> Result<(), StoreError> {
    let at = tx.now();
    tx.conn().execute(
        "INSERT INTO requests (op_id, operation, digest, result, at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            operation.id.to_string(),
            operation.name,
            digest,
            serde_json::to_string(items)?,
            at
        ],
    )?;
    Ok(())
}
