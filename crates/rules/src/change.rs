//! 判断の答え。「何を保存し、何を行うか」の一覧で返す。

use alloc::vec::Vec;

use crate::input::{Input, InputId, Inputs, ThreadId};
use crate::next::Reason;
use crate::permission::Permit;
use crate::turn::{
    Hold, PrepId, Saving, Sending, Sent, SteerFate, Thread, Time, Token, Tokens, TurnNo, Why,
};

/// `docs/DETAIL.md` 4章と5章の操作の番号。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[rustfmt::skip]
pub enum Rule {
    T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12, T13, T14, T15, T16,
    M1, M2, M3, M4, M5, M6, M7, M8,
}

#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub enum Decision<C = Change> {
    Change(C),
    /// 状態を変えない。記録に残すか、前と同じ結果を返すだけにする。
    RecordOnly(Rule),
    Refuse(Rule, Refusal),
}

/// `save` を一つのトランザクションで全部保存し、確定した後に `then` を行う。
#[derive(Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Change {
    pub save: Vec<Save>,
    pub then: Vec<Act>,
}

/// 保存すること。並びの順に当てはめる。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Save {
    /// 新しい番号のTurnを作る。
    OpenTurn {
        turn: TurnNo,
        opening: Opening,
        at: Time,
    },
    /// 待ちのTurnに入力を足す。
    PutInput {
        turn: TurnNo,
        input: Input,
    },
    /// 取り下げた印を付ける。
    WithdrawInput {
        turn: TurnNo,
        input: InputId,
        at: Time,
    },
    /// 入力が残らないので、送らないまま中断にする。
    CloseUnsent {
        turn: TurnNo,
        at: Time,
    },
    StartPrep {
        turn: TurnNo,
        prep: PrepId,
    },
    ClearPrep {
        turn: TurnNo,
    },
    /// 送信済みにする。準備中は外れる。渡すものの一覧は、呼ぶ側が同じ保存に加える。
    MarkSent {
        turn: TurnNo,
        token: Token,
        sending: Sending,
        at: Time,
    },
    /// 受領した。`rest` は、差し込みをまとめたTurnで、まだ番号の来ていない入力。
    /// 番号とともにTurnの入力から外し、このTurnへの「差し込み中」にする。
    MarkReceived {
        turn: TurnNo,
        rest: Vec<Saving>,
        at: Time,
    },
    /// 送信済みから待ちに戻す。送ったときの記録も消す。`silent` なら、一度戻したことを残す。
    ReturnToWaiting {
        turn: TurnNo,
        silent: bool,
    },
    Complete {
        turn: TurnNo,
        at: Time,
    },
    Interrupt {
        turn: TurnNo,
        why: Why,
        at: Time,
    },
    /// 巻き戻しで取り消した印を付ける。終わったTurnだけ（T16）。
    Undo {
        turn: TurnNo,
    },
    /// 引き継いだ差し込みを一つも受領しないうちに中断する。入力を、どれも不明の差し込みにする。
    /// 番号は残す。すぐ後に `Interrupt` が続く。
    DoubtCarried {
        turn: TurnNo,
    },
    /// 計画した停止か利用上限の続きを始めたか、もう始めないと決まった。`Why` の `resumed` を真にする。
    MarkResumed {
        turn: TurnNo,
    },
    MarkUnknown {
        turn: TurnNo,
        at: Time,
    },
    /// 「差し込み中」で保存する。
    AddSteer {
        turn: TurnNo,
        input: Input,
        token: Token,
    },
    SettleSteer {
        turn: TurnNo,
        input: InputId,
        fate: SteerFate,
    },
    /// 差し込みをTurnから外す。同じ `save` の中で、必ず別のTurnに入る。
    TakeSteer {
        turn: TurnNo,
        input: InputId,
    },
    AddHold(Hold),
    RemoveHold(Hold),
}

/// 新しいTurnの始まり方。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opening {
    Waiting(Inputs),
    /// 読まれなかった差し込みで、プロバイダが続けて応答する。送信済みで始まる（T6）。
    Carried {
        inputs: Inputs,
        tokens: Tokens,
        sending: Sending,
    },
    /// プロバイダが自分から始めた。受領済みで始まる（T14）。
    SelfStarted {
        token: Token,
        sending: Sending,
    },
}

/// 保存が確定した後に行うこと。
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Prepare {
        turn: TurnNo,
        prep: PrepId,
    },
    /// 進めている準備を捨てる。
    DropPrep(PrepId),
    /// プロバイダへ書き込む（T4、T13）。
    Write(WritePermit),
    StopProvider {
        turn: TurnNo,
    },
}

