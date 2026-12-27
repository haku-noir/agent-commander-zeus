//! プロバイダの合図を、規則の操作に変えて保存する。
//!
//! 状態を変える合図と、利用者に見せる合図の前には、ためた出力を必ず先に保存する。「完了しているのに最後の
//! 文章がない」「尋ねているのに、その道具の呼び出しがない」形を作らないため。

use std::time::Instant;

use acz_provider_traits::CompactionPhase;
use acz_provider_traits::link::{
    Ask, AskId, Break, Item, Permission, Signal, SteerAnswer, Token, ToolAct, Verdict,
};
use acz_rules::{Cause, InputId, Op, Refusal, SteerResult, Time};
use acz_store::{NewApproval, SendWith, SessionChange, Standing, With};
use serde_json::{Value, json};

use super::{Asked, Call, Done, Gone, NOT_KEPT, Owner};
use crate::db::End;
use crate::linked::Running;
use crate::quota;
use crate::records::{said, veil};
use crate::{Heard, News, Ruling, Starts};

/// 上限の解除の時刻に足す余裕（ミリ秒）。時計のずれで、解ける前に送らないため。
pub(crate) const LIMIT_MARGIN: i64 = 30_000;

impl Owner {
    pub(super) fn on_signal(&mut self, signal: Signal) -> Result<(), End> {
        match signal {
            Signal::Opened {
                native_id, model, ..
            } => self.opened(native_id, model),
            Signal::Began { token } => self.began(token),
            Signal::SelfBegan { token } => self.self_began(token),
            Signal::Completed {
                read,
                unread,
                point,
                doubt,
            } => self.completed(read, &unread, point, doubt),
            Signal::Broken { token, why } => self.broken(token, why),
            Signal::Steer { token, answer } => self.steered(token, answer),
            Signal::Output { of, item, .. } => self.output(of, item),
            Signal::Ask(ask) => self.asked(ask),
            Signal::AskGone { id, why } => self.withdrawn(&id, why),
            Signal::Compaction { phase } => self.compaction(phase),
            Signal::Background(left) => {
                if let Some(live) = &mut self.live {
                    live.left = left;
                    live.used = Instant::now();
                }
                Ok(())
            }
            Signal::Quota { snapshot, fresh } => {
                if let Some(live) = &self.live {
                    let provider = &live.open.provider;
                    self.shared.learn_quota(provider, &snapshot, &fresh);
                    // 上限の後の判断が、これで変わるかもしれない
                    self.shared.poke();
                }
                (self.shared.news)(News::Quota { snapshot });
                Ok(())
            }
            Signal::LimitMoved { until } => {
                let until = Some(Time(until.saturating_add(LIMIT_MARGIN)));
                let none = With::default();
                self.op(|_| Op::MoveLimit { until }, &none).map(|_| ())
            }
            Signal::Stray { kind, body } => self.odd("stray", kind, body),
            Signal::Unknown { kind, body } => self.odd("unknown", kind, body),
            Signal::Warning { message } => self.note(None, said("warning", Some(message), None)),
            Signal::Exited {
                last,
                silent,
                code,
                closed: _,
                stderr,
            } => {
                let code = code.map_or("なし".into(), |code| code.to_string());
                self.on_gone(Gone {
                    silent: last.filter(|_| silent),
                    note: Some(format!(
                        "プロセスが終わりました（終了コード {code}）\n{stderr}"
                    )),
                    remains: false,
                })
            }
        }
    }

    fn odd(&mut self, what: &str, kind: String, body: String) -> Result<(), End> {
        let data = json!({ "kind": kind, "body": body });
        self.note(None, said(what, None, Some(data)))
    }

    fn opened(&mut self, native_id: String, model: Option<String>) -> Result<(), End> {
        let Some(live) = &mut self.live else {
            return Ok(());
        };
        live.model = model.or(live.model.take());
        if live.name.as_ref() == Some(&native_id) {
            return Ok(());
        }
        live.name = Some(native_id.clone());
        let (session, named) = (live.session, SessionChange::Named(native_id));
        self.change_session(session, &named)
    }

    /// 応答が始まったTurnに、実際のモデルを残す。
    fn put_model(&mut self, token: Token) -> Result<(), End> {
        let model = self.live.as_ref().and_then(|live| live.model.clone());
        if let (Some(model), Some(turn)) = (model, self.turn_of(Some(token))) {
            if self.pending.is_for_another(turn) {
                self.flush(true)?;
            }
            self.pending.model(turn, model);
        }
        Ok(())
    }

