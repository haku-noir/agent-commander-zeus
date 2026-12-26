//! 保存の代役。`Save` の一覧だけを当てはめる。
//!
//! 規則が返した一覧に抜けがあれば、次の状態が合わなくなる。前提の合わない保存は、DBの制約のように落とす。
#![allow(dead_code)]

pub mod scene;

use acz_rules::*;

pub const A: ThreadId = ThreadId(1);
pub const B: ThreadId = ThreadId(2);

#[derive(Clone, Debug, PartialEq)]
pub struct Store {
    pub id: ThreadId,
    pub turns: Vec<Turn>,
    pub next: u64,
    pub holds: Holds,
    pub gone: bool,
}

impl Store {
    pub fn new(id: ThreadId) -> Self {
        Self {
            id,
            turns: vec![],
            next: 1,
            holds: Holds::default(),
            gone: false,
        }
    }

    /// DBから読み直すのと同じく、毎回、形を確かめて作る。
    pub fn thread(&self) -> Thread {
        Thread::new(
            self.id,
            self.turns.clone(),
            TurnNo(self.next),
            self.holds.clone(),
            self.gone,
        )
        .expect("保存された形が壊れている")
    }

    pub fn state(&self, no: u64) -> &TurnState {
        &self.turns.iter().find(|t| t.no.0 == no).unwrap().state
    }

    pub fn turn_mut(&mut self, no: TurnNo) -> &mut Turn {
        self.turns.iter_mut().find(|t| t.no == no).unwrap()
    }

    fn state_mut(&mut self, no: TurnNo) -> &mut TurnState {
        &mut self.turn_mut(no).state
    }

    pub fn save(&mut self, saves: &[Save]) {
        saves.iter().for_each(|s| self.save_one(s));
    }

