//! ツールの実行許可をまとめて扱う入口（Approval Gateway）。
//!
//! プロバイダから来た許可の要求を Tool Rule Engine にかける。通してよいものはその場で許可し、
//! 禁じているものはその場で拒否する。確認が要るものは `approval_items` に登録して画面へ知らせ、
//! 回答が確定するまで待つ。回答は先に確定した 1 件だけが通る。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use acz_core_domain::{ApprovalKind, NewApprovalItem, Thread};
use acz_tool_rules::{
    ApprovalMode, Decision, EvalContext, RuleOverrides, ToolRequest, ToolRuleEngine, Verdict,
    verdict_under,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::error::ApiError;
use crate::state::{AppState, ServerEvent};

/// 人が出した、ツールの許可への回答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolAnswer {
    pub decision: ToolAnswerKind,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAnswerKind {
    Allow,
    Deny,
}

/// 許可の要求の結論。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ToolOutcome {
    /// 実行してよい。`decided_by` は、規則なら `rule`、人ならその人の名前。
    Allowed { decided_by: String },
    /// 実行してはならない。
    Denied { decided_by: String, reason: String },
}

impl ToolOutcome {
    pub fn is_allowed(&self) -> bool {
        matches!(self, ToolOutcome::Allowed { .. })
    }
}

/// 回答を待っている要求に届ける内容。
#[derive(Debug)]
pub(crate) enum Delivery {
    Answered { answer: ToolAnswer, by: String },
    Cancelled { by: String },
}

/// 回答を待っている要求の台帳。
#[derive(Default)]
pub struct ApprovalGateway {
    waiters: Mutex<HashMap<String, oneshot::Sender<Delivery>>>,
}

impl ApprovalGateway {
    fn register(&self, item_id: &str) -> oneshot::Receiver<Delivery> {
        let (sender, receiver) = oneshot::channel();
        self.waiters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(item_id.to_string(), sender);
        receiver
    }

    fn forget(&self, item_id: &str) {
        self.waiters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(item_id);
    }

    /// 確定した回答を、待っている要求へ届ける。待っている要求が無ければ何もしない。
    pub(crate) fn deliver(&self, item_id: &str, delivery: Delivery) {
        let waiter = self
            .waiters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(item_id);
        if let Some(sender) = waiter {
            let _ = sender.send(delivery);
        }
    }

    pub fn waiting(&self) -> usize {
        self.waiters.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
}

/// 要求を画面に出すときの、短い説明。
fn describe(request: &ToolRequest) -> String {
    match request {
        ToolRequest::Shell { command, .. } => command.clone(),
        ToolRequest::File { op, path } => {
            let op = serde_json::to_value(op)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            format!("{op} {path}")
        }
    }
}

/// プロジェクトの規則の上書き（`.acz/rules.toml`）を読む。
/// ファイルが無ければ上書きなし。読めない・解釈できないときは `Err`。
fn load_overrides(cwd: &str) -> Result<RuleOverrides, String> {
    let path = PathBuf::from(cwd).join(".acz").join("rules.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => RuleOverrides::from_toml(&text).map_err(|e| e.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(RuleOverrides::default()),
        Err(error) => Err(error.to_string()),
    }
}

/// 回答を待つのをやめたとき（プロバイダ側の取消など）に、項目を取り下げる。
struct Pending<'a> {
    state: &'a AppState,
    item_id: String,
    thread_id: String,
    settled: bool,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        self.state.gateway.forget(&self.item_id);
        let cancelled = {
            let mut store = self.state.store();
            store.get_approval(&self.item_id).and_then(|item| {
                store.cancel_approval(&self.item_id, item.version, "system:request_dropped")
            })
        };
        if cancelled.is_ok() {
            self.state.publish(ServerEvent::ApprovalResolved {
                item_id: self.item_id.clone(),
                thread_id: self.thread_id.clone(),
                state: "cancelled".into(),
            });
            self.state.runtimes.touch();
        }
    }
}

