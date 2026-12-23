//! Codex との接続。
//!
//! すべてのコマンドが問い合わせに来る設定を起動のたびに渡し、効いていることを確かめてから始める。
//! 確かめられなければ、始めない。

mod acts;
mod reader;
mod rollout;
mod settings;
#[cfg(test)]
#[path = "../../../provider-traits/tests/support/show.rs"]
mod show;
#[cfg(test)]
mod tests;

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    AskId, Connector, How, Launch, Link, LinkProcess, OpenSpec, ProcessId, Signal, Talk, Token,
    Unwritten, Verdict, Wrote, why_not_opened,
};
use acz_provider_traits::{ProviderError, TurnInput};
use serde_json::{Value, json};

use crate::{
    CodexConfig, Launch as Start, QuotaBook, RATE_LIMITS_READ, on_path, resolve_program, user_items,
};
use reader::{Call, CodexReader, Setup};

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
        let results = lines.iter().map(|line| self.talk.write(line));
        let bad = results.filter(|wrote| *wrote != Wrote::Written).last();
        bad.unwrap_or(Wrote::Written)
    }

    fn interrupt(&self) -> Wrote {
        let line = self.talk.lock().interrupt(Instant::now());
        match line {
            Ok(Some(line)) => self.talk.write(&line),
            Ok(None) => Wrote::Written,
            Err(why) => Wrote::NotWritten(why),
        }
    }

    fn close(&self) {
        self.talk.close();
    }
}

/// 会話を開くまでの要求。返事を待つ。
fn call(talk: &Talk<CodexReader>, method: &str, params: Value) -> Result<Value, String> {
    let (sender, reply) = channel();
    let (_, line) = talk.lock().rpc.request(method, params, Call::Open(sender));
    match talk.write(&line) {
        Wrote::Written => {}
        other => return Err(format!("{method} を書けません: {other:?}")),
    }
    match reply.recv_timeout(OPEN_LIMIT) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(format!("{method}: {}", error.message)),
        Err(_) => Err(format!("{method} の返事がありません")),
    }
}

/// 挨拶から、会話が開いて設定が効いていると確かめるまで。返すのは、最初の合図。
fn greet(talk: &Talk<CodexReader>, spec: &OpenSpec) -> Result<Signal, String> {
    call(
        talk,
        "initialize",
        json!({ "clientInfo": { "name": "acz", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true } }),
    )?;
    let greeted = talk.lock().rpc.notify("initialized", Value::Null);
    if talk.write(&greeted) != Wrote::Written {
        return Err("initialized を書けません".into());
    }
    // 利用者の設定、作業フォルダの設定、引数を重ねた後の値を見る。
    let read = json!({ "cwd": spec.cwd, "includeLayers": false });
    let config = call(talk, "config/read", read)?;
    let covered = settings::check_config(&config["config"], spec)?;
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

impl Connector for CodexConnector {
    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let args = settings::args(&spec).map_err(ProviderError::Protocol)?;
        let program = resolve_program(
            &CodexConfig {
                program: self.program.clone(),
                ..CodexConfig::default()
            },
            on_path("codex"),
            acz_os_platform::find_app_package_location,
        )?;
        let (process, lines) = LinkProcess::spawn(&Launch {
            program: &program,
            args: &args,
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
        let (talk, signals) = Talk::start(process, lines, reader);
        let link = CodexLink {
            talk: talk.clone(),
            sending: Mutex::default(),
        };
        match greet(&talk, &spec) {
            Ok(opened) => talk.tell(opened),
            Err(why) => {
                talk.close();
                return Err(ProviderError::Spawn(why_not_opened(&why, &signals)));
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
