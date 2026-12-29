//! 会話を、番号で指して読む口（製品間の約束2章と6章、`contracts/ACZ-IO.md`）。
//!
//! `acz resolve`、`acz thread read`、`acz changes` と、サーバーの中から使う。どれも [`Reader`] にあり、書かず、
//! 鍵も取らない。返す `data` は、約束の形のまま。
//!
//! **送れないものは、中身も、題も、値も返さない（ACZ-23）。** 値は [`Known`] だけで求める。会話の題と要点は、会話
//! 全体の値に従うので、送れるTurnを返すときにも、題だけは返せないことがある。

mod changed;
mod read;
mod status;

use acz_rules::{Reader as For, Visibility, veil};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::ai::AiValue;
use crate::db::Reader;
use crate::erased::is_known;
use crate::follow::Known;
use crate::turns::{LIVE_NOTE, Unsure};
use crate::values::{thread_id, to_rules};
use crate::{StoreError, Ulid};

pub use changed::{ChangeKind, Since};
pub use read::Range;
pub(crate) use read::person;
pub use status::{StatusRow, Statuses};

/// 一度に開ける参照の数
pub const MOST_REFS: usize = 50;
const TITLE: usize = 120;
const SUMMARY: usize = 240;
/// 会話の題を返せないときに、替わりに置く、種類の名前。`resolve` の題は、空けられない
const NO_TITLE: &str = "会話";
pub(crate) const UNNAMED: &str = "（題のない会話）";
const ERASED: &str = "利用者が削除した";
const RESTORED: &str = "控えから戻したときに失われた";

/// 誰が、どこまで読むか
#[derive(Debug, Clone)]
pub struct Reading {
    pub reader: For,
    /// 読んだことを、会話の値のファイルに残せない。どのプロバイダにも送れるものだけを返す
    pub untold: bool,
}

impl Reading {
    pub fn by(reader: For) -> Self {
        let untold = false;
        Self { reader, untold }
    }
}

/// 返すもの
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    /// 約束の `data`
    pub data: Value,
    pub warnings: Vec<Warning>,
    pub more: More,
    /// 中身を返したものと、その値。読む相手がAIなら、返す前に、会話の値のファイルへ書く
    pub shown: Vec<(String, AiValue)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    pub code: &'static str,
    pub message: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct More {
    pub limited: u64,
    /// 絞り込んだときは、0件でも `None`
    pub withheld: Option<u64>,
    pub next: Option<String>,
}

/// 断ったわけ。渡されたものと、送れないものの中身は、文に入れない
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("{0}")]
    Invalid(&'static str),
    /// 参照の種類。英小文字だけ
    #[error("acz:{0} は、この版では開けません")]
    UnknownKind(String),
    #[error("見つかりません")]
    NotFound,
    #[error("{}", withheld(.0))]
    Withheld(For),
    #[error("会話の値のファイルに書き足せないので、制限のあるものは返しません")]
    Untold,
    #[error(
        "控えから戻した後の、WMHかKBPの確かめが終わっていないので、値を決められません。時間を置いて、もう一度試してください"
    )]
    Unread,
    #[error("公開範囲を確認中です。時間を置いて、もう一度試してください")]
    Pending,
    #[error("渡された位置は、控えから戻す前のもの。全体を読み直してください")]
    Resync,
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn withheld(reader: &For) -> String {
    match reader {
        For::Ai(provider) => format!("この会話は、{}に送れません", provider.0),
        For::AnyAi => "この会話は、すべてのAIに送れるものではありません".into(),
        For::Index | For::Human => "この会話は、どのAIにも送れません".into(),
    }
}

impl OpenError {
    /// 製品間の約束の、断る記号
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid_input",
            Self::UnknownKind(_) => "unsupported",
            Self::NotFound => "not_found",
            Self::Withheld(_) => "withheld",
            Self::Untold | Self::Unread | Self::Pending => "unavailable",
            Self::Resync => "resync",
            Self::Store(error) => error.code(),
        }
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

/// 渡された参照
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Thread(String, Option<Range>),
    Message(String),
    Profile(String),
    Workspace(String),
    /// ほかの製品
    Foreign,
}

