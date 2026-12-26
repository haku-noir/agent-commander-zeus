//! 消している途中の印（`sky/erasing.json`）と、落ちた後に文字列なしでできる後始末。
//!
//! DBの外に置くので、控えから戻しても消えない。書くのは、操作ID、時刻、段、直す控えと結果のファイルの名前だけ。
//! 文字列も、その照合値も書かない。同じ文字列かは、当たった所の並びの照合値で確かめる。

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::told::Told;
use crate::attachments::{files_of, owner};
use crate::backup::{Files, broken_dbs};
use crate::config::DataRoot;
use crate::db::connect;
use crate::id::{Ids, SystemSource};
use crate::sealed::{self, Found, UNFINISHED, unfinished as unfinished_name};
use crate::{StoreError, digest};

/// 会話と一緒に消す添付の印。DBから消えていれば、ファイルも消す
pub(crate) const GONE: &str = "gone";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    /// 始めた。DBは、まだ変えていないかもしれない
    Noted,
    /// DBから消した。詰め直しは、まだ
    Stored,
    /// 詰め直した。控えと確かめが残っている
    Compacted,
    /// 使えない控えか、壊れて移したDBだけが残っている
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Entry {
    /// 初めに消そうとした操作。読めない印なら空
    pub(super) op: String,
    /// DBを確定するのに使う操作。続きを別の操作で行うと、`op` とは違う
    pub(super) by: String,
    /// これまでに確定した分のすべての番号。同じ操作の続きでも、確定するたびに違う。直し終えた控えに、済ませた
    /// 消去として残す
    pub(super) ops: Vec<String>,
    pub(super) at: String,
    pub(super) stage: Stage,
    /// DBの中で当たった所ごとの照合値（[`proof`]）。続きを渡されたときに、同じ文字列かを確かめる。
    /// 多ければ、初めのいくつかだけ
    ///
    /// [`proof`]: super::files::proof
    pub(super) in_data: Vec<String>,
    /// 文字列の見つかった控えと、直す前の本体の照合値と、当たった所の並びの照合値。本体が違っていれば、もう直してある
    pub(super) backups: Vec<(String, String, Option<String>)>,
    /// 文字列の見つかった、大きなツールの結果のファイルと、当たった所の並びの照合値
    pub(super) results: Vec<(String, Option<String>)>,
    /// 文字列の見つかった添付の番号
    pub(super) papers: Vec<String>,
    pub(super) unusable: Vec<String>,
    pub(super) broken: Vec<String>,
}

/// 消し切れていない消去。続きには、利用者がもう一度文字列を渡す
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pending {
    /// `None` なら、印が壊れていて、どの操作のものか分からない
    pub op: Option<String>,
    pub at: Option<String>,
    /// これだけが残っている、使えない控えと、壊れて移したDBの番号。なくなれば、自動で終わる。
    /// 空なら、途中で止まったもの
    pub waits_for: Vec<String>,
}

pub(super) fn read(root: &DataRoot) -> Result<Vec<Entry>, StoreError> {
    Ok(match sealed::read(&root.erasing())? {
        Found::Good(all) => all,
        Found::Missing => vec![],
        Found::Broken => vec![Entry {
            op: String::new(),
            by: String::new(),
            ops: vec![],
            at: String::new(),
            stage: Stage::Compacted,
            in_data: vec![],
            backups: vec![],
            results: vec![],
            papers: vec![],
            unusable: vec![],
            broken: vec![],
        }],
    })
}

pub(super) fn write(root: &DataRoot, all: &[Entry]) -> Result<(), StoreError> {
    if !all.is_empty() {
        return sealed::write(&root.erasing(), &all);
    }
    match fs::remove_file(root.erasing()) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(acz_os_platform::sync_dir(&root.sky())?),
    }
}

/// `op` の印を書き直す。`None` なら外す
pub(super) fn set(root: &DataRoot, op: &str, entry: Option<Entry>) -> Result<(), StoreError> {
    let mut all = read(root)?;
    let at = all.iter().position(|one| one.op == op);
    match (at, entry) {
        (Some(at), Some(entry)) => all[at] = entry,
        (Some(at), None) => _ = all.remove(at),
        (None, Some(entry)) => all.push(entry),
        (None, None) => return Ok(()),
    }
    write(root, &all)
}

