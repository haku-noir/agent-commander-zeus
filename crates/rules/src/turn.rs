//! Turn、止めている理由、Thread。

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use crate::change::{Opening, Save};
use crate::input::{Input, InputId, Inputs, ThreadId};
use crate::turnset::TurnSet;

/// 時刻（ミリ秒）。起点は呼ぶ側が決める。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub i64);

/// Turnの番号。Threadごとに1から始まり、使い回さない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TurnNo(pub u64);

/// 一回の準備を見分けるID。やり直す前の準備の結果を、後から使えないようにする。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrepId(pub u128);

/// 入力の番号。プロバイダに渡し、受領と完了の知らせを照らし合わせる。送るたびに新しくする。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Token(pub u128);

/// 一つ以上の入力の番号。二つ以上になるのは、読まれなかった差し込みをまとめたTurnの、受領の前だけ。
/// そのときは、入力と同じ数を、同じ順に並べる。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tokens(Vec<Token>);

impl Tokens {
    pub fn one(token: Token) -> Self {
        Self(alloc::vec![token])
    }

    pub fn from_vec(tokens: Vec<Token>) -> Option<Self> {
        (!tokens.is_empty()).then_some(Self(tokens))
    }

    pub fn as_slice(&self) -> &[Token] {
        &self.0
    }

    pub fn contains(&self, token: Token) -> bool {
        self.0.contains(&token)
    }
}

/// 結果の決まった差し込み。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steer {
    pub input: Input,
    /// 決まった後も残す。後から来た知らせと照らし合わせる。
    pub token: Token,
    pub fate: SteerFate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteerFate {
    /// 読まれた。または、利用者が「届いたものとする」とした。
    Read,
    /// 受け取ったか分からない。利用者が決める。
    Unknown,
    /// 不明だったものを、利用者が送り直すと決めた。新しい入力が、これを指す。
    Resent,
}

/// 結果を待っている「差し込み中」の入力。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saving {
    pub input: Input,
    pub token: Token,
    /// 差し込みをまとめたTurnの、まだ受領していない残り。もう届いているので、書く権利はない。
    /// 新しく差し込んだものなら偽。
    pub carried: bool,
}

/// 応答が始まったTurnの中身。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Body {
    /// プロバイダが自分から始めたTurn（T14）では空。
    pub inputs: Vec<Input>,
    pub steers: Vec<Steer>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    /// 受領の知らせがまだない。差し込みはできない。
    Unreceived {
        inputs: Inputs,
        tokens: Tokens,
        /// 何も出さずに終わって、一度待ちに戻した（T8）。
        returned: bool,
        /// 読まれなかった差し込みを引き継いだTurn（T6）。入力ごとに番号が違う。
        carried: bool,
    },
    Received {
        body: Body,
        tokens: Tokens,
        /// 結果を待っている差し込み。終わったTurnには残らない。
        saving: Vec<Saving>,
    },
}

impl Sent {
    pub fn tokens(&self) -> &Tokens {
        match self {
            Sent::Unreceived { tokens, .. } | Sent::Received { tokens, .. } => tokens,
        }
    }

    /// この番号の終わりの知らせが、このTurnのものか。差し込んだ入力の番号でもよい。
    /// 利用者が送り直しを決めた差し込みの番号は、もう数えない。
    pub fn answers_to(&self, token: Token) -> bool {
        self.tokens().contains(token)
            || match self {
                Sent::Unreceived { .. } => false,
                Sent::Received { body, saving, .. } => {
                    let mut steers = body.steers.iter();
                    saving.iter().any(|s| s.token == token)
                        || steers.any(|s| s.token == token && s.fate != SteerFate::Resent)
                }
            }
    }
}

