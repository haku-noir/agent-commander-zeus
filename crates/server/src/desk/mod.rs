//! 実行係（`acz-runner`）と保存（`acz-store`）で動くサーバー。
//!
//! - `run`：始める順、始め直し、止める順。`daily`：日ごとの控え。
//! - `env`：エージェントのプロセスに渡す環境変数。
//! - `scene`：会話の開き方。`handover`：渡す文章の材料。`sources`：WMHとKBPから読む口。`materials`：その中身。`now`：今の仕事を取り直す口。`rules`：「守ること」の組み立て。`first`：初めのProfile。`keys`：会話の鍵。
//! - `gate`：道具の許可の判断。10章の規則（`acz-tool-rules`）を、DBの今の設定で聞く。
//! - `shell`：Claudeのシェルの現在地。
//! - `http`：受け付けの入口。`agents`：会話からの操作の入口。`letters`：会話の間のやり取り。`others`：ほかの会話の起動、停止、様子。`places`：作業場所を作る。`screens`：画面の口。`open`：画面を開く人の確かめ。`pushes`：pushの口。`redact`：秘密を消す、端末の口。
//! - `peers`：WMHとKBPの実行ファイルを呼ぶ部品と、つないでいる製品。`actors`：担当の登録を呼ぶ係。`succeed`：担当を続ける、替える。
//! - `changes`：画面への、変わったことの知らせ。`works`：長くかかる仕事の様子。
//! - `talks`：実行係を使う、ただ一つの口。`web`：画面のファイル。

pub mod actors;
pub mod agents;
mod asks;
pub mod changes;
pub mod daily;
mod data;
mod decisions;
pub mod env;
mod erasures;
pub mod feed;
pub mod first;
mod folders;
pub mod gate;
mod handover;
mod held;
pub mod http;
pub mod keys;
mod leftovers;
mod letters;
pub mod materials;
pub mod notes;
mod now;
pub mod open;
mod others;
mod outside;
pub mod peers;
mod places;
pub mod pushes;
mod recorded;
mod redact;
pub mod reopen;
mod repeat;
pub mod reread;
mod rewind;
pub mod rules;
pub mod run;
pub mod scene;
mod screens;
pub mod setup;
mod shell;
pub mod sources;
mod succeed;
mod sweeping;
pub mod talks;
pub mod web;
mod work;
mod works;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_broker::Broker;
use acz_provider_acp::link::AgyConnector;
use acz_provider_claude::link::ClaudeConnector;
use acz_provider_codex::link::CodexConnector;
use acz_provider_traits::link::Connector;
use acz_rules::{RestartKind, ThreadId};
use acz_runner::{News, Parts, Runner};
use acz_store::{
    DataRoot, Programs, Reader, Settings, Started, StoreError, TurnError, Ulid, Writer,
};
use acz_tool_rules::SCRATCH_ENV;
use acz_workspace_git::UserConfig;

use actors::{Actors, Registrar};
use changes::Changes;
use daily::Daily;
use decisions::Decisions;
use feed::{Feeds, Rhythm};
use gate::RuleGate;
use keys::Keys;
use peers::{Connected, Peers};
use pushes::Pushes;
use reopen::Reopener;
use scene::TalkScene;
use talks::Talks;
use works::Works;

/// 使えるプロバイダの名前。接続、会話の行、会話の値で、同じ名前を使う。
pub const PROVIDERS: [&str; 3] = ["claude", "codex", "agy"];

/// 凍結したときに、開いている途中だったCLIのために、余分に待つ時間。
const OPENING: Duration = Duration::from_secs(10);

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
    /// Tailscaleの口の、ブラウザから見た場所。開いていなければ `None`
    pub remote: Option<String>,
    /// pushを、仲介役が受けられる（`acz_broker::check_equipment`）。
    pub push_broker: bool,
    /// 送る直前のフックも働く。
    pub push_hook: bool,
    /// pushをまとめて許す時間の、初めの値。
    pub push_grant: Duration,
    /// 会話が作る作業場所の、置く先の根元。`None` なら、元のリポジトリの隣。
    pub worktrees: Option<PathBuf>,
    /// つないでいる製品（`wmh`、`kbp`）。動いている間に、変わることがある。
    pub connected: Connected,
    /// WMHとKBPを呼ぶ部品。
    pub peers: Option<Peers>,
    /// WMHとKBPから、渡す材料を読む口。
    pub sources: sources::Sources,
    /// WMHに、担当を登録する口。
    pub registrar: Registrar,
}

impl Here {
    /// 会話の一時フォルダ。
    pub fn scratch(&self, who: ThreadId) -> PathBuf {
        let name = Ulid::from_number(who.0).to_string();
        self.data.sky().join("scratch").join(name)
    }

