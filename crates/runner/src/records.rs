//! 応答の中身を、会話の記録の形にして、保存するまでためる。

use std::time::Instant;

use acz_provider_traits::link::{EnvVars, Item, Permission};
use acz_rules::TurnNo;
use acz_store::{Event, Records, ResultStore, StoreError, Usage};
use serde_json::{Value, json};

/// 記録の種類（`events.kind`）。
pub(crate) const AGENT: &str = "agent";
const NESTED: &str = "nested";
const TOOL_CALL: &str = "tool_call";

/// 鍵の途中かもしれないので、まだ出さない文章の長さの上限。
const TAIL: usize = 4 * 1024;

#[derive(Default)]
pub(crate) struct Pending {
    turn: Option<TurnNo>,
    records: Records,
    /// 鍵の途中かもしれない終わりの部分。
    tail: String,
    since: Option<Instant>,
}

/// 鍵になり得る文字の続き。ここで切ると、伏せられない。
fn in_a_word(c: char) -> bool {
    c.is_ascii_graphic()
}

pub(crate) fn said(kind: &str, text: Option<String>, data: Option<Value>) -> Event {
    Event::Said {
        kind: kind.into(),
        text,
        data,
    }
}

/// JSONの中の鍵を伏せる。伏せて形が壊れたら、文字列にする。
pub(crate) fn veil(env: &EnvVars, value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(env.redact(text)),
        Value::Array(all) => all.iter().map(|v| veil(env, v)).collect(),
        Value::Object(all) => {
            let all = all.iter().map(|(k, v)| (k.clone(), veil(env, v)));
            Value::Object(all.collect())
        }
        other => other.clone(),
    }
}

/// 道具の結果の文章。文章の並びなら、つなぐ。
fn words(output: &Value) -> String {
    let part = |one: &Value| one["text"].as_str().map(str::to_string);
    match output {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(all) if !all.is_empty() => {
            let parts: Option<Vec<String>> = all.iter().map(part).collect();
            parts.map_or_else(|| output.to_string(), |parts| parts.join("\n"))
        }
        other => other.to_string(),
    }
}

impl Pending {
    /// 違うTurnのものをためているか。先に保存する。
    pub fn is_for_another(&self, turn: TurnNo) -> bool {
        self.turn.is_some_and(|now| now != turn)
    }

    pub fn since(&self) -> Option<Instant> {
        self.since
    }

    fn start(&mut self, turn: TurnNo) {
        self.turn = Some(turn);
        self.since.get_or_insert_with(Instant::now);
    }

    /// 出来事を足す。返すのは、その前に出し切った文章。
    pub fn push(&mut self, turn: TurnNo, event: Event, env: &EnvVars) -> String {
        self.start(turn);
        let shown = self.release(env);
        self.records.events.push(event);
        shown
    }

    pub fn model(&mut self, turn: TurnNo, model: String) {
        self.start(turn);
        self.records.actual_model = Some(model);
    }

    fn say(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // 続いた文章は、一つの発言にまとめる
        if let Some(Event::Said {
            kind,
            text: Some(said),
            data: None,
        }) = self.records.events.last_mut()
            && kind == AGENT
        {
            said.push_str(text);
            return;
        }
        self.records
            .events
            .push(said(AGENT, Some(text.into()), None));
    }

    /// 文章を足し、もう出してよい部分を返す。
    pub fn text(&mut self, turn: TurnNo, text: &str, env: &EnvVars) -> String {
        self.start(turn);
        self.tail.push_str(text);
        let end = self.tail.trim_end_matches(in_a_word).len();
        let end = match self.tail.len() - end > TAIL {
            true => self.tail.len(),
            false => end,
        };
        let safe = env.redact(&self.tail[..end]);
        self.tail.drain(..end);
        self.say(&safe);
        safe
    }

    /// 残した終わりの部分も出す。文章の続きが、もう来ないとき。
    pub fn release(&mut self, env: &EnvVars) -> String {
        let rest = env.redact(&std::mem::take(&mut self.tail));
        self.say(&rest);
        rest
    }