/// 中断の理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Stopped(Stopper),
    /// 利用上限で終わった。
    ///
    /// `resumed` は、続きの「再開」の入力を作ったか、もう作らないと決まったか。
    UsageLimit {
        resumed: bool,
    },
    /// プロバイダの安全の仕組みに打ち切られた。動きは `Failed` と同じ。
    Safety,
    Failed,
    ProcessExit,
    /// 計画した停止で、終わるのを待たずに止めた。
    ///
    /// `resumed` は、「再開」の入力を作ったか。真なら、起動し直しても、もう作らない。
    PlannedStop {
        resumed: bool,
    },
    /// 二度続けて、何も出さずに終わった。
    SilentTwice,
    ServerCrash,
    /// 不明だったものを、利用者が決めた。
    Decided,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnState {
    Waiting {
        inputs: Inputs,
        /// 準備中なら、その準備のID。
        prep: Option<PrepId>,
        returned: bool,
    },
    Sent(Sent),
    /// 受領の済んだTurnだけがなれる。
    Completed(Body),
    Interrupted {
        body: Body,
        why: Why,
    },
    Unknown {
        inputs: Inputs,
    },
    /// 一度も送らないまま、入力をすべて取り下げた。DESIGNの状態では「中断」。
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub no: TurnNo,
    pub state: TurnState,
    /// 送るときに残した記録。待ちと、送らないまま終わったものは `None`。
    pub sending: Option<Sending>,
    /// 巻き戻しで取り消した。終わったTurnだけに付く。
    pub undone: bool,
}

/// 送信済みにするとき（T3、T6、T14）に残す記録。
///
/// 番号の順と、応答した順は違うことがある。待ちのTurnより後ろの番号が、先に応答を始めるため。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sending {
    /// 応答した順。1から始まる。待ちに戻すと消える。
    pub order: u64,
    /// その会話に入っている、前のTurn。取り消したものと、切替で抜いたものは入らない。
    /// 分からなければ `None`。先に応答したTurnがすべて入っていたとする。
    pub context: Option<TurnSet>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stopper {
    User,
    Thread(ThreadId),
}

/// 次のTurnを始めない理由。
///
/// 「不明の判断待ち」はここに置かない。不明のTurnがあることから分かるので、別に持つと食い違う。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hold {
    Stopped(Stopper),
    /// 解除の時刻が分からなければ `None`。
    UsageLimit {
        until: Option<Time>,
    },
    /// 送ってよいかの確認待ち。
    ConfirmSend,
    /// 必要な材料を取得できない。`retry_at` になったら、もう一度準備する。
    Materials {
        retry_at: Time,
        tries: u32,
    },
    /// 上限に収まらない。
    TooLarge,
    CannotStart,
    /// 往復の上限。
    RoundTrip {
        peer: ThreadId,
    },
    /// 作業場所が凍結された。
    Frozen,
    /// 起動後の確認待ち。続けて2回落ちた後と、控えから戻した後。
    Recovery,
    /// 担当の登録待ち。WMHでの登録の結果が分かるまで、最初のTurnを送らない。
    ActorPending,
}

impl Hold {
    /// `now` に、次のTurnを止めているか。
    pub fn blocks(self, now: Time) -> bool {
        match self {
            Hold::UsageLimit { until: Some(at) } | Hold::Materials { retry_at: at, .. } => now < at,
            _ => true,
        }
    }

    /// 新しい方で置き換える、同じ理由か。
    fn replaces(self, other: Hold) -> bool {
        self == other
            || matches!(
                (self, other),
                (Hold::UsageLimit { .. }, Hold::UsageLimit { .. })
                    | (Hold::Materials { .. }, Hold::Materials { .. })
            )
    }
}

/// 止めている理由の集まり。同じ理由は一つにまとめる。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Holds(Vec<Hold>);

impl Holds {
    pub fn as_slice(&self) -> &[Hold] {
        &self.0
    }

    pub fn contains(&self, hold: Hold) -> bool {
        self.0.contains(&hold)
    }

    pub fn add(&mut self, hold: Hold) {
        self.0.retain(|h| !hold.replaces(*h));
        self.0.push(hold);
    }

