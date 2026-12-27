//! `claude` の知らせを、合図に変える。プロセスにも時計にも触れない。

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    Ask, AskId, Asked, Asks, Break, Dropped, EnvVars, Exit, Item, Leftover, NewToken, Out,
    Question, Reader, Shell, Signal, SteerAnswer, Token, ToolAct, Unwritten, Verdict, token_of,
};
use acz_provider_traits::{CompactionPhase, ProviderQuotaSnapshot, ShellOrigin, ToolIntent};
use serde_json::{Value, json};

use super::intent::intent_of;
use super::report::{LastInput, looks_like_limit, observe_message, quota_windows_of, usages_of};
use super::{text_of, valid_id};

/// 終えた入力の番号を覚えておく数。後から同じ番号が来ても、もう一度始めたことにしない。
const DONE_KEPT: usize = 64;
const STOPPED: &str = "中断しました";
/// `ScheduleWakeup` の予約が残っているとみなす長さ。CLI が受け付けるのは 1 時間先まで。
const WAKEUP_KEPT: Duration = Duration::from_secs(2 * 60 * 60);

/// 知っていて、会話の進み方に関わらない `system` の知らせ。
const QUIET: [&str; 4] = [
    "task_updated",
    "task_progress",
    "task_notification",
    "thinking_tokens",
];

/// 書いた入力。応答が終わるまで持つ。
struct Input {
    token: Token,
    /// 差し込み。読まれないまま応答が終わると、続きの応答になる。
    steer: bool,
    begun: bool,
    accepted: bool,
    /// こちらが書いた。CLI が自分で付けた番号なら偽。
    ours: bool,
}

/// 後で自分から始める予約。CLI の中だけにあり、裏の処理の一覧には出ない。
///
/// 一度だけの予約が動いた後も、残っているとみなす。動いたことを見分けられないため。
#[derive(Default)]
struct Booked {
    /// `CronCreate` で作った分。結果にある番号か、読めなければ呼び出しの番号。
    jobs: Vec<String>,
    /// `ScheduleWakeup` の分が、残っているかもしれない期限。
    wakeup: Option<Instant>,
}

/// 予約を変える道具の、結果を待っている呼び出し。
enum Booking {
    Create,
    Delete(String),
    Wakeup { stop: bool },
}

fn booking_of(tool: &str, input: &Value) -> Option<Booking> {
    Some(match tool {
        "CronCreate" => Booking::Create,
        "CronDelete" => Booking::Delete(text_of(input, "id").unwrap_or_default()),
        "ScheduleWakeup" => Booking::Wakeup {
            stop: input["stop"] == true,
        },
        _ => return None,
    })
}

/// `Scheduled one-shot task 62790e62 (…)` の番号。
fn job_id(output: &Value) -> Option<String> {
    let text = output.as_str().or_else(|| output[0]["text"].as_str())?;
    let mut words = text.split_whitespace();
    words.find(|word| matches!(*word, "task" | "job"))?;
    words.next().map(str::to_string)
}

/// 今の応答。
struct Answer {
    /// 自分から始まった応答に、こちらで付けた番号。
    me: Option<Token>,
    read: Vec<Token>,
}

impl Answer {
    fn name(&self) -> Option<Token> {
        self.me.or(self.read.first().copied())
    }
}

/// 問い合わせへの答え方。
pub(super) enum Door {
    Hook { request: String },
    CanUse { request: String, input: Value },
}

impl Door {
    pub(super) fn reply(self, verdict: &Verdict) -> String {
        let (request, response) = match (self, verdict) {
            (Self::Hook { request }, verdict) => {
                let (decision, reason) = match verdict {
                    Verdict::Allow => ("allow", None),
                    Verdict::Deny { reason } => ("deny", Some(reason)),
                };
                let mut output = json!({ "hookEventName": "PreToolUse",
                                         "permissionDecision": decision });
                if let Some(reason) = reason {
                    output["permissionDecisionReason"] = json!(reason);
                }
                (request, json!({ "hookSpecificOutput": output }))
            }
            (Self::CanUse { request, input }, Verdict::Allow) => (
                request,
                json!({ "behavior": "allow", "updatedInput": input }),
            ),
            (Self::CanUse { request, .. }, Verdict::Deny { reason }) => {
                (request, json!({ "behavior": "deny", "message": reason }))
            }
        };
        json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": request, "response": response } })
        .to_string()
    }
}

