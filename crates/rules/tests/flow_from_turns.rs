//! Turnの列を規則で実際に作り、そこから値を計算する試験（ACZ-24）。
//!
//! 期待する値は、プロバイダの会話に入っている中身を、代役が別に数えて求める。

mod common;

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::*;
use common::scene::*;
use common::{A, B};
use proptest::prelude::*;

const NAMES: [&str; 2] = ["claude", "codex"];

/// プロバイダごとに、今の会話に入っているTurn。替えると、抜いた分だけ違う会話になる。
#[derive(Default)]
struct Talk {
    now: usize,
    left_out: TurnSet,
    /// Turnごとの、会話に入っていた前のTurn。
    context: BTreeMap<TurnNo, BTreeSet<TurnNo>>,
    /// 応答した、取り消していないTurn。応答した順。
    live: Vec<TurnNo>,
    /// Turnごとの、読んだもの。
    items: BTreeMap<TurnNo, Vec<Item>>,
}

struct World {
    t: Test,
    talk: Talk,
}

fn denied(name: &str) -> Item {
    let v = Visibility::new(Access::Allow, [(name.into(), Access::Deny)]);
    Item::Source(Kept::default().reread(Reread::Value(v)).kept)
}

impl World {
    fn sent(&self) -> Option<TurnNo> {
        self.t.s.thread(A).thread().sent().map(|(no, _)| no)
    }

    /// 送信済みになったTurnの会話を、代役の側で数える。
    fn answered(&mut self) {
        let Some(no) = self.sent() else { return };
        if !self.talk.context.contains_key(&no) {
            let live = self.talk.live.iter().copied();
            let context = live.filter(|n| !self.talk.left_out.contains(*n));
            self.talk.context.insert(no, context.collect());
            self.talk.live.push(no);
            self.talk.items.insert(no, vec![]);
        }
    }

    fn flows(&self) -> Vec<ThreadFlow> {
        let turns = self.t.s.thread(A).turns.iter().filter_map(|turn| {
            let items = self.talk.items.get(&turn.no).cloned();
            TurnFlow::of(turn, items.unwrap_or_default())
        });
        let value = Visibility::open();
        let turns = turns.collect();
        vec![ThreadFlow {
            id: A,
            value,
            turns,
        }]
    }

    fn sendable(&self, no: TurnNo, to: &Provider) -> bool {
        let ok = |no: &TurnNo| {
            self.talk.items[no].iter().all(|i| match i {
                Item::Source(kept) => kept.usable().allows(to),
                Item::Written { .. } | Item::Carried { .. } => unreachable!(),
            })
        };
        // 会話に入っていたTurnの、そのまた会話に入っていたものまで含める
        let mut all = BTreeSet::from([no]);
        let mut next = vec![no];
        while let Some(at) = next.pop() {
            let before = self.talk.context[&at].iter().copied();
            next.extend(before.filter(|n| all.insert(*n)));
        }
        all.iter().all(ok)
    }

