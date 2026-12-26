//! 規則の性質の試験と同じ操作の列を、サーバーが使う口だけで、本物のDBに流す。途中で落とす、同じ操作IDで
//! 送り直す、を無作為に混ぜる。1回ごとに、次のことを確かめる。
//! - DBから読み直した状態が、規則の側で変更を当てた状態と同じ。次の操作は、読み直した状態から選ぶ
//! - 要る分だけを読んだときの答えが、全部を読んだときと同じ
//! - 落ちた操作は、全部残るか、何も残らないか。送り直しで二重にならない

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use acz_rules::*;
use rusqlite::params;
use serde_json::json;

use super::super::Place;
use super::{letter, talk};
use crate::stop::{Cut, cut_at};
use crate::turns::{Ask, Loaded, answers, load, unchecked};
use crate::{
    Answer, Content, Event, GivenItem, How, IdError, Once, Operation, Records, Source as Clock,
    TurnError, Ulid, With, Writer,
};

#[path = "../../../../rules/tests/common/mod.rs"]
mod common;
#[path = "../../../../rules/tests/common/world.rs"]
pub(super) mod world;

pub(super) use common::BoardStore;
use world::{Asked, Beside};

/// 種ごとに流す列の数。時間がかかるので、規則だけの試験（500本）より少なくする
const CASES: u32 = 5;

/// 種類ごとの、起きた回数
pub(super) type Kinds = Arc<Mutex<BTreeMap<String, u32>>>;

/// 試験の決めた時刻。乱数は使わないので、IDは一つずつ増える
#[derive(Clone, Default)]
struct Now(Arc<AtomicU64>);

impl Clock for Now {
    fn now_ms(&mut self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        Ok([0; 10])
    }
}

/// 口の返事のうち、比べるもの
#[derive(Debug, PartialEq)]
enum Outcome {
    Changed,
    Unchanged,
    /// 確定した直後に落ち、変えたかを返事から読めない。DBの状態で確かめる
    Untold,
}

pub(super) struct RealDb {
    /// 落とす間だけ空く
    pub(super) writer: Option<Writer>,
    pub(super) place: Place,
    now: Now,
    outcome: Option<Outcome>,
    /// 記録した `events`、渡したもの、終わりの知らせの数
    wrote: [i64; 3],
    dice: u64,
    kinds: Kinds,
}

/// 落とす所。最後の一つだけは、もう保存されている
const POINTS: &[&str] = &[
    "apply:begun",
    "apply:changed",
    "apply:recorded",
    "change:done",
    "commit:ceiling",
    "commit:marked",
    "apply:committed",
];

impl RealDb {
    pub(super) fn new(kinds: Kinds, seed: u64) -> Self {
        let mut made = Self {
            writer: None,
            place: talk(),
            now: Now::default(),
            outcome: None,
            wrote: [0; 3],
            dice: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            kinds,
        };
        made.open();
        made
    }

    /// 前の口を捨てて、開き直す。プロセスが落ちて、起動し直したのと同じ
    fn open(&mut self) {
        self.writer = None;
        let writer = Writer::open(&self.place.root, self.now.clone()).unwrap();
        // 電源が落ちたときのことは見ないので、ディスクを待たない
        writer
            .conn
            .execute_batch("PRAGMA synchronous = OFF")
            .unwrap();
        let foreign: bool = writer
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert!(foreign);
        self.writer = Some(writer);
    }

    pub(super) fn writer(&mut self) -> &mut Writer {
        self.writer.as_mut().unwrap()
    }

    fn roll(&mut self, sides: u64) -> u64 {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 7;
        self.dice ^= self.dice << 17;
        self.dice % sides
    }

    pub(super) fn saw(&self, what: &str) {
        *self.kinds.lock().unwrap().entry(what.into()).or_default() += 1;
    }