/// 承認の入口に通す要求。
#[derive(Debug, Clone, PartialEq)]
pub enum GateRequest {
    /// ツールの規則にかけられる操作。複数あるときは、いちばん厳しい結論を採る。
    Rules(Vec<ToolRequest>),
    /// 中身を読み取れなかった要求。規則にはかけられないので、必ず人に確認する。
    Unreadable { tool_name: String, input: Value },
}

impl AppState {
    /// スレッドの操作を、規則で評価するときの前提。
    fn eval_context(&self, thread: &Thread) -> EvalContext {
        // push を禁じるリポジトリの一覧は、まだ持っていない。初めの値の「読めない」のままに
        // して、どの承認モードでも push を拒否する。
        let mut context = EvalContext::new(&thread.cwd);
        context.home_root = acz_os_platform::home_root();
        context.data_roots = self.data_roots.as_ref().clone();
        // スレッドの一時ファイルの置き場所は、作業フォルダの中と同じに扱う。
        context.scratch_root = self.scratch_dir_of(&thread.thread_id);
        context.attachments_root = self
            .attachments_dir
            .as_ref()
            .as_ref()
            .map(|root| root.join(&thread.thread_id));
        context
    }

    /// ツールの実行許可を求める。確認が要るときは、回答が確定するまで待つ。
    pub async fn request_tool_permission(
        &self,
        thread_id: &str,
        run_id: Option<&str>,
        request: ToolRequest,
    ) -> Result<ToolOutcome, ApiError> {
        self.request_permission(thread_id, run_id, GateRequest::Rules(vec![request]))
            .await
    }

