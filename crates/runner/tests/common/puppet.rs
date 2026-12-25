//! 操り人形の接続。合図も、書けたかどうかも、試験が一つずつ決める。

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acz_provider_traits::link::{
    Aside, Ask, AskId, Break, Connector, EnvVars, How, Item, Leftover, Link, NoSteer, OpenSpec,
    ProcessId, Signal, Token, ToolAct, Verdict, Wrote,
};
use acz_provider_traits::{ProviderError, ProviderQuotaSnapshot, TurnInput};
use serde_json::{Value, json};

use super::LIMIT;

/// 接続が受けたこと。
#[derive(Debug, Clone, PartialEq)]
pub enum Did {
    Sent(Token, String),
    Steered(Token, String),
    Answered(String, bool),
    Interrupted,
    Closed,
}

#[derive(Default)]
struct Plan {
    /// 次の `send` か `steer` の結果。なければ書けた。
    writes: VecDeque<Wrote>,
    /// 次の `interrupt` の結果。
    interrupts: VecDeque<Wrote>,
    no_steer: Option<NoSteer>,
    /// 応答の外で残っているものを、知らせない。
    vague: bool,
    /// 次の `answer` の結果。
    answers: VecDeque<Wrote>,
    /// 閉じても、終わりを知らせない。
    hangs: bool,
    /// 終わりを知らせずに、合図の列が閉じる接続を開く。
    mute: bool,
    /// 次に開くときの誤り。
    refusals: VecDeque<ProviderError>,
    /// 次に開くのを、試験が許すまで待たせる。
    opening: Option<(Sender<()>, Receiver<()>)>,
    /// 枠を読みに来たことの知らせと、返す値。
    quota: Option<Reads>,
}

type Reads = Arc<(Sender<()>, Mutex<Receiver<Quota>>)>;
pub type Quota = Result<ProviderQuotaSnapshot, ProviderError>;

#[derive(Clone)]
pub struct Puppet {
    plan: Arc<Mutex<Plan>>,
    opened: Sender<Stage>,
}

/// 開いている途中で止めておく。
pub struct Gate {
    opening: Receiver<()>,
    go: Sender<()>,
}

impl Gate {
    #[track_caller]
    pub fn wait_opening(&self) {
        let got = self.opening.recv_timeout(LIMIT);
        got.expect("開き始めない");
    }

    pub fn open(&self) {
        self.go.send(()).unwrap();
    }
}

/// 開いた接続の、試験の側。
pub struct Stage {
    pub how: How,
    /// CLIに渡した環境変数。
    pub env: EnvVars,
    pub signals: Sender<Signal>,
    did: Receiver<Did>,
}

struct Strings {
    plan: Arc<Mutex<Plan>>,
    signals: Option<Sender<Signal>>,
    did: Sender<Did>,
    closed: Mutex<bool>,
}

pub fn puppet() -> (Puppet, Receiver<Stage>) {
    let (opened, stages) = channel();
    let plan = Arc::default();
    (Puppet { plan, opened }, stages)
}

impl Puppet {
    pub fn next_write(&self, wrote: Wrote) {
        self.plan.lock().unwrap().writes.push_back(wrote);
    }

    pub fn next_interrupt(&self, wrote: Wrote) {
        self.plan.lock().unwrap().interrupts.push_back(wrote);
    }

    pub fn no_steer(&self, why: Option<NoSteer>) {
        self.plan.lock().unwrap().no_steer = why;
    }

    pub fn vague(&self) {
        self.plan.lock().unwrap().vague = true;
    }

    pub fn next_answer(&self, wrote: Wrote) {
        self.plan.lock().unwrap().answers.push_back(wrote);
    }

    pub fn next_open_fails(&self, why: &str) {
        self.next_open_is(ProviderError::Spawn(why.into()));
    }

    pub fn next_open_is(&self, error: ProviderError) {
        self.plan.lock().unwrap().refusals.push_back(error);
    }