    /// 規則を通らない変化（担当の移動、利用者への問い）を、DBにも写す
    fn follow(&mut self, s: &BoardStore) {
        let conn = &self.writer().conn;
        let id = |n: u128| Ulid::from_number(n).to_string();
        for m in s.messages.iter().filter(|m| m.open().is_some()) {
            let sql = "UPDATE messages SET reply_thread = ?1 WHERE id = ?2 AND reply_thread <> ?1";
            conn.execute(sql, params![id(m.reply_to.0), id(m.id.0)])
                .unwrap();
        }
        for t in &s.threads {
            let sql = if s.asking.contains(&t.id) {
                "INSERT INTO awaited (id, thread_id, target_ref, asked_at)
                 SELECT printf('%026d', (SELECT count(*) FROM awaited)), ?1, 'wmh:question/1', 'x'
                 WHERE NOT EXISTS (SELECT 1 FROM awaited WHERE thread_id = ?1 AND ended_at IS NULL)"
            } else {
                "UPDATE awaited SET ended_at = 'x' WHERE thread_id = ?1 AND ended_at IS NULL"
            };
            conn.execute(sql, [id(t.id.0)]).unwrap();
        }
    }

    /// 結果を届けるpush。規則は、確認の中身を見ない
    fn push(&mut self, who: ThreadId, approval: ApprovalId) {
        let conn = &self.writer().conn;
        let id = |n: u128| Ulid::from_number(n).to_string();
        conn.execute_batch("INSERT INTO repositories (id) SELECT 'r' WHERE NOT EXISTS (SELECT 1 FROM repositories)")
            .unwrap();
        conn.execute(
            "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                 commits, created_at, decided_at)
             SELECT ?1, ?2, min(number), 'push', '{}', 'withdrawn', 'r', 'x', '[\"c\"]', 'x', 'x'
             FROM turns WHERE thread_id = ?2
             AND NOT EXISTS (SELECT 1 FROM approvals WHERE id = ?1) HAVING min(number) IS NOT NULL",
            params![id(approval.0), id(who.0)],
        )
        .unwrap();
    }

    /// 何が残ったかを、数で確かめる
    fn count(&mut self) {
        let sql = "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM given_items),
                   (SELECT count(*) FROM notifications WHERE kind = 'turn_ended')";
        let read = |r: &rusqlite::Row<'_>| Ok([r.get(0)?, r.get(1)?, r.get(2)?]);
        let found: [i64; 3] = self.writer().conn.query_row(sql, [], read).unwrap();
        assert_eq!(found, self.wrote, "記録、渡したもの、終わりの知らせの数");
    }

    /// ときどき途中で落とし、開き直して、もう一度行う。`again` は、同じ操作の送り直しか
    fn call<T>(
        &mut self,
        base: u128,
        mut call: impl FnMut(&mut Writer) -> Result<T, TurnError>,
    ) -> Result<T, TurnError> {
        let point = POINTS[usize::try_from(self.roll(7)).unwrap()];
        cut_at((self.roll(12) == 0).then_some(point));
        // 規則の側と同じIDが付くように、同じ所から数える
        let from = |w: &mut Writer| w.ids.start_after(Some(Ulid::from_number(base)));
        from(self.writer());
        let writer = self.writer();
        let first = catch_unwind(AssertUnwindSafe(|| call(writer)));
        cut_at(None);
        match first {
            Ok(done) => done,
            Err(why) if why.is::<Cut>() => {
                self.saw(point);
                self.open();
                if point != "apply:committed" {
                    self.count();
                }
                from(self.writer());
                call(self.writer())
            }
            Err(why) => resume_unwind(why),
        }
    }

