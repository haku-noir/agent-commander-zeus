//! 会話からの操作の権限（docs/DETAIL.md 7章、ACZ-15、ACZ-16）。
//!
//! 会話の間の操作は、すべて [`super::step`] で保存する。その入口で [`check`] を呼ぶので、どの口から来ても、権限の
//! ない操作は保存も配送もされない。権限と関係は、同じ保存の中で、今のDBから読む。
//!
//! 何もできない相手は、ここでは、ないものとして断る。読める会話なら「権限がない」に替えるのは、保存の外（サーバーの
//! `desk/agents.rs`）。値の計算が長く、保存を待たせるため。

use acz_rules::{
    BindScene, Chooser, Denied, MessageId, MessageKind, MessageOp, Op, Permit, Range, Reach,
    Refusal, Rule, StartPlace, Stopper, ThreadId, TurnNo, needed_to_send,
};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use super::actors::{self, Choosing};
use super::names::{self, id};
use super::notes;
use super::places::{ChangeError, NewThread, make_thread, pass_names};
use super::profiles::{self, ProfileContent};
use super::with::{self, Letter, With};
use super::worktrees::holder;
use super::{Answer, Ask, Checked, Fresh, Once, Standing, TurnError, save_step};
use crate::db::{Reader, WriteTx, Writer};
use crate::{AiValue, Applied, Operation, Ulid};

/// 依頼か返信に付ける、WMHのTask。渡す前に、相手から読む
#[derive(Debug, Clone)]
pub struct LetterTask {
    /// 版を付けない。`wmh:task/<ID>`
    pub reference: String,
    pub version: i64,
    /// 相手から読んだ値。空なら、どこにも送れない（ACZ-23）
    pub value: Checked,
}

pub(super) struct Seat {
    workspace: String,
    profile: String,
}

pub(super) fn seat(conn: &Connection, who: &str) -> Result<Option<Seat>, TurnError> {
    let sql = "SELECT workspace_id, profile_id FROM threads WHERE id = ?1 AND deleted_at IS NULL";
    let mut read = conn.prepare_cached(sql)?;
    let found = read.query_row([who], |row| {
        let (workspace, profile) = (row.get(0)?, row.get(1)?);
        Ok(Seat { workspace, profile })
    });
    Ok(found.optional()?)
}

/// `who` を起動した会話か。担当を続けるか替えて、別の会話が続きをしていれば、その続きとみなす
pub(super) fn started(conn: &Connection, by: &str, who: &str) -> Result<bool, TurnError> {
    let sql = "WITH RECURSIVE line (id) AS (
                   SELECT ?2 UNION SELECT t.id FROM threads AS t JOIN line ON t.continued_by = line.id),
               starter (id) AS (
                   SELECT t.started_by FROM threads AS t JOIN line USING (id) WHERE t.started_by NOT NULL
                   UNION SELECT t.continued_by FROM threads AS t JOIN starter USING (id)
                         WHERE t.continued_by NOT NULL)
               SELECT 1 FROM starter JOIN threads USING (id) WHERE id = ?1 AND continued_by IS NULL";
    Ok(conn.prepare_cached(sql)?.exists([by, who])?)
}

/// `me` から見た、`to` との関係。`DerivedWorktree` は、起動する場所にだけ使うので、ここには出ない
pub(super) fn relations(
    conn: &Connection,
    me: (&str, &Seat),
    to: (&str, &Seat),
) -> Result<Vec<Range>, TurnError> {
    let same_project =
        "SELECT 1 FROM workspace_projects AS a JOIN workspace_projects AS b USING (project_ref)
                        WHERE a.workspace_id = ?1 AND b.workspace_id = ?2";
    let places = [&me.1.workspace, &to.1.workspace];
    // 対応のない作業場所は、元の作業場所の対応を使う
    let of = |place: &String| holder(conn, place, "workspace_projects");
    let projects = [of(places[0])?, of(places[1])?];
    let all = [
        (Range::Starter, started(conn, to.0, me.0)?),
        (Range::Started, started(conn, me.0, to.0)?),
        (Range::SameWorkspace, places[0] == places[1]),
        (
            Range::SameProject,
            conn.prepare_cached(same_project)?
                .exists(params_from_iter(projects))?,
        ),
    ];
    let all = all.into_iter().filter(|(_, is)| *is);
    Ok(all.map(|(range, _)| range).collect())
}