    fn step(&mut self, kind: u8, pick: u8) {
        let who = A;
        let received = matches!(
            self.t.s.thread(who).thread().sent(),
            Some((_, Sent::Received { .. }))
        );
        match kind {
            0 | 1 => _ = self.t.arrive(who, Source::User),
            2..=4 if self.sent().is_none() => {
                if self.t.waiting(who).is_empty() {
                    self.t.arrive(who, Source::User);
                }
                let id = self.t.ids()().0;
                let (prep, token) = (PrepId(id), Token(id));
                let left_out = self.talk.left_out.clone();
                self.t.op(who, Op::Prepare { prep });
                let commit = Op::Commit {
                    prep,
                    token,
                    left_out,
                };
                self.t.op(who, commit);
                if pick.is_multiple_of(7) {
                    // 何も出さずに終わり、待ちに戻る。応答したことにならない。二度目は中断になる
                    self.answered();
                    let exit = ReturnProof::SilentExit(token);
                    self.t.op(who, Op::Return(exit));
                    let no = *self.talk.live.last().unwrap();
                    let state = self.t.s.thread(who).state(no.0);
                    if matches!(state, TurnState::Waiting { .. }) {
                        self.talk.live.pop();
                        self.talk.context.remove(&no);
                        self.talk.items.remove(&no);
                    }
                    return;
                }
                self.t.op(who, Op::Ack { token });
            }
            5 if self.sent().is_none() => {
                let token = Token(self.t.ids()().0);
                let left_out = self.talk.left_out.clone();
                self.t.op(who, Op::SelfStart { token, left_out });
            }
            6 | 7 if received => {
                let id = self.t.ids()().0;
                let _ = self.t.steer(who, id, Source::User);
            }
            8 | 9 if received => {
                let no = self.sent().unwrap();
                let item = denied(NAMES[usize::from(pick % 2)]);
                self.talk.items.get_mut(&no).unwrap().push(item);
            }
            10..=13 if self.sent().is_some() => {
                let thread = self.t.s.thread(who).thread();
                let (_, sent) = thread.sent().unwrap();
                let saving = match sent {
                    Sent::Received { saving, .. } => saving.clone(),
                    Sent::Unreceived { .. } => vec![],
                };
                let mut tokens = vec![sent.tokens().as_slice()[0]];
                let read = |i: usize| pick >> (i % 8) & 1 == 1;
                let part = saving.iter().enumerate().filter(|(i, _)| read(*i));
                tokens.extend(part.map(|(_, s)| s.token));
                let rest = saving.iter().enumerate().filter(|(i, _)| !read(*i));
                let unread = rest.map(|(_, s)| s.input.id).collect();
                self.t.op(who, Op::Complete { tokens, unread });
            }
            // 巻き戻し。後に応答したものから順に取り消す
            14 if self.sent().is_none() && self.talk.live.len() > 1 => {
                let keep = 1 + usize::from(pick) % (self.talk.live.len() - 1);
                for no in self.talk.live.split_off(keep) {
                    let mut turns = self.t.s.threads[0].turns.iter_mut();
                    turns.find(|t| t.no == no).unwrap().undone = true;
                }
            }
            // プロバイダを替える。勧められた所までで続ける
            15 if self.sent().is_none() => {
                let to = (self.talk.now + 1) % 2;
                let values = compute(&self.flows(), &[]).unwrap();
                let none = TurnSet::default();
                let check = values.check_switch(A, &NAMES[to].into(), &none).unwrap();
                let sendable = |n: &TurnNo| self.sendable(*n, &NAMES[to].into());
                let first = self.talk.live.iter().position(|n| !sendable(n));
                assert_eq!(check.first_blocked(), first.map(|i| self.talk.live[i]));
                let rest = first.map_or(&[][..], |i| &self.talk.live[i..]);
                assert_eq!(*check.leave_out(), rest.iter().copied().collect());
                self.talk.left_out = check.leave_out().clone();
                self.talk.now = to;
            }
            _ => {}
        }
        self.answered();
    }

    fn check(&self) {
        let values = compute(&self.flows(), &[]).unwrap();
        for no in self.talk.context.keys() {
            for name in NAMES {
                let to = name.into();
                let got = values.turn(A, *no).unwrap().allows(&to);
                assert_eq!(got, self.sendable(*no, &to), "{no:?} {name}");
                let at = Written {
                    thread: A,
                    turn: *no,
                    reads: self.talk.items[no].len(),
                };
                let give = values.can_give(at, B, &to) == CanGive::Yes;
                assert_eq!(give, got, "別のThreadへの依頼");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1000,
        failure_persistence: None,
        max_shrink_iters: 1000,
        ..ProptestConfig::default()
    })]

    /// 差し込み、自分から始まる応答、巻き戻し、切替で、番号の順と応答した順が違っても、
    /// 会話に入っていた中身の制限が、必ず値に出る。会話に入っていないものでは止めない。
    #[test]
    fn acz_24_values_match_the_real_conversation(
        steps in prop::collection::vec((0..16u8, any::<u8>()), 1..70),
    ) {
        let mut w = World {
            t: Test::new(),
            talk: Talk::default(),
        };
        for (kind, pick) in steps {
            w.step(kind, pick);
            w.check();
        }
    }
}
