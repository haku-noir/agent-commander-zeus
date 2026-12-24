//! 利用者かエージェントが頼む操作の、頼み方と結果。

use acz_provider_traits::link::NoSteer;
use acz_store::{Item, Operation, TurnError, Ulid};
use serde_json::Value;

/// 操作IDの付いた頼み。同じ頼みは、一度だけ行う。
#[derive(Debug, Clone)]
pub struct Request {
    pub id: Ulid,
    /// 操作の名前。例：`send`
    pub name: String,
    /// 呼んだ人かThreadの参照。
    pub caller: String,
    /// 内容。同じ操作IDで違えば断る。
    pub input: Value,
}

impl Request {
    pub(crate) fn operation(&self) -> Operation<'_> {
        Operation {
            id: self.id,
            name: &self.name,
            caller: &self.caller,
            input: &self.input,
        }
    }
}

/// 差し込みを頼んだ結果。どの場合も、入力は保存してある。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Steered {
    /// 今の応答に渡した。読まれたかは、後で分かる。
    Written(Vec<Item>),
    /// 差し込まず、待ちに入れた。次のTurnで送る。
    Waiting { items: Vec<Item>, why: NotSteered },
    /// 渡せたか分からない。残った知らせを読んでから決め、分からないままなら「不明」になる。
    Unsure(Vec<Item>),
    /// 前に受けた頼みの送り直し。何も変えていない。
    Again(Vec<Item>),
}

/// CLIを閉じなかったわけ。何も変えていない。
#[derive(Debug, thiserror::Error)]
pub enum NotClosed {
    #[error("応答しているか、始めている途中です。先に止めてください")]
    Busy,
    #[error(transparent)]
    Store(TurnError),
}

/// 差し込まなかったわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotSteered {
    #[error("このプロバイダは、差し込みに対応していません")]
    Unsupported,
    #[error("会話を圧縮している間は、差し込めません")]
    Compacting,
    #[error("応答していないか、応答が始まったことをまだ確かめていません")]
    NotAnswering,
    #[error("返信と依頼は、差し込みません")]
    NotSteerable,
    #[error("止めている理由があるか、不明のTurnが残っています")]
    Held,
    #[error("サーバーを止める準備をしています。起動した後に送ります")]
    Leaving,
    #[error("プロバイダに書けませんでした。届いていません")]
    NotWritten,
}

impl From<NoSteer> for NotSteered {
    fn from(why: NoSteer) -> Self {
        match why {
            NoSteer::Unsupported => Self::Unsupported,
            NoSteer::Compacting => Self::Compacting,
        }
    }
}
