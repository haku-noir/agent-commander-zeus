//! Codex の項目と問い合わせから、道具が何をしようとしているかを読む。

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Outer, Shell, ToolAct, Unwrapped, unwrap_shell};
use serde_json::{Value, json};

use super::text_of;

/// 道具として伝える項目か。
pub(super) fn is_tool(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some(
            "commandExecution"
                | "fileChange"
                | "mcpToolCall"
                | "webSearch"
                | "imageView"
                | "imageGeneration"
                | "dynamicToolCall"
                | "collabToolCall"
                | "collabAgentToolCall"
        )
    )
}

pub(super) fn name_of(item: &Value) -> String {
    match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => "shell".into(),
        "fileChange" => "apply_patch".into(),
        "webSearch" => "web_search".into(),
        "imageView" => "view_image".into(),
        "mcpToolCall" => mcp_name(
            item["server"].as_str().unwrap_or_default(),
            item["tool"].as_str().unwrap_or_default(),
        ),
        other => other.into(),
    }
}

pub(super) fn mcp_name(server: &str, tool: &str) -> String {
    format!("mcp__{server}__{tool}")
}

/// 画面と記録に出す入力。
pub(super) fn input_of(item: &Value) -> Value {
    match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => json!({ "command": item["command"], "cwd": item["cwd"] }),
        "fileChange" => json!({ "changes": item["changes"] }),
        "mcpToolCall" => item["arguments"].clone(),
        "imageView" => json!({ "path": item["path"] }),
        "webSearch" => json!({ "query": item["query"], "action": item["action"] }),
        _ => item.clone(),
    }
}

pub(super) fn output_of(item: &Value) -> Value {
    match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => {
            json!({ "exit_code": item["exitCode"], "output": item["aggregatedOutput"] })
        }
        "mcpToolCall" => match item["error"].is_null() {
            true => item["result"].clone(),
            false => item["error"].clone(),
        },
        _ => json!({ "status": item["status"] }),
    }
}

/// 失敗したか。状態の欄がない項目では分からない。
pub(super) fn failed(item: &Value) -> Option<bool> {
    Some(item["status"].as_str()? != "completed")
}

pub(super) fn act_of(item: &Value) -> ToolAct {
    match item["type"].as_str().unwrap_or_default() {
        "commandExecution" => shell(&item["command"], &item["cwd"]),
        "fileChange" => changes(&item["changes"]),
        "mcpToolCall" => match (text_of(item, "server"), text_of(item, "tool")) {
            (Some(server), Some(tool)) => ToolAct::Mcp { server, tool },
            _ => ToolAct::Unknown,
        },
        "imageView" => match text_of(item, "path") {
            Some(path) => ToolAct::Read { path },
            None => ToolAct::Unknown,
        },
        "webSearch" => ToolAct::Web { url: None },
        _ => ToolAct::Unknown,
    }
}

/// コマンドは、POSIX の引用で書いた引数の列として届く。シェルの包みを外す。
pub(super) fn shell(command: &Value, cwd: &Value) -> ToolAct {
    let Some(command) = command.as_str() else {
        return ToolAct::Unknown;
    };
    let (command, shell) = match unwrap_shell(command, Outer::Posix) {
        Unwrapped::Inner { command, shell } => (command, shell),
        Unwrapped::Bare(command) => (command, Shell::Unstated),
        Unwrapped::Unknown => return ToolAct::Unknown,
    };
    let cwd = match cwd.as_str().filter(|path| !path.trim().is_empty()) {
        Some(path) => ShellOrigin::Directory(path.into()),
        None => ShellOrigin::Unknown,
    };
    ToolAct::Shell {
        command,
        shell,
        cwd,
    }
}

/// 一つでも読めない変更があれば、全体を「分からない」とする。
fn changes(changes: &Value) -> ToolAct {
    let mut acts = Vec::new();
    for change in changes.as_array().into_iter().flatten() {
        let Some(path) = text_of(change, "path").filter(|path| !path.is_empty()) else {
            return ToolAct::Unknown;
        };
        let kind = &change["kind"];
        // 名前を変える変更は、元を消して、先に書く。
        let to = ["move_path", "movePath"]
            .iter()
            .find_map(|key| text_of(kind, key));
        match (kind["type"].as_str(), to) {
            (Some("update"), Some(to)) => {
                acts.extend([ToolAct::Delete { path }, ToolAct::Write { path: to }]);
            }
            (Some("add" | "update"), None) => acts.push(ToolAct::Write { path }),
            (Some("delete"), None) => acts.push(ToolAct::Delete { path }),
            _ => return ToolAct::Unknown,
        }
    }
    match acts.len() {
        0 => ToolAct::Unknown,
        1 => acts.remove(0),
        _ => ToolAct::Many(acts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_taken_out_of_its_shell() {
        let act = |command: &str| shell(&json!(command), &json!("work"));
        let ps = r#""C:\\Windows\\powershell.exe" -Command 'Get-Content memo.txt'"#;
        assert!(matches!(act(ps),
            ToolAct::Shell { command, shell: Shell::PowerShell, cwd: ShellOrigin::Directory(_) }
                if command == "Get-Content memo.txt"));
        assert!(matches!(act("git status"),
            ToolAct::Shell { command, shell: Shell::Unstated, .. } if command == "git status"));
        assert_eq!(act("powershell -EncodedCommand AAAA"), ToolAct::Unknown);
        assert_eq!(shell(&Value::Null, &Value::Null), ToolAct::Unknown);
    }

    #[test]
    fn every_place_a_patch_touches_is_named() {
        let act = |changes: Value| act_of(&json!({ "type": "fileChange", "changes": changes }));
        let write = |path: &str| ToolAct::Write { path: path.into() };
        let delete = |path: &str| ToolAct::Delete { path: path.into() };
        assert_eq!(
            act(json!([{ "path": "a", "kind": { "type": "add" } }])),
            write("a")
        );
        assert_eq!(
            act(json!([
                { "path": "a", "kind": { "type": "update", "move_path": "b" } },
                { "path": "c", "kind": { "type": "delete" } },
                { "path": "d", "kind": { "type": "update", "move_path": null } },
            ])),
            ToolAct::Many(vec![delete("a"), write("b"), delete("c"), write("d")])
        );
        for odd in [
            json!([]),
            json!([{ "kind": { "type": "add" } }]),
            json!([{ "path": "a", "kind": { "type": "add" } }, { "path": "b", "kind": { "type": "x" } }]),
        ] {
            assert_eq!(act(odd), ToolAct::Unknown);
        }
    }
}
