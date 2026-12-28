//! 会話と担当（WMHのActor）の結び付け（docs/DETAIL.md 7章「担当（Actor）との結び付け」、ACZ-37）。
//!
//! 新しい担当は、次の順に登録する。どこで落ちても、二人登録せず、登録したのに忘れない。
//!
//! 1. 会話を作るのと同じ保存で、登録の操作ID（`outbox`）と、止める理由（`actor_pending`）を残す。
//! 2. サーバーが、保存した操作IDのまま `wmh actor add` を呼ぶ。答えが分かるまで、同じ操作IDで呼び直す。
//! 3. [`Writer::registered`] が、答え、結び付け、止める理由を外すことを、一つの保存で残す。
//!
//! 答えを待っている登録は、一つの会話に一つまで。前の答えが分かるまで、新しい登録は断る。そのため、止める理由が
//! 残っていれば、答えの来た登録は、その会話が待っているもの。残っていなければ、もう待っていないので、結び付けずに、
//! 空いた担当として知らせる。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{
    ActorChoice, ActorId, Attachment, BindRefusal, BindScene, Chooser, Hold, Op, Permit, Refusal,
    ReleasedBy, Rule, ThreadId, bind_actor,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use super::agents::{caller, content, seat, started};
use super::names::{id, number};
use super::places::{ChangeError, item};
use super::read::rows;
use super::with::{self, Notice, With};
use super::{Ask, Once, Standing, TurnError, profiles, relations_of, screen, step};
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Operation, StoreError, Ulid};

/// 登録の、約束の操作の名前
const ADD: &str = "actor add";
/// 「活動の終わり」にする操作の名前
pub(super) const RETIRE: &str = "actor edit";
/// 設定の名前。利用者の担当、ACZ自身の自動処理の担当、つないだ製品
pub(super) const USER: &str = "user_actor";
pub(super) const AUTOMATION: &str = "automation_actor";
pub(super) const LINKED: &str = "linked_products";
/// KBPだけで使うときの、利用者の名前。WMHの担当（`user_actor`）の約束の形ではないので、分けて持つ
pub(super) const KBP_USER: &str = "kbp_user";
/// KBPだけで使うときの、ACZ自身の自動処理の名前。`automation_actor` は、WMHの担当なので、分けて持つ
pub(super) const KBP_AUTOMATION: &str = "kbp_automation";
/// KBPの担当を付け替えた後の、WMHの報告と文書の読み直しが残っているか
pub(super) const KBP_UNSEARCHED: &str = "kbp_unsearched";
/// 担当の名前の、約束の上限（文字）
pub const ACTOR_NAME: usize = 120;
/// 断られたわけの文を残す長さ（文字）
const SAID: usize = 500;

/// 選んだ担当
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorWish {
    /// 登録する。名前がなければ、Profileの名前に番号を付ける
    New {
        name: Option<String>,
    },
    /// 今は使われていない担当。`wmh:actor/<ID>`
    Existing(String),
    Without,
}

/// 担当の選び方
#[derive(Debug, Clone, Default)]
pub struct Choosing {
    /// WMHにつないでいるか。偽なら、担当なしだけ
    pub connected: bool,
    /// 書かなければ、つないでいるときは新しい担当、いないときは担当なし
    pub wish: Option<ActorWish>,
    /// 「活動の終わり」にした担当のうち、WMHが活動中と答えたもの。また選べる
    pub revived: BTreeSet<String>,
}

/// 担当を付けられなかったわけ。何も変えていない
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ActorRefusal {
    #[error("WMHにつないでいないので、担当は付けられない")]
    NotConnected,
    #[error("利用者の、WMHの担当を、まだ結んでいない")]
    NoUser,
    #[error("担当のない会話からは、新しい担当を登録できない。担当なし（`none`）を選ぶ")]
    NoRegistrar,
    #[error("その担当はない")]
    Unknown,
    /// ない担当、起動していない会話の担当、よその会話が使っている担当を、分けない
    #[error("選べるのは、自分が前に起動した会話の、今は使われていない担当だけ")]
    NotYours,
    #[error("その担当は、今は使われている")]
    InUse,
    #[error("その担当は、「活動の終わり」にしてある")]
    Retired,
    #[error("一度付けた担当は、この会話の中では替えられない")]
    AlreadyBound,
    #[error("前の登録の結果が、まだ分からない。待つか、別の担当か、担当なしを選ぶ")]
    Unsettled,
    #[error("前の会話に、担当がない。同じ担当では続けられないので、担当を替える")]
    NoActor,
    #[error("もう、別の会話が続きをしている")]
    Continued,
    #[error("この場面では、その担当は選べない")]
    NotOffered,
}

