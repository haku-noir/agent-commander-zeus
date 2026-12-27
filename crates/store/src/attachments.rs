//! 添付（docs/DETAIL.md 3章）。行は `attachments` の表、中身は `attachments/<番号>.<形から決めた拡張子>`。
//! 元の名前は行にだけ持つ。
//!
//! 置く順番は、別の名前で書き終える、名前を変える、行を保存する。名前を変えるのと行の保存は、書く口の一つの仕事
//! なので、消去や会話の削除と重ならない。

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use acz_os_platform::sync_dir;
use acz_rules::ThreadId;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::backup::{Files, broken_dbs};
use crate::config::DataRoot;
use crate::db::{Reader, Writer};
use crate::redact::GONE;
use crate::requests::{Applied, Item, Operation};
use crate::sealed::UNFINISHED;
use crate::turns::{ChangeError, open_thread, thread_key};
use crate::{StoreError, Ulid, digest};

/// 一つの添付の大きさの上限
pub const MOST_ATTACHMENT: usize = 20 << 20;
/// 名前の長さの上限（文字数）
const NAME: usize = 100;
/// 上げている途中のファイルの拡張子。鍵を取って開くときに消す
const UPLOADING: &str = "upload";
/// どの入力にも入っていないものを、残しておく時間
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// 受け付ける形の `media_type` と拡張子
type Form = (&'static str, &'static str);

/// 文字の形が分からない文章。本文には入れず、名前とパスだけを渡し、エージェントが自分で読む
const UNREAD: Form = ("application/x-unknown-text", "txt");

/// 中身から形を決める。申告と名前は使わない。受け付けない形と、空は `None`
fn form_of(bytes: &[u8]) -> Option<Form> {
    let at =
        |from: usize, what: &[u8]| bytes.get(from..).is_some_and(|rest| rest.starts_with(what));
    Some(match bytes {
        [] => return None,
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => ("image/png", "png"),
        [0xff, 0xd8, 0xff, ..] => ("image/jpeg", "jpg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => ("image/gif", "gif"),
        _ if at(0, b"RIFF") && at(8, b"WEBP") => ("image/webp", "webp"),
        _ if at(0, b"RIFF") && at(8, b"WAVE") => ("audio/wav", "wav"),
        _ if at(0, b"%PDF-") => ("application/pdf", "pdf"),
        [b'I', b'D', b'3', 2..=4, 0, ..] | [0xff, 0xfb | 0xfa | 0xf3 | 0xf2, _, _, ..] => {
            ("audio/mpeg", "mp3")
        }
        [b'O', b'g', b'g', b'S', 0, ..] => ("audio/ogg", "ogg"),
        [b'f', b'L', b'a', b'C', 0 | 0x80, ..] => ("audio/flac", "flac"),
        [0, _, _, _, b'f', b't', b'y', b'p', a, b, c, d, ..] => match &[*a, *b, *c, *d] {
            b"M4A " | b"M4B " => ("audio/mp4", "m4a"),
            b"qt  " => ("video/quicktime", "mov"),
            b"isom" | b"iso2" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"avc1"
            | b"dash" | b"M4V " | b"MSNV" => ("video/mp4", "mp4"),
            _ => return None,
        },
        [0x1a, 0x45, 0xdf, 0xa3, ..] if holds(&bytes[..bytes.len().min(64)], b"webm") => {
            ("video/webm", "webm")
        }
        [b'P', b'K', 3, 4, ..] => return office(bytes),
        [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, ..] => return old_office(bytes),
        _ if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() => ("text/plain", "txt"),
        // 先頭に印のあるUTF-16と、UTF-8でない文章（Shift_JISなど）
        [0xff, 0xfe, ..] | [0xfe, 0xff, ..] => UNREAD,
        _ if !bytes.contains(&0) => UNREAD,
        _ => return None,
    })
}

fn holds(bytes: &[u8], what: &[u8]) -> bool {
    bytes.windows(what.len()).any(|one| one == what)
}

/// ZIPの中の、OfficeとOpenDocumentの形。ほかのZIPは受けない
fn office(bytes: &[u8]) -> Option<Form> {
    // OpenDocumentは、先頭に `mimetype` という名前で、形の名前を圧縮せずに置く
    let open = bytes
        .get(30..)?
        .strip_prefix(b"mimetypeapplication/vnd.oasis.opendocument.");
    if let Some(open) = open {
        return [
            ("text", ("application/vnd.oasis.opendocument.text", "odt")),
            (
                "spreadsheet",
                ("application/vnd.oasis.opendocument.spreadsheet", "ods"),
            ),
            (
                "presentation",
                ("application/vnd.oasis.opendocument.presentation", "odp"),
            ),
        ]
        .into_iter()
        .find_map(|(kind, form)| open.starts_with(kind.as_bytes()).then_some(form));
    }
    // 中の名前の一覧は、末尾にある
    let tail = &bytes[bytes.len().saturating_sub(1 << 20)..];
    if !holds(tail, b"[Content_Types].xml") {
        return None;
    }
    [
        (
            "word/document.xml",
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "docx",
            ),
        ),
        (
            "xl/workbook.xml",
            (
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "xlsx",
            ),
        ),
        (
            "ppt/presentation.xml",
            (
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                "pptx",
            ),
        ),
    ]
    .into_iter()
    .find_map(|(inside, form)| holds(tail, inside.as_bytes()).then_some(form))
}

