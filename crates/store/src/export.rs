//! 全部を書き出す（docs/DETAIL.md 11章「書き出し」）。画面と端末のどちらから呼んでも、同じ形になる。
//!
//! 書き出し先は、新しいフォルダ一つ。
//!
//! - `acz.jsonl`：1行に1件のJSON。初めの行は `export`、終わりの行は `end`。`end` がなければ、途中まで。
//! - `results/<照合値>.txt`：DBの外に置いた、大きなツールの結果の全文。
//! - `attachments/<番号>`：添付。元の名前は、`attachment` の行にある。
//!
//! どの行も `type`、`ref`（`acz:` の参照。指せないものは `null`）、`data`（DBの列と同じ名前）を持つ。`ai` は、
//! AIに送ってよいかの値。`null` は、確かめたことがないので、どこにも送れない。値を持たない種類
//! （設定、役割、作業場所）には、`ai` の項目そのものがない。
//!
//! 書いている間は、フォルダの名前に `.part` を付け、書き終えてから名前を変える。どこへ書き出したかは、
//! 書き始める前に `sky/exports.json` に残す。書き出したものには、後の消去が届かないため。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::ai::AiValue;
use crate::backup::position;
use crate::config::DataRoot;
use crate::db::{Writer, connect_to_read, forms, generation};
use crate::digest;
use crate::results::{ResultStore, Working};
use crate::sealed::{self, Found, unfinished};
use crate::{StoreError, Ulid};

/// 書き出したものに添える説明。画面と端末でも、書き出す前と後に示す
pub const EXPORT_NOTICE: &str = "この書き出しは、ACZの外にあります。後からACZで会話や秘密を消しても、\
ここからは消えません。要らなくなったら、フォルダごと自分で消してください。";

/// 書き出しの形の版
const FORMAT: u32 = 1;

/// 行の値と参照を、どこから決めるか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Belongs {
    /// 会話に付かない。`acz:<種類>/<番号の列>` で指せるなら、その二つ
    Nowhere(Option<(&'static str, &'static str)>),
    Thread(&'static str),
    /// Threadの列と、Turnの列。Turnがなければ、Threadの値
    Turn(&'static str, &'static str),
    Message,
    /// 渡した一覧の、どれかが指している文
    GivenText,
}

pub(crate) struct Kind {
    pub(crate) table: &'static str,
    name: &'static str,
    belongs: Belongs,
    /// `data` に出す列。並びの順
    pub(crate) columns: &'static str,
    order: &'static str,
}

const fn kind(
    table: &'static str,
    name: &'static str,
    belongs: Belongs,
    columns: &'static str,
    order: &'static str,
) -> Kind {
    Kind {
        table,
        name,
        belongs,
        columns,
        order,
    }
}