    fn save_one(&mut self, save: &Save) {
        use TurnState as S;
        match save.clone() {
            Save::OpenTurn { turn, opening, .. } => {
                assert_eq!(turn.0, self.next, "ACZ-6 番号は続きから付ける");
                self.next += 1;
                let sending = match &opening {
                    Opening::Waiting(_) => None,
                    Opening::Carried { sending, .. } | Opening::SelfStarted { sending, .. } => {
                        Some(sending.clone())
                    }
                };
                let state = match opening {
                    Opening::Waiting(inputs) => S::Waiting {
                        inputs,
                        prep: None,
                        returned: false,
                    },
                    Opening::Carried { inputs, tokens, .. } => S::Sent(Sent::Unreceived {
                        inputs,
                        tokens,
                        returned: false,
                        carried: true,
                    }),
                    Opening::SelfStarted { token, .. } => S::Sent(Sent::Received {
                        body: Body {
                            inputs: vec![],
                            steers: vec![],
                        },
                        tokens: Tokens::one(token),
                        saving: vec![],
                    }),
                };
                self.turns.push(Turn {
                    no: turn,
                    state,
                    sending,
                    undone: false,
                });
            }
            Save::PutInput { turn, input } => match self.state_mut(turn) {
                S::Waiting { inputs, .. } => inputs.push(input),
                s => panic!("待ちでないTurnに入力を足した: {s:?}"),
            },
            Save::WithdrawInput { turn, input, .. } => {
                let state = self.state_mut(turn);
                let S::Waiting {
                    inputs,
                    prep,
                    returned,
                } = state
                else {
                    panic!("待ちでないTurnから取り下げた: {state:?}")
                };
                assert!(inputs.get(input).is_some());
                *state = match inputs.without(input) {
                    Some(inputs) => S::Waiting {
                        inputs,
                        prep: *prep,
                        returned: *returned,
                    },
                    None => S::Withdrawn,
                };
            }
            Save::CloseUnsent { turn, .. } => assert_eq!(*self.state_mut(turn), S::Withdrawn),
            Save::StartPrep { turn, prep: id } => match self.state_mut(turn) {
                S::Waiting { prep, .. } if prep.is_none() => *prep = Some(id),
                s => panic!("準備できないTurn: {s:?}"),
            },
            Save::ClearPrep { turn } => {
                if let S::Waiting { prep, .. } = self.state_mut(turn) {
                    *prep = None;
                }
            }
            Save::MarkSent {
                turn,
                token,
                sending,
                ..
            } => {
                self.turn_mut(turn).sending = Some(sending);
                let state = self.state_mut(turn);
                let S::Waiting {
                    inputs, returned, ..
                } = state
                else {
                    panic!("待ちでないTurnを送った: {state:?}")
                };
                *state = S::Sent(Sent::Unreceived {
                    inputs: inputs.clone(),
                    tokens: Tokens::one(token),
                    returned: *returned,
                    carried: false,
                });
            }
            Save::MarkReceived { turn, rest, .. } => {
                let state = self.state_mut(turn);
                let S::Sent(Sent::Unreceived { inputs, tokens, .. }) = state else {
                    panic!("受領できないTurn: {state:?}")
                };
                let mut inputs = inputs.as_slice().to_vec();
                let mut tokens = tokens.as_slice().to_vec();
                for s in &rest {
                    inputs.remove(inputs.iter().position(|i| *i == s.input).unwrap());
                    tokens.remove(tokens.iter().position(|t| *t == s.token).unwrap());
                }
                assert!(!inputs.is_empty(), "受領した入力がない");
                *state = S::Sent(Sent::Received {
                    body: Body {
                        inputs,
                        steers: vec![],
                    },
                    tokens: Tokens::from_vec(tokens).unwrap(),
                    saving: rest,
                });
            }
            Save::ReturnToWaiting { turn, silent } => {
                self.turn_mut(turn).sending = None;
                let state = self.state_mut(turn);
                let S::Sent(Sent::Unreceived {
                    inputs, returned, ..
                }) = state
                else {
                    panic!("待ちに戻せないTurn: {state:?}")
                };
                *state = S::Waiting {
                    inputs: inputs.clone(),
                    prep: None,
                    returned: *returned || silent,
                };
            }
            Save::Complete { turn, .. } => {
                let state = self.state_mut(turn);
                let S::Sent(Sent::Received { body, saving, .. }) = state else {
                    panic!("受領していないTurnを完了にした: {state:?}")
                };
                assert!(saving.is_empty(), "差し込みの結果を決めずに完了にした");
                *state = S::Completed(body.clone());
            }
            Save::Interrupt { turn, why, .. } => {
                let state = self.state_mut(turn);
                let body = match state {
                    S::Sent(Sent::Received { body, saving, .. }) => {
                        assert!(saving.is_empty(), "差し込みの結果を決めずに中断にした");
                        body.clone()
                    }
                    S::Sent(Sent::Unreceived { inputs, .. }) | S::Unknown { inputs } => Body {
                        inputs: inputs.as_slice().to_vec(),
                        steers: vec![],
                    },
                    s => panic!("中断にできないTurn: {s:?}"),
                };
                *state = S::Interrupted { body, why };
            }
            Save::DoubtCarried { turn } => {
                let state = self.state_mut(turn);
                let S::Sent(Sent::Unreceived {
                    inputs,
                    tokens,
                    carried: true,
                    ..
                }) = state
                else {
                    panic!("引き継いだTurnではない: {state:?}")
                };
                let pairs = inputs.as_slice().iter().zip(tokens.as_slice());
                let fate = SteerFate::Unknown;
                let steers = pairs.map(|(i, t)| Steer {
                    input: *i,
                    token: *t,
                    fate,
                });
                *state = S::Sent(Sent::Received {
                    body: Body {
                        inputs: vec![],
                        steers: steers.collect(),
                    },
                    tokens: tokens.clone(),
                    saving: vec![],
                });
            }
            Save::MarkResumed { turn } => match self.state_mut(turn) {
                S::Interrupted {
                    why: Why::PlannedStop { resumed } | Why::UsageLimit { resumed },
                    ..
                } if !*resumed => *resumed = true,
                s => panic!("続ける停止ではない: {s:?}"),
            },
            Save::MarkUnknown { turn, .. } => {
                let state = self.state_mut(turn);
                let S::Sent(Sent::Unreceived { inputs, .. }) = state else {
                    panic!("不明にできないTurn: {state:?}")
                };
                *state = S::Unknown {
                    inputs: inputs.clone(),
                };
            }
            Save::AddSteer { turn, input, token } => match self.state_mut(turn) {
                S::Sent(Sent::Received { saving, .. }) => saving.push(Saving {
                    input,
                    token,
                    carried: false,
                }),
                s => panic!("差し込めないTurn: {s:?}"),
            },
            Save::SettleSteer { turn, input, fate } => {
                let (input, token) = self.take_steer(turn, input);
                let steer = Steer { input, token, fate };
                self.body_mut(turn).steers.push(steer);
            }
            Save::TakeSteer { turn, input } => {
                self.take_steer(turn, input);
            }
            Save::Undo { turn } => {
                let turn = self.turn_mut(turn);
                assert!(
                    matches!(turn.state, S::Completed(_) | S::Interrupted { .. }) && !turn.undone,
                    "取り消せないTurnを取り消した: {turn:?}"
                );
                turn.undone = true;
            }
            Save::AddHold(hold) => self.holds.add(hold),
            Save::RemoveHold(hold) => {
                assert!(self.holds.contains(hold));
                self.holds.remove(hold);
            }
        }
    }