/// 消し終えていない分の番号。控えから戻した後も、終わったとは見なさない
pub(crate) fn unfinished(root: &DataRoot) -> Result<BTreeSet<String>, StoreError> {
    let all = read(root)?.into_iter();
    Ok(all
        .flat_map(|entry| entry.ops.into_iter().chain([entry.op, entry.by]))
        .collect())
}

impl Entry {
    /// 待っているもののうち、まだあるもの
    fn left(&self, root: &DataRoot) -> Result<Vec<String>, StoreError> {
        let files = Files::new(root).list()?;
        let broken = broken_dbs(root)?;
        let backups = self.unusable.iter().filter(|id| {
            let mut files = files.iter();
            files.any(|one| one.id.to_string() == **id)
        });
        let broken = self
            .broken
            .iter()
            .filter(|id| broken.iter().any(|one| one.id == **id));
        Ok(backups.chain(broken).cloned().collect())
    }
}

/// 消し切れていない消去の一覧。鍵は要らない
pub fn pending_erasures(root: &DataRoot) -> Result<Vec<Pending>, StoreError> {
    let mut found = vec![];
    for entry in read(root)? {
        let mut waits_for = vec![];
        if entry.stage == Stage::Waiting {
            waits_for = entry.left(root)?;
            if waits_for.is_empty() {
                continue;
            }
        }
        found.push(Pending {
            op: Some(entry.op).filter(|op| !op.is_empty()),
            at: Some(entry.at).filter(|at| !at.is_empty()),
            waits_for,
        });
    }
    Ok(found)
}

/// 前の回が途中で止まっていれば、文字列が要らない所までを終える。鍵を取って開くときに呼ぶ
pub(crate) fn finish_on_open(root: &DataRoot, conn: &Connection) -> Result<(), StoreError> {
    settle_attachments(root, conn)?;
    // 消した確定の後、本体へ移す前に落ちると、本体には古いページが残っている
    try_to_empty_wal(conn)?;
    let mut all = read(root)?;
    if all.is_empty() {
        return Ok(());
    }
    let before = all.clone();
    let mut kept = vec![];
    for mut entry in all.drain(..) {
        if entry.stage == Stage::Waiting && entry.left(root)?.is_empty() {
            write_finished(conn, [&entry.op, &entry.by, &entry.by])?;
            continue;
        }
        let stored = entry.stage == Stage::Stored
            || (entry.stage == Stage::Noted && stored(conn, &entry.by)?);
        // できなくても、開くのは止めない。続きを行うときに、もう一度試す
        if stored && compact(conn) == Packed::Done {
            entry.stage = Stage::Compacted;
        }
        kept.push(entry);
    }
    if kept != before {
        write(root, &kept)?;
    }
    Ok(())
}

/// 結果を、`op` の消した記録に残す。確かめ終えていれば、`ends` の全部に、終わったと書く。会話の保存とは別の接続で、
/// 短く書く
pub(super) fn keep_told(
    root: &DataRoot,
    op: &str,
    told: &Told,
    ends: Option<[&String; 3]>,
) -> Result<(), StoreError> {
    let mut conn = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (result, outside) = told.columns()?;
    let sql = "UPDATE erasures SET result = ?2, outside = ?3
               WHERE op_id = ?1 AND finished_at IS NULL";
    tx.execute(sql, params![op, result, outside])?;
    if let Some(ops) = ends {
        write_finished(&tx, ops)?;
    }
    Ok(tx.commit()?)
}

fn write_finished(conn: &Connection, ops: [&String; 3]) -> Result<(), StoreError> {
    let at = Ids::new(SystemSource).now();
    // 前に返した結果のうち、残っているかどうかと、待っていたもの（使えない控えなど）だけが変わる
    let sql = "UPDATE erasures SET finished_at = ?4,
                   result = json_set(result, '$.pending', json('false')),
                   outside = iif(outside IS NULL, NULL, (
                       SELECT json_group_array(json(value)) FROM json_each(outside)
                       WHERE value ->> '$.unusable_backup' IS NULL AND value ->> '$.broken' IS NULL))
               WHERE op_id IN (?1, ?2, ?3) AND finished_at IS NULL";
    conn.execute(sql, params![ops[0], ops[1], ops[2], at])?;
    Ok(())
}

