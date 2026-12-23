//! 依頼、質問、連絡と、それに関わるThreadの集まり。

use alloc::vec::Vec;

use crate::change::{Act, Save};
use crate::input::{Input, InputId, MessageId, ThreadId};
use crate::turn::Thread;

/// 進みのないやり取りの上限。これを超えた1通で、受け手を止める。
pub const ROUND_TRIP_LIMIT: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    /// `confirm` は、理解の確認がまだ済んでいないか（`--confirm`）。依頼した側が答えると偽になる。
    Request {
        confirm: bool,
    },
    Question,
    Notice,
}

/// 催促の進み。催促の前に「返信なし」を知らせた形は作れない。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nudge {
    #[default]
    None,
    /// 催促した（M3）。
    Reminded,
    /// 待つ側に、返信がないと知らせた（M4）。
    SilentTold,
}

/// 番ごとの印。番が替わると、すべて戻る。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub nudge: Nudge,
    /// 番を持つ側の直前に送ったTurnが途中で止まり、待つ側に知らせてある（M5）。Turnが完了すると外れる。
    pub halted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// 受け手の番。`accepted` なら作業中。
    Receiver {
        accepted: bool,
        marks: Marks,
    },
    /// 質問が返り、送り手の番。依頼だけがなる。
    Sender {
        accepted: bool,
        marks: Marks,
    },
    Done(Ending),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// 連絡。初めから終わり。
    Notice,
    Result,
    Answer,
    Declined,
    Withdrawn,
    /// 利用者が、届く前の入力を取り下げた。断りとして扱う。
    UserDropped,
    /// 利用者が、どちらかの会話を消したか保管した。
    ThreadGone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub kind: MessageKind,
    /// 書いた人。変わらない。
    pub from: ThreadId,
    /// 返信と知らせを受ける、送った側の今のThread。初めは `from` と同じで、担当が移ると移す。
    pub reply_to: ThreadId,
    /// 受けた側の今のThread。
    pub to: ThreadId,
    pub stage: Stage,
}

impl Message {
    /// 終わっていなければ、番を持つ側、待つ側、番の印。
    pub fn open(&self) -> Option<(ThreadId, ThreadId, Marks)> {
        match self.stage {
            Stage::Receiver { marks, .. } => Some((self.to, self.reply_to, marks)),
            Stage::Sender { marks, .. } => Some((self.reply_to, self.to, marks)),
            Stage::Done(_) => None,
        }
    }

    pub(crate) fn set_marks(&mut self, new: Marks) {
        if let Stage::Receiver { marks, .. } | Stage::Sender { marks, .. } = &mut self.stage {
            *marks = new;
        }
    }

    /// 種類と段階の、あり得る組か。
    fn possible(&self) -> bool {
        self.reply_to != self.to
            && match (self.kind, self.stage) {
                (MessageKind::Request { confirm }, Stage::Receiver { accepted, .. })
                | (MessageKind::Request { confirm }, Stage::Sender { accepted, .. }) => {
                    !(confirm && accepted)
                }
                (MessageKind::Request { .. }, Stage::Done(end)) => {
                    !matches!(end, Ending::Notice | Ending::Answer)
                }
                (MessageKind::Question, Stage::Receiver { accepted, .. }) => !accepted,
                (MessageKind::Question, Stage::Sender { .. }) => false,
                (MessageKind::Question, Stage::Done(end)) => {
                    !matches!(end, Ending::Notice | Ending::Result)
                }
                (MessageKind::Notice, stage) => stage == Stage::Done(Ending::Notice),
            }
    }
}

/// 二つのThreadの組。順番は区別しない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pair(ThreadId, ThreadId);

impl Pair {
    pub fn new(a: ThreadId, b: ThreadId) -> Self {
        Self(a.min(b), a.max(b))
    }

    pub fn has(self, who: ThreadId) -> bool {
        self.0 == who || self.1 == who
    }

    pub fn threads(self) -> (ThreadId, ThreadId) {
        (self.0, self.1)
    }
}

/// 互いに返事を待つ輪。輪を作るメッセージと、その番を持つ側で見分ける。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cycle(pub Vec<(MessageId, ThreadId)>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    pub thread: Thread,
    /// 利用者の答えを待っている（答えのないWMHの問い、許可待ち）。
    pub asking: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokenBoard {
    DuplicateThread(ThreadId),
    DuplicateMessage(MessageId),
    /// 終わっていないメッセージの、どちらかのThreadがないか、片付け済み。
    MissingEnd(MessageId),
    /// 種類と段階が合わない。
    Impossible(MessageId),
    /// 同じ入力が、二つのThreadで待っているか、送られている。
    DuplicateInput(InputId),
}

