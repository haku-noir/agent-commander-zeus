//! DBの外のファイルの中を探すことと、消した後の確かめ。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use flate2::read::GzDecoder;
use rusqlite::Connection;
use serde::Serialize;

use super::needle::Secrets;
use super::table::{Finder, Paper, Place, Swap, Swaps};
use crate::config::DataRoot;
use crate::db::beside;
use crate::id::{ms_of, rfc3339};
use crate::results::ResultStore;
use crate::sealed::unfinished;
use crate::{StoreError, Ulid, digest};

/// これより大きい文章は、エスケープの重なりまでは読み解かず、続きを読みながら探す
const WHOLE: u64 = 64 * 1024 * 1024;

/// SQLiteが鍵に使う所。Windowsでは、ほかが開いている間は読めない。中身は置かれない
const LOCKED: std::ops::Range<u64> = 0x4000_0000..0x4000_0200;

/// 消した後に、まだある所
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    /// DBの中なら `events.text:<番号>`、ほかは `sky/` の中のファイル
    pub place: String,
    pub reference: Option<String>,
    /// 残っているのではなく、消した後に、また書かれた
    pub again: bool,
    /// また書かれた時刻。分からなければ `None`
    pub at: Option<String>,
}

/// 中を調べられない添付（画像など）。消すかは、利用者が選ぶ
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OtherAttachment {
    pub id: String,
    /// 文章ではないが、文字列がそのままの形で入っている
    pub found: bool,
}

/// 大きなツールの結果を読んで確かめる。`place` なら、消した後の結果も置く
pub(super) fn look_at_results(
    store: &ResultStore,
    secrets: &Secrets,
    swaps: &mut Swaps,
    digests: impl IntoIterator<Item = [u8; 32]>,
    place: bool,
) -> Result<Vec<String>, StoreError> {
    let mut unread = vec![];
    for digest in digests {
        if swaps.known.contains(&digest) {
            continue;
        }
        let Ok(text) = store.files().read(&digest) else {
            // 壊れていても、読める所までに入っていることがある
            let path = store.files().path(&digest);
            match in_file(&path, &secrets.raw_forms(), true) {
                Ok(true) => {
                    _ = swaps.hits.insert(
                        digest,
                        Swap {
                            count: 1,
                            new: None,
                        },
                    )
                }
                Ok(false) => unread.push(digest::hex(&digest)),
                // ファイルがない
                Err(_) => {}
            }
            continue;
        };
        swaps.known.insert(digest);
        let count = secrets.count(&text, false);
        if count > 0 {
            let new = match secrets.erased(&text, false).first() {
                Some(new) if place => Some(store.keep(new)?),
                _ => None,
            };
            swaps.hits.insert(digest, Swap { count, new });
        }
    }
    Ok(unread)
}

/// 添付を読んで確かめる。`place` なら、消した後の中身を、書きかけの名前で置く
pub(super) fn look_at_attachments(
    root: &DataRoot,
    conn: &Connection,
    secrets: &Secrets,
    chosen: &[Ulid],
    place: bool,
) -> Result<(BTreeMap<String, Paper>, Vec<OtherAttachment>), StoreError> {
    let (mut papers, mut others) = (BTreeMap::new(), vec![]);
    let folder = root.attachments();
    let files = match fs::read_dir(&folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok((papers, others)),
        files => files?,
    };
    for file in files {
        let path = file?.path();
        let name = path.file_name().and_then(|name| name.to_str());
        let Some(id) = name.and_then(|name| name.parse::<Ulid>().ok()) else {
            continue;
        };
        let bytes = fs::read(&path)?;
        let new = if chosen.contains(&id) {
            Some((1, vec![]))
        } else if let Some((text, wide)) = as_text(&bytes) {
            let count = secrets.count(&text, false);
            let new = secrets.erased(&text, false).into_iter().next();
            (count > 0).then(|| (count, as_bytes(&new.unwrap_or_default(), wide)))
        } else {
            let found = secrets.raw_forms().in_bytes(&bytes);
            let id = id.to_string();
            others.push(OtherAttachment { id, found });
            None
        };
        let digest = digest::of(&bytes);
        let paper = match new {
            Some((count, new)) => {
                if place {
                    let unfinished = unfinished(&path);
                    fs::write(&unfinished, &new)?;
                    File::options().write(true).open(&unfinished)?.sync_all()?;
                }
                Paper {
                    count,
                    bytes: new.len() as u64,
                    digest: digest::of(&new),
                }
            }
            None => {
                // 記録と合うものだけ。前に置き換え終えていれば、控えの中の記録が古い
                let sql = "SELECT 1 FROM attachments WHERE id = ?1 AND digest = ?2";
                let mut read = conn.prepare_cached(sql)?;
                if !read.exists(rusqlite::params![id.to_string(), digest])? {
                    continue;
                }
                Paper {
                    count: 0,
                    bytes: bytes.len() as u64,
                    digest,
                }
            }
        };
        papers.insert(id.to_string(), paper);
    }
    if place && papers.values().any(|paper| paper.count > 0) {
        acz_os_platform::sync_dir(&folder)?;
    }
    Ok((papers, others))
}

