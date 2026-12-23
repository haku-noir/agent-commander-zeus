//! ツールの結果。16 KBを超えたら、全文をDBの外の `results/` に置く（docs/DETAIL.md 3章）。
//!
//! 順番は、別の名前で書き終える、ディスクまで届ける、名前を変える、DBに参照を保存する。
//! どこで止まっても、残り得るのは参照のないファイルだけで、ファイルのない参照は残らない。
//! 参照のないファイルを消すのは、どの控えからも使われていないと確かめられる、控えの部品の仕事。

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use acz_os_platform::{FileLock, sync_dir};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::DataRoot;
use crate::db::{Reader, WriteTx, Writer};
use crate::{StoreError, Ulid};

/// これを超えたら、全文をDBの外に置く
const LIMIT: usize = 16 * 1024;
/// DBに残す、先頭と末尾の長さの上限
const EDGE: usize = 4 * 1024;

/// 書きかけのファイルの印
const UNFINISHED: &str = "part";

/// DBに保存できるようになった、ツールの結果。大きいものは、全文を置き終えている
#[derive(Debug, Clone)]
pub struct Kept(Body);

#[derive(Debug, Clone)]
enum Body {
    Small(String),
    Large {
        head: String,
        tail: String,
        size: usize,
        digest: [u8; 32],
    },
}

/// 大きなツールの結果を置く口。写して、別のスレッドで使える。
///
/// `sky/lock` を一緒に持つ。書きかけのファイルを片付けるのは、鍵を取って開くときだけなので、
/// この口が残っている間に、置いている途中のファイルが消されることはない
#[derive(Clone)]
pub struct ResultStore(Arc<Held>);

struct Held {
    files: Results,
    /// 同じ内容を同時に置いても、書きかけの名前が重ならないようにする
    next: AtomicU64,
    placing: Mutex<()>,
    _lock: FileLock,
}

impl ResultStore {
    /// 鍵を取った後に、一度だけ作る。前の回の書きかけを消し、フォルダを用意する
    pub(crate) fn open(root: &DataRoot, lock: FileLock) -> Result<Self, StoreError> {
        let files = Results::new(root);
        fs::create_dir_all(&files.0)?;
        // 初めて作ったときに、フォルダそのものが失われないようにする
        sync_dir(&root.sky())?;
        files.clear_unfinished()?;
        Ok(Self(Arc::new(Held {
            files,
            next: AtomicU64::new(0),
            placing: Mutex::new(()),
            _lock: lock,
        })))
    }

    pub(crate) fn files(&self) -> &Results {
        &self.0.files
    }

    /// ツールの結果を保存できる形にする。大きければ、ここで全文を置き終える
    pub fn keep(&self, text: &str) -> Result<Kept, StoreError> {
        if text.len() <= LIMIT {
            return Ok(Kept(Body::Small(text.to_owned())));
        }
        let digest = self.place(text)?;
        Ok(Kept(Body::Large {
            head: text[..text.floor_char_boundary(EDGE)].to_owned(),
            tail: text[text.ceil_char_boundary(text.len() - EDGE)..].to_owned(),
            size: text.len(),
            digest,
        }))
    }

    fn place(&self, text: &str) -> Result<[u8; 32], StoreError> {
        let files = &self.0.files;
        let digest = Sha256::digest(text).into();
        let path = files.path(&digest);
        let folder = path.parent().expect("results/ の中");
        // 前に置いたものが読めるなら使う。壊れていれば、正しい内容で置き直す
        if files.read(&digest).is_err() {
            fs::create_dir_all(folder)?;
            let number = self.0.next.fetch_add(1, Ordering::Relaxed);
            let unfinished = files.0.join(format!("{number}.{UNFINISHED}"));
            let mut file = GzEncoder::new(File::create(&unfinished)?, Compression::default());
            file.write_all(text.as_bytes())?;
            file.finish()?.sync_all()?;
            #[cfg(test)]
            crate::stop::at("result:written");
            let _one = self
                .0
                .placing
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // 書いている間に、同じ内容が置かれていることがある
            if files.read(&digest).is_ok() {
                fs::remove_file(&unfinished)?;
            } else {
                fs::rename(&unfinished, &path)?;
            }
            #[cfg(test)]
            crate::stop::at("result:placed");
        }
        // 名前の変更も届ける。前の回が、変えた直後に止まっていることもある
        for folder in [folder, &files.0] {
            sync_dir(folder)?;
        }
        Ok(digest)
    }
}

