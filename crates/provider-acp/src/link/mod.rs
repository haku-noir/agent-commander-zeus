//! agy（ACP で話すエージェント）との接続。
//!
//! 始めるたびに、尋ねるモードにして、効いていることを確かめる。確かめられなければ、始めない。

mod acts;
mod intent;
mod options;
mod prompt;
mod quota;
mod reader;
#[cfg(test)]
#[path = "../../../provider-traits/tests/support/show.rs"]
mod show;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    Aside, AskId, Connector, Heard, How, Launch, Link, LinkProcess, NoSteer, NotOpened, OpenSpec,
    Out, ProcessId, Signal, Talk, Token, Unwritten, Verdict, Wrote, not_opened,
};
use acz_provider_traits::{ProviderError, ProviderQuotaSnapshot, TurnInput};
use serde_json::{Value, json};

use options::{ConfigOption, ConfigOptions};
use prompt::prompt_of;
use quota::quota_windows_of_usage;
use reader::{ASKING, AcpReader, Call, Setup, mode_of};

/// このクライアントが話せる ACP の版。新しい順。
const SUPPORTED_PROTOCOL_VERSIONS: &[i64] = &[1];

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

// 古い agy は session/fork を宣言していても、途中の位置を無視する。
fn supports_point(provider: &str, init: &Value) -> bool {
    let caps = &init["agentCapabilities"];
    let Some(version) = init["agentInfo"]["version"].as_str() else {
        return false;
    };
    let Ok(numbers) = version
        .trim_start_matches('v')
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    provider == "agy"
        && numbers.len() == 3
        && numbers.as_slice() >= &[1, 5, 28][..]
        && caps["sessionCapabilities"]["fork"].is_object()
        && caps["loadSession"] == true
}

/// 会話を開くまでの、返事 1 つを待つ上限。
const OPEN_LIMIT: Duration = Duration::from_secs(60);
/// 利用枠を出すコマンドの、上限の時間と、出力の大きさ。
const USAGE_LIMIT: Duration = Duration::from_secs(20);
const USAGE_BYTES: usize = 256 * 1024;

/// 待つ上限。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 許可の答え。過ぎたら拒否で答える。
    pub ask: Duration,
    /// 中断の結果。過ぎたらプロセスを止める。
    pub interrupt: Duration,
    /// 1 行の書き込み。
    pub write: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ask: Duration::from_secs(23 * 60 * 60),
            interrupt: Duration::from_secs(10),
            write: Duration::from_secs(30),
        }
    }
}

pub struct AgyConnector {
    program: String,
    limits: Limits,
}

impl AgyConnector {
    pub fn new(program: impl Into<String>, limits: Limits) -> Self {
        Self {
            program: program.into(),
            limits,
        }
    }
}

/// エージェントが受け取れる入力の形。
#[derive(Clone, Copy, Default)]
struct Accepts {
    images: bool,
    audio: bool,
    embedded: bool,
}

struct AgyLink {
    talk: Arc<Talk<AcpReader>>,
    accepts: Accepts,
}

impl Drop for AgyLink {
    fn drop(&mut self) {
        self.talk.close();
    }
}

impl Link for AgyLink {
    fn process(&self) -> ProcessId {
        self.talk.id()
    }

    fn send(&self, token: Token, input: &TurnInput) -> Wrote {
        let Accepts {
            images,
            audio,
            embedded,
        } = self.accepts;
        let prompt = match prompt_of(input, images, audio, embedded) {
            Ok(blocks) => Value::Array(blocks),
            Err(error) => return Wrote::NotWritten(Unwritten::BadInput(error.to_string())),
        };
        let made = self.talk.lock().prompt(token, prompt);
        let (id, line) = match made {
            Ok(made) => made,
            Err(why) => return Wrote::NotWritten(why),
        };
        let wrote = self.talk.write(&line);
        if matches!(wrote, Wrote::NotWritten(_)) {
            self.talk.lock().withdraw(id);
        }
        wrote
    }

    fn no_steer(&self) -> Option<NoSteer> {
        Some(NoSteer::Unsupported)
    }

    /// 差し込みの口がない。二つ目の入力を送ると、一つ目の完了が先に返る。
    fn steer(&self, _token: Token, _input: &TurnInput) -> Wrote {
        Wrote::NotWritten(Unwritten::Unsupported)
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
            Ok(line) => self.talk.write(&line),
            Err(why) => return Wrote::NotWritten(why),
        };
        self.talk.act(AcpReader::give_up_asks);
        wrote
    }

    fn close(&self) {
        self.talk.close();
    }
}