/// 答えの来た登録
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registered {
    /// `wmh:actor/<ID>`
    Made(String),
    /// 断られた。同じ内容では、もう呼び直さない
    Refused { code: String, message: String },
}

/// 答えを待っている登録
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    pub op: Ulid,
    pub name: String,
    /// 登録する人。`wmh:actor/<ID>`
    pub by: String,
}

/// 会話の、いちばん新しい登録
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegisteringRow {
    #[serde(skip)]
    pub op: Ulid,
    pub name: Option<String>,
    /// `pending`（答えを待っている）、`refused`（断られた）、`done`、`abandoned`
    pub state: String,
    /// 断られたわけ
    pub code: Option<String>,
    pub message: Option<String>,
    pub at: String,
}

/// 担当と、その名前。ここで分かる名前は、ACZが登録した記録にあるものだけ。消した会話で登録した分は、ない
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActorRow {
    #[serde(rename = "ref")]
    pub actor: String,
    pub name: Option<String>,
    /// 今使っているか、最後に使った会話
    pub thread: Option<String>,
    /// 最後に使った時刻。今は使われていない担当の一覧だけ
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

/// 担当の、使われ方の一つ
struct Known {
    actor: String,
    /// 付けた会話。登録しただけなら、頼んだ会話
    thread: Option<String>,
    /// 会話に付けたことがある
    bound: bool,
    /// 今も付いている
    attached: bool,
    /// 結び付いているか、外した後も、CLIのプロセスが残っている
    used: bool,
    at: String,
}

/// `wmh:actor/<ID>` の形か
pub fn is_actor(text: &str) -> bool {
    actor_id(text).is_some()
}

fn actor_id(text: &str) -> Option<ActorId> {
    let id = text.strip_prefix("wmh:actor/")?.parse::<Ulid>().ok()?;
    Some(ActorId(id.number()))
}

/// ACZから「活動の終わり」にしたか、その結果を待っている担当。もう選べない。
///
/// `revived` は、WMHが活動中と答えた担当。終わりにした後で、WMHで戻したものは、除かない。
/// 送っている途中のものは、WMHがまだ活動中と答えるので、除く
fn retired(conn: &Connection, revived: &BTreeSet<String>) -> Result<BTreeSet<String>, TurnError> {
    let sql = "SELECT input ->> '$.ref', state FROM outbox WHERE product = 'wmh' AND command = ?1
               AND state IN ('pending', 'done') AND input ->> '$.ref' NOTNULL";
    let all: Vec<(String, String)> =
        rows(conn, sql, [RETIRE], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let still = all
        .into_iter()
        .filter(|(actor, state)| state == "pending" || !revived.contains(actor));
    Ok(still.map(|(actor, _)| actor).collect())
}

/// ACZが登録した担当の、付けた名前など
struct Added {
    name: Option<String>,
    /// 登録を頼んだ会話
    thread: Option<String>,
    at: String,
}

/// ACZが登録した担当
fn added(conn: &Connection) -> Result<BTreeMap<String, Added>, TurnError> {
    let sql = "SELECT result ->> '$.actor', input ->> '$.name', thread_id, finished_at FROM outbox
               WHERE product = 'wmh' AND command = ?1 AND state = 'done' AND result ->> '$.actor' IS NOT NULL";
    let all = rows(conn, sql, [ADD], |row| {
        let one = Added {
            name: row.get(1)?,
            thread: row.get(2)?,
            at: row.get(3)?,
        };
        Ok((row.get(0)?, one))
    })?;
    Ok(all.into_iter().collect())
}

/// ACZが知っている担当。付けた順
fn known(conn: &Connection) -> Result<Vec<Known>, TurnError> {
    // 前の会話のCLIが動いている間は、外した後も、その担当を名乗る
    let sql = "SELECT actor, thread_id, detached_at IS NULL, detached_at IS NULL OR EXISTS (
                   SELECT 1 FROM sessions AS s WHERE s.thread_id = a.thread_id AND s.pid IS NOT NULL),
                   ifnull(detached_at, attached_at)
               FROM thread_actors AS a ORDER BY attached_at, thread_id";
    let mut all = rows(conn, sql, [], |row| {
        Ok(Known {
            actor: row.get(0)?,
            thread: row.get(1)?,
            bound: true,
            attached: row.get(2)?,
            used: row.get(3)?,
            at: row.get(4)?,
        })
    })?;
    let seated: BTreeSet<String> = all.iter().map(|one| one.actor.clone()).collect();
    for (actor, Added { thread, at, .. }) in added(conn)? {
        if !seated.contains(&actor) {
            all.push(Known {
                actor,
                thread,
                bound: false,
                attached: false,
                used: false,
                at,
            });
        }
    }
    Ok(all)
}

/// 規則に渡す、会話と担当の結び付き。`by` が会話なら、起動したかを、続きもたどって求める。`of` は、選ぼうとしている
/// 担当、`from` は、続けるか替える前の会話で、起動したかは、それに関わる会話についてだけ見る
pub(super) fn seats(
    conn: &Connection,
    by: Chooser,
    of: Option<ActorId>,
    from: Option<ThreadId>,
) -> Result<Vec<Attachment>, TurnError> {
    let known = known(conn)?;
    // 一つの会話に付ける担当は一人。外した後も、その会話のもの
    let bound = known.iter().filter(|one| one.bound);
    let bound: BTreeMap<&str, &Known> = bound
        .filter_map(|one| Some((one.thread.as_deref()?, one)))
        .collect();
    let sql = "SELECT id, ifnull(archived_at, deleted_at) IS NOT NULL, started_by, continued_by
               FROM threads ORDER BY id";
    type Row = (String, bool, Option<String>, Option<String>);
    let threads: Vec<Row> = rows(conn, sql, [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?;
    let read = |text: Option<String>| text.map(|text| number(&text).map(ThreadId)).transpose();
    let mine = |thread: &str, plain: Option<ThreadId>| match by {
        Chooser::User => Ok(plain),
        Chooser::Agent(me) => started(conn, &id(me.0), thread).map(|is| is.then_some(me)),
    };
    let mut seats = vec![];
    for (thread, gone, started_by, continued_by) in threads {
        let seat = bound.get(thread.as_str());
        let actor = seat.and_then(|one| actor_id(&one.actor));
        let started_by = read(started_by)?;
        let who = ThreadId(number(&thread)?);
        seats.push(Attachment {
            thread: who,
            actor,
            current: seat.is_none_or(|one| one.used),
            gone,
            started_by: match (actor.is_some() && actor == of) || from == Some(who) {
                true => mine(&thread, started_by)?,
                false => started_by,
            },
            continued_by: read(continued_by)?,
        });
    }
    // 登録したが、どの会話にも付けていない担当。会話の行と取り違えないよう、担当の番号を、会話の番号の代わりにする
    for one in known.iter().filter(|one| !one.bound) {
        let Some(actor) = actor_id(&one.actor) else {
            continue;
        };
        let started_by = match &one.thread {
            Some(thread) => mine(thread, None)?,
            None => None,
        };
        seats.push(Attachment {
            thread: ThreadId(actor.0),
            actor: Some(actor),
            current: false,
            gone: false,
            started_by,
            continued_by: None,
        });
    }
    Ok(seats)
}

/// 会話に付けてある担当。外した後のものは入らない
pub(super) fn current(conn: &Connection, who: &str) -> Result<Option<String>, TurnError> {
    let sql = "SELECT actor FROM thread_actors WHERE thread_id = ?1 AND detached_at IS NULL";
    let mut read = conn.prepare_cached(sql)?;
    Ok(read.query_row([who], |row| row.get(0)).optional()?)
}

pub(super) fn user_actor(conn: &Connection) -> Result<Option<String>, TurnError> {
    actor_setting(conn, USER)
}

/// `product` を利用者として呼ぶときの名乗り。WMHの担当がなければ、KBPだけは、名前で名乗る
pub(super) fn acting(conn: &Connection, product: &str) -> Result<Option<String>, TurnError> {
    if let Some(user) = user_actor(conn)? {
        return Ok(Some(user));
    }
    if product != "kbp" {
        return Ok(None);
    }
    Ok(kbp_name(conn)?.map(|name| format!("name:{name}")))
}

/// `product` を `--for index` で読むときの名乗り。
///
/// KBPは、WMHの担当につなぐ前はWMHの担当を知らず、つないだ後は名前を断る。名前を持つのは、つなぐ前だけ
fn automating(conn: &Connection, product: &str) -> Result<Option<String>, TurnError> {
    if product == "kbp"
        && let Some(name) = name_setting(conn, KBP_AUTOMATION)?
    {
        return Ok(Some(format!("name:{name}")));
    }
    actor_setting(conn, AUTOMATION)
}

fn kbp_name(conn: &Connection) -> Result<Option<String>, TurnError> {
    name_setting(conn, KBP_USER)
}

/// 秘密を消した後は、値がない
fn name_setting(conn: &Connection, key: &str) -> Result<Option<String>, TurnError> {
    let value = screen::setting(conn, key)?;
    let value = value.and_then(|value| serde_json::from_str::<Option<String>>(&value).ok());
    Ok(value.flatten())
}

pub(crate) fn linked(conn: &Connection) -> Result<Vec<String>, TurnError> {
    let value = screen::setting(conn, LINKED)?;
    let value = value.map(|value| serde_json::from_str(&value));
    Ok(value
        .transpose()
        .map_err(StoreError::from)?
        .unwrap_or_default())
}

fn actor_setting(conn: &Connection, key: &str) -> Result<Option<String>, TurnError> {
    let value = screen::setting(conn, key)?;
    let value = value.and_then(|value| serde_json::from_str::<Option<String>>(&value).ok());
    Ok(value.flatten().filter(|actor| actor_id(actor).is_some()))
}

pub(super) fn is_pending(conn: &Connection, who: &str) -> Result<bool, TurnError> {
    let sql = "SELECT 1 FROM thread_holds WHERE thread_id = ?1 AND reason = 'actor_pending'";
    Ok(conn.prepare_cached(sql)?.exists([who])?)
}

/// 答えを待っている登録があるか
fn is_unsettled(conn: &Connection, who: &str) -> Result<bool, TurnError> {
    let sql = "SELECT 1 FROM outbox WHERE thread_id = ?1 AND product = 'wmh' AND command = ?2
               AND state = 'pending'";
    Ok(conn.prepare_cached(sql)?.exists([who, ADD])?)
}

/// 会話のProfileの名前に、まだ使っていない番号を付ける
fn next_name(conn: &Connection, profile: &str) -> Result<String, TurnError> {
    // 番号の分を空けておく
    let base: String = profile.trim().chars().take(ACTOR_NAME - 10).collect();
    let sql = "SELECT input ->> '$.name' FROM outbox WHERE product = 'wmh' AND command = ?1";
    let used: Vec<Option<String>> = rows(conn, sql, [ADD], |row| row.get(0))?;
    let used = used.iter().flatten();
    let last = used.filter_map(|name| name.strip_prefix(&base)?.parse::<u32>().ok());
    Ok(format!(
        "{base}{}",
        last.max().unwrap_or(0).saturating_add(1)
    ))
}

fn profile_name(conn: &Connection, who: &str) -> Result<String, TurnError> {
    let sql =
        "SELECT p.name FROM profiles AS p JOIN threads AS t ON t.profile_id = p.id WHERE t.id = ?1";
    Ok(conn.query_row(sql, [who], |row| row.get(0))?)
}

fn bind(tx: &WriteTx<'_>, who: &str, actor: &str, at: &str) -> Result<(), TurnError> {
    let sql = "INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES (?1, ?2, ?3)";
    tx.conn().execute(sql, [who, actor, at])?;
    Ok(())
}

fn refused(why: BindRefusal, by: Chooser, yours: bool) -> ActorRefusal {
    match why {
        BindRefusal::NotConnected => ActorRefusal::NotConnected,
        BindRefusal::NoRegistrar => ActorRefusal::NoRegistrar,
        BindRefusal::NotStartedByYou => ActorRefusal::NotYours,
        // よその会話が使っていることは、エージェントに言わない
        BindRefusal::InUse(_) if by != Chooser::User && !yours => ActorRefusal::NotYours,
        BindRefusal::InUse(_) => ActorRefusal::InUse,
        BindRefusal::AlreadyBound => ActorRefusal::AlreadyBound,
        BindRefusal::NoSuchThread | BindRefusal::WrongChooser | BindRefusal::NotOffered => {
            ActorRefusal::NotOffered
        }
        BindRefusal::AlreadyContinued(_) => ActorRefusal::Continued,
    }
}

/// 選んだ担当を `who` に付けるか、登録を始めて止める。会話を作るのと同じ保存で呼ぶ
pub(super) fn choose(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    scene: BindScene,
    by: Chooser,
    choosing: &Choosing,
) -> Result<(), ChangeError> {
    let me = &id(who.0);
    let wish = match (&choosing.wish, choosing.connected) {
        (Some(wish), _) => wish.clone(),
        // 後から付けるときと、替えるときに、担当なしは選べない
        (None, false)
            if matches!(
                scene,
                BindScene::UserCreates | BindScene::AgentStarts | BindScene::Fork
            ) =>
        {
            ActorWish::Without
        }
        (None, _) => ActorWish::New { name: None },
    };
    if !choosing.connected && wish != ActorWish::Without {
        return Err(ActorRefusal::NotConnected.into());
    }
    let unknown = match by {
        Chooser::User => ActorRefusal::Unknown,
        Chooser::Agent(_) => ActorRefusal::NotYours,
    };
    let (choice, of) = match &wish {
        ActorWish::New { .. } => (ActorChoice::New, None),
        ActorWish::Without => (ActorChoice::Without, None),
        ActorWish::Existing(actor) => {
            let of = actor_id(actor).ok_or(unknown)?;
            if by == Chooser::User && retired(tx.conn(), &choosing.revived)?.contains(actor) {
                return Err(ActorRefusal::Retired.into());
            }
            (ActorChoice::Existing(of), Some(of))
        }
    };
    let from = match scene {
        BindScene::Continue { from } | BindScene::Replace { from } => Some(from),
        _ => None,
    };
    let seats = seats(tx.conn(), by, of, from)?;
    let used = |seat: &&Attachment| of.is_some() && seat.actor == of;
    if of.is_some() && !seats.iter().any(|seat| used(&seat)) {
        return Err(unknown.into());
    }
    let mine = |seat: &Attachment| match by {
        Chooser::User => true,
        Chooser::Agent(me) => seat.started_by == Some(me),
    };
    let yours = seats.iter().filter(used).any(mine);
    let bound = bind_actor(scene, by, choice, &seats, choosing.connected);
    let bound = bound.map_err(|why| refused(why, by, yours))?;
    if let Some(from) = bound.detach {
        let sql = "UPDATE thread_actors SET detached_at = ?2 WHERE thread_id = ?1 AND detached_at IS NULL";
        let at = tx.now();
        tx.conn().execute(sql, [id(from.0), at])?;
    }
    match (wish, bound.register) {
        (ActorWish::Existing(actor), _) => {
            let at = tx.now();
            bind(tx, me, &actor, &at)?;
            Ok(())
        }
        (ActorWish::New { name }, Some(registrar)) => register(tx, who, registrar, name),
        _ => Ok(()),
    }
}

/// 登録の操作IDを残し、答えが分かるまで止める
fn register(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    registrar: Chooser,
    name: Option<String>,
) -> Result<(), ChangeError> {
    let me = &id(who.0);
    if is_unsettled(tx.conn(), me)? {
        return Err(ActorRefusal::Unsettled.into());
    }
    let by = match registrar {
        Chooser::User => user_actor(tx.conn())?.ok_or(ActorRefusal::NoUser)?,
        Chooser::Agent(starter) => {
            current(tx.conn(), &id(starter.0))?.ok_or(ActorRefusal::NoRegistrar)?
        }
    };
    let name = match name {
        Some(name) => name,
        None => next_name(tx.conn(), &profile_name(tx.conn(), me)?)?,
    };
    let (op, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
    let input = json!({ "name": name, "kind": "agent" }).to_string();
    tx.conn().execute(
        "INSERT INTO outbox (op_id, product, command, input, actor, thread_id, state, created_at)
         VALUES (?1, 'wmh', ?2, ?3, ?4, ?5, 'pending', ?6)",
        params![op, ADD, input, by, me, at],
    )?;
    let hold = Op::Hold(Hold::ActorPending);
    step(tx, Ask::Op(who, hold), &With::default())?;
    Ok(())
}

fn release(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    by: ReleasedBy,
) -> Result<super::Answer, TurnError> {
    let hold = Hold::ActorPending;
    step(tx, Ask::Op(who, Op::Release { hold, by }), &With::default())
}

fn moved(conn: &Connection, me: &str) -> Result<i64, TurnError> {
    let sql = "UPDATE threads SET rev = rev + 1 WHERE id = ?1 RETURNING rev";
    Ok(conn.query_row(sql, [me], |row| row.get(0))?)
}

impl Writer {
    /// 担当なしの会話に、利用者が後から付ける。登録を断られた会話で、選び直すときにも使う
    pub fn attach_actor(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        choosing: &Choosing,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = &id(who.0);
            match with::standing(tx.conn(), me)? {
                Standing::Open => {}
                Standing::Archived => return Err(ChangeError::Closed),
                Standing::Erased => return Err(ChangeError::NotThere("会話")),
            }
            let scene = BindScene::AttachLater { thread: who };
            choose(tx, who, scene, Chooser::User, choosing)?;
            // 前の登録を待たずに、別の担当を選んだ
            if current(tx.conn(), me)?.is_some() && is_pending(tx.conn(), me)? {
                release(tx, who, ReleasedBy::User)?;
            }
            let rev = moved(tx.conn(), me)?;
            Ok(vec![item("thread", me, Some(rev), false)])
        })
    }

    /// 起動した会話が、登録の答えを待たずに、担当なしで始めると決める。起動する側が選んだものだけ。利用者は、止める
    /// 理由を外す口（`Op::Release`）で決める
    pub fn start_without_actor(
        &mut self,
        operation: &Operation<'_>,
        me: ThreadId,
        to: ThreadId,
    ) -> Result<Once, TurnError> {
        self.once_in(operation, |tx| {
            const RULE: Rule = Rule::T12;
            let (own, its) = (id(me.0), id(to.0));
            let refuse = |why| Err(TurnError::Refused(RULE, why));
            let conn = tx.conn();
            let mine = caller(conn, &own, RULE)?;
            let Some(theirs) = seat(conn, &its)? else {
                return refuse(Refusal::NoSuchThread);
            };
            let permissions = content(conn, &mine)?.permissions;
            let relations = relations_of(conn, (&own, &mine), (&its, &theirs))?;
            if !permissions.reaches(&relations) {
                return refuse(Refusal::NoSuchThread);
            }
            let may_start = permissions.iter().any(|(act, _)| act == Permit::Start);
            // 選んだのが利用者なら、利用者が決める
            let sql =
                "SELECT actor FROM outbox WHERE thread_id = ?1 AND product = 'wmh' AND command = ?2
                       ORDER BY created_at DESC, op_id DESC LIMIT 1";
            let mut read = conn.prepare_cached(sql)?;
            let chose: Option<String> = read.query_row([&its, ADD], |row| row.get(0)).optional()?;
            drop(read);
            let by_user = chose.is_some() && chose == user_actor(conn)?;
            if !started(conn, &own, &its)? || !may_start || by_user {
                return refuse(Refusal::NotPermitted(Permit::Start));
            }
            release(tx, to, ReleasedBy::User)
        })
    }

    /// 登録の答えを残す。その会話がまだ待っていれば、結び付けて、止める理由を外す。断られたら、止めたまま、利用者に
    /// 知らせる。変わった会話を返す。もう答えのある登録なら、何もしない
    pub fn registered(
        &mut self,
        op: Ulid,
        answer: &Registered,
    ) -> Result<Option<ThreadId>, TurnError> {
        self.change(|tx| {
            let sql = "SELECT thread_id, state FROM outbox WHERE op_id = ?1 AND product = 'wmh' AND command = ?2";
            let found = tx.conn().query_row(sql, [&op.to_string(), ADD], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
            });
            let Some((thread, state)) = found.optional()? else {
                return Ok(None);
            };
            let who = thread.as_deref().map(|text| number(text).map(ThreadId));
            let who = who.transpose()?;
            let free = |tx: &mut WriteTx<'_>, actor: &str| {
                let notice = Notice {
                    kind: "actor_free".into(),
                    thread: who,
                    body: json!({ "actor": actor }),
                    once: Some(format!("actor_free:{op}")),
                };
                // 会話を消していても、担当は残る
                if !with::notify(tx, &notice)? {
                    with::notify(tx, &Notice { thread: None, ..notice })?;
                }
                Ok::<_, TurnError>(())
            };
            // 待つのをやめて会話を消した後に、答えが届いた
            if state == "abandoned"
                && let Registered::Made(actor) = answer
            {
                free(tx, actor)?;
            }
            if state != "pending" {
                return Ok(None);
            }
            let (end, result) = match answer {
                Registered::Made(actor) => ("done", json!({ "actor": actor })),
                Registered::Refused { code, message } => {
                    let message: String = message.chars().take(SAID).collect();
                    ("refused", json!({ "code": code, "message": message }))
                }
            };
            let at = tx.now();
            tx.conn().execute(
                "UPDATE outbox SET state = ?2, result = ?3, finished_at = ?4 WHERE op_id = ?1",
                params![op.to_string(), end, result.to_string(), at],
            )?;
            let waiting = match (&thread, who) {
                (Some(me), Some(who)) => {
                    let open = with::standing(tx.conn(), me)? == Standing::Open;
                    (open && is_pending(tx.conn(), me)?).then_some((me, who))
                }
                _ => None,
            };
            match (answer, waiting) {
                (Registered::Made(actor), Some((me, who))) if !is_seated(tx.conn(), me, actor)? => {
                    bind(tx, me, actor, &at)?;
                    release(tx, who, ReleasedBy::Cleared)?;
                    moved(tx.conn(), me)?;
                }
                (Registered::Made(actor), _) => free(tx, actor)?,
                (Registered::Refused { code, .. }, Some((_, who))) => {
                    let notice = Notice {
                        kind: "actor_refused".into(),
                        thread: Some(who),
                        body: json!({ "code": code }),
                        once: None,
                    };
                    with::notify(tx, &notice)?;
                }
                // 登録されておらず、待っている会話もない
                (Registered::Refused { .. }, None) => {}
            }
            Ok(who)
        })
    }
}