/// 答えないまま要らなくなった問い合わせに、拒否を返して片付ける。
fn drop_asks(out: &mut Out, gone: Vec<Dropped<Door>>, deny: &Verdict) {
    let Verdict::Deny { reason } = deny else {
        return;
    };
    out.drop_asks(gone, reason, |door| door.reply(deny));
}

fn no(reason: &str) -> Verdict {
    Verdict::Deny {
        reason: reason.into(),
    }
}

/// こちらからの要求への返事。
pub(super) type Reply = Result<(), String>;

/// 起動の時に決まること。
pub(super) struct Setup {
    pub new_token: NewToken,
    pub env: EnvVars,
    pub effort: Option<String>,
    /// 分岐の元の会話。この番号のまま始まったら、元を変えてしまう。
    pub parent: Option<String>,
    pub quota: Arc<Mutex<ProviderQuotaSnapshot>>,
    pub ask_limit: Duration,
    pub interrupt_limit: Duration,
}

pub(super) struct ClaudeReader {
    setup: Setup,
    /// 返事を待っている、こちらからの要求。
    waiting: HashMap<String, Sender<Reply>>,
    opened: Option<(String, Option<String>)>,
    inputs: Vec<Input>,
    done: VecDeque<Token>,
    answer: Option<Answer>,
    /// 最後に終わった応答。
    last: Option<Token>,
    /// 最後に入力を書いた後に、何か出したか。
    spoke: bool,
    asks: Asks<Door>,
    /// 今の文章を、差分で渡したか。
    saw_delta: bool,
    context: LastInput,
    point: Option<String>,
    /// 中断の結果を待つ期限。
    interrupted: Option<Instant>,
    /// 中断を求めてから、その応答が終わるまで。その間に届いた問い合わせは、渡さずに拒否する。
    stopping: bool,
    /// 中断を求めたときに、待っていた問い合わせ。
    given_up: Vec<Dropped<Door>>,
    /// 結果がまだの道具と、それを呼んだエージェント（主のものなら `None`）。
    running: HashMap<String, Option<String>>,
    /// 別のエージェントと、それを動かしている道具。
    agents: HashMap<String, String>,
    /// 裏で動いている処理の番号。分からなければ `None`。
    tasks: Option<Vec<String>>,
    booked: Booked,
    booking: HashMap<String, Booking>,
    /// 最後に伝えた、残っているもの。
    left: Option<Leftover>,
    /// 使い切った枠の、解除の時刻。
    until: Option<i64>,
    /// 上限で終わったときに伝えた、解除の時刻。
    limited: Option<Option<i64>>,
}

impl ClaudeReader {
    pub(super) fn new(setup: Setup) -> Self {
        Self {
            asks: Asks::new(setup.ask_limit),
            setup,
            waiting: HashMap::new(),
            opened: None,
            inputs: Vec::new(),
            done: VecDeque::new(),
            answer: None,
            last: None,
            spoke: false,
            saw_delta: false,
            context: LastInput::default(),
            point: None,
            interrupted: None,
            stopping: false,
            given_up: Vec::new(),
            running: HashMap::new(),
            agents: HashMap::new(),
            // 新しいプロセスなので、まだ何もない。増えれば、CLI が知らせる
            tasks: Some(Vec::new()),
            booked: Booked::default(),
            booking: HashMap::new(),
            left: None,
            until: None,
            limited: None,
        }
    }

    // ---- 呼ぶ側から ----

    pub(super) fn wait_for(&mut self, request: &str, reply: Sender<Reply>) {
        self.waiting.insert(request.into(), reply);
    }

    /// 新しい入力を書く前に覚える。返すのは、今の応答が終わるまで待たせるか。
    pub(super) fn admit(&mut self, token: Token) -> Result<bool, Unwritten> {
        // 自分から始まった応答だけは、呼ぶ側が知らずに送ってくる。
        let own = self
            .answer
            .as_ref()
            .is_some_and(|a| a.me.is_some() && a.read.is_empty());
        if !self.inputs.is_empty() || (self.answer.is_some() && !own) {
            return Err(Unwritten::Busy);
        }
        self.push(token, false);
        self.spoke = false;
        Ok(own)
    }

    pub(super) fn admit_steer(&mut self, token: Token) -> Result<(), Unwritten> {
        if self.answer.is_none() {
            return Err(Unwritten::NotAnswering);
        }
        self.push(token, true);
        Ok(())
    }

    fn push(&mut self, token: Token, steer: bool) {
        self.inputs.push(Input {
            token,
            steer,
            begun: false,
            accepted: false,
            ours: true,
        });
    }

