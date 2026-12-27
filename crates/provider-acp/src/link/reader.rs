//! agy の知らせを、合図に変える。
//!
//! agy は、入力を受け取ったことも、どの入力の出力かも知らせない。一度に渡す入力は一つだけとし、
//! 最初の出力を受領、`session/prompt` の返事を完了とする。

use std::collections::HashSet;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use acz_provider_traits::link::{
    Ask, AskId, Asked, Asks, Break, Dropped, EnvVars, Exit, Got, Item, Leftover, Out, Question,
    Reader, Rpc, RpcError, Signal, Token, Unwritten, Verdict,
};
use acz_provider_traits::{ContextUsage, Usage};
use serde_json::{Value, json};

use super::acts::{act_of, name_of};
use super::intent::{ToolCalls, intent_in};
use super::options::ConfigOptions;
use super::text_of;

/// 尋ねるモード。ほかのモードでは、道具が問い合わせずに動く。
pub(super) const ASKING: &str = "default";
const STOPPED: &str = "中断しました";
/// 後で自分から始める予約を作る、道具と命令の名前。
const SCHEDULE: &str = "schedule";

/// 入力と関係なく届く知らせ。何か出したことに数えない。
const NOISE: [&str; 4] = [
    "available_commands_update",
    "config_option_update",
    "current_mode_update",
    "usage_update",
];

/// こちらからの要求。
pub(super) enum Call {
    /// 会話を開くまでの要求。呼んだ側が待つ。
    Open(Sender<Result<Value, RpcError>>),
    Prompt(Token),
}

/// 問い合わせへの答え方。
pub(super) struct Door {
    id: Value,
    options: Value,
}

struct Answer {
    token: Token,
    begun: bool,
    /// この応答の、ここまでの累計。
    usage: Value,
    /// 文章か道具を出した。
    produced: bool,
}

/// 応答の外に残っているもの。
///
/// 裏に回したコマンド（`IsDaemon` が偽）は、終わるまで応答が終わらないので、応答が終われば残っていない。
#[derive(Default)]
struct Work {
    /// 始まって、終わりの知らせがまだない道具。
    tools: HashSet<String>,
    /// 応答が終わっても動き続け得るものを始めた。終わったことは分からない。
    daemon: bool,
    /// 後で自分から始める予約を作った。消えたことは分からない。
    booked: bool,
    /// 最後に伝えた、残っているもの。
    told: Option<Leftover>,
}

/// 起動の時に決まること。
pub(super) struct Setup {
    pub env: EnvVars,
    pub cwd: String,
    pub ask_limit: Duration,
    pub interrupt_limit: Duration,
}

pub(super) struct AcpReader {
    setup: Setup,
    pub(super) rpc: Rpc<Call>,
    session: String,
    model: Option<String>,
    /// 開き終えた。その前に届くのは、流し直された過去の発言。
    open: bool,
    /// 尋ねるモードになっていると確かめた。
    asking: bool,
    /// 流し直された会話の、最後の発言の番号。分岐の位置を確かめるために使う。
    replayed: Option<String>,

    answer: Option<Answer>,
    last: Option<Token>,
    spoke: bool,
    asks: Asks<Door>,
    calls: ToolCalls,
    work: Work,
    /// 今の応答の、最後の発言の番号。
    point: Option<String>,
    interrupted: Option<Instant>,
    /// 中断を求めてから、その応答が終わるまで。その間に届いた問い合わせは、渡さずに拒否する。
    stopping: bool,
    /// 中断を求めたときに、待っていた問い合わせ。
    given_up: Vec<Dropped<Door>>,
}

fn reply(rpc: &Rpc<Call>, door: Door, allow: Option<bool>) -> String {
    // 合う選択肢がなければ、選ばずに取り消す。「いつも許可」は選ばない。
    let choice = allow.and_then(|allow| choose_once(&door.options, allow));
    let outcome = match choice {
        Some(id) => json!({ "outcome": "selected", "optionId": id }),
        None => json!({ "outcome": "cancelled" }),
    };
    rpc.respond(&door.id, json!({ "outcome": outcome }))
}

/// 1 回だけ効く選択肢。拒否は、なければ「いつも拒否」でもよい。
fn choose_once(options: &Value, allow: bool) -> Option<String> {
    if !allow {
        return choose_option(options, false);
    }
    let mut options = options.as_array()?.iter();
    text_of(options.find(|o| o["kind"] == "allow_once")?, "optionId")
}

fn no(reason: &str) -> Verdict {
    Verdict::Deny {
        reason: reason.into(),
    }
}