fn target(text: &str) -> Result<Target, OpenError> {
    const WRONG: OpenError = OpenError::Invalid("参照の書き方が違います");
    let (product, rest) = text.split_once(':').ok_or(WRONG)?;
    let small = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase());
    if !small(product) || rest.is_empty() || text.contains(char::is_control) {
        return Err(WRONG);
    }
    if product != "acz" {
        return Ok(Target::Foreign);
    }
    let (kind, rest) = rest.split_once('/').ok_or(WRONG)?;
    if !small(kind) || kind.len() > 32 {
        return Err(WRONG);
    }
    let (id, place) = match rest.split_once('#') {
        Some((id, place)) => (id, Some(place)),
        None => (rest, None),
    };
    let known = ["thread", "message", "profile", "workspace"];
    if !known.contains(&kind) {
        return Err(OpenError::UnknownKind(kind.to_owned()));
    }
    let id: Ulid = id.parse().map_err(|_| WRONG)?;
    let id = id.to_string();
    Ok(match (kind, place) {
        ("thread", None) => Target::Thread(id, None),
        ("thread", Some(place)) => Target::Thread(id, Some(Range::parse(place).ok_or(WRONG)??)),
        ("message", None) => Target::Message(id),
        ("profile", None) => Target::Profile(id),
        ("workspace", None) => Target::Workspace(id),
        _ => return Err(WRONG),
    })
}

/// 約束の `ai`。`except` は、空でも書く
fn ai(value: &AiValue) -> Value {
    json!({ "all": value.all(), "except": value.except().collect::<std::collections::BTreeMap<_, _>>() })
}

/// `whole` が、`own` のほかには何も新しく禁じないか
fn covers(own: &AiValue, whole: &AiValue) -> bool {
    to_rules(own).and(&to_rules(whole)) == to_rules(own)
}

/// どのプロバイダにも送れるか
fn is_open(value: &AiValue) -> bool {
    to_rules(value) == Visibility::open()
}

/// 会話の題や要点にする一行。伏せてから切る。先に切ると、鍵のかけらが残る
fn line(text: &str, most: usize) -> Option<String> {
    let text = veil(text);
    let text = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let text = text.replace(char::is_control, " ");
    if text.chars().count() <= most {
        return Some(text);
    }
    let cut = text.chars().take(most - 1);
    Some(cut.chain(['…']).collect())
}

/// WMHの担当の参照だけを返す。ACZの中での呼び名（ブラウザの番号など）は、相手には開けない
fn actor(text: Option<String>) -> Option<String> {
    text.filter(|text| {
        let id = text.strip_prefix("wmh:actor/");
        id.is_some_and(|id| id.parse::<Ulid>().is_ok())
    })
}

/// 一つの時点の内容と、その値
struct Shot<'r> {
    conn: &'r Connection,
    values: Known<'r>,
    /// 復元や変更の後に、確かめ直せていない参照
    unsure: Option<Unsure<'r>>,
    reading: &'r Reading,
}

fn unsure<'r>(conn: &'r Connection, reading: &Reading) -> Result<Option<Unsure<'r>>, OpenError> {
    match reading.reader {
        For::Human => Ok(None),
        _ => Unsure::read(conn).map_err(status::store),
    }
}

/// 会話の行
struct Talk {
    id: String,
    title: Option<String>,
    rev: i64,
    archived: bool,
    erased: bool,
    provider: Option<String>,
    /// すべてのTurnを合わせた値。題と要点も、これに従う
    whole: AiValue,
}

/// 会話の題を、件と一緒に返せるか
enum Title {
    Shown(Option<String>),
    /// 会話の公開範囲を確認中
    Pending,
    /// 消去を確認中のTaskの題
    Checking,
    /// 返せない
    Kept,
}

