//! Claude Code との接続。
//!
//! 道具の許可は、起動の後の `initialize` で登録する `PreToolUse` のフックで受ける。利用者の設定で
//! 許可済みのものも含めて、すべての道具が届く。

mod reader;
#[cfg(test)]
mod show;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    AskId, Connector, Heard, How, Launch, Link, LinkProcess, OpenSpec, ProcessId, Signal, Token,
    Unwritten, Verdict, Wrote, token_text,
};
use acz_provider_traits::{ProviderError, ProviderQuotaSnapshot, TurnInput};
use serde_json::{Value, json};

use crate::{content_of, unknown_quota, valid_id};
use reader::{Out, Reader, Setup};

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

type Reply = Result<(), String>;

struct Inner {
    reader: Reader,
    signals: Sender<Signal>,
    /// 返事を待っている、こちらからの要求。
    waiting: HashMap<String, Sender<Reply>>,
    over: bool,
}

struct Session {
    process: LinkProcess,
    inner: Mutex<Inner>,
    /// 期限が変わったか、終わった。
    changed: Condvar,
}

impl Session {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 合図を渡してから鍵を放し、CLI への返事を書く。
    ///
    /// 鍵を持ったまま渡すので、終わりを伝えた後の差し込みは、必ず断られる。
    fn perform(&self, mut inner: MutexGuard<'_, Inner>, out: Out) {
        for signal in out.signals {
            inner.over |= matches!(signal, Signal::Exited { .. });
            // 受け取る側がいなくても、読み続ける。
            let _ = inner.signals.send(signal);
        }
        drop(inner);
        self.changed.notify_all();
        for reply in out.replies {
            // 書けないのは、CLI が終わったか、読まなくなったとき。
            let _ = self.process.write(&reply);
        }
        if out.close {
            self.process.close();
        }
    }

    fn hear(&self, heard: Heard) {
        let mut inner = self.lock();
        let out = match heard {
            Heard::Line(line) => {
                if line.contains("control_response") {
                    inner.answered(&line);
                }
                inner.reader.line(&line, Instant::now())
            }
            Heard::Exit(exit) => {
                inner.waiting.clear();
                inner.reader.exit(exit)
            }
        };
        self.perform(inner, out);
    }

    /// 期限の来たものを片付ける。
    fn watch_time(&self) {
        let mut inner = self.lock();
        while !inner.over {
            let now = Instant::now();
            match inner.reader.next_deadline() {
                Some(until) if until <= now => {
                    let out = inner.reader.tick(now);
                    self.perform(inner, out);
                    inner = self.lock();
                }
                Some(until) => {
                    let waited = self.changed.wait_timeout(inner, until - now);
                    inner = waited.unwrap_or_else(|p| p.into_inner()).0;
                }
                None => {
                    let waited = self.changed.wait(inner);
                    inner = waited.unwrap_or_else(|p| p.into_inner());
                }
            }
        }
    }

    /// 利用者の設定に頼らず、すべての道具を受けるフックを登録する。
    fn initialize(&self) -> Reply {
        let (sender, reply) = channel();
        self.lock().waiting.insert(INITIALIZE.into(), sender);
        let hook = json!({ "matcher": null, "hookCallbackIds": ["acz-pre-tool-use"],
                           "timeout": HOOK_TIMEOUT_SECS });
        let request = json!({ "type": "control_request", "request_id": INITIALIZE,
            "request": { "subtype": "initialize", "hooks": { "PreToolUse": [hook] } } });
        match self.process.write(&request.to_string()) {
            Wrote::Written => {}
            other => return Err(format!("起動の要求を書けません: {other:?}")),
        }
        reply
            .recv_timeout(INITIALIZE_LIMIT)
            .unwrap_or_else(|_| Err("起動の返事がありません".into()))
    }

    fn write_input(&self, token: Token, content: &Value, priority: Option<&str>) -> Wrote {
        let mut line = json!({ "type": "user", "uuid": token_text(token),
                               "message": { "role": "user", "content": content } });
        if let Some(priority) = priority {
            line["priority"] = json!(priority);
        }
        let wrote = self.process.write(&line.to_string());
        if matches!(wrote, Wrote::NotWritten(_)) {
            self.lock().reader.withdraw(token);
        }
        wrote
    }
}