/// `me` から見た、`to` との関係の名前。どちらかがなければ、空
pub(crate) fn related(
    conn: &Connection,
    me: &str,
    to: &str,
) -> Result<Vec<&'static str>, TurnError> {
    let (Some(mine), Some(its)) = (seat(conn, me)?, seat(conn, to)?) else {
        return Ok(vec![]);
    };
    let all = match me == to {
        true => vec![],
        false => relations(conn, (me, &mine), (to, &its))?,
    };
    Ok(all.into_iter().map(names::range).collect())
}

pub(super) fn content(conn: &Connection, seat: &Seat) -> Result<ProfileContent, TurnError> {
    let found = profiles::latest(conn, &seat.profile)?;
    let lacking = || super::Mismatch::Row("会話のProfileに、版がない".into());
    Ok(found.ok_or_else(lacking)?.content)
}

/// 操作する会話。片付けた会話からの操作は受けない
pub(super) fn caller(conn: &Connection, me: &str, rule: Rule) -> Result<Seat, TurnError> {
    match with::standing(conn, me)? {
        Standing::Open => {}
        Standing::Archived | Standing::Erased => {
            return Err(TurnError::Refused(rule, Refusal::ThreadGone));
        }
    }
    let gone = || TurnError::Refused(rule, Refusal::ThreadGone);
    seat(conn, me)?.ok_or_else(gone)
}

/// 相手のある操作
pub(super) fn reach(
    conn: &Connection,
    rule: Rule,
    me: ThreadId,
    act: Permit,
    to: ThreadId,
) -> Result<(), TurnError> {
    let (me, to) = (id(me.0), id(to.0));
    let mine = caller(conn, &me, rule)?;
    let unseen = || TurnError::Refused(rule, Refusal::NoSuchThread);
    let its = seat(conn, &to)?.ok_or_else(unseen)?;
    let relations = relations(conn, (&me, &mine), (&to, &its))?;
    let permissions = content(conn, &mine)?.permissions;
    if !permissions.reaches(&relations) {
        return Err(unseen());
    }
    let denied = |_| TurnError::Refused(rule, Refusal::NotPermitted(act));
    permissions.check(act, &relations).map_err(denied)
}

/// 返信と取り下げに、権限は要らない。自分の送ったものか、受けたものだけを、あるものとして扱う
fn own(conn: &Connection, rule: Rule, me: ThreadId, message: MessageId) -> Result<(), TurnError> {
    let me = id(me.0);
    caller(conn, &me, rule)?;
    let sql = "SELECT 1 FROM messages WHERE id = ?1 AND ?2 IN (reply_thread, to_thread)";
    let mine = conn.prepare_cached(sql)?.exists([&id(message.0), &me])?;
    let none = TurnError::Refused(rule, Refusal::NoSuchMessage);
    mine.then_some(()).ok_or(none)
}

/// 会話が書いたもの。書いたTurnは、今応答しているTurn。応答していなければ、書いた所が決まらず、値をたどれない
/// ので、断る（9章）
pub(super) fn written(
    tx: &mut WriteTx<'_>,
    rule: Rule,
    who: ThreadId,
    body: &str,
    task: Option<&LetterTask>,
) -> Result<With, TurnError> {
    let me = id(who.0);
    caller(tx.conn(), &me, rule)?;
    let now = writing_point(tx, who, "letter")?;
    let (turn, reads) = now.ok_or(TurnError::Refused(rule, Refusal::NotAnswering))?;
    Ok(With {
        letter: Some(Letter {
            turn: TurnNo(turn.cast_unsigned()),
            reads: reads.cast_unsigned(),
            body: body.into(),
            task: task.map(|task| (task.reference.clone(), task.version)),
            value: task.map_or_else(Checked::default, |task| task.value.clone()),
        }),
        ..With::default()
    })
}