/// 会話にもう担当があるか、その担当がもう使われている
fn is_seated(conn: &Connection, me: &str, actor: &str) -> Result<bool, TurnError> {
    let sql =
        "SELECT 1 FROM thread_actors WHERE thread_id = ?1 OR (actor = ?2 AND detached_at IS NULL)";
    Ok(conn.prepare_cached(sql)?.exists([me, actor])?)
}

impl Writer {
    /// ACZ自身の、自動処理の担当。控えの作り手にする
    pub fn automation_actor(&mut self) -> Result<Option<String>, TurnError> {
        actor_setting(&self.conn, AUTOMATION)
    }
}

impl Reader {
    /// 利用者がつないだ製品の名前（`wmh`、`kbp`）
    pub fn linked_products(&self) -> Result<Vec<String>, TurnError> {
        linked(&self.conn)
    }

    /// KBPの担当を付け替えた後の、WMHの報告と文書の読み直しが残っているか
    pub fn kbp_unsearched(&self) -> Result<bool, TurnError> {
        let value = screen::setting(&self.conn, KBP_UNSEARCHED)?;
        Ok(value.is_some_and(|value| value == "true"))
    }

    /// KBPだけで使うときの、利用者の名前
    pub fn kbp_user(&self) -> Result<Option<String>, TurnError> {
        kbp_name(&self.conn)
    }

