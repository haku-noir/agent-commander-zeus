//! 道具の許可を決める口。判断の規則（10章）は、サーバーが渡す。

use acz_provider_traits::link::{Ask, Item, ToolAct};
use acz_rules::ThreadId;
use acz_store::{ApprovalKind, Opens};
use serde_json::Value;

use crate::OpenAs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ruling {
    Allow,
    Deny {
        reason: String,
    },
    /// 利用者に尋ねる。
    AskPerson {
        kind: ApprovalKind,
        /// 尋ねるわけ。画面に出す。
        reasons: Vec<String>,
    },
}

/// コマンドが始まる場所。会話の今の作業場所から始まると分かっていれば、作らない。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Starts {
    pub places: Vec<String>,
    /// `places` のほかからも、始まり得る。
    pub unknown: bool,
}

/// 判断に要る、許可の問い合わせのほかの出来事。
#[derive(Debug, Clone, Copy)]
pub enum Heard<'a> {
    /// CLIを開いた。`resumed` なら、前の会話の続き。`open` は、実際に渡したもの。閉じるまで変わらないので、設定が
    /// 途中で変わっても、動いているCLIの名乗りと作業フォルダは、これで分かる。鍵は入っていない。
    Opened { resumed: bool, open: &'a OpenAs },
    /// 道具の呼び出しか、その結果。
    Tool(&'a Item),
    /// 応答が終わった。途中で終わったものも含む。
    AnswerEnded,
    /// CLIが終わった。
    Closed,
}

/// 問い合わせのたびに、会話の持ち主のスレッドで呼ぶ。待たずに答える。
pub trait Gate: Send + Sync {
    fn rule(&self, who: ThreadId, ask: &Ask) -> Ruling;

    /// [`Gate::rule`] と、許したときに中を読む、送らない場所（許すと答える前に残す）、コマンドが始まる場所（尋ねる
    /// ときに、画面に出す）。
    fn judge(&self, who: ThreadId, ask: &Ask) -> (Ruling, Opens, Option<Starts>) {
        (self.rule(who, ask), Opens::default(), None)
    }

    /// 問い合わせなしで動いた道具が読んだかもしれない、送らない場所。
    fn unasked(&self, _who: ThreadId, _act: &ToolAct, _input: &Value) -> Opens {
        Opens::default()
    }

    /// 届いた順に、[`Gate::rule`] と同じスレッドで呼ぶ。待たずに返す。
    fn hear(&self, _who: ThreadId, _heard: Heard<'_>) {}
}

/// すべて利用者に尋ねる。
#[derive(Debug, Clone, Copy, Default)]
pub struct AskAlways;

impl Gate for AskAlways {
    fn rule(&self, _who: ThreadId, _ask: &Ask) -> Ruling {
        Ruling::AskPerson {
            kind: ApprovalKind::Run,
            reasons: vec![],
        }
    }
}
