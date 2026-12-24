//! 接続を包み、プロバイダに届いたものと、返ってきたものを、落ちても残る記録に書く。決めた所で待たせる。

use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acz_os_platform::process_started_at;
use acz_provider_traits::link::{
    Aside, AskId, Connector, Item, Link, NoSteer, OpenSpec, ProcessId, Signal, SteerAnswer, Token,
    Verdict, Wrote,
};
use acz_provider_traits::{ProviderError, ProviderQuotaSnapshot, TurnInput};
use serde_json::{Value, json};

use super::halt::{Halt, Log, body_command};

/// どの会話のための接続かを、環境変数で渡す。
pub const TALK: &str = "ACZ_TEST_TALK";

pub struct Watched {
    inner: Arc<dyn Connector>,
    halt: Halt,
    log: Log,
    /// 接続ごとに、本物のプロセスを一つ動かす。**組に入れないので、実行係が落ちても残る。** 残ったものを
    /// 止めてから次を開くことを、WindowsのOSの助けなしで確かめるため。
    bodies: Option<PathBuf>,
}

impl Watched {
    pub fn new(inner: Arc<dyn Connector>, halt: &Halt, bodies: bool) -> Self {
        let log = halt.log().clone();
        Self {
            inner,
            halt: halt.clone(),
            bodies: bodies.then(|| log.dir().into()),
            log,
        }
    }
}

fn text(token: Token) -> String {
    acz_provider_traits::link::token_text(token)
}

struct Body {
    id: ProcessId,
    child: Child,
}

impl Body {
    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Around {
    inner: Arc<dyn Link>,
    halt: Halt,
    log: Log,
    talk: String,
    id: ProcessId,
    body: Arc<Mutex<Option<Body>>>,
}

fn end(body: &Mutex<Option<Body>>) {
    if let Some(mut body) = body.lock().unwrap().take() {
        body.end();
    }
}

impl Connector for Watched {
    fn interrupt_limit(&self) -> Duration {
        self.inner.interrupt_limit()
    }

    fn read_quota(&self, aside: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>> {
        self.halt.at("quota");
        self.inner.read_quota(aside)
    }

    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let talk = spec.env.iter().find(|(name, _)| *name == TALK);
        let talk = talk.map(|(_, talk)| talk.to_string()).unwrap();
        self.halt.at("open:before");
        for old in self.log.all("open").iter().filter(|o| o["talk"] == *talk) {
            let pid = old["pid"].as_u64().unwrap() as u32;
            if process_started_at(pid) == old["started"].as_i64() {
                self.log.add(&json!({ "overlap": old }));
            }
        }
        let how = format!("{:?}", spec.how);
        let (inner, signals) = self.inner.open(spec)?;
        let body = self.bodies.as_ref().map(|dir| {
            let child = body_command(dir).spawn().unwrap();
            let started = process_started_at(child.id()).unwrap();
            let pid = child.id();
            let id = ProcessId { pid, started };
            Body { id, child }
        });
        let id = body
            .as_ref()
            .map_or_else(|| inner.process(), |body| body.id);
        let opened = json!({ "open": how, "talk": talk, "pid": id.pid, "started": id.started });
        self.log.add(&opened);
        let around = Around {
            inner,
            halt: self.halt.clone(),
            log: self.log.clone(),
            talk,
            id,
            body: Arc::new(Mutex::new(body)),
        };
        let heard = around.relay(signals);
        self.halt.at("open:after");
        Ok((Arc::new(around), heard))
    }
}

/// 記録に書くことと、待たせる所の名前。
fn heard(signal: &Signal) -> (&'static str, Option<Value>) {
    match signal {
        Signal::Opened { .. } => ("opened", None),
        Signal::Began { token } => ("began", Some(json!({ "read": [text(*token)] }))),
        Signal::SelfBegan { token } => ("self_began", Some(json!({ "own": text(*token) }))),
        Signal::Completed { read, .. } => {
            let read: Vec<_> = read.iter().map(|t| text(*t)).collect();
            ("completed", Some(json!({ "read": read, "end": true })))
        }
        Signal::Broken { .. } => ("broken", None),
        Signal::Output { of, item, .. } => match (item, of) {
            (Item::Text(words), Some(token)) => {
                ("text", Some(json!({ "words": words, "of": text(*token) })))
            }
            (Item::ToolCall { .. }, _) => ("tool_call", None),
            _ => ("output", None),
        },
        Signal::Ask(ask) => ("ask", Some(json!({ "ask": ask.id.0, "call": ask.call_id }))),
        // 断られた差し込みは、届いていない
        Signal::Steer {
            token,
            answer: SteerAnswer::Refused(_),
        } => ("steer", Some(json!({ "unput": text(*token) }))),
        // 自分から、何も出さずに終わった。同じ入力を、もう一度だけ送ってよい
        Signal::Exited {
            last: Some(token),
            silent: true,
            ..
        } => ("exited", Some(json!({ "silent": text(*token) }))),
        Signal::Exited { .. } => ("exited", None),
        _ => ("other", None),
    }
}

impl Around {
    fn relay(&self, signals: Receiver<Signal>) -> Receiver<Signal> {
        let (pass, passed) = channel();
        let (halt, log, body) = (self.halt.clone(), self.log.clone(), self.body.clone());
        let talk = self.talk.clone();
        std::thread::spawn(move || {
            for signal in signals {
                let (name, note) = heard(&signal);
                if let Some(mut note) = note {
                    note["talk"] = json!(talk);
                    log.add(&note);
                }
                if matches!(signal, Signal::Exited { .. }) {
                    end(&body);
                }
                halt.at(&format!("signal:{name}"));
                if pass.send(signal).is_err() {
                    return;
                }
            }
        });
        passed
    }