impl Reader {
    /// 参照を開く（`acz resolve`）
    pub fn resolve(&self, refs: &[String], reading: &Reading) -> Result<Opened, OpenError> {
        if refs.is_empty() || refs.len() > MOST_REFS {
            return Err(OpenError::Invalid(
                "参照は、1件から50件までを渡してください",
            ));
        }
        self.is_settled(reading)?;
        let targets = refs.iter().map(|one| Ok((one, target(one)?)));
        let targets: Vec<_> = targets.collect::<Result<_, OpenError>>()?;
        let shot = self.conn.unchecked_transaction()?;
        let shot = Shot::for_open(&shot, reading)?;
        let mut all = Opened {
            data: Value::Null,
            warnings: vec![],
            more: More {
                limited: 0,
                withheld: Some(0),
                next: None,
            },
            shown: vec![],
        };
        let items = targets.iter().map(|(text, target)| {
            Ok(match shot.open(target)? {
                // 範囲ごとに見る。会話の全体で断ると、その範囲の答えを待つ製品と、待ち合いになる
                Found::Item(item) => {
                    if shot.pending(target, &mut all)? {
                        json!({ "ref": text, "status": "unavailable" })
                    } else {
                        shot.item(text, item, &mut all)
                    }
                }
                Found::Closed(status) => json!({ "ref": text, "status": status }),
                Found::Lost(note, value) => {
                    let mut lost = json!({ "ref": text, "status": "lost", "note": note });
                    if let Some(value) = value {
                        lost["ai"] = ai(&value);
                        lost["external"] = json!("none");
                    }
                    lost
                }
            })
        });
        let items = items.collect::<Result<Vec<_>, OpenError>>()?;
        all.data = json!({ "items": items });
        Ok(all)
    }
}

