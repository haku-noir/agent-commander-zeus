//! 担当を続ける、替える（docs/DETAIL.md 7章）。前の会話の、終わっていないものを、新しい会話へ移す。
//!
//! 呼ぶ順：
//!
//! 1. [`Writer::rehearse_succession`]。同じ処理を、確定せずに行う。断るなら、前の会話を止める前に分かる。
//! 2. 前の会話を止め、CLIが終わり、会話の持ち主がいなくなるのを待つ（実行係）。
//! 3. 持ち主がいないことを確かめたのと同じ鍵の中で、[`Writer::succeed`]。全部を一つの保存で移す。
//!
//! 3まで進まずに落ちたら、前の会話が止まっているだけで、何も移っていない。同じ操作IDで、初めから行える。

use acz_rules::{
    BindScene, Chooser, MessageKind, MessageOp, Permit, Refusal, Rule, ThreadId, TurnNo,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::actors::{self, ActorRefusal, ActorWish, Choosing};
use super::agents::{self, started};
use super::names::{id, number};
use super::places::{ChangeError, NewThread, item, make_thread};
use super::profiles::ProfileContent;
use super::read::rows;
use super::{Answer, Ask, Fresh, Standing, TurnError, handover, notes, profiles, save_step, with};
use crate::ai::AiValue;
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Item, Operation, StoreError, Ulid, reapply};

/// 新しい会話へ移す、まだ送っていない入力。利用者の入力、「再開」、pushの結果は残す。問いへの答えは、尋ねた担当の
/// 今の会話へ届けるので、移す（ACZ-48）
const MOVED: &str =
    "(i.kind NOT IN ('user', 'resume', 'push') OR (i.kind = 'user' AND i.approval_id IS NOT NULL))";

/// 続ける、替える
#[derive(Debug, Clone)]
pub struct Succeeding<'a> {
    pub from: ThreadId,
    /// 真なら、同じ担当で続ける。偽なら、担当を替える
    pub keep: bool,
    pub by: Chooser,
    /// 担当を替えるときの、選び方
    pub choosing: Choosing,
    pub title: Option<String>,
    /// 書かなければ、前の会話と同じ
    pub workspace: Option<Ulid>,
    pub profile: Option<Role<'a>>,
    /// 書かなければ、替えたProfileの値、前の会話と同じもの、の順
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 起動した会話からの、最初の依頼と、理解の確認が要るか
    pub request: Option<(&'a str, bool)>,
}

/// Profileの指し方
#[derive(Debug, Clone, Copy)]
pub enum Role<'a> {
    Id(Ulid),
    /// 使っているものの名前
    Name(&'a str),
}

/// 移さないもの、先に知らせるもの
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftBehind {
    /// 前の会話に残る、まだ送っていない利用者の入力の数
    pub inputs: u64,
    /// 記録先のない、決まったことの数
    pub unrecorded: usize,
}

/// 下読みの結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rehearsal {
    /// 前に済ませた操作の送り直し
    Again(Vec<Item>),
    Fine(LeftBehind),
}

/// 前の会話から引き継いだもの。新しい会話が、初めに読むまで
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inherited {
    pub from: Ulid,
    pub messages: Vec<HandedOver>,
    /// 前の会話が利用者に尋ねて、答えを待っている問いの数
    pub asks: u64,
    /// 前の会話を止めたので、取り下げた問いの数
    pub dropped: u64,
    /// 前の会話の最後の応答が、途中で終わっていれば、そのTurn
    pub cut: Option<TurnNo>,
    /// その応答が読んでいた、ほかから届いたもの。読んだだけで、使われていないかもしれない。もう一度は届かない
    pub reading: Vec<CutReading>,
}

/// 途中で終わった応答が、読んでいたもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutReading {
    /// `reply`、`notice`、`wmh`、`kbp`
    pub kind: String,
    /// 返信では、返した先の依頼か質問。連絡では、その番号。WMHとKBPでは、箇所を除いた参照
    pub about: String,
    /// 相手の会話
    pub other: Option<Ulid>,
}

/// 引き継いだ、終わっていない依頼か質問
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedOver {
    pub message: Ulid,
    /// `request` か `question`
    pub kind: String,
    /// 受けた側か。偽なら、送った側
    pub received: bool,
    /// この会話が、次に動く番か
    pub mine: bool,
    /// 相手の会話
    pub other: Ulid,
}