impl AcpReader {
    pub(super) fn new(setup: Setup) -> Self {
        Self {
            asks: Asks::new(setup.ask_limit),
            setup,
            rpc: Rpc::new(true),
            session: String::new(),
            model: None,
            open: false,
            asking: false,
            replayed: None,
            answer: None,
            last: None,
            spoke: false,
            calls: ToolCalls::default(),
            work: Work::default(),
            point: None,
            interrupted: None,
            stopping: false,
            given_up: Vec::new(),
        }
    }

    // ---- 呼ぶ側から ----

    /// 流し直された会話の、最後の発言の番号。
    pub(super) fn replayed(&self) -> Option<&str> {
        self.replayed.as_deref()
    }

    /// 会話が開いて、設定も終わった。
    pub(super) fn opened(&mut self, session: String, options: &ConfigOptions) -> Signal {
        let (model, effort) = options.current();
        self.session.clone_from(&session);
        self.model.clone_from(&model);
        self.open = true;
        Signal::Opened {
            native_id: session,
            model,
            effort,
        }
    }

    pub(super) fn prompt(
        &mut self,
        token: Token,
        prompt: Value,
    ) -> Result<(i64, String), Unwritten> {
        // 応答中に二つ目を送ると、一つ目の完了が先に返り、取り違える。
        if self.answer.is_some() {
            return Err(Unwritten::Busy);
        }
        self.answer = Some(Answer {
            token,
            begun: false,
            usage: Value::Null,
            produced: false,
        });
        self.spoke = false;
        self.point = None;
        // 予約は、`/schedule` でも作れる
        let asks = |block: &Value| {
            let text = block["text"].as_str().unwrap_or_default().trim_start();
            text.strip_prefix('/')
                .is_some_and(|rest| rest.starts_with(SCHEDULE))
        };
        self.work.booked |= prompt.as_array().is_some_and(|all| all.iter().any(asks));
        let params = json!({ "sessionId": self.session, "prompt": prompt });
        Ok(self
            .rpc
            .request("session/prompt", params, Call::Prompt(token)))
    }

    /// 書かなかった入力を忘れる。
    pub(super) fn withdraw(&mut self, id: i64) {
        self.rpc.forget(id);
        self.answer = None;
    }

    pub(super) fn answer(&mut self, id: &AskId, verdict: &Verdict) -> Option<Vec<String>> {
        let doors = self.asks.answer(id, verdict)?;
        let allow = Some(*verdict == Verdict::Allow);
        let lines = doors.into_iter().map(|door| reply(&self.rpc, door, allow));
        Some(lines.collect())
    }

    /// 今の応答をやめるよう求める行。
    pub(super) fn interrupt(&mut self, now: Instant) -> Result<String, Unwritten> {
        if self.answer.is_none() {
            return Err(Unwritten::NotAnswering);
        }
        self.interrupted = Some(now + self.setup.interrupt_limit);
        self.stopping = true;
        let gone = self.asks.refuse_where(|q| !q.background, &no(STOPPED));
        self.given_up.extend(gone);
        let params = json!({ "sessionId": self.session });
        Ok(self.rpc.notify("session/cancel", params))
    }

    /// 中断を求めた後は、待っている問い合わせに、取り消しを返す決まり。
    pub(super) fn give_up_asks(&mut self) -> Out {
        let mut out = Out::default();
        let gone = std::mem::take(&mut self.given_up);
        self.drop_asks(&mut out, gone, STOPPED);
        out
    }

    // ---- 応答 ----

    fn drop_asks(&self, out: &mut Out, gone: Vec<Dropped<Door>>, why: &str) {
        out.drop_asks(gone, why, |door| reply(&self.rpc, door, None));
    }

    /// 応答の中身が、初めて届いた。
    fn began(&mut self, out: &mut Out) {
        if let Some(answer) = &mut self.answer {
            answer.produced = true;
            if !std::mem::replace(&mut answer.begun, true) {
                let token = answer.token;
                out.tell(Signal::Began { token });
            }
        }
    }

    fn output(&self, item: Item, out: &mut Out) {
        let (of, late) = match &self.answer {
            Some(answer) => (Some(answer.token), false),
            None => (self.last, self.last.is_some()),
        };
        out.tell(Signal::Output { of, late, item });
    }

    fn unknown(&self, kind: &str, body: &Value, out: &mut Out) {
        out.tell(Signal::unknown(
            kind,
            &self.setup.env.redact(&body.to_string()),
        ));
    }

