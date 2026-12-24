use serde_json::Value;

use super::{Token, ToolAct};
use crate::{CompactionPhase, ContextUsage, ProviderQuotaSnapshot, Usage};

/// 知らない知らせの中身を残す長さの上限（バイト）。
pub const BODY_LIMIT: usize = 4 * 1024;

/// プロバイダから届いたこと。届いた順に渡す。
///
/// 番号は、[`Link::send`](super::Link::send) と [`Link::steer`](super::Link::steer) で渡したもの。
/// 自分から始まった応答では、接続が付けたもの。
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    /// プロバイダ側の会話が決まった。
    Opened {
        native_id: String,
        model: Option<String>,
        effort: Option<String>,
    },
    /// 入力を読んで、始めた（T5、T13）。一つの番号に一度だけ。
    Began {
        token: Token,
    },
    /// 入力なしで、応答を始めた（T14）。
    SelfBegan {
        token: Token,
    },
    /// 応答が、最後まで終わった（T6）。
    Completed {
        /// この応答が読んだ入力。
        read: Vec<Token>,
        /// 書いたが、読まれないまま終わった差し込み。プロバイダが続けて応答する。
        unread: Vec<Token>,
        /// ここまでを写して分岐するときに渡す位置。分からなければ `None`。
        point: Option<String>,
        /// 打ち切りでないことを確かめられなかったとき、そのわけ。
        doubt: Option<String>,
    },
    /// 応答が、途中で終わった（T7）。
    Broken {
        token: Token,
        why: Break,
    },
    /// 差し込みへの返事（T13）。
    Steer {
        token: Token,
        answer: SteerAnswer,
    },
    /// 応答の中身。
    Output {
        /// どの応答のものか。分からなければ `None`。規則が知らない番号（送信済みの Turn が
        /// ある間に、自分から始まった応答）なら、送信済みの Turn の記録に入れる。
        of: Option<Token>,
        /// その応答の終わりを伝えた後に届いた。前の記録に足す。
        late: bool,
        item: Item,
    },
    /// 道具の許可の問い合わせ。必ず答える。
    Ask(Ask),
    /// 問い合わせが要らなくなった。もう答えられない。
    AskGone {
        id: AskId,
        why: String,
    },
    Compaction {
        phase: CompactionPhase,
    },
    /// 応答の外で、CLI の中に残っているものが変わった。
    Background(Leftover),
    Quota {
        snapshot: ProviderQuotaSnapshot,
        /// この知らせに値のあった枠の名前（`label`）。ほかの枠は、前に知らされたまま。
        fresh: Vec<String>,
    },
    /// 上限の解除の時刻が変わった（UNIX エポックからのミリ秒）。
    LimitMoved {
        until: i64,
    },
    /// 番号の合わない終わりの知らせ。記録だけに残す。
    Stray {
        kind: String,
        body: String,
    },
    /// 知らない知らせ。
    Unknown {
        kind: String,
        body: String,
    },
    /// 落とすほどではない不具合。
    Warning {
        message: String,
    },
    /// プロセスが終わった。最後の合図。
    Exited {
        /// 終わりの知らせがまだない入力。
        last: Option<Token>,
        /// `last` を書いた後に、**自分から**、何も出さずに終わったと確かめた。待ちに戻してよい証拠になる（T8）。
        ///
        /// こちらが止めたか、中断を求めた後なら、いつも偽。読んでいても、出す前に止められただけかも
        /// しれないため。
        silent: bool,
        code: Option<i32>,
        /// こちらが止めた。
        closed: bool,
        /// 標準エラーの終わりの部分。鍵は伏せてある。
        stderr: String,
    },
}

impl Signal {
    pub fn unknown(kind: impl Into<String>, body: &str) -> Self {
        Self::Unknown {
            kind: kind.into(),
            body: clip(body, BODY_LIMIT),
        }
    }

    pub fn stray(kind: impl Into<String>, body: &str) -> Self {
        Self::Stray {
            kind: kind.into(),
            body: clip(body, BODY_LIMIT),
        }
    }
}

/// 応答の外で、CLI の中に残っているもの。CLI を閉じると失われる。
///
/// 知らせのない接続では「分からない」。**0 件とみなさない。**
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leftover {
    /// 裏で動いている処理の数。分からなければ `None`。
    pub running: Option<u32>,
    /// 後で自分から始める予約が、残っているかもしれない。
    pub booked: bool,
}

impl Leftover {
    pub const NOTHING: Self = Self {
        running: Some(0),
        booked: false,
    };
}

/// 応答が途中で終わったわけ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Break {
    /// こちらが求めた中断。
    Interrupted,
    Limit {
        /// 解除の時刻（UNIX エポックからのミリ秒）。分からなければ `None`。
        until: Option<i64>,
        message: Option<String>,
    },
    /// 安全の仕組みによる打ち切り。
    Safety {
        message: String,
    },
    /// モデルが断った。
    Refused {
        message: Option<String>,
    },
    /// 出力の長さか、やり取りの回数の上限。
    CutShort,
    Failed {
        message: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerAnswer {
    /// 預かった。まだ読まれていない。
    Accepted,
    /// 断られた。届いていない。
    Refused(SteerRefusal),
    /// 受け取ったか、読んだかが分からない。
    NoAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerRefusal {
    /// 圧縮の間。終わりを待てば、差し込める。
    Compacting,
    NotAnswering,
    /// 別の応答に替わっていた。
    WrongTurn,
    Other(String),
}

/// 応答の中身。
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Text(String),
    /// 道具として動いた、別のエージェントの文章。
    Nested {
        call_id: String,
        text: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        input: Value,
        act: ToolAct,
    },
    ToolResult {
        call_id: String,
        output: Value,
        /// 分からなければ `None`。
        failed: Option<bool>,
        permission: Permission,
    },
    Usage(Usage),
    Context(Option<ContextUsage>),
}

/// 結果が届いた道具に、許可を出していたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Allowed,
    Denied,
    /// 問い合わせに答えていないか、答える前に取り消された。
    Unanswered,
    /// 問い合わせが来なかった。許していない道具が動いたことになるので、利用者に示す。
    NeverAsked,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AskId(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: AskId,
    /// どの応答のものか。分からなくても捨てず、`None` で渡す。
    pub of: Option<Token>,
    pub call_id: String,
    pub tool: String,
    pub act: ToolAct,
    /// 囲いの外で動かす許可を求めているとき、そのわけ（Codex）。
    pub outside: Option<String>,
    /// 届いたままの中身。画面に出す。
    pub raw: Value,
}

/// 文字の途中で切らずに、`limit` バイトまでに縮める。
pub fn clip(text: &str, limit: usize) -> String {
    text[..text.floor_char_boundary(limit)].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_bodies_are_cut_between_characters() {
        assert_eq!(clip("あいう", 7), "あい");
        assert_eq!(clip("abc", 7), "abc");
        let Signal::Unknown { body, .. } = Signal::unknown("new/thing", &"あ".repeat(9_999))
        else {
            panic!()
        };
        assert!(body.len() <= BODY_LIMIT && body.chars().all(|c| c == 'あ'));
    }
}
