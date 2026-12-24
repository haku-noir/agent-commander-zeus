//! 決めた振る舞いの並びで、自分で答えるプロバイダ。並びを使い切った後は、どの入力にもすぐ答える。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use acz_provider_traits::link::{
    Aside, Ask, AskId, Break, Connector, How, Item, Leftover, Link, NewToken, NoSteer, OpenSpec,
    Permission, ProcessId, Signal, SteerAnswer, SteerRefusal, Token, ToolAct, Unwritten, Verdict,
    Wrote, token_text,
};
use acz_provider_traits::{
    ProviderError, ProviderQuotaSnapshot, QuotaStatus, QuotaWindow, TurnInput,
};
use serde_json::json;

use super::halt::Log;
use super::watched::TALK;

/// 入力への振る舞い。
pub const ACTS: [&str; 15] = [
    "quick",        // すぐ答える
    "hold",         // 始めて、`finish` まで続ける
    "ask",          // 許可を尋ね、答えが来たら終える
    "behind",       // 終えた後に、自分から始めて尋ねる
    "mute",         // 受領を知らせない
    "limit",        // 上限。週の枠は空いている
    "limit_vague",  // 上限。週の枠は分からない
    "limit_spent",  // 上限。週の枠も使い切っている
    "fail",         // 失敗
    "silent",       // 何も出さずに終わる
    "die",          // 途中で落ちる
    "unwritten",    // 1バイトも書けない
    "unclear",      // 書けたか分からず、読んでいない
    "unclear_read", // 書けたか分からないが、読んでいる
    "stop_ignored", // 中断に、終わりを返さない
];
/// 差し込みへの振る舞い。読む、断る、読まないまま終わって続ける、書けたか分からない。
pub const STEERS: [&str; 4] = ["read", "refuse", "leave", "unclear"];

type Queues = Arc<Mutex<HashMap<String, VecDeque<String>>>>;

#[derive(Clone)]
pub struct Actor {
    pub acts: Queues,
    pub steers: Queues,
    log: Log,
    now: Arc<AtomicU64>,
    open: Arc<Mutex<HashMap<String, Weak<Life>>>>,
}

pub struct Life {
    talk: String,
    signals: Sender<Signal>,
    new_token: NewToken,
    actor: Actor,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// 今の応答が読んだ入力。最初のものが、応答の番号。
    now: Vec<Token>,
    act: String,
    began: bool,
    own: bool,
    asks: Vec<String>,
    unread: Vec<Token>,
    /// 自分から始まった応答の間に書かれた入力。
    later: Vec<Token>,
    over: bool,
}

impl Actor {
    pub fn new(log: &Log, now: i64) -> Self {
        Self {
            acts: Queues::default(),
            steers: Queues::default(),
            log: log.clone(),
            now: Arc::new(now.cast_unsigned().into()),
            open: Arc::default(),
        }
    }

    pub fn set_time(&self, now: i64) {
        self.now.store(now.cast_unsigned(), Ordering::SeqCst);
    }

    /// 続いている応答を終える。
    pub fn finish(&self, talk: &str) {
        let life = self.open.lock().unwrap().get(talk).cloned();
        if let Some(life) = life.and_then(|life| life.upgrade()) {
            let mut state = life.lock();
            if !state.over && !state.now.is_empty() {
                life.drop_asks(&mut state);
                life.begin(&mut state);
                life.complete(&mut state);
            }
        }
    }

    fn windows(&self, five: QuotaStatus, week: QuotaStatus) -> ProviderQuotaSnapshot {
        let at = self.now.load(Ordering::SeqCst).cast_signed();
        let one = |label: &str, status, minutes: i64| QuotaWindow {
            status,
            resets_at_ms: Some(at + minutes * 60_000),
            ..QuotaWindow::unknown(label, None)
        };
        ProviderQuotaSnapshot {
            provider: "actor".into(),
            windows: vec![one("5h", five, 30), one("weekly", week, 90)],
            observed_at_ms: at,
            source: "x".into(),
        }
    }
}

fn next(of: &Queues, talk: &str, or: &str) -> String {
    let next = of
        .lock()
        .unwrap()
        .get_mut(talk)
        .and_then(VecDeque::pop_front);
    next.unwrap_or_else(|| or.into())
}

impl Life {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn tell(&self, signal: Signal) {
        // 実行係が止まった後は、渡す先がない
        let _ = self.signals.send(signal);
    }

    fn say(&self, state: &State, words: &str) {
        let of = state.now.first().copied();
        let words = format!("{words}{} ", of.map(token_text).unwrap_or_default());
        self.output(of, Item::Text(words));
    }

