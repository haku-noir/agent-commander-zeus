//! 現在地（docs/DETAIL.md 6章）。直すたびに版を足し、前の版は変えない。直し方は、規則（[`change_note`]）が決める。
//!
//! 版は、書いた人のほかに、二つを持つ。
//!
//! - **反映した記録の位置**：エージェントの版では、保存した時の、会話の記録の終わり。利用者の版では、直す前の版の
//!   ものを引き継ぐ。1件直しただけで進めると、その間の会話が引き継ぎから抜ける。
//! - **値の元**：中身がどこまで読んで書かれたか（Turnと、それまでに読んだものの数）。エージェントの版では、今の
//!   Turnから、この保存の中で決める。利用者の版では、直す前の版のものを引き継ぐ。書き直すだけで、送れない内容が
//!   送れるものに見えないようにする（ACZ-24）。

use std::collections::BTreeMap;

use acz_rules::{Note, NoteEdit, NoteItem, NoteKind, NoteLine, ThreadId, TurnNo, change_note};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::freeze::{self, Resized};
use super::names::id;
use super::places::{ChangeError, item};
use super::read::rows;
use super::with::{self, GivenItem, How};
use super::{Mismatch, Records, Standing, TurnError, value_file};
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Operation, StoreError, digest};

/// 現在地を直す人。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteBy {
    User,
    /// その会話のエージェント。
    Agent,
}

/// 保存する形と、口で返す形の1件
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteEntry {
    pub id: u32,
    pub text: String,
    /// 記録先、待っているもの、開くとき。欄ごとに決まる
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

/// 欄の名前ごとの項目。空の欄は入らない。欄の名前は、秘密を消すときに変わらない所（JSONの項目の名前）に置く
type Entries = BTreeMap<String, Vec<NoteEntry>>;

/// 現在地の、一つの版
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteRow {
    /// まだ書いていなければ0
    pub version: i64,
    /// 直すときに、見ていたものとして渡す。秘密を消すと、版が同じでも変わる
    pub seen: String,
    /// `user` か `agent`
    pub author: Option<String>,
    pub at: Option<String>,
    /// 反映した記録の位置。これより後の記録は、まだ反映していない
    pub reflected: i64,
    /// 渡すときの大きさと、その上限（バイト）
    pub bytes: usize,
    pub limit: usize,
    /// 記録先のない、決まったことの数
    pub unrecorded: usize,
    /// 欄の名前と、項目
    pub items: Entries,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteVersion {
    pub version: i64,
    pub author: String,
    pub at: String,
}

const KINDS: [(&str, NoteKind); 6] = [
    ("goal", NoteKind::Goal),
    ("decided", NoteKind::Decided),
    ("open", NoteKind::Open),
    ("next", NoteKind::Next),
    ("avoid", NoteKind::Avoid),
    ("see", NoteKind::See),
];

/// 欄の名前。口と、保存する形で使う
pub fn note_kind_name(kind: NoteKind) -> &'static str {
    let mut all = KINDS.iter();
    all.find(|one| one.1 == kind).map_or("", |one| one.0)
}

pub fn note_kind_named(name: &str) -> Option<NoteKind> {
    KINDS.iter().find(|one| one.0 == name).map(|one| one.1)
}

/// 渡したものの一覧での、現在地の `section`
pub(super) const GIVEN: &str = "note";

/// 値の元。書いた所
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Point {
    /// 前の会話から写した版なら、書いた会話。この会話なら `None`
    pub thread: Option<String>,
    pub turn: i64,
    /// それまでに読んだものの数
    pub reads: i64,
}

impl Point {
    /// 書いた会話。`me` は、この版のある会話
    pub fn thread<'a>(&'a self, me: &'a str) -> &'a str {
        self.thread.as_deref().unwrap_or(me)
    }
}

pub(crate) type Origin = Option<Point>;

struct Stored {
    version: i64,
    author: Option<String>,
    at: Option<String>,
    origin: Origin,
    reflected: i64,
    /// 保存したままの中身
    content: String,
    note: Note,
}

impl Stored {
    fn unwritten() -> Self {
        Self {
            version: 0,
            author: None,
            at: None,
            origin: None,
            reflected: 0,
            content: String::new(),
            note: Note::default(),
        }
    }

    fn seen(&self) -> String {
        let all = format!("{}:{}", self.version, self.content);
        let mut seen = digest::hex(&digest::of(all.as_bytes()));
        seen.truncate(16);
        seen
    }

    fn row(self) -> NoteRow {
        NoteRow {
            seen: self.seen(),
            version: self.version,
            author: self.author,
            at: self.at,
            reflected: self.reflected,
            bytes: self.note.bytes(),
            limit: acz_rules::NOTE_LIMIT,
            unrecorded: self.note.unrecorded().count(),
            items: entries(&self.note),
        }
    }
}

fn entries(note: &Note) -> Entries {
    let mut all = Entries::new();
    for NoteItem { id, line } in note.items() {
        let of_kind = all.entry(note_kind_name(line.kind).into()).or_default();
        of_kind.push(NoteEntry {
            id: *id,
            text: line.text.clone(),
            about: line.about.clone(),
        });
    }
    all
}

/// `{"last": 7, "goal": [{"id": 1, "text": "…"}], …}`。`last` は、使った番号の、最も大きいもの
fn write(note: &Note) -> Result<String, StoreError> {
    #[derive(Serialize)]
    struct Whole {
        last: u32,
        #[serde(flatten)]
        items: Entries,
    }
    Ok(serde_json::to_string(&Whole {
        last: note.last(),
        items: entries(note),
    })?)
}

fn read(content: &str) -> serde_json::Result<Note> {
    let all: serde_json::Value = serde_json::from_str(content)?;
    let last = all["last"].as_u64().and_then(|last| last.try_into().ok());
    let mut items = vec![];
    for (name, kind) in KINDS {
        let Some(of_kind) = all.get(name) else {
            continue;
        };
        for NoteEntry { id, text, about } in Vec::<NoteEntry>::deserialize(of_kind)? {
            let line = NoteLine { kind, text, about };
            items.push(NoteItem { id, line });
        }
    }
    Ok(Note::new(items, last.unwrap_or_default()))
}

const COLUMNS: &str =
    "version, author, at, written_turn, written_reads, reflected, content, written_thread";

/// 版を今のものにしてよい条件。巻き戻して取り消したTurnで読んだ中身が混ざる版は、使わない（利用者の直した版も、
/// 元の版の値の元を引き継ぐので、同じ）。前の版としては読める。`FROM notes` に付ける
pub(crate) const LIVE: &str = "NOT EXISTS (SELECT 1 FROM turns AS gone
    WHERE gone.thread_id = ifnull(notes.written_thread, notes.thread_id)
        AND gone.number = notes.written_turn AND gone.undone = 1)";