/// 書き出す表と列。表か列を足したら、ここか [`LEFT_OUT`] に足すまで、`table_tests/exporting.rs` が落ちる
pub(crate) const EXPORTED: &[Kind] = &[
    kind(
        "repositories",
        "repository",
        Belongs::Nowhere(None),
        "id root_commit audience push_policy push_refs frozen_at",
        "id",
    ),
    kind(
        "workspaces",
        "workspace",
        Belongs::Nowhere(Some(("workspace", "id"))),
        "id name kind path repository_id made_from rev created_at archived_at",
        "id",
    ),
    kind(
        "workspace_projects",
        "workspace_project",
        Belongs::Nowhere(Some(("workspace", "workspace_id"))),
        "workspace_id project_ref",
        "workspace_id, project_ref",
    ),
    kind(
        "profiles",
        "profile",
        Belongs::Nowhere(Some(("profile", "id"))),
        "id name rev created_at archived_at",
        "id",
    ),
    kind(
        "profile_versions",
        "profile_version",
        Belongs::Nowhere(Some(("profile", "profile_id"))),
        "profile_id version instructions run permissions skills context at",
        "profile_id, version",
    ),
    kind(
        "shared_instructions",
        "shared_instruction",
        Belongs::Nowhere(None),
        "workspace_id version text at",
        "workspace_id, version",
    ),
    kind(
        "settings",
        "setting",
        Belongs::Nowhere(None),
        "key value updated_at",
        "key",
    ),
    kind(
        "scan_words",
        "scan_word",
        Belongs::Nowhere(None),
        "id kind word added_at",
        "id",
    ),
    kind(
        "tool_classes",
        "tool_class",
        Belongs::Nowhere(None),
        "tool class decided_at",
        "tool",
    ),
    kind(
        "path_rules",
        "path_rule",
        Belongs::Nowhere(None),
        "path ai added_at",
        "path_key",
    ),
    kind(
        "threads",
        "thread",
        Belongs::Thread("id"),
        "id title workspace_id profile_id provider model effort started_by forked_from forked_turn \
         continued_by rev created_at archived_at deleted_at",
        "id",
    ),
    kind(
        "thread_actors",
        "thread_actor",
        Belongs::Thread("thread_id"),
        "thread_id actor attached_at detached_at",
        "thread_id",
    ),
    kind(
        "sessions",
        "session",
        Belongs::Thread("thread_id"),
        "id thread_id provider provider_session_id workspace_id profile_id profile_version \
         shared_version workspace_version created_at ended_at end_reason",
        "id",
    ),
    kind(
        "turns",
        "turn",
        Belongs::Turn("thread_id", "number"),
        "thread_id number state why stopped_by returned created_at sent_at received_at ended_at \
         session_id model actual_model effort profile_id profile_version resumed answer_order \
         included undone",
        "thread_id, number",
    ),
    kind(
        "lost_turns",
        "lost_turns",
        Belongs::Thread("thread_id"),
        "thread_id first last at",
        "thread_id, first",
    ),
    kind(
        "turn_inputs",
        "input",
        Belongs::Turn("thread_id", "turn"),
        "id thread_id turn kind body attachments from_thread message_id about_turn origin_ref \
         source_ai source_checked_at enforced_ai written_turn written_reads delivery steer_state \
         carried resent_from moved_from created_at withdrawn_at",
        "id",
    ),
    kind(
        "events",
        "event",
        Belongs::Turn("thread_id", "turn"),
        "seq id thread_id turn kind at text data result_head result_tail result_size",
        "seq",
    ),
    kind(
        "notes",
        "note",
        Belongs::Turn("thread_id", "written_turn"),
        "thread_id version content author written_turn written_reads reflected at",
        "thread_id, version",
    ),
    kind(
        "messages",
        "message",
        Belongs::Message,
        "id kind from_thread from_turn reply_thread to_thread reply_to reply_as task_ref \
         task_version source_ai source_checked_at enforced_ai body written_reads stage ending \
         confirm confirmed_at accepted_at reminded_at silence_told_at halted_turn rev created_at \
         closed_at",
        "id",
    ),
    kind(
        "given_items",
        "given_item",
        Belongs::Turn("thread_id", "turn"),
        "thread_id turn position how section ref text_id range bytes count reason title source_ai \
         source_checked_at enforced_ai",
        "thread_id, turn, position",
    ),
    kind(
        "given_texts",
        "given_text",
        Belongs::GivenText,
        "id text at",
        "id",
    ),
    kind(
        "turn_files",
        "turn_file",
        Belongs::Turn("thread_id", "turn"),
        "thread_id turn path",
        "thread_id, turn, path",
    ),
    kind(
        "clearances",
        "clearance",
        Belongs::Thread("thread_id"),
        "id thread_id provider turns actor at ended_at end_reason",
        "id",
    ),
    kind(
        "push_grants",
        "push_grant",
        Belongs::Thread("thread_id"),
        "id repository_id remote branch thread_id granted_at expires_at revoked_at",
        "id",
    ),
    kind(
        "approvals",
        "approval",
        Belongs::Turn("thread_id", "turn"),
        "id thread_id turn kind subject state answer repository_id remote commits deletes_ref \
         findings grant_id send_state created_at decided_at",
        "id",
    ),
    kind(
        "usage_records",
        "usage",
        Belongs::Turn("thread_id", "turn"),
        "id thread_id turn provider model input_tokens cached_tokens output_tokens at",
        "id",
    ),
    kind(
        "attachments",
        "attachment",
        Belongs::Thread("thread_id"),
        "id thread_id name media_type bytes digest at",
        "id",
    ),
    kind(
        "erasures",
        "erasure",
        Belongs::Nowhere(None),
        "op_id places reason actor at finished_at",
        "op_id",
    ),
];

