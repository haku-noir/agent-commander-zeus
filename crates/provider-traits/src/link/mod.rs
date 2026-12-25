//! プロバイダとの接続の口。
//!
//! プロバイダが何を「始めた」「読んだ」「終えた」と言ったかを、入力の番号（[`Token`]）つきの
//! 合図（[`Signal`]）で伝える。判断も保存もしない。

mod asks;
mod process;
mod rpc;
mod signal;
mod talk;
mod unwrap;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

pub use acz_os_platform::ProcessId;
pub use acz_rules::Token;
use acz_rules::{VEIL, undecided, veil_after};

pub use asks::{Asked, Asks, Dropped, Question};
pub use process::{Exit, Heard, Launch, LineReader, LinkProcess};
pub use rpc::{Got, Rpc, RpcError};
pub use signal::{
    Ask, AskId, BODY_LIMIT, Break, Item, Leftover, Permission, Signal, SteerAnswer, SteerRefusal,
    clip,
};
pub use talk::{Inner, NotOpened, Out, Reader, Talk, not_opened, why_not_opened};
pub use unwrap::{Outer, Unwrapped, unwrap_shell};

use crate::{ProviderError, ProviderQuotaSnapshot, ShellOrigin, TurnInput};

/// 会話の開き方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    New,
    Resume {
        native_id: String,
    },
    /// 元を変えずに、`through` までを写した会話を作る。
    Fork {
        native_id: String,
        through: String,
    },
}

/// 子プロセスに渡す環境変数の全部。書いていないものは渡らない。
///
/// 鍵が入るので、`Debug` では名前だけを出す。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EnvVars(Vec<(String, String)>);

impl EnvVars {
    pub fn new(vars: Vec<(String, String)>) -> Self {
        Self(vars)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    /// 名前から鍵と分かるものの値。
    fn secrets(&self) -> impl Iterator<Item = &str> {
        const PARTS: [&str; 5] = ["TOKEN", "KEY", "SECRET", "PASSWORD", "CREDENTIAL"];
        self.iter()
            .filter(|(name, value)| {
                let name = name.to_ascii_uppercase();
                // 短い値は、関係のない文字まで伏せてしまう。
                value.len() >= 6 && PARTS.iter().any(|part| name.contains(part))
            })
            .map(|(_, value)| value)
    }

    /// 文章の中の鍵の値と、鍵らしい文字列を伏せる。
    pub fn redact(&self, text: &str) -> String {
        self.redact_after("", text)
    }

    /// 続きの部分だけを、もう出した分（`acz_rules::trail`）とつないで見て伏せる。
    pub fn redact_after(&self, before: &str, text: &str) -> String {
        let (whole, from) = ([before, text].concat(), before.len());
        let hits = self.secrets().flat_map(|secret| {
            let hits = whole.match_indices(secret);
            hits.map(|(at, _)| (at, at + secret.len()))
        });
        let mut hits: Vec<_> = hits.filter(|(_, end)| *end > from).collect();
        hits.sort_unstable();
        let (mut out, mut at) = (String::with_capacity(text.len()), from);
        for (start, end) in hits {
            if start >= at || at == from {
                out.push_str(&whole[at..start.max(at)]);
                out.push_str(VEIL);
            }
            at = at.max(end);
        }
        out.push_str(&whole[at..]);
        veil_after(before, &out)
    }

    /// 続きが届くと鍵になり得るので、まだ保存できない終わりの、始まり。なければ `tail` の長さ。
    pub fn undecided(&self, before: &str, tail: &str) -> usize {
        // 初めの数文字だけなら、続きを伏せれば足りる。鍵の値の多くが当たるので、残すと、いつも待つことになる
        const PART: usize = 4;
        let begins = |(at, _): &(usize, char)| {
            let part = &tail[*at..];
            let mut secrets = self.secrets();
            part.len() >= PART && secrets.any(|own| own.len() > part.len() && own.starts_with(part))
        };
        let known = tail.char_indices().find(begins).map(|(at, _)| at);
        undecided(before, tail).min(known.unwrap_or(tail.len()))
    }
}

impl std::fmt::Debug for EnvVars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|(name, _)| name))
            .finish()
    }
}