    /// 操作IDを付けて行う。落ちた後の送り直しと、返事が届かなかったときの送り直しで、二重にならない
    fn once(
        &mut self,
        base: u128,
        mut call: impl FnMut(&mut Writer, &Operation<'_>) -> Result<Once, TurnError>,
    ) -> Result<Outcome, TurnError> {
        let input = json!({});
        let id = Ulid::from_number((1 << 127) | u128::from(self.roll(u64::MAX)));
        let operation = Operation {
            id,
            name: "op",
            caller: "x",
            input: &input,
        };
        let first = self.call(base, |w| call(w, &operation))?;
        let changed = match first {
            Once::First(Answer::Recorded(_)) => Outcome::Unchanged,
            Once::Again(items) if items.is_empty() => Outcome::Untold,
            Once::First(Answer::Changed { .. }) | Once::Again(_) => Outcome::Changed,
        };
        if self.roll(4) == 0 {
            self.saw("sent-again");
            let again = call(self.writer(), &operation)?;
            assert!(matches!(again, Once::Again(_)), "二度行った: {again:?}");
        }
        Ok(changed)
    }

    /// 規則の知らないもの。Turnがあれば、記録を一つ付ける
    fn with(&mut self, before: &BoardStore, who: ThreadId, op: Option<&Op>) -> With {
        let mut with = With::default();
        if let Some(Op::Arrive { input, .. } | Op::Steer { input, .. }) = op {
            with.input = Some(Content {
                body: Some("本文".into()),
                origin: (input.source != Source::User).then(|| "wmh:question/1".into()),
                ..Content::default()
            });
        }
        let thread = before.thread(who);
        let preparing = thread.thread().preparing().map(|(no, _)| no);
        let (turn, given) = match op {
            Some(Op::Commit { .. }) => (
                preparing,
                vec![GivenItem {
                    reference: Some("wmh:task/1".into()),
                    ..GivenItem::new(How::Given)
                }],
            ),
            _ => (thread.turns.last().map(|t| t.no), vec![]),
        };
        if let Some(turn) = turn {
            let events = vec![Event::Said {
                kind: "note".into(),
                text: None,
                data: None,
            }];
            let records = Records {
                events,
                given,
                ..Records::default()
            };
            with.records = Some((turn, records));
        }
        with
    }
}

fn outcome(answer: Answer) -> Outcome {
    match answer {
        Answer::Changed { .. } => Outcome::Changed,
        Answer::Recorded(_) => Outcome::Unchanged,
    }
}

impl Beside for RealDb {
    fn asked(&mut self, before: &BoardStore, asked: Asked<'_>, now: Time, ids: &mut u128) {
        assert_eq!(self.outcome, None);
        self.now.0.store(now.0.cast_unsigned(), Ordering::Relaxed);
        self.follow(before);
        if let Asked::Op(who, Op::Arrive { input, .. }) = asked
            && let Source::Acz(Own::Pushed(approval)) = input.source
        {
            self.push(who, approval);
        }
        // これまでのIDと、今の時刻から作るIDの、どちらよりも後から数える
        *ids = (*ids).max((now.0.cast_unsigned() as u128 + 1) << 80);
        let base = *ids;

        let ready = before
            .threads
            .iter()
            .filter_map(|t| match next_step(&t.thread(), now) {
                NextStep::Prepare(turn) => Some((t.id, turn)),
                NextStep::Wait(_) => None,
            });
        assert_eq!(
            self.writer().startable().unwrap().ready,
            ready.collect::<Vec<_>>()
        );
        let copy = || match asked {
            Asked::Op(who, op) => Some(Ask::Op(who, copy(op))),
            Asked::Message(op) => Some(Ask::Message(op)),
            _ => None,
        };
        if let (Some(needed), Some(whole)) = (copy(), copy()) {
            let (needed, whole) = answers(self.writer(), [needed, whole], now);
            assert_eq!(needed, whole, "読む範囲で答えが変わった: {:?}", copy());
        }

        let mut noted = [0; 3];
        let done = match asked {
            Asked::Op(who, op) => {
                let with = self.with(before, who, Some(op));
                if let Some((_, records)) = &with.records {
                    noted = [1, i64::try_from(records.given.len()).unwrap(), 0];
                }
                // 利用者の操作には、操作IDが付く
                let by_user = matches!(
                    op,
                    Op::Arrive { .. }
                        | Op::Withdraw { .. }
                        | Op::Resolve { .. }
                        | Op::Release { .. }
                        | Op::Stop { .. }
                );
                // 規則は、止める側が片付いているかを見ない。それを断るのは、権限の確かめ
                let gone = |who: &ThreadId| before.thread(*who).thread().gone();
                let refused = matches!(op, Op::Stop { by: Stopper::Thread(by), .. } if gone(by));
                if refused {
                    let told = self.writer().turn(who, |_| self::copy(op), &with);
                    assert!(matches!(
                        told,
                        Err(TurnError::Refused(Rule::T12, Refusal::ThreadGone))
                    ));
                    self.call(base, |w| unchecked(w, who, self::copy(op), &with))
                        .map(outcome)
                } else if by_user {
                    self.once(base, |w, operation| {
                        w.turn_once(operation, who, |_| self::copy(op), &with)
                    })
                } else {
                    self.call(base, |w| w.turn(who, |_| self::copy(op), &with))
                        .map(outcome)
                }
            }
            Asked::Message(op) => {
                let by = match op {
                    MessageOp::Send { from: by, .. }
                    | MessageOp::Reply { by, .. }
                    | MessageOp::Withdraw { by, .. } => Some(by),
                    MessageOp::Remove { thread } | MessageOp::Withhold { thread, .. } => {
                        Some(thread)
                    }
                    MessageOp::TaskProgress { .. } => None,
                };
                let mut with = by.map(|by| self.with(before, by, None)).unwrap_or_default();
                noted[0] = i64::from(with.records.is_some());
                if let MessageOp::Send { from: by, .. } | MessageOp::Reply { by, .. } = op {
                    // 書けるのは、応答中のThreadだけ
                    let turn = before.thread(by).thread().sent().unwrap().0;
                    with.letter = letter(turn.0, "本文").letter;
                }
                self.once(base, |w, operation| {
                    w.message_once(operation, |_| op, &with)
                })
            }
            Asked::Restart(kind) => {
                let sent = before
                    .threads
                    .iter()
                    .filter(|t| t.thread().sent().is_some());
                noted[2] = i64::try_from(sent.count()).unwrap();
                self.open();
                self.call(base, |w| w.restart(kind)).map(|broken| {
                    assert_eq!(broken, []);
                    Outcome::Changed
                })
            }
            Asked::Tend => self.call(base, Writer::tend).map(|changed| {
                if changed {
                    Outcome::Changed
                } else {
                    Outcome::Unchanged
                }
            }),
            Asked::FollowUp(_) | Asked::Cycles => unreachable!("まとめて行う"),
        };
        self.outcome = Some(match done {
            Ok(done) => {
                for (all, one) in self.wrote.iter_mut().zip(noted) {
                    *all += one;
                }
                done
            }
            Err(TurnError::Refused(..)) => Outcome::Unchanged,
            Err(error) => panic!("保存できない: {error}"),
        });
        self.count();
    }

