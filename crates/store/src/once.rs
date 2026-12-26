//! 済ませた戻す操作の記録（`backup/restores.json`）。返事が届かずに、同じ操作IDで送り直されたとき、もう一度
//! 戻して、その後の仕事を消さないためのもの（ACZ-56）。
//!
//! 操作IDの記録（`requests`）は、戻すとDBごと替わる。間に別の戻す操作が入っても残るように、DBの外に置く。
//! 書くのは、番号、世代、時刻と、内容の照合値だけ。

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::DataRoot;
use crate::db::generation;
use crate::restore::{RestoreFrom, Restored, Restoring};
use crate::sealed::{self, Found};
use crate::{StoreError, digest};

/// 前に済ませた、同じ操作IDの戻す操作
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredBefore {
    pub op: String,
    /// 戻した控えの番号
    pub backup: String,
    /// 新しい世代と、`acz changes` の位置
    pub generation: String,
    pub position: u64,
    pub at: String,
    /// そのときの結果。送り直しに、同じものを返す
    #[serde(default)]
    pub result: Option<Box<Restored>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    restored: RestoredBefore,
    /// 操作の内容の照合値
    input: String,
    /// 書き戻した。偽なら、書き戻す前に止まったかもしれない
    done: bool,
}

/// 控えの後のことが分からなくても続けるか（`accept_loss`）は、含めない。断られた後に、同じ番号で付けられる
fn input(wish: &Restoring<'_>) -> String {
    let (id, folder) = match wish.from {
        RestoreFrom::Here(id) => (id, None),
        RestoreFrom::Folder(folder, id) => (id, Some(folder.to_string_lossy())),
    };
    let input = json!([id.to_string(), folder, wish.by]).to_string();
    digest::hex(&digest::of(input.as_bytes()))
}

fn read(root: &DataRoot) -> Result<Vec<Entry>, StoreError> {
    Ok(match sealed::read(&root.restores())? {
        Found::Good(all) => all,
        Found::Missing | Found::Broken => vec![],
    })
}

/// 終わったか分からないものを、今のDBの世代から決める。戻す操作の始めと、DBを開いたときに呼ぶ
pub(crate) fn settle(root: &DataRoot, conn: &Connection) -> Result<(), StoreError> {
    let mut all = read(root)?;
    if all.iter().all(|one| one.done) {
        return Ok(());
    }
    let now = generation(conn)?.to_string();
    for one in &mut all {
        one.done |= one.restored.generation == now;
    }
    all.retain(|one| one.done);
    sealed::write(&root.restores(), &all)
}

/// 同じ操作IDで、前に済ませていれば、その記録
pub(crate) fn before(
    root: &DataRoot,
    wish: &Restoring<'_>,
) -> Result<Option<RestoredBefore>, StoreError> {
    let op = wish.op.to_string();
    let found = read(root)?
        .into_iter()
        .find(|one| one.done && one.restored.op == op);
    match found {
        Some(found) if found.input != input(wish) => Err(StoreError::OpMismatch),
        found => Ok(found.map(|found| found.restored)),
    }
}

/// 書き戻す前に残す。途中で止まっても、世代から、終わったかが分かる
pub(crate) fn begin(
    root: &DataRoot,
    wish: &Restoring<'_>,
    restored: RestoredBefore,
) -> Result<(), StoreError> {
    let mut all = read(root)?;
    all.retain(|one| one.done || one.restored.op != restored.op);
    all.push(Entry {
        restored,
        input: input(wish),
        done: false,
    });
    sealed::write(&root.restores(), &all)
}

/// 書き戻した
pub(crate) fn finish(root: &DataRoot, generation: &str) -> Result<(), StoreError> {
    let mut all = read(root)?;
    for one in &mut all {
        one.done |= one.restored.generation == generation;
    }
    sealed::write(&root.restores(), &all)
}