/// 新しい入力の番号を作る関数。自分から始まった応答に付ける。
pub type NewToken = Arc<dyn Fn() -> Token + Send + Sync>;

/// 会話を開くときの指定。CLI の利用者の設定には頼らず、書き換えもしない。
#[derive(Clone)]
pub struct OpenSpec {
    pub how: How,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 指示欄に入れる文章。効く時は、プロバイダごとに違う（8章）。
    pub instructions: Option<String>,
    pub env: EnvVars,
    /// 作業フォルダのほかに、囲いの中から書いてよい場所（Codex）。
    pub writable: Vec<PathBuf>,
    /// Web の検索を渡すか。問い合わせは来ない（Codex）。
    pub web_search: bool,
    pub new_token: NewToken,
}

/// 書き込みの結果。
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum Wrote {
    Written,
    /// 1 バイトも書いていない。
    NotWritten(Unwritten),
    /// 途中で失敗した。届いたかどうか分からない。
    Unclear(String),
}

/// 書かなかったわけ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unwritten {
    /// プロセスが終わっているか、入力を閉じている。
    Closed(String),
    /// 応答中なので、新しい入力を受けられない。
    Busy,
    /// 応答中でないので、差し込めない。
    NotAnswering,
    Unsupported,
    /// もう答えを待っていない問い合わせ。
    NotAsked,
    /// 添付を読めないなど、入力を組み立てられない。
    BadInput(String),
}

/// 今、差し込めないわけ。書く前に確かめる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSteer {
    /// 差し込みの口がない（agy）。
    Unsupported,
    /// 圧縮の間は断られる（Codex）。
    Compacting,
}

/// 許可の問い合わせへの答え。1 回だけ効く。「以後は尋ねない」は使わない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny { reason: String },
}

/// 道具が何をしようとしているか。10 章の規則にかける。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolAct {
    Shell {
        /// 実行されるコマンド。プロバイダがシェルで包んだものは、中身。
        command: String,
        shell: Shell,
        cwd: ShellOrigin,
    },
    Read {
        path: String,
    },
    Search {
        path: String,
    },
    Write {
        path: String,
    },
    Delete {
        path: String,
    },
    Mcp {
        server: String,
        tool: String,
    },
    /// 外から読む。URLや検索の語に、内容を載せて送れる。
    Web {
        /// 検索のように、行き先の分からないものは `None`。
        url: Option<String>,
    },
    /// 中身の分かる内蔵の道具。会話の中だけで働き、ファイルにも外にも触れない。
    Inner {
        name: String,
    },
    /// 一度に行う複数の操作。全部を確かめる。
    Many(Vec<ToolAct>),
    /// 中身を読み取れない。許してよいことにしない。
    Unknown,
}

/// コマンドを解釈するシェル。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Posix,
    PowerShell,
    Cmd,
    /// 決まっていない。どれで読んでもよいことを確かめる。
    Unstated,
}

/// 会話のためでない起動の、場所と環境変数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aside {
    pub cwd: PathBuf,
    pub env: EnvVars,
}

/// プロバイダ 1 種類ぶんの接続。
pub trait Connector: Send + Sync {
    /// CLI を起動して、会話を開く。設定が効いていることを確かめられなければ、始めずに誤りを返す。
    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError>;

    /// 中断を求めてから、結果が届かないときに CLI を止めるまで。呼ぶ側の備えは、これより長くする。
    fn interrupt_limit(&self) -> Duration;

    /// AI を呼ばずに、利用枠を読む。読む手段がなければ `None`。
    ///
    /// CLI を起動して待つので、専用のスレッドで呼ぶ。返す枠は、どれも今の値。
    fn read_quota(&self, aside: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>>;
}

/// 開いた会話。
pub trait Link: Send + Sync {
    /// 起動し直したときに、自分が起動したものだけを止めるための値。
    fn process(&self) -> ProcessId;

