//! `codex app-server` の知らせを、合図に変える。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    Ask, AskId, Asked, Asks, Break, Dropped, EnvVars, Exit, Got, Item, Leftover, NewToken, Out,
    Question, Reader, Rpc, RpcError, Signal, SteerAnswer, SteerRefusal, Token, ToolAct, Unwritten,
    Verdict, clip, token_of, token_text,
};
use acz_provider_traits::{CompactionPhase, QuotaStatus};
use serde_json::{Value, json};

use super::acts::{act_of, failed, input_of, is_tool, mcp_name, name_of, output_of, shell};
use super::quota::{QuotaBook, quota_windows_of};
use super::rollout::Seen;
use super::text_of;
use super::usage::{Totals, context_of};

/// 終わった応答を覚えておく数。終わった後に届く出力を、前の記録に足すため。
const PAST_KEPT: usize = 32;
/// 打ち切りなどの、わけの文の長さの上限（バイト）。
const REASON_LIMIT: usize = 2 * 1024;
const STOPPED: &str = "中断しました";

/// 入力と関係なく届く知らせ。何か出したことに数えない。
const NOISE: [&str; 11] = [
    "mcpServer/startupStatus/updated",
    "account/updated",
    "account/rateLimits/updated",
    "remoteControl/status/changed",
    "skills/changed",
    "app/list/updated",
    "configWarning",
    "warning",
    "deprecationNotice",
    "thread/started",
    "thread/readState/changed",
];

/// 知っていて、伝えることのない知らせ。
const QUIET: [&str; 17] = [
    "account/updated",
    "remoteControl/status/changed",
    "skills/changed",
    "app/list/updated",
    "thread/started",
    "thread/readState/changed",
    "thread/status/changed",
    "thread/goal/cleared",
    "thread/name/updated",
    "turn/diff/updated",
    "turn/plan/updated",
    "turn/moderationMetadata",
    "item/commandExecution/outputDelta",
    "item/fileChange/outputDelta",
    "item/reasoning/textDelta",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/summaryPartAdded",
];

/// 知っていて、伝えることのない項目。
const QUIET_ITEMS: [&str; 3] = ["userMessage", "reasoning", "plan"];

/// 応答の外で動いているもの。
///
/// 裏に回したコマンドは、応答が終わっても `item/completed` が届かず、終わったときに、前の応答の番号のまま届く。
/// 別のエージェントは、自分の会話の応答として見える。**コマンドが自分で切り離したプロセスは、見えない。**
#[derive(Default)]
struct Work {
    /// 始まって、終わりの知らせがまだない道具。
    tools: HashMap<String, Tool>,
    /// 別のエージェントの、続いている応答。
    others: HashSet<String>,
    /// 最後に伝えた、残っているもの。
    told: Option<Leftover>,
}

struct Tool {
    /// どの応答のものか。
    turn: String,
    command: bool,
    /// 動いているか分からない。応答が途中で終わったか、裏に回せない道具なのに、終わりの知らせがない。
    lost: bool,
}

impl Work {
    fn turn_ended(&mut self, turn: &str, whole: bool) {
        self.others.remove(turn);
        for tool in self.tools.values_mut().filter(|tool| tool.turn == turn) {
            tool.lost = !(whole && tool.command);
        }
    }

    /// `now` は、この会話の今の応答。その中の道具は数えない。
    fn left(&self, now: Option<&str>) -> Leftover {
        let going =
            |tool: &&Tool| now == Some(tool.turn.as_str()) || self.others.contains(&tool.turn);
        let behind = self.tools.values().filter(|tool| !going(tool));
        let running = match self.tools.values().any(|tool| tool.lost) {
            true => None,
            false => u32::try_from(behind.count() + self.others.len()).ok(),
        };
        Leftover {
            running,
            // 後で始める予約の道具は、ない
            booked: false,
        }
    }
}

/// こちらからの要求。
pub(super) enum Call {
    /// 会話を開くまでの要求。呼んだ側が待つ。
    Open(Sender<Result<Value, RpcError>>),
    Start(Token),
    Steer(Token),
    Interrupt,
    Quota,
}

/// 差し込みへの返事。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Taken {
    Waiting,
    Accepted,
    /// 返事が来ないので、分からないと伝えた。
    Unsure,
}

struct Input {
    token: Token,
    /// 差し込みなら、返事と、それを待つ期限。
    steer: Option<(Taken, Instant)>,
    begun: bool,
}

struct Turn {
    id: String,
    token: Token,
}

/// 返事を待つ間、届いた行を読まずに取っておく。
struct Hold {
    what: Held,
    until: Instant,
    lines: Vec<Value>,
}

enum Held {
    /// `turn/start` の返事より先に、この番号の応答が進んだ。どの入力のものかを確かめている。
    Start(String),
    /// 終わったと言われた応答。差し込みへの返事を待っている。
    End(Value),
}

/// 問い合わせへの答え方。
pub(super) enum Door {
    /// コマンドとファイルの変更。
    Decision(Value),
    /// MCP の道具。
    Elicitation(Value),
}

/// 会話の記録から、応答の終わり方を読む。渡すのは、場所、会話、読み始める所、応答。
pub(super) type Look = Box<dyn FnMut(&Path, &str, u64, &str) -> Seen + Send>;

/// 起動の時に決まること。
pub(super) struct Setup {
    pub new_token: NewToken,
    pub env: EnvVars,
    pub effort: Option<String>,
    pub quota: Arc<QuotaBook>,
    pub ask_limit: Duration,
    pub interrupt_limit: Duration,
    pub steer_limit: Duration,
    pub look: Look,
}