/// プロバイダへ一度だけ書いてよい権利（T4）。
///
/// 送ると決めた判断（T3）と、差し込みの保存（T13）だけが作る。写せないので、二度は使えない。
/// 使わずに返すと、まだ書いていないことの証拠になる（T8）。サーバーが落ちると失われる。
/// 書くときは [`WritePermit::spend`] で使い切る。
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct WritePermit {
    pub(crate) thread: ThreadId,
    pub(crate) to: WriteTo,
    pub(crate) token: Token,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteTo {
    Turn(TurnNo),
    Steer(TurnNo, InputId),
}

impl WritePermit {
    pub fn thread(&self) -> ThreadId {
        self.thread
    }

    pub fn to(&self) -> WriteTo {
        self.to
    }

    pub fn token(&self) -> Token {
        self.token
    }

    /// 今も書いてよいか。止めた後、送り直した後、断られた後なら偽。
    /// 許可を出した後に「送ってよいかの確認待ち」か「停止した」が付いたときも、書いてはいけない。
    pub fn is_valid(&self, thread: &Thread) -> bool {
        let mut holds = thread.holds().as_slice().iter();
        let held = holds.any(|h| matches!(h, Hold::ConfirmSend | Hold::Stopped(_)));
        !held && self.is_current(thread)
    }

    /// まだ書いていない、今の送信か差し込みのものか。
    pub(crate) fn is_current(&self, thread: &Thread) -> bool {
        self.thread == thread.id()
            && match (self.to, thread.sent()) {
                (WriteTo::Turn(turn), Some((no, Sent::Unreceived { tokens, .. }))) => {
                    turn == no && tokens.contains(self.token)
                }
                (WriteTo::Steer(turn, input), Some((no, Sent::Received { saving, .. }))) => {
                    let mut saving = saving.iter();
                    turn == no && saving.any(|s| s.input.id == input && s.token == self.token)
                }
                _ => false,
            }
    }

    /// 書く直前に使い切り、使った印を受け取る。
    ///
    /// 使えなければ、書かずに権利を返す。まだ書いていない証拠なので、Turnなら
    /// [`ReturnProof::Unwritten`]、差し込みなら [`SteerResult::Unwritten`] で待ちに戻す。
    ///
    /// [`ReturnProof::Unwritten`]: crate::ReturnProof::Unwritten
    /// [`SteerResult::Unwritten`]: crate::SteerResult::Unwritten
    pub fn spend(self, thread: &Thread) -> Result<Spent, WritePermit> {
        if self.is_valid(thread) {
            Ok(Spent(self))
        } else {
            Err(self)
        }
    }
}

/// 使い切った書く権利。書こうとした印で、[`WritePermit::spend`] だけが作る。写せない。
///
/// **1バイトも書けなかったと分かったときだけ**、Turnなら [`ReturnProof::NotWritten`]、差し込みなら
/// [`SteerResult::NotWritten`] で待ちに戻す。書けたときと、書けたか分からないときは捨てる。
///
/// [`ReturnProof::NotWritten`]: crate::ReturnProof::NotWritten
/// [`SteerResult::NotWritten`]: crate::SteerResult::NotWritten
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Spent(pub(crate) WritePermit);

impl Spent {
    pub fn to(&self) -> WriteTo {
        self.0.to
    }

    pub fn token(&self) -> Token {
        self.0.token
    }
}

/// 断る理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// 同じIDの入力が、もうどれかのTurnにある（ACZ-3）。
    DuplicateInput,
    /// 次のTurnを始められない。
    CannotStart(Vec<Reason>),
    /// 準備をやり直した。この準備の結果は使えない。
    StalePrep,
    NoSuchTurn,
    NoSuchInput,
    NoSuchHold,
    /// 書き込む権利が、今の送信済みのTurnのものではない。
    WrongPermit,
    /// もう受領しているので、待ちに戻せない。
    AlreadyReceived,
    /// 差し込みの結果が、まだ決まっていない。
    SteerPending(InputId),
    /// 受領済みのTurnがない。
    NotAnswering,
    /// プロバイダが差し込みに対応していない。
    SteerUnsupported,
    /// 返信と依頼は、応答中の会話に差し込まない。待ちに入れる。
    /// 返信は読まれないことがあり、依頼は一つのTurnに一件までのため。
    NotSteerable,
    /// 送ると決めた後の入力は、取り下げられない。
    AlreadySent,
    /// 取り下げられるのは、利用者か送り手だけ。
    NotSender,
    /// この理由は、この操作では外れない。
    CannotRelease,
    /// 不明のTurnか差し込みではない。
    NotUnknown,
    /// 届いたか分からないTurnか差し込みがある。先に決める（T11）。
    Undecided,
    /// 戻る先は、送って終わった、取り消していないTurnだけ。
    CannotRewindTo,
    /// 戻る先より後に応答した、取り消すTurnがない。
    NothingToRewind,
    /// 利用上限で止まったまま、続きを作っていないTurnがない。
    NothingToResume,
    NoSuchThread,
    /// 消したか、保管したThread。
    ThreadGone,
    NoSuchMessage,
    DuplicateMessage,
    ToSelf,
    /// 番を持つ側ではない。
    NotYourTurn,
    /// 依頼か質問を、まだ受け取っていない。
    NotReceived,
    /// この種類と段階では、使えない返信。
    WrongAnswer,
    AlreadyAccepted,
    AlreadyDone,
    /// 理解の確認に、依頼した側がまだ答えていない（`--confirm`）。
    NeedsUnderstanding,
    /// 依頼のTaskに足りない項目がある。相談として届いているので、補うまで引き受けも結果も受け付けない。
    TaskIncomplete,
    /// 担当なしの会話は、Taskの依頼を受けられない。
    NoActor,
    /// 応答中の会話は、先に止める。
    StillAnswering,
    /// この相手に、この操作をする権限がない（ACZ-15）。
    NotPermitted(Permit),
    /// 送り手による依頼と質問の取り下げは、メッセージへの操作（M6）で行う。
    WithdrawMessage,
}
