//! 準備の口。会話を開く指定と、渡す文章を組み立てる。

use std::path::PathBuf;

use acz_provider_traits::TurnInput;
use acz_provider_traits::link::{Aside, EnvVars};
use acz_rules::{InputId, ThreadId, TurnNo, TurnSet};
use acz_store::{GivenItem, InputText, Session, Switching, Ulid, Writer};

#[derive(Debug, Clone)]
pub struct ToPrepare {
    pub thread: ThreadId,
    pub turn: TurnNo,
    /// 届いた順。
    pub inputs: Vec<InputText>,
    /// 続けられるSession。プロバイダごとに一つまで。
    pub sessions: Vec<Session>,
    /// 続けられるはずだったSessionを、続けられないわけ。
    pub lost: Option<String>,
}

impl ToPrepare {
    pub fn session(&self, provider: &str) -> Option<&Session> {
        self.sessions.iter().find(|one| one.provider == provider)
    }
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
    /// 文章は、このSessionの続きとして組み立てた。`None` なら、新しいSessionで始める。
    pub session: Option<Ulid>,
    /// これまでの会話があるのに、新しいSessionで始めるわけ。会話の記録に残す。
    pub why_new: Option<String>,
    pub input: TurnInput,
    /// 渡したものと省いたものの一覧。
    pub given: Vec<GivenItem>,
    /// 切替で、会話から抜いてあるTurn。
    pub left_out: TurnSet,
    pub workspace: Ulid,
    /// 指示欄に入れた版：Profile、全体の指示、Workspaceの指示。
    pub profile: Option<(Ulid, i64)>,
    pub shared: Option<i64>,
    pub local: Option<(Ulid, i64)>,
}

/// 送れないわけ。その理由で会話を止める。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareError {
    /// 必要な材料を取得できない。間を空けて、もう一度試す。
    Materials(String),
    TooLarge(String),
    /// 送ってよいかを、利用者が確かめる。`inputs` は、送れない入力。
    ConfirmSend {
        why: String,
        inputs: Vec<InputId>,
        /// 確かめた値で、送れないと分かった。偽なら、確かめられない
        known: bool,
    },
    CannotStart(String),
}

/// 応答の途中で圧縮された会話。
#[derive(Debug, Clone, Copy)]
pub struct Remind<'a> {
    pub thread: ThreadId,
    /// 応答しているTurn。
    pub turn: TurnNo,
    pub provider: &'a str,
    pub session: Ulid,
}

/// 圧縮の後に、応答の途中で渡し直すもの。
#[derive(Debug, Clone, Default)]
pub struct Reminder {
    /// 差し込む文章。渡せるものがなければ `None`。
    pub input: Option<TurnInput>,
    /// 差し込むときに、渡したものとして足す。
    pub given: Vec<GivenItem>,
    /// 会話の記録に残す、利用者向けの文章。プロバイダには渡さない。
    pub note: Option<String>,
}

/// 一度開く間だけ使えるもの。[`OpenAs`] に入れないので、替わっても開き直さない。
#[derive(Default)]
pub struct Opening {
    /// [`OpenAs::env`] に足して、CLIに渡す。
    pub env: Vec<(String, String)>,
    /// このプロセスが終わったら捨てる。会話の鍵は、捨てたときに無効にする。
    pub keep: Option<Box<dyn Send>>,
}

pub trait Scene: Send + Sync {
    /// 専用のスレッドで呼ぶので、時間がかかってよい。DBの鍵は持っていない。
    fn prepare(&self, turn: &ToPrepare) -> Result<Ready, PrepareError>;

    /// Turnを準備する前に呼ぶ。DBの鍵を持って呼ぶので、待たずに返す。何があっても、準備は進む。
    fn before_turn(&self, _writer: &mut Writer) {}

    /// CLIを開く直前に、開くたびに呼ぶ。会話の鍵を作る。持ち主のスレッドで呼ぶので、待たずに返す。
    fn opening(&self, _who: ThreadId) -> Opening {
        Opening::default()
    }

    /// 送ったTurnが「送信済み」でなくなった後に呼ぶ。そのTurnの間に変わったファイルの名前を返す。
    /// 専用のスレッドで呼ぶので、時間がかかってよい。
    fn changed(&self, _who: ThreadId, _turn: TurnNo) -> Vec<String> {
        vec![]
    }

    /// 利用上限の後に、利用者に尋ねずに `to` に替えられるかを確かめる。確かめられなければ `None`。
    /// 探す係が呼ぶので、時間がかかってよい。DBの鍵は持っていない。
    fn switch_check(&self, _who: ThreadId, _to: &str) -> Option<Switching> {
        None
    }

    /// 応答の途中で圧縮されたら呼ぶ。失われたもののうち、今の仕事に要るものを組み立てる。送ってよいかは、ここで確かめる。
    /// 専用のスレッドで呼ぶので、時間がかかってよい。
    fn remind(&self, _to: Remind<'_>) -> Result<Reminder, String> {
        Ok(Reminder::default())
    }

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
