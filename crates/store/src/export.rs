//! 全部を書き出す（docs/DETAIL.md 11章「書き出し」）。画面と端末のどちらから呼んでも、同じ形になる。
//!
//! 書き出し先は、新しいフォルダ一つ。
//!
//! - `acz.jsonl`：1行に1件のJSON。初めの行は `export`、終わりの行は `end`。`end` がなければ、途中まで。
//! - `results/<照合値>.txt`：DBの外に置いた、大きなツールの結果の全文。
//! - `attachments/<番号>`：添付。元の名前は、`attachment` の行にある。
//!
//! どの行も `type`、`ref`（`acz:` の参照。指せないものは `null`）、`data`（DBの列と同じ名前）を持つ。`ai` は、
//! AIに送ってよいかの値。`null` は、値が失われているので、どこにも送れない。値を持たない種類
//! （設定、役割、作業場所）には、`ai` の項目そのものがない。
//!
//! 書いている間は、フォルダの名前に `.part` を付け、書き終えてから名前を変える。どこへ書き出したかは、
//! 書き始める前に `sky/exports.json` に残す。書き出したものには、後の消去が届かないため。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::ai::AiValue;
use crate::attachments::files_of;
use crate::backup::position;
use crate::config::DataRoot;
use crate::db::{Writer, connect_to_read, forms, generation};
use crate::digest;
use crate::ledger::{MarksLock, locked};
use crate::results::{ResultStore, Working};
use crate::sealed::{self, Found, unfinished};
use crate::values::Computed;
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
        "id name kind path repository_id made_from making rev created_at archived_at",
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
        "profile_id version instructions with_kbp run permissions skills context at",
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
         continued_by left_out rev created_at archived_at deleted_at",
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
         shared_version workspace_version instructed_from created_at ended_at end_reason",
        "id",
    ),
    kind(
        "turns",
        "turn",
        Belongs::Turn("thread_id", "number"),
        "thread_id number state why stopped_by returned created_at sent_at received_at ended_at \
         session_id model actual_model effort profile_id profile_version resumed answer_order \
         included undone end_note",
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
        "id thread_id turn kind body attachments from_thread message_id about_turn approval_id origin_ref \
         source_ai source_checked_at enforced_ai read_at written_turn written_reads delivery steer_state \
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
        "thread_id version content author written_thread written_turn written_reads reflected at",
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
        "id thread_id provider turns denials actor at ended_at end_reason",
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
         findings grant_id send_state send_why handed created_at decided_at",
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
        "op_id places reason actor at finished_at result outside",
        "op_id",
    ),
    kind(
        "erasures_elsewhere",
        "erasure_elsewhere",
        Belongs::Nowhere(None),
        "op_id product state shown reason result at updated_at",
        "op_id, product",
    ),
];

/// 書き出さない列と、その訳。`(訳, 表, 列)`
#[cfg(test)]
pub(crate) const LEFT_OUT: &[(&str, &str, &str)] = &[
    (
        "DBの仕組みと、実行係の始まりと終わり。世代は、初めの行に出す",
        "meta",
        "id generation mark_series mark turn_ceiling number_ceiling run_started_at run_ended_at crashed_at",
    ),
    ("DBの仕組み", "erase_gate", "id blocker"),
    ("DBの仕組み", "fork_gate", "id thread_id blocker"),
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
    ("行の `ai` に出す", "turns", "ai ai_start"),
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
        "pid pid_started needs_context opened",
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
        "product purpose position updated_at generation",
    ),
    (
        "復元や公開範囲の変更の後に、確かめ直せていない参照の印",
        "unsure_refs",
        "id product ref at changed",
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
        "ほかの製品に出したものを、尋ねたかの印",
        "turns",
        "wmh_links kbp_links",
    ),
    (
        "ほかの製品への知らせ。世代が変わると、意味を持たない",
        "changes",
        "seq type thread_id first_turn source actor op_id at",
    ),
    (
        "値の見直しの途中。終わると消える",
        "value_moves",
        "thread_id turn old_ai op_id actor",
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
    "left_out",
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
    "result",
    "outside",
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
            // もうある書き出し先は、別の名前を渡せば通るので、入力の誤り（約束の `export`）
            Self::NotAbsolute | Self::Inside | Self::NoFolder | Self::Exists => "invalid_input",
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
    /// 書き終えた。偽なら、途中で止まったものが、`.part` の付いた名前で残っているかもしれない
    #[serde(default)]
    pub done: bool,
    /// 頼んだ操作ID
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// 頼んだ人の担当。担当がなければ `None`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// 書いたもの。同じ操作IDの送り直しに返す
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
}