/// 今の版
fn current(conn: &Connection, me: &str) -> Result<Stored, TurnError> {
    let which = format!("thread_id = ?1 AND {LIVE} ORDER BY version DESC LIMIT 1");
    let found = one(conn, &which, params![me])?;
    Ok(found.unwrap_or_else(Stored::unwritten))
}

/// 今の版の番号と、項目の数
pub(super) fn shown(conn: &Connection, me: &str) -> Result<(i64, usize), TurnError> {
    let now = current(conn, me)?;
    Ok((now.version, now.note.items().len()))
}

/// 会話に渡す版
pub(super) struct Newest {
    pub note: Note,
    pub version: i64,
    pub origin: Origin,
    pub reflected: i64,
}

impl From<Stored> for Newest {
    fn from(found: Stored) -> Self {
        Self {
            note: found.note,
            version: found.version,
            origin: found.origin,
            reflected: found.reflected,
        }
    }
}

/// 渡してよい版のうち、最も新しいもの。`may` は、書いた所から答える。元のない版は、利用者だけが書いた
pub(super) fn newest(
    conn: &Connection,
    me: &str,
    may: impl Fn(&Point) -> bool,
) -> Result<Option<Newest>, TurnError> {
    let mut before = i64::MAX;
    // 続く版は、元が同じことが多い
    let mut known: Option<(Point, bool)> = None;
    loop {
        let which =
            format!("thread_id = ?1 AND version < ?2 AND {LIVE} ORDER BY version DESC LIMIT 1");
        let Some(found) = one(conn, &which, params![me, before])? else {
            return Ok(None);
        };
        let fine = found.origin.as_ref().is_none_or(|origin| match &known {
            Some((same, fine)) if same == origin => *fine,
            _ => {
                let fine = may(origin);
                known = Some((origin.clone(), fine));
                fine
            }
        });
        if fine {
            return Ok(Some(found.into()));
        }
        before = found.version;
    }
}

