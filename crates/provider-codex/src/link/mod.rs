//! Codex との接続。
//!
//! すべてのコマンドが問い合わせに来る設定を起動のたびに渡し、効いていることを確かめてから始める。
//! 確かめられなければ、始めない。

mod acts;
mod program;
mod quota;
mod reader;
mod rollout;
mod settings;
#[cfg(test)]
#[path = "../../../provider-traits/tests/support/show.rs"]
mod show;
mod start;
#[cfg(test)]
mod tests;
mod usage;

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    Aside, AskId, Connector, How, Launch, Link, LinkProcess, NoSteer, NotOpened, OpenSpec,
    ProcessId, Signal, Talk, Token, Unwritten, Verdict, Wrote, not_opened, why_not_opened,
};
use acz_provider_traits::{ProviderError, ProviderQuotaSnapshot, TurnInput};
use serde_json::{Value, json};

use program::{on_path, resolve_program};
use quota::{QuotaBook, RATE_LIMITS_READ};
use reader::{Call, CodexReader, Setup};
use settings::Server;
use start::Start;

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

/// 会話を開くときに起動する実行ファイル。`set` は、設定の指定。
pub fn program_at(set: Option<&str>) -> Result<String, ProviderError> {
    resolve_program(
        set,
        on_path("codex"),
        acz_os_platform::find_app_package_location,
    )
}

fn user_items(input: &TurnInput) -> Vec<Value> {
    let mut text = input.text.clone();
    for (file, body) in input.files() {
        file.append_hint(&mut text);
        if let Some(body) = body {
            text.push('\n');
            text.push_str(&body);
        }
    }
    let mut items = vec![json!({"type":"text","text":text})];
    // 画像は、ファイルの場所で渡す。
    items.extend(
        input
            .attachments
            .iter()
            .filter(|file| file.is_image())
            .map(|attachment| json!({ "type": "localImage", "path": attachment.path })),
    );
    items
}

/// 会話を開くまでの、返事 1 つを待つ上限。
const OPEN_LIMIT: Duration = Duration::from_secs(60);

/// 待つ上限。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 許可の答え。過ぎたら拒否で答える。
    pub ask: Duration,
    /// 中断の結果。過ぎたらプロセスを止める。
    pub interrupt: Duration,
    /// 差し込みへの返事。過ぎたら「分からない」とする。
    pub steer: Duration,
    /// 会話の記録に、応答の終わりが書かれるまで。完了の合図は、この間だけ遅れる。
    pub record: Duration,
    /// 1 行の書き込み。
    pub write: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ask: Duration::from_secs(23 * 60 * 60),
            interrupt: Duration::from_secs(10),
            steer: Duration::from_secs(5),
            record: Duration::from_secs(1),
            write: Duration::from_secs(30),
        }
    }
}

pub struct CodexConnector {
    /// 実行ファイル。指定しなければ、PATH、次にアプリのパッケージの中を探す。
    program: Option<String>,
    limits: Limits,
    /// 利用枠はアカウントのものなので、会話をまたいで持つ。
    quota: Arc<QuotaBook>,
}

impl CodexConnector {
    pub fn new(program: Option<String>, limits: Limits) -> Self {
        Self {
            program,
            limits,
            quota: Arc::default(),
        }
    }
}

struct CodexLink {
    talk: Arc<Talk<CodexReader>>,
    /// 記録の長さを測ってから書くまでを、ほかの入力と混ぜない。
    sending: Mutex<()>,
}

impl Drop for CodexLink {
    fn drop(&mut self) {
        self.talk.close();
    }
}

impl CodexLink {
    fn write_input(&self, token: Token, made: Result<(i64, String), Unwritten>) -> Wrote {
        let (id, line) = match made {
            Ok(made) => made,
            Err(why) => return Wrote::NotWritten(why),
        };
        let wrote = self.talk.write(&line);
        if matches!(wrote, Wrote::NotWritten(_)) {
            self.talk.lock().withdraw(id, token);
        }
        wrote
    }
}

impl Link for CodexLink {
    fn process(&self) -> ProcessId {
        self.talk.id()
    }

