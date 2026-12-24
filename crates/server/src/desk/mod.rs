//! 実行係（`acz-runner`）と保存（`acz-store`）で動くサーバー。
//!
//! - `run`：始める順、始め直し、止める順。
//! - `env`：エージェントのプロセスに渡す環境変数。
//! - `scene`：会話の開き方。`keys`：会話の鍵。
//! - `gate`：道具の許可の判断。10章の規則（`acz-tool-rules`）を、DBの今の設定で聞く。
//! - `shell`：Claudeのシェルの現在地。
//! - `http`：受け付けの入口。`talks`：会話への操作。`pushes`：pushの口。

pub mod env;
pub mod gate;
pub mod http;
pub mod keys;
pub mod pushes;
pub mod run;
pub mod scene;
mod shell;
pub mod talks;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use acz_broker::Broker;
use acz_provider_acp::link::AgyConnector;
use acz_provider_claude::link::ClaudeConnector;
use acz_provider_codex::link::CodexConnector;
use acz_provider_traits::link::Connector;
use acz_rules::ThreadId;
use acz_runner::{News, Parts, Runner};
use acz_store::{DataRoot, Programs, Reader, Settings, Started, TurnError, Ulid, Writer};
use acz_tool_rules::SCRATCH_ENV;
use acz_workspace_git::UserConfig;

use gate::RuleGate;
use keys::Keys;
use pushes::Pushes;
use scene::TalkScene;
use talks::Talks;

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

/// 実行係を一度始めてから終えるまでの、一そろい。始め直すたびに、作り直す。
pub struct Desk {
    pub here: Here,
    pub keys: Keys,
    pub talks: Talks,
    pub pushes: Pushes,
    /// 画面のために読む口。許可の判断と会話の準備は、それぞれ別の口を使う。
    reader: Mutex<Reader>,
}

impl Desk {
    /// 残ったプロセスを止め、後始末をして始める。始めた時から、待ちのTurnを送り得る。
    ///
    /// `news` は、実行係のスレッドで呼ばれる。待たずに返す。
    pub fn open(
        here: &Here,
        shared: &scene::Shared,
        settings: &Settings,
        writer: Writer,
        news: impl Fn(News) + Send + Sync + 'static,
    ) -> Result<(Self, Started), String> {
        let read = || Reader::open(&here.data).map_err(|error| error.to_string());
        let keys = Keys::default();
        let scene = TalkScene::new(here.clone(), shared.clone(), read()?, keys.clone());
        let gate = RuleGate::new(here.clone(), read()?);
        let reader = Mutex::new(read()?);
        let parts = Parts {
            connectors: connectors(&settings.programs),
            scene: Arc::new(scene),
            gate: Arc::new(gate),
            news: Box::new(news),
            waits: settings.into(),
        };
        let started = Runner::start(writer, parts).map_err(|error| error.to_string());
        let (runner, started) = started?;
        let talks = Talks::new(runner);
        let broker = Broker::new(acz_broker::Parts {
            books: talks.clone(),
            data: here.data.clone(),
            config: UserConfig::default(),
            limits: settings.push.clone(),
        });
        let pushes = broker.and_then(|broker| Pushes::start(broker, started.kind));
        let pushes = pushes.map_err(|error| format!("pushの仲介を始められない: {error}"))?;
        let desk = Self {
            here: here.clone(),
            keys,
            talks,
            pushes,
            reader,
        };
        Ok((desk, started))
    }

    pub fn read<T>(
        &self,
        read: impl FnOnce(&Reader) -> Result<T, TurnError>,
    ) -> Result<T, TurnError> {
        read(&self.reader.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn connectors(programs: &Programs) -> HashMap<String, Arc<dyn Connector>> {
    let written = |program: &Option<PathBuf>| {
        let program = program.as_ref();
        program.map(|program| program.to_string_lossy().into_owned())
    };
    let claude = written(&programs.claude).unwrap_or("claude".into());
    let agy = written(&programs.agy).unwrap_or("agy".into());
    let claude = ClaudeConnector::new(claude, Default::default());
    // 書いていなければ、`PATH` の次に、アプリの中も探す
    let codex = CodexConnector::new(written(&programs.codex), Default::default());
    let agy = AgyConnector::new(agy, Default::default());
    let all: [(&str, Arc<dyn Connector>); 3] = [
        ("claude", Arc::new(claude)),
        ("codex", Arc::new(codex)),
        ("agy", Arc::new(agy)),
    ];
    all.map(|(name, connector)| (name.to_string(), connector))
        .into()
}
