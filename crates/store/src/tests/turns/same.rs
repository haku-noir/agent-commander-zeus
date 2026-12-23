//! 規則の性質の試験と同じ操作の列を、本物のDBに保存しながら流す。1回ごとに、次の二つを確かめる。
//! - DBから読み直した状態が、規則の側で変更を当てた状態と同じ
//! - 要る分だけを読んだときの答えが、全部を読んだときと同じ

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use acz_rules::*;
use rusqlite::params;

use super::super::Place;
use super::{letter, talk};
use crate::Writer;
use crate::turns::{Ask, Content, Loaded, With, answers, keep, load};

#[path = "../../../../rules/tests/common/mod.rs"]
mod common;
#[path = "../../../../rules/tests/common/world.rs"]
mod world;

use common::BoardStore;
use world::{Asked, Beside};

/// 種ごとに流す列の数。時間がかかるので、規則だけの試験（500本）より少なくする
const CASES: u32 = 10;

/// 種類ごとの、保存した回数
type Kinds = Arc<Mutex<BTreeMap<String, u32>>>;

struct RealDb {
    writer: Writer,
    _place: Place,
    now: Time,
    ask: Option<MessageOp>,
    with: With,
    kinds: Kinds,
}

impl RealDb {
    fn new(kinds: Kinds) -> Self {
        let place = talk();
        let writer = place.open().unwrap();
        // 落ちたときのことは、ほかの試験で見る。ここでは、ディスクを待たない
        writer
            .conn
            .execute_batch("PRAGMA synchronous = OFF")
            .unwrap();
        let foreign: bool = writer
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert!(foreign);
        Self {
            writer,
            _place: place,
            now: Time(0),
            ask: None,
            with: With::default(),
            kinds,
        }
    }

    /// 規則を通らない変化（担当の移動、利用者への問い）を、DBにも写す
    fn follow(&mut self, s: &BoardStore) {
        let conn = &self.writer.conn;
        let id = |n: u128| crate::Ulid::from_number(n).to_string();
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
}

impl Beside for RealDb {
    fn asked(&mut self, before: &BoardStore, asked: Asked<'_>, now: Time) {
        self.follow(before);
        self.now = now;
        self.ask = None;
        self.with = With::default();
        let copy = || match asked {
            Asked::Op(who, op) => Ask::Op(who, copy(op)),
            Asked::Message(op) => Ask::Message(op),
            Asked::FollowUp(who) => Ask::FollowUp(who),
            Asked::Cycles => Ask::Cycles,
        };
        let (needed, whole) = answers(&self.writer, [copy(), copy()], now);
        assert_eq!(needed, whole, "読む範囲で答えが変わった: {:?}", copy());

        match asked {
            Asked::Op(_, Op::Arrive { input, .. } | Op::Steer { input, .. }) => {
                self.with.input = Some(Content {
                    body: Some("本文".into()),
                    origin: (input.source != Source::User).then(|| "wmh:question/1".into()),
                    ..Content::default()
                });
            }
            Asked::Message(op) => {
                self.ask = Some(op);
                if let MessageOp::Send { from: by, .. } | MessageOp::Reply { by, .. } = op {
                    // 書けるのは、応答中のThreadだけ
                    let (turn, _) = before
                        .board()
                        .seat(by)
                        .unwrap()
                        .thread
                        .sent()
                        .map(|(no, s)| (no, s.clone()))
                        .unwrap();
                    self.with = letter(turn.0, "本文");
                }
            }
            _ => {}
        }
    }

    fn saved(&mut self, saves: &[BoardSave], after: &BoardStore) {
        for save in saves {
            let name = format!("{save:?}");
            let name = match save {
                BoardSave::Thread(..) => name.split(", ").nth(1).unwrap(),
                _ => &name,
            };
            let name = name.split(|c: char| !c.is_alphanumeric()).next().unwrap();
            *self.kinds.lock().unwrap().entry(name.into()).or_default() += 1;
        }
        keep(&mut self.writer, saves, self.now, &self.with, self.ask)
            .unwrap_or_else(|error| panic!("保存できない: {error}\n{saves:?}"));
        let found = load(&self.writer);
        let wanted = Loaded {
            seats: after
                .threads
                .iter()
                .map(|t| Seat {
                    thread: t.thread(),
                    asking: after.asking.contains(&t.id),
                })
                .collect(),
            messages: after.messages.clone(),
            counts: after.counts.clone(),
            told: after.told.clone(),
        };
        assert_eq!(
            in_order(found),
            in_order(wanted),
            "DBと規則の状態が違う\n{saves:?}"
        );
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
    }
}

/// 同じ権利が出る場面を作り、規則に出させる
fn again(permit: &WritePermit) -> WritePermit {
    let token = permit.token();
    let (WriteTo::Turn(no) | WriteTo::Steer(no, _)) = permit.to();
    let prep = PrepId(1);
    let (state, sending, op) = match permit.to() {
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
    let thread = Thread::new(permit.thread(), vec![turn], next, Holds::default(), false).unwrap();
    let Decision::Change(change) = decide(&thread, op, Time(0), &mut || InputId(2)) else {
        panic!("権利が出ない")
    };
    let made = change.then.into_iter().find_map(|act| match act {
        Act::Write(permit) => Some(permit),
        _ => None,
    });
    let made = made.unwrap();
    assert_eq!(made, *permit);
    made
}

/// ACZ-3、ACZ-6ほか。規則の性質の試験（`acz-rules` の `properties.rs`）と同じ列の、初めの方を流す
#[test]
fn the_database_follows_the_rules_in_any_order() {
    let kinds = Kinds::default();
    let runs: [(u8, &[&str]); 6] = [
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
    ];
    std::thread::scope(|all| {
        for (seed, often) in runs {
            let kinds = &kinds;
            all.spawn(move || {
                world::explore(seed, often, CASES, || Box::new(RealDb::new(kinds.clone())))
            });
        }
    });
    // どの種類の保存も試した。まれなもの（DoubtCarried）は、決まった場面の試験で見る
    let kinds = kinds.lock().unwrap();
    let wanted = "AddHold AddSteer ClearPrep CloseUnsent Complete Count Gone Interrupt MarkReceived
        MarkResumed MarkSent MarkUnknown Message OpenTurn PutInput RemoveHold ReturnToWaiting SettleSteer
        StartPrep TakeSteer TellUser WithdrawInput";
    for name in wanted.split_whitespace() {
        assert!(kinds.contains_key(name), "{name} を試していない: {kinds:?}");
    }
}