    /// T5、T13。
    fn began(&mut self, token: Token) -> Result<(), End> {
        self.flush(true)?;
        self.shared.was_read(self.who);
        let reinjected = |live: &super::Live| live.reinjected.contains(&token);
        if self.live.as_ref().is_some_and(reinjected) {
            return self.reinjection_read(token);
        }
        let mut with = With::default();
        if let Some(live) = &mut self.live {
            live.running.began(token);
            with.sessions.extend(live.context_was_read(&[token]));
        }
        match self.op(|_| Op::Ack { token }, &with)? {
            Done::Changed(_) => self.put_model(token),
            // CLIが自分で付けた番号など。応答の終わりは、応答の番号で届く
            Done::Recorded | Done::Refused(_) => {
                let data = json!({ "token": format!("{:032x}", token.0) });
                self.note(Some(token), said("began_unknown", None, Some(data)))
            }
        }
    }

    /// T14。送信済みのTurnがあれば（行き違い）、新しいTurnは作らず、出力をそのTurnに付ける。
    pub(super) fn self_began(&mut self, token: Token) -> Result<(), End> {
        self.flush(true)?;
        let Some(live) = &mut self.live else {
            return Ok(());
        };
        live.running.self_began(token);
        let with = With {
            sending: Some(SendWith {
                session: Some(live.session),
                model: live.open.model.clone(),
                effort: live.open.effort.clone(),
                profile: live.profile,
            }),
            ..With::default()
        };
        let left_out = self.left_out.clone();
        match self.op(|_| Op::SelfStart { token, left_out }, &with)? {
            Done::Changed(_) => {
                self.renew_values()?;
                self.put_model(token)?;
                self.drop_reopening();
                match self.frozen {
                    true => self.halt()?,
                    false => self.stop_self_began()?,
                }
                match self.leaving.is_some() && self.now.is_some() {
                    // 計画した停止の間は、新しく始めない。起動した後に続ける
                    true => self.leave_now(),
                    false => Ok(()),
                }
            }
            Done::Recorded => {
                if let Some(now) = &self.now {
                    let no = now.no;
                    self.remember(token, no);
                }
                let data = json!({ "token": format!("{:032x}", token.0) });
                self.note(Some(token), said("self_began", None, Some(data)))
            }
            // 片付けた会話で、応答を続けさせない
            Done::Refused(_) => {
                self.start_closing();
                Ok(())
            }
        }
    }

    /// 応答の終わりを聞いた。
    fn ended(&mut self, end: impl FnOnce(&mut Running)) {
        if let Some(live) = &mut self.live {
            end(&mut live.running);
            let now = Instant::now();
            live.used = now;
            if live.running.is_empty() {
                live.stopping = None;
                live.rested = Some(now);
            }
        }
        self.shared.poke();
    }

    /// 差し込みの番号を、入力のIDに直す。もう結果が決まっているものは入らない。
    fn steer(&self, token: Token) -> Option<InputId> {
        let mut saving = self.now.iter().flat_map(|now| &now.saving);
        saving.find(|s| s.0 == token).map(|s| s.1)
    }

