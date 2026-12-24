//! 準備の口。会話を開く指定と、渡す文章を組み立てる。

use std::path::PathBuf;

use acz_provider_traits::TurnInput;
use acz_provider_traits::link::{Aside, EnvVars};
use acz_rules::{ThreadId, TurnNo, TurnSet};
use acz_store::{GivenItem, InputText, Ulid};

#[derive(Debug, Clone)]
pub struct ToPrepare {
    pub thread: ThreadId,
    pub turn: TurnNo,
    /// 届いた順。
    pub inputs: Vec<InputText>,
}

/// CLIの開き方。前と一つでも違えば、プロセスを閉じ、同じ会話の続きから開き直す。
///
/// 毎回変わる値を入れると、Turnのたびに開き直すことになる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAs {
    /// 接続の名前。
    pub provider: String,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub instructions: Option<String>,
    pub env: EnvVars,
    pub writable: Vec<PathBuf>,
    pub web_search: bool,
    /// CLIの版など、ほかの欄に出ない違い。
    pub stamp: String,
}

/// 準備ができた。
#[derive(Debug, Clone)]
pub struct Ready {
    pub open: OpenAs,
    pub input: TurnInput,
    /// 渡したものと省いたものの一覧。
    pub given: Vec<GivenItem>,
    /// 切替で、会話から抜いてあるTurn。
    pub left_out: TurnSet,
    pub workspace: Ulid,
    /// 指示欄に入れた版：Profile、全体の指示、Workspaceの指示。
    pub profile: Option<(Ulid, i64)>,
    pub shared: Option<i64>,
    pub local: Option<i64>,
}

/// 送れないわけ。その理由で会話を止める。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareError {
    /// 必要な材料を取得できない。間を空けて、もう一度試す。
    Materials(String),
    TooLarge(String),
    /// 送ってよいかを、利用者が確かめる。
    ConfirmSend(String),
    CannotStart(String),
}

pub trait Scene: Send + Sync {
    /// 専用のスレッドで呼ぶので、時間がかかってよい。DBの鍵は持っていない。
    fn prepare(&self, turn: &ToPrepare) -> Result<Ready, PrepareError>;

    /// 会話のためでない起動（利用枠を読む）の、場所と環境変数。会話の鍵は入れない。`None` なら、読みに行かない。
    fn aside(&self, provider: &str) -> Option<Aside>;

    /// 送ると保存した後、書く前に呼ぶ。発端のファイルを書き換える（11章）。誤りなら、送らずに止める。
    fn before_write(&self, _who: ThreadId, _turn: TurnNo) -> Result<(), String> {
        Ok(())
    }
}

/// 入力の文章を、届いた順につなぐ。本文のないACZの知らせは、種類の名前にする。
pub fn plain_text(inputs: &[InputText]) -> TurnInput {
    let words = |input: &InputText| match &input.body {
        Some(body) => body.clone(),
        None => format!("[{}]", input.kind),
    };
    TurnInput::text(inputs.iter().map(words).collect::<Vec<_>>().join("\n\n"))
}