impl Inner {
    fn answered(&mut self, line: &str) {
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let response = &line["response"];
        let id = response["request_id"].as_str().unwrap_or_default();
        if line["type"] == "control_response"
            && let Some(waiting) = self.waiting.remove(id)
        {
            let _ = waiting.send(match response["subtype"] == "success" {
                true => Ok(()),
                false => Err(format!("起動の要求を断られました: {}", response["error"])),
            });
        }
    }
}

struct ClaudeLink(Arc<Session>);

impl Drop for ClaudeLink {
    fn drop(&mut self) {
        self.0.process.close();
    }
}

fn content(input: &TurnInput) -> Result<Value, Unwritten> {
    content_of(input).map_err(|error| Unwritten::BadInput(error.to_string()))
}

impl Link for ClaudeLink {
    fn process(&self) -> ProcessId {
        self.0.process.id()
    }

    fn send(&self, token: Token, input: &TurnInput) -> Wrote {
        let content = match content(input) {
            Ok(content) => content,
            Err(why) => return Wrote::NotWritten(why),
        };
        let admitted = self.0.lock().reader.admit(token);
        match admitted {
            // 自分から始まった応答の最中。混ざらないように、その後に回す。
            Ok(true) => self.0.write_input(token, &content, Some("later")),
            Ok(false) => self.0.write_input(token, &content, None),
            Err(why) => Wrote::NotWritten(why),
        }
    }

    fn steer(&self, token: Token, input: &TurnInput) -> Wrote {
        let content = match content(input) {
            Ok(content) => content,
            Err(why) => return Wrote::NotWritten(why),
        };
        let admitted = self.0.lock().reader.admit_steer(token);
        match admitted {
            Ok(()) => self.0.write_input(token, &content, Some("next")),
            Err(why) => Wrote::NotWritten(why),
        }
    }

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote {
        let doors = self.0.lock().reader.answer_ask(ask, &verdict);
        let Some(doors) = doors else {
            return Wrote::NotWritten(Unwritten::NotAsked);
        };
        let mut wrote = Wrote::Written;
        for door in doors {
            let one = self.0.process.write(&door.reply(&verdict));
            if wrote == Wrote::Written {
                wrote = one;
            }
        }
        wrote
    }

    fn interrupt(&self) -> Wrote {
        if let Err(why) = self.0.lock().reader.interrupt(Instant::now()) {
            return Wrote::NotWritten(why);
        }
        self.0.changed.notify_all();
        let request = json!({ "type": "control_request", "request_id": "acz-interrupt",
                              "request": { "subtype": "interrupt" } });
        self.0.process.write(&request.to_string())
    }

    fn close(&self) {
        self.0.process.close();
    }
}

impl Connector for ClaudeConnector {
    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let args = launch_args(&spec)?;
        let (process, lines) = LinkProcess::spawn(&Launch {
            program: &self.program,
            args: &args,
            cwd: &spec.cwd,
            env: &spec.env,
            write_limit: self.limits.write,
        })?;
        let reader = Reader::new(Setup {
            new_token: spec.new_token,
            env: spec.env,
            effort: spec.effort,
            parent: match spec.how {
                How::Fork { native_id, .. } => Some(native_id),
                _ => None,
            },
            quota: self.quota.clone(),
            ask_limit: self.limits.ask,
            interrupt_limit: self.limits.interrupt,
        });
        let (signals, received) = channel();
        let session = Arc::new(Session {
            process,
            inner: Mutex::new(Inner {
                reader,
                signals,
                waiting: HashMap::new(),
                over: false,
            }),
            changed: Condvar::new(),
        });
        let link = ClaudeLink(session.clone());
        let hearing = session.clone();
        lines.start(move |heard| hearing.hear(heard));
        let watching = session.clone();
        std::thread::spawn(move || watching.watch_time());

        if let Err(why) = session.initialize() {
            session.process.close();
            // 起動できないわけは、標準エラーに出ていることが多い。
            let exit = received.iter().find_map(|signal| match signal {
                Signal::Exited { code, stderr, .. } => Some((code, stderr)),
                _ => None,
            });
            let (code, stderr) = exit.unwrap_or_default();
            return Err(ProviderError::Spawn(format!(
                "{why}（終了コード {code:?}）\n{stderr}"
            )));
        }
        Ok((Arc::new(link), received))
    }
}