/// 判断に要るThreadとメッセージ。
///
/// 終わっていないメッセージをすべてと、そのどちらかに当たるThreadをすべて渡す。欠けると待ちの輪を見落とす。
#[derive(Clone, Debug)]
pub struct Board {
    pub(crate) seats: Vec<Seat>,
    pub(crate) messages: Vec<Message>,
    pub(crate) counts: Vec<(Pair, u32)>,
    pub(crate) told: Vec<Cycle>,
}

impl Board {
    /// `counts` は組ごとの、進みのないやり取りの数。`told` は、利用者に知らせた輪。
    pub fn new(
        seats: Vec<Seat>,
        messages: Vec<Message>,
        counts: Vec<(Pair, u32)>,
        told: Vec<Cycle>,
    ) -> Result<Self, BrokenBoard> {
        for (i, seat) in seats.iter().enumerate() {
            if seats[..i].iter().any(|s| s.thread.id() == seat.thread.id()) {
                return Err(BrokenBoard::DuplicateThread(seat.thread.id()));
            }
        }
        let mut live: Vec<InputId> = seats
            .iter()
            .flat_map(|s| s.thread.turns())
            .flat_map(|t| t.live_inputs())
            .map(|i| i.id)
            .collect();
        live.sort_unstable();
        if let Some(pair) = live.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(BrokenBoard::DuplicateInput(pair[0]));
        }
        for (i, m) in messages.iter().enumerate() {
            if messages[..i].iter().any(|other| other.id == m.id) {
                return Err(BrokenBoard::DuplicateMessage(m.id));
            }
            if !m.possible() {
                return Err(BrokenBoard::Impossible(m.id));
            }
            let here = |who| {
                seats
                    .iter()
                    .any(|s| s.thread.id() == who && !s.thread.gone())
            };
            if m.open().is_some() && !(here(m.reply_to) && here(m.to)) {
                return Err(BrokenBoard::MissingEnd(m.id));
            }
        }
        Ok(Self {
            seats,
            messages,
            counts,
            told,
        })
    }

    pub fn seat(&self, who: ThreadId) -> Option<&Seat> {
        self.seats.iter().find(|s| s.thread.id() == who)
    }

    pub fn message(&self, id: MessageId) -> Option<&Message> {
        self.messages.iter().find(|m| m.id == id)
    }

    /// 受け手の待ちに残っている、依頼か質問の入力。なければ、もう受け取っている。
    pub(crate) fn unread(&self, m: &Message) -> Option<Input> {
        let thread = &self.seat(m.to)?.thread;
        let mut inputs = thread.waiting().flat_map(|(_, i, _)| i.as_slice());
        inputs.find(|i| i.source.opens() == Some(m.id)).copied()
    }

    /// `who` が番を持ち、中身を受け取っているメッセージ。
    pub(crate) fn held_by(
        &self,
        who: ThreadId,
    ) -> impl Iterator<Item = (&Message, ThreadId, Marks)> {
        self.messages.iter().filter_map(move |m| {
            let (holder, waiter, marks) = m.open()?;
            let unread = matches!(m.stage, Stage::Receiver { .. }) && self.unread(m).is_some();
            (holder == who && !unread).then_some((m, waiter, marks))
        })
    }

    pub(crate) fn count(&self, pair: Pair) -> u32 {
        let mut counts = self.counts.iter();
        counts.find(|(p, _)| *p == pair).map_or(0, |(_, n)| *n)
    }
}

/// 複数のThreadにまたがる変更。`save` を一つのトランザクションで全部保存し、確定した後に `then` を行う。
#[derive(Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct BoardChange {
    pub save: Vec<BoardSave>,
    pub then: Vec<(ThreadId, Act)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardSave {
    Thread(ThreadId, Save),
    /// メッセージを、この内容にする。なければ作る。
    Message(Message),
    /// 進みのないやり取りの数。
    Count(Pair, u32),
    /// 会話を片付け済みにする。答えのない問いと許可待ちも、同時に取り下げる。
    Gone(ThreadId),
    TellUser(UserNotice),
}

/// 利用者への知らせ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserNotice {
    /// 往復が上限に達し、`stopped` を止めた。
    RoundTrip { from: ThreadId, stopped: ThreadId },
    /// 待ちの輪（M7）。同じ輪を二度知らせないよう、残しておく。
    Cycle(Cycle),
}