pub(super) struct CodexReader {
    setup: Setup,
    pub(super) rpc: Rpc<Call>,
    thread: String,
    /// 会話の記録。
    rollout: Option<PathBuf>,
    /// 今の応答の分が始まる所。
    from: u64,
    model: Option<String>,
    /// 再開か分岐で始めた。使用量の累計に、前の分が入っている。
    resumed: bool,
    /// 必ず問い合わせると確かめた MCP。確かめるまでは `None`。
    covered: Option<HashSet<String>>,
    /// 確かめる前に動き出した MCP。
    met: Vec<String>,

    inputs: Vec<Input>,
    /// 終わりに読まれなかった差し込み。後から読まれれば伝える。
    left: VecDeque<Token>,
    /// 書いて、応答の番号の返事を待っている入力。
    starting: Option<Token>,
    turn: Option<Turn>,
    past: VecDeque<Turn>,
    hold: Option<Hold>,
    spoke: bool,
    asks: Asks<Door>,
    /// 進んでいる道具。問い合わせには中身が入っていないものがあるので、ここから引く。
    items: HashMap<String, Value>,
    work: Work,
    /// 差分で渡した文章。
    streamed: HashSet<String>,
    totals: HashMap<String, Totals>,
    /// 応答を終わらせた誤り。
    error: Value,
    interrupted: Option<Instant>,
    /// 中断を求めてから、その応答が終わるまで。その間に届いた問い合わせは、渡さずに拒否する。
    stopping: bool,
    /// 中断を求めたときに、待っていた問い合わせ。
    given_up: Vec<Dropped<Door>>,
    /// 応答の番号が分かったら、すぐ中断する。
    interrupt_next: bool,
    /// 圧縮の間。差し込みは断られる。
    pub(super) compacting: bool,
    until: Option<i64>,
    limited: Option<Option<i64>>,
}

fn door_reply(rpc: &Rpc<Call>, door: Door, allow: bool) -> String {
    match door {
        Door::Decision(id) => {
            let decision = if allow { "accept" } else { "decline" };
            rpc.respond(&id, json!({ "decision": decision }))
        }
        Door::Elicitation(id) => rpc.respond(
            &id,
            match allow {
                true => json!({ "action": "accept", "content": {} }),
                false => json!({ "action": "decline", "content": null }),
            },
        ),
    }
}

fn no(reason: &str) -> Verdict {
    Verdict::Deny {
        reason: reason.into(),
    }
}

fn unchecked(name: &str) -> String {
    format!("MCP {name} が問い合わせるかを確かめられないので、使えません")
}

/// 誤りの種類から、応答が途中で終わったわけを決める。
fn why(error: &Value, until: Option<i64>) -> Break {
    let info = ["codexErrorInfo", "codex_error_info"]
        .iter()
        .map(|key| &error[*key])
        .find(|info| !info.is_null());
    let kind = match info {
        Some(Value::String(kind)) => kind.clone(),
        Some(Value::Object(kinds)) => kinds.keys().next().cloned().unwrap_or_default(),
        _ => String::new(),
    };
    let kind = kind.replace('_', "").to_ascii_lowercase();
    let message = text_of(error, "message").map(|text| clip(&text, REASON_LIMIT));
    match kind.as_str() {
        "usagelimitexceeded" | "sessionbudgetexceeded" | "ratelimitexceeded" => {
            Break::Limit { until, message }
        }
        _ if kind.ends_with("policy")
            || message
                .as_deref()
                .is_some_and(|m| m.contains("was flagged")) =>
        {
            Break::Safety {
                message: message.unwrap_or_default(),
            }
        }
        _ => Break::Failed { message },
    }
}

fn refusal(error: &RpcError) -> SteerRefusal {
    let turn = &error.data["codexErrorInfo"]["activeTurnNotSteerable"];
    let message = &error.message;
    match turn["turnKind"].as_str() {
        Some("compact") => SteerRefusal::Compacting,
        _ if message.starts_with("no active turn") => SteerRefusal::NotAnswering,
        _ if message.starts_with("expected active turn") => SteerRefusal::WrongTurn,
        _ => SteerRefusal::Other(clip(message, REASON_LIMIT)),
    }
}

impl CodexReader {
    pub(super) fn new(setup: Setup) -> Self {
        Self {
            asks: Asks::new(setup.ask_limit),
            setup,
            rpc: Rpc::new(false),
            thread: String::new(),
            rollout: None,
            from: 0,
            model: None,
            resumed: false,
            covered: None,
            met: Vec::new(),
            inputs: Vec::new(),
            left: VecDeque::new(),
            starting: None,
            turn: None,
            past: VecDeque::new(),
            hold: None,
            spoke: false,
            items: HashMap::new(),
            work: Work::default(),
            streamed: HashSet::new(),
            totals: HashMap::new(),
            error: Value::Null,
            interrupted: None,
            stopping: false,
            given_up: Vec::new(),
            interrupt_next: false,
            compacting: false,
            until: None,
            limited: None,
        }
    }

    // ---- 呼ぶ側から ----

    /// 会話が開いた。`started` は、設定を確かめ終えた返事。
    pub(super) fn opened(&mut self, started: &Value, resumed: bool) -> Signal {
        let thread = &started["thread"];
        self.rollout = text_of(thread, "path").map(PathBuf::from);
        self.model = text_of(started, "model");
        self.resumed = resumed;
        Signal::Opened {
            native_id: self.thread.clone(),
            model: self.model.clone(),
            effort: text_of(started, "reasoningEffort").or(self.setup.effort.clone()),
        }
    }