/// UTF-16なら、2バイトの並びの順（小さい方が先か）も返す
fn as_text(bytes: &[u8]) -> Option<(String, Option<bool>)> {
    let little = match bytes {
        [0xFF, 0xFE, ..] => true,
        [0xFE, 0xFF, ..] => false,
        _ if bytes.contains(&0) => return None,
        _ => return Some((std::str::from_utf8(bytes).ok()?.to_owned(), None)),
    };
    let units = bytes.as_chunks::<2>().0.iter().map(|two| {
        if little {
            u16::from_le_bytes(*two)
        } else {
            u16::from_be_bytes(*two)
        }
    });
    let text = char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .ok()?;
    bytes
        .len()
        .is_multiple_of(2)
        .then_some((text, Some(little)))
}

fn as_bytes(text: &str, wide: Option<bool>) -> Vec<u8> {
    match wide {
        None => text.as_bytes().to_vec(),
        Some(true) => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Some(false) => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    }
}

/// 続きを読みながら、バイト列を探す。圧縮したものは広げる。壊れていれば、読める所まで
fn in_file(path: &Path, forms: &Secrets, packed: bool) -> Result<bool, StoreError> {
    let mut file = File::open(path)?;
    if packed {
        return Ok(in_stream(&mut GzDecoder::new(file), forms, true)?);
    }
    let size = file.metadata()?.len();
    if size <= LOCKED.start {
        return Ok(in_stream(&mut file, forms, false)?);
    }
    let first = in_stream(&mut (&mut file).take(LOCKED.start), forms, false)?;
    file.seek(SeekFrom::Start(LOCKED.end))?;
    Ok(first || in_stream(&mut file, forms, false)?)
}

fn in_stream(from: &mut impl Read, forms: &Secrets, broken: bool) -> std::io::Result<bool> {
    let keep = forms.longest().saturating_sub(1);
    let mut part = vec![0; (1 << 20) + keep];
    let mut have = 0;
    loop {
        let size = match from.read(&mut part[have..]) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) if broken => 0,
            size => size?,
        };
        if size == 0 {
            return Ok(false);
        }
        have += size;
        if forms.in_bytes(&part[..have]) {
            return Ok(true);
        }
        // 切れ目にまたがる分だけを、次に回す
        let rest = have.saturating_sub(keep);
        part.copy_within(rest..have, 0);
        have -= rest;
    }
}

/// 消した後の確かめの結果
#[derive(Debug, Default)]
pub(super) struct Checked {
    pub(super) left: Vec<Left>,
    pub(super) unread: Vec<String>,
    pub(super) raw: bool,
}

/// 確かめに要るもの
pub(super) struct Check<'a> {
    pub(super) store: &'a ResultStore,
    pub(super) conn: &'a Connection,
    pub(super) secrets: &'a Secrets,
    /// 消した時刻
    pub(super) at: &'a str,
    /// 消したすぐ後にも残っていた所
    pub(super) kept: &'a [Place],
    /// 利用者が、残ると承知した控えと、壊れて移したDB
    pub(super) accepted: &'a [String],
}