enum Found {
    Item(Box<Item>),
    Closed(&'static str),
    /// わけと、利用者が消した会話なら、消した時の値
    Lost(&'static str, Option<AiValue>),
}

/// 開けたもの。返してよいかは、まだ見ていない
struct Item {
    status: &'static str,
    title: Title,
    summary: Option<String>,
    state: String,
    rev: i64,
    at: String,
    ai: AiValue,
    /// 会話の題を返すなら、その会話と、全体の値
    titled: Option<(String, AiValue)>,
    /// `Some(None)` は、担当のない会話
    actor: Option<Option<String>>,
    turns: Option<Value>,
}

impl Reader {
    /// 復元直後の読み直しが終わるまで、以前の値を製品やAIに渡さない。人の閲覧は続ける
    fn is_settled(&self, reading: &Reading) -> Result<(), OpenError> {
        let unread = match reading.reader {
            For::Human => vec![],
            _ => self.unread_products().map_err(status::store)?,
        };
        unread.is_empty().then_some(()).ok_or(OpenError::Unread)
    }
}

impl<'r> Shot<'r> {
    fn for_open(conn: &'r Connection, reading: &'r Reading) -> Result<Self, OpenError> {
        let unsure = Unsure::read(conn).map_err(status::store)?;
        let values = match &unsure {
            Some(pending) if !reading.reader.is_ai() => Known::excluding(conn, pending)?,
            _ => Known::read(conn)?,
        };
        Ok(Self {
            conn,
            values,
            unsure,
            reading,
        })
    }

    /// AIへの受け渡しだけを断る。確認の読み取りでは、除いた参照は明かさない
    fn pending(&self, target: &Target, all: &mut Opened) -> Result<bool, OpenError> {
        if !self.is_unsure(target)? {
            return Ok(false);
        }
        if self.reading.reader.is_ai() {
            return Ok(true);
        }
        if !all.warnings.iter().any(|one| one.code == "stale_source") {
            all.warnings.push(Warning {
                code: "stale_source",
                message: "公開範囲を確認中です。確かめられた範囲の値を返します".into(),
                reference: None,
            });
        }
        Ok(false)
    }

    fn allows(&self, value: &AiValue) -> bool {
        to_rules(value).readable(&self.reading.reader)
    }

    fn is_talk_unsure(&self, id: &str) -> Result<bool, OpenError> {
        let found = self
            .unsure
            .as_ref()
            .map(|unsure| unsure.talk(thread_id(id)));
        let found = found.transpose().map_err(status::store)?;
        Ok(found.is_some_and(|all| !all.is_empty()))
    }

    /// 値の元に、確かめ直せていないものがあるので、値を決められない
    fn is_unsure(&self, target: &Target) -> Result<bool, OpenError> {
        let Some(unsure) = &self.unsure else {
            return Ok(false);
        };
        let found = match target {
            Target::Thread(id, None) => return self.is_talk_unsure(id),
            Target::Thread(id, Some(range)) => {
                unsure.is_in_turns(thread_id(id), (range.first, range.last))
            }
            Target::Message(id) => unsure.is_in_message(id),
            Target::Profile(_) | Target::Workspace(_) | Target::Foreign => Ok(false),
        };
        found.map_err(status::store)
    }

    /// 読めるが、値のファイルに残せないので返せない
    fn untold(&self, value: &AiValue) -> bool {
        self.reading.untold && !is_open(value)
    }

    /// `own` は、題と一緒に返すものの値。`index` は、その値で題も覚えるので、題の値が厳しければ返さない
    fn title(&self, talk: &Talk, own: &AiValue) -> Title {
        // 会話の全体を確かめ直せていなければ、題を渡してよいかも決められない
        let shown = match self.reading.reader {
            For::Human => true,
            _ if self.is_talk_unsure(&talk.id).unwrap_or(true) => return Title::Pending,
            For::Index => covers(own, &talk.whole),
            For::Ai(_) | For::AnyAi => self.allows(&talk.whole) && !self.untold(&talk.whole),
        };
        if !shown {
            return Title::Kept;
        }
        Title::Shown(talk.title.as_deref().and_then(|title| line(title, TITLE)))
    }

    fn talk(&self, id: &str) -> Result<Option<Talk>, OpenError> {
        let whole = self.values.thread(id)?;
        let sql = "SELECT title, rev, archived_at IS NOT NULL, deleted_at IS NOT NULL, provider
                   FROM threads WHERE id = ?1";
        let read = |row: &Row<'_>| {
            Ok(Talk {
                id: id.to_owned(),
                title: row.get(0)?,
                rev: row.get(1)?,
                archived: row.get(2)?,
                erased: row.get(3)?,
                provider: row.get(4)?,
                whole,
            })
        };
        Ok(self.conn.query_row(sql, [id], read).optional()?)
    }

    fn item(&self, text: &str, item: Box<Item>, all: &mut Opened) -> Value {
        if !self.allows(&item.ai) {
            all.more.withheld = all.more.withheld.map(|count| count + 1);
            return json!({ "ref": text, "status": "withheld" });
        }
        if self.untold(&item.ai) {
            return json!({ "ref": text, "status": "unavailable" });
        }
        all.shown.push((text.to_owned(), item.ai.clone()));
        let hidden = !matches!(item.title, Title::Shown(_));
        let title = match item.title {
            Title::Shown(title) => {
                // 題の値が厳しければ、題を読んだことも残す
                all.shown
                    .extend(item.titled.filter(|(_, whole)| !covers(&item.ai, whole)));
                title.unwrap_or_else(|| UNNAMED.into())
            }
            Title::Checking => {
                all.warnings.push(checking_original());
                NO_TITLE.into()
            }
            Title::Kept | Title::Pending => {
                all.warnings
                    .push(kept_title(Some(text), matches!(item.title, Title::Pending)));
                NO_TITLE.into()
            }
        };
        let mut shown = json!({
            "ref": text, "status": item.status, "title": title, "summary": item.summary,
            "state": item.state, "version": null, "current_version": null, "changed": false,
            "rev": item.rev, "replaced_by": null, "updated_at": item.at, "ai": ai(&item.ai),
            "external": "none",
        });
        if hidden {
            shown["hidden"] = json!(["title"]);
        }
        if let Some(actor) = item.actor {
            shown["actor"] = json!(actor);
        }
        if let Some(turns) = item.turns {
            shown["turns"] = turns;
        }
        shown
    }

    fn open(&self, target: &Target) -> Result<Found, OpenError> {
        match target {
            Target::Foreign => Ok(Found::Closed("foreign")),
            Target::Thread(id, range) => self.open_talk(id, range.as_ref()),
            Target::Message(id) => self.open_message(id),
            Target::Profile(id) => self.open_plain(
                id,
                "SELECT name, rev, archived_at IS NOT NULL, max(created_at, ifnull(archived_at, ''),
                     ifnull((SELECT max(at) FROM profile_versions WHERE profile_id = ?1), ''))
                 FROM profiles WHERE id = ?1",
            ),
            Target::Workspace(id) => self.open_plain(
                id,
                "SELECT name, rev, archived_at IS NOT NULL, max(created_at, ifnull(archived_at, ''))
                 FROM workspaces WHERE id = ?1",
            ),
        }
    }