    /// 書かなかった入力を忘れる。
    pub(super) fn withdraw(&mut self, token: Token) {
        self.inputs.retain(|i| i.token != token || i.begun);
    }

    pub(super) fn answer_ask(&mut self, id: &AskId, verdict: &Verdict) -> Option<Vec<Door>> {
        self.asks.answer(id, verdict)
    }

    pub(super) fn interrupt(&mut self, now: Instant) -> Result<(), Unwritten> {
        if self.answer.is_none() && self.inputs.is_empty() {
            return Err(Unwritten::NotAnswering);
        }
        self.interrupted = Some(now + self.setup.interrupt_limit);
        self.stopping = true;
        let gone = self.asks.refuse_where(|q| !q.background, &no(STOPPED));
        self.given_up.extend(gone);
        Ok(())
    }

    /// 中断を書いた後に、待っていた問い合わせを片付ける。先に答えると、応答が進んでしまう。
    pub(super) fn give_up_asks(&mut self) -> Out {
        let mut out = Out::default();
        let gone = std::mem::take(&mut self.given_up);
        drop_asks(&mut out, gone, &no(STOPPED));
        out
    }

    /// 応答の中で待っているエージェントか。中断すると一緒に止まる。分からなければ `None`。
    fn inside(&self, agent: &str) -> Option<bool> {
        let mut agent = agent.to_string();
        // 入れ子は浅い。輪になっていても終わるように、回数を限る。
        for _ in 0..16 {
            match self.running.get(self.agents.get(&agent)?) {
                None => return Some(false),
                Some(None) => return Some(true),
                Some(Some(caller)) => agent.clone_from(caller),
            }
        }
        None
    }

    fn unknown(&self, kind: &str, body: &str, out: &mut Out) {
        out.tell(Signal::unknown(kind, &self.setup.env.redact(body)));
    }

    fn read(&mut self, line: &Value, now: Instant, out: &mut Out) {
        let kind = line["type"].as_str().unwrap_or_default();
        let sub = line["subtype"].as_str().unwrap_or_default();
        observe_message(line, &mut self.point);
        if let (Some(agent), Some(call)) = (
            text_of(line, "agent_id"),
            text_of(line, "parent_tool_use_id"),
        ) {
            self.agents.insert(agent, call);
        }
        if let Some(context) = self.context.observe(line) {
            self.output(Item::Context(context), out);
        }
        match (kind, sub) {
            ("command_lifecycle", _) => self.lifecycle(line, out),
            ("system", "init") => self.init(line, out),
            ("system", "status") => self.status(line, out),
            ("system", "compact_boundary") => out.tell(Signal::Compaction {
                phase: CompactionPhase::Completed,
            }),
            ("system", "background_tasks_changed") => {
                let ids = |tasks: &Vec<Value>| {
                    let ids = tasks.iter().map(|t| text_of(t, "task_id"));
                    ids.map(Option::unwrap_or_default).collect()
                };
                self.tasks = line["tasks"].as_array().map(ids);
            }
            ("system", "task_started") => {
                // 一覧に出ない裏の処理がある。一覧を知らせない版なら、数は分からない
                let id = text_of(line, "task_id").unwrap_or_default();
                let known = self.tasks.as_ref().is_some_and(|t| t.contains(&id));
                if line["is_backgrounded"] == true && !known {
                    self.tasks = None;
                }
            }
            ("system", sub) if QUIET.contains(&sub) => {}
            ("stream_event", _) => self.stream(line, out),
            ("assistant", _) => self.assistant(line, out),
            ("user", _) => self.user(line, now, out),
            ("rate_limit_event", _) => self.quota(line, out),
            ("control_request", _) => self.request(line, now, out),
            ("control_cancel_request", _) => {
                let id = AskId(text_of(line, "request_id").unwrap_or_default());
                for gone in self.asks.drop_where(|q| q.id == id) {
                    out.tell(Signal::AskGone {
                        id: gone.id,
                        why: "プロバイダが取り消しました".into(),
                    });
                }
            }
            ("result", _) => self.result(line, out),
            ("control_response", _) => self.answered(&line["response"]),
            ("keep_alive", _) => {}
            _ => self.unknown(&format!("{kind}/{sub}"), &line.to_string(), out),
        }
    }