/// 続きをする会話へ、今の版を写す。書いた人、反映した位置、値の元も引き継ぐ。元を空けると、送れない内容が、送れる
/// ものに見える（ACZ-24）
pub(super) fn inherit(tx: &WriteTx<'_>, from: &str, to: &str) -> Result<(), TurnError> {
    let sql = format!(
        "INSERT INTO notes (thread_id, version, content, author, written_thread, written_turn,
             written_reads, reflected, at)
         SELECT ?2, 1, content, author, iif(written_turn IS NULL, NULL, ifnull(written_thread, ?1)),
             written_turn, written_reads, reflected, at
         FROM notes WHERE thread_id = ?1 AND {LIVE} ORDER BY version DESC LIMIT 1"
    );
    tx.conn().execute(&sql, [from, to])?;
    Ok(())
}

/// 今の版が、前の会話から写したものか、元のない写しで、まだ何も書き足していないか
pub(super) fn is_inherited(conn: &Connection, me: &str) -> Result<bool, TurnError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM threads WHERE continued_by = ?1)
               AND EXISTS (SELECT 1 FROM notes WHERE thread_id = ?1)";
    Ok(conn
        .prepare_cached(sql)?
        .query_row([me], |row| row.get(0))?)
}

/// 記録先のない、決まったことの数
pub(super) fn unrecorded(conn: &Connection, me: &str) -> Result<usize, TurnError> {
    Ok(current(conn, me)?.note.unrecorded().count())
}

pub(super) fn exists(conn: &Connection, me: &str) -> Result<bool, TurnError> {
    Ok(current(conn, me)?.version > 0)
}

/// 今の版が、利用者の直したもので、まだこの会話に渡していなければ返す。エージェントが後で直した版は、利用者の版を
/// 見て書いている
pub(super) fn changed_by_user(conn: &Connection, me: &str) -> Result<Option<Newest>, TurnError> {
    let now = current(conn, me)?;
    if now.author.as_deref() != Some("user") {
        return Ok(None);
    }
    let sql = "SELECT EXISTS (SELECT 1 FROM given_items AS g JOIN turns AS t
                   ON (t.thread_id, t.number) = (g.thread_id, g.turn)
               WHERE g.thread_id = ?1 AND g.section = ?2 AND g.range = ?3 AND t.received_at IS NOT NULL
                   AND t.undone = 0)";
    let range = format!("v{}", now.version);
    let mut told = conn.prepare_cached(sql)?;
    let told: bool = told.query_row(params![me, GIVEN, range], |row| row.get(0))?;
    Ok((!told).then(|| now.into()))
}

fn one(
    conn: &Connection,
    which: &str,
    params: impl rusqlite::Params,
) -> Result<Option<Stored>, TurnError> {
    let sql = format!("SELECT {COLUMNS} FROM notes WHERE {which}");
    let read_row = |row: &Row<'_>| {
        let (turn, reads): (Option<i64>, Option<i64>) = (row.get(3)?, row.get(4)?);
        Ok(Stored {
            version: row.get(0)?,
            author: row.get(1)?,
            at: row.get(2)?,
            origin: match turn.zip(reads) {
                Some((turn, reads)) => Some(Point {
                    thread: row.get(7)?,
                    turn,
                    reads,
                }),
                None => None,
            },
            reflected: row.get(5)?,
            content: row.get(6)?,
            note: Note::default(),
        })
    };
    let found = conn.prepare_cached(&sql)?.query_row(params, read_row);
    let Some(mut found) = found.optional()? else {
        return Ok(None);
    };
    // 中身は、誤りにも出さない
    let wrong = |_| Mismatch::Row(format!("現在地の版 {} を読めない", found.version));
    found.note = read(&found.content).map_err(wrong)?;
    Ok(Some(found))
}

/// エージェントが今いるTurn
struct Seat {
    turn: i64,
    received: bool,
    /// 会話に入っている前のTurnの範囲。記録がなければ、先に応答したものすべて
    included: Option<String>,
}