impl Check<'_> {
    /// `sky/` の全ファイルに、文字列が残っていないか
    pub(super) fn run(&self, swaps: &mut Swaps) -> Result<Checked, StoreError> {
        let mut checked = Checked::default();
        swaps.hits.clear();
        // 名前が照合値のファイルは、中身が変わらない。まだ読んでいないものだけを読む
        checked.unread =
            look_at_results(self.store, self.secrets, swaps, self.store.all()?, false)?;
        let root = self.store.root();
        let (papers, _) = look_at_attachments(root, self.conn, self.secrets, &[], false)?;
        let finder = Finder::new(self.secrets, swaps, &papers);
        let found = finder.scan(self.conn)?;
        for (place, time) in found.with_times(self.conn)? {
            // 消した確定の中で、もう一度探してある。その時になかったものは、後から書かれた
            let again = !self.kept.iter().any(|one| {
                (&one.table, &one.column, &one.row) == (&place.table, &place.column, &place.row)
            });
            let time = time.filter(|time| again && time.as_str() >= self.at);
            checked.left.push(Left {
                place: format!("{}.{}:{}", place.table, place.column, place.row),
                reference: place.reference,
                again,
                at: time,
            });
        }

        let root = self.store.root();
        for digest in swaps.hits.keys() {
            let path = self.store.files().path(digest);
            if path.try_exists()? {
                let name = format!("results/{}.gz", digest::hex(digest));
                checked.left.push(self.file(name, &path, true));
            }
        }

        // 番号やACZの決めた言葉と重なる文字列は、ファイルのバイト列では見分けられない
        let sql = "SELECT group_concat(sql, ' ') FROM sqlite_schema";
        let schema: String = self.conn.query_row(sql, [], |row| row.get(0))?;
        checked.raw = !self.secrets.like_a_number()
            && self.secrets.count(&schema, false) == 0
            && finder.fixed(self.conn)?.is_empty();
        let in_db = !found.is_empty();
        let forms = self.secrets.raw_forms();
        let sky = root.sky();
        let mut folders = vec![sky.clone()];
        while let Some(folder) = folders.pop() {
            let files = match fs::read_dir(&folder) {
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                files => files?,
            };
            for file in files {
                let file = file?;
                let path = file.path();
                let inside = path.strip_prefix(&sky).unwrap_or(&path);
                let inside = inside.to_string_lossy().replace('\\', "/");
                if self.passes(&inside) {
                    continue;
                }
                let shown = self.secrets.masked(&inside);
                let named = checked.raw && shown != inside;
                if file.file_type()?.is_dir() {
                    if named {
                        checked.left.push(self.file(shown, &path, false));
                    }
                    folders.push(path);
                    continue;
                }
                let db = [root.db(), beside(&root.db(), "-wal")].contains(&path);
                // ACZの書いた、番号と照合値の並び
                let numbers = db || inside.starts_with("backup/") || !inside.contains('/');
                if numbers && !checked.raw {
                    continue;
                }
                // 控えは、消した後に置き直しているので、書いた時刻では見分けられない
                let timed = !db && !inside.starts_with("backup/");
                match self.in_one(&path, &inside, &forms) {
                    Ok(true) if db && in_db => {}
                    Ok(true) => checked.left.push(self.file(shown, &path, timed)),
                    Ok(false) if named => checked.left.push(self.file(shown, &path, timed)),
                    Ok(false) => {}
                    // 調べている間に消えた
                    Err(StoreError::Io(error)) if error.kind() == ErrorKind::NotFound => {}
                    Err(_) => checked.unread.push(shown),
                }
            }
        }
        Ok(checked)
    }

    /// 見なくてよいもの。鍵のファイルと、SQLiteが動いている間だけ使うページの番号の表には、中身がない。
    /// 結果のファイルは、もう読んである
    fn passes(&self, inside: &str) -> bool {
        let name = inside.strip_prefix("backup/").unwrap_or(inside);
        let name = name.strip_prefix("broken-").unwrap_or(name);
        let id = name.split(['.', '/']).next().unwrap_or_default();
        let made = inside.starts_with("results/") && inside.ends_with(".gz");
        ["lock", "acz.sqlite3-shm"].contains(&inside)
            || made
            || self.accepted.iter().any(|one| one == id)
    }

    fn in_one(&self, path: &Path, inside: &str, forms: &Secrets) -> Result<bool, StoreError> {
        let packed = inside.starts_with("backup/") && inside.ends_with(".gz");
        let db = inside.starts_with("acz.sqlite3");
        if !packed && !db && fs::metadata(path)?.len() <= WHOLE {
            let bytes = fs::read(path)?;
            if let Some((text, _)) = as_text(&bytes) {
                return Ok(self.secrets.count(&text, false) > 0);
            }
            return Ok(forms.in_bytes(&bytes));
        }
        in_file(path, forms, packed)
    }

    /// ファイルとして見つかった所。DBのほかは、書いた時刻で、後から書かれたかを決める
    fn file(&self, place: String, path: &Path, timed: bool) -> Left {
        let written = fs::metadata(path).and_then(|found| found.modified()).ok();
        let written = written
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_millis() as u64);
        let written = written.filter(|at| timed && ms_of(self.at).is_some_and(|then| *at > then));
        Left {
            place,
            reference: None,
            again: written.is_some(),
            at: written.map(rfc3339),
        }
    }
}

/// 消した結果のファイルを消してよいか：今のDBから指されていないか
pub(super) fn in_use(conn: &Connection, digest: &[u8; 32]) -> Result<bool, StoreError> {
    let sql = "SELECT 1 FROM events WHERE result_digest = ?1";
    Ok(conn.prepare_cached(sql)?.exists([digest])?)
}

/// DBが指していて、まだ確かめていない結果
pub(super) fn not_known(conn: &Connection, swaps: &Swaps) -> Result<Vec<[u8; 32]>, StoreError> {
    let sql = "SELECT DISTINCT result_digest FROM events WHERE result_digest IS NOT NULL";
    let mut read = conn.prepare(sql)?;
    let all = read.query_map([], |row| row.get(0))?;
    let all: Vec<[u8; 32]> = all.collect::<Result<_, _>>()?;
    Ok(all
        .into_iter()
        .filter(|one| !swaps.known.contains(one) && !swaps.hits.contains_key(one))
        .collect())
}

/// 失われる結果の数。使えない控えの記録が読めたときだけ分かる
pub(super) fn lost(results: &BTreeSet<String>, swaps: &Swaps) -> u64 {
    let gone = |one: &&String| {
        digest::from_hex(one).is_some_and(|digest| swaps.hits.contains_key(&digest))
    };
    results.iter().filter(gone).count() as u64
}