    /// T6。
    fn completed(
        &mut self,
        read: Vec<Token>,
        unread: &[Token],
        point: Option<String>,
        doubt: Option<String>,
    ) -> Result<(), End> {
        let ours = self
            .now
            .as_ref()
            .is_some_and(|now| read.iter().any(|t| now.has(*t)));
        self.settle_calls()?;
        let first = read.first().copied();
        // 分岐するときに渡す位置
        let data = json!({ "point": point, "ours": ours });
        self.note(first, said("completed", None, Some(data)))?;
        self.flush(true)?;
        self.take_in(true)?;
        // 受領の知らせがないまま終わっても、終わった入力は読まれている
        let live = self.live.as_mut();
        let with = With {
            end_note: doubt.filter(|_| ours).map(|why| self.env.redact(&why)),
            sessions: live
                .and_then(|live| live.context_was_read(&read))
                .into_iter()
                .collect(),
            ..With::default()
        };
        // 両方にある番号は、読まれたとする。残すと、規則が「その差し込みはない」と断る
        let unread: Vec<Token> = unread
            .iter()
            .copied()
            .filter(|t| !read.contains(t))
            .collect();
        let mut left: Vec<InputId> = unread.iter().filter_map(|t| self.steer(*t)).collect();
        loop {
            let (tokens, unread) = (read.clone(), left.clone());
            match self.op(|_| Op::Complete { tokens, unread }, &with)? {
                // 読まれたとも、読まれていないとも言われなかった差し込み。分からないものとする
                Done::Refused(Refusal::SteerPending(input)) => {
                    let result = SteerResult::NoAnswer;
                    let none = With::default();
                    self.op(|_| Op::SteerResult { input, result }, &none)?;
                    left.retain(|id| *id != input);
                }
                // 残る断りは「その差し込みはない」だけ。`left` は、今の「差し込み中」から、読まれたものを除いて
                // 作るので起きない。起きたなら、持ち主のほかが差し込みを変えている。この会話だけを止める
                Done::Refused(why) => {
                    return Err(End::Odd(format!("完了を断られた: {why:?}")));
                }
                Done::Changed(_) | Done::Recorded => break,
            }
        }
        if !left.is_empty() {
            // 読まれなかった差し込みで、準備を通らずに、次の応答が始まった
            self.renew_values()?;
        }
        if ours {
            self.shared.went_well(self.who);
        }
        self.shared.gate.hear(self.who, Heard::AnswerEnded);
        self.ended(|running| running.completed(&read, &unread));
        Ok(())
    }

    /// T7。
    fn broken(&mut self, token: Token, why: Break) -> Result<(), End> {
        let (cause, note) = match why {
            // こちらが止めたなら、Turnはもう中断になっている。まだなら、プロバイダの側で止まった
            Break::Interrupted => (Cause::Failed, Some("プロバイダの側で中断しました".into())),
            Break::Limit { until, message } => {
                let until = until.map(|at| Time(at.saturating_add(LIMIT_MARGIN)));
                self.keep_limit(token, until)?;
                (Cause::UsageLimit { until }, message)
            }
            Break::Safety { message } => (Cause::Safety, Some(message)),
            Break::Refused { message } => {
                let message = message.unwrap_or_else(|| "モデルが断りました".into());
                (Cause::Failed, Some(message))
            }
            Break::CutShort => {
                let why = "出力の長さか、やり取りの回数の上限に達しました";
                (Cause::Failed, Some(why.into()))
            }
            Break::Failed { message } => (Cause::Failed, message),
        };
        let note = note.map(|note| self.env.redact(&note));
        self.settle_calls()?;
        self.interrupt(token, cause, note, vec![])?;
        self.shared.gate.hear(self.who, Heard::AnswerEnded);
        self.ended(|running| running.broken(token));
        Ok(())
    }

    /// 上限で終わるときの、利用枠の値を会話に残す。起動し直した後も、続けてよいかを決められるように。
    fn keep_limit(&mut self, token: Token, until: Option<Time>) -> Result<(), End> {
        let ours = self.now.as_ref().filter(|now| now.has(token));
        let (Some(_), Some(live)) = (ours, &self.live) else {
            return Ok(());
        };
        let windows = self.shared.quotas().of(&live.open.provider);
        let data = quota::write(&windows, until);
        self.note(Some(token), said("limit", None, Some(data)))
    }

    /// T13の結果。預かっただけなら、まだ何も決まらない。
    fn steered(&mut self, token: Token, answer: SteerAnswer) -> Result<(), End> {
        let result = match &answer {
            SteerAnswer::Accepted => return Ok(()),
            SteerAnswer::Refused(_) => SteerResult::Rejected,
            SteerAnswer::NoAnswer => SteerResult::NoAnswer,
        };
        let event = said(
            "steer",
            None,
            Some(json!({ "answer": format!("{answer:?}") })),
        );
        self.note(Some(token), event)?;
        self.flush(true)?;
        if matches!(answer, SteerAnswer::Refused(_)) {
            self.reinjection_refused(token)?;
        }
        let Some(input) = self.steer(token) else {
            return Ok(());
        };
        let none = With::default();
        self.op(|_| Op::SteerResult { input, result }, &none)
            .map(|_| ())
    }