/// 会話を開くまでの要求。返事を待つ。
fn call(talk: &Talk<AcpReader>, method: &str, params: Value) -> Result<Value, NotOpened> {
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

/// 会話を開くか、続けるか、分ける。返すのは、会話の番号と、今の設定。
fn open_session(
    talk: &Talk<AcpReader>,
    spec: &OpenSpec,
    greeted: &Value,
) -> Result<(String, Value), NotOpened> {
    let mut place = json!({ "cwd": spec.cwd, "mcpServers": [] });
    if let Some(text) = &spec.instructions {
        // 渡しても効かない版では、守ることが伝わらない。
        let can = &greeted["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"];
        if *can != true {
            return Err("この版の agy は、指示欄に対応していません".into());
        }
        place["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": text } } });
    }
    let load = |id: &str| {
        let mut params = place.clone();
        params["sessionId"] = json!(id);
        call(talk, "session/load", params)
    };
    let id_of = |created: &Value| {
        let id = created["sessionId"].as_str().unwrap_or_default().trim();
        match id.is_empty() {
            true => Err(NotOpened::from("会話の番号が返りませんでした")),
            false => Ok(id.to_string()),
        }
    };
    match &spec.how {
        How::New => {
            let created = call(talk, "session/new", place)?;
            Ok((id_of(&created)?, created))
        }
        How::Resume { .. } if greeted["agentCapabilities"]["loadSession"] != true => {
            Err(NotOpened::refused("この版の agy は、会話を再開できません"))
        }
        How::Resume { native_id } => Ok((native_id.clone(), load(native_id)?)),
        How::Fork { native_id, through } => {
            if !supports_point("agy", greeted) {
                return Err("この版の agy は、位置を決めて分岐できません".into());
            }
            let mut params = json!({ "sessionId": native_id, "cwd": spec.cwd, "mcpServers": [] });
            params["_meta"] = json!({ "jetbrains": { "air": { "fork": {
                "version": 1, "messageId": through } } } });
            let id = id_of(&call(talk, "session/fork", params)?)?;
            if id == *native_id {
                return Err("分岐した会話の番号が、元と同じです".into());
            }
            // 位置を無視して最後まで写す版がある。流し直される会話の終わりで確かめる。
            let loaded = load(&id)?;
            if talk.lock().replayed() != Some(through) {
                return Err("分岐した会話の終わりが、決めた位置と違います".into());
            }
            Ok((id, loaded))
        }
    }
}

/// 設定の選択肢を選ぶ。
fn choose(talk: &Talk<AcpReader>, id: &str, option: &str, value: &str) -> Result<Value, NotOpened> {
    let params = json!({ "sessionId": id, "configId": option, "value": value });
    call(talk, "session/set_config_option", params)
}

/// 挨拶から、会話が開いて、尋ねるモードになっていると確かめるまで。
fn greet(talk: &Talk<AcpReader>, spec: &OpenSpec) -> Result<Accepts, NotOpened> {
    let greeted = call(
        talk,
        "initialize",
        json!({ "protocolVersion": SUPPORTED_PROTOCOL_VERSIONS[0],
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "acz", "version": env!("CARGO_PKG_VERSION") } }),
    )?;
    let version = greeted["protocolVersion"].as_i64().unwrap_or(-1);
    if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
        return Err(format!("ACP の版 {version} には対応していません").into());
    }
    let (id, opened) = open_session(talk, spec, &greeted)?;

    // 利用者の設定が何でも、尋ねるモードにする。後に届く知らせと比べるので、最初に決める。
    let set = choose(talk, &id, "mode", ASKING)?;
    if mode_of(&set) != Some(ASKING) {
        return Err("agy を、尋ねるモードにできません".into());
    }
    let mut options = ConfigOptions::of(&set["configOptions"]);
    if options == ConfigOptions::default() {
        options = ConfigOptions::of(&opened["configOptions"]);
    }
    let mut warnings = Vec::new();
    for (what, wanted) in [("モデル", &spec.model), ("努力度", &spec.effort)] {
        let Some(wanted) = wanted else { continue };
        let option = match what {
            "モデル" => &options.model,
            _ => &options.effort,
        };
        let found: Option<(&ConfigOption, &str)> = option
            .as_ref()
            .and_then(|option| Some((option, option.resolve(wanted)?)));
        let Some((option, value)) = found else {
            warnings.push(format!("{what}の選択肢に {wanted} がありません"));
            continue;
        };
        let set = choose(talk, &id, &option.id, value)?;
        // モデルを替えると、モードが変わる版があっても、見落とさない。
        if mode_of(&set) != Some(ASKING) {
            return Err(format!("{what}を決めた後に、尋ねるモードでなくなりました").into());
        }
        options = ConfigOptions::of(&set["configOptions"]);
    }
    let signal = talk.lock().opened(id, &options);
    talk.tell(signal);
    for message in warnings {
        talk.tell(Signal::Warning { message });
    }
    let can = &greeted["agentCapabilities"]["promptCapabilities"];
    Ok(Accepts {
        images: can["image"] == true,
        audio: can["audio"] == true,
        embedded: can["embeddedContext"] == true,
    })
}

