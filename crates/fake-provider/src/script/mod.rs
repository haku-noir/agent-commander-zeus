//! 台本のとおりに動く偽の CLI の、3 つのプロバイダに共通する部分。
//!
//! 標準入力を読む側は、実物がすぐ返すもの（挨拶、差し込みの返事など）を返し、入力と回答を
//! ためる。台本を進める側は、1 行ずつ実行する。出力の形は [`Wire`] がプロバイダごとに持つ。

mod acp;
mod claude;
mod codex;
mod parse;
mod record;
mod session;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{Provider, RECORD_ENV, SESSION_ENV};
pub(crate) use acp::print_usage;
use parse::{Action, Line, Status, SteerMode};
use record::Record;
use session::{Open, Past, Session};

/// `run` の語。`<` で始まれば、残りの名前のファイルの中身に替える。台本を書いた後で決まる番号を渡すため。
fn from_file(word: &str) -> String {
    let file = word.strip_prefix('<').map(std::fs::read_to_string);
    match file {
        Some(Ok(text)) => text.trim().into(),
        _ => word.into(),
    }
}

/// 1 行出して、すぐに流す。
fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// 受け取った入力。
#[derive(Default)]
struct Input {
    /// 入力の番号（Claude の `uuid`、Codex の `clientUserMessageId`）。
    id: Value,
    /// 返事を待っている JSON-RPC の番号。
    rpc: Value,
    text: String,
    /// 応答中に、次の応答へ回すと指定して届いた。
    later: bool,
    announced: bool,
    /// 台本が取り出した。
    taken: bool,
    /// 応答を始めた。
    opener: bool,
    /// 読んだ。
    acked: bool,
    /// 完了の知らせに入れた。
    done: bool,
}

/// 進んでいる応答。
#[derive(Default)]
struct Turn {
    id: String,
    output: String,
    /// 分岐の位置に使う番号。
    point: String,
    /// これから `isReplay` を出す入力（Claude）。
    replay: Vec<usize>,
    self_started: bool,
}

#[derive(Debug, Clone, Copy)]
struct Usage {
    input: i64,
    output: i64,
    cached: i64,
    window: Option<i64>,
}

/// 失敗で終わる理由。
struct Failure {
    message: String,
    /// JSON-RPC のエラーの番号。
    code: i64,
    codex_info: &'static str,
    api_status: Option<u16>,
    resets_at: Option<i64>,
}

/// 問い合わせへの答え。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Decision {
    Allow,
    Deny(String),
    /// フックが判断しなかった（`ask` か、判断の欄がない）。
    Pass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Ok,
    Failed,
    Denied,
}

#[derive(Default)]
struct Call {
    id: String,
    command: Option<String>,
    path: Option<String>,
    mcp: Option<String>,
    outside: Option<String>,
}

struct State {
    provider: Provider,
    dir: PathBuf,
    record: Record,
    script: Vec<Line>,
    /// この会話で実行する行。会話を開くまでは無い。
    lines: Option<Vec<Line>>,
    /// 何回目に開いた会話か。
    open: u32,
    session: Session,
    inputs: Vec<Input>,
    turn: Option<Turn>,
    last_turn: String,
    turns: u32,
    seq: u32,
    /// 回答を待っている問い合わせ（許可、フック）の番号と、届いた回答。
    asking: HashMap<String, Option<Decision>>,
    /// `initialize` で登録された `PreToolUse` のフックの番号（Claude）。
    hook: Option<String>,
    /// この応答で拒否した道具（Claude の `permission_denials`）。
    denials: Vec<Value>,
    /// 許可されて、直後の `run` が実行する呼び出し。
    approved: Option<Call>,
    interrupted: bool,
    ignore_interrupt: bool,
    /// 応答の終わりを、会話の記録に書く（Codex）。
    rollout: bool,
    eof: bool,
    compacting: bool,
    lifecycle: bool,
    steer: (SteerMode, Option<String>),
    usage: Option<Usage>,
    total_usage: (i64, i64, i64),
    /// 選んだモデル、努力度、モード（agy）。
    choices: (String, String, String),
    /// 再開の後に、もう一度知らせる使用量（Codex）。
    usage_again: Option<Value>,
    /// Codex の、進んでいる圧縮の項目の番号。
    compact_item: String,
    /// Codex の `thread/queue/add` で預かった入力。
    staged: Option<(Value, String)>,
}