    pub fn remove(&mut self, hold: Hold) {
        self.0.retain(|h| *h != hold);
    }

    /// 材料を取得できなかったときの理由。30秒、60秒、その後は120秒ずつ空ける。
    pub fn materials_failed(&self, now: Time) -> Hold {
        let tries = self
            .0
            .iter()
            .find_map(|h| match h {
                Hold::Materials { tries, .. } => Some(*tries),
                _ => None,
            })
            .unwrap_or(0);
        let wait = match tries {
            0 => 30_000,
            1 => 60_000,
            _ => 120_000,
        };
        Hold::Materials {
            retry_at: Time(now.0.saturating_add(wait)),
            tries: tries.saturating_add(1),
        }
    }
}

impl FromIterator<Hold> for Holds {
    fn from_iter<I: IntoIterator<Item = Hold>>(iter: I) -> Self {
        let mut holds = Holds::default();
        iter.into_iter().for_each(|h| holds.add(h));
        holds
    }
}

/// 保存されていたThreadの、あってはならない形。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// 番号が小さい順でないか、重なっている。
    NumberOrder(TurnNo),
    /// 次の番号が、使った番号より大きくない。
    NextNumber(TurnNo),
    /// 送信済みが二つある（ACZ-4）。
    TwoSent(TurnNo, TurnNo),
    TwoPreparing(TurnNo, TurnNo),
    /// 送信済みがあるのに、準備中のTurnがある。
    PreparingWhileSent(TurnNo),
    /// 最初に送る待ちではないTurnが、準備中になっている。
    PreparingNotFirst(TurnNo),
    /// 番号は1から始まる。
    NumberZero,
    /// 同じ入力が、二つの場所にある（ACZ-3）。送り直した入力は、別のIDを持つ。
    DuplicateInput(InputId),
    /// 一つのTurnに、依頼が二件ある。
    TwoRequests(TurnNo),
    /// 入力の番号が二つ以上あるのに、入力と一つずつ対になっていない。
    TokenCount(TurnNo),
    /// 片付け済みなのに、待ちか送信済みのTurnがある。
    GoneButOpen(TurnNo),
    /// 送ったことのあるTurnに送ったときの記録がないか、送っていないTurnにある。
    SendingRecord(TurnNo),
    /// 応答した順が、ほかのTurnと同じ。
    SameOrder(TurnNo),
    /// 終わっていないTurnが、取り消し済みになっている。
    UndoneOpen(TurnNo),
}

/// 一つのThreadの、判断に要る部分。作るときに形を確かめるので、送信済みが二つあるものは渡せない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    id: ThreadId,
    turns: Vec<Turn>,
    next_no: TurnNo,
    holds: Holds,
    gone: bool,
}

impl Thread {
    /// `next_no` は、次に付ける番号。控えから戻した後は、使った番号の上限から決めた値を渡す。
    /// `gone` は、消したか保管したか。真なら、もう何も始めない。
    pub fn new(
        id: ThreadId,
        turns: Vec<Turn>,
        next_no: TurnNo,
        holds: Holds,
        gone: bool,
    ) -> Result<Self, Broken> {
        if next_no.0 == 0 || turns.first().is_some_and(|t| t.no.0 == 0) {
            return Err(Broken::NumberZero);
        }
        for pair in turns.windows(2) {
            if pair[0].no >= pair[1].no {
                return Err(Broken::NumberOrder(pair[1].no));
            }
        }
        if let Some(last) = turns.last()
            && last.no >= next_no
        {
            return Err(Broken::NextNumber(next_no));
        }
        let mut sent = turns
            .iter()
            .filter(|t| matches!(t.state, TurnState::Sent(_)));
        if let (Some(a), Some(b)) = (sent.next(), sent.next()) {
            return Err(Broken::TwoSent(a.no, b.no));
        }
        let mut preparing = turns
            .iter()
            .filter(|t| matches!(t.state, TurnState::Waiting { prep: Some(_), .. }));
        if let (Some(a), Some(b)) = (preparing.next(), preparing.next()) {
            return Err(Broken::TwoPreparing(a.no, b.no));
        }
        let thread = Self {
            id,
            turns,
            next_no,
            holds,
            gone,
        };
        if let Some((no, _)) = thread.preparing() {
            if thread.sent().is_some() {
                return Err(Broken::PreparingWhileSent(no));
            }
            if thread
                .waiting()
                .next()
                .is_some_and(|(first, _, _)| first != no)
            {
                return Err(Broken::PreparingNotFirst(no));
            }
        }
        thread.check_inputs()?;
        Ok(thread)
    }

