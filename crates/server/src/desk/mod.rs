//! 実行係（`acz-runner`）と保存（`acz-store`）で動くサーバー。
//!
//! - `env`：エージェントのプロセスに渡す環境変数。
//! - `gate`：道具の許可の判断。10章の規則（`acz-tool-rules`）を、DBの今の設定で聞く。
//! - `shell`：Claudeのシェルの現在地。

pub mod env;
pub mod gate;
mod shell;

use std::path::PathBuf;

use acz_rules::ThreadId;
use acz_store::{DataRoot, Ulid};
use acz_tool_rules::SCRATCH_ENV;

/// 動いている間は変わらない、場所と口。
#[derive(Debug, Clone)]
pub struct Here {
    pub data: DataRoot,
    /// 設定ファイルのフォルダ。
    pub config: PathBuf,
    /// エージェントが呼ぶ、このPCの中の口。`http://127.0.0.1:<番号>`
    pub url: String,
    /// 画面の口の全部。`127.0.0.1:<番号>` か、Tailscaleの口の名前。
    pub screens: Vec<String>,
    /// pushを、仲介役が受けられる（`acz_broker::check_equipment`）。
    pub push_broker: bool,
    /// つないでいて、版も合う製品（`wmh`、`kbp`）。
    pub connected: Vec<&'static str>,
}

impl Here {
    /// 会話の一時フォルダ。
    pub fn scratch(&self, who: ThreadId) -> PathBuf {
        let name = Ulid::from_number(who.0).to_string();
        self.data.sky().join("scratch").join(name)
    }

    /// 会話のプロセスに渡す、ACZの値（11章）。エージェントは、変えることも外すこともできない。会話の鍵は、開く
    /// たびに替わるので、入れない。
    pub fn given(&self, who: ThreadId, provider: &str) -> Vec<(String, String)> {
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        [
            (acz_cli::ENV_URL, self.url.clone()),
            ("ACZ_FOR", format!("ai:{provider}")),
            ("ACZ_DATA", text(self.data.path().into())),
            ("ACZ_CONFIG", text(self.config.clone())),
            (SCRATCH_ENV, text(self.scratch(who))),
        ]
        .map(|(name, value)| (name.to_string(), value))
        .into()
    }
}