    fn send(&self, token: Token, input: &TurnInput) -> Wrote {
        let _one = self.sending.lock().unwrap_or_else(|p| p.into_inner());
        let items = Value::Array(user_items(input));
        let rollout = self.talk.lock().rollout();
        let from = rollout.map_or(0, |path| rollout::length(&path));
        let made = self.talk.lock().start(token, items, from);
        self.write_input(token, made)
    }

    fn no_steer(&self) -> Option<NoSteer> {
        self.talk.lock().compacting.then_some(NoSteer::Compacting)
    }

    fn steer(&self, token: Token, input: &TurnInput) -> Wrote {
        let items = Value::Array(user_items(input));
        let made = self.talk.lock().steer(token, items, Instant::now());
        self.write_input(token, made)
    }

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote {
        let lines = self.talk.lock().answer(ask, &verdict);
        let Some(lines) = lines else {
            return Wrote::NotWritten(Unwritten::NotAsked);
        };
        // 途中で失敗しても、残りの問い合わせにも答える。
        let mut wrote = Wrote::Written;
        for line in lines {
            let one = self.talk.write(&line);
            if wrote == Wrote::Written {
                wrote = one;
            }
        }
        wrote
    }

    fn interrupt(&self) -> Wrote {
        let line = self.talk.lock().interrupt(Instant::now());
        let wrote = match line {
            Ok(Some(line)) => self.talk.write(&line),
            Ok(None) => Wrote::Written,
            Err(why) => return Wrote::NotWritten(why),
        };
        self.talk.act(CodexReader::give_up_asks);
        wrote
    }

    fn close(&self) {
        self.talk.close();
    }
}

/// 会話を開くまでの要求。返事を待つ。
fn call(talk: &Talk<CodexReader>, method: &str, params: Value) -> Result<Value, NotOpened> {
    let (sender, reply) = channel();
    let (_, line) = talk.lock().rpc.request(method, params, Call::Open(sender));
    match talk.write(&line) {
        Wrote::Written => {}
        other => return Err(format!("{method} を書けません: {other:?}").into()),
    }
    match reply.recv_timeout(OPEN_LIMIT) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(NotOpened::refused(format!("{method}: {}", error.message))),
        Err(_) => Err(format!("{method} の返事がありません").into()),
    }
}

/// 挨拶をする。ほかの要求は、この後でなければ断られる。
fn hello(talk: &Talk<CodexReader>) -> Result<(), NotOpened> {
    call(
        talk,
        "initialize",
        json!({ "clientInfo": { "name": "acz", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true } }),
    )?;
    let greeted = talk.lock().rpc.notify("initialized", Value::Null);
    match talk.write(&greeted) {
        Wrote::Written => Ok(()),
        other => Err(format!("initialized を書けません: {other:?}").into()),
    }
}

/// 挨拶をして、効いている設定を読む。返すのは、利用者の設定、作業フォルダの設定、引数を重ねた後の値。
///
/// 鍵が入っていることがあるので、記録にも誤りの文にも残さない。
fn read_config(talk: &Talk<CodexReader>, spec: &OpenSpec) -> Result<Value, NotOpened> {
    hello(talk)?;
    let read = json!({ "cwd": spec.cwd, "includeLayers": false });
    let mut reply = call(talk, "config/read", read)?;
    Ok(reply["config"].take())
}

/// 設定が効いていると確かめ、会話を開く。返すのは、最初の合図。
fn greet(talk: &Talk<CodexReader>, spec: &OpenSpec) -> Result<Signal, NotOpened> {
    let covered = settings::check_config(&read_config(talk, spec)?, spec)?;
    talk.lock().cover(covered)?;

    let start = match &spec.how {
        How::New => Start::New,
        How::Resume { native_id } => Start::Resume(native_id),
        How::Fork { native_id, through } => Start::Fork {
            source: native_id,
            through,
        },
    };
    let mut params = settings::thread_params(spec);
    let method = start.request(&mut params);
    let started = call(talk, method, params)?;
    start
        .validate(&started["thread"])
        .map_err(|error| error.to_string())?;
    settings::check_thread(&started, spec)?;
    if started["thread"]["id"].as_str().is_none_or(str::is_empty) {
        return Err("会話の番号が返りませんでした".into());
    }
    let resumed = spec.how != How::New;
    Ok(talk.lock().opened(&started, resumed))
}