    /// 枠を読めるようにする。返すのは、読みに来た回数だけ届く口と、値を渡す口。値を渡すまで、読む側は待つ。
    pub fn quota(&self) -> (Receiver<()>, Sender<Quota>) {
        let (begun, asked) = channel();
        let (give, wait) = channel();
        self.plan.lock().unwrap().quota = Some(Arc::new((begun, Mutex::new(wait))));
        (asked, give)
    }

    /// 枠を、いつ読んでも `value` と答える。
    pub fn quota_is(&self, value: ProviderQuotaSnapshot) {
        let (asked, give) = self.quota();
        std::thread::spawn(
            move || {
                while asked.recv().is_ok() && give.send(Ok(value.clone())).is_ok() {}
            },
        );
    }

    pub fn hold_opening(&self) -> Gate {
        let (begun, opening) = channel();
        let (go, wait) = channel();
        self.plan.lock().unwrap().opening = Some((begun, wait));
        Gate { opening, go }
    }

    pub fn hang(&self) {
        self.plan.lock().unwrap().hangs = true;
    }

    /// [`Stage`] を捨てると、終わりの知らせがないまま、合図の列が閉じるようにする。
    pub fn mute(&self) {
        self.plan.lock().unwrap().mute = true;
    }
}

impl Connector for Puppet {
    fn interrupt_limit(&self) -> Duration {
        Duration::ZERO
    }

    /// 決めていなければ、読む手段がない。
    fn read_quota(&self, _: &Aside) -> Option<Result<ProviderQuotaSnapshot, ProviderError>> {
        let read = self.plan.lock().unwrap().quota.clone()?;
        let (begun, wait) = &*read;
        begun.send(()).unwrap();
        let read = wait.lock().unwrap().recv();
        Some(read.unwrap_or_else(|_| Err(ProviderError::Transport("架空の誤り".into()))))
    }

    fn open(&self, spec: OpenSpec) -> Result<(Arc<dyn Link>, Receiver<Signal>), ProviderError> {
        let held = self.plan.lock().unwrap().opening.take();
        if let Some((begun, wait)) = held {
            begun.send(()).unwrap();
            wait.recv().unwrap();
        }
        if let Some(why) = self.plan.lock().unwrap().refusals.pop_front() {
            return Err(why);
        }
        let (signals, received) = channel();
        let (did, done) = channel();
        let link = Strings {
            plan: self.plan.clone(),
            signals: (!self.plan.lock().unwrap().mute).then(|| signals.clone()),
            did,
            closed: Mutex::new(false),
        };
        let stage = Stage {
            how: spec.how,
            env: spec.env,
            signals,
            did: done,
        };
        // 実物と同じく、始めは何も残っていないと知らせる
        if !self.plan.lock().unwrap().vague {
            stage.left(Leftover::NOTHING);
        }
        let _ = self.opened.send(stage);
        Ok((Arc::new(link), received))
    }
}

impl Link for Strings {
    fn process(&self) -> ProcessId {
        // 動いていない番号
        ProcessId {
            pid: u32::MAX - 7,
            started: 1,
        }
    }

    fn send(&self, token: Token, input: &TurnInput) -> Wrote {
        let _ = self.did.send(Did::Sent(token, input.text.clone()));
        let next = self.plan.lock().unwrap().writes.pop_front();
        next.unwrap_or(Wrote::Written)
    }

    fn no_steer(&self) -> Option<NoSteer> {
        self.plan.lock().unwrap().no_steer
    }

    fn steer(&self, token: Token, input: &TurnInput) -> Wrote {
        let _ = self.did.send(Did::Steered(token, input.text.clone()));
        let next = self.plan.lock().unwrap().writes.pop_front();
        next.unwrap_or(Wrote::Written)
    }

    fn answer(&self, ask: &AskId, verdict: Verdict) -> Wrote {
        let allow = verdict == Verdict::Allow;
        let _ = self.did.send(Did::Answered(ask.0.clone(), allow));
        let next = self.plan.lock().unwrap().answers.pop_front();
        next.unwrap_or(Wrote::Written)
    }

    fn interrupt(&self) -> Wrote {
        let _ = self.did.send(Did::Interrupted);
        let next = self.plan.lock().unwrap().interrupts.pop_front();
        next.unwrap_or(Wrote::Written)
    }