    /// 使用量は、応答の中の累計で届く。応答が終わるときに、一度だけ数える。
    fn count(&self, usage: &Value, out: &mut Out) {
        let number = |key: &str| usage[key].as_i64();
        let used = Usage {
            model: self.model.clone(),
            input_tokens: number("inputTokens"),
            output_tokens: number("outputTokens"),
            cache_read_tokens: number("cachedReadTokens"),
            cache_write_tokens: number("cachedWriteTokens"),
            cost_usd: None,
        };
        if !used.is_unreported() {
            self.output(Item::Usage(used), out);
        }
    }

    fn prompt_reply(&mut self, token: Token, reply: Result<Value, RpcError>, out: &mut Out) {
        let Some(answer) = self.answer.take_if(|answer| answer.token == token) else {
            return;
        };
        // 中断で取り下げた問い合わせは、中断の結果より先に知らせる。呼んだ側の知らせより、返事が先に着くことがある。
        let gone = std::mem::take(&mut self.given_up);
        self.drop_asks(out, gone, STOPPED);
        let told = reply.as_ref().map_or(&Value::Null, |value| &value["usage"]);
        // 数を入れない返事でも、途中で知らされた分は使っている。
        let usage = match told.is_null() {
            true => answer.usage.clone(),
            false => told.clone(),
        };
        // `/compact` は、何も言わずに終わる。使った量が出ていれば、動いた証拠になる。
        let nothing = !answer.produced && usage.is_null();
        self.answer = Some(answer);
        self.count(&usage, out);
        self.answer = None;

        const ENDED: &str = "応答が終わりました";
        let ended = |q: &Question<Door>| q.of == Some(token) && !q.background;
        let gone = self.asks.refuse_where(ended, &no(ENDED));
        self.drop_asks(out, gone, ENDED);
        let why = match reply {
            Err(error) => failure(&error),
            Ok(value) => match value["stopReason"].as_str() {
                Some("end_turn") => {
                    let doubt = "何も出さずに終わりました".to_string();
                    out.tell(Signal::Completed {
                        read: vec![token],
                        unread: Vec::new(),
                        point: self.point.take(),
                        doubt: nothing.then_some(doubt),
                    });
                    return self.ended(token, out);
                }
                Some("cancelled") => Break::Interrupted,
                Some("max_tokens" | "max_turn_requests") => Break::CutShort,
                Some("refusal") => Break::Refused { message: None },
                other => Break::Failed {
                    message: Some(format!("stopReason: {}", other.unwrap_or("なし"))),
                },
            },
        };
        out.tell(Signal::Broken { token, why });
        self.ended(token, out);
    }

    fn ended(&mut self, token: Token, out: &mut Out) {
        self.last = Some(token);
        if self.work.told.is_some() {
            self.tell_left(out);
        }
        self.point = None;
        self.interrupted = None;
        self.stopping = false;
    }

    /// 残っているものが、前に伝えたときと違えば伝える。
    pub(super) fn tell_left(&mut self, out: &mut Out) {
        let unsure = self.work.daemon || !self.work.tools.is_empty();
        let left = Leftover {
            running: (!unsure).then_some(0),
            booked: self.work.booked,
        };
        if self.work.told.replace(left) != Some(left) {
            out.tell(Signal::Background(left));
        }
    }

    // ---- CLI から ----

    fn read(&mut self, line: &Value, now: Instant, out: &mut Out) {
        match self.rpc.read(line) {
            Got::Notice { method, params } if method == "session/update" => {
                self.update(&params, out);
            }
            Got::Notice { method, params } => {
                self.spoke = true;
                self.unknown(&method, &params, out);
            }
            Got::Request { id, method, params } => {
                self.spoke = true;
                self.request(id, &method, params, now, out);
            }
            Got::Reply(Call::Open(waiting), reply) => {
                // 口の側が受け取る前に、次の知らせが届く。確かめ終えたことは、ここで覚える。
                if let Ok(value) = &reply
                    && mode_of(value) == Some(ASKING)
                {
                    self.asking = true;
                }
                drop(waiting.send(reply));
            }
            Got::Reply(Call::Prompt(token), reply) => {
                self.spoke = true;
                self.prompt_reply(token, reply, out);
            }
            Got::Odd => {
                self.spoke = true;
                self.unknown("reply", line, out);
            }
        }
    }

