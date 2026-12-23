//! 改行区切りの JSON-RPC の、番号の対応だけを持つ。読み書きはしない。

use std::collections::HashMap;

use serde_json::{Value, json};

/// 相手から返ってきた誤り。
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

/// 届いた 1 行。`K` は、こちらの要求の種類。
#[derive(Debug, PartialEq)]
pub enum Got<K> {
    /// 返事が要る要求。
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notice {
        method: String,
        params: Value,
    },
    Reply(K, Result<Value, RpcError>),
    /// 待っていない返事か、JSON-RPC でない行。
    Odd,
}

pub struct Rpc<K> {
    /// `"jsonrpc": "2.0"` を付けるか。付けない流儀の相手もある。
    with_version: bool,
    next: i64,
    waiting: HashMap<i64, K>,
}

impl<K> Rpc<K> {
    pub fn new(with_version: bool) -> Self {
        Self {
            with_version,
            next: 0,
            waiting: HashMap::new(),
        }
    }

    fn text(&self, mut message: Value) -> String {
        if self.with_version {
            message["jsonrpc"] = json!("2.0");
        }
        message.to_string()
    }

    /// 要求の番号と、書く行。
    pub fn request(&mut self, method: &str, params: Value, kind: K) -> (i64, String) {
        self.next += 1;
        self.waiting.insert(self.next, kind);
        let line = json!({ "id": self.next, "method": method, "params": params });
        (self.next, self.text(line))
    }

    /// 書かなかった要求を忘れる。
    pub fn forget(&mut self, id: i64) {
        self.waiting.remove(&id);
    }

    /// 返事を待つのを、すべてやめる。
    pub fn forget_all(&mut self) {
        self.waiting.clear();
    }

    pub fn notify(&self, method: &str, params: Value) -> String {
        match params.is_null() {
            true => self.text(json!({ "method": method })),
            false => self.text(json!({ "method": method, "params": params })),
        }
    }

    pub fn respond(&self, id: &Value, result: Value) -> String {
        self.text(json!({ "id": id, "result": result }))
    }

    pub fn refuse(&self, id: &Value, message: &str) -> String {
        self.text(json!({ "id": id, "error": { "code": -32601, "message": message } }))
    }

    pub fn read(&mut self, line: &Value) -> Got<K> {
        let method = line["method"].as_str().map(str::to_string);
        let id = Some(&line["id"]).filter(|id| !id.is_null());
        let params = line["params"].clone();
        match (method, id) {
            (Some(method), Some(id)) => Got::Request {
                id: id.clone(),
                method,
                params,
            },
            (Some(method), None) => Got::Notice { method, params },
            (None, id) => {
                let kind = id
                    .and_then(Value::as_i64)
                    .and_then(|id| self.waiting.remove(&id));
                let Some(kind) = kind else {
                    return Got::Odd;
                };
                let error = &line["error"];
                Got::Reply(
                    kind,
                    match error.is_null() {
                        true => Ok(line["result"].clone()),
                        false => Err(RpcError {
                            code: error["code"].as_i64().unwrap_or(0),
                            message: error["message"].as_str().unwrap_or_default().into(),
                            data: error["data"].clone(),
                        }),
                    },
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_find_the_request_they_belong_to() {
        let mut rpc = Rpc::new(false);
        let (id, line) = rpc.request("a/b", json!({}), "first");
        assert_eq!(line, r#"{"id":1,"method":"a/b","params":{}}"#);
        let (other, _) = rpc.request("a/c", json!({}), "second");
        assert_eq!(
            rpc.read(&json!({ "id": id, "result": 5 })),
            Got::Reply("first", Ok(json!(5)))
        );
        // 二度目の返事と、書かなかった要求の返事は、誰のものでもない。
        assert_eq!(rpc.read(&json!({ "id": id, "result": 5 })), Got::Odd);
        rpc.forget(other);
        assert_eq!(rpc.read(&json!({ "id": other, "result": 5 })), Got::Odd);
        // 相手の要求の番号が、こちらの番号と同じでも、混ざらない。
        rpc.request("a/d", json!({}), "third");
        assert!(matches!(
            rpc.read(&json!({ "id": 3, "method": "ask", "params": {} })),
            Got::Request { .. }
        ));
        assert!(matches!(
            rpc.read(&json!({ "id": 3, "error": { "code": -1, "message": "no" } })),
            Got::Reply("third", Err(RpcError { code: -1, .. }))
        ));
    }
}