impl State {
    fn next(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{}-{}", self.open.max(1), self.seq)
    }

    /// 会話を開き、この回の台本を選ぶ。
    fn open_session(&mut self, how: Open, instructions: Option<String>) -> Result<(), String> {
        let (number, claimed) = record::claim(&self.dir, "open-").map_err(|e| e.to_string())?;
        let id = session_id(number);
        // 開けなかった会話は、回数に数えない。
        self.session =
            Session::open(&self.dir, self.provider, id, how, instructions).inspect_err(|_| {
                let _ = std::fs::remove_dir(&claimed);
            })?;
        self.open = number;
        match parse::section(&self.script, number) {
            Ok(lines) => self.lines = Some(lines),
            Err(why) => self.fail(&why),
        }
        let session = json!({ "id": self.session.id, "open": number });
        self.record.add("session", session);
        Ok(())
    }

    fn fail(&mut self, why: &str) -> ! {
        self.record.add("error", json!({ "message": why }));
        eprintln!("{why}");
        std::process::exit(2);
    }

    /// 中断の要求。応答が開く前に届いたものは、開くまで保つ。
    fn interrupt(&mut self) {
        let waiting = self.turn.is_some() || self.inputs.iter().any(|i| !i.done);
        self.interrupted |= waiting && !self.ignore_interrupt;
    }

    fn open_turn(&mut self) {
        if self.turn.is_some() {
            return;
        }
        self.turns += 1;
        let id = format!("turn-{}-{}", self.open, self.turns);
        self.record.add(
            "turn",
            json!({ "turn": id, "instructions": self.session.effective }),
        );
        self.last_turn = id.clone();
        self.turn = Some(Turn {
            point: id.clone(),
            id,
            ..Turn::default()
        });
    }

    /// 応答の出力に書き足す。
    fn said(&mut self, text: &str) {
        if let Some(turn) = &mut self.turn {
            turn.output.push_str(text);
        }
    }

    /// 台本が指定した入力。番号がまだ届いていなければ、誤りとして止まる。
    fn picked(&mut self, numbers: &[usize]) -> Vec<usize> {
        if let Some(bad) = numbers.iter().find(|n| **n == 0 || **n > self.inputs.len()) {
            let why = format!("入力 {bad} は届いていません");
            self.fail(&why);
        }
        numbers.iter().map(|n| n - 1).collect()
    }

    fn input_where(&self, wanted: impl Fn(&Input) -> bool) -> Vec<usize> {
        (0..self.inputs.len())
            .filter(|i| wanted(&self.inputs[*i]))
            .collect()
    }
}