    fn saved(&mut self, saves: &[BoardSave], after: &mut BoardStore, ids: &mut u128) {
        for save in saves {
            let name = format!("{save:?}");
            let name = match save {
                BoardSave::Thread(..) => name.split(", ").nth(1).unwrap(),
                _ => &name,
            };
            self.saw(name.split(|c: char| !c.is_alphanumeric()).next().unwrap());
        }
        let told = self.outcome.take().unwrap();
        assert_ne!(told, Outcome::Unchanged, "規則は変えた: {saves:?}");
        let found = load(self.writer());
        let wanted = Loaded {
            seats: (after.threads.iter())
                .map(|t| Seat {
                    thread: t.thread(),
                    asking: after.asking.contains(&t.id),
                })
                .collect(),
            messages: after.messages.clone(),
            counts: after.counts.clone(),
            told: after.told.clone(),
            stopped: BTreeMap::new(),
        };
        let stores = found.seats.iter().map(|seat| common::Store {
            id: seat.thread.id(),
            turns: seat.thread.turns().to_vec(),
            next: seat.thread.next_no().0,
            holds: seat.thread.holds().clone(),
            gone: seat.thread.gone(),
        });
        after.threads = stores.collect();
        after.messages = found.messages.clone();
        after.counts = found.counts.clone();
        after.told = found.told.clone();
        assert_eq!(
            in_order(found),
            in_order(wanted),
            "DBと規則の状態が違う\n{saves:?}"
        );
        *ids = (*ids).max(self.writer().ids.next().unwrap().number());
    }

    fn unchanged(&mut self, ids: &mut u128) {
        let told = self.outcome.take().unwrap();
        assert_ne!(told, Outcome::Changed, "規則は変えなかった");
        *ids = (*ids).max(self.writer().ids.next().unwrap().number());
    }

    fn spend(&mut self, permit: &WritePermit) -> Option<bool> {
        let permit = again(permit);
        Some(self.writer().spend(permit).unwrap().is_ok())
    }