    fn answered(&mut self, response: &Value) {
        let id = response["request_id"].as_str().unwrap_or_default();
        // 待っていないものは、こちらが返した答えの折り返し。
        if let Some(waiting) = self.waiting.remove(id) {
            let _ = waiting.send(match response["subtype"] == "success" {
                true => Ok(()),
                false => Err(format!("起動の要求を断られました: {}", response["error"])),
            });
        }
    }

    /// 入力を読んで、始めた。同じ番号は一度だけ伝える。
    fn began(&mut self, token: Token, out: &mut Out) {
        if self.done.contains(&token) {
            return;
        }
        match self.inputs.iter_mut().find(|i| i.token == token) {
            Some(input) if input.begun => return,
            Some(input) => input.begun = true,
            // こちらが書いていない番号。CLI が自分で作った入力か、前のプロセスに渡した差し込み。
            None => {
                self.began_alone(out);
                self.inputs.push(Input {
                    token,
                    steer: true,
                    begun: true,
                    accepted: true,
                    ours: false,
                });
            }
        }
        let answer = self.answer.get_or_insert(Answer {
            me: None,
            read: Vec::new(),
        });
        answer.read.push(token);
        self.limited = None;
        out.tell(Signal::Began { token });
    }

    /// 応答中でないのに応答が進んだ。入力なしで、自分から始めた。
    fn began_alone(&mut self, out: &mut Out) {
        if self.answer.is_some() {
            return;
        }
        let token = (self.setup.new_token)();
        self.answer = Some(Answer {
            me: Some(token),
            read: Vec::new(),
        });
        self.limited = None;
        out.tell(Signal::SelfBegan { token });
    }

    fn output(&self, item: Item, out: &mut Out) {
        let (of, late) = match &self.answer {
            Some(answer) => (answer.name(), false),
            None => (self.last, self.last.is_some()),
        };
        out.tell(Signal::Output { of, late, item });
    }

    fn lifecycle(&mut self, line: &Value, out: &mut Out) {
        let token = line["command_uuid"].as_str().and_then(token_of);
        let (Some(token), Some(state)) = (token, line["state"].as_str()) else {
            return self.unknown("command_lifecycle", &line.to_string(), out);
        };
        let at = self.inputs.iter().position(|i| i.token == token);
        match (state, at) {
            // 預かっただけ。まだ始めていない。
            ("queued", Some(at)) => {
                let input = &mut self.inputs[at];
                if input.steer && !std::mem::replace(&mut input.accepted, true) {
                    out.tell(Signal::Steer {
                        token,
                        answer: SteerAnswer::Accepted,
                    });
                }
            }
            ("started", _) => self.began(token, out),
            // 読まれないまま捨てられた。CLI は、もう応答しない。
            ("cancelled", Some(at)) if !self.inputs[at].begun => {
                let input = self.inputs.remove(at);
                self.finish(&[token]);
                out.tell(match input.steer {
                    true => Signal::Steer {
                        token,
                        answer: SteerAnswer::NoAnswer,
                    },
                    false => Signal::Broken {
                        token,
                        why: Break::Interrupted,
                    },
                });
            }
            // 応答の終わりは、`result` で決める。
            ("queued" | "completed" | "cancelled", _) => {}
            _ => self.unknown("command_lifecycle", &line.to_string(), out),
        }
    }

    fn init(&mut self, line: &Value, out: &mut Out) {
        let Some(id) = text_of(line, "session_id") else {
            return self.unknown("system/init", &line.to_string(), out);
        };
        if let Some(parent) = self.setup.parent.take()
            && (id == parent || !valid_id(&id))
        {
            out.tell(Signal::Warning {
                message: "分岐した会話の番号が元と同じなので、止めます".into(),
            });
            out.close = true;
            return;
        }
        let now = (id, text_of(line, "model"));
        if self.opened.as_ref() != Some(&now) {
            self.opened = Some(now.clone());
            out.tell(Signal::Opened {
                native_id: now.0,
                model: now.1,
                effort: self.setup.effort.clone(),
            });
        }
    }

    fn status(&mut self, line: &Value, out: &mut Out) {
        match line["status"].as_str() {
            Some("requesting") if !nested(line) => {
                for token in numbers(line).iter().flatten() {
                    self.began(*token, out);
                }
                self.began_alone(out);
            }
            Some("requesting") => {}
            Some("compacting") => out.tell(Signal::Compaction {
                phase: CompactionPhase::Started,
            }),
            // 成功は、この後の `compact_boundary` で伝える。
            None => match line["compact_result"].as_str() {
                None | Some("success") => {}
                Some(_) => out.tell(Signal::Compaction {
                    phase: CompactionPhase::Failed,
                }),
            },
            Some(_) => self.unknown("system/status", &line.to_string(), out),
        }
    }