/// 今応答しているTurnと、それまでに読んだものの数。応答していなければ `None`。`section` は、前の応答も
/// 読んだものとして残すときの、区分の名前
pub(super) fn writing_point(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    section: &str,
) -> Result<Option<(i64, i64)>, TurnError> {
    let me = id(who.0);
    let sql =
        "SELECT number, received_at IS NOT NULL FROM turns WHERE thread_id = ?1 AND state = 'sent'";
    let now = {
        let mut read = tx.conn().prepare_cached(sql)?;
        read.query_row([&me], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?
    };
    let Some((turn, received)): Option<(i64, bool)> = now else {
        return Ok(None);
    };
    let before = match received {
        true => None,
        false => notes::last_received(tx.conn(), &me)?,
    };
    let before = before.map(|turn| notes::turn_ref(&me, turn));
    let reads = notes::read_with(tx, who, turn, before.as_slice(), section)?;
    Ok(Some((turn, reads)))
}

/// 会話からの操作なら、権限を確かめる。操作を足したら、ここにも足す
pub(super) fn check(conn: &Connection, ask: &Ask) -> Result<(), TurnError> {
    match ask {
        Ask::Message(op) => match op {
            // 自分への送信は、規則が断る
            MessageOp::Send { from, to, .. } if from == to => Ok(()),
            MessageOp::Send { from, to, kind, .. } => {
                reach(conn, Rule::M1, *from, needed_to_send(*kind), *to)
            }
            MessageOp::Reply { id, by, .. } => own(conn, Rule::M2, *by, *id),
            MessageOp::Withdraw { id, by } => own(conn, Rule::M6, *by, *id),
            // 利用者と、ACZの操作
            MessageOp::Remove { .. }
            | MessageOp::Withhold { .. }
            | MessageOp::TaskProgress { .. } => Ok(()),
        },
        Ask::Op(
            to,
            Op::Stop {
                by: Stopper::Thread(me),
                ..
            },
        ) => reach(conn, Rule::T12, *me, Permit::Stop, *to),
        Ask::Op(..) | Ask::FollowUp(_) | Ask::Cycles => Ok(()),
    }
}

/// 起動しようとしている場所。自分と同じ所か、自分の所から作ったworktreeのほかは、ないのと同じ答えにする
fn start_place(
    conn: &Connection,
    mine: &Seat,
    own: &ProfileContent,
    to: &str,
) -> Result<StartPlace, ChangeError> {
    let mut acts = own.permissions.iter();
    if !acts.any(|(act, _)| act == Permit::Start) {
        return Err(ChangeError::NotPermitted);
    }
    if to == mine.workspace {
        return Ok(StartPlace::SameWorkspace);
    }
    let derived = "SELECT 1 FROM workspaces WHERE id = ?1 AND made_from = ?2";
    let derived = conn
        .prepare_cached(derived)?
        .exists([to, &mine.workspace])?;
    let place = derived.then_some(StartPlace::DerivedWorktree);
    place.ok_or(ChangeError::NotThere("作業場所"))
}

/// 起動する側に収まるProfileか（ACZ-16）
fn may_start(
    conn: &Connection,
    place: StartPlace,
    own: &ProfileContent,
    role: &ProfileContent,
) -> Result<(), ChangeError> {
    let shared = pass_names(conn)?;
    let whole = |of: &ProfileContent| {
        let env = shared.iter().chain(&of.run.env).map(String::as_str);
        Reach::new(of.permissions.clone(), env, of.run.web_search)
    };
    let can = whole(own).check_start(place, &whole(role));
    can.map_err(|why| match why {
        Denied::NotAllowed(_) => ChangeError::NotPermitted,
        Denied::Exceeds(..) | Denied::Wider => ChangeError::Wider,
    })
}

/// 起動する側と、起動してよいと分かった場所
pub(super) struct Starting {
    own: ProfileContent,
    place: StartPlace,
}

impl Starting {
    /// このProfileで起動してよいか
    pub(super) fn may(&self, conn: &Connection, role: &ProfileContent) -> Result<(), ChangeError> {
        may_start(conn, self.place, &self.own, role)
    }
}

/// 作業場所とProfileの有無を答える前に、起動してよい場所かを決める
pub(super) fn starting(
    conn: &Connection,
    me: ThreadId,
    workspace: &Ulid,
) -> Result<Starting, ChangeError> {
    let mine = caller(conn, &id(me.0), Rule::M1)?;
    let own = content(conn, &mine)?;
    let place = start_place(conn, &mine, &own, &workspace.to_string())?;
    Ok(Starting { own, place })
}

impl Writer {
    /// 会話が、別の会話を起動し、最初の依頼を送る。起動の権限だけで足りる。会話、依頼、操作IDを、一度に保存する。
    /// `request` は、依頼の本文。`profile` は、起動するProfileの名前で、`new.profile` は見ない。
    ///
    /// プロバイダは、渡されたもの、Profileの値、起動する側と同じもの、の順に決める。新しい担当は、起動する側の担当が
    /// 登録する。答えが分かるまで、最初の依頼は待つ
    #[allow(clippy::too_many_arguments)]
    pub fn start_thread(
        &mut self,
        operation: &Operation<'_>,
        me: ThreadId,
        new: &NewThread,
        profile: &str,
        choosing: &Choosing,
        confirm: bool,
        request: &str,
    ) -> Result<Once, ChangeError> {
        let mut answer = None;
        let applied = self.apply(operation, |tx| {
            let to = starting(tx.conn(), me, &new.workspace)?;
            let check = |conn: &Connection, role: &ProfileContent| to.may(conn, role);
            let sql = "SELECT id, (SELECT provider FROM threads WHERE id = ?2) FROM profiles
                       WHERE name = ?1 AND archived_at IS NULL";
            let found = tx.conn().query_row(sql, params![profile, id(me.0)], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            });
            let found = found.optional()?.ok_or(ChangeError::NotThere("Profile"))?;
            let role = profiles::latest(tx.conn(), &found.0)?;
            let role = role.and_then(|role| role.content.run.provider);
            let new = &NewThread {
                profile: Some(Ulid::from_number(names::number(&found.0)?)),
                provider: new.provider.clone().or(role).or(found.1),
                ..new.clone()
            };
            let with = written(tx, Rule::M1, me, request, None)?;
            let (to, mut items) = make_thread(tx, new, Some(me), &AiValue::open(), check)?;
            let by = Chooser::Agent(me);
            actors::choose(tx, to, BindScene::AgentStarts, by, choosing)?;
            let mut fresh = Fresh::new(tx);
            let send = MessageOp::Send {
                id: fresh.message(),
                kind: MessageKind::Request { confirm },
                from: me,
                to,
            };
            fresh.done()?;
            // 起動の権限に含まれるので、依頼の権限は聞かない
            let sent = save_step(tx, Ask::Message(send), &with)?;
            if let Answer::Changed { items: sent, .. } = &sent {
                items.extend(sent.iter().cloned());
            }
            answer = Some(sent);
            Ok::<_, ChangeError>(items)
        })?;
        Ok(match (applied, answer) {
            (Applied::First(items), Some(Answer::Changed { then, .. })) => {
                Once::First(Answer::Changed { items, then })
            }
            (Applied::First(items) | Applied::Again(items), _) => Once::Again(items),
        })
    }
}

impl Reader {
    /// 会話の、今の担当
    pub fn thread_actor(&self, who: ThreadId) -> Result<Option<String>, TurnError> {
        actors::current(&self.conn, &id(who.0))
    }
}