/// プロバイダごとの、受け取り方と出力の形。実物にない動きは、台本の確かめで除いてある。
trait Wire: Send + Sync {
    /// 標準入力の 1 行を処理する。
    fn receive(&self, state: &mut State, message: Value);
    /// 応答を始める入力を、受け取ったと知らせる。
    fn announce(&self, state: &mut State, input: usize);
    fn ack(&self, _state: &mut State, _picked: &[usize], _first: bool) {}
    fn say(&self, state: &mut State, chunks: &[String]);
    fn call(&self, state: &mut State, call: &Call);
    /// フックが登録されていれば呼び出して、回答と突き合わせる番号を返す。
    fn hook(&self, _state: &mut State, _call: &Call) -> Option<String> {
        None
    }
    /// フックが拒否したときに、道具の結果になる文。
    fn hook_denial(&self, _call: &Call, reason: &str) -> String {
        reason.to_string()
    }
    /// 許可を求め、回答と突き合わせる番号を返す。
    fn permission(&self, state: &mut State, call: &Call) -> String;
    fn result(&self, state: &mut State, call: &Call, output: &str, outcome: Outcome);
    fn usage(&self, _state: &mut State) {}
    fn quota(&self, _state: &mut State, _used_percent: f64, _resets_at: i64) {}
    fn compact_begin(&self, _state: &mut State) {}
    fn compact_end(&self, _state: &mut State, _failed: bool) {}
    fn self_start(&self, _state: &mut State) {}
    fn background(&self, _state: &mut State, _running: u32) {}
    fn book(&self, _state: &mut State, _cancel: bool) {}
    fn safety_stop(&self, _state: &mut State, _message: &str) {}
    fn complete(
        &self,
        state: &mut State,
        picked: &[usize],
        status: Status,
        failure: Option<&Failure>,
        wrong_id: bool,
    );
}

/// 応答を終える。違う番号の完了では、状態を変えない。
fn complete(
    wire: &dyn Wire,
    state: &mut State,
    inputs: Option<&[usize]>,
    status: Status,
    failure: Option<&Failure>,
    wrong_id: bool,
) {
    let provider = state.provider;
    let picked = match inputs {
        Some(numbers) => state.picked(numbers),
        // agy は、届いた順に 1 件ずつ返事をする。
        // 中断では、返事を待つ指示すべてに返す。
        None if provider == Provider::Acp && status == Status::Interrupted => {
            state.input_where(|i| !i.done)
        }
        None if provider == Provider::Acp => {
            let mut oldest = state.input_where(|i| !i.done);
            oldest.truncate(1);
            oldest
        }
        None => state.input_where(|i| i.acked && !i.done),
    };
    wire.complete(state, &picked, status, failure, wrong_id);
    if wrong_id {
        return;
    }
    state.interrupted = false;
    let texts = picked
        .iter()
        .map(|i| state.inputs[*i].text.clone())
        .collect();
    for i in &picked {
        state.inputs[*i].done = true;
        state.inputs[*i].taken = true;
    }
    match provider {
        // 読まれなかった差し込みは、Codex では次に持ち越さない。
        Provider::Codex => {
            for input in state.inputs.iter_mut().filter(|i| !i.later) {
                (input.taken, input.done) = (true, true);
            }
        }
        // 読まないまま終えた入力は捨てる。読まれなかった差し込みは、次の応答に残る。
        Provider::Claude => {
            for input in state.inputs.iter_mut().filter(|i| i.opener) {
                input.done = true;
            }
        }
        // 返事を待つ指示が残っていれば、同じ応答が続く。
        Provider::Acp if state.inputs.iter().any(|i| !i.done) => return,
        _ => {}
    }
    if let Some(turn) = state.turn.take() {
        state.session.history.push(Past {
            turn: turn.id,
            point: turn.point,
            inputs: texts,
            output: turn.output,
        });
        state.session.save(&state.dir);
    }
}

/// `number` 回目に開いた会話の番号。回数は作業フォルダごとに数えるので、それだけでは、別のフォルダの会話と重なる。
fn session_id(number: u32) -> String {
    if let Ok(head) = std::env::var(SESSION_ENV) {
        return format!("{head}-{number}");
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_nanos());
    format!("fake-session-{number}-{now:x}-{:x}", std::process::id())
}

/// 台本を進められなくなった理由。
enum Stop {
    Interrupted,
    Closed,
}