/// 書き出さない列と、その訳。`(訳, 表, 列)`
#[cfg(test)]
pub(crate) const LEFT_OUT: &[(&str, &str, &str)] = &[
    (
        "DBの仕組み。世代は、初めの行に出す",
        "meta",
        "id generation mark_series mark turn_ceiling number_ceiling",
    ),
    ("DBの仕組み", "erase_gate", "id blocker"),
    (
        "操作IDの控え。送り直しを見分けるためだけのもの",
        "requests",
        "op_id operation digest result at",
    ),
    (
        "ブラウザの鍵の照合値と、その持ち主",
        "browsers",
        "id name key_digest added_at last_used_at",
    ),
    ("`path` から決まる照合キー", "workspaces", "path_key"),
    ("`path` から決まる照合キー", "path_rules", "path_key"),
    ("行の `ai` に出す", "threads", "ai"),
    ("行の `ai` に出す", "turns", "ai"),
    (
        "その時だけの番号。準備と、プロバイダへ渡した入力の番号",
        "turns",
        "prep_id tokens",
    ),
    (
        "その時だけの番号。プロバイダへ渡した入力の番号",
        "turn_inputs",
        "token",
    ),
    (
        "その時だけの番号と、動いている間の印",
        "sessions",
        "pid pid_started needs_context",
    ),
    (
        "全文のファイルの名前として、行の `file` に出す",
        "events",
        "result_digest",
    ),
    ("同じ文を見分けるためだけの照合値", "given_texts", "digest"),
    (
        "今、止めている理由。会話の中身ではない",
        "thread_holds",
        "thread_id reason peer until tries at",
    ),
    ("今の、進みのない往復の数", "thread_pairs", "a b count"),
    (
        "ほかの製品へ送る途中の控え。中身は、その製品に残る",
        "outbox",
        "op_id product command input actor thread_id state result created_at finished_at",
    ),
    (
        "ほかの製品の変化を、どこまで読んだか",
        "feed_positions",
        "product purpose position updated_at",
    ),
    (
        "届けた知らせの控え",
        "delivered",
        "op_id target_ref thread_id about at",
    ),
    (
        "ほかの製品の答えを待っている印",
        "awaited",
        "id thread_id target_ref asked_at ended_at",
    ),
    (
        "ほかの製品への知らせ。世代が変わると、意味を持たない",
        "changes",
        "seq type thread_id first_turn source actor op_id at",
    ),
    (
        "画面に出す知らせ。元の出来事は、ほかの行にある",
        "notifications",
        "id kind thread_id body once at read_at",
    ),
];

/// JSONの入っている列。文字列ではなく、JSONとして出す
const JSON: &[&str] = &[
    "push_refs",
    "run",
    "permissions",
    "skills",
    "context",
    "value",
    "ai",
    "included",
    "attachments",
    "source_ai",
    "enforced_ai",
    "data",
    "content",
    "turns",
    "subject",
    "commits",
    "findings",
    "places",
];

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("書き出し先は、絶対パスで書く")]
    NotAbsolute,
    #[error("書き出し先が、もうある。新しいフォルダの名前を選ぶ")]
    Exists,
    /// 中に書くと、控えや確かめの対象に混ざる
    #[error("ACZと、ほかの製品のデータの中には、書き出せない")]
    Inside,
    #[error("書き出し先の、一つ上のフォルダがない")]
    NoFolder,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl ExportError {
    /// 製品間の約束の、断る記号
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAbsolute | Self::Inside | Self::NoFolder => "invalid_input",
            Self::Exists => "blocked",
            Self::Store(error) => error.code(),
        }
    }
}