    fn check_inputs(&self) -> Result<(), Broken> {
        let mut seen = BTreeSet::new();
        let mut orders = BTreeSet::new();
        for turn in &self.turns {
            let live = turn.live_inputs();
            let was_sent = !matches!(turn.state, TurnState::Waiting { .. } | TurnState::Withdrawn);
            if turn.sending.is_some() != was_sent {
                return Err(Broken::SendingRecord(turn.no));
            }
            let ended = matches!(
                turn.state,
                TurnState::Completed(_) | TurnState::Interrupted { .. }
            );
            if turn.undone && !ended {
                return Err(Broken::UndoneOpen(turn.no));
            }
            if let Some(sending) = &turn.sending
                && !orders.insert(sending.order)
            {
                return Err(Broken::SameOrder(turn.no));
            }
            if self.gone && matches!(turn.state, TurnState::Waiting { .. } | TurnState::Sent(_)) {
                return Err(Broken::GoneButOpen(turn.no));
            }
            if live.iter().filter(|i| i.source.is_request()).count() > 1 {
                return Err(Broken::TwoRequests(turn.no));
            }
            let (tokens, inputs) = match &turn.state {
                TurnState::Sent(Sent::Unreceived { inputs, tokens, .. }) => {
                    (tokens.0.len(), inputs.as_slice().len())
                }
                TurnState::Sent(Sent::Received { body, tokens, .. }) => {
                    (tokens.0.len(), body.inputs.len())
                }
                _ => (1, 0),
            };
            let received = matches!(turn.state, TurnState::Sent(Sent::Received { .. }));
            let carried = matches!(
                turn.state,
                TurnState::Sent(Sent::Unreceived { carried: true, .. })
            );
            if (tokens > 1 || carried) && (received || !carried || tokens != inputs) {
                return Err(Broken::TokenCount(turn.no));
            }
            let done = match &turn.state {
                TurnState::Completed(body) | TurnState::Interrupted { body, .. } => {
                    body.all().collect()
                }
                _ => Vec::new(),
            };
            for input in live.iter().chain(&done) {
                if !seen.insert(input.id) {
                    return Err(Broken::DuplicateInput(input.id));
                }
            }
        }
        Ok(())
    }

    /// 消したか、保管したか。
    pub fn gone(&self) -> bool {
        self.gone
    }