impl Writer {
    /// ツールの結果の全文
    pub fn full_result(&self, event: Ulid) -> Result<Option<String>, StoreError> {
        full_result(&self.conn, self.results.files(), event)
    }
}

impl Reader {
    /// ツールの結果の全文
    pub fn full_result(&self, event: Ulid) -> Result<Option<String>, StoreError> {
        full_result(&self.conn, &self.results, event)
    }
}

impl WriteTx<'_> {
    /// ツールの結果を、会話の記録に足す。`data` は、ツールの名前などのオブジェクト
    pub fn add_tool_result(
        &mut self,
        thread: Ulid,
        turn: u64,
        data: &Value,
        result: &Kept,
    ) -> Result<Ulid, StoreError> {
        let (text, head, tail, size, digest) = match &result.0 {
            Body::Small(text) => (Some(text), None, None, None, None),
            Body::Large {
                head,
                tail,
                size,
                digest,
            } => {
                // 別のデータに置いたものや、もう無いものを指さない
                if !self.results.path(digest).try_exists()? {
                    return Err(StoreError::ResultLost);
                }
                (None, Some(head), Some(tail), Some(size), Some(digest))
            }
        };
        let (id, at) = (self.new_id()?, self.now());
        self.conn().execute(
            "INSERT INTO events (id, thread_id, turn, kind, at, data, text, result_head, result_tail,
                 result_size, result_digest)
             VALUES (?1, ?2, ?3, 'tool_result', ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id.to_string(),
                thread.to_string(),
                turn as i64,
                at,
                data.to_string(),
                text,
                head,
                tail,
                size.map(|size| *size as i64),
                digest
            ],
        )?;
        Ok(id)
    }
}

/// 記録がないか、消してあれば `None`
fn full_result(
    conn: &Connection,
    results: &Results,
    event: Ulid,
) -> Result<Option<String>, StoreError> {
    let found: Option<(Option<String>, Option<[u8; 32]>)> = conn
        .query_row(
            "SELECT text, result_digest FROM events WHERE id = ?1 AND kind = 'tool_result'",
            [event.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match found {
        Some((None, Some(digest))) => results.read(&digest).map(Some),
        Some((text, _)) => Ok(text),
        None => Ok(None),
    }
}

/// `results/` のフォルダ。名前は全文の照合値なので、同じ内容は一つだけになる
pub(crate) struct Results(PathBuf);

impl Results {
    pub(crate) fn new(root: &DataRoot) -> Self {
        Self(root.results())
    }

    pub(crate) fn path(&self, digest: &[u8; 32]) -> PathBuf {
        let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        self.0.join(&name[..2]).join(format!("{name}.gz"))
    }

    /// 全文を読み、照合値と比べる
    fn read(&self, digest: &[u8; 32]) -> Result<String, StoreError> {
        let mut text = String::new();
        let read = File::open(self.path(digest))
            .and_then(|file| GzDecoder::new(file).read_to_string(&mut text));
        match read {
            Ok(_) if Sha256::digest(&text)[..] == digest[..] => Ok(text),
            _ => Err(StoreError::ResultLost),
        }
    }

    /// 途中で止まって残った、書きかけのファイルを消す。鍵を取った後に呼ぶ
    fn clear_unfinished(&self) -> Result<(), StoreError> {
        for file in fs::read_dir(&self.0)? {
            let path = file?.path();
            if path.extension().is_some_and(|found| found == UNFINISHED) {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}
