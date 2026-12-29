//! サーバーが使う口。どれも、書く権利を取ってから読み、一つの確定で保存する。
//!
//! - プロバイダの合図と実行係の操作は [`Writer::turn`]。
//! - 送り直され得る操作は [`Writer::turn_once`] と [`Writer::message_once`]。
//! - 応答の途中の出力のような、状態を変えない記録は [`Writer::record`]。
//!
//! 確定した後に行うこと（`Act`）は、この口の返事でだけ渡る。返事が誤りなら、何も行わない。

use acz_rules::{
    Act, Hold, Input, InputId, MessageId, MessageOp, NextStep, Op, PrepId, Refusal, Rule, Source,
    Spent, Thread, ThreadId, Time, Token, TurnNo, WritePermit, next_step,
};
use rusqlite::params;

use super::actors;
use super::agents::{self, LetterTask, written};
use super::names::{self, id};
use super::read::{self, Depth};
use super::reread;
use super::with::{self, NewSession, Records, SessionChange};
use super::{Ask, Mismatch, Removal, TurnError, Want, With, step, time};
use crate::db::{WriteTx, Writer};
use crate::marks::note_unsure;
use crate::talk::unsettled;
use crate::{Applied, Item, Operation, StoreError, Ulid, erased, reapply, redact};

#[derive(Debug)]
pub enum Answer {
    Changed {
        /// 変わったTurn、メッセージ、Thread。状態の名前は、製品間の約束に合わせる
        items: Vec<Item>,
        /// 保存が確定したので、これから行うこと
        then: Vec<(ThreadId, Act)>,
    },
    /// 状態は変わらない。渡した記録だけを保存した
    Recorded(Rule),
}

#[derive(Debug)]
pub enum Once {
    First(Answer),
    /// 前に受けた操作の送り直し。何も変えていない。行うことも、もうない
    Again(Vec<Item>),
}

/// 始めてよいもの
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Startable {
    pub ready: Vec<(ThreadId, TurnNo)>,
    /// 止めている理由の時刻が、次に来るとき。その時に、もう一度探す
    pub next_at: Option<Time>,
}

/// 操作に使う新しいIDと、今の時刻。保存と同じ元から取る
pub struct Fresh<'a, 'w> {
    tx: &'a mut WriteTx<'w>,
    failed: Option<TurnError>,
}

impl<'a, 'w> Fresh<'a, 'w> {
    pub(super) fn new(tx: &'a mut WriteTx<'w>) -> Self {
        Self { tx, failed: None }
    }

    /// 番号を作れなかったら、作ったものを使わずに断る
    pub(super) fn done(self) -> Result<(), TurnError> {
        self.failed.map_or(Ok(()), Err)
    }

    fn number(&mut self) -> u128 {
        match self.tx.new_id() {
            Ok(id) => id.number(),
            // 後でまとめて断るので、この値は使われない
            Err(error) => {
                self.failed = Some(StoreError::from(error).into());
                0
            }
        }
    }

    pub fn prep(&mut self) -> PrepId {
        PrepId(self.number())
    }

    pub fn token(&mut self) -> Token {
        Token(self.number())
    }

    pub fn input(&mut self, source: Source) -> Input {
        Input::new(InputId(self.number()), source)
    }

    pub fn message(&mut self) -> MessageId {
        MessageId(self.number())
    }

    pub fn now(&mut self) -> Time {
        time::read(&self.tx.now()).unwrap_or_else(|error| {
            self.failed = Some(error);
            Time(0)
        })
    }
}

pub(super) fn run(
    tx: &mut WriteTx<'_>,
    ask: impl FnOnce(&mut Fresh<'_, '_>) -> Ask,
    with: &With,
) -> Result<Answer, TurnError> {
    let mut fresh = Fresh::new(tx);
    let ask = ask(&mut fresh);
    fresh.done()?;
    // 準備が返ってから送信を確定するまでに印が付いたら、古い準備としてやり直す
    if let Ask::Op(who, Op::Commit { .. }) = &ask
        && reread::is_unconfirmed(tx.conn(), *who)?
    {
        return Err(TurnError::Refused(Rule::T3, Refusal::StalePrep));
    }
    step(tx, ask, with)
}