    pub(crate) fn set_gone(&mut self) {
        self.gone = true;
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    /// 次に送るTurnの、応答した順。
    pub(crate) fn next_order(&self) -> u64 {
        let orders = self.turns.iter().filter_map(|t| t.sending.as_ref());
        orders.map(|s| s.order).max().unwrap_or(0) + 1
    }

    /// 最後に送ったTurn。
    pub(crate) fn last_sent(&self) -> Option<&Turn> {
        let sent = self.turns.iter().filter(|t| t.sending.is_some());
        sent.max_by_key(|t| t.sending.as_ref().map(|s| s.order))
    }

    /// これから送るTurnの会話に入る、前のTurn。取り消したものと、`left_out` は入らない。
    pub(crate) fn context_without(&self, left_out: &TurnSet) -> TurnSet {
        let sent = self
            .turns
            .iter()
            .filter(|t| t.sending.is_some() && !t.undone);
        let all: TurnSet = sent.map(|t| t.no).collect();
        all.minus(left_out)
    }

    /// `turn` の会話を、そのまま続けるときの、前のTurn。
    pub(crate) fn context_after(&self, turn: &Turn) -> TurnSet {
        let own = [turn.no].into_iter().collect();
        let Some(sending) = &turn.sending else {
            return own;
        };
        let before = match &sending.context {
            Some(context) => context.clone(),
            None => {
                let sent = self.turns.iter().filter(|t| {
                    let order = t.sending.as_ref().map(|s| s.order);
                    order.is_some_and(|order| order < sending.order)
                });
                sent.map(|t| t.no).collect()
            }
        };
        let undone = self.turns.iter().filter(|t| t.undone).map(|t| t.no);
        before.and(&own).minus(&undone.collect())
    }

    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    pub fn next_no(&self) -> TurnNo {
        self.next_no
    }

    pub fn holds(&self) -> &Holds {
        &self.holds
    }

    pub fn turn(&self, no: TurnNo) -> Option<&Turn> {
        self.turns.iter().find(|t| t.no == no)
    }

    /// 送信済みのTurn。
    pub fn sent(&self) -> Option<(TurnNo, &Sent)> {
        self.turns.iter().find_map(|t| match &t.state {
            TurnState::Sent(sent) => Some((t.no, sent)),
            _ => None,
        })
    }

    /// 待ちのTurnを、送る順に。送り直したもの（T11）が先で、その中と残りは、番号の小さい順。
    ///
    /// 「次に送る」「最後に送る」は、どこでも、この並びで決める。
    pub fn waiting(&self) -> impl Iterator<Item = (TurnNo, &Inputs, Option<PrepId>)> {
        let of = |again: bool| {
            self.turns.iter().filter_map(move |t| match &t.state {
                TurnState::Waiting { inputs, prep, .. } if inputs.resent() == again => {
                    Some((t.no, inputs, *prep))
                }
                _ => None,
            })
        };
        of(true).chain(of(false))
    }

    /// 準備中のTurn。
    pub fn preparing(&self) -> Option<(TurnNo, PrepId)> {
        self.waiting()
            .find_map(|(no, _, prep)| prep.map(|p| (no, p)))
    }

    /// 同じ変更の中で続けて判断するために、保存することを手元の写しに当てはめる。
    pub(crate) fn note(&mut self, save: &Save) {
        match save {
            Save::OpenTurn { turn, opening, .. } => {
                let state = match opening.clone() {
                    Opening::Waiting(inputs) => TurnState::Waiting {
                        inputs,
                        prep: None,
                        returned: false,
                    },
                    Opening::Carried { inputs, tokens, .. } => TurnState::Sent(Sent::Unreceived {
                        inputs,
                        tokens,
                        returned: false,
                        carried: true,
                    }),
                    Opening::SelfStarted { token, .. } => TurnState::Sent(Sent::Received {
                        body: Body::default(),
                        tokens: Tokens::one(token),
                        saving: Vec::new(),
                    }),
                };
                self.next_no = TurnNo(turn.0 + 1);
                let sending = match opening {
                    Opening::Waiting(_) => None,
                    Opening::Carried { sending, .. } | Opening::SelfStarted { sending, .. } => {
                        Some(sending.clone())
                    }
                };
                self.turns.push(Turn {
                    no: *turn,
                    state,
                    sending,
                    undone: false,
                });
            }
            Save::AddHold(hold) => self.holds.add(*hold),
            Save::RemoveHold(hold) => self.holds.remove(*hold),
            Save::PutInput { turn, .. }
            | Save::WithdrawInput { turn, .. }
            | Save::CloseUnsent { turn, .. }
            | Save::StartPrep { turn, .. }
            | Save::ClearPrep { turn }
            | Save::MarkSent { turn, .. }
            | Save::MarkReceived { turn, .. }
            | Save::ReturnToWaiting { turn, .. }
            | Save::Complete { turn, .. }
            | Save::Interrupt { turn, .. }
            | Save::MarkResumed { turn }
            | Save::DoubtCarried { turn }
            | Save::Undo { turn }
            | Save::MarkUnknown { turn, .. }
            | Save::AddSteer { turn, .. }
            | Save::SettleSteer { turn, .. }
            | Save::TakeSteer { turn, .. } => {
                if let Some(turn) = self.turns.iter_mut().find(|t| t.no == *turn) {
                    match save {
                        Save::MarkSent { sending, .. } => turn.sending = Some(sending.clone()),
                        Save::ReturnToWaiting { .. } => turn.sending = None,
                        Save::Undo { .. } => turn.undone = true,
                        _ => {}
                    }
                    let old = core::mem::replace(&mut turn.state, TurnState::Withdrawn);
                    turn.state = old.after(save);
                }
            }
        }
    }

    /// 同じIDの入力が、どれかのTurnにあるか。
    pub(crate) fn has_input(&self, id: InputId) -> bool {
        self.turns.iter().any(|t| match &t.state {
            TurnState::Waiting { inputs, .. }
            | TurnState::Unknown { inputs }
            | TurnState::Sent(Sent::Unreceived { inputs, .. }) => inputs.get(id).is_some(),
            TurnState::Sent(Sent::Received { body, saving, .. }) => {
                body.has(id) || saving.iter().any(|s| s.input.id == id)
            }
            TurnState::Completed(body) | TurnState::Interrupted { body, .. } => body.has(id),
            TurnState::Withdrawn => false,
        })
    }
}

impl TurnState {
    /// このTurnへの保存を当てはめた後の状態。合わない保存では変わらない。
    fn after(self, save: &Save) -> TurnState {
        use TurnState as S;
        match (self, save) {
            (
                S::Waiting {
                    mut inputs,
                    prep,
                    returned,
                },
                Save::PutInput { input, .. },
            ) => {
                inputs.push(*input);
                S::Waiting {
                    inputs,
                    prep,
                    returned,
                }
            }
            (
                S::Waiting {
                    inputs,
                    prep,
                    returned,
                },
                Save::WithdrawInput { input, .. },
            ) => match inputs.without(*input) {
                Some(inputs) => S::Waiting {
                    inputs,
                    prep,
                    returned,
                },
                None => S::Withdrawn,
            },
            (
                S::Waiting {
                    inputs, returned, ..
                },
                Save::StartPrep { prep, .. },
            ) => S::Waiting {
                inputs,
                prep: Some(*prep),
                returned,
            },
            (
                S::Waiting {
                    inputs, returned, ..
                },
                Save::ClearPrep { .. },
            ) => S::Waiting {
                inputs,
                prep: None,
                returned,
            },
            (
                S::Waiting {
                    inputs, returned, ..
                },
                Save::MarkSent { token, .. },
            ) => S::Sent(Sent::Unreceived {
                inputs,
                tokens: Tokens::one(*token),
                returned,
                carried: false,
            }),
            (S::Sent(Sent::Unreceived { inputs, tokens, .. }), Save::MarkReceived { rest, .. }) => {
                let later = |id| rest.iter().any(|s| s.input.id == id);
                let tokens = tokens.0.into_iter();
                let tokens = tokens.filter(|t| !rest.iter().any(|s| s.token == *t));
                let mut body = Body::of(inputs);
                body.inputs.retain(|i| !later(i.id));
                S::Sent(Sent::Received {
                    body,
                    tokens: Tokens(tokens.collect()),
                    saving: rest.clone(),
                })
            }
            (
                S::Sent(Sent::Unreceived {
                    inputs, returned, ..
                }),
                Save::ReturnToWaiting { silent, .. },
            ) => S::Waiting {
                inputs,
                prep: None,
                returned: returned || *silent,
            },
            (S::Sent(Sent::Unreceived { inputs, .. }), Save::MarkUnknown { .. }) => {
                S::Unknown { inputs }
            }
            (S::Sent(Sent::Unreceived { inputs, tokens, .. }), Save::DoubtCarried { .. }) => {
                let pairs = inputs.as_slice().iter().zip(tokens.as_slice());
                let steers = pairs.map(|(input, token)| Steer {
                    input: *input,
                    token: *token,
                    fate: SteerFate::Unknown,
                });
                let body = Body {
                    inputs: Vec::new(),
                    steers: steers.collect(),
                };
                S::Sent(Sent::Received {
                    body,
                    tokens,
                    saving: Vec::new(),
                })
            }
            (S::Sent(Sent::Received { body, .. }), Save::Complete { .. }) => S::Completed(body),
            (S::Sent(Sent::Received { body, .. }), Save::Interrupt { why, .. }) => {
                S::Interrupted { body, why: *why }
            }
            (
                S::Sent(Sent::Unreceived { inputs, .. }) | S::Unknown { inputs },
                Save::Interrupt { why, .. },
            ) => S::Interrupted {
                body: Body::of(inputs),
                why: *why,
            },
            (S::Interrupted { body, why }, Save::MarkResumed { .. }) => S::Interrupted {
                body,
                why: match why {
                    Why::PlannedStop { .. } => Why::PlannedStop { resumed: true },
                    Why::UsageLimit { .. } => Why::UsageLimit { resumed: true },
                    other => other,
                },
            },
            (
                S::Sent(Sent::Received {
                    body,
                    tokens,
                    mut saving,
                }),
                Save::AddSteer { input, token, .. },
            ) => {
                saving.push(Saving {
                    input: *input,
                    token: *token,
                    carried: false,
                });
                S::Sent(Sent::Received {
                    body,
                    tokens,
                    saving,
                })
            }
            (mut state, Save::SettleSteer { input, fate, .. }) => {
                if let Some((input, token)) = state.take(*input)
                    && let Some(body) = state.body_mut()
                {
                    let fate = *fate;
                    body.steers.push(Steer { input, token, fate });
                }
                state
            }
            (mut state, Save::TakeSteer { input, .. }) => {
                state.take(*input);
                state
            }
            (state, _) => state,
        }
    }

