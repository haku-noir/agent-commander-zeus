//! 改行区切りの JSON-RPC 2.0 で、子プロセスと要求・応答・通知をやり取りする。

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use crate::ProviderError;
use crate::stdio::StdioProcess;

/// 相手から返ってきたエラー。
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// 相手から来た、こちらが処理するもの。
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// 応答を返す必要がある要求。
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

type Reply = Result<Value, RpcError>;
type OnReply = Box<dyn FnOnce(Reply) + Send>;

/// 1 つの子プロセスとの JSON-RPC の窓口。
pub struct JsonRpcPeer {
    process: Arc<StdioProcess>,
    /// メッセージに `"jsonrpc": "2.0"` を付けるか。付けない流儀のサーバーもある。
    with_version: bool,
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, OnReply>>,
}

impl JsonRpcPeer {
    pub fn new(process: Arc<StdioProcess>, with_version: bool) -> Self {
        Self {
            process,
            with_version,
            next_id: AtomicI64::new(0),
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub fn process(&self) -> &Arc<StdioProcess> {
        &self.process
    }

    fn send(&self, mut message: Value) -> Result<(), ProviderError> {
        if self.with_version {
            message["jsonrpc"] = json!("2.0");
        }
        self.process.write_line(&message.to_string())
    }

    /// 要求を送り、応答が来たら `on_reply` を呼ぶ。待たずに戻る。
    pub fn request(
        &self,
        method: &str,
        params: Value,
        on_reply: impl FnOnce(Reply) + Send + 'static,
    ) -> Result<(), ProviderError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, Box::new(on_reply));
        // 引数が無い要求でも、空のオブジェクトを付ける（省くと受け付けないサーバーがある）。
        let params = if params.is_null() { json!({}) } else { params };
        let sent = self.send(json!({ "id": id, "method": method, "params": params }));
        if sent.is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
        }
        sent
    }

    /// 要求を送り、応答を待つ。時間内に来なければ失敗。
    pub fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProviderError> {
        let (sender, receiver) = mpsc::channel();
        self.request(method, params, move |reply| {
            let _ = sender.send(reply);
        })?;
        match receiver.recv_timeout(timeout) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(ProviderError::Protocol(format!(
                "{method}: {}（{}）",
                error.message, error.code
            ))),
            Err(_) => Err(ProviderError::Transport(format!(
                "{method} の応答がありません"
            ))),
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), ProviderError> {
        if params.is_null() {
            return self.send(json!({ "method": method }));
        }
        self.send(json!({ "method": method, "params": params }))
    }

    /// 相手の要求に、結果を返す。
    pub fn respond(&self, id: &Value, result: Value) -> Result<(), ProviderError> {
        self.send(json!({ "id": id, "result": result }))
    }

    /// 相手の要求に、エラーを返す。
    pub fn respond_error(&self, id: &Value, code: i64, message: &str) -> Result<(), ProviderError> {
        self.send(json!({ "id": id, "error": { "code": code, "message": message } }))
    }

    /// 受け取った 1 行を処理する。応答は待っている側へ届け、要求と通知は呼び出し側へ返す。
    pub fn dispatch(&self, line: &str) -> Option<Incoming> {
        let message: Value = serde_json::from_str(line).ok()?;
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").filter(|id| !id.is_null());
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => Some(Incoming::Request {
                id: id.clone(),
                method: method.to_string(),
                params,
            }),
            (Some(method), None) => Some(Incoming::Notification {
                method: method.to_string(),
                params,
            }),
            (None, Some(id)) => {
                let waiting = id.as_i64().and_then(|id| {
                    self.pending
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&id)
                });
                if let Some(on_reply) = waiting {
                    on_reply(match message.get("error").filter(|e| !e.is_null()) {
                        Some(error) => Err(RpcError {
                            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                            message: error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            data: error.get("data").cloned(),
                        }),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    });
                }
                None
            }
            (None, None) => None,
        }
    }

    /// 応答を待っている要求を、すべて失敗にする。相手が閉じたときに呼ぶ。
    pub fn fail_pending(&self, reason: &str) {
        let waiting: Vec<OnReply> = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .map(|(_, on_reply)| on_reply)
            .collect();
        for on_reply in waiting {
            on_reply(Err(RpcError {
                code: -32000,
                message: reason.to_string(),
                data: None,
            }));
        }
    }
}