impl From<std::io::Error> for ExportError {
    fn from(error: std::io::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<rusqlite::Error> for ExportError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

/// 書き出した場所。ACZの外にあるので、後の消去が届かない
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPlace {
    pub place: String,
    pub at: String,
}

/// 書き出した場所の一覧。動かしたものと、利用者が消したものも入っている
pub(crate) fn places(root: &DataRoot) -> Result<Vec<ExportPlace>, StoreError> {
    Ok(match sealed::read(&root.exports())? {
        Found::Good(all) => all,
        Found::Missing | Found::Broken => vec![],
    })
}

/// 場所の名前に入った秘密を消す
pub(crate) fn mask(root: &DataRoot, hide: impl Fn(&str) -> String) -> Result<(), StoreError> {
    let before = places(root)?;
    let mut all = before.clone();
    for one in &mut all {
        one.place = hide(&one.place);
    }
    if all != before {
        sealed::write(&root.exports(), &all)?;
    }
    Ok(())
}

/// 書き出した結果
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exported {
    pub place: PathBuf,
    pub at: String,
    /// 種類ごとの件数
    pub counts: BTreeMap<String, u64>,
    /// 横に写した、大きな結果と添付の数
    pub results: u64,
    pub attachments: u64,
    /// 失われたか壊れていて、写せなかったもの
    pub lost: Vec<String>,
    /// [`EXPORT_NOTICE`]
    pub notice: &'static str,
}

/// 書き出す時点を決めたもの。別のスレッドで仕上げられる。その間も、会話の記録は続けられる
pub struct Exporting {
    source: Connection,
    store: ResultStore,
    to: PathBuf,
    at: String,
    _working: Working,
}

impl Writer {
    /// 書き出し始める。`to` は、まだないフォルダ。その一つ上は、あるもの。
    /// 終わるまで、結果と添付のファイルが消えないように、掃除と消去は断る
    pub fn start_export(&mut self, to: &Path) -> Result<Exporting, ExportError> {
        if !to.is_absolute() {
            return Err(ExportError::NotAbsolute);
        }
        let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
            return Err(ExportError::Exists);
        };
        let folder = match fs::canonicalize(folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(ExportError::NoFolder),
            folder => folder?,
        };
        let store = self.result_store();
        let root = store.root().clone();
        if folder.starts_with(fs::canonicalize(root.path())?) {
            return Err(ExportError::Inside);
        }
        let to = to.to_owned();
        if folder.join(name).try_exists()? {
            return Err(ExportError::Exists);
        }
        let working = store.start_working()?;
        let part = unfinished(&to);
        let shown = to.to_string_lossy().into_owned();
        let mut known = places(&root)?;
        if part.try_exists()? {
            // 前の回が途中で止まったもの。こちらが書いたと分かるときだけ、消してやり直す
            if !known.iter().any(|one| one.place == shown) {
                return Err(ExportError::Exists);
            }
            fs::remove_dir_all(&part)?;
        }
        let source = connect_to_read(&root.db())?;
        source.execute_batch("BEGIN")?;
        // 読み始めた時点の内容が、`source` を閉じるまで見え続ける
        position(&source)?;
        let at = self.ids.now();
        known.retain(|one| one.place != shown);
        known.push(ExportPlace {
            place: shown,
            at: at.clone(),
        });
        sealed::write(&root.exports(), &known)?;
        fs::create_dir(&part)?;
        #[cfg(test)]
        crate::stop::at("export:noted");
        Ok(Exporting {
            source,
            store,
            to,
            at,
            _working: working,
        })
    }
}

/// 値。`None` は、確かめたことがない
type Ai = Option<AiValue>;

fn both(a: &Ai, b: &Ai) -> Ai {
    Some(a.as_ref()?.strictest(b.as_ref()?))
}

/// ThreadとTurnの値
struct Values {
    threads: BTreeMap<String, Ai>,
    turns: BTreeMap<(String, i64), Ai>,
    texts: BTreeMap<String, Ai>,
}

/// 読めない値は、どこにも送れないものとして扱う
fn read_ai(text: Option<String>) -> Ai {
    text.map(|text| text.parse().unwrap_or_else(|_| AiValue::closed()))
}

impl Values {
    fn read(conn: &Connection) -> Result<Self, StoreError> {
        let (mut threads, mut turns) = (BTreeMap::new(), BTreeMap::new());
        // 消した会話は、値も失われている
        let mut gone = BTreeSet::new();
        let sql = "SELECT id, ai, deleted_at IS NOT NULL FROM threads";
        let mut read = conn.prepare(sql)?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let (id, ai): (String, Ai) = (row.get(0)?, read_ai(row.get(1)?));
            if row.get(2)? {
                gone.insert(id.clone());
            }
            threads.insert(id.clone(), ai.filter(|_| !gone.contains(&id)));
        }
        let sql = "SELECT thread_id, number, ai, sent_at IS NOT NULL FROM turns";
        let mut read = conn.prepare(sql)?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let (thread, number): (String, i64) = (row.get(0)?, row.get(1)?);
            let whole = threads.entry(thread.clone()).or_insert(None);
            let ai = read_ai(row.get(2)?).filter(|_| !gone.contains(&thread));
            // 会話の値は、すべてのTurnを合わせたもの。まだ送っていないTurnには、値がない
            if ai.is_some() || row.get(3)? {
                *whole = both(whole, &ai);
            }
            turns.insert((thread, number), ai);
        }
        let mut found = Self {
            threads,
            turns,
            texts: BTreeMap::new(),
        };
        let sql = "SELECT text_id, thread_id, turn, ref, enforced_ai FROM given_items
                   WHERE text_id IS NOT NULL";
        let mut read = conn.prepare(sql)?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let turn = found.turn(&row.get::<_, String>(1)?, row.get(2)?);
            let ai = with_source(turn, row.get(3)?, row.get(4)?);
            let known = found.texts.entry(row.get(0)?);
            known
                .and_modify(|known| *known = both(known, &ai))
                .or_insert(ai);
        }
        Ok(found)
    }

    fn turn(&self, thread: &str, turn: Option<i64>) -> Ai {
        match turn {
            Some(turn) => self
                .turns
                .get(&(thread.to_owned(), turn))
                .cloned()
                .flatten(),
            None => self.threads.get(thread).cloned().flatten(),
        }
    }
}