    /// 会話のプロセスに渡す、ACZの値（11章）。エージェントは、変えることも外すこともできない。会話の鍵は、開く
    /// たびに替わるので、入れない。
    ///
    /// `actor` は、会話の今の担当。会話を開くときと、許可を判断するときで、必ず同じもの（`GateFacts::actor`）を渡す。
    /// つないでいない製品には、名乗りを渡さない。
    pub fn given(
        &self,
        who: ThreadId,
        provider: &str,
        actor: Option<&str>,
    ) -> Vec<(String, String)> {
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let connected = |product| self.connected.contains(product);
        let own = || format!("acz:thread/{}", changes::thread(who));
        // WMHには、担当だけが書ける。KBPには、担当のない会話も、投入だけはできる
        let wmh = actor.filter(|_| connected("wmh")).map(String::from);
        let kbp = connected("kbp").then(|| actor.map_or_else(own, String::from));
        // 読んだものの値を書き足すファイル。どの製品にも、同じものを渡す（9章）
        let values = || format!("@{}", text(acz_store::value_file(&self.data, who)));
        // 発端。Turnが替わるたびに、中身だけが替わる
        let source = || format!("@{}", text(acz_store::source_file(&self.data, who)));
        let names = [
            ("WMH_ACTOR", wmh),
            ("KBP_ACTOR", kbp),
            ("ACZ_AI", Some(values())),
            ("WMH_AI", connected("wmh").then(values)),
            ("KBP_AI", connected("kbp").then(values)),
            ("WMH_SOURCE", connected("wmh").then(source)),
            ("KBP_SOURCE", connected("kbp").then(source)),
        ];
        let names = names
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_string(), value?)));
        let peers = [("wmh", "WMH"), ("kbp", "KBP")].into_iter();
        let places = peers
            .filter(|(name, _)| connected(name))
            .flat_map(|(_, ours)| {
                [
                    (format!("{ours}_FOR"), format!("ai:{provider}")),
                    (format!("{ours}_SPACE"), "main".into()),
                    (format!("{ours}_DATA"), text(self.data.path().into())),
                    (format!("{ours}_CONFIG"), text(self.config.clone())),
                ]
            });
        let fixed = [
            (acz_cli::ENV_URL, self.url.clone()),
            ("ACZ_FOR", format!("ai:{provider}")),
            ("ACZ_DATA", text(self.data.path().into())),
            ("ACZ_CONFIG", text(self.config.clone())),
            (SCRATCH_ENV, text(self.scratch(who))),
        ];
        let fixed = fixed.map(|(name, value)| (name.to_string(), value));
        fixed.into_iter().chain(names).chain(places).collect()
    }
}

/// 実行係を一度始めてから終えるまでの、一そろい。始め直すたびに、作り直す。
pub struct Desk {
    pub here: Here,
    pub keys: Keys,
    pub talks: Talks,
    pub actors: Actors,
    decisions: Decisions,
    /// 「あなたの番」を、最後に読めたとき
    last_turns: outside::Last,
    pub feeds: Feeds,
    pub reopener: Reopener,
    pub pushes: Pushes,
    pub links: open::Codes,
    pub tickets: open::Codes,
    pub numbers: open::Numbers,
    pub changes: Changes,
    pub daily: Daily,
    pub works: Works,
    erasures: erasures::Erasures,
    /// 凍結で、会話の応答とCLIが終わるのを待つ上限。
    pub halting: Duration,
    /// 始めたときの様子。
    pub started: RestartKind,
    /// プロバイダのCLIを確かめるときの、実行ファイルと `PATH`。
    pub(crate) tools: screens::providers::Tools,
    /// 最後に使った時刻を、DBに書いた時。
    browsers: Mutex<HashMap<Ulid, Instant>>,
    /// 画面のために読む口。許可の判断と会話の準備は、それぞれ別の口を使う。
    reader: Mutex<Reader>,
    /// 捨てると、片付けの係が終わる
    _sweeper: sweeping::Sweeper,
}