impl Writer {
    /// 一つのThreadへの操作（T1〜T15）。操作IDのない、プロバイダの合図と実行係の操作に使う
    pub fn turn(
        &mut self,
        who: ThreadId,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> Op,
        with: &With,
    ) -> Result<Answer, TurnError> {
        self.change(|tx| run(tx, |fresh| Ask::Op(who, op(fresh)), with))
    }

    /// 同じ操作IDでは、一度だけ行う。断ったら何も残さないので、同じ操作IDで送り直せる
    pub fn turn_once(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> Op,
        with: &With,
    ) -> Result<Once, TurnError> {
        self.once(operation, |fresh| Ask::Op(who, op(fresh)), with)
    }

    /// メッセージへの操作（M1、M2、M6、M8）。操作IDのないもの（Taskの進みなど）
    pub fn message(
        &mut self,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> MessageOp,
        with: &With,
    ) -> Result<Answer, TurnError> {
        self.change(|tx| run(tx, |fresh| Ask::Message(op(fresh)), with))
    }

    /// メッセージへの操作を、同じ操作IDでは一度だけ行う
    pub fn message_once(
        &mut self,
        operation: &Operation<'_>,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> MessageOp,
        with: &With,
    ) -> Result<Once, TurnError> {
        self.once(operation, |fresh| Ask::Message(op(fresh)), with)
    }

    /// 会話 `me` からの、メッセージへの操作。ほかの会話としての操作は断る。
    ///
    /// 渡すのは本文だけ。書いたTurnと、それまでに読んだ数は、同じ保存の中で、今応答しているTurnから決める。
    /// 口で先に読むと、保存までの間に変わり得る
    pub fn message_by(
        &mut self,
        operation: &Operation<'_>,
        me: ThreadId,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> MessageOp,
        body: &str,
    ) -> Result<Once, TurnError> {
        self.message_about(operation, me, op, body, None)
    }

    /// Taskを付けた、[`Writer::message_by`]。担当なしの会話は、Taskの依頼を受けられない（7章）
    pub fn message_about(
        &mut self,
        operation: &Operation<'_>,
        me: ThreadId,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> MessageOp,
        body: &str,
        task: Option<&LetterTask>,
    ) -> Result<Once, TurnError> {
        self.once_in(operation, |tx| {
            let mut fresh = Fresh::new(tx);
            let op = op(&mut fresh);
            fresh.done()?;
            if op.by() != Some(me) {
                return Err(TurnError::Refused(Rule::M1, Refusal::NotSender));
            }
            let with = match op {
                MessageOp::Send { to, .. } => {
                    let with = written(tx, Rule::M1, me, body, task)?;
                    if task.is_some() {
                        // ない会話と、権限のない相手には、担当のことを言わない
                        agents::check(tx.conn(), &Ask::Message(op))?;
                        let to = id(to.0);
                        let seated = actors::current(tx.conn(), &to)?.is_some();
                        if !seated && !actors::is_pending(tx.conn(), &to)? {
                            return Err(TurnError::Refused(Rule::M1, Refusal::NoActor));
                        }
                    }
                    with
                }
                MessageOp::Reply { .. } => written(tx, Rule::M2, me, body, task)?,
                _ => With::default(),
            };
            step(tx, Ask::Message(op), &with)
        })
    }

    fn once(
        &mut self,
        operation: &Operation<'_>,
        ask: impl FnOnce(&mut Fresh<'_, '_>) -> Ask,
        with: &With,
    ) -> Result<Once, TurnError> {
        self.once_in(operation, |tx| run(tx, ask, with))
    }