    /// `product`（`wmh`、`kbp`）を利用者として呼ぶときの名乗り
    pub fn acting_user(&self, product: &str) -> Result<Option<String>, TurnError> {
        acting(&self.conn, product)
    }

    /// `product`（`wmh`、`kbp`）の変化などを読むときの、ACZ自身の名乗り
    pub fn acting_automation(&self, product: &str) -> Result<Option<String>, TurnError> {
        automating(&self.conn, product)
    }

    /// ACZ自身の、自動処理の担当（WMHの担当）
    pub fn automation_actor(&self) -> Result<Option<String>, TurnError> {
        actor_setting(&self.conn, AUTOMATION)
    }

    /// 答えを待っている登録。頼んだ順
    pub fn registrations(&self) -> Result<Vec<Registration>, TurnError> {
        let sql = "SELECT op_id, input ->> '$.name', actor FROM outbox
                   WHERE product = 'wmh' AND command = ?1 AND state = 'pending' ORDER BY created_at, op_id";
        let all = rows(&self.conn, sql, [ADD], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
        })?;
        let all = all.into_iter().map(|(op, name, by)| {
            let op = Ulid::from_number(number(&op)?);
            Ok(Registration { op, name, by })
        });
        all.collect()
    }

    /// 登録を頼んだ会話。消していれば `None`
    pub fn registering_talk(&self, op: Ulid) -> Result<Option<ThreadId>, TurnError> {
        let sql =
            "SELECT thread_id FROM outbox WHERE op_id = ?1 AND product = 'wmh' AND command = ?2";
        let found = self.conn.query_row(sql, [&op.to_string(), ADD], |row| {
            row.get::<_, Option<String>>(0)
        });
        let who = found.optional()?.flatten();
        who.map(|text| number(&text).map(ThreadId)).transpose()
    }

    /// 会話の、いちばん新しい登録。担当を付け終えた会話と、待つのをやめた会話では、見ても意味がない
    pub fn registering(&self, who: ThreadId) -> Result<Option<RegisteringRow>, TurnError> {
        let me = &id(who.0);
        if !is_pending(&self.conn, me)? {
            return Ok(None);
        }
        let sql = "SELECT input ->> '$.name', state, result ->> '$.code', result ->> '$.message', created_at, op_id
                   FROM outbox WHERE thread_id = ?1 AND product = 'wmh' AND command = ?2
                   ORDER BY created_at DESC, op_id DESC LIMIT 1";
        let found = self.conn.query_row(sql, [me, ADD], |row| {
            let made = RegisteringRow {
                op: Ulid::from_number(0),
                name: row.get(0)?,
                state: row.get(1)?,
                code: row.get(2)?,
                message: row.get(3)?,
                at: row.get(4)?,
            };
            Ok((made, row.get::<_, String>(5)?))
        });
        let found = found.optional()?;
        let found = found.map(|(made, op)| {
            let op = Ulid::from_number(number(&op)?);
            Ok(RegisteringRow { op, ..made })
        });
        found.transpose()
    }

    /// 今は使われていない担当。最後に使ったものが先
    pub fn free_actors(&self) -> Result<Vec<ActorRow>, TurnError> {
        self.free_actors_with(&BTreeSet::new())
    }

    /// 「活動の終わり」にした担当、その結果を待っている担当
    pub fn ended_actors(&self) -> Result<BTreeSet<String>, TurnError> {
        retired(&self.conn, &BTreeSet::new())
    }

    /// [`Self::free_actors`] に、WMHで活動中に戻した担当を足す
    pub fn free_actors_with(&self, revived: &BTreeSet<String>) -> Result<Vec<ActorRow>, TurnError> {
        let known = known(&self.conn)?;
        let mut added = added(&self.conn)?;
        let retired = retired(&self.conn, revived)?;
        let used: BTreeSet<&str> = known
            .iter()
            .filter(|one| one.used)
            .map(|one| one.actor.as_str())
            .collect();
        let mut last: BTreeMap<&str, &Known> = BTreeMap::new();
        for one in &known {
            let gone = used.contains(one.actor.as_str()) || retired.contains(&one.actor);
            if gone || actor_id(&one.actor).is_none() {
                continue;
            }
            let place = last.entry(&one.actor).or_insert(one);
            if place.at < one.at {
                *place = one;
            }
        }
        let mut free: Vec<&Known> = last.into_values().collect();
        free.sort_by(|a, b| b.at.cmp(&a.at));
        let row = |one: &Known| ActorRow {
            actor: one.actor.clone(),
            name: added.remove(&one.actor).and_then(|found| found.name),
            thread: one.thread.clone(),
            last: Some(one.at.clone()),
        };
        Ok(free.into_iter().map(row).collect())
    }

    /// 会話の番号と、今の担当
    pub fn seated_actors(&self) -> Result<BTreeMap<String, ActorRow>, TurnError> {
        let added = added(&self.conn)?;
        let seated = known(&self.conn)?.into_iter().filter(|one| one.attached);
        let seated = seated.filter_map(|one| {
            let thread = one.thread?;
            let row = ActorRow {
                name: added.get(&one.actor).and_then(|found| found.name.clone()),
                thread: Some(thread.clone()),
                actor: one.actor,
                last: None,
            };
            Some((thread, row))
        });
        Ok(seated.collect())
    }

    /// 新しい担当に付ける、初めの名前。Profileがなければ `None`
    pub fn next_actor_name(&self, profile: Option<Ulid>) -> Result<Option<String>, TurnError> {
        let profile = match profile {
            Some(profile) => Some(profile),
            None => profiles::oldest(&self.conn)?,
        };
        let Some(profile) = profile else {
            return Ok(None);
        };
        let sql = "SELECT name FROM profiles WHERE id = ?1 AND archived_at IS NULL";
        let name: Option<String> = self
            .conn
            .query_row(sql, [profile.to_string()], |row| row.get(0))
            .optional()?;
        name.map(|name| next_name(&self.conn, &name)).transpose()
    }
}