struct Engine {
    wire: Box<dyn Wire>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Engine {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `ready` が値を返すまで待つ。待つ間は、ほかの行を受け取れる。
    fn until<'a, T>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        mut ready: impl FnMut(&mut State) -> Option<T>,
    ) -> Result<(MutexGuard<'a, State>, T), Stop> {
        loop {
            if state.interrupted && state.turn.is_some() {
                return Err(Stop::Interrupted);
            }
            if let Some(value) = ready(&mut state) {
                return Ok((state, value));
            }
            if state.eof {
                return Err(Stop::Closed);
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(10))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    fn close(&self) -> ! {
        self.lock().record.add("exit", json!({ "code": 0 }));
        std::process::exit(0);
    }

    fn play(&self) {
        let lines = match self.until(self.lock(), |s| s.lines.clone()) {
            Ok((_, lines)) => lines,
            Err(_) => self.close(),
        };
        let (mut at, mut allowed) = (0, true);
        loop {
            let mut state = self.lock();
            if state.interrupted && state.turn.is_some() {
                let wire = self.wire.as_ref();
                complete(wire, &mut state, None, Status::Interrupted, None, false);
                // 遅れて届く回答は、捨てる。
                state.asking.clear();
                state.approved = None;
                // 残りの動きは飛ばし、次の入力を待つところから続ける。
                while at < lines.len() && !matches!(lines[at].1, Action::AwaitInput { .. }) {
                    at += 1;
                }
                continue;
            }
            let Some((number, action)) = lines.get(at) else {
                match self.until(state, |_| None::<()>) {
                    Err(Stop::Closed) => self.close(),
                    _ => continue,
                }
            };
            // 分岐の目印。選ばれなかった側は飛ばす。
            let skip = match action {
                Action::OnAllow {} => !allowed,
                Action::OnDeny {} => allowed,
                _ => false,
            };
            if skip {
                at += 1;
                while !matches!(
                    lines.get(at).map(|l| &l.1),
                    None | Some(Action::OnAllow {} | Action::OnDeny {} | Action::End {})
                ) {
                    at += 1;
                }
                continue;
            }
            // `ask` の直後（`on_allow` を挟んでもよい）の `run` は、同じ呼び出しの実行。
            let next = |offset: usize| lines.get(at + offset).map(|l| &l.1);
            let run_next = matches!(next(1), Some(Action::Run { .. }));
            let continues = run_next
                || matches!(next(1), Some(Action::OnAllow {}))
                    && matches!(next(2), Some(Action::Run { .. }));
            state
                .record
                .add("reach", json!({ "line": number, "action": action }));
            match self.step(state, action, &mut allowed, continues) {
                Ok(mut state) => {
                    state.record.add("step", json!({ "line": number }));
                    // 直後の `run` は、拒否されたら実行しない。
                    let refused = matches!(action, Action::Ask { .. }) && !allowed && run_next;
                    at += 1 + usize::from(refused);
                }
                Err(Stop::Closed) => self.close(),
                // 中断は、次の周で扱う。
                Err(Stop::Interrupted) => {}
            }
        }
    }

    /// 問い合わせを出した後、その回答を待つ。
    fn answer<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        request: &str,
    ) -> Result<(MutexGuard<'a, State>, Decision), Stop> {
        state.asking.insert(request.to_string(), None);
        let (mut state, decision) =
            self.until(state, |s| s.asking.get(request).cloned().flatten())?;
        state.asking.remove(request);
        Ok((state, decision))
    }

    /// 道具を使う前のフック。登録がなければ、判断なしで進む。
    fn hook<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        call: &Call,
    ) -> Result<(MutexGuard<'a, State>, Decision), Stop> {
        let Some(request) = self.wire.hook(&mut state, call) else {
            return Ok((state, Decision::Pass));
        };
        let (mut state, decision) = self.answer(state, &request)?;
        let (name, reason) = match &decision {
            Decision::Allow => ("allow", None),
            Decision::Deny(reason) => ("deny", Some(reason)),
            Decision::Pass => ("pass", None),
        };
        let body = json!({ "request": request, "decision": name, "reason": reason });
        state.record.add("hook", body);
        Ok((state, decision))
    }