    /// 必ず問い合わせると確かめた MCP を渡す。確かめていないものが、もう動いていれば誤り。
    pub(super) fn cover(&mut self, covered: HashSet<String>) -> Result<(), String> {
        let met = std::mem::take(&mut self.met);
        if let Some(name) = met.iter().find(|name| !covered.contains(*name)) {
            return Err(unchecked(name));
        }
        self.covered = Some(covered);
        Ok(())
    }

    pub(super) fn rollout(&self) -> Option<PathBuf> {
        self.rollout.clone()
    }

    /// 新しい入力の要求を作る。`from` は、会話の記録の今の長さ。
    pub(super) fn start(
        &mut self,
        token: Token,
        items: Value,
        from: u64,
    ) -> Result<(i64, String), Unwritten> {
        if self.turn.is_some() || !self.inputs.is_empty() {
            return Err(Unwritten::Busy);
        }
        self.inputs.push(Input {
            token,
            steer: None,
            begun: false,
        });
        self.starting = Some(token);
        self.from = from;
        self.spoke = false;
        self.error = Value::Null;
        let mut params = json!({ "threadId": self.thread, "input": items,
                                 "clientUserMessageId": token_text(token) });
        if let Some(effort) = &self.setup.effort {
            params["effort"] = json!(effort);
        }
        Ok(self.rpc.request("turn/start", params, Call::Start(token)))
    }

    pub(super) fn steer(
        &mut self,
        token: Token,
        items: Value,
        now: Instant,
    ) -> Result<(i64, String), Unwritten> {
        // 終わったと言われた後は、返事を待っている間でも差し込めない。
        let ending = self.hold.is_some();
        let Some(turn) = self.turn.as_ref().filter(|_| !ending) else {
            return Err(Unwritten::NotAnswering);
        };
        let params = json!({ "threadId": self.thread, "expectedTurnId": turn.id,
                             "input": items, "clientUserMessageId": token_text(token) });
        self.inputs.push(Input {
            token,
            steer: Some((Taken::Waiting, now + self.setup.steer_limit)),
            begun: false,
        });
        Ok(self.rpc.request("turn/steer", params, Call::Steer(token)))
    }

    /// 書かなかった要求を忘れる。
    pub(super) fn withdraw(&mut self, id: i64, token: Token) {
        self.rpc.forget(id);
        self.inputs.retain(|i| i.token != token || i.begun);
        self.starting = self.starting.filter(|t| *t != token);
    }

    pub(super) fn answer(&mut self, id: &AskId, verdict: &Verdict) -> Option<Vec<String>> {
        let doors = self.asks.answer(id, verdict)?;
        let allow = *verdict == Verdict::Allow;
        Some(
            doors
                .into_iter()
                .map(|door| door_reply(&self.rpc, door, allow))
                .collect(),
        )
    }

    /// 今の応答をやめるよう求める行。番号がまだ分からなければ `None` で、分かったときに書く。
    pub(super) fn interrupt(&mut self, now: Instant) -> Result<Option<String>, Unwritten> {
        if self.turn.is_none() && self.starting.is_none() {
            return Err(Unwritten::NotAnswering);
        }
        self.interrupted = Some(now + self.setup.interrupt_limit);
        self.stopping = true;
        let gone = self.asks.refuse_where(|q| !q.background, &no(STOPPED));
        self.given_up.extend(gone);
        self.interrupt_next = self.turn.is_none();
        Ok(self.interrupt_line())
    }

    /// 中断を書いた後に、待っていた問い合わせを片付ける。先に答えると、応答が進んでしまう。
    pub(super) fn give_up_asks(&mut self) -> Out {
        let mut out = Out::default();
        let gone = std::mem::take(&mut self.given_up);
        self.drop_asks(&mut out, gone, STOPPED);
        out
    }

    fn interrupt_line(&mut self) -> Option<String> {
        let turn = self.turn.as_ref()?;
        let params = json!({ "threadId": self.thread, "turnId": turn.id });
        Some(
            self.rpc
                .request("turn/interrupt", params, Call::Interrupt)
                .1,
        )
    }

    // ---- 応答 ----

    fn drop_asks(&self, out: &mut Out, gone: Vec<Dropped<Door>>, why: &str) {
        out.drop_asks(gone, why, |door| door_reply(&self.rpc, door, false));
    }

    fn began(&mut self, token: Token, out: &mut Out) {
        match self.inputs.iter_mut().find(|i| i.token == token) {
            Some(input) if input.begun => return,
            Some(input) => input.begun = true,
            // 読まれないまま終わったと思った差し込みが、後から読まれた。
            None => match self.left.iter().position(|t| *t == token) {
                Some(at) => drop(self.left.remove(at)),
                None => return,
            },
        }
        self.limited = None;
        out.tell(Signal::Began { token });
    }

    /// 入力の応答の番号が分かった。
    fn bind(&mut self, id: String, token: Token, out: &mut Out) {
        self.starting = None;
        self.turn = Some(Turn { id, token });
        if std::mem::take(&mut self.interrupt_next)
            && let Some(line) = self.interrupt_line()
        {
            out.replies.push(line);
        }
    }

    /// `turn/start` の返事より先に届いた、知らない応答の行なら、その番号。
    ///
    /// 再開のときに届き直す使用量は、前の応答のもの。
    fn early(&self, line: &Value) -> Option<String> {
        let params = &line["params"];
        self.starting?;
        if self.elsewhere(params) || line["method"] == "thread/tokenUsage/updated" {
            return None;
        }
        let id = params["turnId"]
            .as_str()
            .or(params["turn"]["id"].as_str())?;
        let past = self.past.iter().any(|turn| turn.id == id);
        (!id.is_empty() && !past).then(|| id.to_string())
    }