    /// 新しい応答を始める入力を書く。
    ///
    /// プロバイダが自分から始めた応答の最中なら、断らずに書く。その応答が終わってから始まる。
    /// 行き違いで、その応答の中で読まれることもある。どちらでも、番号は一度だけ `Began` と
    /// `Completed`（または `Broken`）に出る。ほかの応答の最中なら [`Unwritten::Busy`]。
    fn send(&self, token: Token, input: &TurnInput) -> Wrote;

    /// 今は差し込めないと分かっていれば、そのわけ。`None` でも、書いた後に断られることはある。
    fn no_steer(&self) -> Option<NoSteer>;

    /// 応答中の会話に差し込む。受け取られたかは [`Signal::Steer`] で伝える。
    ///
    /// 応答の終わりを合図で渡した後は、書かずに [`Unwritten::NotAnswering`] を返す。
    /// この結果は、その終わりの合図より先に規則へ渡す。
    fn steer(&self, token: Token, input: &TurnInput) -> Wrote;

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote;

    /// 今の応答をやめるよう伝える。やめたことは [`Signal::Broken`] で伝える。
    ///
    /// その応答の問い合わせは、待っているものも、終わるまでに届くものも、拒否で答える。
    /// 止めたはずの道具が動かないようにするため。裏で動く別のエージェントの分は、渡し続ける。
    fn interrupt(&self) -> Wrote;

    /// CLI を、子孫ごと止める。最後に [`Signal::Exited`] が出る。
    fn close(&self);
}

/// 番号を、プロバイダに渡す UUID の形にする。
pub fn token_text(token: Token) -> String {
    let hex = format!("{:032x}", token.0);
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    parts.join("-")
}

/// プロバイダが返した番号を読む。UUID の形でなければ `None`。
pub fn token_of(text: &str) -> Option<Token> {
    let token = Token(u128::from_str_radix(&text.replace('-', ""), 16).ok()?);
    token_text(token)
        .eq_ignore_ascii_case(text)
        .then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_survives_the_trip_through_a_provider() {
        let token = Token(0x0123_4567_89ab_cdef_0011_2233_4455_6677);
        let text = token_text(token);
        assert_eq!(text, "01234567-89ab-cdef-0011-223344556677");
        assert_eq!(token_of(&text), Some(token));
        assert_eq!(token_of(&text.to_uppercase()), Some(token));
        assert_eq!(token_of(&token_text(Token(7))), Some(Token(7)));
        for bad in [
            "",
            "7",
            "fake-wrong-uuid",
            "0123456789abcdef0011223344556677",
            "+1234567-89ab-cdef-0011-223344556677",
        ] {
            assert_eq!(token_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn secrets_are_hidden_from_debug_and_text() {
        let env = EnvVars::new(vec![
            ("ACZ_TOKEN".into(), "abcdef-架空の鍵".into()),
            ("ACZ_URL".into(), "http://127.0.0.1:1".into()),
            ("SHORT_KEY".into(), "a".into()),
        ]);
        let shown = format!("{env:?}");
        assert!(shown.contains("ACZ_TOKEN") && !shown.contains("架空の鍵"));
        assert_eq!(
            env.redact("a abcdef-架空の鍵 http://127.0.0.1:1 password=hello"),
            "a [伏せた値] http://127.0.0.1:1 password=[伏せた値]"
        );
    }

    #[test]
    fn words_shaped_like_keys_are_hidden_without_knowing_the_value() {
        let env = EnvVars::default();
        for (text, shown) in [
            ("鍵は sk-abcdefghijklmnop です", "鍵は [伏せた値] です"),
            ("(ghp_abcdefghijkl),", "[伏せた値]"),
            ("API_KEY=supersecretvalue", "API_KEY=[伏せた値]"),
            ("token:abc\nnext", "token:[伏せた値]\nnext"),
            (
                "Authorization: Bearer abc.def.ghi",
                "Authorization: Bearer [伏せた値]",
            ),
            ("-----BEGIN PRIVATE", "[伏せた値] PRIVATE"),
            // 短いものと、鍵の名前でないものは、そのまま。
            (
                "sk-1 path=src/a.rs password=",
                "sk-1 path=src/a.rs password=",
            ),
        ] {
            assert_eq!(env.redact(text), shown, "{text}");
        }
    }
}