    /// 役割と作業場所。値がない。返すのは名前だけで、フォルダの場所と指示の文は返さない
    fn open_plain(&self, id: &str, sql: &str) -> Result<Found, OpenError> {
        let found = self.conn.query_row(sql, [id], |row| {
            let name: String = row.get(0)?;
            Ok(Item {
                status: "ok",
                title: Title::Shown(line(&name, TITLE)),
                summary: None,
                state: standing(row.get(2)?),
                rev: row.get(1)?,
                at: row.get(3)?,
                ai: AiValue::open(),
                titled: None,
                actor: None,
                turns: None,
            })
        });
        let found = found.optional()?;
        Ok(found.map_or(Found::Closed("not_found"), |item| {
            Found::Item(Box::new(item))
        }))
    }

    fn open_talk(&self, id: &str, range: Option<&Range>) -> Result<Found, OpenError> {
        let Some(talk) = self.talk(id)? else {
            return Ok(Found::Closed("not_found"));
        };
        if talk.erased {
            return Ok(Found::Lost(ERASED, self.left(&talk, range)?));
        }
        let sql = "SELECT actor FROM thread_actors WHERE thread_id = ?1 AND detached_at IS NULL";
        let who = self
            .conn
            .query_row(sql, [id], |row| row.get(0))
            .optional()?;
        let who = actor(who);
        let Some(range) = range else {
            let whole = talk.whole.clone();
            return Ok(Found::Item(Box::new(Item {
                status: "ok",
                title: self.title(&talk, &whole),
                summary: self.summary(id, &whole)?,
                state: standing(talk.archived),
                rev: talk.rev,
                at: status::moved_at(self.conn, id)?,
                ai: whole,
                titled: None,
                actor: Some(who),
                turns: None,
            })));
        };
        let heads = self.heads(id, Some(range))?;
        if heads.beyond {
            return Ok(Found::Closed("not_found"));
        }
        // 一つでも失われていれば、範囲の値を決められない。残りだけの値を返すと、送れなかったものが送れるように見える
        if !heads.lost.is_empty() {
            return Ok(Found::Lost(RESTORED, None));
        }
        let Some(last) = heads.turns.last() else {
            return Ok(Found::Closed("not_found"));
        };
        let values = heads.turns.iter().map(|turn| &turn.ai);
        let value = values.fold(AiValue::open(), |sum, one| sum.strictest(one));
        let marks = heads.turns.iter().map(|turn| {
            json!({ "no": turn.no, "state": turn.state, "undone": turn.undone, "ai": ai(&turn.ai) })
        });
        Ok(Found::Item(Box::new(Item {
            status: undone(heads.turns.iter().any(|turn| turn.undone)),
            title: self.title(&talk, &value),
            summary: None,
            state: last.state.clone(),
            // Turnには、更新番号がない
            rev: 1,
            at: last.at.clone(),
            ai: value,
            titled: Some((format!("acz:thread/{id}"), talk.whole.clone())),
            actor: Some(who),
            turns: Some(marks.collect()),
        })))
    }

    /// 消した会話の、消した時の値。確かめられなければ `None`。AIが読むときは、送れない相手がいたことを知らせないように、
    /// いつも `None`
    fn left(&self, talk: &Talk, range: Option<&Range>) -> Result<Option<AiValue>, OpenError> {
        let reader = &self.reading.reader;
        if !matches!(reader, For::Index | For::Human) || !is_known(self.conn, &talk.id, range)? {
            return Ok(None);
        }
        if range.is_none() {
            return Ok(Some(talk.whole.clone()));
        }
        let heads = self.heads(&talk.id, range)?;
        if heads.beyond {
            return Ok(None);
        }
        let values = heads.turns.into_iter().map(|turn| turn.ai);
        Ok(values.reduce(|sum, one| sum.strictest(&one)))
    }