    fn stream(&mut self, line: &Value, out: &mut Out) {
        // 別のエージェントの文章は、まとまった形だけを渡す。
        if nested(line) {
            return;
        }
        let delta = &line["event"]["delta"];
        if delta["type"] == "text_delta"
            && let Some(text) = text_of(delta, "text")
        {
            self.began_alone(out);
            self.saw_delta = true;
            self.output(Item::Text(text), out);
        }
    }

    fn assistant(&mut self, line: &Value, out: &mut Out) {
        let parent = text_of(line, "parent_tool_use_id");
        if parent.is_none() {
            self.began_alone(out);
        }
        let said = parent.is_none() && std::mem::take(&mut self.saw_delta);
        for block in line["message"]["content"].as_array().into_iter().flatten() {
            let item = match (block["type"].as_str(), &parent) {
                (Some("text"), _) if said => continue,
                (Some("text"), parent) => {
                    let text = text_of(block, "text").unwrap_or_default();
                    match parent.clone() {
                        Some(call_id) => Item::Nested { call_id, text },
                        None => Item::Text(text),
                    }
                }
                (Some("tool_use"), _) => {
                    let name = text_of(block, "name").unwrap_or_default();
                    let call_id = text_of(block, "id").unwrap_or_default();
                    self.running
                        .insert(call_id.clone(), text_of(line, "agent_id"));
                    if let Some(booking) = booking_of(&name, &block["input"]) {
                        self.booking.insert(call_id.clone(), booking);
                    }
                    Item::ToolCall {
                        act: act_in(nested(line), &name, &block["input"], &call_id),
                        input: block["input"].clone(),
                        call_id,
                        name,
                    }
                }
                // 考えの途中は渡さない。
                _ => continue,
            };
            self.output(item, out);
        }
    }

    /// 予約を変える道具の結果が届いた。
    fn book(&mut self, call_id: &str, output: &Value, now: Instant) {
        match self.booking.remove(call_id) {
            None => {}
            Some(Booking::Create) => {
                let id = job_id(output).unwrap_or_else(|| call_id.to_string());
                self.booked.jobs.push(id);
            }
            Some(Booking::Delete(id)) => self.booked.jobs.retain(|job| *job != id),
            Some(Booking::Wakeup { stop }) => {
                self.booked.wakeup = (!stop).then(|| now + WAKEUP_KEPT);
            }
        }
    }

    /// 残っているものが、前に伝えたときと違えば伝える。
    pub(super) fn tell_left(&mut self, out: &mut Out) {
        let count = |tasks: &Vec<String>| u32::try_from(tasks.len()).unwrap_or(u32::MAX);
        let left = Leftover {
            running: self.tasks.as_ref().map(count),
            booked: !self.booked.jobs.is_empty() || self.booked.wakeup.is_some(),
        };
        if self.left.replace(left) != Some(left) {
            out.tell(Signal::Background(left));
        }
    }

    fn user(&mut self, line: &Value, now: Instant, out: &mut Out) {
        // ほかの知らせのない版では、折り返しが、読んだことの知らせになる。
        if line["isReplay"] == true
            && let Some(token) = line["uuid"].as_str().and_then(token_of)
            && self.inputs.iter().any(|i| i.token == token)
        {
            self.began(token, out);
        }
        for block in line["message"]["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_result" {
                continue;
            }
            let call_id = text_of(block, "tool_use_id").unwrap_or_default();
            self.running.remove(&call_id);
            match block["is_error"] == true {
                true => drop(self.booking.remove(&call_id)),
                false => self.book(&call_id, &block["content"], now),
            }
            let item = Item::ToolResult {
                permission: self.asks.settle(&call_id),
                call_id,
                output: block["content"].clone(),
                // 欄がなければ成功。
                failed: match &block["is_error"] {
                    Value::Null => Some(false),
                    other => other.as_bool(),
                },
            };
            self.output(item, out);
        }
    }