    fn body_mut(&mut self, no: TurnNo) -> &mut Body {
        match self.state_mut(no) {
            TurnState::Sent(Sent::Received { body, .. })
            | TurnState::Completed(body)
            | TurnState::Interrupted { body, .. } => body,
            s => panic!("差し込みのないTurn: {s:?}"),
        }
    }

    fn take_steer(&mut self, no: TurnNo, id: InputId) -> (Input, Token) {
        if let TurnState::Sent(Sent::Received { saving, .. }) = self.state_mut(no)
            && let Some(at) = saving.iter().position(|s| s.input.id == id)
        {
            let s = saving.remove(at);
            return (s.input, s.token);
        }
        let steers = &mut self.body_mut(no).steers;
        let at = steers.iter().position(|s| s.input.id == id).unwrap();
        let s = steers.remove(at);
        (s.input, s.token)
    }
}

/// 複数のThreadとメッセージの、保存の代役。
#[derive(Clone, Debug, Default)]
pub struct BoardStore {
    pub threads: Vec<Store>,
    pub messages: Vec<Message>,
    pub counts: Vec<(Pair, u32)>,
    pub told: Vec<Cycle>,
    pub notices: Vec<UserNotice>,
    pub asking: Vec<ThreadId>,
}

impl BoardStore {
    pub fn new(ids: &[ThreadId]) -> Self {
        Self {
            threads: ids.iter().map(|id| Store::new(*id)).collect(),
            ..Self::default()
        }
    }

    /// DBから読み直すのと同じく、毎回、形を確かめて作る。
    pub fn board(&self) -> Board {
        let seat = |s: &Store| Seat {
            thread: s.thread(),
            asking: self.asking.contains(&s.id),
        };
        Board::new(
            self.threads.iter().map(seat).collect(),
            self.messages.clone(),
            self.counts.clone(),
            self.told.clone(),
        )
        .expect("保存された形が壊れている")
    }

    pub fn thread(&self, who: ThreadId) -> &Store {
        self.threads.iter().find(|s| s.id == who).unwrap()
    }

    pub fn message(&self, id: u128) -> &Message {
        self.messages.iter().find(|m| m.id.0 == id).unwrap()
    }

    pub fn save(&mut self, saves: &[BoardSave]) {
        for save in saves {
            match save.clone() {
                BoardSave::Thread(who, save) => {
                    let mut threads = self.threads.iter_mut();
                    threads.find(|s| s.id == who).unwrap().save(&[save]);
                }
                BoardSave::Message(new) => {
                    match self.messages.iter_mut().find(|m| m.id == new.id) {
                        Some(m) => {
                            assert!(m.open().is_some(), "終わったメッセージを変えた");
                            assert_eq!(
                                (m.from, m.reply_to, m.to),
                                (new.from, new.reply_to, new.to)
                            );
                            *m = new;
                        }
                        None => self.messages.push(new),
                    }
                }
                BoardSave::Count(pair, count) => {
                    self.counts.retain(|(p, _)| *p != pair);
                    self.counts.push((pair, count));
                }
                BoardSave::Gone(who) => {
                    self.asking.retain(|a| *a != who);
                    let mut threads = self.threads.iter_mut();
                    threads.find(|s| s.id == who).unwrap().gone = true;
                }
                BoardSave::TellUser(notice) => {
                    if let UserNotice::Cycle(cycle) = &notice {
                        self.told.push(cycle.clone());
                    }
                    self.notices.push(notice);
                }
            }
        }
    }

    /// この変更で、新しく待ちに入る入力の、届け先と送り手。送り直しは含めない。保存する前に呼ぶ。
    pub fn delivered(&self, change: &BoardChange) -> Vec<(ThreadId, Source)> {
        let mut found = vec![];
        for save in &change.save {
            let (to, inputs) = match save {
                BoardSave::Thread(to, Save::PutInput { input, .. }) => (to, vec![*input]),
                BoardSave::Thread(
                    to,
                    Save::OpenTurn {
                        opening: Opening::Waiting(inputs),
                        ..
                    },
                ) => (to, inputs.as_slice().to_vec()),
                _ => continue,
            };
            let new = inputs.iter().filter(|i| i.resent_from.is_none());
            found.extend(new.map(|i| (*to, i.source)));
        }
        found
    }
}