/// 前の形のOffice。中の流れの名前（UTF-16）で見分ける
fn old_office(bytes: &[u8]) -> Option<Form> {
    [
        ("WordDocument", ("application/msword", "doc")),
        ("Workbook", ("application/vnd.ms-excel", "xls")),
        (
            "PowerPoint Document",
            ("application/vnd.ms-powerpoint", "ppt"),
        ),
    ]
    .into_iter()
    .find_map(|(stream, form)| {
        let wide: Vec<u8> = stream.encode_utf16().flat_map(u16::to_le_bytes).collect();
        holds(bytes, &wide).then_some(form)
    })
}

/// 画面とエージェントに出せる名前。フォルダの部分、改行と制御文字、見えない向きの指定を除き、長さを切る
fn clean_name(name: &str) -> String {
    let unseen = |one: char| {
        one.is_control()
            || matches!(one, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let seen: String = base.chars().filter(|one| !unseen(*one)).collect();
    let cut: String = seen.trim().chars().take(NAME).collect();
    match cut.trim_end() {
        "" | "." | ".." => "添付".into(),
        kept => kept.into(),
    }
}

/// `attachments/` のファイル名が、どの添付のものか。書きかけと、消す印は、数えない
pub(crate) fn owner(name: &str) -> Option<Ulid> {
    let (id, kind) = name.split_once('.').unwrap_or((name, ""));
    let working = kind.contains('.') || [UNFINISHED, GONE, UPLOADING].contains(&kind);
    (!working).then(|| id.parse().ok()).flatten()
}

/// `folder` のファイル。フォルダがなければ、なし
fn listed(folder: &Path) -> Result<Vec<(String, PathBuf)>, StoreError> {
    let files = match fs::read_dir(folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
        files => files?,
    };
    let mut found = vec![];
    for file in files {
        let file = file?;
        if let Some(name) = file.file_name().to_str() {
            found.push((name.to_owned(), file.path()));
        }
    }
    Ok(found)
}

/// その番号の添付の、中身のファイル
pub(crate) fn files_of(root: &DataRoot, id: &str) -> Result<Vec<PathBuf>, StoreError> {
    let id = id.parse::<Ulid>().ok();
    let found = listed(&root.attachments())?.into_iter();
    Ok(found
        .filter(|(name, _)| id.is_some() && owner(name) == id)
        .map(|(_, path)| path)
        .collect())
}

/// 前の回の、上げている途中のファイルを消す。鍵を取って開くときに呼ぶ
pub(crate) fn clear_uploading(root: &DataRoot) -> Result<(), StoreError> {
    for (_, path) in listed(&root.attachments())? {
        if path.extension().is_some_and(|found| found == UPLOADING) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// 書き終えて、まだ置いていない添付。捨てると、ファイルを消す
#[derive(Debug)]
pub struct Staged {
    path: PathBuf,
    form: Form,
    bytes: usize,
    digest: [u8; 32],
}

impl Drop for Staged {
    fn drop(&mut self) {
        // 置いた後は、この名前のファイルはない。消せなくても、次に開くときに消える
        let _ = fs::remove_file(&self.path);
    }
}

/// 中身を、上げている途中の名前で書き終える。受け付けない形と、空と、大きすぎるものは `None`。
/// 書く口を使わないので、会話の保存を待たせない
pub fn stage_attachment(root: &DataRoot, body: &[u8]) -> Result<Option<Staged>, StoreError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let form = form_of(body).filter(|_| body.len() <= MOST_ATTACHMENT);
    let Some(form) = form else {
        return Ok(None);
    };
    let folder = root.attachments();
    fs::create_dir_all(&folder)?;
    let (process, next) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let staged = Staged {
        path: folder.join(format!("{process}-{next}.{UPLOADING}")),
        form,
        bytes: body.len(),
        digest: digest::of(body),
    };
    let mut file = File::create(&staged.path)?;
    file.write_all(body)?;
    file.sync_all()?;
    Ok(Some(staged))
}

/// 置いた添付
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    pub id: Ulid,
    pub name: String,
    pub media_type: &'static str,
    pub bytes: usize,
    /// 前に受けた操作の送り直し。何も足していない
    pub again: bool,
}

/// 保存してある添付。`path` は、中身のファイル
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    pub path: PathBuf,
}

/// どれも、この会話に上げた添付か。同じ番号が二つあれば、偽
pub(crate) fn all_of(conn: &Connection, who: ThreadId, files: &[Ulid]) -> Result<bool, StoreError> {
    let sql = "SELECT count(*) FROM attachments
               WHERE thread_id = ?1 AND id IN (SELECT value FROM json_each(?2))";
    let named: Vec<String> = files.iter().map(ToString::to_string).collect();
    let thread = Ulid::from_number(who.0).to_string();
    let params = params![thread, serde_json::json!(named).to_string()];
    let found: i64 = conn.query_row(sql, params, |row| row.get(0))?;
    Ok(usize::try_from(found) == Ok(files.len()))
}

/// どれも、移す元の入力 `from` が指していた添付か
pub(crate) fn pointed_by(
    conn: &Connection,
    from: Ulid,
    files: &[Ulid],
) -> Result<bool, StoreError> {
    let sql = "SELECT count(*) FROM turn_inputs AS i, json_each(i.attachments) AS a
               WHERE i.id = ?1 AND a.value IN (SELECT value FROM json_each(?2))";
    let named: Vec<String> = files.iter().map(ToString::to_string).collect();
    let params = params![from.to_string(), serde_json::json!(named).to_string()];
    let found: i64 = conn.query_row(sql, params, |row| row.get(0))?;
    Ok(usize::try_from(found) == Ok(files.len()))
}

impl Reader {
    /// どれも、この会話に上げた添付か
    pub fn has_attachments(&self, who: ThreadId, files: &[Ulid]) -> Result<bool, StoreError> {
        all_of(&self.conn, who, files)
    }

    /// 行と中身のファイルが、両方あるもの
    pub fn attachment(&self, root: &DataRoot, id: Ulid) -> Result<Option<Attachment>, StoreError> {
        let id = id.to_string();
        let sql = "SELECT name, media_type FROM attachments WHERE id = ?1";
        let found = self
            .conn
            .query_row(sql, [&id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let path = files_of(root, &id)?.into_iter().next();
        Ok(found
            .zip(path)
            .map(|((name, media_type), path)| Attachment {
                name,
                media_type,
                path,
            }))
    }
}

impl Writer {
    /// 開いている会話に、添付を置く。同じ操作IDの送り直しには、前の番号を返す
    pub fn add_attachment(
        &mut self,
        op: Ulid,
        caller: &str,
        thread: ThreadId,
        name: &str,
        staged: &Staged,
    ) -> Result<Attached, ChangeError> {
        let me = thread_key(thread);
        let name = clean_name(name);
        let (media_type, extension) = staged.form;
        let input = json!([me, name, digest::hex(&staged.digest)]);
        let operation = Operation {
            id: op,
            name: "attach",
            caller,
            input: &input,
        };
        let folder = self.result_store().root().attachments();
        let applied = self.apply(&operation, |tx| {
            open_thread(tx.conn(), &me)?;
            let id = tx.new_id().map_err(StoreError::from)?.to_string();
            let at = tx.now();
            let sql = "INSERT INTO attachments (id, thread_id, name, media_type, bytes, digest, at)
                       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
            let row = params![
                id,
                me,
                name,
                media_type,
                staged.bytes as i64,
                staged.digest,
                at
            ];
            tx.conn().execute(sql, row).map_err(StoreError::from)?;
            // 行が保存されずに残ったファイルは、片付けで消える
            let kept = folder.join(format!("{id}.{extension}"));
            fs::rename(&staged.path, kept).map_err(StoreError::from)?;
            sync_dir(&folder).map_err(StoreError::from)?;
            Ok::<_, ChangeError>(vec![Item {
                reference: format!("acz:attachment/{id}"),
                state: None,
                version: None,
                rev: None,
                created: true,
            }])
        })?;
        let (items, again) = match applied {
            Applied::First(items) => (items, false),
            Applied::Again(items) => (items, true),
        };
        let id = items
            .first()
            .and_then(|item| item.reference.rsplit_once('/'));
        let id = id.and_then(|(_, id)| id.parse().ok());
        Ok(Attached {
            id: id.ok_or(ChangeError::NotThere("添付"))?,
            name,
            media_type,
            bytes: staged.bytes,
            again,
        })
    }

    /// 上げてから24時間、どの入力にも入っていない添付の行を消し、行のないファイルを消す。
    ///
    /// ファイルは、残っている控えのどれも指していないものだけを消す。控えの中身が分からない間と、
    /// 控えを作っている間は、行だけを消して、ファイルは次に回す
    pub fn sweep_attachments(&mut self) -> Result<(), StoreError> {
        let mut tx = self.begin()?;
        let at = tx.now();
        let sql = "DELETE FROM attachments
                   WHERE julianday(?1) - julianday(at) >= ?2 AND id NOT IN (
                       SELECT a.value FROM turn_inputs AS i, json_each(i.attachments) AS a)";
        let days = KEPT.as_secs_f64() / (24.0 * 60.0 * 60.0);
        tx.conn().execute(sql, params![at, days])?;
        tx.commit()?;

        let results = self.result_store();
        let root = results.root();
        let Ok(_sweeping) = results.start_sweeping() else {
            return Ok(());
        };
        if !broken_dbs(root)?.is_empty() {
            return Ok(());
        }
        let mut used = BTreeSet::new();
        let backups = Files::new(root);
        for one in backups.list()? {
            let Some(info) = backups.record(one.id)? else {
                return Ok(());
            };
            used.extend(info.attachments);
        }
        used.extend(used_attachments(&self.conn)?);
        let now = SystemTime::now();
        for (name, path) in listed(&root.attachments())? {
            let done = owner(&name).is_some_and(|id| !used.contains(&id.to_string()))
                || path.extension().is_some_and(|found| found == UPLOADING);
            // 書いたばかりのものは、これから行ができるかもしれない
            let old = done
                && fs::metadata(&path)?
                    .modified()
                    .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age >= KEPT));
            if old {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}

/// 行のある添付の番号
pub(crate) fn used_attachments(
    conn: &rusqlite::Connection,
) -> Result<BTreeSet<String>, StoreError> {
    let mut read = conn.prepare("SELECT id FROM attachments")?;
    let found = read.query_map([], |row| row.get(0))?;
    Ok(found.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_comes_from_the_bytes() {
        let kind = |bytes: &[u8]| form_of(bytes).map(|form| form.1);
        let mp4 = |brand: &[u8]| [b"\0\0\0\x18ftyp", brand, b"\0\0\0\0"].concat();
        let zip = |inside: &str| [b"PK\x03\x04\0\0", inside.as_bytes()].concat();
        let odt = [
            b"PK\x03\x04".as_slice(),
            &[0; 26],
            b"mimetypeapplication/vnd.oasis.opendocument.text",
        ]
        .concat();
        let old = |stream: &str| {
            let wide = stream.encode_utf16().flat_map(u16::to_le_bytes);
            let head = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0];
            head.into_iter().chain(wide).collect::<Vec<_>>()
        };
        for (bytes, expected) in [
            (b"\x89PNG\r\n\x1a\n\0".to_vec(), "png"),
            (b"\xff\xd8\xff\xe0\0".to_vec(), "jpg"),
            (b"GIF89a\0".to_vec(), "gif"),
            (b"RIFF\0\0\0\0WEBPVP8 ".to_vec(), "webp"),
            (b"RIFF\0\0\0\0WAVEfmt ".to_vec(), "wav"),
            (b"%PDF-1.7\n".to_vec(), "pdf"),
            (b"ID3\x04\0\0".to_vec(), "mp3"),
            (b"\xff\xfb\x90\0".to_vec(), "mp3"),
            (b"OggS\0\x02".to_vec(), "ogg"),
            (b"fLaC\0\0\0\x22".to_vec(), "flac"),
            (mp4(b"M4A "), "m4a"),
            (mp4(b"qt  "), "mov"),
            (mp4(b"isom"), "mp4"),
            (b"\x1a\x45\xdf\xa3\x42\x82\x84webm".to_vec(), "webm"),
            (zip("[Content_Types].xml word/document.xml"), "docx"),
            (zip("[Content_Types].xml xl/workbook.xml"), "xlsx"),
            (zip("[Content_Types].xml ppt/presentation.xml"), "pptx"),
            (odt, "odt"),
            (old("WordDocument"), "doc"),
            (old("Workbook"), "xls"),
            (old("PowerPoint Document"), "ppt"),
            // HTMLとSVGも、文章として受ける
            (b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(), "txt"),
            (b"<!doctype html><script>x()</script>".to_vec(), "txt"),
            ("本文\r\n".as_bytes().to_vec(), "txt"),
        ] {
            assert_eq!(kind(&bytes), Some(expected), "{bytes:?}");
        }
        for bytes in [
            vec![],
            b"text\0with nul".to_vec(),
            b"MZ\x90\0\x03\0".to_vec(),
            mp4(b"heic"),
            zip("readme.txt\0"),
            zip("[Content_Types].xml\0"),
            old("__substg1.0\0"),
            b"\x1a\x45\xdf\xa3\x42\x82\x88matroska\0".to_vec(),
        ] {
            assert_eq!(kind(&bytes), None, "{bytes:?}");
        }
        // UTF-8でない文章は、本文に入れない形で受ける
        for bytes in [
            b"\x82\xa0,\x82\xa2\r\n".as_slice(),
            b"\xff\xfe\x41\0",
            b"\xfe\xff\0\x41",
        ] {
            assert_eq!(form_of(bytes), Some(UNREAD), "{bytes:?}");
        }
    }

    #[test]
    fn names_are_made_showable() {
        assert_eq!(clean_name("図 1.png"), "図 1.png");
        assert_eq!(clean_name("..\\..\\a/b/見積.pdf"), "見積.pdf");
        assert_eq!(clean_name("a\r\nb\tc\u{7f}\u{202e}gnp.exe"), "abcgnp.exe");
        assert_eq!(clean_name(&"あ".repeat(300)), "あ".repeat(NAME));
        for empty in ["", "  ", "..", "a/", "\n\u{200b}"] {
            assert_eq!(clean_name(empty), "添付", "{empty:?}");
        }
    }

    #[test]
    fn working_files_belong_to_nobody() {
        let id = Ulid::from_number(7);
        for name in [format!("{id}"), format!("{id}.png"), format!("{id}.txt")] {
            assert_eq!(owner(&name), Some(id), "{name}");
        }
        for kind in ["part", "gone", "upload", "txt.part"] {
            assert_eq!(owner(&format!("{id}.{kind}")), None, "{kind}");
        }
        assert_eq!(owner("12-3.upload"), None);
    }
}