/// この操作を、DBに確定してあるか
pub(super) fn stored(conn: &Connection, op: &str) -> Result<bool, StoreError> {
    let sql = "SELECT 1 FROM requests WHERE op_id = ?1";
    Ok(conn.prepare_cached(sql)?.exists([op])?)
}

/// 詰め直しが、どこまでできたか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Packed {
    /// 詰め直せなかった
    No,
    /// 詰め直したが、読んでいるものがあって、書き込みの記録（WAL）を空にできない
    WalLeft,
    Done,
}

/// DBを詰め直し、WALを空にする。できなくても、中身は正しい
pub(super) fn compact(conn: &Connection) -> Packed {
    if conn.execute_batch("VACUUM").is_err() {
        return Packed::No;
    }
    match empty_wal(conn) {
        Ok(true) => Packed::Done,
        _ => Packed::WalLeft,
    }
}

/// 読んでいるものが終わるのを待ちながら、WALを空にする。一回ごとに短くあきらめるので、会話の保存を止めない
pub(super) fn wait_to_empty_wal(root: &DataRoot) -> Result<bool, StoreError> {
    let conn = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_millis(50))?;
    for _ in 0..10 {
        if empty_wal(&conn).unwrap_or(false) {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(false)
}

/// 読んでいるものがあれば、待たずにあきらめる。中身は正しく、後の書き込みで移る
pub(crate) fn try_to_empty_wal(conn: &Connection) -> Result<(), StoreError> {
    let wait: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
    conn.busy_timeout(Duration::ZERO)?;
    let _ = empty_wal(conn);
    Ok(conn.busy_timeout(Duration::from_millis(wait.unsigned_abs()))?)
}

fn empty_wal(conn: &Connection) -> Result<bool, StoreError> {
    let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
    Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))? == 0)
}

/// 会話と一緒に消す添付に、印を付ける。DBを確定する前に呼ぶ
pub(crate) fn mark_attachments(root: &DataRoot, ids: &[String]) -> Result<(), StoreError> {
    let folder = root.attachments();
    for id in ids {
        if !files_of(root, id)?.is_empty() {
            fs::File::create(folder.join(format!("{id}.{GONE}")))?.sync_all()?;
        }
    }
    if !ids.is_empty() && folder.try_exists()? {
        acz_os_platform::sync_dir(&folder)?;
    }
    Ok(())
}

/// 今のDBに行のない添付を消す。前の控えから戻すと、行だけがなくなる。控えが指していれば、消した後の中身に
/// 置き換え、どこからも指されていなければ、ファイルごと消す
pub(super) fn settle_rowless(root: &DataRoot, id: &str, keep: bool) -> Result<(), StoreError> {
    for path in files_of(root, id)? {
        if keep {
            fs::rename(unfinished_name(&path), path)?;
        } else {
            remove(&path)?;
            remove(&unfinished_name(&path))?;
        }
    }
    Ok(acz_os_platform::sync_dir(&root.attachments())?)
}

/// 書きかけの添付は、DBがもうそちらを指していれば置き、そうでなければ捨てる。消した会話の添付を消す
pub(crate) fn settle_attachments(root: &DataRoot, conn: &Connection) -> Result<(), StoreError> {
    let folder = root.attachments();
    let files = match fs::read_dir(&folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    let mut changed = false;
    for file in files {
        let path = file?.path();
        let name = path.file_name().and_then(|name| name.to_str());
        let Some((stem, kind)) = name.and_then(|name| name.rsplit_once('.')) else {
            continue;
        };
        let Some(id) = owner(stem).filter(|_| [UNFINISHED, GONE].contains(&kind)) else {
            continue;
        };
        let id = id.to_string();
        let sql = "SELECT digest FROM attachments WHERE id = ?1";
        let wanted: Option<[u8; 32]> = conn.query_row(sql, [&id], |row| row.get(0)).optional()?;
        if kind == UNFINISHED && wanted == Some(digest::of(&fs::read(&path)?)) {
            fs::rename(&path, folder.join(stem))?;
        } else {
            if kind == GONE && wanted.is_none() {
                for file in files_of(root, &id)? {
                    remove(&file)?;
                }
            }
            fs::remove_file(&path)?;
        }
        changed = true;
    }
    if changed {
        acz_os_platform::sync_dir(&folder)?;
    }
    Ok(())
}

fn remove(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}