    fn put(&self, how: &str, token: Token, input: &TurnInput, write: impl Fn() -> Wrote) -> Wrote {
        self.halt.at(&format!("{how}:before"));
        let mut one = json!({ "talk": self.talk, "words": input.text });
        one["put"] = json!(text(token));
        self.log.add(&one);
        let wrote = write();
        if matches!(wrote, Wrote::NotWritten(_)) {
            self.log.add(&json!({ "unput": text(token) }));
        }
        self.halt.at(&format!("{how}:after"));
        wrote
    }
}

impl Link for Around {
    fn process(&self) -> ProcessId {
        self.id
    }

    fn send(&self, token: Token, input: &TurnInput) -> Wrote {
        self.put("send", token, input, || self.inner.send(token, input))
    }

    fn no_steer(&self) -> Option<NoSteer> {
        self.inner.no_steer()
    }

    fn steer(&self, token: Token, input: &TurnInput) -> Wrote {
        self.put("steer", token, input, || self.inner.steer(token, input))
    }

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote {
        self.halt.at("answer:before");
        let allow = verdict == Verdict::Allow;
        self.log
            .add(&json!({ "answer": ask.0, "allow": allow, "talk": self.talk }));
        let wrote = self.inner.answer(ask, verdict);
        self.halt.at("answer:after");
        wrote
    }

    fn interrupt(&self) -> Wrote {
        self.halt.at("interrupt:before");
        let wrote = self.inner.interrupt();
        self.halt.at("interrupt:after");
        wrote
    }

    fn close(&self) {
        self.halt.at("close:before");
        end(&self.body);
        self.inner.close();
        self.halt.at("close:after");
    }
}

impl Drop for Around {
    fn drop(&mut self) {
        end(&self.body);
    }
}

/// 記録にあるCLIと道具が、もう一つも動いていないか。
pub fn all_ended(log: &Log) -> bool {
    let ended = |one: &Value, pid: &Value| {
        let pid = pid.as_u64().unwrap() as u32;
        process_started_at(pid) != one["started"].as_i64()
    };
    log.all("open").iter().all(|one| ended(one, &one["pid"]))
        && log.all("ran").iter().all(|one| ended(one, &one["ran"]))
}