    /// 会話の要点。今の現在地の目的。前の会話から写した版は、`whole` より厳しければ出さない。まだ何も読んでいない会話の
    /// 値には、前の会話の値が入っていないため
    fn summary(&self, id: &str, whole: &AiValue) -> Result<Option<String>, OpenError> {
        let sql = format!(
            "SELECT content ->> '$.goal[0].text', written_thread, written_turn, written_reads
             FROM notes WHERE thread_id = ?1 AND {LIVE_NOTE} ORDER BY version DESC LIMIT 1"
        );
        type Row = (Option<String>, Option<String>, Option<i64>, Option<i64>);
        let found = self.conn.query_row(&sql, [id], |row| {
            Ok::<Row, _>((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        });
        let Some((text, from, turn, reads)) = found.optional()? else {
            return Ok(None);
        };
        if let (Some(from), Some(turn)) = (from, turn)
            && !covers(whole, &self.values.written(&from, turn, reads)?)
        {
            return Ok(None);
        }
        Ok(text.and_then(|text| line(&text, SUMMARY)))
    }

    fn open_message(&self, id: &str) -> Result<Found, OpenError> {
        let sql = "SELECT kind, body, task_ref, task_version, stage, accepted_at IS NOT NULL, rev,
                max(created_at, ifnull(confirmed_at, ''), ifnull(accepted_at, ''), ifnull(closed_at, '')),
                body = '' AND NOT EXISTS (SELECT 1 FROM threads WHERE deleted_at IS NULL
                    AND id IN (from_thread, reply_thread, to_thread))
            FROM messages WHERE id = ?1";
        let value = self.values.message(id)?;
        let found = self.conn.query_row(sql, [id], |row| {
            let (stage, accepted): (String, bool) = (row.get(4)?, row.get(5)?);
            let task = (row.get::<_, Option<String>>(2)?, row.get(3)?);
            let item = Item {
                status: "ok",
                title: Title::Kept,
                summary: None,
                state: if stage == "open" && accepted {
                    "accepted".into()
                } else {
                    stage
                },
                rev: row.get(6)?,
                at: row.get(7)?,
                ai: value.clone(),
                titled: None,
                actor: None,
                turns: None,
            };
            let kind = match row.get::<_, String>(0)?.as_str() {
                "request" => "依頼",
                "question" => "質問",
                "notice" => "連絡",
                _ => "返信",
            };
            Ok((
                item,
                kind,
                row.get::<_, String>(1)?,
                task,
                row.get::<_, bool>(8)?,
            ))
        });
        let Some((mut item, kind, body, (task, version), erased)) = found.optional()? else {
            return Ok(Found::Closed("not_found"));
        };
        if erased {
            return Ok(Found::Lost(ERASED, None));
        }
        let task = match task {
            Some(task) => self.task_title(&task, version, &value)?,
            None => None,
        };
        if task.is_some()
            && self.reading.reader != For::Human
            && self
                .conn
                .prepare_cached(
                    "SELECT 1 FROM feed_positions WHERE product='wmh' AND purpose='erasing'",
                )?
                .exists([])?
        {
            item.title = Title::Checking;
            return Ok(Found::Item(Box::new(item)));
        }
        let about = task.or_else(|| line(&body, TITLE));
        let title = about.map_or(kind.into(), |about| format!("{kind}：{about}"));
        item.title = Title::Shown(line(&title, TITLE));
        Ok(Found::Item(Box::new(item)))
    }

    /// 依頼に付いたTaskの題。最後に読んだもの。宛先の会話の題は、値が違うので使わない
    fn task_title(
        &self,
        task: &str,
        version: Option<i64>,
        value: &AiValue,
    ) -> Result<Option<String>, OpenError> {
        let sql = "SELECT title, enforced_ai FROM given_items
                   WHERE ref IN (?1, ?1 || '@' || ?2) AND title IS NOT NULL AND enforced_ai IS NOT NULL
                   ORDER BY source_checked_at DESC";
        let mut read = self.conn.prepare_cached(sql)?;
        let mut rows = read.query(params![task, version])?;
        while let Some(row) = rows.next()? {
            let of: String = row.get(1)?;
            let of = of.parse().unwrap_or_else(|_| AiValue::closed());
            if covers(value, &of) {
                return Ok(Some(row.get(0)?));
            }
        }
        Ok(None)
    }
}

fn undone(any: bool) -> &'static str {
    if any { "undone" } else { "ok" }
}

fn standing(archived: bool) -> String {
    if archived { "archived" } else { "active" }.into()
}

fn checking_original() -> Warning {
    Warning {
        code: "stale_source",
        message: "消去の通知を受け、原本を確かめ直している間は写しを伏せています".into(),
        reference: None,
    }
}

fn kept_title(reference: Option<&str>, pending: bool) -> Warning {
    Warning {
        code: "title_withheld",
        message: if pending {
            "会話全体の公開範囲に従い、題を伏せています"
        } else {
            "題は、送れないTurnを含むため返さない"
        }
        .into(),
        reference: reference.map(Into::into),
    }
}