    fn quota(&mut self, line: &Value, out: &mut Out) {
        let info = &line["rate_limit_info"];
        let windows = quota_windows_of(line);
        let top = (info["status"] == "rejected").then(|| info["resetsAt"].as_i64());
        let spent = windows
            .iter()
            .filter(|w| w.status == acz_provider_traits::QuotaStatus::Exhausted);
        self.until = spent
            .filter_map(|w| w.resets_at_ms)
            .chain(top.flatten().map(acz_provider_traits::quota::epoch_to_ms))
            .max();
        if !windows.is_empty() {
            let fresh = windows.iter().map(|w| w.label.clone()).collect();
            let mut known = self.setup.quota.lock().unwrap_or_else(|p| p.into_inner());
            let update = ProviderQuotaSnapshot {
                windows,
                observed_at_ms: acz_provider_traits::quota::now_ms(),
                ..known.clone()
            };
            *known = known.merged_with(&update);
            out.tell(Signal::Quota {
                snapshot: known.clone(),
                fresh,
            });
        }
        // 上限で終わった後に、解除の時刻が変わった。
        if let (Some(told), Some(until)) = (self.limited, self.until)
            && told != Some(until)
        {
            self.limited = Some(Some(until));
            out.tell(Signal::LimitMoved { until });
        }
    }

    fn request(&mut self, line: &Value, now: Instant, out: &mut Out) {
        let request = &line["request"];
        let id = text_of(line, "request_id").unwrap_or_default();
        let (from, input, door) = match request["subtype"].as_str() {
            Some("hook_callback") => {
                let from = &request["input"];
                let door = Door::Hook {
                    request: id.clone(),
                };
                (from, from["tool_input"].clone(), door)
            }
            Some("can_use_tool") => {
                let input = request["input"].clone();
                let door = Door::CanUse {
                    request: id.clone(),
                    input: input.clone(),
                };
                (request, input, door)
            }
            // 答えないと、CLI が待ち続ける。
            other => {
                let error = "ACZ does not support this request";
                out.replies.push(
                    json!({ "type": "control_response", "response": {
                        "subtype": "error", "request_id": id, "error": error } })
                    .to_string(),
                );
                let kind = format!("control_request/{}", other.unwrap_or_default());
                return self.unknown(&kind, &line.to_string(), out);
            }
        };
        let tool = text_of(from, "tool_name").unwrap_or_default();
        let call_id = text_of(from, "tool_use_id")
            .or_else(|| text_of(request, "tool_use_id"))
            .unwrap_or_default();
        let agent = text_of(request, "agent_id").or_else(|| text_of(from, "agent_id"));
        let aside = agent.is_some() || nested(from);
        let ask = Ask {
            id: AskId(id.clone()),
            // どの応答のものか分からなくても、届ける。答えないと、CLI が待ち続ける。
            of: self.answer.as_ref().and_then(Answer::name),
            act: act_in(aside, &tool, &input, &call_id),
            outside: None,
            call_id: call_id.clone(),
            tool: tool.clone(),
            raw: input.clone(),
        };
        let inside = agent.as_deref().map_or(Some(true), |a| self.inside(a));
        let question = Question {
            id: AskId(id),
            of: ask.of,
            call_id,
            tool,
            input,
            background: inside != Some(true),
            door,
        };
        // 裏で動いていると分かっているもの以外は、止めた応答の続きとみなす。
        if self.stopping && inside != Some(false) {
            let deny = no(STOPPED);
            let door = self.asks.refuse(question, &deny);
            return out.replies.push(door.reply(&deny));
        }
        match self.asks.ask(question, now) {
            Asked::New => out.tell(Signal::Ask(ask)),
            Asked::Joined => {}
            Asked::Same(door, verdict) => out.replies.push(door.reply(&verdict)),
        }
    }

    fn finish(&mut self, read: &[Token]) {
        self.inputs.retain(|i| !read.contains(&i.token));
        self.done.extend(read);
        let extra = self.done.len().saturating_sub(DONE_KEPT);
        self.done.drain(..extra);
    }