    /// 知らない番号の応答。入力の返事を待っていなければ、自分から始めたもの。
    fn meet(&mut self, id: &str, out: &mut Out) {
        let known = self.turn.iter().chain(&self.past).any(|t| t.id == id);
        if id.is_empty() || known || self.turn.is_some() || self.starting.is_some() {
            return;
        }
        let token = (self.setup.new_token)();
        self.turn = Some(Turn {
            id: id.into(),
            token,
        });
        self.limited = None;
        out.tell(Signal::SelfBegan { token });
    }

    /// どの応答のもので、終わりを伝えた後か。
    fn owner(&self, params: &Value) -> (Option<Token>, bool) {
        let id = params["turnId"].as_str().unwrap_or_default();
        let now = self.turn.as_ref();
        if let Some(turn) = now.filter(|t| t.id == id || self.elsewhere(params)) {
            return (Some(turn.token), false);
        }
        if let Some(turn) = self.past.iter().find(|t| t.id == id) {
            return (Some(turn.token), true);
        }
        match now {
            Some(turn) => (Some(turn.token), false),
            None => (self.past.back().map(|t| t.token), !self.past.is_empty()),
        }
    }

    /// 別のエージェントの会話か。
    fn elsewhere(&self, params: &Value) -> bool {
        params["threadId"]
            .as_str()
            .is_some_and(|id| id != self.thread)
    }

    fn output(&self, params: &Value, item: Item, out: &mut Out) {
        let (of, late) = self.owner(params);
        out.tell(Signal::Output { of, late, item });
    }

    fn unknown(&self, kind: &str, body: &Value, out: &mut Out) {
        out.tell(Signal::unknown(
            kind,
            &self.setup.env.redact(&body.to_string()),
        ));
    }

    /// 返事をまだ待っている差し込みがあるか。
    fn waits(&self) -> bool {
        let waiting = |i: &Input| matches!(i.steer, Some((Taken::Waiting, _)));
        self.inputs.iter().any(waiting)
    }

    fn turn_completed(&mut self, params: &Value, now: Instant, out: &mut Out) {
        let end = &params["turn"];
        if self.elsewhere(params) {
            return;
        }
        if self
            .turn
            .as_ref()
            .is_none_or(|turn| end["id"] != turn.id.as_str())
        {
            let body = self.setup.env.redact(&params.to_string());
            return out.tell(Signal::stray("turn/completed", &body));
        }
        match self.waits() {
            // 断られたのか、読まれなかったのかを、返事で分ける。
            true => {
                self.hold = Some(Hold {
                    what: Held::End(end.clone()),
                    until: now + self.setup.steer_limit,
                    lines: Vec::new(),
                });
            }
            false => self.finish(&end.clone(), out),
        }
    }

    /// 待っていた返事が揃ったか、待つのをやめた。取っておいた行を読む。
    fn release(&mut self, now: Instant, out: &mut Out) {
        let Some(hold) = self.hold.take() else {
            return;
        };
        match hold.what {
            Held::End(end) => self.finish(&end, out),
            // 返事が来ない。入力を書いた後に進み始めたので、その応答とみなす。
            Held::Start(id) => {
                if let Some(token) = self.starting {
                    self.bind(id, token, out);
                }
            }
        }
        for line in hold.lines {
            self.read(&line, now, out);
        }
    }

    /// 後で読むために取っておいたら `true`。
    fn keep(&mut self, line: &Value, now: Instant, out: &mut Out) -> bool {
        // 返事は、待っているものなので、すぐ読む。
        if line["method"].is_null() {
            return false;
        }
        let early = self.early(line);
        // 入力の番号が付いていれば、返事を待たなくても、その応答だと分かる。
        let item = &line["params"]["item"];
        if let (Some(id), Some(token)) = (&early, self.starting)
            && item["type"] == "userMessage"
            && item["clientId"].as_str().and_then(token_of) == Some(token)
        {
            self.bind(id.clone(), token, out);
            self.release(now, out);
            return false;
        }
        if let (None, Some(id)) = (&self.hold, early) {
            self.hold = Some(Hold {
                what: Held::Start(id),
                until: now + self.setup.steer_limit,
                lines: Vec::new(),
            });
        }
        match &mut self.hold {
            Some(hold) => hold.lines.push(line.clone()),
            None => return false,
        }
        true
    }

    fn finish(&mut self, end: &Value, out: &mut Out) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        let token = turn.token;
        self.compacting = false;
        let broken = self.broken(end, &turn.id);

        let mut read = vec![token];
        let mut left = false;
        for input in std::mem::take(&mut self.inputs) {
            match input.steer {
                None => {}
                Some(_) if input.begun => read.push(input.token),
                Some((taken, _)) => {
                    left = true;
                    self.left.push_back(input.token);
                    if taken != Taken::Unsure {
                        out.tell(Signal::Steer {
                            token: input.token,
                            answer: SteerAnswer::NoAnswer,
                        });
                    }
                }
            }
        }
        let extra = self.left.len().saturating_sub(PAST_KEPT);
        self.left.drain(..extra);

