//! 規則が知らないもの。変更と同じ保存で書く。

use std::path::{Component, Path};

use acz_os_platform::workspace_path_key;
use acz_rules::{ThreadId, Time, TurnNo};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::names::id;
use super::{Mismatch, Standing, TurnError, time};
use crate::db::WriteTx;
use crate::{AiValue, Kept, StoreError, Ulid, digest, values};

#[derive(Debug, Clone, Default)]
pub struct With {
    /// 利用者、WMH、KBPから届いた入力の中身（T1、T13）
    pub input: Option<Content>,
    /// 送るメッセージか返信の中身（M1、M2）
    pub letter: Option<Letter>,
    /// 送るとき（T3）と、自分から始まったとき（T14）の、SessionとモデルとProfileの版
    pub sending: Option<SendWith>,
    /// 完了か中断にするTurnに添えるわけ（打ち切りと失敗の文、完了と言い切れないわけ）。長ければ切る
    pub end_note: Option<String>,
    /// 会話の記録と、渡したもの。操作したThreadの、このTurnに付ける
    pub records: Option<(TurnNo, Records)>,
    pub sessions: Vec<(Ulid, SessionChange)>,
    pub notices: Vec<Notice>,
    pub removal: Removal,
}

#[derive(Debug, Clone, Default)]
pub struct Content {
    pub body: Option<String>,
    pub attachments: Vec<Ulid>,
    /// WMHとKBPの参照
    pub origin: Option<String>,
    /// そこから読み始めた時刻
    pub read_at: Option<String>,
    pub value: Checked,
    /// 利用者の発言が答える、`acz ask` の問い
    pub ask: Option<Ulid>,
    /// 前の会話から移す入力（7章）。添付は、その入力が指していたものを指せる
    pub moved_from: Option<Ulid>,
}

/// 参照の値。どちらもなければ、確かめたことがない。使う値を決めるのは規則で、ここでは写さない
#[derive(Debug, Clone, Default)]
pub struct Checked {
    /// 相手から読んだ値と、確かめた時刻
    pub source: Option<(AiValue, Time)>,
    pub enforced: Option<AiValue>,
}

#[derive(Debug, Clone)]
pub struct Letter {
    /// 書いたTurnと、その時までに読んだものの数
    pub turn: TurnNo,
    pub reads: u64,
    pub body: String,
    /// Taskの参照と版
    pub task: Option<(String, i64)>,
    pub value: Checked,
}

#[derive(Debug, Clone, Default)]
pub struct SendWith {
    pub session: Option<Ulid>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile: Option<(Ulid, i64)>,
}

/// 会話を片付けるときの、保管か削除か。文章を消すのは、別の操作
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Removal {
    #[default]
    Archive,
    Delete,
}

/// 一つのTurnに付ける記録
#[derive(Debug, Clone, Default)]
pub struct Records {
    /// 並びの順に足す
    pub events: Vec<Event>,
    /// 渡したもの、省いたもの、エージェントが開いたもの。順番の番号は、前の分の続きになる
    pub given: Vec<GivenItem>,
    pub usage: Vec<Usage>,
    /// プロバイダの知らせた、実際のモデル
    pub actual_model: Option<String>,
    /// このTurnで変わったファイル。届いたままの名前（絶対か、作業フォルダからの相対）
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// 発言、ツールの呼び出しなど。`data` はオブジェクト
    Said {
        kind: String,
        text: Option<String>,
        data: Option<Value>,
    },
    /// ツールの結果。全文は、先に [`crate::ResultStore::keep`] で置く
    ToolResult { data: Value, result: Kept },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Given,
    Omitted,
    Opened,
}

/// [`GivenItem::from_acz`] の `section`
pub(crate) const ADDED: &str = "acz";

/// [`GivenItem::rule`] の `section` の始まり
pub(super) const RULES: &str = "rules:";
/// 指示欄に入れて渡した
pub(super) const IN_FIELD: &str = "field";
/// 変わったので、入力に添えて渡した
pub(super) const ON_CHANGE: &str = "changed";