    fn output(&self, of: Option<Token>, item: Item) {
        let late = false;
        self.tell(Signal::Output { of, late, item });
    }

    fn begin(&self, state: &mut State) {
        if !std::mem::replace(&mut state.began, true) {
            for token in &state.now {
                self.tell(Signal::Began { token: *token });
            }
            self.say(state, "始め");
        }
    }

    fn start(&self, state: &mut State, tokens: Vec<Token>, act: String) {
        *state = State {
            now: tokens,
            act,
            unread: std::mem::take(&mut state.unread),
            later: std::mem::take(&mut state.later),
            ..State::default()
        };
        self.play(state);
    }

    /// 決めた振る舞いのとおりに進める。
    fn play(&self, state: &mut State) {
        if ["mute", "silent"].contains(&&*state.act) {
            if state.act == "silent" {
                self.exit(state, true, false);
            }
            return;
        }
        self.begin(state);
        let ok = QuotaStatus::Ok;
        match &*state.act {
            "quick" | "behind" => self.complete(state),
            "ask" => self.ask(state),
            "limit" => self.limit(state, ok),
            "limit_vague" => self.limit(state, QuotaStatus::Unknown),
            "limit_spent" => self.limit(state, QuotaStatus::Exhausted),
            "fail" => self.broken(state, Break::Failed { message: None }),
            "die" => self.exit(state, false, false),
            _ => {}
        }
    }

    fn limit(&self, state: &mut State, week: QuotaStatus) {
        let snapshot = self.actor.windows(QuotaStatus::Exhausted, week);
        let until = snapshot.windows[0].resets_at_ms;
        let fresh = match week {
            QuotaStatus::Unknown => vec!["5h".into()],
            _ => vec!["5h".into(), "weekly".into()],
        };
        self.tell(Signal::Quota { snapshot, fresh });
        let message = None;
        self.broken(state, Break::Limit { until, message });
    }

    fn broken(&self, state: &mut State, why: Break) {
        self.drop_asks(state);
        let token = state.now[0];
        self.tell(Signal::Broken { token, why });
        state.now.clear();
        // 読んでいない入力で応答を始めないよう、接続が止める
        if !state.unread.is_empty() || !state.later.is_empty() {
            self.exit(state, false, true);
        }
    }

    fn ask(&self, state: &mut State) {
        let id = format!("ask-{:x}", (self.new_token)().0);
        let of = state.now.first().copied();
        let input = json!({ "command": "ls" });
        self.output(
            of,
            Item::ToolCall {
                call_id: format!("call-{id}"),
                name: "Bash".into(),
                input: input.clone(),
                act: ToolAct::Unknown,
            },
        );
        self.tell(Signal::Ask(Ask {
            id: AskId(id.clone()),
            of,
            call_id: format!("call-{id}"),
            tool: "Bash".into(),
            act: ToolAct::Unknown,
            outside: None,
            raw: input,
        }));
        state.asks.push(id);
    }

    fn drop_asks(&self, state: &mut State) {
        for id in state.asks.drain(..) {
            let (id, why) = (AskId(id), "要らなくなった".into());
            self.tell(Signal::AskGone { id, why });
        }
    }

    fn complete(&self, state: &mut State) {
        self.say(state, "終わり");
        let (read, unread) = (
            std::mem::take(&mut state.now),
            std::mem::take(&mut state.unread),
        );
        let (point, doubt) = (Some("p".into()), None);
        self.tell(Signal::Completed {
            read,
            unread: unread.clone(),
            point,
            doubt,
        });
        let running = |running| Leftover {
            running: Some(running),
            booked: false,
        };
        if state.own {
            state.own = false;
            self.tell(Signal::Background(running(0)));
        }
        let later = std::mem::take(&mut state.later);
        if !unread.is_empty() {
            // 読まれなかった差し込みで、続けて応答する
            state.later = later;
            self.start(state, unread, "hold".into());
        } else if !later.is_empty() {
            self.start(state, later, "quick".into());
        } else if state.act == "behind" {
            state.act = "ask".into();
            state.own = true;
            state.now = vec![(self.new_token)()];
            self.tell(Signal::Background(running(1)));
            self.tell(Signal::SelfBegan {
                token: state.now[0],
            });
            self.say(state, "裏");
            self.ask(state);
        }
    }

    fn exit(&self, state: &mut State, silent: bool, closed: bool) {
        if !std::mem::replace(&mut state.over, true) {
            self.tell(Signal::Exited {
                last: state.now.first().copied(),
                silent,
                code: Some(1),
                closed,
                stderr: "架空の誤り".into(),
            });
        }
    }
}