    fn step<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        action: &Action,
        allowed: &mut bool,
        continues: bool,
    ) -> Result<MutexGuard<'a, State>, Stop> {
        let wire = self.wire.as_ref();
        match action {
            Action::Launch { .. } | Action::OnAllow {} | Action::OnDeny {} | Action::End {} => {}
            Action::Options {
                lifecycle,
                ignore_interrupt,
                rollout,
            } => {
                state.lifecycle = lifecycle.unwrap_or(state.lifecycle);
                state.ignore_interrupt = *ignore_interrupt;
                state.rollout = rollout.unwrap_or(state.rollout);
            }
            Action::AwaitInput { silent } => {
                let (mut state, index) =
                    self.until(state, |s| s.inputs.iter().position(|i| !i.taken))?;
                state.inputs[index].taken = true;
                if state.turn.is_none() {
                    state.open_turn();
                    state.inputs[index].opener = true;
                    if !std::mem::replace(&mut state.inputs[index].announced, true) && !silent {
                        wire.announce(&mut state, index);
                    }
                }
                state.record.add("input", json!({ "input": index + 1 }));
                return Ok(state);
            }
            Action::Ack { inputs } => {
                let picked = match inputs {
                    Some(numbers) => state.picked(numbers),
                    None => {
                        let mut now = state.input_where(|i| !i.acked && !i.done && !i.later);
                        if now.is_empty() && state.turn.is_none() {
                            now = state.input_where(|i| !i.acked && !i.done);
                            now.truncate(1);
                        }
                        now
                    }
                };
                if !picked.is_empty() {
                    let first = !state.inputs.iter().any(|i| i.acked && !i.done);
                    state.open_turn();
                    for &index in &picked {
                        if !std::mem::replace(&mut state.inputs[index].announced, true) {
                            wire.announce(&mut state, index);
                        }
                        let input = &mut state.inputs[index];
                        (input.acked, input.taken) = (true, true);
                    }
                    wire.ack(&mut state, &picked, first);
                }
            }
            Action::Say { text, chunks } => {
                let chunks = match (text, chunks) {
                    (Some(text), _) => vec![text.clone()],
                    (_, chunks) => chunks.clone().unwrap_or_default(),
                };
                state.said(&chunks.concat());
                wire.say(&mut state, &chunks);
            }
            Action::Tool {
                command,
                path,
                output,
                error,
            } => {
                let call = Call {
                    id: state.next("tool"),
                    command: command.clone(),
                    path: path.clone(),
                    ..Call::default()
                };
                wire.call(&mut state, &call);
                let (mut state, decision) = self.hook(state, &call)?;
                match decision {
                    Decision::Deny(reason) => {
                        let text = wire.hook_denial(&call, &reason);
                        wire.result(&mut state, &call, &text, Outcome::Denied);
                    }
                    _ => {
                        let outcome = match error {
                            true => Outcome::Failed,
                            false => Outcome::Ok,
                        };
                        wire.result(&mut state, &call, output, outcome);
                    }
                }
                return Ok(state);
            }
            Action::Ask {
                command,
                path,
                even_if_hook_allows,
                mcp,
                outside,
            } => {
                let call = Call {
                    id: state.next("tool"),
                    command: command.clone(),
                    path: path.clone(),
                    mcp: mcp.clone(),
                    outside: outside.clone(),
                };
                wire.call(&mut state, &call);
                let (mut state, hooked) = self.hook(state, &call)?;
                let answer = match hooked {
                    Decision::Deny(reason) => Decision::Deny(wire.hook_denial(&call, &reason)),
                    Decision::Allow if !even_if_hook_allows => Decision::Allow,
                    _ => {
                        let request = wire.permission(&mut state, &call);
                        let (next, answer) = self.answer(state, &request)?;
                        state = next;
                        let allow = answer == Decision::Allow;
                        let body = json!({ "request": request, "allow": allow });
                        state.record.add("permission", body);
                        answer
                    }
                };
                *allowed = answer == Decision::Allow;
                match answer {
                    Decision::Allow if continues && call.command.is_some() => {
                        state.approved = Some(call);
                    }
                    Decision::Allow => wire.result(&mut state, &call, "", Outcome::Ok),
                    Decision::Deny(text) => {
                        wire.result(&mut state, &call, &text, Outcome::Denied);
                    }
                    Decision::Pass => {
                        wire.result(&mut state, &call, "拒否されました", Outcome::Denied);
                    }
                }
                return Ok(state);
            }
            Action::Run { argv } => {
                let argv: Vec<String> = argv.iter().map(|word| from_file(word)).collect();
                let (state, call) = match state.approved.take() {
                    // 直前の `ask` で、呼び出し、フック、許可を済ませている。
                    Some(call) => (state, call),
                    None => {
                        let call = Call {
                            id: state.next("tool"),
                            command: Some(argv.join(" ")),
                            ..Call::default()
                        };
                        wire.call(&mut state, &call);
                        let (mut state, decision) = self.hook(state, &call)?;
                        if let Decision::Deny(reason) = decision {
                            let text = wire.hook_denial(&call, &reason);
                            wire.result(&mut state, &call, &text, Outcome::Denied);
                            return Ok(state);
                        }
                        (state, call)
                    }
                };
                drop(state);
                // 環境と作業フォルダは、渡されたまま使う。シェルは通さない。
                let done = std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .stdin(std::process::Stdio::null())
                    .output();
                let mut state = self.lock();
                let (code, stdout, stderr) = match done {
                    Ok(done) => (
                        done.status.code(),
                        String::from_utf8_lossy(&done.stdout).into_owned(),
                        String::from_utf8_lossy(&done.stderr).into_owned(),
                    ),
                    Err(error) => (None, String::new(), error.to_string()),
                };
                state.record.add(
                    "command",
                    json!({ "argv": argv, "code": code, "stdout": stdout, "stderr": stderr }),
                );
                let outcome = match code {
                    Some(0) => Outcome::Ok,
                    _ => Outcome::Failed,
                };
                wire.result(&mut state, &call, &format!("{stdout}{stderr}"), outcome);
                return Ok(state);
            }
            Action::Usage {
                input_tokens,
                output_tokens,
                cached_tokens,
                context_window,
            } => {
                state.usage = Some(Usage {
                    input: *input_tokens,
                    output: *output_tokens,
                    cached: *cached_tokens,
                    window: *context_window,
                });
                wire.usage(&mut state);
            }
            Action::Quota {
                used_percent,
                resets_at,
            } => wire.quota(&mut state, *used_percent, *resets_at),
            Action::Limit { resets_at } => {
                if let Some(at) = resets_at {
                    wire.quota(&mut state, 100.0, *at);
                }
                let failure = Failure {
                    message: "usage limit reached".into(),
                    code: 429,
                    codex_info: "usageLimitExceeded",
                    api_status: Some(429),
                    resets_at: *resets_at,
                };
                complete(
                    wire,
                    &mut state,
                    None,
                    Status::Failed,
                    Some(&failure),
                    false,
                );
            }
            Action::CompactBegin {} => {
                state.compacting = true;
                wire.compact_begin(&mut state);
            }
            Action::CompactEnd { failed } => {
                state.compacting = false;
                wire.compact_end(&mut state, *failed);
                if !failed {
                    state.session.effective = state.session.latest.clone();
                    state.session.save(&state.dir);
                }
            }
            Action::SteerPolicy { mode, message } => state.steer = (*mode, message.clone()),
            Action::Background { running } => wire.background(&mut state, *running),
            Action::Book { cancel } => wire.book(&mut state, *cancel),
            Action::SelfStart {} => {
                state.open_turn();
                if let Some(turn) = &mut state.turn {
                    turn.self_started = true;
                }
                wire.self_start(&mut state);
            }
            Action::Complete {
                inputs,
                wrong_id,
                status,
            } => complete(
                wire,
                &mut state,
                inputs.as_deref(),
                status.unwrap_or(Status::Completed),
                None,
                *wrong_id,
            ),
            Action::SafetyStop { message, status } => {
                let message = message.clone().unwrap_or_else(|| {
                    "This content was flagged for possible cybersecurity risk.".into()
                });
                wire.safety_stop(&mut state, &message);
                let failure = Failure {
                    message,
                    code: -32000,
                    codex_info: "cyberPolicy",
                    api_status: None,
                    resets_at: None,
                };
                let status = status.unwrap_or(Status::Failed);
                complete(wire, &mut state, None, status, Some(&failure), false);
            }
            Action::Wait { ms, file } => {
                let end = Instant::now() + Duration::from_millis(ms.unwrap_or(0));
                let (state, ()) = self.until(state, |_| match file {
                    Some(file) => Path::new(file).exists().then_some(()),
                    None => (Instant::now() >= end).then_some(()),
                })?;
                return Ok(state);
            }
            Action::Stderr { text } => eprintln!("{text}"),
            Action::Hold {} => {
                let (state, ()) = self.until(state, |_| None)?;
                return Ok(state);
            }
            Action::Exit { code } => {
                state.record.add("exit", json!({ "code": code }));
                std::process::exit(*code);
            }
        }
        Ok(state)
    }
}