    fn update(&mut self, params: &Value, out: &mut Out) {
        let update = &params["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        self.mode(update, out);
        // 会話を開く返事までに届く発言は、過去のものを流し直している。新しい出力にしない。
        if !self.open {
            if kind == "agent_message_chunk" {
                self.replayed = text_of(update, "messageId");
            } else if !NOISE.contains(&kind) && kind != "session_info_update" {
                self.replayed = None;
            }
            return;
        }
        let counted = !update["_meta"]["antigravity"]["turnUsage"].is_null();
        self.spoke |= counted || !NOISE.contains(&kind);
        let text = || text_of(&update["content"], "text").unwrap_or_default();
        // 別のエージェントの会話。
        let nested = params["sessionId"] != self.session.as_str();
        match kind {
            "agent_message_chunk" if nested => {
                let call_id = text_of(params, "sessionId").unwrap_or_default();
                self.output(
                    Item::Nested {
                        call_id,
                        text: text(),
                    },
                    out,
                );
            }
            "agent_message_chunk" => {
                self.began(out);
                self.point = text_of(update, "messageId").filter(|id| !id.trim().is_empty());
                match update["content"]["type"].as_str() {
                    Some("text") => self.output(Item::Text(text()), out),
                    _ => self.unknown("agent_message_chunk", update, out),
                }
            }
            "tool_call" | "tool_call_update" if nested => self.tool(kind, update, out),
            "agent_thought_chunk" | "plan" if nested => {}
            "agent_thought_chunk" | "plan" => {
                self.point = None;
                self.began(out);
            }
            "tool_call" | "tool_call_update" => {
                self.point = None;
                self.began(out);
                self.tool(kind, update, out);
            }
            "usage_update" => {
                if let Some(answer) = self.answer.as_mut().filter(|_| counted) {
                    answer.usage = update["_meta"]["antigravity"]["turnUsage"].clone();
                }
                let number = |key: &str| update[key].as_i64();
                let context = number("used").zip(number("size"));
                let context = context.and_then(|(used, size)| ContextUsage::new(used, size));
                self.output(Item::Context(context), out);
            }
            "config_option_update"
            | "current_mode_update"
            | "available_commands_update"
            | "session_info_update"
            // 自分の入力の折り返し。
            | "user_message_chunk" => {}
            _ => self.unknown(&format!("session/update/{kind}"), update, out),
        }
    }

    /// 尋ねないモードに変わったら、使わせない。
    fn mode(&mut self, update: &Value, out: &mut Out) {
        let now = text_of(update, "currentModeId").or(mode_of(update).map(str::to_string));
        if self.asking
            && let Some(mode) = now.filter(|mode| mode != ASKING)
        {
            self.asking = false;
            out.tell(Signal::Warning {
                message: format!("agy が、尋ねないモード（{mode}）に変わったので、止めます"),
            });
            out.close = true;
        }
    }

    fn tool(&mut self, kind: &str, update: &Value, out: &mut Out) {
        let call_id = text_of(update, "toolCallId").unwrap_or_default();
        self.calls.observe(update);
        let status = update["status"].as_str();
        let name = name_of(update);
        // どちらの知らせにも、引数が付く
        self.work.daemon |= !matches!(
            update["rawInput"]["IsDaemon"],
            Value::Null | Value::Bool(false)
        );
        match status {
            Some("completed" | "failed") => {
                self.work.tools.remove(&call_id);
                self.work.booked |= name == SCHEDULE && status == Some("completed");
            }
            // 終わった後に、状態のない知らせが来ても、また始まったとはしない
            None if kind != "tool_call" => {}
            _ => drop(self.work.tools.insert(call_id.clone())),
        }
        if self.answer.is_none() && self.work.told.is_some() {
            self.tell_left(out);
        }
        if kind == "tool_call" {
            let intent = intent_in(update, Some(&self.setup.cwd));
            self.output(
                Item::ToolCall {
                    call_id: call_id.clone(),
                    name,
                    input: update["rawInput"].clone(),
                    act: act_of(update, intent),
                },
                out,
            );
        }
        if let Some(status @ ("completed" | "failed")) = status {
            let output = match update["rawOutput"].is_null() {
                true => update["content"].clone(),
                false => update["rawOutput"].clone(),
            };
            let item = Item::ToolResult {
                permission: self.asks.settle(&call_id),
                call_id,
                output,
                failed: Some(status == "failed"),
            };
            self.output(item, out);
        }
    }

    fn request(&mut self, id: Value, method: &str, params: Value, now: Instant, out: &mut Out) {
        if method != "session/request_permission" {
            // ファイルの読み書きや端末は、引き受けていない。
            let refusal = self.rpc.refuse(&id, "Method not found");
            out.replies.push(refusal);
            return self.unknown(method, &params, out);
        }
        // 別のエージェントの会話からのもの。
        let background = params["sessionId"] != self.session.as_str();
        if !background {
            self.began(out);
        }
        let mut call = params["toolCall"].clone();
        let intent = self.calls.permission(Some(&self.setup.cwd), &mut call);
        let ask = Ask {
            id: AskId(id.to_string()),
            of: self.answer.as_ref().map(|answer| answer.token),
            call_id: text_of(&call, "toolCallId").unwrap_or_default(),
            tool: name_of(&call),
            act: act_of(&call, intent),
            outside: None,
            raw: call.clone(),
        };
        let question = Question {
            id: ask.id.clone(),
            of: ask.of,
            call_id: ask.call_id.clone(),
            tool: ask.tool.clone(),
            // 同じ呼び出しでも、もう一度尋ねられたら、改めて確かめる。
            input: json!([id, call]),
            background,
            door: Door {
                id,
                options: params["options"].clone(),
            },
        };
        if self.stopping && !background {
            let door = self.asks.refuse(question, &no(STOPPED));
            return out.replies.push(reply(&self.rpc, door, None));
        }
        match self.asks.ask(question, now) {
            Asked::New => out.tell(Signal::Ask(ask)),
            Asked::Joined => {}
            Asked::Same(door, verdict) => {
                let allow = Some(verdict == Verdict::Allow);
                out.replies.push(reply(&self.rpc, door, allow));
            }
        }
    }
}

/// 設定の一覧に出る、今のモード。
/// 許可の選択肢から、回答に合うものを選ぶ。1 回限りのものを優先する。
fn choose_option(options: &Value, allow: bool) -> Option<String> {
    let wanted: &[&str] = if allow {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    let options = options.as_array()?;
    wanted.iter().find_map(|kind| {
        options
            .iter()
            .find(|option| option["kind"] == *kind)
            .and_then(|option| text_of(option, "optionId"))
    })
}

/// 利用上限に達したことを示す文面か。
fn is_limit_text(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "rate limit",
        "quota",
        "usage limit",
        "resource exhausted",
        "resource_exhausted",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

pub(super) fn mode_of(value: &Value) -> Option<&str> {
    let options = value["configOptions"].as_array()?;
    let mode = options.iter().find(|option| option["id"] == "mode")?;
    mode["currentValue"].as_str()
}

fn failure(error: &RpcError) -> Break {
    let message = Some(error.message.clone()).filter(|text| !text.is_empty());
    if error.code != 429 && !is_limit_text(&error.message) {
        return Break::Failed { message };
    }
    let at = &error.data["resetsAt"];
    let text = at
        .as_str()
        .and_then(acz_provider_traits::quota::parse_rfc3339_ms);
    let until = at
        .as_i64()
        .map(acz_provider_traits::quota::epoch_to_ms)
        .or(text);
    Break::Limit { until, message }
}

impl Reader for AcpReader {
    fn line(&mut self, text: &str, now: Instant) -> Out {
        let mut out = Out::default();
        match serde_json::from_str::<Value>(text) {
            Ok(line) if line.is_object() => self.read(&line, now, &mut out),
            _ => {
                self.spoke = true;
                self.unknown("text", &json!(text), &mut out);
            }
        }
        out
    }

    fn next_deadline(&self) -> Option<Instant> {
        let asks = self.asks.next_deadline();
        asks.into_iter().chain(self.interrupted).min()
    }

    fn tick(&mut self, now: Instant) -> Out {
        const LATE: &str = "長く答えがなかったので、拒否しました";
        let mut out = Out::default();
        let gone = self.asks.expire(now, &no(LATE));
        out.drop_asks(gone, LATE, |door| reply(&self.rpc, door, Some(false)));
        if self.interrupted.is_some_and(|until| until <= now) {
            self.interrupted = None;
            out.tell(Signal::Warning {
                message: "中断の結果が届かないので、プロセスを止めます".into(),
            });
            out.close = true;
        }
        out
    }

    fn exit(&mut self, exit: Exit) -> Out {
        let mut out = Out::default();
        self.rpc.forget_all();
        for gone in self.asks.drop_where(|_| true) {
            out.tell(Signal::AskGone {
                id: gone.id,
                why: "プロセスが終わりました".into(),
            });
        }
        if let Some(answer) = &self.answer {
            self.count(&answer.usage.clone(), &mut out);
        }
        let last = self.answer.as_ref().map(|answer| answer.token);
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