struct Handle(Arc<Life>);

impl Drop for Handle {
    fn drop(&mut self) {
        self.close();
    }
}

impl Connector for Actor {
    fn interrupt_limit(&self) -> Duration {
        Duration::ZERO
    }

    fn read_quota(&self, _: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>> {
        Some(Ok(self.windows(QuotaStatus::Ok, QuotaStatus::Ok)))
    }

    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let (signals, heard) = channel();
        let talk = spec.env.iter().find(|(name, _)| *name == TALK).unwrap().1;
        let life = Arc::new(Life {
            talk: talk.into(),
            signals,
            new_token: spec.new_token.clone(),
            actor: self.clone(),
            state: Mutex::default(),
        });
        life.tell(Signal::Background(Leftover::NOTHING));
        let native_id = match spec.how {
            How::New => format!("s-{:x}", (spec.new_token)().0),
            How::Resume { native_id } | How::Fork { native_id, .. } => native_id,
        };
        let (model, effort) = (Some("m1-real".into()), None);
        life.tell(Signal::Opened {
            native_id,
            model,
            effort,
        });
        let mut open = self.open.lock().unwrap();
        open.insert(life.talk.clone(), Arc::downgrade(&life));
        Ok((Arc::new(Handle(life)), heard))
    }
}

impl Link for Handle {
    fn process(&self) -> ProcessId {
        unreachable!("プロセスは、包む側が添える")
    }

    fn send(&self, token: Token, _: &TurnInput) -> Wrote {
        let life = &self.0;
        let mut state = life.lock();
        if state.over {
            return Wrote::NotWritten(Unwritten::Closed("架空の誤り".into()));
        }
        if state.own {
            state.later.push(token);
            return Wrote::Written;
        }
        if !state.now.is_empty() {
            let bad = json!({ "wrong": "応答中に、次の入力を書いた", "talk": life.talk });
            life.actor.log.add(&bad);
            return Wrote::NotWritten(Unwritten::Busy);
        }
        let act = next(&life.actor.acts, &life.talk, "quick");
        match &*act {
            "unwritten" => Wrote::NotWritten(Unwritten::Closed("架空の誤り".into())),
            "unclear" => Wrote::Unclear("架空の誤り".into()),
            _ => {
                life.start(&mut state, vec![token], act.clone());
                match act == "unclear_read" {
                    true => Wrote::Unclear("架空の誤り".into()),
                    false => Wrote::Written,
                }
            }
        }
    }

    fn no_steer(&self) -> Option<NoSteer> {
        None
    }

    fn steer(&self, token: Token, _: &TurnInput) -> Wrote {
        let life = &self.0;
        let mut state = life.lock();
        if state.over || state.now.is_empty() {
            return Wrote::NotWritten(Unwritten::NotAnswering);
        }
        match &*next(&life.actor.steers, &life.talk, "read") {
            "refuse" => {
                let answer = SteerAnswer::Refused(SteerRefusal::Other("架空".into()));
                life.tell(Signal::Steer { token, answer });
            }
            "leave" => state.unread.push(token),
            "unclear" => return Wrote::Unclear("架空の誤り".into()),
            _ => {
                life.tell(Signal::Began { token });
                state.now.push(token);
            }
        }
        Wrote::Written
    }

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote {
        let life = &self.0;
        let mut state = life.lock();
        let Some(at) = state.asks.iter().position(|id| *id == ask.0) else {
            return Wrote::NotWritten(Unwritten::NotAsked);
        };
        state.asks.remove(at);
        let allow = verdict == Verdict::Allow;
        let permission = match allow {
            true => Permission::Allowed,
            false => Permission::Denied,
        };
        let of = state.now.first().copied();
        life.output(
            of,
            Item::ToolResult {
                call_id: format!("call-{}", ask.0),
                output: json!("架空の結果"),
                failed: Some(!allow),
                permission,
            },
        );
        life.complete(&mut state);
        Wrote::Written
    }

    fn interrupt(&self) -> Wrote {
        let life = &self.0;
        let mut state = life.lock();
        if state.over || state.now.is_empty() {
            return Wrote::NotWritten(Unwritten::NotAnswering);
        }
        life.drop_asks(&mut state);
        if state.act != "stop_ignored" {
            life.broken(&mut state, Break::Interrupted);
        }
        Wrote::Written
    }

    fn close(&self) {
        let mut state = self.0.lock();
        self.0.exit(&mut state, false, true);
    }
}