#[derive(Debug, Clone)]
pub struct GivenItem {
    pub how: How,
    pub section: Option<String>,
    pub reference: Option<String>,
    /// ほかに原本がない文章。同じ内容は、一度だけ保存する
    pub text: Option<String>,
    pub range: Option<String>,
    pub bytes: Option<u64>,
    /// まとめて省いた件数。省いたもののほかは1
    pub count: u64,
    pub reason: Option<String>,
    pub title: Option<String>,
    pub value: Checked,
}

impl GivenItem {
    pub fn new(how: How) -> Self {
        Self {
            how,
            section: None,
            reference: None,
            text: None,
            range: None,
            bytes: None,
            count: 1,
            reason: None,
            title: None,
            value: Checked::default(),
        }
    }

    /// ACZが入力に添えた文。会話の中身を入れないので、どのプロバイダにも送れる
    pub fn from_acz(text: String) -> Self {
        Self {
            section: Some(ADDED.into()),
            bytes: Some(text.len() as u64),
            text: Some(text),
            value: Checked {
                source: None,
                enforced: Some(AiValue::open()),
            },
            ..Self::new(How::Given)
        }
    }

    /// 「守ること」の一つの部分。`version` は、元の版（作業場所の指示なら、どこのものかも）。`changed` が偽なら指示欄に入れ、真なら入力に添えた
    pub fn rule(part: &str, text: String, version: Option<String>, changed: bool) -> Self {
        let reason = if changed { ON_CHANGE } else { IN_FIELD };
        Self {
            section: Some(format!("{RULES}{part}")),
            range: version,
            reason: Some(reason.into()),
            ..Self::from_acz(text)
        }
    }
}

/// 使用量。プロバイダが知らせなかった項目は `None`
#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub provider: String,
    pub model: Option<String>,
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
}

/// 利用者への知らせ。文章は画面が作るので、`body` には参照と種類だけを書く
#[derive(Debug, Clone)]
pub struct Notice {
    pub kind: String,
    pub thread: Option<ThreadId>,
    pub body: Value,
    /// 一度だけ知らせるものの鍵。もう知らせてあれば、足さない
    pub once: Option<String>,
}

/// 新しいSession。一つが、プロバイダ側の会話一本に当たる
#[derive(Debug, Clone)]
pub struct NewSession {
    pub thread: ThreadId,
    pub provider: String,
    /// プロバイダ側のID。まだ分からなければ、後から [`SessionChange::Named`] で付ける
    pub name: Option<String>,
    pub workspace: Ulid,
    /// 指示欄に入れた版：Profile、全体の指示、Workspaceの指示
    pub profile: Option<(Ulid, i64)>,
    pub shared: Option<i64>,
    pub local: Option<(Ulid, i64)>,
}

#[derive(Debug, Clone)]
pub enum SessionChange {
    /// プロバイダ側のIDが分かった
    Named(String),
    /// プロセスを起動した。`started` は、OSが返す開始時刻
    Process { pid: u32, started: i64 },
    /// プロセスが止まった。会話は、後で再開できる
    Stopped,
    /// Contextを渡し直す必要があるか
    NeedsContext(bool),
    /// CLIを開いた時に、指示欄へ入れた版
    Opened {
        profile: Option<(Ulid, i64)>,
        shared: Option<i64>,
        local: Option<(Ulid, i64)>,
    },
    /// 終わった。もう続けられない
    Ended(String),
}

pub(super) type CheckedRow = (Option<String>, Option<String>, Option<String>);

/// `source_ai`、`source_checked_at`、`enforced_ai`
pub(super) fn checked(value: &Checked) -> Result<CheckedRow, TurnError> {
    let (source, at) = match &value.source {
        Some((source, at)) => (Some(source.to_string()), Some(time::write(*at)?)),
        None => (None, None),
    };
    let enforced = value.enforced.as_ref().map(ToString::to_string);
    Ok((source, at, enforced))
}

