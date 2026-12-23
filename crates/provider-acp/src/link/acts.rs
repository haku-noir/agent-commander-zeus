//! agy の道具の呼び出しから、何をしようとしているかを読む。

use acz_provider_traits::ToolIntent;
use acz_provider_traits::link::{Outer, Shell, ToolAct, Unwrapped, unwrap_shell};
use serde_json::Value;

use crate::text_of;

/// 画面と記録に出す名前。MCP の道具は、ほかのプロバイダと同じ形にする。
pub(super) fn name_of(call: &Value) -> String {
    if let Some((server, tool)) = mcp(call) {
        return format!("mcp__{server}__{tool}");
    }
    ["name", "title", "kind"]
        .iter()
        .find_map(|key| text_of(call, key))
        .unwrap_or_default()
}

/// MCP の道具なら、サーバーと道具。種類はコマンドと同じ `execute` で届くので、入力の形で見分ける。
fn mcp(call: &Value) -> Option<(String, String)> {
    let raw = &call["rawInput"];
    Some((text_of(raw, "ServerName")?, text_of(raw, "ToolName")?))
}

/// `intent` は、種類、場所、入力を照らして読んだもの。
pub(super) fn act_of(call: &Value, intent: ToolIntent) -> ToolAct {
    // 見せる入力が二つあり、食い違っていれば、どちらが動くか分からない。
    let (raw, args) = (&call["rawInput"], &call["args"]);
    if !raw.is_null() && !args.is_null() && raw != args {
        return ToolAct::Unknown;
    }
    if let Some((server, tool)) = mcp(call) {
        let command = ["CommandLine", "command"]
            .iter()
            .any(|key| !raw[*key].is_null());
        return match command {
            true => ToolAct::Unknown,
            false => ToolAct::Mcp { server, tool },
        };
    }
    match intent {
        ToolIntent::Shell { command, cwd } => {
            let (command, shell) = match unwrap_shell(&command, Outer::Unstated) {
                Unwrapped::Bare(command) => (command, Shell::Unstated),
                Unwrapped::Inner { command, shell } => (command, shell),
                Unwrapped::Unknown => return ToolAct::Unknown,
            };
            ToolAct::Shell {
                command,
                shell,
                cwd,
            }
        }
        ToolIntent::FileRead { path } => ToolAct::Read { path },
        ToolIntent::FileSearch { path } => ToolAct::Search { path },
        ToolIntent::FileWrite { path } => ToolAct::Write { path },
        ToolIntent::FileDelete { path } => ToolAct::Delete { path },
        ToolIntent::Batch { .. } | ToolIntent::Other => ToolAct::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::intent_of;

    fn act(call: Value) -> ToolAct {
        let intent = intent_of(&call);
        act_of(&call, intent)
    }

    #[test]
    fn a_server_tool_is_not_taken_for_a_command() {
        let raw = json!({ "ServerName": "stock", "ToolName": "read", "Arguments": { "a": 1 } });
        let call = json!({ "name": "call_mcp_tool", "kind": "execute", "title": "MCP Tool read",
                           "args": raw, "rawInput": raw });
        let (server, tool) = ("stock".into(), "read".into());
        assert_eq!(act(call.clone()), ToolAct::Mcp { server, tool });
        assert_eq!(name_of(&call), "mcp__stock__read");
        let raw = json!({ "ServerName": "stock", "ToolName": "read", "CommandLine": "rm a" });
        assert_eq!(
            act(json!({ "kind": "execute", "rawInput": raw })),
            ToolAct::Unknown
        );
    }

    #[test]
    fn a_command_is_read_and_a_mismatch_is_not() {
        let raw = json!({ "CommandLine": "git status", "WaitMsBeforeAsync": 1 });
        let call = |args: Value| json!({ "kind": "execute", "rawInput": raw, "args": args });
        assert!(matches!(act(call(raw.clone())),
            ToolAct::Shell { command, shell: Shell::Unstated, .. } if command == "git status"));
        assert!(matches!(act(call(Value::Null)), ToolAct::Shell { .. }));
        assert_eq!(
            act(call(json!({ "CommandLine": "rm a" }))),
            ToolAct::Unknown
        );
        let hidden = json!({ "CommandLine": "powershell -EncodedCommand AAAA" });
        assert_eq!(
            act(json!({ "kind": "execute", "rawInput": hidden })),
            ToolAct::Unknown
        );
        // 場所のない検索は、Web の検索。
        let search = json!({ "kind": "search", "rawInput": { "query": "x" } });
        assert_eq!(act(search), ToolAct::Unknown);
    }
}
