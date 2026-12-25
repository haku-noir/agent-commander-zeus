//! Claude Code との接続。
//!
//! 道具の許可は、起動の後の `initialize` で登録する `PreToolUse` のフックで受ける。利用者の設定で
//! 許可済みのものも含めて、すべての道具が届く。

mod intent;
mod reader;
mod report;
#[cfg(test)]
#[path = "../../../provider-traits/tests/support/show.rs"]
mod show;
#[cfg(test)]
mod tests;

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    Aside, AskId, Connector, How, Launch, Link, LinkProcess, NoSteer, NotOpened, OpenSpec, Out,
    ProcessId, Signal, Talk, Token, Unwritten, Verdict, Wrote, not_opened, token_text,
};
use acz_provider_traits::{ProviderError, ProviderQuotaSnapshot, TurnInput};
use serde_json::{Value, json};

use reader::{ClaudeReader, Setup};
use report::unknown_quota;

/// CLI が、フックの答えを待つ上限（秒）。過ぎた後に何が起きるかには頼らない。
/// その前に、こちらから必ず拒否で答える（[`Limits::ask`]）。
const HOOK_TIMEOUT_SECS: u64 = 24 * 60 * 60;
const INITIALIZE: &str = "acz-initialize";
const INITIALIZE_LIMIT: Duration = Duration::from_secs(60);

/// 待つ上限。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 許可の答え。過ぎたら拒否で答える。CLI の側の上限（24 時間）より短くする。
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

pub struct ClaudeConnector {
    program: String,
    limits: Limits,
    /// 利用枠はアカウントのものなので、会話をまたいで持つ。
    quota: Arc<Mutex<ProviderQuotaSnapshot>>,
}

impl ClaudeConnector {
    pub fn new(program: impl Into<String>, limits: Limits) -> Self {
        Self {
            program: program.into(),
            limits,
            quota: Arc::new(Mutex::new(unknown_quota())),
        }
    }
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

/// 入力を、メッセージの中身にする。画像があれば、画像のブロックを文章の前に並べる。
fn content_of(input: &TurnInput) -> Result<Value, ProviderError> {
    if input.attachments.is_empty() {
        return Ok(json!(input.text));
    }
    let mut blocks = Vec::with_capacity(input.attachments.len() + 1);
    let mut text = input.text.clone();
    for (file, body) in input.files() {
        file.append_hint(&mut text);
        if file.is_image() || (file.is_pdf() && file.fits(20 * 1024 * 1024)) {
            let kind = if file.is_image() { "image" } else { "document" };
            blocks.push(json!({"type":kind,"source":{"type":"base64","media_type":file.mime,"data":file.read_base64()?}}));
        } else if let Some(body) = body {
            blocks.push(json!({"type":"document","title":file.filename,"source":{"type":"text","media_type":"text/plain","data":body}}));
        }
    }
    blocks.push(json!({"type":"text","text":text}));
    Ok(Value::Array(blocks))
}

/// 起動の引数。利用者の設定に任せず、毎回渡す。
fn launch_args(spec: &OpenSpec) -> Result<Vec<String>, ProviderError> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-mode",
        "default",
        "--permission-prompts",
        "host",
        "--permission-prompt-tool",
        "stdio",
    ]
    .map(String::from)
    .into();
    let checked = |id: &str| match valid_id(id) {
        true => Ok(id.to_string()),
        false => Err(ProviderError::Protocol(
            "Claude の会話か位置の番号が正しくありません".into(),
        )),
    };
    match &spec.how {
        How::New => {}
        How::Resume { native_id } => args.extend(["--resume".into(), checked(native_id)?]),
        How::Fork { native_id, through } => args.extend([
            "--resume".into(),
            checked(native_id)?,
            "--fork-session".into(),
            "--resume-session-at".into(),
            checked(through)?,
        ]),
    }
    for (name, value) in [
        ("--model", &spec.model),
        ("--effort", &spec.effort),
        ("--append-system-prompt", &spec.instructions),
    ] {
        if let Some(value) = value {
            args.extend([name.into(), value.clone()]);
        }
    }
    Ok(args)
}

/// 利用者の設定に頼らず、すべての道具を受けるフックを登録する。
fn initialize(talk: &Talk<ClaudeReader>) -> Result<(), NotOpened> {
    let (sender, reply) = channel();
    talk.lock().wait_for(INITIALIZE, sender);
    let hook = json!({ "matcher": null, "hookCallbackIds": ["acz-pre-tool-use"],
                       "timeout": HOOK_TIMEOUT_SECS });
    let request = json!({ "type": "control_request", "request_id": INITIALIZE,
        "request": { "subtype": "initialize", "hooks": { "PreToolUse": [hook] } } });
    match talk.write(&request.to_string()) {
        Wrote::Written => {}
        other => return Err(format!("起動の要求を書けません: {other:?}").into()),
    }
    match reply.recv_timeout(INITIALIZE_LIMIT) {
        Ok(answer) => answer.map(|_| ()).map_err(NotOpened::refused),
        Err(_) => Err("起動の返事がありません".into()),
    }
}