    /// 応答の中身を足す。返すのは、画面に流してよい文章。大きな結果は、ここでDBの外に置く。
    pub fn item(
        &mut self,
        turn: TurnNo,
        item: Item,
        provider: &str,
        env: &EnvVars,
        results: &ResultStore,
    ) -> Result<String, StoreError> {
        let item = match item {
            Item::Text(text) => return Ok(self.text(turn, &text, env)),
            other => other,
        };
        self.start(turn);
        let shown = self.release(env);
        match item {
            Item::Text(_) | Item::Context(_) => {}
            Item::Nested { call_id, text } => {
                let data = json!({ "call_id": call_id });
                let event = said(NESTED, Some(env.redact(&text)), Some(data));
                self.records.events.push(event);
            }
            Item::ToolCall {
                call_id,
                name,
                input,
                act: _,
            } => {
                let data = json!({ "call_id": call_id, "name": name, "input": veil(env, &input) });
                self.records.events.push(said(TOOL_CALL, None, Some(data)));
            }
            Item::ToolResult {
                call_id,
                output,
                failed,
                permission,
            } => {
                let permission = match permission {
                    Permission::Allowed => "allowed",
                    Permission::Denied => "denied",
                    Permission::Unanswered => "unanswered",
                    Permission::NeverAsked => "never_asked",
                };
                let data =
                    json!({ "call_id": call_id, "failed": failed, "permission": permission });
                let result = results.keep(&env.redact(&words(&output)))?;
                self.records.events.push(Event::ToolResult { data, result });
            }
            Item::Usage(used) => {
                let count = |n: Option<i64>| n.and_then(|n| u64::try_from(n).ok());
                self.records.usage.push(Usage {
                    provider: provider.into(),
                    model: used.model,
                    input: count(used.input_tokens),
                    cached: count(used.cache_read_tokens),
                    output: count(used.output_tokens),
                });
            }
        }
        Ok(shown)
    }

    /// 保存する分を取り出す。`all` でなければ、鍵の途中かもしれない終わりは残す。続きがいつ来るかは
    /// 分からないので、時間が経っても出さない。次の出来事か、応答の終わりで出る。
    pub fn take(&mut self, all: bool, env: &EnvVars) -> Option<(TurnNo, Records, String)> {
        let turn = self.turn?;
        let mut shown = String::new();
        if all {
            shown = self.release(env);
        }
        let records = std::mem::take(&mut self.records);
        self.since = None;
        if self.tail.is_empty() {
            self.turn = None;
        }
        Some((turn, records, shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURN: TurnNo = TurnNo(1);

    fn env() -> EnvVars {
        EnvVars::new(vec![("ACZ_TOKEN".into(), "fictional-key-0123".into())])
    }

    fn texts(records: &Records) -> Vec<String> {
        let each = records.events.iter().map(|e| match e {
            Event::Said { kind, text, .. } => format!("{kind}:{}", text.as_deref().unwrap_or("")),
            Event::ToolResult { data, .. } => format!("result:{data}"),
        });
        each.collect()
    }

    /// 鍵が、差分の切れ目と、保存の切れ目のどちらにまたがっても、伏せる
    #[test]
    fn a_key_cut_into_pieces_is_still_hidden() {
        let env = env();
        let mut pending = Pending::default();
        let mut shown = String::new();
        let mut saved = vec![];
        for piece in ["鍵は fictio", "nal-key", "-0123 です。", "終わり"] {
            shown += &pending.text(TURN, piece, &env);
            if let Some((_, records, more)) = pending.take(false, &env) {
                shown += &more;
                saved.extend(texts(&records));
            }
        }
        assert_eq!(shown, "鍵は [伏せた値] です。終わり");
        for piece in [" fictional", "-key-0123"] {
            shown += &pending.text(TURN, piece, &env);
            let (_, records, more) = pending.take(false, &env).unwrap();
            assert_eq!(
                more, "",
                "時間が経っただけでは、続きかもしれないものを出さない"
            );
            saved.extend(texts(&records));
        }
        let (_, records, more) = pending.take(true, &env).unwrap();
        shown += &more;
        saved.extend(texts(&records));
        assert_eq!(shown, "鍵は [伏せた値] です。終わり [伏せた値]");
        assert_eq!(saved.concat().replace("agent:", ""), shown);
    }

    /// 道具の呼び出しの前に、それまでの文章を置く
    #[test]
    fn words_come_before_the_tool_that_follows_them() {
        let env = env();
        let mut pending = Pending::default();
        assert_eq!(pending.text(TURN, "see ab", &env), "see ");
        assert!(!pending.is_for_another(TURN) && pending.is_for_another(TurnNo(2)));
        pending.push(TURN, said("tool_call", None, None), &env);
        pending.text(TURN, "後 ", &env);
        let (turn, records, _) = pending.take(true, &env).unwrap();
        assert_eq!(turn, TURN);
        assert_eq!(texts(&records), ["agent:see ab", "tool_call:", "agent:後 "]);
        assert!(pending.take(true, &env).is_none() && pending.since().is_none());
    }

    #[test]
    fn results_are_read_as_words_when_they_are_words() {
        let block = |t: &str| json!({ "type": "text", "text": t });
        assert_eq!(words(&json!("a")), "a");
        assert_eq!(words(&json!([block("a"), block("b")])), "a\nb");
        assert_eq!(
            words(&json!([{ "type": "image" }])),
            r#"[{"type":"image"}]"#
        );
        assert_eq!(words(&json!({ "x": 1 })), r#"{"x":1}"#);
        let hidden = veil(&env(), &json!({ "a": ["fictional-key-0123"], "b": 1 }));
        assert_eq!(hidden, json!({ "a": ["[伏せた値]"], "b": 1 }));
    }
}