/// 今応答しているTurn。応答を終えた後の裏の処理から来たなら、最後に応答したもの
fn seat(conn: &Connection, me: &str) -> Result<Option<Seat>, TurnError> {
    let sql = "SELECT number, received_at IS NOT NULL, included FROM turns
               WHERE thread_id = ?1 AND answer_order IS NOT NULL ORDER BY answer_order DESC LIMIT 1";
    let found = conn.prepare_cached(sql)?.query_row([me], |row| {
        Ok(Seat {
            turn: row.get(0)?,
            received: row.get(1)?,
            included: row.get(2)?,
        })
    });
    Ok(found.optional()?)
}

/// 最後に応答したTurn。応答中なら、そのTurn
pub(super) fn last_answered(conn: &Connection, me: &str) -> Result<Option<i64>, TurnError> {
    Ok(seat(conn, me)?.map(|seat| seat.turn))
}

impl Seat {
    /// このTurnの値に、`turn` の値が含まれているか
    fn covers(&self, turn: i64) -> Result<bool, TurnError> {
        // 受領の前のTurnは、待ちに戻って、会話の中身を付け直すことがある
        if turn == self.turn || !self.received {
            return Ok(turn == self.turn);
        }
        let Some(included) = &self.included else {
            return Ok(true);
        };
        let ranges: Vec<(i64, i64)> = serde_json::from_str(included).map_err(StoreError::from)?;
        Ok(ranges
            .iter()
            .any(|(first, last)| (first..=last).contains(&&turn)))
    }
}

/// エージェントの版の、値の元。
///
/// 直す前の版の元が、今のTurnの会話に入っていなければ、それも今のTurnで読んだものとして残す。残さないと、
/// 前からある項目の元をたどれなくなる。
fn agent_origin(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    before: Origin,
) -> Result<Origin, ChangeError> {
    let me = id(who.0);
    let seat = seat(tx.conn(), &me)?.ok_or(ChangeError::NotAnswering)?;
    let mut lost = vec![];
    // 前の会話のTurnは、この会話には入っていない
    if let Some(from) = before
        && (from.thread.is_some() || !seat.covers(from.turn)?)
    {
        lost.push(turn_ref(from.thread(&me), from.turn));
    }
    if !seat.received {
        let last = last_received(tx.conn(), &me)?;
        let last = last.map(|turn| turn_ref(&me, turn));
        lost.extend(last.filter(|turn| !lost.contains(turn)));
    }
    let reads = read_with(tx, who, seat.turn, &lost, GIVEN)?;
    Ok(Some(Point {
        thread: None,
        turn: seat.turn,
        reads,
    }))
}

/// 最後に受領したTurn。受領する前のTurnで何かを書いたのは、このTurnの、裏の処理かもしれない。そこで読んだものも、
/// 書いた中身に混ざり得る
pub(super) fn last_received(conn: &Connection, me: &str) -> Result<Option<i64>, TurnError> {
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND received_at IS NOT NULL
               ORDER BY answer_order DESC LIMIT 1";
    let mut read = conn.prepare_cached(sql)?;
    Ok(read.query_row([me], |row| row.get(0)).optional()?)
}

pub(super) fn turn_ref(thread: &str, turn: i64) -> String {
    format!("acz:thread/{thread}#turn={turn}")
}

/// `before` のTurn（[`turn_ref`]）も、`turn` で読んだものとして残す。返すのは、`turn` でそれまでに読んだものの数
pub(super) fn read_with(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    turn: i64,
    before: &[String],
    section: &str,
) -> Result<i64, TurnError> {
    let me = id(who.0);
    // 数える前に、ここまでに開いたものを残す。後から足すと、書いた後に読んだものに見える
    value_file::take_in(tx, who, false)?;
    let given: Vec<GivenItem> = before
        .iter()
        .map(|turn| GivenItem {
            section: Some(section.into()),
            reference: Some(turn.clone()),
            ..GivenItem::new(How::Opened)
        })
        .collect();
    if !given.is_empty() {
        let records = Records {
            given,
            ..Records::default()
        };
        with::records(tx, who, TurnNo(turn.cast_unsigned()), &records)?;
    }
    let sql =
        "SELECT count(*) FROM given_items WHERE thread_id = ?1 AND turn = ?2 AND how <> 'omitted'";
    let mut read = tx.conn().prepare_cached(sql)?;
    Ok(read.query_row(params![me, turn], |row| row.get(0))?)
}