    /// 承認の入口。通してよいものはその場で許可し、禁じているものはその場で拒否し、
    /// 確認が要るものは登録して、回答が確定するまで待つ。
    ///
    /// 規則の結論は、利用者が選んだ承認モードで読み替える。どのモードでも拒否は拒否のまま。
    /// Full Access だけは、必須の確認やプロジェクトの規則を読めないときの確認も省く。
    ///
    /// この呼び出しを途中でやめる（返り値を待つのをやめる）と、登録した項目は取り下げになる。
    pub async fn request_permission(
        &self,
        thread_id: &str,
        run_id: Option<&str>,
        request: GateRequest,
    ) -> Result<ToolOutcome, ApiError> {
        let thread = self.store().get_thread(thread_id)?;
        let mode = self.approval_mode.get();
        // モードが通したときの、決めた主の名前。
        let by_mode = format!("mode:{}", mode.as_str());

        let (title, requests, mut reason_list, mut verdict, shown, allowed_by) = match request {
            GateRequest::Rules(requests) => {
                let context = self.eval_context(&thread);
                let cwd = thread.cwd.clone();
                let evaluated = requests.clone();
                let (decisions, override_error) = tokio::task::spawn_blocking(move || {
                    let (overrides, error) = match load_overrides(&cwd) {
                        Ok(overrides) => (overrides, None),
                        Err(error) => (RuleOverrides::default(), Some(error)),
                    };
                    let engine = ToolRuleEngine::default().with_overrides(overrides);
                    let decisions: Vec<Decision> = evaluated
                        .iter()
                        .map(|request| engine.evaluate(&context, request))
                        .collect();
                    (decisions, error)
                })
                .await
                .map_err(|_| ApiError::internal("規則の評価が中断されました"))?;

                let by_rules = decisions
                    .iter()
                    .map(|decision| decision.verdict)
                    .max()
                    .unwrap_or(Verdict::RequireApproval);
                let mut verdict = verdict_under(mode, &decisions);
                let allowed_by = if by_rules == Verdict::Allow {
                    "rule".to_string()
                } else {
                    by_mode
                };
                let mut reason_list: Vec<Value> = decisions
                    .iter()
                    .flat_map(|decision| &decision.hits)
                    .map(|hit| json!({ "rule": hit.rule, "detail": hit.detail }))
                    .collect();
                if by_rules == Verdict::Allow && verdict == Verdict::RequireApproval {
                    reason_list.push(json!({
                        "rule": "request_review",
                        "detail": "承認モードが「毎回確認」のため、規則が通す操作も確認します",
                    }));
                }
                // 読めなかった規則に拒否が含まれる可能性があるため、Full Access 以外では確認する。
                if override_error.is_some() {
                    if mode != ApprovalMode::FullAccess && verdict == Verdict::Allow {
                        verdict = Verdict::RequireApproval;
                    }
                    reason_list.push(json!({
                        "rule": "project_rules_unreadable",
                        "detail": "プロジェクトの規則（.acz/rules.toml）を読めません",
                    }));
                }
                let title = requests
                    .iter()
                    .map(describe)
                    .collect::<Vec<_>>()
                    .join(" / ");
                let shown = json!({ "request": requests.first(), "requests": requests });
                (title, requests, reason_list, verdict, shown, allowed_by)
            }
            GateRequest::Unreadable { tool_name, input } => {
                let mut reasons = vec![json!({
                    "rule": "unreadable_request",
                    "detail": "要求の中身を読み取れないため、規則で判定できません",
                })];
                let mut verdict = match mode {
                    ApprovalMode::Turbo | ApprovalMode::FullAccess => Verdict::Allow,
                    _ => Verdict::RequireApproval,
                };
                // 形は分からなくても、守るデータ領域の場所が文字列に現れれば拒否する。
                let (context, text) = (self.eval_context(&thread), input.to_string());
                let cwd = thread.cwd.clone();
                let guarded = tokio::task::spawn_blocking(move || {
                    ToolRuleEngine::default()
                        .with_overrides(load_overrides(&cwd).unwrap_or_default())
                        .evaluate_text(&context, &text)
                })
                .await
                .map_err(|_| ApiError::internal("規則の評価が中断されました"))?;
                if let Some(decision) = guarded {
                    verdict = decision.verdict;
                    reasons = decision
                        .hits
                        .iter()
                        .map(|hit| json!({ "rule": hit.rule, "detail": hit.detail }))
                        .collect();
                }
                (
                    tool_name.clone(),
                    Vec::new(),
                    reasons,
                    verdict,
                    json!({ "tool_name": tool_name, "input": input }),
                    by_mode,
                )
            }
        };
        let _ = &requests;

        let reasons_text = reason_list
            .iter()
            .filter_map(|reason| reason["detail"].as_str())
            .collect::<Vec<_>>()
            .join(" / ");
        match std::mem::replace(&mut verdict, Verdict::RequireApproval) {
            Verdict::Allow => {
                return Ok(ToolOutcome::Allowed {
                    decided_by: allowed_by,
                });
            }
            Verdict::Deny => {
                return Ok(ToolOutcome::Denied {
                    decided_by: "rule".into(),
                    reason: reasons_text,
                });
            }
            Verdict::RequireApproval => {}
        }

        let mut payload = shown;
        payload["title"] = json!(title);
        payload["reasons"] = json!(std::mem::take(&mut reason_list));
        let item = self.store().create_approval(NewApprovalItem {
            thread_id: thread_id.to_string(),
            run_id: run_id.map(str::to_string),
            kind: ApprovalKind::ToolPermission,
            payload_json: payload,
        })?;
        let receiver = self.gateway.register(&item.item_id);
        let mut pending = Pending {
            state: self,
            item_id: item.item_id.clone(),
            thread_id: thread_id.to_string(),
            settled: false,
        };
        self.publish(ServerEvent::ApprovalCreated {
            item_id: item.item_id.clone(),
            thread_id: thread_id.to_string(),
            kind: ApprovalKind::ToolPermission,
        });
        self.publish_status(thread_id);
        crate::threads::notify_parent(self, thread_id, Some(&item));

        let delivery = receiver.await;
        pending.settled = true;
        Ok(match delivery {
            Ok(Delivery::Answered { answer, by }) => match answer.decision {
                ToolAnswerKind::Allow => ToolOutcome::Allowed { decided_by: by },
                ToolAnswerKind::Deny => ToolOutcome::Denied {
                    decided_by: by,
                    reason: answer.reason.unwrap_or_else(|| "拒否されました".into()),
                },
            },
            Ok(Delivery::Cancelled { by }) => ToolOutcome::Denied {
                decided_by: by,
                reason: "取り下げられました".into(),
            },
            Err(_) => ToolOutcome::Denied {
                decided_by: "system".into(),
                reason: "回答を受け取れませんでした".into(),
            },
        })
    }
}