/// 続きをたどった、今の会話。続きがなければ、そのまま
pub(super) fn end_of(conn: &Connection, who: &str) -> Result<String, TurnError> {
    let sql = "WITH RECURSIVE line (id, next) AS (
                   SELECT id, continued_by FROM threads WHERE id = ?1
                   UNION SELECT t.id, t.continued_by FROM threads AS t JOIN line ON t.id = line.next)
               SELECT id FROM line WHERE next IS NULL";
    let mut read = conn.prepare_cached(sql)?;
    Ok(read.query_row([who], |row| row.get(0))?)
}

/// `?1` の会話と、それが続きをしている、前の会話のすべて
pub(super) const LINE: &str = "WITH RECURSIVE line (id) AS (
    SELECT ?1 UNION SELECT t.id FROM threads AS t JOIN line ON t.continued_by = line.id)";

/// 下読みを、確定させずに終える
enum Rehearse {
    Stop,
    Failed(ChangeError),
}

impl From<StoreError> for Rehearse {
    fn from(error: StoreError) -> Self {
        Self::Failed(error.into())
    }
}

impl Writer {
    /// 続けられるかを、何も変えずに確かめる。前の会話が止まっているかだけは、見ない
    pub fn rehearse_succession(
        &mut self,
        operation: &Operation<'_>,
        ask: &Succeeding<'_>,
    ) -> Result<Rehearsal, ChangeError> {
        let mut left = LeftBehind::default();
        let done = self.apply(operation, |tx| {
            left = self::left(tx.conn(), &id(ask.from.0))
                .map_err(|why| Rehearse::Failed(why.into()))?;
            succeed(tx, ask, false).map_err(Rehearse::Failed)?;
            Err(Rehearse::Stop)
        });
        match done {
            Ok(Applied::First(items) | Applied::Again(items)) => Ok(Rehearsal::Again(items)),
            Err(Rehearse::Stop) => Ok(Rehearsal::Fine(left)),
            Err(Rehearse::Failed(why)) => Err(why),
        }
    }

    /// 新しい会話を作り、担当と、終わっていないものを移す。前の会話が止まっていて、CLIもないときだけ
    pub fn succeed(
        &mut self,
        operation: &Operation<'_>,
        ask: &Succeeding<'_>,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| succeed(tx, ask, true))
    }
}