impl Writer {
    /// エージェントが、応答中に開いたもの。今のTurnの一覧に足し、Turnの値も厳しくする。応答したことのない会話なら、
    /// 残せないので偽。残せなければ、中身を返さない
    pub fn opened(&mut self, who: ThreadId, given: Vec<GivenItem>) -> Result<bool, TurnError> {
        self.change(|tx| {
            let Some(seat) = seat(tx.conn(), &id(who.0))? else {
                return Ok(false);
            };
            let records = Records {
                given,
                ..Records::default()
            };
            with::records(tx, who, TurnNo(seat.turn.cast_unsigned()), &records)?;
            Ok(true)
        })
    }

    /// 現在地を直す。中身が変わったときだけ、版を足す。`seen` は、見ていたもの（[`NoteRow::seen`]）。
    ///
    /// `keys` は、文の中の、秘密らしい文字列のある行（1から）を返す。エージェントが書くときの、Turnと読んだ数は、
    /// 受け取らずに、ここで決める。呼ぶ側が先に読むと、保存までの間に変わり得る。
    pub fn change_note(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        by: NoteBy,
        seen: &str,
        edit: &NoteEdit,
        keys: &dyn Fn(&str) -> Vec<usize>,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            match with::standing(tx.conn(), &me)? {
                Standing::Open => {}
                Standing::Archived => return Err(ChangeError::Closed),
                Standing::Erased => return Err(ChangeError::NotThere("会話")),
            }
            let was = current(tx.conn(), &me)?;
            let new = change_note(&was.note, was.seen() == seen, edit, keys)?;
            let mut version = was.version;
            let created = new.is_some();
            if let Some(new) = new {
                version = add(tx, who, by, &was, &new)?;
                freeze::try_again(tx, &Resized::Thread(&me))?;
            }
            let mut done = item("thread", &me, None, created);
            done.version = Some(version.cast_unsigned());
            Ok(vec![done])
        })
    }
}

fn add(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    by: NoteBy,
    was: &Stored,
    new: &Note,
) -> Result<i64, ChangeError> {
    let me = id(who.0);
    let (author, origin, reflected) = match by {
        NoteBy::User => ("user", was.origin.clone(), was.reflected),
        NoteBy::Agent => {
            let origin = agent_origin(tx, who, was.origin.clone())?;
            let sql = "SELECT ifnull(max(seq), 0) FROM events WHERE thread_id = ?1";
            let mut read = tx.conn().prepare_cached(sql)?;
            let end: i64 = read.query_row([&me], |row| row.get(0))?;
            ("agent", origin, end.max(was.reflected))
        }
    };
    let at = tx.now();
    // 今の版でないものが、後にあることもある
    let sql = "INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at,
                   written_thread)
               SELECT ?1, ifnull(max(version), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 FROM notes WHERE thread_id = ?1
               RETURNING version";
    let row = params![
        me,
        write(new)?,
        author,
        origin.as_ref().map(|origin| origin.turn),
        origin.as_ref().map(|origin| origin.reads),
        reflected,
        at,
        origin.as_ref().and_then(|origin| origin.thread.as_ref())
    ];
    Ok(tx.conn().query_row(sql, row, |row| row.get(0))?)
}

impl Reader {
    /// 今の現在地。まだ書いていなければ、版は0で、項目は空。消した会話と、ない会話でも同じ
    pub fn note(&self, who: ThreadId) -> Result<NoteRow, TurnError> {
        Ok(current(&self.conn, &id(who.0))?.row())
    }

    /// 前の版
    pub fn note_at(&self, who: ThreadId, version: i64) -> Result<Option<NoteRow>, TurnError> {
        let which = "thread_id = ?1 AND version = ?2";
        let found = one(&self.conn, which, params![id(who.0), version])?;
        Ok(found.map(Stored::row))
    }

    /// 新しい順
    pub fn note_versions(
        &self,
        who: ThreadId,
        limit: usize,
    ) -> Result<Vec<NoteVersion>, TurnError> {
        let sql = "SELECT version, author, at FROM notes WHERE thread_id = ?1
                   ORDER BY version DESC LIMIT ?2";
        rows(&self.conn, sql, params![id(who.0), limit as i64], |row| {
            Ok(NoteVersion {
                version: row.get(0)?,
                author: row.get(1)?,
                at: row.get(2)?,
            })
        })
    }
}
