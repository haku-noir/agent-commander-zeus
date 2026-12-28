use acz_provider_traits::ProviderQuotaSnapshot;
use acz_rules::{ThreadId, TurnNo};
use acz_store::{Item, Ulid};

use crate::LinkState;

/// 画面へ流す知らせ。取りこぼしても、DBを読み直せば分かる。`Text` だけは、DBより先に届くことがある。
#[derive(Debug, Clone)]
pub enum News {
    /// 保存が確定した。
    Changed {
        thread: ThreadId,
        items: Vec<Item>,
    },
    /// 利用者が、文字列を消した。DBからは消えていて、控えはまだ直している。
    Erased,
    /// 応答の文章。鍵は伏せてある。
    Text {
        thread: ThreadId,
        turn: TurnNo,
        text: String,
    },
    /// 利用者の答えを待っている。
    Asked {
        thread: ThreadId,
        approval: Ulid,
    },
    /// その許可は、もう答えを待っていない。
    AskGone {
        thread: ThreadId,
        approval: Ulid,
    },
    /// CLIの様子か、残っているものが変わった。`None` なら、開いていない。
    Linked {
        thread: ThreadId,
        now: Option<LinkState>,
    },
    Quota {
        snapshot: ProviderQuotaSnapshot,
    },
    /// どのTurnにも付けられない知らせ。
    Loose {
        thread: ThreadId,
        text: String,
    },
    /// 見張りが、固まっていたものを片付けた。普段は起きない。
    Rescued {
        thread: ThreadId,
        what: String,
    },
    /// 会話の持ち主が、続けられずに終わった。
    OwnerFailed {
        thread: ThreadId,
        what: String,
    },
    /// 保存できないなど、実行係の全部を止めた。起動し直す。
    Fatal {
        why: String,
    },
}