struct Before {
    workspace: Ulid,
    profile: Ulid,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

fn before(conn: &Connection, from: &str) -> Result<Before, TurnError> {
    let sql = "SELECT workspace_id, profile_id, provider, model, effort FROM threads WHERE id = ?1";
    let (workspace, profile, provider, model, effort): (String, String, _, _, _) =
        conn.query_row(sql, [from], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
    Ok(Before {
        workspace: Ulid::from_number(number(&workspace)?),
        profile: Ulid::from_number(number(&profile)?),
        provider,
        model,
        effort,
    })
}

fn exists(conn: &Connection, sql: &str, from: &str) -> Result<bool, TurnError> {
    Ok(conn.prepare_cached(sql)?.exists([from])?)
}

/// 前の会話が、もう何もしていないか。CLIが残っていれば、前の担当を名乗り続ける（ACZ-37）
fn at_rest(conn: &Connection, from: &str) -> Result<(), ChangeError> {
    let busy =
        "SELECT 1 FROM turns WHERE thread_id = ?1 AND (state = 'sent' OR prep_id IS NOT NULL)";
    let held = "SELECT 1 FROM thread_holds WHERE thread_id = ?1 AND reason = 'stopped'";
    if exists(conn, busy, from)? || !exists(conn, held, from)? {
        let say = "前の会話が、止めた後に、また動き出した。もう一度行う";
        return Err(ChangeError::Blocked(say));
    }
    let alive = "SELECT 1 FROM sessions WHERE thread_id = ?1 AND pid IS NOT NULL";
    if exists(conn, alive, from)? {
        let say =
            "前の会話のCLIが、終わったか確かめられない。サーバーを始め直してから、もう一度行う";
        return Err(ChangeError::Blocked(say));
    }
    Ok(())
}

/// 断るときは、何も保存しない。`really` が偽なら、前の会話が止まっているかは見ない
fn succeed(
    tx: &mut WriteTx<'_>,
    ask: &Succeeding<'_>,
    really: bool,
) -> Result<Vec<Item>, ChangeError> {
    let from = &id(ask.from.0);
    let conn = tx.conn();
    if let Chooser::Agent(me) = ask.by {
        if me == ask.from {
            let say = "自分の会話は、続けることも、担当を替えることもできない";
            return Err(ChangeError::Blocked(say));
        }
        agents::reach(conn, Rule::T12, me, Permit::Stop, ask.from)?;
        if !started(conn, &id(me.0), from)? {
            let why = Refusal::NotPermitted(Permit::Stop);
            return Err(TurnError::Refused(Rule::T12, why).into());
        }
    }
    match with::standing(conn, from)? {
        Standing::Open => {}
        Standing::Archived => return Err(ChangeError::Closed),
        Standing::Erased => return Err(ChangeError::NotThere("会話")),
    }
    // 送り直すと決めたときに、移した後の宛先と食い違う
    let unknown = "SELECT 1 FROM turns WHERE thread_id = ?1 AND state = 'unknown'
                   UNION ALL SELECT 1 FROM turn_inputs WHERE thread_id = ?1 AND steer_state = 'unknown'";
    if exists(conn, unknown, from)? {
        let say = "前の会話に、届いたか分からないものが残っている。先に、利用者が画面で決める";
        return Err(ChangeError::Blocked(say));
    }
    match really {
        true => at_rest(conn, from)?,
        // 下読みの間も、前の会話は次を準備していることがある。止めれば、準備もなくなる
        false => {
            let sql =
                "UPDATE turns SET prep_id = NULL WHERE thread_id = ?1 AND prep_id IS NOT NULL";
            conn.execute(sql, [from])?;
        }
    }
    let choosing = match ask.keep {
        false => ask.choosing.clone(),
        true => Choosing {
            connected: ask.choosing.connected,
            revived: ask.choosing.revived.clone(),
            wish: match actors::current(conn, from)? {
                Some(actor) => Some(ActorWish::Existing(actor)),
                None if ask.choosing.connected => return Err(ActorRefusal::NoActor.into()),
                None => return Err(ActorRefusal::NotConnected.into()),
            },
        },
    };
    let (who, mut items) = open(tx, ask)?;
    let scene = match ask.keep {
        true => BindScene::Continue { from: ask.from },
        false => BindScene::Replace { from: ask.from },
    };
    actors::choose(tx, who, scene, ask.by, &choosing)?;
    let sql = "UPDATE threads SET continued_by = ?2, rev = rev + 1 WHERE id = ?1 RETURNING rev";
    let rev = tx
        .conn()
        .query_row(sql, [from, &id(who.0)], |row| row.get(0))?;
    items.push(item("thread", from, Some(rev), false));
    hand_over(tx, from, &id(who.0))?;
    if let (Chooser::Agent(me), Some((request, confirm))) = (ask.by, ask.request) {
        items.extend(first_request(tx, me, who, request, confirm)?);
    }
    Ok(items)
}

/// 新しい会話の行を作る。前の会話の題は、中身なので写さない。写すと、まだ何も読んでいない会話の題として、送れない
/// 相手にも見える
fn open(tx: &mut WriteTx<'_>, ask: &Succeeding<'_>) -> Result<(ThreadId, Vec<Item>), ChangeError> {
    let before = before(tx.conn(), &id(ask.from.0))?;
    let role = match ask.profile {
        None => None,
        Some(Role::Id(role)) => Some(role),
        Some(Role::Name(name)) => {
            let sql = "SELECT id FROM profiles WHERE name = ?1 AND archived_at IS NULL";
            let mut read = tx.conn().prepare_cached(sql)?;
            let found: Option<String> = read.query_row([name], |row| row.get(0)).optional()?;
            let found = found.ok_or(ChangeError::NotThere("Profile"))?;
            Some(Ulid::from_number(number(&found)?))
        }
    };
    let role = role.filter(|role| *role != before.profile);
    let of_role = role.map(|role| profiles::latest(tx.conn(), &role.to_string()));
    let of_role = of_role.transpose()?.flatten();
    let of_role = of_role.and_then(|role| role.content.run.provider);
    let provider = ask.provider.clone().or(of_role);
    let provider = provider.or_else(|| before.provider.clone());
    // 前の会話だけのモデルと努力度は、役割もプロバイダも同じときだけ引き継ぐ
    let same = role.is_none() && provider == before.provider;
    let new = NewThread {
        title: ask.title.clone(),
        workspace: ask.workspace.unwrap_or(before.workspace),
        profile: Some(role.unwrap_or(before.profile)),
        provider,
        model: ask.model.clone().or(before.model.filter(|_| same)),
        effort: ask.effort.clone().or(before.effort.filter(|_| same)),
    };
    // 利用者が前の会話に付けた「送ってよい先」を写す（9章）
    let sql = "SELECT ai FROM threads WHERE id = ?1";
    let own: AiValue = tx
        .conn()
        .query_row(sql, [id(ask.from.0)], |row| row.get(0))?;
    match ask.by {
        Chooser::User => make_thread(tx, &new, None, &own, |_, _| Ok(())),
        Chooser::Agent(me) => {
            let to = agents::starting(tx.conn(), me, &new.workspace)?;
            let check = |conn: &Connection, role: &ProfileContent| to.may(conn, role);
            let made = make_thread(tx, &new, Some(me), &own, check);
            // 起動した側には、送れないものがあるとは言わない
            made.map_err(|why| match why {
                ChangeError::Denied => {
                    ChangeError::Blocked("そのプロバイダでは、この会話の続きを始められない")
                }
                why => why,
            })
        }
    }
}

fn first_request(
    tx: &mut WriteTx<'_>,
    me: ThreadId,
    to: ThreadId,
    request: &str,
    confirm: bool,
) -> Result<Vec<Item>, ChangeError> {
    let with = agents::written(tx, Rule::M1, me, request, None)?;
    let mut fresh = Fresh::new(tx);
    let send = MessageOp::Send {
        id: fresh.message(),
        kind: MessageKind::Request { confirm },
        from: me,
        to,
    };
    fresh.done()?;
    // 起動の権限に含まれるので、依頼の権限は聞かない
    Ok(match save_step(tx, Ask::Message(send), &with)? {
        Answer::Changed { items, .. } => items,
        Answer::Recorded(_) => vec![],
    })
}

/// 終わっていないものを、`from` から `to` へ移す。送った人の記録（`from_thread`）は変えない
fn hand_over(tx: &mut WriteTx<'_>, from: &str, to: &str) -> Result<(), ChangeError> {
    // 番を持つ側が替わったときだけ、催促の印を戻す
    tx.conn().execute(
        "UPDATE messages SET rev = rev + 1,
             reminded_at = iif(holder = ?1, NULL, reminded_at),
             silence_told_at = iif(holder = ?1, NULL, silence_told_at),
             halted_turn = iif(holder = ?1, NULL, halted_turn),
             to_thread = iif(to_thread = ?1, ?2, to_thread),
             reply_thread = iif(reply_thread = ?1, ?2, reply_thread)
         WHERE stage <> 'closed' AND ?1 IN (to_thread, reply_thread)",
        [from, to],
    )?;
    for sql in [
        "UPDATE awaited SET thread_id = ?2 WHERE thread_id = ?1 AND ended_at IS NULL",
        // 前の会話が止めた相手は、続きの会話からの依頼でも動き出せる
        "UPDATE thread_holds SET peer = ?2 WHERE peer = ?1 AND reason = 'stopped'",
    ] {
        tx.conn().execute(sql, [from, to])?;
    }
    move_inputs(tx, from, to)?;
    notes::inherit(tx, from, to)?;
    Ok(())
}

/// 待ちの入力を、送る順のまま、新しい会話の待ちのTurnへ移す。元は取り下げ、移した行が元を指す
fn move_inputs(tx: &mut WriteTx<'_>, from: &str, to: &str) -> Result<(), ChangeError> {
    let at = tx.now();
    // 送り直した入力で作ったTurnが先（4章）
    let sql = format!(
        "SELECT i.turn, i.id FROM turn_inputs AS i JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
         WHERE i.thread_id = ?1 AND t.state = 'waiting' AND i.withdrawn_at IS NULL AND {MOVED}
         ORDER BY NOT EXISTS (SELECT 1 FROM turn_inputs AS r
             WHERE (r.thread_id, r.turn) = (i.thread_id, i.turn) AND r.resent_from IS NOT NULL), i.turn, i.id"
    );
    let all: Vec<(i64, String)> = rows(tx.conn(), &sql, [from], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    let mut last = None;
    let mut number = 0;
    for (turn, input) in all {
        let conn = tx.conn();
        if last != Some(turn) {
            (last, number) = (Some(turn), number + 1);
            let sql = "INSERT INTO turns (thread_id, number, state, created_at) VALUES (?1, ?2, 'waiting', ?3)";
            conn.execute(sql, params![to, number, at])?;
        }
        let sql = "UPDATE turn_inputs SET withdrawn_at = ?2 WHERE id = ?1";
        conn.execute(sql, [&input, &at])?;
        let new = tx.new_id().map_err(StoreError::from)?.to_string();
        reapply::copy_input(tx.conn(), &new, to, number, &input)?;
    }
    tx.conn().execute(
        "UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = ?2
         WHERE thread_id = ?1 AND state = 'waiting' AND NOT EXISTS (SELECT 1 FROM turn_inputs AS i
             WHERE (i.thread_id, i.turn) = (turns.thread_id, turns.number) AND i.withdrawn_at IS NULL)",
        [from, &at],
    )?;
    Ok(())
}

fn left(conn: &Connection, from: &str) -> Result<LeftBehind, TurnError> {
    let sql = "SELECT count(*) FROM turn_inputs AS i JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
               WHERE i.thread_id = ?1 AND t.state = 'waiting' AND i.withdrawn_at IS NULL
               AND i.kind = 'user' AND i.approval_id IS NULL";
    let inputs: i64 = conn.query_row(sql, [from], |row| row.get(0))?;
    Ok(LeftBehind {
        inputs: inputs.unsigned_abs(),
        unrecorded: notes::unrecorded(conn, from)?,
    })
}

impl Reader {
    /// 続ける、替えるときに、前の会話に残るものと、先に知らせるもの
    pub fn left_behind(&self, from: ThreadId) -> Result<LeftBehind, TurnError> {
        left(&self.conn, &id(from.0))
    }

    /// 前の会話から引き継いだもの。続きの会話でないか、もう何かを読んでいれば `None`
    pub fn inherited(&self, who: ThreadId) -> Result<Option<Inherited>, TurnError> {
        let me = &id(who.0);
        let sql = "SELECT id FROM threads WHERE continued_by = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        let from: Option<String> = read.query_row([me], |row| row.get(0)).optional()?;
        let Some(from) = from else {
            return Ok(None);
        };
        if handover::was_read(&self.conn, me, None)? {
            return Ok(None);
        }
        let ulid = |text: &str| number(text).map(Ulid::from_number);
        let sql = "SELECT id, kind, to_thread = ?1, holder = ?1, iif(to_thread = ?1, reply_thread, to_thread)
                   FROM messages WHERE stage <> 'closed' AND ?1 IN (to_thread, reply_thread) ORDER BY id";
        type Row = (String, String, bool, bool, String);
        let all: Vec<Row> = rows(&self.conn, sql, [me], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
        let messages = all
            .into_iter()
            .map(|(message, kind, received, mine, other)| {
                Ok(HandedOver {
                    message: ulid(&message)?,
                    kind,
                    received,
                    mine,
                    other: ulid(&other)?,
                })
            });
        // 取り下げたのは、最後に送ったTurnの問い。止めるときに、一緒に終わった
        let sql = "SELECT count(*) FILTER (WHERE state = 'waiting'),
                       count(*) FILTER (WHERE state = 'withdrawn' AND turn = (
                           SELECT number FROM turns WHERE thread_id = ?1 AND answer_order IS NOT NULL
                           ORDER BY answer_order DESC LIMIT 1))
                   FROM approvals WHERE thread_id = ?1 AND kind = 'ask'";
        let (asks, dropped): (i64, i64) = self
            .conn
            .query_row(sql, [&from], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let sql = "SELECT number, state = 'interrupted' FROM turns
                   WHERE thread_id = ?1 AND answer_order IS NOT NULL ORDER BY answer_order DESC LIMIT 1";
        let last = self
            .conn
            .query_row(sql, [&from], |row| Ok((row.get(0)?, row.get(1)?)));
        let last: Option<(i64, bool)> = last.optional()?;
        let cut = last.filter(|(_, cut)| *cut).map(|(turn, _)| turn);
        let sql = "SELECT i.kind, ifnull(ifnull(m.reply_to, m.id), i.origin_ref), i.from_thread
                   FROM turn_inputs AS i LEFT JOIN messages AS m ON m.id = i.message_id
                   WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.withdrawn_at IS NULL
                   AND i.kind IN ('reply', 'notice', 'wmh', 'kbp') ORDER BY i.id";
        type Read = (String, String, Option<String>);
        let reading: Vec<Read> = rows(&self.conn, sql, params![from, cut], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let reading = reading.into_iter().map(|(kind, about, other)| {
            Ok(CutReading {
                kind,
                about: about.split('#').next().unwrap_or_default().into(),
                other: other.as_deref().map(ulid).transpose()?,
            })
        });
        Ok(Some(Inherited {
            from: ulid(&from)?,
            cut: cut.map(|turn| TurnNo(turn.cast_unsigned())),
            reading: reading.collect::<Result<_, TurnError>>()?,
            messages: messages.collect::<Result<_, TurnError>>()?,
            asks: asks.unsigned_abs(),
            dropped: dropped.unsigned_abs(),
        }))
    }
}