    fn tends_all(&self) -> bool {
        true
    }
}

/// 順番に意味のないものを並べ直す。待ちのTurnの中の入力は、DBでは届いた順に読む
fn in_order(mut all: Loaded) -> Loaded {
    all.messages.sort_by_key(|m| m.id);
    all.counts.sort_unstable();
    all.told.sort_by_key(|c| c.0.clone());
    for seat in &mut all.seats {
        let old = &seat.thread;
        let turns = old.turns().iter().cloned().map(|mut turn| {
            let sorted = |inputs: &mut Inputs| {
                let mut all = inputs.as_slice().to_vec();
                all.sort_by_key(|i| i.id);
                *inputs = Inputs::from_vec(all).unwrap();
            };
            let body = |body: &mut Body| {
                body.inputs.sort_by_key(|i| i.id);
                body.steers.sort_by_key(|s| s.input.id);
            };
            match &mut turn.state {
                TurnState::Waiting { inputs, .. } | TurnState::Unknown { inputs } => sorted(inputs),
                // まとめたTurnの順は、番号との対なので、そのまま比べる
                TurnState::Sent(Sent::Unreceived {
                    inputs, carried, ..
                }) => {
                    if !*carried {
                        sorted(inputs);
                    }
                }
                TurnState::Sent(Sent::Received {
                    body: b, saving, ..
                }) => {
                    body(b);
                    saving.sort_by_key(|s| s.input.id);
                }
                TurnState::Completed(b) | TurnState::Interrupted { body: b, .. } => body(b),
                TurnState::Withdrawn => {}
            }
            turn
        });
        let turns = turns.collect();
        seat.thread = Thread::new(
            old.id(),
            turns,
            old.next_no(),
            old.holds().clone(),
            old.gone(),
        )
        .unwrap();
    }
    all
}

/// 答えを比べるための写し。製品では、書く権利が一つだけになるよう、写せない
fn copy(op: &Op) -> Op {
    match op {
        Op::Arrive { input, duplicate } => Op::Arrive {
            input: *input,
            duplicate: *duplicate,
        },
        Op::Prepare { prep } => Op::Prepare { prep: *prep },
        Op::AbandonPrep { prep, hold } => Op::AbandonPrep {
            prep: *prep,
            hold: *hold,
        },
        Op::Commit {
            prep,
            token,
            left_out,
        } => Op::Commit {
            prep: *prep,
            token: *token,
            left_out: left_out.clone(),
        },
        Op::Ack { token } => Op::Ack { token: *token },
        Op::Complete { tokens, unread } => Op::Complete {
            tokens: tokens.clone(),
            unread: unread.clone(),
        },
        Op::Interrupt { token, cause } => Op::Interrupt {
            token: *token,
            cause: *cause,
        },
        Op::Return(ReturnProof::Unwritten(permit)) => {
            Op::Return(ReturnProof::Unwritten(again(permit)))
        }
        Op::Return(ReturnProof::NotWritten(spent)) => {
            Op::Return(ReturnProof::NotWritten(spent_again(spent)))
        }
        Op::Return(ReturnProof::SilentExit(token)) => Op::Return(ReturnProof::SilentExit(*token)),
        Op::Restart(kind) => Op::Restart(*kind),
        Op::Resolve { target, resend } => Op::Resolve {
            target: *target,
            resend: *resend,
        },
        Op::Stop { by, unwritten } => Op::Stop {
            by: *by,
            unwritten: unwritten.as_ref().map(again),
        },
        Op::Hold(hold) => Op::Hold(*hold),
        Op::Release { hold, by } => Op::Release {
            hold: *hold,
            by: *by,
        },
        Op::MoveLimit { until } => Op::MoveLimit { until: *until },
        Op::Resume { switched } => Op::Resume {
            switched: *switched,
        },
        Op::Steer {
            input,
            token,
            supported,
        } => Op::Steer {
            input: *input,
            token: *token,
            supported: *supported,
        },
        Op::SteerResult { input, result } => Op::SteerResult {
            input: *input,
            result: match result {
                SteerResult::Rejected => SteerResult::Rejected,
                SteerResult::Unwritten(permit) => SteerResult::Unwritten(again(permit)),
                SteerResult::NotWritten(spent) => SteerResult::NotWritten(spent_again(spent)),
                SteerResult::NoAnswer => SteerResult::NoAnswer,
            },
        },
        Op::SelfStart { token, left_out } => Op::SelfStart {
            token: *token,
            left_out: left_out.clone(),
        },
        Op::Withdraw { input, by } => Op::Withdraw {
            input: *input,
            by: *by,
        },
        Op::Rewind { to, ties } => Op::Rewind {
            to: *to,
            ties: ties.clone(),
        },
    }
}

/// 同じ権利が出る場面を作り、規則に出させる
fn again(permit: &WritePermit) -> WritePermit {
    let (made, _) = permit_for(permit.thread(), permit.to(), permit.token());
    assert_eq!(made, *permit);
    made
}

/// 使い切った印も、同じ場面でもう一度使い切って作る。どのThreadのものかは、元の印の表示から読む
fn spent_again(spent: &Spent) -> Spent {
    let shown = format!("{spent:?}");
    let thread = shown.split("ThreadId(").nth(1).unwrap();
    let thread = ThreadId(thread.split(')').next().unwrap().parse().unwrap());
    let (permit, after) = permit_for(thread, spent.to(), spent.token());
    let made = permit.spend(&after).unwrap();
    assert_eq!(made, *spent);
    made
}

/// 権利と、それを保存した後のThread
fn permit_for(who: ThreadId, to: WriteTo, token: Token) -> (WritePermit, Thread) {
    let (WriteTo::Turn(no) | WriteTo::Steer(no, _)) = to;
    let prep = PrepId(1);
    let (state, sending, op) = match to {
        WriteTo::Turn(_) => (
            TurnState::Waiting {
                inputs: Inputs::one(Input::new(InputId(1), Source::User)),
                prep: Some(prep),
                returned: false,
            },
            None,
            Op::Commit {
                prep,
                token,
                left_out: TurnSet::default(),
            },
        ),
        WriteTo::Steer(_, input) => (
            TurnState::Sent(Sent::Received {
                body: Body::default(),
                tokens: Tokens::one(Token(1)),
                saving: vec![],
            }),
            Some(Sending {
                order: 1,
                context: None,
            }),
            Op::Steer {
                input: Input::new(input, Source::User),
                token,
                supported: true,
            },
        ),
    };
    let turn = Turn {
        no,
        state,
        sending,
        undone: false,
    };
    let next = TurnNo(no.0 + 1);
    let thread = Thread::new(who, vec![turn], next, Holds::default(), false).unwrap();
    let Decision::Change(change) = decide(&thread, op, Time(0), &mut || InputId(2)) else {
        panic!("権利が出ない")
    };
    let made = change.then.into_iter().find_map(|act| match act {
        Act::Write(permit) => Some(permit),
        _ => None,
    });
    let mut after = BoardStore::new(&[who]);
    after.threads[0].turns = thread.turns().to_vec();
    after.threads[0].next = next.0;
    let saves = change.save.into_iter().map(|s| BoardSave::Thread(who, s));
    after.save(&saves.collect::<Vec<_>>());
    (made.unwrap(), after.thread(who).thread())
}

/// ACZ-1〜8、ACZ-11、ACZ-56ほか。規則の性質の試験（`acz-rules` の `properties.rs`）と同じ列の、初めの方を流す
#[test]
fn the_database_follows_the_rules_in_any_order() {
    let kinds = Kinds::default();
    let runs: [(u8, &[&str]); 8] = [
        (1, &["arrive", "user-drop"]),
        (2, &["steer", "steer-lost", "steer-reject", "late-proof"]),
        (
            3,
            &[
                "return",
                "silent-exit",
                "withdraw",
                "crash",
                "write-any",
                "commit",
                "user-drop",
            ],
        ),
        (4, &["chat", "complete", "check", "ask-person", "withhold"]),
        (5, &["planned-stop", "interrupt", "crash"]),
        (6, &["self-start", "abandon", "hold", "time"]),
        (
            7,
            &[
                "write-fails",
                "unsure",
                "limit",
                "limit-over",
                "limit-moved",
            ],
        ),
        (8, &["rewind", "chat", "complete"]),
    ];
    std::thread::scope(|all| {
        for (seed, often) in runs {
            let kinds = &kinds;
            let case = AtomicU64::new(u64::from(seed) << 32);
            all.spawn(move || {
                world::explore(seed, often, CASES, || {
                    let case = case.fetch_add(1, Ordering::Relaxed);
                    Box::new(RealDb::new(kinds.clone(), case))
                })
            });
        }
    });
    // どの種類の保存も試した。まれなもの（DoubtCarried）は、決まった場面の試験で見る
    let kinds = kinds.lock().unwrap();
    let wanted = "AddHold AddSteer ClearPrep CloseUnsent Complete Count Gone Interrupt MarkReceived
        MarkResumed MarkSent MarkUnknown Message OpenTurn PutInput RemoveHold ReturnToWaiting SettleSteer
        StartPrep TakeSteer TellUser Undo WithdrawInput sent-again";
    for name in wanted.split_whitespace().chain(POINTS.iter().copied()) {
        assert!(kinds.contains_key(name), "{name} を試していない: {kinds:?}");
    }
}