/// 書き終えたことを残す。この後に同じ名前で作られたものを、途中のものと取り違えないため
fn finished(
    root: &DataRoot,
    lock: &MarksLock,
    (place, at): (&str, &str),
    (op, by): (Option<String>, Option<String>),
    written: &Written,
) -> Result<(), StoreError> {
    let _one = locked(lock);
    let mut all = places(root)?;
    for one in &mut all {
        if one.place == place && one.at == at {
            one.done = true;
            one.op.clone_from(&op);
            one.by.clone_from(&by);
            one.written = Some(written.clone());
        }
    }
    sealed::write(&root.exports(), &all)
}

/// 途中で止まったもので、こちらが書いたと分かるか。初めの行の時刻が、書き始める前に残した時刻と合うこと
fn is_ours(part: &Path, at: &str) -> Result<bool, StoreError> {
    let file = match File::open(part.join("acz.jsonl")) {
        // フォルダを作ったすぐ後に止まった。何も入っていない
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(fs::read_dir(part)?.next().is_none());
        }
        file => file?,
    };
    let mut line = String::new();
    // 自分のものなら、初めの行は短い
    let read = BufReader::new(file.take(1 << 16)).read_line(&mut line);
    let head: Option<Value> = read.ok().and_then(|_| serde_json::from_str(&line).ok());
    Ok(head.is_some_and(|head| head["type"] == "export" && head["data"]["at"] == at))
}

/// 書き出した場所の一覧。動かしたものと、利用者が消したものも入っている
pub(crate) fn places(root: &DataRoot) -> Result<Vec<ExportPlace>, StoreError> {
    Ok(match sealed::read(&root.exports())? {
        Found::Good(all) => all,
        Found::Missing | Found::Broken => vec![],
    })
}

/// 場所の名前に入った秘密を消す
pub(crate) fn mask(
    root: &DataRoot,
    lock: &MarksLock,
    hide: impl Fn(&str) -> String,
) -> Result<(), StoreError> {
    let _one = locked(lock);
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

/// 書き出したものの中身の数と、`acz.jsonl` の大きさと照合値
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub counts: BTreeMap<String, u64>,
    pub results: u64,
    pub attachments: u64,
    pub lost: Vec<String>,
    pub bytes: u64,
    pub sha256: String,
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
    /// `acz.jsonl` の大きさと照合値
    pub bytes: u64,
    pub sha256: String,
    /// [`EXPORT_NOTICE`]
    pub notice: &'static str,
}

impl Exported {
    fn new(place: PathBuf, at: String, written: Written) -> Self {
        Self {
            place,
            at,
            counts: written.counts,
            results: written.results,
            attachments: written.attachments,
            lost: written.lost,
            bytes: written.bytes,
            sha256: written.sha256,
            notice: EXPORT_NOTICE,
        }
    }
}

/// 書き出す時点を決めたもの。別のスレッドで仕上げられる。その間も、会話の記録は続けられる
pub struct Exporting {
    source: Connection,
    store: ResultStore,
    to: PathBuf,
    at: String,
    op: Option<String>,
    by: Option<String>,
    _working: Working,
}

impl Writer {
    /// 同じ操作IDで、`to` へ書き終えていれば、そのときの結果。別の場所へ書いた番号か、別の人の番号なら断る
    pub fn exported_before(
        &self,
        op: Ulid,
        to: &Path,
        by: Option<&str>,
    ) -> Result<Option<Exported>, ExportError> {
        self.unused_by_requests(op)?;
        let store = self.result_store();
        let op = op.to_string();
        let mut known = places(store.root())?.into_iter();
        let Some(known) = known.find(|one| one.op.as_ref() == Some(&op)) else {
            return Ok(None);
        };
        if known.place != to.to_string_lossy() || known.by.as_deref() != by {
            return Err(StoreError::OpMismatch.into());
        }
        let written = known.written.filter(|_| known.done);
        Ok(written.map(|written| Exported::new(to.to_owned(), known.at, written)))
    }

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
        if part.try_exists()? {
            // 前の回が途中で止まったもの。こちらが書いたと分かるときだけ、消してやり直す
            let mut known = places(&root)?.into_iter();
            let before = known.find(|one| one.place == shown && !one.done);
            if !before.map_or(Ok(false), |before| is_ours(&part, &before.at))? {
                return Err(ExportError::Exists);
            }
            fs::remove_dir_all(&part)?;
        }
        let source = connect_to_read(&root.db())?;
        source.execute_batch("BEGIN")?;
        // 読み始めた時点の内容が、`source` を閉じるまで見え続ける
        position(&source)?;
        let at = self.ids.now();
        {
            let _one = locked(store.marks_lock());
            let mut known = places(&root)?;
            known.retain(|one| one.place != shown);
            known.push(ExportPlace {
                place: shown,
                at: at.clone(),
                done: false,
                op: None,
                by: None,
                written: None,
            });
            sealed::write(&root.exports(), &known)?;
        }
        fs::create_dir(&part)?;
        #[cfg(test)]
        crate::stop::at("export:noted");
        Ok(Exporting {
            source,
            store,
            to,
            at,
            op: None,
            by: None,
            _working: working,
        })
    }
}

/// 値。`None` は、確かめようがない
type Ai = Option<AiValue>;