impl Desk {
    /// 残ったプロセスを止め、後始末をして始める。始めた時から、待ちのTurnを送り得る。
    ///
    /// `news` は、実行係のスレッドで呼ばれる。待たずに返す。
    pub fn open(
        here: &Here,
        shared: &scene::Shared,
        settings: &Settings,
        mut writer: Writer,
        news: impl Fn(News) + Send + Sync + 'static,
    ) -> Result<(Self, Started), String> {
        // 見られないものも、残っているとみなす
        let there = |path: &str| match Path::new(path).symlink_metadata() {
            Ok(_) => true,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        };
        let settled = writer.settle_worktrees(there);
        settled.map_err(|error| format!("作りかけの作業場所を片付けられない: {error}"))?;
        sweeping::sweep(&mut writer);
        let read = || Reader::open(&here.data).map_err(|error| error.to_string());
        let keys = Keys::default();
        let changes = Changes::default();
        let daily = Daily::new(changes.clone(), Arc::new(acz_store::local_day));
        let scene = TalkScene::new(here.clone(), shared.clone(), read()?, keys.clone());
        let reopener = Reopener::new(here.peers.clone());
        let scene = scene
            .with_daily(daily.clone())
            .with_reopener(reopener.clone(), settings.intervals.prepare_wait);
        let gate = RuleGate::new(here.clone(), read()?);
        let reader = Mutex::new(read()?);
        let telling = changes.clone();
        // Turnが終わったら、何を待っているかを尋ねる
        let (feeds, waking) = Feeds::new();
        let feeding = feeds.clone();
        let told = move |one: News| {
            telling.hear(&one);
            if matches!(one, News::Changed { .. } | News::Linked { now: None, .. }) {
                feeding.wake();
            }
            news(one);
        };
        let parts = Parts {
            connectors: connectors(&settings.programs),
            scene: Arc::new(scene),
            gate: Arc::new(gate),
            news: Box::new(told),
            waits: settings.into(),
        };
        let started = Runner::start(writer, parts).map_err(|error| error.to_string());
        let (runner, started) = started?;
        let talks = Talks::new(runner, changes.clone());
        let sweeper = sweeping::Sweeper::start(talks.users(), here.data.clone());
        let sweeper = sweeper.map_err(|error| format!("添付の片付けを始められない: {error}"))?;
        daily.attach(talks.users());
        if let Some(peers) = &here.peers {
            daily.join_with(peers.clone(), here.data.clone());
        }
        reopener.attach(talks.users());
        // つないでいなければ、待っている登録もない。動いている間につなぐこともある
        let actors = Actors::start(here.registrar.clone(), talks.clone(), read()?)?;
        let decisions = Decisions::start(here.peers.as_ref(), &talks, read)?;
        let rhythm = Rhythm {
            viewing: settings.intervals.changes_viewing,
            waiting: settings.intervals.changes_waiting,
        };
        waking.start(here.peers.as_ref(), &talks, &reopener, rhythm, read)?;
        let broker = Broker::new(acz_broker::Parts {
            books: talks.clone(),
            data: here.data.clone(),
            config: UserConfig::default(),
            limits: settings.push.clone(),
        });
        let pushes = broker.and_then(|broker| {
            broker.mend_frozen();
            Pushes::start(broker, started.kind)
        });
        let pushes = pushes.map_err(|error| format!("pushの仲介を始められない: {error}"))?;
        let desk = Self {
            here: here.clone(),
            keys,
            talks,
            actors,
            decisions,
            last_turns: outside::Last::default(),
            feeds,
            reopener,
            pushes,
            links: open::Codes::links(),
            tickets: open::Codes::tickets(),
            numbers: open::Numbers::default(),
            works: Works::new(changes.clone()),
            erasures: erasures::Erasures::default(),
            changes,
            daily,
            _sweeper: sweeper,
            halting: {
                let process = &settings.process;
                process.stop_limit + process.keep_after_answer + process.exit_limit + OPENING
            },
            started: started.kind,
            tools: screens::providers::Tools {
                programs: settings.programs.clone(),
                path: shared.path.clone(),
            },
            browsers: Mutex::default(),
            reader,
        };
        desk.tell_unfinished_erasures();
        Ok((desk, started))
    }

    /// ブラウザを使ったことを残す。呼び出しのたびには書かず、待たせない。
    pub fn used(self: &Arc<Self>, browser: Ulid) {
        const EVERY: Duration = Duration::from_secs(10 * 60);
        let now = Instant::now();
        let mut browsers = self.browsers.lock().unwrap_or_else(PoisonError::into_inner);
        let known = browsers.get(&browser);
        if known.is_some_and(|at| now.duration_since(*at) < EVERY) {
            return;
        }
        browsers.insert(browser, now);
        let desk = self.clone();
        tokio::task::spawn_blocking(move || {
            let save = |runner: &Runner| runner.save(|writer| writer.use_browser(browser));
            // 残せなくても、使える。次の時に、もう一度書く
            let _ = desk.talks.ask(save);
        });
    }

    /// 値の計算のような、長くかかる読み取り。別に開くので、画面を待たせない。
    pub fn read_apart<T, E: From<StoreError>>(
        &self,
        read: impl FnOnce(&Reader) -> Result<T, E>,
    ) -> Result<T, E> {
        read(&Reader::open(&self.here.data)?)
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
    let all: [Arc<dyn Connector>; 3] = [Arc::new(claude), Arc::new(codex), Arc::new(agy)];
    let names = PROVIDERS.map(String::from);
    names.into_iter().zip(all).collect()
}