type Opened = (Arc<Talk<CodexReader>>, Receiver<Signal>);

impl CodexConnector {
    fn launch(
        &self,
        program: &str,
        spec: &OpenSpec,
        args: &[String],
    ) -> Result<Opened, ProviderError> {
        let (process, lines) = LinkProcess::spawn(&Launch {
            program,
            args,
            cwd: &spec.cwd,
            env: &spec.env,
            write_limit: self.limits.write,
        })?;
        let wait = self.limits.record;
        let reader = CodexReader::new(Setup {
            new_token: spec.new_token.clone(),
            env: spec.env.clone(),
            effort: spec.effort.clone(),
            quota: self.quota.clone(),
            ask_limit: self.limits.ask,
            interrupt_limit: self.limits.interrupt,
            steer_limit: self.limits.steer,
            look: Box::new(move |path, thread, from, turn| {
                rollout::look(path, thread, from, turn, wait)
            }),
        });
        Ok(Talk::start(process, lines, reader))
    }

    fn program(&self) -> Result<String, ProviderError> {
        program_at(self.program.as_deref())
    }

    /// 会話を開かずに一度起動し、枠を尋ねる。
    fn ask_quota(&self, aside: &Aside) -> Result<ProviderQuotaSnapshot, ProviderError> {
        let spec = OpenSpec {
            how: How::New,
            cwd: aside.cwd.clone(),
            model: None,
            effort: None,
            instructions: None,
            env: aside.env.clone(),
            writable: Vec::new(),
            web_search: false,
            // 応答は始まらない
            new_token: Arc::new(|| Token(0)),
        };
        let (talk, signals) = self.launch(&self.program()?, &spec, &settings::args(&spec, &[]))?;
        let read = hello(&talk).and_then(|()| call(&talk, RATE_LIMITS_READ, json!({})));
        talk.close();
        let read =
            read.map_err(|why| ProviderError::Transport(why_not_opened(&why.why, &signals)))?;
        let snapshot = self
            .quota
            .absorb(&read["rateLimits"], RATE_LIMITS_READ, true);
        snapshot.ok_or_else(|| ProviderError::Protocol("利用枠の値がありません".into()))
    }

    /// 会話を開く前に、同じ引数で一度起動し、利用者の設定にある MCP の名前を調べる。
    fn servers(&self, program: &str, spec: &OpenSpec) -> Result<Vec<Server>, ProviderError> {
        let (talk, signals) = self.launch(program, spec, &settings::args(spec, &[]))?;
        let found = read_config(&talk, spec).and_then(|config| Ok(settings::servers(&config)?));
        talk.close();
        found.map_err(|why| ProviderError::Spawn(why_not_opened(&why.why, &signals)))
    }
}

impl Connector for CodexConnector {
    fn interrupt_limit(&self) -> Duration {
        self.limits.interrupt
    }

    fn read_quota(&self, aside: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>> {
        Some(self.ask_quota(aside))
    }

    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let program = self.program()?;
        // 使い回すと、後から足された MCP を見落とす。毎回調べる。
        let servers = self.servers(&program, &spec)?;
        let (talk, signals) = self.launch(&program, &spec, &settings::args(&spec, &servers))?;
        let link = CodexLink {
            talk: talk.clone(),
            sending: Mutex::default(),
        };
        match greet(&talk, &spec) {
            Ok(opened) => {
                talk.tell(opened);
                talk.act(CodexReader::begin_left);
            }
            Err(why) => {
                talk.close();
                return Err(not_opened(why, &spec.how, &signals));
            }
        }
        // 利用枠を、モデルを呼ばずに読んでおく。届かなくても困らない。
        let (_, line) = talk
            .lock()
            .rpc
            .request(RATE_LIMITS_READ, json!({}), Call::Quota);
        let _ = talk.write(&line);
        Ok((Arc::new(link), signals))
    }
}