fn both(a: AiValue, b: &AiValue) -> AiValue {
    a.strictest(b)
}

/// 行に付ける値。計算は、送ってよいかを決めるときと同じもの（`values.rs`）を使う
struct Values {
    all: Computed,
    /// 消した会話。値も失われている
    gone: BTreeSet<String>,
    /// 引き継ぎ文などの、渡したTurnすべての値を合わせたもの
    texts: BTreeMap<String, AiValue>,
}

impl Values {
    fn read(conn: &Connection) -> Result<Self, StoreError> {
        let all = Computed::read(conn)?;
        let mut read = conn.prepare("SELECT id FROM threads WHERE deleted_at IS NOT NULL")?;
        let gone = read.query_map([], |row| row.get(0))?;
        let gone = gone.collect::<Result<_, _>>()?;
        let sql =
            "SELECT DISTINCT text_id, thread_id, turn FROM given_items WHERE text_id IS NOT NULL";
        let mut read = conn.prepare(sql)?;
        let mut rows = read.query([])?;
        let mut texts: BTreeMap<String, AiValue> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let ai = all.turn(&row.get::<_, String>(1)?, row.get(2)?);
            let known = texts.entry(row.get(0)?);
            known
                .and_modify(|known| *known = known.strictest(&ai))
                .or_insert(ai);
        }
        Ok(Self { all, gone, texts })
    }

    fn turn(&self, thread: &str, turn: Option<i64>) -> Ai {
        let value = match turn {
            Some(turn) => self.all.turn(thread, turn),
            None => self.all.thread(thread),
        };
        (!self.gone.contains(thread)).then_some(value)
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
    /// この操作IDで頼まれた書き出し。送り直しに、同じ結果を返せる
    pub fn for_op(mut self, op: Ulid, by: Option<&str>) -> Self {
        self.op = Some(op.to_string());
        self.by = by.map(str::to_owned);
        self
    }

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
        // 途中で止まったとき、こちらが書いたと分かるように、初めの行だけは先に届ける
        lines.file.flush()?;
        lines.file.get_ref().sync_all()?;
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
                    let from = files_of(self.store.root(), &id)?.into_iter().next();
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
        let mut hash = Sha256::new();
        let bytes = std::io::copy(&mut File::open(part.join("acz.jsonl"))?, &mut hash)?;
        let written = Written {
            counts,
            results,
            attachments,
            lost,
            bytes,
            sha256: digest::hex(&hash.finalize()),
        };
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
        #[cfg(test)]
        crate::stop::at("export:renamed");
        let root = self.store.root();
        let shown = self.to.to_string_lossy();
        let which = (&*shown, &*self.at);
        finished(
            root,
            self.store.marks_lock(),
            which,
            (self.op, self.by),
            &written,
        )?;
        Ok(Exported::new(self.to, self.at, written))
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
        let number = |column: &str| data.get(column).and_then(Value::as_i64);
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
                let id = text(thread).unwrap_or_default();
                let turn = number(turn);
                let mut ai = values.turn(&id, turn);
                // 現在地は、書いた時までに読んだものの値
                if let (Some(value), Some(turn), Some(reads)) = (
                    &mut ai,
                    turn,
                    number("reflected").and(number("written_reads")),
                ) {
                    let from = text("written_thread").unwrap_or_else(|| id.clone());
                    *value = values.all.written(&from, turn, Some(reads));
                }
                // 省いた資料と、取り下げた入力は、Turnの値に入っていない
                if let Some(value) = &mut ai {
                    if data.contains_key("from_thread")
                        && data.get("from_thread") != Some(&Value::Null)
                        && let Some(message) = text("message_id")
                    {
                        *value = both(value.clone(), &values.all.message(&message));
                    }
                    let own = data.get("enforced_ai").filter(|own| !own.is_null());
                    let own = own.map(Value::to_string);
                    let own = own.map(|own| own.parse().unwrap_or_else(|_| AiValue::closed()));
                    let pointed = text("origin_ref").or_else(|| text("ref"));
                    let pointed = pointed.filter(|to| !to.starts_with("acz:"));
                    let own = own.or_else(|| pointed.map(|_| AiValue::closed()));
                    if let Some(own) = own {
                        *value = both(value.clone(), &own);
                    }
                }
                let reference = match turn {
                    Some(turn) => format!("acz:thread/{id}#turn={turn}"),
                    None => format!("acz:thread/{id}"),
                };
                (Some(reference), Some(ai))
            }
            Self::Message => {
                let id = text("id").unwrap_or_default();
                let gone = text("from_thread").is_some_and(|from| values.gone.contains(&from));
                let ai = (!gone).then(|| values.all.message(&id));
                (Some(format!("acz:message/{id}")), Some(ai))
            }
            Self::GivenText => {
                let id = text("id").unwrap_or_default();
                (None, Some(values.texts.get(&id).cloned()))
            }
        }
    }
}
