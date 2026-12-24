//! 入力と、その送り手。

use alloc::vec::Vec;

use crate::turn::TurnNo;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThreadId(pub u128);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InputId(pub u128);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageId(pub u128);

/// 利用者が決める許可と確認。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApprovalId(pub u128);

/// ほかのThreadから届くもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mail {
    Request(MessageId),
    Question(MessageId),
    /// 結果、答え、断り、依頼に返された質問とその答え、文章を添えた引き受け。
    Reply(MessageId),
    Notice(MessageId),
    /// 受け取った後に、送り手が取り下げた（M6）。
    Withdrawn(MessageId),
}

/// ACZが自分で作るもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Own {
    Resume,
    /// 番を持つ側への催促（M3）。
    Reminder(MessageId),
    /// 催促しても返信がない（M4）。
    Silent(MessageId),
    /// 番を持つ側の、この番号のTurnが途中で止まった（M5）。
    Halted(MessageId, TurnNo),
    /// 利用者の片付けで終わった（M8）。
    Closed(MessageId),
    /// 返信を、利用者が送らないと決めた。中身は添えない。
    Undelivered(MessageId),
    /// 確認を求めたpushが、どう終わったか（10章）。pushしたThreadにだけ届ける。
    Pushed(ApprovalId),
}

/// 送り手と種類。利用者からの「依頼」のような、あり得ない組は作れない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    User,
    Thread(ThreadId, Mail),
    /// WMHで決まったこと（回答、差し戻し、受入など）。
    Wmh,
    /// KBPで決まったこと。
    Kbp,
    Acz(Own),
}

impl Source {
    /// 送り手が同じか。種類は見ない。
    pub fn same_sender(self, other: Source) -> bool {
        match (self, other) {
            (Source::Thread(a, _), Source::Thread(b, _)) => a == b,
            (Source::User, Source::User)
            | (Source::Wmh, Source::Wmh)
            | (Source::Kbp, Source::Kbp)
            | (Source::Acz(_), Source::Acz(_)) => true,
            _ => false,
        }
    }

    pub fn is_request(self) -> bool {
        matches!(self, Source::Thread(_, Mail::Request(_)))
    }

    /// 番号の最も大きい待ちTurnに入れるもの（決まり1の後半）。
    pub(crate) fn goes_last(self) -> bool {
        match self {
            Source::Thread(_, mail) => !matches!(mail, Mail::Question(_) | Mail::Reply(_)),
            // 届けられなかった知らせは、返信の代わりなので、返信と同じ所に入れる
            Source::Acz(own) => !matches!(own, Own::Resume | Own::Undelivered(_)),
            Source::User | Source::Wmh | Source::Kbp => false,
        }
    }

    /// 新しく届いた依頼か質問なら、そのメッセージ。返された質問は含めない。
    pub(crate) fn opens(self) -> Option<MessageId> {
        match self {
            Source::Thread(_, Mail::Request(id) | Mail::Question(id)) => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Input {
    pub id: InputId,
    pub source: Source,
    /// 送り直した入力なら、元の入力（T11）。元は、読まれたかもしれない。
    pub resent_from: Option<InputId>,
}

impl Input {
    pub fn new(id: InputId, source: Source) -> Self {
        Self {
            id,
            source,
            resent_from: None,
        }
    }

    /// 同じ内容の、新しい入力。
    pub(crate) fn again(self, id: InputId) -> Self {
        let resent_from = Some(self.id);
        Self {
            id,
            resent_from,
            ..self
        }
    }
}

/// 一つ以上の入力。入力のない待ちTurnを作れないようにする。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inputs(Vec<Input>);

impl Inputs {
    pub fn one(input: Input) -> Self {
        Self(alloc::vec![input])
    }

    /// 空なら `None`。
    pub fn from_vec(inputs: Vec<Input>) -> Option<Self> {
        (!inputs.is_empty()).then_some(Self(inputs))
    }

    pub fn as_slice(&self) -> &[Input] {
        &self.0
    }

    pub fn push(&mut self, input: Input) {
        self.0.push(input);
    }

    /// 一つを除いた残り。残らなければ `None`。
    pub fn without(&self, id: InputId) -> Option<Self> {
        Self::from_vec(self.0.iter().copied().filter(|i| i.id != id).collect())
    }

    pub(crate) fn again(&self, ids: &mut dyn FnMut() -> InputId) -> Self {
        Self(self.0.iter().map(|i| i.again(ids())).collect())
    }

    pub fn get(&self, id: InputId) -> Option<&Input> {
        self.0.iter().find(|i| i.id == id)
    }
}