    fn output(&mut self, of: Option<Token>, item: Item) -> Result<(), End> {
        if matches!(item, Item::ToolCall { .. } | Item::ToolResult { .. }) {
            self.shared.gate.hear(self.who, Heard::Tool(&item));
            self.follow_call(&item)?;
        }
        // 送ったことのない会話の出力は、付ける所がない
        let Some(turn) = self.turn_of(of) else {
            return Ok(());
        };
        if self.pending.is_for_another(turn) {
            self.flush(true)?;
        }
        // 大きな結果は、記録より先にファイルへ置く。消した会話の分を、そこに残さない
        if matches!(item, Item::ToolResult { .. }) && self.standing()? == Standing::Erased {
            return Ok(());
        }
        let provider = self.live.as_ref().map(|live| live.open.provider.clone());
        let provider = provider.unwrap_or_default();
        let shown = self
            .pending
            .item(turn, item, &provider, &self.env, &self.shared.results)
            .map_err(|error| End::Fatal(error.to_string()))?;
        self.show(turn, shown);
        Ok(())
    }

    /// 問い合わせなしで動いた道具が読んだ場所を、結果を記録する前に残す。
    fn follow_call(&mut self, item: &Item) -> Result<(), End> {
        match item {
            // 番号がなければ、結果と結び付けられない。読んだとみなす
            Item::ToolCall {
                call_id,
                act,
                input,
                ..
            } if call_id.is_empty() => self.read_unasked(act, input),
            Item::ToolCall {
                call_id,
                act,
                input,
                ..
            } => {
                // 問い合わせの方が先に届くこともある
                let seen = || Call::Seen(act.clone(), input.clone());
                self.calls.entry(call_id.clone()).or_insert_with(seen);
                Ok(())
            }
            Item::ToolResult {
                call_id,
                permission,
                ..
            } => match (self.calls.remove(call_id), permission) {
                (Some(Call::Seen(act, input)), Permission::NeverAsked) => {
                    self.read_unasked(&act, &input)
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// もう動いた後なので、値のファイルに足せなくても、止められない。Turnの値は厳しくなる。
    fn read_unasked(&self, act: &ToolAct, input: &Value) -> Result<(), End> {
        let opens = self.shared.gate.unasked(self.who, act, input);
        self.keep_opens(&opens).map(|_| ())
    }

    /// 応答が終わったのに、結果の届かない道具。問い合わせも来ていなければ、読んだとみなす。
    pub(super) fn settle_calls(&mut self) -> Result<(), End> {
        for (_, call) in std::mem::take(&mut self.calls) {
            if let Call::Seen(act, input) = call {
                self.read_unasked(&act, &input)?;
            }
        }
        Ok(())
    }

    fn compaction(&mut self, phase: CompactionPhase) -> Result<(), End> {
        let data = json!({ "phase": format!("{phase:?}").to_lowercase() });
        self.note(None, said("compaction", None, Some(data)))?;
        if phase != CompactionPhase::Completed {
            return Ok(());
        }
        // 圧縮で、渡したものが失われた。次に渡すまで、印を残す（8章）
        self.flush(true)?;
        let Some(live) = &mut self.live else {
            return Ok(());
        };
        live.needs_context = true;
        live.given_by = None;
        live.squeezed += 1;
        let (session, needs) = (live.session, SessionChange::NeedsContext(true));
        self.change_session(session, &needs)?;
        // 応答が続くなら、次のTurnを待たずに渡し直す
        self.remind()
    }

    // ── 許可 ──

    /// 必ず答えるか、利用者に尋ねていると保存する。
    fn asked(&mut self, ask: Ask) -> Result<(), End> {
        let Some(turn) = self.turn_of(ask.of) else {
            // 尋ねる先のTurnがない。答えないと、CLIが待ち続ける
            let reason = "どの応答のものか分からないので、許しません".into();
            self.reply(&ask.id, Verdict::Deny { reason });
            return Ok(());
        };
        if self.standing()? != Standing::Open {
            self.refuse_for_good(&ask.id);
            return Ok(());
        }
        if !ask.call_id.is_empty() {
            self.calls.insert(ask.call_id.clone(), Call::Asked);
        }
        let (ruling, opens, starts) = self.shared.gate.judge(self.who, &ask);
        let verdict = match ruling {
            Ruling::AskPerson { kind, reasons } => {
                if self.pending.is_for_another(turn) {
                    self.flush(true)?;
                }
                let new = NewApproval {
                    turn,
                    kind,
                    subject: self.subject(&ask, &reasons, starts),
                };
                self.take_in(false)?;
                // ためた出力（この道具の呼び出し）と、同じ確定で保存する
                let taken = self.pending.take(true, &self.env);
                let (before, shown) = match taken {
                    Some((_, records, shown)) => (records, shown),
                    None => Default::default(),
                };
                self.show(turn, shown);
                let save = |w: &mut acz_store::Writer| w.ask_person(self.who, &new, &before);
                let Some(approval) = self.shared.db.with(save)? else {
                    self.refuse_for_good(&ask.id);
                    return Ok(());
                };
                let asked = Asked {
                    approval,
                    turn,
                    opens,
                };
                self.asks.insert(ask.id, asked);
                let thread = self.who;
                (self.shared.news)(News::Asked { thread, approval });
                return Ok(());
            }
            Ruling::Allow if self.keep_opens(&opens)? => Verdict::Allow,
            Ruling::Allow => Verdict::Deny {
                reason: NOT_KEPT.into(),
            },
            Ruling::Deny { reason } => Verdict::Deny { reason },
        };
        let (answer, reason) = match &verdict {
            Verdict::Allow => ("allow", None),
            Verdict::Deny { reason } => ("deny", Some(reason)),
        };
        let data = json!({ "call_id": ask.call_id, "tool": ask.tool, "answer": answer,
                           "reason": reason });
        self.note(ask.of, said("ruled", None, Some(data)))?;
        self.flush(true)?;
        self.reply(&ask.id, verdict);
        Ok(())
    }

    /// 片付けた会話からの問い合わせ。答える人がいないので、保存もしない。
    fn refuse_for_good(&self, id: &AskId) {
        let reason = "この会話は片付けたので、許しません".into();
        self.reply(id, Verdict::Deny { reason });
    }

    fn reply(&self, id: &AskId, verdict: Verdict) {
        if let Some(live) = &self.live {
            // 書けないのは、CLIが終わったか、読まなくなったとき。終わりの合図で片付く
            let _ = live.link.answer(id, verdict);
        }
    }

    /// 画面に出す、尋ねる内容。
    fn subject(&self, ask: &Ask, reasons: &[String], starts: Option<Starts>) -> Value {
        let mut subject = json!({
            "call_id": ask.call_id,
            "tool": ask.tool,
            "act": act(&ask.act),
            "outside": ask.outside,
            "reasons": reasons,
            "raw": ask.raw,
        });
        if let Some(starts) = starts {
            subject["from"] = json!({ "places": starts.places, "unknown": starts.unknown });
        }
        veil(&self.env, &subject)
    }

    fn withdrawn(&mut self, id: &AskId, why: String) -> Result<(), End> {
        let Some(asked) = self.asks.remove(id) else {
            return Ok(());
        };
        let data = json!({ "approval": asked.approval.to_string(), "why": why });
        self.note(None, said("ask_gone", None, Some(data)))?;
        self.flush(true)?;
        let approval = asked.approval;
        let save = |w: &mut acz_store::Writer| w.withdraw_approval(approval);
        self.shared.db.with(save)?;
        self.ask_gone(approval);
        self.shared.poke();
        Ok(())
    }
}

/// 道具が何をしようとしているか。
fn act(act: &ToolAct) -> Value {
    match act {
        ToolAct::Shell { command, .. } => json!({ "do": "shell", "command": command }),
        ToolAct::Read { path } => json!({ "do": "read", "path": path }),
        ToolAct::Search { path } => json!({ "do": "search", "path": path }),
        ToolAct::Write { path } => json!({ "do": "write", "path": path }),
        ToolAct::Delete { path } => json!({ "do": "delete", "path": path }),
        ToolAct::Mcp { server, tool } => json!({ "do": "mcp", "server": server, "tool": tool }),
        ToolAct::Web { url } => json!({ "do": "web", "url": url }),
        ToolAct::Inner { name } => json!({ "do": "inner", "name": name }),
        ToolAct::Many(all) => {
            json!({ "do": "many", "acts": all.iter().map(self::act).collect::<Vec<_>>() })
        }
        ToolAct::Unknown => json!({ "do": "unknown" }),
    }
}