pub fn run(provider: Provider, script: &Path) {
    let dir = std::env::var_os(RECORD_ENV).map_or_else(
        || {
            let mut name = script.as_os_str().to_owned();
            name.push(".records");
            PathBuf::from(name)
        },
        PathBuf::from,
    );
    let record = match Record::start(&dir, provider) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("記録を作れません: {error}");
            std::process::exit(3);
        }
    };
    let mut state = State {
        provider,
        dir,
        record,
        script: Vec::new(),
        lines: None,
        open: 0,
        session: Session::default(),
        inputs: Vec::new(),
        turn: None,
        last_turn: String::new(),
        turns: 0,
        seq: 0,
        asking: HashMap::new(),
        hook: None,
        denials: Vec::new(),
        approved: None,
        interrupted: false,
        ignore_interrupt: false,
        rollout: true,
        eof: false,
        compacting: false,
        lifecycle: true,
        steer: (SteerMode::Accept, None),
        usage: None,
        choices: Default::default(),
        usage_again: None,
        total_usage: (0, 0, 0),
        compact_item: String::new(),
        staged: None,
    };
    // 誤りのある台本は、何も受け取らないうちに止める。
    match std::fs::read_to_string(script)
        .map_err(|e| format!("台本を読めません: {e}"))
        .and_then(|text| parse::parse(&text, provider))
    {
        Ok(lines) => state.script = lines,
        Err(why) => state.fail(&why),
    }
    let wire: Box<dyn Wire> = match provider {
        Provider::Claude => Box::new(claude::Claude),
        Provider::Codex => Box::new(codex::Codex),
        Provider::Acp => Box::new(acp::Acp),
    };
    if provider == Provider::Claude {
        claude::open(&mut state);
    }
    let engine = Arc::new(Engine {
        wire,
        state: Mutex::new(state),
        changed: Condvar::new(),
    });
    let reader = engine.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let message = serde_json::from_str::<Value>(&line);
            let mut state = reader.lock();
            let body = message.as_ref().map_or_else(|_| json!(line), Value::clone);
            state.record.add("stdin", json!({ "line": body }));
            if let Ok(message) = message {
                reader.wire.receive(&mut state, message);
            }
            reader.changed.notify_all();
        }
        reader.lock().eof = true;
        reader.changed.notify_all();
    });
    engine.play();
}