    fn result(&mut self, line: &Value, out: &mut Out) {
        self.saw_delta = false;
        let since = &line["model_usage_since_last_result"];
        // `modelUsage` は、プロセスが始まってからの累計。
        let usages = match since.as_object().is_some_and(|m| !m.is_empty()) {
            true => usages_of(&json!({ "modelUsage": since })),
            false => usages_of(&json!({ "usage": line["usage"] })),
        };
        for usage in usages.into_iter().filter(|usage| !usage.is_unreported()) {
            self.output(Item::Usage(usage), out);
        }

        let named = numbers(line);
        let open = |id: &Token| self.inputs.iter().any(|i| i.token == *id);
        // 応答は一度に一つなので、自分から始めた応答の最中なら、どの番号でもその終わり。
        let ours = self.answer.as_ref().is_some_and(|a| a.me.is_some())
            || named.iter().flatten().any(open);
        if !ours {
            if named.is_none() {
                // どの入力のものとも言えないが、CLI の応答は終わっている。
                self.last = self.answer.take().and_then(|a| a.name()).or(self.last);
            }
            let body = self.setup.env.redact(&line.to_string());
            return out.tell(Signal::stray("result", &body));
        }
        let answer = self.answer.take();
        let me = answer.as_ref().and_then(|a| a.me);
        let mut read: Vec<Token> = me.into_iter().collect();
        let rest = match named {
            Some(ids) => ids,
            None => answer.as_ref().map_or(Vec::new(), |a| a.read.clone()),
        };
        read.extend(rest);
        let name = answer
            .as_ref()
            .and_then(Answer::name)
            .or(read.first().copied());
        let unread: Vec<Token> = self
            .inputs
            .iter()
            .filter(|i| i.steer && !i.begun && !read.contains(&i.token))
            .map(|i| i.token)
            .collect();
        let broken = self.broken(line);
        // こちらが止めたときは、まだ始まっていない新しい入力も、後から動き出してはいけない。
        let waiting = self.interrupted.is_some()
            && self
                .inputs
                .iter()
                .any(|i| !i.begun && !read.contains(&i.token));

        // 裏で動くエージェントからの問い合わせは、応答が終わっても続く。
        let stopped = broken.is_some();
        let deny = no("応答が終わりました");
        let ended = |q: &Question<Door>| q.of.is_some() && q.of == name && !q.background;
        // 中断を求めた直後に終わりが届いても、取り下げた問い合わせを先に伝える
        drop_asks(out, std::mem::take(&mut self.given_up), &no(STOPPED));
        let gone = self.asks.refuse_where(ended, &deny);
        drop_asks(out, gone, &deny);
        self.running.clear();

        match broken {
            None => {
                let point = self.point.take();
                let stops = line["safety_stops"].as_i64().unwrap_or(0);
                out.tell(Signal::Completed {
                    read: read.clone(),
                    unread,
                    point,
                    doubt: (stops > 0)
                        .then(|| format!("安全の仕組みによる停止が {stops} 回あります")),
                });
                self.finish(&read);
            }
            Some(why) => {
                self.point = None;
                let ours = |t: &Token| self.inputs.iter().any(|i| i.ours && i.token == *t);
                let mine: Vec<Token> = read.iter().copied().filter(ours).collect();
                for token in &mine {
                    self.began(*token, out);
                }
                self.answer = None;
                if let Break::Limit { until, .. } = &why {
                    self.limited = Some(*until);
                }
                // 規則が知っている番号で伝える。CLI が付けた番号では、記録にしかならない。
                if let Some(token) = mine.first().copied().or(me) {
                    out.tell(Signal::Broken { token, why });
                }
                self.finish(&read);
                // CLI は、残った入力で応答を続ける。終わったはずの会話が動き出さないようにする。
                out.close = waiting || !unread.is_empty();
                self.finish(&unread);
            }
        }
        self.last = name;
        // 終わりと行き違った中断は、次の応答に効き得るので、待ち続ける。
        if stopped || self.inputs.is_empty() {
            self.interrupted = None;
            // 止めるまでの間に、残った入力の応答が道具を使おうとするかもしれない。
            self.stopping = out.close;
        }
    }

    /// 最後まで終わらなかったなら、そのわけ。
    fn broken(&self, line: &Value) -> Option<Break> {
        let sub = line["subtype"].as_str().unwrap_or_default();
        let failed = line["is_error"] == true || sub != "success";
        let message = text_of(line, "result").filter(|text| !text.is_empty());
        let end = line["terminal_reason"].as_str().unwrap_or_default();
        match line["stop_reason"].as_str() {
            _ if end.starts_with("aborted") => return Some(Break::Interrupted),
            Some("refusal") => return Some(Break::Refused { message }),
            Some("max_tokens") => return Some(Break::CutShort),
            _ if !failed => return None,
            _ => {}
        }
        let limit =
            line["api_error_status"] == 429 || message.as_deref().is_some_and(looks_like_limit);
        Some(match sub {
            _ if limit => Break::Limit {
                until: self.until,
                message,
            },
            "error_max_turns" => Break::CutShort,
            _ if self.interrupted.is_some() => Break::Interrupted,
            _ => Break::Failed { message },
        })
    }
}

impl Reader for ClaudeReader {
    fn next_deadline(&self) -> Option<Instant> {
        self.asks
            .next_deadline()
            .into_iter()
            .chain(self.interrupted)
            .chain(self.booked.wakeup)
            .min()
    }