/// ほかの製品の参照があれば、その値も合わせる。確かめていない参照なら、送れない
fn with_source(ai: Ai, reference: Option<String>, enforced: Option<String>) -> Ai {
    match (reference, read_ai(enforced)) {
        (None, None) => ai,
        (_, enforced) => both(&ai, &enforced),
    }
}

#[derive(Serialize)]
struct Line<'a> {
    #[serde(rename = "type")]
    name: &'a str,
    #[serde(rename = "ref")]
    reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ai: Option<Ai>,
    /// 横に写したファイル。写せなければ `null`
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<Option<String>>,
    data: Value,
}

impl<'a> Line<'a> {
    fn plain(name: &'a str, data: Value) -> Self {
        Self {
            name,
            reference: None,
            ai: None,
            file: None,
            data,
        }
    }
}

struct Lines {
    file: BufWriter<File>,
    counts: BTreeMap<String, u64>,
}

impl Lines {
    fn add(&mut self, line: &Line<'_>) -> Result<(), StoreError> {
        // 項目の値に改行があっても、JSONの中では `\n` と書かれるので、必ず1行になる
        serde_json::to_writer(&mut self.file, line).map_err(std::io::Error::from)?;
        self.file.write_all(b"\n")?;
        *self.counts.entry(line.name.to_owned()).or_default() += 1;
        Ok(())
    }
}

impl Exporting {
    pub fn finish(self) -> Result<Exported, ExportError> {
        let part = unfinished(&self.to);
        let mut lines = Lines {
            file: BufWriter::new(File::create(part.join("acz.jsonl"))?),
            counts: BTreeMap::new(),
        };
        let conn = &self.source;
        let head = json!({
            "format": FORMAT,
            "form": forms().len(),
            "generation": generation(conn)?.to_string(),
            "position": position(conn)?,
            "at": self.at,
            "notice": EXPORT_NOTICE,
        });
        lines.add(&Line::plain("export", head))?;
        let values = Values::read(conn)?;
        let (mut results, mut attachments) = (BTreeSet::new(), 0);
        let mut lost = BTreeSet::new();
        for kind in EXPORTED {
            let mut more = match kind.table {
                "events" => vec!["result_digest"],
                _ => vec![],
            };
            let columns: Vec<&str> = kind.columns.split_whitespace().collect();
            let shown = columns.len();
            more.splice(0..0, columns);
            let sql = format!(
                "SELECT {} FROM {} ORDER BY {}",
                more.join(", "),
                kind.table,
                kind.order
            );
            let mut read = conn.prepare(&sql)?;
            let mut rows = read.query([])?;
            while let Some(row) = rows.next()? {
                let mut data = Map::new();
                for (at, column) in more[..shown].iter().enumerate() {
                    data.insert((*column).to_owned(), cell(column, row.get_ref(at)?)?);
                }
                let (reference, ai) = kind.belongs.of(&data, &values);
                let mut file = None;
                if kind.table == "events"
                    && let Some(digest) = row.get::<_, Option<[u8; 32]>>(shown)?
                {
                    let name = format!("results/{}.txt", digest::hex(&digest));
                    if !results.contains(&digest) && !lost.contains(&name) {
                        match self.store.files().read(&digest) {
                            Ok(text) => {
                                place(&part.join(&name), text.as_bytes())?;
                                results.insert(digest);
                            }
                            Err(_) => _ = lost.insert(name.clone()),
                        }
                    }
                    file = Some((!lost.contains(&name)).then_some(name));
                }
                if kind.table == "attachments" {
                    let id = data["id"].as_str().unwrap_or_default().to_owned();
                    let name = format!("attachments/{id}");
                    // 名前にするので、番号の形でないものは使わない
                    let from = id.parse::<Ulid>().ok();
                    let from = from.map(|_| self.store.root().attachments().join(&id));
                    let there = match from.map(fs::read) {
                        Some(Ok(bytes)) => {
                            place(&part.join(&name), &bytes)?;
                            attachments += 1;
                            true
                        }
                        Some(Err(error)) if error.kind() != ErrorKind::NotFound => {
                            return Err(error.into());
                        }
                        _ => {
                            lost.insert(name.clone());
                            false
                        }
                    };
                    file = Some(there.then_some(name));
                }
                lines.add(&Line {
                    name: kind.name,
                    reference,
                    ai,
                    file,
                    data: data.into(),
                })?;
            }
            #[cfg(test)]
            crate::stop::at("export:table");
        }
        let mut counts = std::mem::take(&mut lines.counts);
        counts.remove("export");
        let lost: Vec<String> = lost.into_iter().collect();
        let results = results.len() as u64;
        let end = json!({
            "counts": counts, "results": results, "attachments": attachments, "lost": lost,
        });
        lines.add(&Line::plain("end", end))?;
        let file = lines
            .file
            .into_inner()
            .map_err(|error| error.into_error())?;
        file.sync_all()?;
        drop(file);
        for folder in ["results", "attachments"] {
            if part.join(folder).try_exists()? {
                acz_os_platform::sync_dir(&part.join(folder))?;
            }
        }
        acz_os_platform::sync_dir(&part)?;
        #[cfg(test)]
        crate::stop::at("export:written");
        // 書いている間に、同じ名前のものができていたら、上書きしない
        if self.to.try_exists()? {
            return Err(ExportError::Exists);
        }
        fs::rename(&part, &self.to)?;
        if let Some(folder) = self.to.parent() {
            acz_os_platform::sync_dir(folder)?;
        }
        Ok(Exported {
            place: self.to,
            at: self.at,
            counts,
            results,
            attachments,
            lost,
            notice: EXPORT_NOTICE,
        })
    }
}

