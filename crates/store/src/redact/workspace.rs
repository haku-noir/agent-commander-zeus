//! 作業フォルダのファイルに残る分。**読むだけで、消さない。** 利用者のファイルだから。
//!
//! 読むのは、見つかった会話のTurnで変わったファイル（`turn_files`）だけ。作業フォルダの全部は、遅く、関係の
//! ない秘密まで読むので、探さない。

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use rusqlite::Connection;
use serde::Serialize;
use serde_json::json;

use super::needle::Secrets;
use super::table::within;
use super::told::{Beyond, BeyondKind};
use crate::StoreError;

/// これより大きいファイルは読まない
const LARGEST: u64 = 16 * 1024 * 1024;
/// 読む大きさの合計の上限
const MOST: u64 = 512 * 1024 * 1024;

/// 作業フォルダの調べ方。「調べていない」と「調べて、なかった」を分ける
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Workspaces {
    /// 読んだファイルの数。今はもうないものも、ないと確かめたので数える
    pub looked: u64,
    /// 変わった記録はあるが、読んでいないファイルの数
    pub skipped: u64,
}

/// 一つのファイルの調べ方
enum One {
    Found,
    Clean,
    Skipped,
}

/// `threads` のTurnで変わったファイルのうち、文字列が入っているもの
pub(super) fn search<'a>(
    conn: &Connection,
    secrets: &Secrets,
    threads: impl Iterator<Item = &'a String>,
) -> Result<(Vec<Beyond>, Workspaces), StoreError> {
    let threads = json!(threads.collect::<Vec<_>>()).to_string();
    // そのTurnを送ったときの作業場所。まだ送っていなければ、会話の今の作業場所
    let sql = "SELECT DISTINCT w.name, w.path, f.path FROM turn_files AS f
               JOIN turns AS t ON (t.thread_id, t.number) = (f.thread_id, f.turn)
               JOIN threads AS h ON h.id = f.thread_id
               LEFT JOIN sessions AS s ON s.id = t.session_id
               JOIN workspaces AS w ON w.id = ifnull(s.workspace_id, h.workspace_id)
               WHERE f.thread_id IN (SELECT value FROM json_each(?1))
               ORDER BY 1, 2, 3";
    let mut read = conn.prepare(sql)?;
    let all = read.query_map([threads], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    let all: Vec<(String, String, String)> = all.collect::<Result<_, _>>()?;
    let mut read = conn.prepare("SELECT path_key FROM path_rules")?;
    let kept_away = read.query_map([], |row| row.get(0))?;
    let kept_away: BTreeSet<String> = kept_away.collect::<Result<_, _>>()?;

    let forms = secrets.raw_forms();
    let (mut found, mut how, mut left) = (vec![], Workspaces::default(), MOST);
    for (name, folder, path) in all {
        let one = match place(Path::new(&folder), &path, &kept_away) {
            Some(file) => look(&file, secrets, &forms, &mut left),
            None => One::Skipped,
        };
        match one {
            One::Skipped => how.skipped += 1,
            One::Clean => how.looked += 1,
            One::Found => {
                how.looked += 1;
                found.push(Beyond {
                    kind: BeyondKind::WorkspaceFile,
                    place: secrets.masked(&format!("{name}: {path}")),
                    at: None,
                });
            }
        }
    }
    Ok((found, how))
}

/// 読んでよいファイルの場所。作業場所の外を指すものと、利用者が読ませないと決めた場所は `None`
fn place(folder: &Path, path: &str, kept_away: &BTreeSet<String>) -> Option<PathBuf> {
    let path = Path::new(path);
    let inside = match path.is_absolute() {
        true => path.strip_prefix(folder).ok()?,
        false => path,
    };
    let plain = |part: Component<'_>| matches!(part, Component::Normal(_) | Component::CurDir);
    if !folder.is_absolute() || !inside.components().all(plain) {
        return None;
    }
    let file = folder.join(inside);
    let key = acz_os_platform::workspace_path_key(file.to_str()?);
    (!kept_away.iter().any(|one| within(&key, one)))
        .then_some(file)
        .filter(|_| !passes_a_link(folder, inside))
}

/// 途中にリンクがあれば、たどらない。作業場所の外へ出ることがある
fn passes_a_link(folder: &Path, inside: &Path) -> bool {
    let mut here = folder.to_owned();
    inside.components().any(|part| {
        here.push(part);
        fs::symlink_metadata(&here).is_ok_and(|found| found.file_type().is_symlink())
    })
}

fn look(file: &Path, secrets: &Secrets, forms: &Secrets, left: &mut u64) -> One {
    let size = match fs::symlink_metadata(file) {
        // 消えたファイルには、もう残っていない
        Err(error) if error.kind() == ErrorKind::NotFound => return One::Clean,
        Ok(found) if found.is_file() => found.len(),
        _ => return One::Skipped,
    };
    if size > LARGEST || size > *left {
        return One::Skipped;
    }
    *left -= size;
    let found = match fs::read(file) {
        Ok(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) => secrets.count(text, false) > 0,
            Err(_) => forms.in_bytes(&bytes),
        },
        Err(_) => return One::Skipped,
    };
    match found {
        true => One::Found,
        false => One::Clean,
    }
}