struct ClaudeLink(Arc<Talk<ClaudeReader>>);

impl ClaudeLink {
    fn write_input(&self, token: Token, content: &Value, priority: Option<&str>) -> Wrote {
        let mut line = json!({ "type": "user", "uuid": token_text(token),
                               "message": { "role": "user", "content": content } });
        if let Some(priority) = priority {
            line["priority"] = json!(priority);
        }
        let wrote = self.0.write(&line.to_string());
        if matches!(wrote, Wrote::NotWritten(_)) {
            self.0.lock().withdraw(token);
        }
        wrote
    }
}

impl Drop for ClaudeLink {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn content(input: &TurnInput) -> Result<Value, Unwritten> {
    content_of(input).map_err(|error| Unwritten::BadInput(error.to_string()))
}

impl Link for ClaudeLink {
    fn process(&self) -> ProcessId {
        self.0.id()
    }

    fn send(&self, token: Token, input: &TurnInput) -> Wrote {
        let content = match content(input) {
            Ok(content) => content,
            Err(why) => return Wrote::NotWritten(why),
        };
        let admitted = self.0.lock().admit(token);
        match admitted {
            // 自分から始まった応答の最中。混ざらないように、その後に回す。
            Ok(true) => self.write_input(token, &content, Some("later")),
            Ok(false) => self.write_input(token, &content, None),
            Err(why) => Wrote::NotWritten(why),
        }
    }

    fn no_steer(&self) -> Option<NoSteer> {
        None
    }

    fn steer(&self, token: Token, input: &TurnInput) -> Wrote {
        let content = match content(input) {
            Ok(content) => content,
            Err(why) => return Wrote::NotWritten(why),
        };
        let admitted = self.0.lock().admit_steer(token);
        match admitted {
            Ok(()) => self.write_input(token, &content, Some("next")),
            Err(why) => Wrote::NotWritten(why),
        }
    }

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote {
        let doors = self.0.lock().answer_ask(ask, &verdict);
        let Some(doors) = doors else {
            return Wrote::NotWritten(Unwritten::NotAsked);
        };
        let mut wrote = Wrote::Written;
        for door in doors {
            let one = self.0.write(&door.reply(&verdict));
            if wrote == Wrote::Written {
                wrote = one;
            }
        }
        wrote
    }

    fn interrupt(&self) -> Wrote {
        if let Err(why) = self.0.lock().interrupt(Instant::now()) {
            return Wrote::NotWritten(why);
        }
        let request = json!({ "type": "control_request", "request_id": "acz-interrupt",
                              "request": { "subtype": "interrupt" } });
        let wrote = self.0.write(&request.to_string());
        self.0.act(ClaudeReader::give_up_asks);
        wrote
    }

    fn close(&self) {
        self.0.close();
    }
}

impl Connector for ClaudeConnector {
    fn interrupt_limit(&self) -> Duration {
        self.limits.interrupt
    }

    /// CLI に、枠だけを読む口がない。
    fn read_quota(&self, _: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>> {
        None
    }

    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let args = launch_args(&spec)?;
        let how = spec.how.clone();
        let (process, lines) = LinkProcess::spawn(&Launch {
            program: &self.program,
            args: &args,
            cwd: &spec.cwd,
            env: &spec.env,
            write_limit: self.limits.write,
        })?;
        let reader = ClaudeReader::new(Setup {
            new_token: spec.new_token,
            env: spec.env,
            effort: spec.effort,
            parent: match how.clone() {
                How::Fork { native_id, .. } => Some(native_id),
                _ => None,
            },
            quota: self.quota.clone(),
            ask_limit: self.limits.ask,
            interrupt_limit: self.limits.interrupt,
        });
        let (talk, signals) = Talk::start(process, lines, reader);
        let link = ClaudeLink(talk.clone());
        if let Err(why) = initialize(&talk) {
            talk.close();
            return Err(not_opened(why, &how, &signals));
        }
        // 知らせが来るのは、変わったときだけ。始めは何も残っていないことを、先に伝える
        talk.act(|reader| {
            let mut out = Out::default();
            reader.tell_left(&mut out);
            out
        });
        Ok((Arc::new(link), signals))
    }
}