fn place(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    Ok(file.sync_all()?)
}

fn cell(column: &str, value: ValueRef<'_>) -> Result<Value, StoreError> {
    Ok(match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => number.into(),
        ValueRef::Real(number) => number.into(),
        ValueRef::Blob(bytes) => digest::hex(bytes).into(),
        ValueRef::Text(_) => {
            let text = value.as_str().map_err(rusqlite::Error::from)?;
            if JSON.contains(&column) {
                serde_json::from_str(text)?
            } else {
                text.into()
            }
        }
    })
}

impl Belongs {
    /// 参照と、値。値を持たない種類なら `None`
    fn of(self, data: &Map<String, Value>, values: &Values) -> (Option<String>, Option<Ai>) {
        let text = |column: &str| data.get(column).and_then(Value::as_str).map(str::to_owned);
        // 値の列は、もうJSONとして読んである。書いた時の形のまま読み直す
        let sourced = |ai: Ai, reference: &str| {
            let enforced = data.get("enforced_ai").filter(|ai| !ai.is_null());
            with_source(ai, text(reference), enforced.map(Value::to_string))
        };
        match self {
            Self::Nowhere(place) => {
                let place = place.and_then(|(kind, column)| Some((kind, text(column)?)));
                (place.map(|(kind, id)| format!("acz:{kind}/{id}")), None)
            }
            Self::Thread(column) => match text(column) {
                Some(id) => {
                    let ai = values.turn(&id, None);
                    (Some(format!("acz:thread/{id}")), Some(ai))
                }
                None => (None, None),
            },
            Self::Turn(thread, turn) => {
                let (id, turn) = (
                    text(thread).unwrap_or_default(),
                    data.get(turn).and_then(Value::as_i64),
                );
                let ai = values.turn(&id, turn);
                let reference = match turn {
                    Some(turn) => format!("acz:thread/{id}#turn={turn}"),
                    None => format!("acz:thread/{id}"),
                };
                let origin = if data.contains_key("origin_ref") {
                    "origin_ref"
                } else {
                    "ref"
                };
                (Some(reference), Some(sourced(ai, origin)))
            }
            Self::Message => {
                let turn = data.get("from_turn").and_then(Value::as_i64);
                let ai = values.turn(&text("from_thread").unwrap_or_default(), turn);
                let reference = text("id").map(|id| format!("acz:message/{id}"));
                (reference, Some(sourced(ai, "task_ref")))
            }
            Self::GivenText => {
                let id = text("id").unwrap_or_default();
                (None, Some(values.texts.get(&id).cloned().flatten()))
            }
        }
    }
}