    fn body_mut(&mut self) -> Option<&mut Body> {
        match self {
            TurnState::Sent(Sent::Received { body, .. })
            | TurnState::Completed(body)
            | TurnState::Interrupted { body, .. } => Some(body),
            _ => None,
        }
    }

    /// 差し込みを外す。
    fn take(&mut self, id: InputId) -> Option<(Input, Token)> {
        if let TurnState::Sent(Sent::Received { saving, .. }) = self
            && let Some(at) = saving.iter().position(|s| s.input.id == id)
        {
            let s = saving.remove(at);
            return Some((s.input, s.token));
        }
        let steers = &mut self.body_mut()?.steers;
        let at = steers.iter().position(|s| s.input.id == id)?;
        let s = steers.remove(at);
        Some((s.input, s.token))
    }
}

impl Turn {
    /// 待ち、送信済み、不明のTurnにある入力。
    pub(crate) fn live_inputs(&self) -> Vec<Input> {
        match &self.state {
            TurnState::Waiting { inputs, .. }
            | TurnState::Unknown { inputs }
            | TurnState::Sent(Sent::Unreceived { inputs, .. }) => inputs.as_slice().to_vec(),
            TurnState::Sent(Sent::Received { body, saving, .. }) => {
                body.all().chain(saving.iter().map(|s| s.input)).collect()
            }
            _ => Vec::new(),
        }
    }
}

impl Body {
    fn of(inputs: Inputs) -> Self {
        Self {
            inputs: inputs.as_slice().to_vec(),
            steers: Vec::new(),
        }
    }

    fn all(&self) -> impl Iterator<Item = Input> {
        let steers = self.steers.iter().map(|s| s.input);
        self.inputs.iter().copied().chain(steers)
    }

    fn has(&self, id: InputId) -> bool {
        self.all().any(|i| i.id == id)
    }
}
