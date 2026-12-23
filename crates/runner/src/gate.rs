//! 道具の許可を決める口。判断の規則（10章）は、まだない。

use acz_provider_traits::link::Ask;
use acz_rules::ThreadId;
use acz_store::ApprovalKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ruling {
    Allow,
    Deny {
        reason: String,
    },
    /// 利用者に尋ねる。
    AskPerson(ApprovalKind),
}

/// 問い合わせのたびに、会話の持ち主のスレッドで呼ぶ。待たずに答える。
pub trait Gate: Send + Sync {
    fn rule(&self, who: ThreadId, ask: &Ask) -> Ruling;
}

/// すべて利用者に尋ねる。
#[derive(Debug, Clone, Copy, Default)]
pub struct AskAlways;

impl Gate for AskAlways {
    fn rule(&self, _who: ThreadId, _ask: &Ask) -> Ruling {
        Ruling::AskPerson(ApprovalKind::Run)
    }
}