/// `agy usage --json` の出力を読む。
fn usage(
    program: &str,
    aside: &Aside,
    write_limit: Duration,
) -> Result<ProviderQuotaSnapshot, ProviderError> {
    let args = ["usage".to_string(), "--json".to_string()];
    let (process, lines) = LinkProcess::spawn(&Launch {
        program,
        args: &args,
        cwd: &aside.cwd,
        env: &aside.env,
        write_limit,
    })?;
    let (heard, hearing) = channel();
    lines.start(move |one| drop(heard.send(one)));
    let until = Instant::now() + USAGE_LIMIT;
    let mut text = String::new();
    let exit = loop {
        let wait = until.saturating_duration_since(Instant::now());
        match hearing.recv_timeout(wait) {
            Ok(Heard::Line(line)) if text.len() + line.len() < USAGE_BYTES => {
                text.push_str(&line);
                text.push('\n');
            }
            Ok(Heard::Exit(exit)) => break exit,
            Ok(Heard::Line(_)) => return Err(ProviderError::Protocol("出力が大きすぎます".into())),
            Err(_) => {
                let why = "利用枠を出すコマンドが、時間内に終わりません";
                return Err(ProviderError::Transport(why.into()));
            }
        }
    };
    drop(process);
    if exit.code != Some(0) {
        let why = format!(
            "利用枠を出すコマンドが失敗しました（{:?}）\n{}",
            exit.code, exit.stderr
        );
        return Err(ProviderError::Transport(why));
    }
    let read: Value = serde_json::from_str(&text)
        .map_err(|error| ProviderError::Protocol(format!("利用枠の出力を読めません: {error}")))?;
    let windows = quota_windows_of_usage(&read);
    match windows.is_empty() {
        true => Err(ProviderError::Protocol("利用枠の値がありません".into())),
        false => Ok(ProviderQuotaSnapshot {
            provider: "agy".into(),
            windows,
            observed_at_ms: acz_provider_traits::quota::now_ms(),
            source: "usage --json".into(),
        }),
    }
}

impl Connector for AgyConnector {
    fn interrupt_limit(&self) -> Duration {
        self.limits.interrupt
    }

    /// 枠を出すコマンドを動かす。モデルは呼ばない。
    fn read_quota(&self, aside: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>> {
        Some(usage(&self.program, aside, self.limits.write))
    }

    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let (process, lines) = LinkProcess::spawn(&Launch {
            program: &self.program,
            args: &["acp".into(), "--stdio".into()],
            cwd: &spec.cwd,
            env: &spec.env,
            write_limit: self.limits.write,
        })?;
        let reader = AcpReader::new(Setup {
            env: spec.env.clone(),
            cwd: spec.cwd.to_string_lossy().into_owned(),
            ask_limit: self.limits.ask,
            interrupt_limit: self.limits.interrupt,
        });
        let (talk, signals) = Talk::start(process, lines, reader);
        let mut link = AgyLink {
            talk: talk.clone(),
            accepts: Accepts::default(),
        };
        match greet(&talk, &spec) {
            Ok(accepts) => {
                link.accepts = accepts;
                // 知らせが来るのは、変わったときだけ。始めは何も残っていないことを、先に伝える
                talk.act(|reader| {
                    let mut out = Out::default();
                    reader.tell_left(&mut out);
                    out
                });
            }
            Err(why) => {
                talk.close();
                return Err(not_opened(why, &spec.how, &signals));
            }
        }
        Ok((Arc::new(link), signals))
    }
}