    fn tick(&mut self, now: Instant) -> Out {
        const LATE: &str = "長く答えがなかったので、拒否しました";
        let mut out = Out::default();
        let deny = no(LATE);
        drop_asks(&mut out, self.asks.expire(now, &deny), &deny);
        if self.interrupted.is_some_and(|until| until <= now) {
            self.interrupted = None;
            out.tell(Signal::Warning {
                message: "中断の結果が届かないので、プロセスを止めます".into(),
            });
            out.close = true;
        }
        self.booked.wakeup = self.booked.wakeup.filter(|until| *until > now);
        self.tell_left(&mut out);
        out
    }

    fn line(&mut self, text: &str, now: Instant) -> Out {
        let mut out = Out::default();
        self.spoke = true;
        match serde_json::from_str::<Value>(text) {
            Ok(line) if line.is_object() => self.read(&line, now, &mut out),
            _ => self.unknown("text", text, &mut out),
        }
        self.tell_left(&mut out);
        out
    }

    fn exit(&mut self, exit: Exit) -> Out {
        let mut out = Out::default();
        self.waiting.clear();
        for gone in self.asks.drop_where(|_| true) {
            out.tell(Signal::AskGone {
                id: gone.id,
                why: "プロセスが終わりました".into(),
            });
        }
        // 送信済みの Turn の番号になり得るものを、先に見る。
        let sent = self.inputs.iter().find(|i| !i.steer).map(|i| i.token);
        let last = sent
            .or(self.answer.as_ref().and_then(Answer::name))
            .or(self.inputs.first().map(|i| i.token));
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

/// 別のエージェントからのものか。
fn nested(line: &Value) -> bool {
    !line["parent_tool_use_id"].is_null() || !line["agent_id"].is_null()
}

/// `user_message_uuids`。欄がないか空なら `None`。
fn numbers(line: &Value) -> Option<Vec<Token>> {
    let ids = line["user_message_uuids"].as_array()?;
    let tokens = ids.iter().filter_map(|id| token_of(id.as_str()?));
    (!ids.is_empty()).then(|| tokens.collect())
}

/// 中身の分かる内蔵の道具。
///
/// 次は入れない：別のエージェントを動かす（中の道具がフックに届くかは、まだ確かめていない）、
/// 後から応答を始める、許可のモードを変える、利用者に尋ねる、外へ公開する。
const INNER: &[&str] = &[
    "TodoWrite",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskUpdate",
    "TaskOutput",
    "TaskStop",
    "BashOutput",
    "KillShell",
    "ToolSearch",
    "Skill",
    "CronList",
];

/// `aside` は、別のエージェントの道具。シェルの現在地が会話のものと違うので、分からないとする。
fn act_in(aside: bool, tool: &str, input: &Value, call_id: &str) -> ToolAct {
    match act_of(tool, input, call_id) {
        ToolAct::Shell { command, shell, .. } if aside => ToolAct::Shell {
            command,
            shell,
            cwd: ShellOrigin::Unknown,
        },
        act => act,
    }
}

fn act_of(tool: &str, input: &Value, call_id: &str) -> ToolAct {
    if let Some((server, name)) = tool
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        return ToolAct::Mcp {
            server: server.into(),
            tool: name.into(),
        };
    }
    match tool {
        "WebFetch" => {
            let url = text_of(input, "url");
            return url.map_or(ToolAct::Unknown, |url| ToolAct::Web { url: Some(url) });
        }
        "WebSearch" => return ToolAct::Web { url: None },
        name if INNER.contains(&name) => return ToolAct::Inner { name: name.into() },
        _ => {}
    }
    match intent_of(tool, input) {
        ToolIntent::Shell { command, .. } => ToolAct::Shell {
            command,
            shell: match tool {
                "Bash" => Shell::Posix,
                _ => Shell::PowerShell,
            },
            cwd: ShellOrigin::Tracked {
                call_id: Some(call_id.to_string()).filter(|id| !id.is_empty()),
            },
        },
        ToolIntent::FileRead { path } => ToolAct::Read { path },
        ToolIntent::FileSearch { path } => ToolAct::Search { path },
        ToolIntent::FileWrite { path } => ToolAct::Write { path },
        ToolIntent::FileDelete { path } => ToolAct::Delete { path },
        ToolIntent::Other => ToolAct::Unknown,
    }
}

#[cfg(test)]
mod tests;