    fn close(&self) {
        if std::mem::replace(&mut self.closed.lock().unwrap(), true) {
            return;
        }
        let _ = self.did.send(Did::Closed);
        if let Some(signals) = &self.signals
            && !self.plan.lock().unwrap().hangs
        {
            let _ = signals.send(exited(None, false));
        }
    }
}

/// 本物の接続と同じく、捨てると閉じる。
impl Drop for Strings {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn exited(last: Option<Token>, silent: bool) -> Signal {
    Signal::Exited {
        last,
        silent,
        code: Some(1),
        closed: !silent,
        stderr: "架空の誤り".into(),
    }
}

impl Stage {
    #[track_caller]
    pub fn did(&self) -> Did {
        let got = self.did.recv_timeout(LIMIT);
        got.expect("接続に、何も届かない")
    }

    /// 次に受けたこと。接続がなくなれば `None`。
    pub fn next(&self) -> Option<Did> {
        self.did.recv().ok()
    }

    /// 次に差し込まれた入力の番号。
    #[track_caller]
    pub fn steered(&self, want: &str) -> Token {
        match self.did() {
            Did::Steered(token, text) if text == want => token,
            other => panic!("{want} を差し込むはず: {other:?}"),
        }
    }

    /// 次に送られた入力の番号。
    #[track_caller]
    pub fn sent(&self, want: &str) -> Token {
        match self.did() {
            Did::Sent(token, text) if text == want => token,
            other => panic!("{want} を送るはず: {other:?}"),
        }
    }

    /// 少し待っても、何も届かない。
    #[track_caller]
    pub fn assert_quiet(&self) {
        let got = self.did.recv_timeout(Duration::from_millis(600));
        assert!(got.is_err(), "何もしないはず: {got:?}");
    }

    pub fn tell(&self, signal: Signal) {
        self.signals.send(signal).unwrap();
    }

    pub fn named(&self, name: &str) {
        self.tell(Signal::Opened {
            native_id: name.into(),
            model: Some("m1-real".into()),
            effort: None,
        });
    }

    pub fn left(&self, left: Leftover) {
        self.tell(Signal::Background(left));
    }

    pub fn began(&self, token: Token) {
        self.tell(Signal::Began { token });
    }

    pub fn text(&self, token: Token, text: &str) {
        self.output(token, false, Item::Text(text.into()));
    }

    pub fn output(&self, token: Token, late: bool, item: Item) {
        let of = Some(token);
        self.tell(Signal::Output { of, late, item });
    }

    pub fn completed(&self, token: Token) {
        self.completed_with(vec![token], None);
    }

    pub fn completed_with(&self, read: Vec<Token>, doubt: Option<&str>) {
        self.tell(Signal::Completed {
            read,
            unread: vec![],
            point: Some("p".into()),
            doubt: doubt.map(str::to_string),
        });
    }

    /// `read` の応答は終わったが、`unread` で続けて応答する。
    pub fn unread(&self, read: Token, unread: Token) {
        self.tell(Signal::Completed {
            read: vec![read],
            unread: vec![unread],
            point: None,
            doubt: None,
        });
    }

    pub fn broken(&self, token: Token, why: Break) {
        self.tell(Signal::Broken { token, why });
    }

    /// 道具の呼び出しと、その許可の問い合わせ。
    pub fn ask(&self, id: &str, of: Option<Token>) {
        self.ask_with(id, of, json!({ "command": "ls" }));
    }

    pub fn ask_with(&self, id: &str, of: Option<Token>, input: Value) {
        let act = ToolAct::Unknown;
        self.tell(Signal::Output {
            of,
            late: false,
            item: Item::ToolCall {
                call_id: id.into(),
                name: "Bash".into(),
                input: input.clone(),
                act: act.clone(),
            },
        });
        self.tell(Signal::Ask(Ask {
            id: AskId(id.into()),
            of,
            call_id: id.into(),
            tool: "Bash".into(),
            act,
            outside: None,
            raw: input,
        }));
    }
}