    pub(super) fn once_in(
        &mut self,
        operation: &Operation<'_>,
        work: impl FnOnce(&mut WriteTx<'_>) -> Result<Answer, TurnError>,
    ) -> Result<Once, TurnError> {
        let mut answer = None;
        let applied = self.apply(operation, |tx| -> Result<_, TurnError> {
            let made = work(tx)?;
            let items = match &made {
                Answer::Changed { items, .. } => items.clone(),
                Answer::Recorded(_) => vec![],
            };
            answer = Some(made);
            Ok(items)
        })?;
        Ok(match (applied, answer) {
            (Applied::First(_), Some(answer)) => Once::First(answer),
            (Applied::First(items) | Applied::Again(items), _) => Once::Again(items),
        })
    }

    /// 会話を消す。番号と日時だけを残し、`acz changes` に `lost` を出す（docs/DETAIL.md 11章「会話を消すとき」）。
    ///
    /// 終わっていない依頼と質問は、規則（M8）を通して終わりにし、相手に知らせる。保管した会話は、保管のときに
    /// 片付けてあるので、中身だけを消す。どちらも、同じ確定で保存する。
    /// 応答中なら断る。先に止める。ほかの製品へ送って、結果の分からない操作が残っているときも断る。
    /// `accept_unsettled` は、結果が分からないまま終わりにすることを、利用者が承知したか
    pub fn erase_talk(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        by: Option<&str>,
        accept_unsettled: bool,
    ) -> Result<Once, TurnError> {
        self.erase_talk_if(operation, who, by, accept_unsettled, |_| Ok(()))
    }

    /// 消すのと同じ確定の中で、先に `check` を行う。断れば、何も変えない
    pub(super) fn erase_talk_if<E: From<TurnError> + From<StoreError>>(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        by: Option<&str>,
        accept_unsettled: bool,
        check: impl FnOnce(&mut WriteTx<'_>) -> Result<(), E>,
    ) -> Result<Once, E> {
        let me = id(who.0);
        let mut answer = None;
        let root = self.results.root().clone();
        let mut erase = |tx: &mut WriteTx<'_>| -> Result<_, TurnError> {
            let sql = "SELECT 1 FROM threads WHERE id = ?1 AND archived_at IS NOT NULL AND deleted_at IS NULL";
            let archived = tx.conn().prepare(sql)?.exists([&me])?;
            let left = unsettled(tx.conn(), &me)?;
            if !left.is_empty() && !accept_unsettled {
                return Err(TurnError::Unsettled(left));
            }
            // 消すと、渡した先の値を、もう確かめられない
            tx.follow_all()?;
            let unsure = reread::is_unconfirmed(tx.conn(), who)?;
            // 片付けは、送っていない入力を外す。外した後では、それを待っていたTurnの値が分からない
            erased::settle(tx.conn(), &me)?;
            // 題は、口を開ける前に空ける。消した会話の印は、一つで足りる
            let sql = "UPDATE threads SET title = NULL, model = NULL, effort = NULL WHERE id = ?1";
            tx.conn().execute(sql, [&me])?;
            let made = if archived {
                let sql = "UPDATE threads SET rev = rev + 1 WHERE id = ?1";
                tx.conn().execute(sql, [&me])?;
                None
            } else {
                let with = With {
                    removal: Removal::Delete,
                    ..With::default()
                };
                Some(run(
                    tx,
                    |_| Ask::Message(MessageOp::Remove { thread: who }),
                    &with,
                )?)
            };
            let files = reapply::lone_attachments(tx.conn(), &me)?;
            let at = tx.now();
            let conn = tx.conn();
            conn.execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
            reapply::erase_talk(conn, &me, &at)?;
            if unsure {
                erased::doubt(conn, &me, &at)?;
                note_unsure(conn, &me)?;
            }
            conn.execute(
                "INSERT INTO changes (type, thread_id, actor, op_id, at) VALUES ('lost', ?1, ?2, ?3, ?4)",
                params![me, by, operation.id.to_string(), at],
            )?;
            conn.execute("DELETE FROM erase_gate", [])?;
            redact::mark_attachments(&root, &files)?;
            let (mut items, then) = made.map_or(Ok((vec![], vec![])), closed)?;
            items.retain(|item| item.reference != format!("acz:thread/{me}"));
            items.extend(self::items(tx, &[], &[], &[who])?);
            answer = Some(Answer::Changed {
                items: items.clone(),
                then,
            });
            Ok(items)
        };
        let applied = self.apply(operation, |tx| {
            check(tx)?;
            Ok::<_, E>(erase(tx)?)
        })?;
        Ok(match (applied, answer) {
            (Applied::First(_), Some(answer)) => {
                #[cfg(test)]
                crate::stop::at("talk:erased");
                redact::settle_attachments(&root, &self.conn)?;
                redact::try_to_empty_wal(&self.conn)?;
                Once::First(answer)
            }
            (Applied::First(items) | Applied::Again(items), _) => Once::Again(items),
        })
    }

    /// 催促、返信なしの知らせ、待ちの輪（M3、M4、M7）。実行係が、DBを見るたびに呼ぶ。変えたら真
    pub fn tend(&mut self) -> Result<bool, TurnError> {
        self.change(|tx| {
            let mut changed = false;
            let (_, stopped) = read::board(tx.conn(), &Want::default(), Depth::Needed)?;
            for who in read::holders(tx.conn())? {
                // 食い違って止めたThreadには、催促しない
                if stopped.contains_key(&who) {
                    continue;
                }
                let answer = step(tx, Ask::FollowUp(who), &With::default())?;
                changed |= matches!(answer, Answer::Changed { .. });
            }
            let answer = step(tx, Ask::Cycles, &With::default())?;
            Ok(changed | matches!(answer, Answer::Changed { .. }))
        })
    }

    /// 保存に使うのと同じ時計の、今の時刻
    pub fn now(&mut self) -> Result<Time, TurnError> {
        time::read(&self.ids.now())
    }

    /// 今、準備を始めてよいThreadを探す
    pub fn startable(&mut self) -> Result<Startable, TurnError> {
        let now = self.now()?;
        self.startable_at(now)
    }

    /// `now` に、準備を始めてよいThreadを探す（T2の条件）。食い違ったThreadは入らない。ほかの判断と合わせて使うなら、
    /// 同じ時刻を渡す
    pub fn startable_at(&mut self, now: Time) -> Result<Startable, TurnError> {
        let mut found = Startable::default();
        for who in read::waiting(&self.conn)? {
            let thread = match read::thread(&self.conn, who, &Want::default(), Depth::Needed) {
                Ok(Some(thread)) => thread,
                Ok(None) | Err(TurnError::Mismatch(_)) => continue,
                Err(error) => return Err(error),
            };
            if let NextStep::Prepare(turn) = next_step(&thread, now) {
                found.ready.push((who, turn));
            }
            let times = thread.holds().as_slice().iter().filter_map(|h| match h {
                Hold::UsageLimit { until } => *until,
                Hold::Materials { retry_at, .. } => Some(*retry_at),
                _ => None,
            });
            let next = times.filter(|at| *at > now);
            found.next_at = next.chain(found.next_at).min();
        }
        Ok(found)
    }

    /// プロバイダへ書く直前に、権利を使い切る（T4）。`Err` で返った権利は、まだ書いていない証拠になる
    pub fn spend(&mut self, permit: WritePermit) -> Result<Result<Spent, WritePermit>, TurnError> {
        Ok(match self.thread(permit.thread())? {
            Some(thread) => permit.spend(&thread),
            None => Err(permit),
        })
    }

    /// 判断に要る部分だけのThread。終わったTurnは、最後に送ったもののほかは入らない
    pub fn thread(&self, who: ThreadId) -> Result<Option<Thread>, TurnError> {
        read::thread(&self.conn, who, &Want::default(), Depth::Needed)
    }

    /// 今止めている理由のうち、画面に出した名前（[`HoldRow`](crate::HoldRow) の `reason` と `peer`）のもの
    pub fn hold_named(
        &self,
        who: ThreadId,
        reason: &str,
        peer: Option<&str>,
    ) -> Result<Option<Hold>, TurnError> {
        let thread = self.thread(who)?;
        for hold in thread.iter().flat_map(|thread| thread.holds().as_slice()) {
            let (name, with, ..) = names::hold(*hold)?;
            if name == reason && with.as_deref() == peer {
                return Ok(Some(*hold));
            }
        }
        Ok(None)
    }

    /// 規則を通さずに書く入力（圧縮の後の差し込み）の番号
    pub fn new_token(&mut self) -> Result<Token, TurnError> {
        self.change(|tx| Ok(Token(tx.new_id().map_err(StoreError::from)?.number())))
    }

    /// 秘密を消した回数。前に読んだ文章を、書いてよいかを決める
    pub fn erasures(&mut self) -> Result<i64, TurnError> {
        let sql = "SELECT count(*) FROM erasures";
        Ok(self.conn.query_row(sql, [], |row| row.get(0))?)
    }

    /// 記録だけを足す。状態を読まず、変えない。足した `events` のIDを返す
    pub fn record(
        &mut self,
        who: ThreadId,
        turn: TurnNo,
        records: &Records,
    ) -> Result<Vec<Ulid>, TurnError> {
        self.change(|tx| with::records(tx, who, turn, records))
    }

    pub fn start_session(&mut self, new: &NewSession) -> Result<Ulid, TurnError> {
        self.change(|tx| with::start_session(tx, new))
    }

    /// このプロバイダで続けられるSessionを、`why` で終わりにして、新しいSessionを始める
    pub fn start_instead(&mut self, new: &NewSession, why: &str) -> Result<Ulid, TurnError> {
        self.change(|tx| with::start_instead(tx, new, why))
    }

    /// Sessionだけを変える。Turnの変更と一度に保存するときは [`With::sessions`]
    pub fn change_session(
        &mut self,
        session: Ulid,
        change: &SessionChange,
    ) -> Result<(), TurnError> {
        self.change(|tx| with::change_session(tx, session, change))
    }
}

/// 変わったものと、確定した後に行うこと
type Closed = (Vec<Item>, Vec<(ThreadId, Act)>);

/// 片付けた答え。片付けていないのに、中身だけを消さない
fn closed(made: Answer) -> Result<Closed, TurnError> {
    match made {
        Answer::Changed { items, then } => Ok((items, then)),
        Answer::Recorded(rule) => {
            Err(Mismatch::Row(format!("会話を片付けるはずが、何も変わらない: {rule:?}")).into())
        }
    }
}

/// 変わったものを、参照と今の状態で示す
pub(super) fn items(
    tx: &WriteTx<'_>,
    messages: &[(String, bool)],
    turns: &[((ThreadId, TurnNo), bool)],
    threads: &[ThreadId],
) -> Result<Vec<Item>, TurnError> {
    let mut items = Vec::new();
    let conn = tx.conn();
    let mut add = |reference, (state, rev): (String, Option<i64>), created| {
        let rev = rev.map(i64::cast_unsigned);
        items.push(Item {
            reference,
            state: Some(state),
            version: None,
            rev,
            created,
        });
    };
    let sql = "SELECT iif(stage = 'open' AND accepted_at IS NOT NULL, 'accepted', stage), rev
               FROM messages WHERE id = ?1";
    for (me, created) in messages {
        let found = conn
            .prepare_cached(sql)?
            .query_row([me], |row| Ok((row.get(0)?, row.get(1)?)))?;
        add(format!("acz:message/{me}"), found, *created);
    }
    let sql = "SELECT state FROM turns WHERE thread_id = ?1 AND number = ?2";
    for ((who, turn), created) in turns {
        let me = id(who.0);
        let state = conn
            .prepare_cached(sql)?
            .query_row(params![me, turn.0.cast_signed()], |row| row.get(0))?;
        add(
            format!("acz:thread/{me}#turn={}", turn.0),
            (state, None),
            *created,
        );
    }
    let sql = "SELECT CASE WHEN deleted_at IS NOT NULL THEN 'lost' WHEN archived_at IS NOT NULL
                      THEN 'archived' ELSE 'active' END, rev FROM threads WHERE id = ?1";
    for who in threads {
        let me = id(who.0);
        let found = conn
            .prepare_cached(sql)?
            .query_row([&me], |row| Ok((row.get(0)?, row.get(1)?)))?;
        add(format!("acz:thread/{me}"), found, false);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_talk_that_was_not_closed_is_not_erased() {
        assert!(closed(Answer::Recorded(Rule::M8)).is_err());
        let (items, then) = (vec![], vec![]);
        assert!(closed(Answer::Changed { items, then }).is_ok());
    }
}