        // 別のエージェントからの問い合わせは、応答が終わっても続く。
        const ENDED: &str = "応答が終わりました";
        let ended = |q: &Question<Door>| q.of == Some(token) && !q.background;
        // 中断を求めた直後に終わりが届いても、取り下げた問い合わせを先に伝える
        let given_up = std::mem::take(&mut self.given_up);
        self.drop_asks(out, given_up, STOPPED);
        let gone = self.asks.refuse_where(ended, &no(ENDED));
        self.drop_asks(out, gone, ENDED);
        match broken {
            Ok(doubt) => out.tell(Signal::Completed {
                read,
                unread: Vec::new(),
                point: Some(turn.id.clone()),
                doubt,
            }),
            Err(why) => {
                if let Break::Limit { until, .. } = &why {
                    self.limited = Some(*until);
                }
                // 止めたのに、残った差し込みで動き出すかもしれない。
                out.close |= left && self.interrupted.is_some();
                out.tell(Signal::Broken { token, why });
            }
        }
        // 終わりの知らせが来なかった道具。別のエージェントの分は、まだ動いているかもしれない。
        let mine = Self::items_of(&json!(self.thread), &json!(turn.id));
        self.items.retain(|key, _| !key.starts_with(&mine));
        self.past.push_back(turn);
        let extra = self.past.len().saturating_sub(PAST_KEPT);
        self.past.drain(..extra);
        self.interrupted = None;
        self.stopping = out.close;
        self.streamed.clear();
        self.error = Value::Null;
    }

    /// 最後まで終わったなら、確かめられなかったわけ（あれば）。途中なら、そのわけ。
    fn broken(&mut self, end: &Value, turn: &str) -> Result<Option<String>, Break> {
        match end["status"].as_str() {
            Some("interrupted") => Err(Break::Interrupted),
            Some("completed") if end["error"].is_null() => {
                // 打ち切りでも、ここまでは普通の完了に見えることがある。
                let Some(path) = &self.rollout else {
                    return Ok(Some("会話の記録の場所が分かりません".into()));
                };
                match (self.setup.look)(path, &self.thread, self.from, turn) {
                    Seen::Clean => Ok(None),
                    Seen::Stopped(error) => Err(why(&error, self.until)),
                    Seen::Unseen(why) => Ok(Some(why)),
                }
            }
            _ => {
                let error = [&end["error"], &self.error];
                let error = error.into_iter().find(|e| !e.is_null());
                Err(why(error.unwrap_or(&Value::Null), self.until))
            }
        }
    }

    // ---- CLI から ----

    fn read(&mut self, line: &Value, now: Instant, out: &mut Out) {
        if self.keep(line, now, out) {
            self.spoke = true;
            return;
        }
        match self.rpc.read(line) {
            Got::Notice { method, params } => {
                self.spoke |= !NOISE.contains(&method.as_str());
                self.notice(&method, &params, now, out);
            }
            Got::Request { id, method, params } => {
                self.spoke = true;
                self.request(id, &method, params, now, out);
            }
            Got::Reply(call, reply) => {
                self.spoke |= !matches!(call, Call::Open(_) | Call::Quota);
                self.reply(call, reply, out);
                let ready = self.hold.as_ref().is_some_and(|hold| match hold.what {
                    Held::Start(_) => self.starting.is_none(),
                    Held::End(_) => !self.waits(),
                });
                if ready {
                    self.release(now, out);
                }
            }
            // 誰も待っていない返事。何か出したことには変わりない。
            Got::Odd => {
                self.spoke = true;
                self.unknown("reply", line, out);
            }
        }
    }

    fn reply(&mut self, call: Call, reply: Result<Value, RpcError>, out: &mut Out) {
        match (call, reply) {
            (Call::Open(waiting), reply) => {
                // 口の側が受け取る前に、次の知らせが届く。自分の会話の番号は、ここで覚える。
                if let Ok(value) = &reply
                    && let Some(id) = text_of(&value["thread"], "id")
                {
                    self.thread = id;
                }
                drop(waiting.send(reply));
            }
            (Call::Start(token), Ok(value)) => {
                // 知らせの方が先に届いて、もう番号を採っていれば、それに従う。
                if self.starting == Some(token) {
                    let id = text_of(&value["turn"], "id").unwrap_or_default();
                    self.bind(id, token, out);
                }
            }
            // 進み始めたという知らせが、もう届いている。
            (Call::Start(token), Err(_)) if self.starting != Some(token) => {}
            // 始められなかった。読まれてもいない。
            (Call::Start(token), Err(error)) => {
                self.starting = None;
                self.interrupt_next = false;
                self.interrupted = None;
                self.stopping = false;
                self.inputs.retain(|i| i.token != token);
                let mut body = error.data;
                if body["message"].is_null() {
                    body = json!({ "message": error.message,
                                   "codexErrorInfo": body["codexErrorInfo"] });
                }
                let why = why(&body, self.until);
                if let Break::Limit { until, .. } = &why {
                    self.limited = Some(*until);
                }
                out.tell(Signal::Broken { token, why });
            }
            (Call::Steer(token), reply) => self.steer_reply(token, reply, out),
            (Call::Quota, Ok(value)) => {
                self.quota(&value["rateLimits"], "account/rateLimits/read", true, out);
            }
            // 中断の結果は、`turn/completed` で決める。
            (Call::Interrupt | Call::Quota, _) => {}
        }
    }

    fn steer_reply(&mut self, token: Token, reply: Result<Value, RpcError>, out: &mut Out) {
        let Some(at) = self.inputs.iter().position(|i| i.token == token) else {
            return;
        };
        let input = &mut self.inputs[at];
        // 遅れて届いた返事。分からないと、もう伝えた。
        if !matches!(input.steer, Some((Taken::Waiting, _))) {
            return;
        }
        let answer = match reply {
            Ok(_) => {
                input.steer = input.steer.map(|(_, until)| (Taken::Accepted, until));
                SteerAnswer::Accepted
            }
            Err(error) => {
                self.inputs.remove(at);
                SteerAnswer::Refused(refusal(&error))
            }
        };
        out.tell(Signal::Steer { token, answer });
    }

    fn notice(&mut self, method: &str, params: &Value, now: Instant, out: &mut Out) {
        match method {
            "turn/started" if self.elsewhere(params) => {
                let turn = Self::items_of(&params["threadId"], &params["turn"]["id"]);
                self.work.others.insert(turn);
            }
            "turn/started" => self.meet(params["turn"]["id"].as_str().unwrap_or_default(), out),
            "turn/completed" => {
                let end = &params["turn"];
                let turn = Self::items_of(&params["threadId"], &end["id"]);
                let whole = end["status"] == "completed" && end["error"].is_null();
                self.work.turn_ended(&turn, whole);
                self.turn_completed(params, now, out);
            }
            "item/started" => self.item(params, false, out),
            "item/completed" => self.item(params, true, out),
            "item/agentMessage/delta" => {
                if !self.elsewhere(params)
                    && let Some(text) = text_of(params, "delta")
                {
                    self.meet_item(params, out);
                    self.streamed
                        .insert(text_of(params, "itemId").unwrap_or_default());
                    self.output(params, Item::Text(text), out);
                }
            }
            "thread/tokenUsage/updated" => self.usage(params, out),
            "account/rateLimits/updated" => {
                self.quota(&params["rateLimits"], method, false, out);
            }
            "error" => {
                // 自分でやり直すものは、応答を終わらせない。
                if params["willRetry"] == true {
                    let message = text_of(&params["error"], "message").unwrap_or_default();
                    out.tell(Signal::Warning { message });
                } else if !self.elsewhere(params) {
                    self.error = params["error"].clone();
                }
            }
            "warning" | "configWarning" | "deprecationNotice" => {
                let text = text_of(params, "message").or_else(|| text_of(params, "summary"));
                let message = self.setup.env.redact(&text.unwrap_or_default());
                out.tell(Signal::Warning { message });
            }
            "mcpServer/startupStatus/updated" => self.mcp_started(params, out),
            "serverRequest/resolved" => {
                let id = AskId(params["requestId"].to_string());
                for gone in self.asks.drop_where(|q| q.id == id) {
                    out.tell(Signal::AskGone {
                        id: gone.id,
                        why: "プロバイダが取り消しました".into(),
                    });
                }
            }
            _ if QUIET.contains(&method) => {}
            _ => self.unknown(method, params, out),
        }
    }

    /// 確かめていない MCP は、問い合わせずに動くおそれがあるので、使わせない。
    fn mcp_started(&mut self, params: &Value, out: &mut Out) {
        let name = params["name"].as_str().unwrap_or_default();
        if matches!(params["status"].as_str(), Some("failed" | "cancelled")) {
            return;
        }
        let Some(covered) = &mut self.covered else {
            return self.met.push(name.into());
        };
        if covered.insert(name.into()) {
            out.tell(Signal::Warning {
                message: unchecked(name),
            });
            out.close = true;
        }
    }

    fn meet_item(&mut self, params: &Value, out: &mut Out) {
        if !self.elsewhere(params) {
            self.meet(params["turnId"].as_str().unwrap_or_default(), out);
        }
    }

    /// 会話を開いた。新しいプロセスなので、まだ何も残っていない。
    pub(super) fn begin_left(&mut self) -> Out {
        let mut out = Out::default();
        self.tell_left(&mut out);
        out
    }

    /// 残っているものが、前に伝えたときと違えば伝える。会話を開くまでは伝えない。
    fn tell_left(&mut self, out: &mut Out) {
        let now = self.turn.as_ref();
        let now = now.map(|turn| Self::items_of(&json!(self.thread), &json!(turn.id)));
        let left = self.work.left(now.as_deref());
        if self.work.told.replace(left) != Some(left) {
            out.tell(Signal::Background(left));
        }
    }

    fn items_of(thread: &Value, turn: &Value) -> String {
        format!("{thread}/{turn}/")
    }

    fn item_key(params: &Value, id: &str) -> String {
        Self::items_of(&params["threadId"], &params["turnId"]) + id
    }

    fn item(&mut self, params: &Value, done: bool, out: &mut Out) {
        let item = &params["item"];
        let kind = item["type"].as_str().unwrap_or_default();
        let id = text_of(item, "id").unwrap_or_default();
        self.meet_item(params, out);
        match kind {
            "userMessage" if !self.elsewhere(params) => {
                if let Some(token) = item["clientId"].as_str().and_then(token_of) {
                    self.began(token, out);
                }
            }
            "agentMessage" if done && self.elsewhere(params) => {
                let call_id = text_of(params, "threadId").unwrap_or_default();
                let text = text_of(item, "text").unwrap_or_default();
                self.output(params, Item::Nested { call_id, text }, out);
            }
            // 差分で渡していない文章は、全文を渡す。
            "agentMessage" if done && !self.streamed.contains(&id) => {
                if let Some(text) = text_of(item, "text").filter(|text| !text.is_empty()) {
                    self.output(params, Item::Text(text), out);
                }
            }
            "agentMessage" => {}
            "contextCompaction" if self.elsewhere(params) => {}
            "contextCompaction" => {
                let phase = match (done, item["status"].as_str()) {
                    (false, _) => CompactionPhase::Started,
                    (true, None | Some("completed")) => CompactionPhase::Completed,
                    (true, _) => CompactionPhase::Failed,
                };
                if phase == CompactionPhase::Completed {
                    self.output(params, Item::Context(None), out);
                }
                self.compacting = phase == CompactionPhase::Started;
                out.tell(Signal::Compaction { phase });
            }
            _ if is_tool(item) => {
                let key = Self::item_key(params, &id);
                let item = match done {
                    false => {
                        let tool = Tool {
                            turn: Self::item_key(params, ""),
                            command: kind == "commandExecution",
                            lost: false,
                        };
                        self.work.tools.insert(key.clone(), tool);
                        self.items.insert(key, item.clone());
                        Item::ToolCall {
                            call_id: id,
                            name: name_of(item),
                            input: input_of(item),
                            act: act_of(item),
                        }
                    }
                    true => {
                        self.items.remove(&key);
                        self.work.tools.remove(&key);
                        Item::ToolResult {
                            permission: self.asks.settle(&id),
                            call_id: id,
                            output: output_of(item),
                            failed: failed(item),
                        }
                    }
                };
                self.output(params, item, out);
            }
            _ if QUIET_ITEMS.contains(&kind) => {}
            _ => self.unknown(&format!("item/{kind}"), params, out),
        }
    }

    fn usage(&mut self, params: &Value, out: &mut Out) {
        let usage = &params["tokenUsage"];
        let total = Totals::of(&usage["total"]);
        let thread = params["threadId"].as_str().unwrap_or_default().to_string();
        let ours = thread == self.thread;
        if ours {
            self.output(params, Item::Context(context_of(usage)), out);
        }
        let before = self.totals.insert(thread, total);
        // 再開すると、前の応答の使用量が、もう一度届く。数え終えたものなので、累計の土台にだけする。
        let id = params["turnId"].as_str().unwrap_or_default();
        if ours && !self.turn.iter().chain(&self.past).any(|turn| turn.id == id) {
            return;
        }
        let used = match before {
            Some(before) => total.since(&before),
            // 再開した会話の累計は、前の分を含む。最初は、直近の分だけを数える。
            None if ours && self.resumed => Totals::of(&usage["last"]),
            None => total,
        };
        self.output(params, Item::Usage(used.usage(self.model.clone())), out);
    }

    fn quota(&mut self, limits: &Value, source: &str, replace: bool, out: &mut Out) {
        let Some(snapshot) = self.setup.quota.absorb(limits, source, replace) else {
            return;
        };
        let spent = snapshot
            .windows
            .iter()
            .filter(|w| w.status == QuotaStatus::Exhausted);
        self.until = spent.filter_map(|w| w.resets_at_ms).max();
        let fresh = quota_windows_of(limits).into_iter().map(|w| w.label);
        let fresh = fresh.collect();
        out.tell(Signal::Quota { snapshot, fresh });
        if let (Some(told), Some(until)) = (self.limited, self.until)
            && told != Some(until)
        {
            self.limited = Some(Some(until));
            out.tell(Signal::LimitMoved { until });
        }
    }

    fn request(&mut self, id: Value, method: &str, params: Value, now: Instant, out: &mut Out) {
        let item_id = text_of(&params, "itemId").unwrap_or_default();
        let known = self.items.get(&Self::item_key(&params, &item_id));
        let given = !params["additionalPermissions"].is_null();
        let mut written = None;
        let (tool, act, call_id, door) = match method {
            "item/commandExecution/requestApproval" => {
                let cwd = match params["cwd"].is_null() {
                    true => known.map_or(&Value::Null, |item| &item["cwd"]),
                    false => &params["cwd"],
                };
                // 通信の許可と、権限を足す許可は、コマンドだけでは決められない。
                let act = match given || !params["networkApprovalContext"].is_null() {
                    true => ToolAct::Unknown,
                    false => shell(&params["command"], cwd),
                };
                (
                    "shell".to_string(),
                    act,
                    item_id,
                    Door::Decision(id.clone()),
                )
            }
            "item/fileChange/requestApproval" => {
                // 場所ごと書けるようにする許可は、変更の中身では決められない。
                let act = match params["grantRoot"].is_null() {
                    true => known.map_or(ToolAct::Unknown, act_of),
                    false => ToolAct::Unknown,
                };
                if act != ToolAct::Unknown {
                    // 求めには、書く中身がない。画面の「元の中身」で読めるように、項目の変更を足す
                    written = known.map(|item| item["changes"].clone());
                }
                let door = Door::Decision(id.clone());
                ("apply_patch".to_string(), act, item_id, door)
            }
            "mcpServer/elicitation/request" if answerable(&params) => {
                let server = text_of(&params, "serverName").unwrap_or_default();
                let tool = text_of(&params["_meta"], "tool_name");
                let act = match &tool {
                    Some(tool) => ToolAct::Mcp {
                        server: server.clone(),
                        tool: tool.clone(),
                    },
                    None => ToolAct::Unknown,
                };
                let tool = tool.unwrap_or_default();
                let call_id = self.mcp_call(&params, &server, &tool);
                let door = Door::Elicitation(id.clone());
                (mcp_name(&server, &tool), act, call_id, door)
            }
            _ => return self.decline(&id, method, &params, out),
        };
        let reason = text_of(&params, "reason").filter(|text| !text.is_empty());
        let mut raw = params.clone();
        if let Some(changes) = written {
            raw["changes"] = changes;
        }
        let ask = Ask {
            id: AskId(id.to_string()),
            of: self.owner(&params).0.filter(|_| self.turn.is_some()),
            call_id: call_id.clone(),
            tool: tool.clone(),
            act,
            outside: (method == "item/commandExecution/requestApproval")
                .then_some(reason)
                .flatten(),
            raw,
        };
        let question = Question {
            id: ask.id.clone(),
            of: ask.of,
            call_id,
            tool,
            // 同じコマンドでも、囲いの外でのやり直しは別の問い。毎回尋ねる。
            input: json!([id, params]),
            background: self.elsewhere(&params),
            door,
        };
        if self.stopping && !question.background {
            let door = self.asks.refuse(question, &no(STOPPED));
            return out.replies.push(door_reply(&self.rpc, door, false));
        }
        match self.asks.ask(question, now) {
            Asked::New => out.tell(Signal::Ask(ask)),
            Asked::Joined => {}
            Asked::Same(door, verdict) => {
                let allow = verdict == Verdict::Allow;
                out.replies.push(door_reply(&self.rpc, door, allow));
            }
        }
    }

    /// 問い合わせには呼び出しの番号がないので、進んでいる呼び出しから、道具と中身で探す。
    fn mcp_call(&self, params: &Value, server: &str, tool: &str) -> String {
        let prefix = Self::item_key(params, "");
        let mut calls: Vec<&Value> = self
            .items
            .iter()
            .filter(|(key, item)| {
                key.starts_with(&prefix)
                    && item["type"] == "mcpToolCall"
                    && item["server"] == server
                    && item["tool"] == tool
                    && item["arguments"] == params["_meta"]["tool_params"]
            })
            .map(|(_, item)| item)
            .collect();
        // 同じ呼び出しが並んでいれば、どれのことか決められない。
        match (calls.pop(), calls.is_empty()) {
            (Some(item), true) => text_of(item, "id").unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// 答え方のない要求は、許さない形で返す。返さないと、Codex が待ち続ける。
    fn decline(&self, id: &Value, method: &str, params: &Value, out: &mut Out) {
        out.replies.push(match method {
            "mcpServer/elicitation/request" => {
                door_reply(&self.rpc, Door::Elicitation(id.clone()), false)
            }
            "item/permissions/requestApproval" => self
                .rpc
                .respond(id, json!({ "permissions": {}, "scope": "turn" })),
            _ => self.rpc.refuse(id, "ACZ does not support this request"),
        });
        self.unknown(method, params, out);
    }
}

/// 許可か拒否だけで答えられる問い合わせか。利用者に何かを書かせるものには、答えられない。
fn answerable(params: &Value) -> bool {
    let asked = params["requestedSchema"]["properties"].as_object();
    params["mode"] == "form" && asked.is_none_or(|fields| fields.is_empty())
}

impl Reader for CodexReader {
    fn line(&mut self, text: &str, now: Instant) -> Out {
        let mut out = Out::default();
        match serde_json::from_str::<Value>(text) {
            Ok(line) if line.is_object() => self.read(&line, now, &mut out),
            _ => {
                self.spoke = true;
                self.unknown("text", &json!(text), &mut out);
            }
        }
        if self.work.told.is_some() {
            self.tell_left(&mut out);
        }
        out
    }

    fn next_deadline(&self) -> Option<Instant> {
        let steers = self.inputs.iter().filter_map(|i| match i.steer {
            Some((Taken::Waiting, until)) => Some(until),
            _ => None,
        });
        steers
            .chain(self.hold.as_ref().map(|h| h.until))
            .chain(self.asks.next_deadline())
            .chain(self.interrupted)
            .min()
    }

    fn tick(&mut self, now: Instant) -> Out {
        const LATE: &str = "長く答えがなかったので、拒否しました";
        let mut out = Out::default();
        let gone = self.asks.expire(now, &no(LATE));
        self.drop_asks(&mut out, gone, LATE);
        for input in &mut self.inputs {
            if let Some((taken @ Taken::Waiting, until)) = &mut input.steer
                && *until <= now
            {
                *taken = Taken::Unsure;
                out.tell(Signal::Steer {
                    token: input.token,
                    answer: SteerAnswer::NoAnswer,
                });
            }
        }
        if self.hold.as_ref().is_some_and(|h| h.until <= now) {
            self.release(now, &mut out);
        }
        if self.interrupted.is_some_and(|until| until <= now) {
            self.interrupted = None;
            out.tell(Signal::Warning {
                message: "中断の結果が届かないので、プロセスを止めます".into(),
            });
            out.close = true;
        }
        if self.work.told.is_some() {
            self.tell_left(&mut out);
        }
        out
    }

    fn exit(&mut self, exit: Exit) -> Out {
        let mut out = Out::default();
        self.release(Instant::now(), &mut out);
        self.rpc.forget_all();
        for gone in self.asks.drop_where(|_| true) {
            out.tell(Signal::AskGone {
                id: gone.id,
                why: "プロセスが終わりました".into(),
            });
        }
        let sent = self.inputs.iter().find(|i| i.steer.is_none());
        let last = sent
            .map(|i| i.token)
            .or(self.turn.as_ref().map(|t| t.token));
        out.tell(Signal::Exited {
            last,
            // 止めたか、中断を求めた後は、読む前だったとは言えない
            silent: last.is_some()
                && exit.complete
                && !(self.spoke || self.stopping || exit.closed),
            code: exit.code,
            closed: exit.closed,
            stderr: exit.stderr,
        });
        out
    }
}

#[cfg(test)]
mod tests;