fn one(
    tx: &WriteTx<'_>,
    what: &str,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<(), TurnError> {
    match tx.conn().prepare_cached(sql)?.execute(params)? {
        1 => Ok(()),
        rows => Err(Mismatch::Row(format!("{what}：一行のはずが {rows} 行")).into()),
    }
}

pub(super) fn standing(conn: &Connection, me: &str) -> Result<Standing, TurnError> {
    let sql = "SELECT archived_at IS NOT NULL, deleted_at IS NOT NULL FROM threads WHERE id = ?1";
    let mut read = conn.prepare_cached(sql)?;
    let found = read.query_row([me], |row| Ok((row.get(0)?, row.get(1)?)));
    Ok(match found.optional()? {
        Some((false, false)) => Standing::Open,
        Some((true, false)) => Standing::Archived,
        Some((_, true)) | None => Standing::Erased,
    })
}

/// 記録を足し、足した `events` のIDを返す。消した会話の分は捨てる。遅れて届いた出力で、中身が戻らないように
pub(super) fn records(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    turn: TurnNo,
    records: &Records,
) -> Result<Vec<Ulid>, TurnError> {
    let me = id(who.0);
    if standing(tx.conn(), &me)? == Standing::Erased {
        return Ok(vec![]);
    }
    let no = turn.0.cast_signed();
    let mut made = Vec::with_capacity(records.events.len());
    for event in &records.events {
        made.push(match event {
            Event::Said { kind, text, data } => {
                let (id, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
                let data = data.as_ref().map(ToString::to_string);
                let sql = "INSERT INTO events (id, thread_id, turn, kind, at, text, data)
                           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
                let row = params![id.to_string(), me, no, kind, at, text, data];
                one(tx, "会話の記録", sql, row)?;
                id
            }
            Event::ToolResult { data, result } => {
                tx.add_tool_result(Ulid::from_number(who.0), turn.0, data, result)?
            }
        });
    }
    give(tx, &me, no, &records.given)?;
    files(tx, &me, no, &records.files)?;
    for usage in &records.usage {
        let (id, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
        let count = |n: Option<u64>| n.map(u64::cast_signed);
        one(
            tx,
            "使用量",
            "INSERT INTO usage_records (id, thread_id, turn, provider, model, input_tokens,
                 cached_tokens, output_tokens, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id.to_string(),
                me,
                no,
                usage.provider,
                usage.model,
                count(usage.input),
                count(usage.cached),
                count(usage.output),
                at
            ],
        )?;
    }
    if let Some(model) = &records.actual_model {
        let sql = "UPDATE turns SET actual_model = ?3 WHERE thread_id = ?1 AND number = ?2";
        one(tx, "実際のモデル", sql, params![me, no, model])?;
    }
    Ok(made)
}

/// 変わったファイルの名前を、作業フォルダからの相対で足す。外のものは、外とだけ残す
fn files(tx: &mut WriteTx<'_>, me: &str, no: i64, all: &[String]) -> Result<(), TurnError> {
    if all.is_empty() {
        return Ok(());
    }
    // そのTurnを送ったときの作業場所。まだ送っていなければ、会話の今の作業場所
    let sql = "SELECT w.path FROM turns AS t JOIN threads AS h ON h.id = t.thread_id
               LEFT JOIN sessions AS s ON s.id = t.session_id
               JOIN workspaces AS w ON w.id = ifnull(s.workspace_id, h.workspace_id)
               WHERE t.thread_id = ?1 AND t.number = ?2";
    let folder: String = tx
        .conn()
        .query_row(sql, params![me, no], |row| row.get(0))?;
    let sql = "INSERT OR IGNORE INTO turn_files (thread_id, turn, path) VALUES (?1, ?2, ?3)";
    let mut add = tx.conn().prepare_cached(sql)?;
    for path in all {
        add.execute(params![me, no, inside(&folder, path)])?;
    }
    Ok(())
}

/// 渡したものと開いたものを足し、同じ保存でTurnの値も厳しくする。**`given_items` に足すのは、ここだけ**
fn give(tx: &mut WriteTx<'_>, me: &str, no: i64, all: &[GivenItem]) -> Result<(), TurnError> {
    let mut read = vec![];
    for given in all {
        let reference = given.reference.as_deref();
        let mut value = given.value.clone();
        if given.how != How::Omitted {
            value.enforced =
                values::of_reference(tx.conn(), me, reference, value.enforced.as_ref())?;
            read.push(values::of_item(reference, value.enforced.as_ref()));
        }
        add_given(tx, me, no, given, &value)?;
    }
    if !read.is_empty() {
        values::opened(tx.conn(), me, no, &read)?;
    }
    Ok(())
}

fn add_given(
    tx: &mut WriteTx<'_>,
    me: &str,
    no: i64,
    given: &GivenItem,
    value: &Checked,
) -> Result<(), TurnError> {
    let text = given
        .text
        .as_ref()
        .map(|text| keep_text(tx, text))
        .transpose()?;
    let (source, at, enforced) = checked(value)?;
    // 待ちに戻したTurn（T8）をもう一度送るときも、前の回の行は残るので、続きの番号から足す
    one(
        tx,
        "渡したもの",
        "INSERT INTO given_items (thread_id, turn, position, how, section, ref, text_id, range, bytes,
             count, reason, title, source_ai, source_checked_at, enforced_ai)
         SELECT ?1, ?2, ifnull(max(position), 0) + 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14
         FROM given_items WHERE thread_id = ?1 AND turn = ?2",
        params![
            me,
            no,
            match given.how {
                How::Given => "given",
                How::Omitted => "omitted",
                How::Opened => "opened",
            },
            given.section,
            given.reference,
            text,
            given.range,
            given.bytes.map(u64::cast_signed),
            given.count.cast_signed(),
            given.reason,
            given.title,
            source,
            at,
            enforced
        ],
    )
}

fn keep_text(tx: &mut WriteTx<'_>, text: &str) -> Result<String, TurnError> {
    let digest = digest::of(text.as_bytes());
    let known = {
        let mut known = tx
            .conn()
            .prepare_cached("SELECT id FROM given_texts WHERE digest = ?1")?;
        known.query_row([digest], |row| row.get(0)).optional()?
    };
    if let Some(known) = known {
        return Ok(known);
    }
    let (id, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
    let sql = "INSERT INTO given_texts (id, digest, text, at) VALUES (?1, ?2, ?3, ?4)";
    one(tx, "渡した文章", sql, params![id, digest, text, at])?;
    Ok(id)
}

/// 知らせたら真。鍵があり、もう知らせてあるか、消した会話のことなら偽
pub(super) fn notify(tx: &mut WriteTx<'_>, notice: &Notice) -> Result<bool, TurnError> {
    if let Some(who) = notice.thread
        && standing(tx.conn(), &id(who.0))? == Standing::Erased
    {
        return Ok(false);
    }
    if let Some(once) = &notice.once {
        let sql = "SELECT EXISTS (SELECT 1 FROM notifications WHERE once = ?1)";
        let told: bool = tx
            .conn()
            .prepare_cached(sql)?
            .query_row([once], |row| row.get(0))?;
        if told {
            return Ok(false);
        }
    }
    // 持ち主が異常に終わった知らせは、同じ会話の同じわけなら、読まれるまで1件にする。
    // 止めたことは、わけが同じでも、別に知らせる（`body` が違う）
    if notice.kind == "owner_failed" {
        let sql = "SELECT EXISTS (SELECT 1 FROM notifications
                   WHERE read_at IS NULL AND kind = ?1 AND thread_id IS ?2 AND body = ?3)";
        let who = notice.thread.map(|who| super::names::id(who.0));
        let told: bool = tx
            .conn()
            .prepare_cached(sql)?
            .query_row(params![notice.kind, who, notice.body.to_string()], |row| {
                row.get(0)
            })?;
        if told {
            return Ok(false);
        }
    }
    let (id, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
    one(
        tx,
        "利用者への知らせ",
        "INSERT INTO notifications (id, kind, thread_id, body, once, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            notice.kind,
            notice.thread.map(|who| super::names::id(who.0)),
            notice.body.to_string(),
            notice.once,
            at
        ],
    )?;
    Ok(true)
}

pub(super) fn start_session(tx: &mut WriteTx<'_>, new: &NewSession) -> Result<Ulid, TurnError> {
    let (made, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
    one(
        tx,
        "新しいSession",
        "INSERT INTO sessions (id, thread_id, provider, provider_session_id, workspace_id, profile_id,
             profile_version, shared_version, workspace_version, instructed_from, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            made.to_string(),
            id(new.thread.0),
            new.provider,
            new.name,
            new.workspace.to_string(),
            new.profile.map(|p| p.0.to_string()),
            new.profile.map(|p| p.1),
            new.shared,
            new.local.map(|local| local.1),
            new.local.map(|local| local.0.to_string()),
            at
        ],
    )?;
    Ok(made)
}

/// 続けられるSessionの代わりに、新しいSessionを始める。前のものは、同じ保存で終わりにする
pub(super) fn start_instead(
    tx: &mut WriteTx<'_>,
    new: &NewSession,
    why: &str,
) -> Result<Ulid, TurnError> {
    let at = tx.now();
    tx.conn().execute(
        "UPDATE sessions SET ended_at = ?3, end_reason = ?4, pid = NULL, pid_started = NULL
         WHERE thread_id = ?1 AND provider = ?2 AND ended_at IS NULL",
        params![id(new.thread.0), new.provider, at, why],
    )?;
    start_session(tx, new)
}

/// 終わったSessionを変えることは、表が断る（ACZ-43）
pub(super) fn change_session(
    tx: &mut WriteTx<'_>,
    session: Ulid,
    change: &SessionChange,
) -> Result<(), TurnError> {
    let me = session.to_string();
    let what = "Session";
    match change {
        SessionChange::Named(name) => {
            let sql = "UPDATE sessions SET provider_session_id = ?2 WHERE id = ?1";
            one(tx, what, sql, params![me, name])
        }
        SessionChange::Process { pid, started } => {
            let sql = "UPDATE sessions SET pid = ?2, pid_started = ?3 WHERE id = ?1";
            one(tx, what, sql, params![me, pid, started])
        }
        SessionChange::Stopped => {
            let sql = "UPDATE sessions SET pid = NULL, pid_started = NULL WHERE id = ?1";
            one(tx, what, sql, [me])
        }
        SessionChange::Opened {
            profile,
            shared,
            local,
        } => {
            let named =
                |one: Option<(Ulid, i64)>| one.map(|(of, version)| (of.to_string(), version));
            let opened = json!([named(*profile), shared, named(*local)]).to_string();
            let sql = "UPDATE sessions SET opened = ?2 WHERE id = ?1";
            one(tx, what, sql, params![me, opened])
        }
        SessionChange::NeedsContext(needs) => {
            let sql = "UPDATE sessions SET needs_context = ?2 WHERE id = ?1";
            one(tx, what, sql, params![me, needs])
        }
        SessionChange::Ended(reason) => {
            let at = tx.now();
            let sql =
                "UPDATE sessions SET ended_at = ?2, end_reason = ?3, pid = NULL, pid_started = NULL
                       WHERE id = ?1";
            one(tx, what, sql, params![me, at, reason])
        }
    }
}

impl With {
    /// 規則の変更の後に書く分。中断とSessionの終わりを一度に保存するとき、Turnの方を先にする
    pub(super) fn write_rest(
        &self,
        tx: &mut WriteTx<'_>,
        who: Option<ThreadId>,
    ) -> Result<(), TurnError> {
        if let Some((turn, all)) = &self.records {
            let who = who.ok_or_else(|| Mismatch::Row("記録を付けるThreadがない".into()))?;
            records(tx, who, *turn, all)?;
        }
        for (session, change) in &self.sessions {
            change_session(tx, *session, change)?;
        }
        for notice in &self.notices {
            notify(tx, notice)?;
        }
        Ok(())
    }
}

impl Notice {
    /// Turnが途中で終わった知らせ。一つのTurnで一度だけ。`state` は、中断か不明
    pub fn turn_ended(who: ThreadId, turn: TurnNo, state: &str) -> Self {
        let turn = turn.0;
        Self {
            kind: "turn_ended".into(),
            thread: Some(who),
            body: json!({ "turn": turn, "state": state }),
            once: Some(format!("turn_ended:{}/{turn}", id(who.0))),
        }
    }
}

/// 残ったプロセスを止められなかった知らせ。同じプロセスでは一度だけ
pub(super) fn process_remains(who: ThreadId, session: &str, pid: i64, started: i64) -> Notice {
    Notice {
        kind: "process_remains".into(),
        thread: Some(who),
        body: json!({ "session": session, "pid": pid }),
        once: Some(format!("process_remains:{session}:{pid}:{started}")),
    }
}

/// 食い違ったThreadの知らせ。同じ食い違いは一度だけ
pub(super) fn mismatch(who: ThreadId, found: &Mismatch) -> Notice {
    let found = match found {
        Mismatch::Thread(_, broken) => format!("{broken:?}"),
        found => format!("{found:?}"),
    };
    Notice {
        kind: "mismatch".into(),
        thread: Some(who),
        once: Some(format!("mismatch:{}:{found}", id(who.0))),
        body: json!({ "found": found }),
    }
}

/// [`turn_files`](Records::files) で、作業フォルダの外のファイルを表す名前。外の名前は残さない
pub(crate) const OUTSIDE: &str = "..";

/// `path` の、作業フォルダ `folder` からの相対の名前。区切りは `/`。外なら [`OUTSIDE`]
fn inside(folder: &str, path: &str) -> String {
    let under = Path::new(path);
    let skip = match under.has_root() || under.is_absolute() {
        true => {
            let (key, base) = (workspace_path_key(path), workspace_path_key(folder));
            let rest = key.strip_prefix(base.trim_end_matches('/'));
            match rest.is_some_and(|rest| rest.starts_with('/')) {
                true => Path::new(folder).components().count(),
                false => return OUTSIDE.into(),
            }
        }
        false => 0,
    };
    let mut parts = vec![];
    for part in under.components().skip(skip) {
        match part {
            Component::Normal(name) => parts.push(name.to_string_lossy()),
            Component::CurDir => {}
            Component::ParentDir if parts.pop().is_some() => {}
            _ => return OUTSIDE.into(),
        }
    }
    match parts.is_empty() {
        true => OUTSIDE.into(),
        false => parts.join("/"),
    }
}

#[cfg(test)]
mod tests {
    use super::inside;

    #[test]
    fn only_names_under_the_folder_are_kept() {
        let folder = match cfg!(windows) {
            true => "C:/work/app",
            false => "/work/app",
        };
        let under = |rest: &str| inside(folder, &format!("{folder}/{rest}"));
        assert_eq!(under("src/a.rs"), "src/a.rs");
        assert_eq!(under("src/../a.rs"), "a.rs");
        assert_eq!(inside(folder, "./src/a.rs"), "src/a.rs");
        if cfg!(windows) {
            assert_eq!(inside(folder, r"c:\Work\App\src\a.rs"), "src/a.rs");
            assert_eq!(inside(folder, r"src\a.rs"), "src/a.rs");
            assert_eq!(inside(folder, r"\other\a.rs"), "..");
        }
        for outside in [under("../secret"), inside(folder, "../secret"), under("")] {
            assert_eq!(outside, "..");
        }
        assert_eq!(inside(folder, &format!("{folder}-2/a.rs")), "..");
        assert_eq!(inside(folder, "a/../.."), "..");
    }
}
