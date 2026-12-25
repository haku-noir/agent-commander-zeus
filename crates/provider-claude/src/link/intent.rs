//! 道具の名前と入力から、何をしようとしているかを読み取る。

use acz_provider_traits::{ShellOrigin, ToolIntent};
use serde_json::Value;

use super::text_of;

/// 検索フィルターは起点の下に限定する。
fn local_search_target(raw: &str) -> bool {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.starts_with(['/', '\\'])
        || raw.contains(['\0', '~', '$', '%', '`', ':'])
        || raw.split(['/', '\\']).any(|part| part.trim_end() == "..")
    {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    ![
        ".env",
        ".pem",
        ".key",
        ".pfx",
        ".p12",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "credentials",
        "auth.json",
        "oauth_creds",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".ssh",
        ".aws",
        ".gnupg",
        ".claude",
        ".codex",
        ".gemini",
        ".docker",
    ]
    .iter()
    .any(|name| lower.contains(name))
}

fn search_intent(tool: &str, input: &Value) -> ToolIntent {
    let Some(fields) = input.as_object() else {
        return ToolIntent::Other;
    };
    // 未知の対象指定を見落とさないよう、無視できる検索オプションだけを列挙する。
    for (key, value) in fields {
        match (tool, key.as_str()) {
            (_, "path" | "file_path") => {}
            ("Glob", "pattern") | ("Grep", "glob") => {
                // 選択肢の展開で親要素や秘密名を組み立てられる指定は確認に回す。
                if !value.as_str().is_some_and(|pattern| {
                    local_search_target(pattern)
                        && !pattern.contains(['{', '[', '('])
                        && !pattern.starts_with('!')
                }) {
                    return ToolIntent::Other;
                }
            }
            (
                "Grep",
                "pattern" | "type" | "output_mode" | "-A" | "-B" | "-C" | "-i" | "-n" | "context"
                | "head_limit" | "offset" | "multiline",
            ) => {}
            _ => return ToolIntent::Other,
        }
    }
    if fields.contains_key("path") && fields.contains_key("file_path") {
        return ToolIntent::Other;
    }
    let path = match fields.get("path").or_else(|| fields.get("file_path")) {
        None | Some(Value::Null) => ".",
        Some(Value::String(path))
            if !path.trim().is_empty()
                && !path.contains(['\0', '~', '$', '%', '`'])
                && !path.split(['/', '\\']).any(|part| part.trim_end() == "..") =>
        {
            path
        }
        _ => return ToolIntent::Other,
    };
    ToolIntent::FileSearch { path: path.into() }
}

fn shell_tool(name: &str) -> bool {
    name == "Bash" || name.eq_ignore_ascii_case("PowerShell")
}

/// ツールの名前と入力から、何をしようとしているかを読み取る。
pub(super) fn intent_of(tool_name: &str, input: &Value) -> ToolIntent {
    let path = || {
        ["file_path", "notebook_path", "path"]
            .iter()
            .find_map(|key| text_of(input, key))
    };
    match tool_name {
        "Grep" | "Glob" | "LS" => search_intent(tool_name, input),
        name if shell_tool(name) => match text_of(input, "command") {
            Some(command) => ToolIntent::Shell {
                command,
                cwd: ShellOrigin::Tracked { call_id: None },
            },
            None => ToolIntent::Other,
        },
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => match path() {
            Some(path) => ToolIntent::FileWrite { path },
            None => ToolIntent::Other,
        },
        "Read" | "NotebookRead" => match path() {
            Some(path) => ToolIntent::FileRead { path },
            None => ToolIntent::Other,
        },
        _ => ToolIntent::Other,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn search_reports_its_root() {
        for (tool, input, path) in [
            (
                "Grep",
                json!({"path":"src","pattern":"../text","-A":1}),
                "src",
            ),
            ("Grep", json!({"pattern":"needle"}), "."),
            ("Grep", json!({"glob":"*.rs","type":"rust"}), "."),
            ("Glob", json!({"pattern":"src/**/*.rs"}), "."),
            ("LS", json!({"path":"crates"}), "crates"),
            ("LS", json!({"path":null}), "."),
            ("LS", json!({"file_path":r"src\lib"}), r"src\lib"),
            ("Grep", json!({"path":".env"}), ".env"),
        ] {
            assert_eq!(
                intent_of(tool, &input),
                ToolIntent::FileSearch { path: path.into() }
            );
        }
    }

    #[test]
    fn search_rejects_ambiguous_targets_and_unsafe_filters() {
        for target in [
            json!("/outside"),
            json!(r"X:\outside"),
            json!("X:relative"),
            json!(r"\\share\dir"),
            json!(r"\root"),
            json!(".ssh"),
        ] {
            for (tool, key) in [("Glob", "pattern"), ("Grep", "glob")] {
                assert_eq!(intent_of(tool, &json!({(key):target})), ToolIntent::Other);
            }
            assert_eq!(
                intent_of("Grep", &json!({"path":target})),
                ToolIntent::FileSearch {
                    path: target.as_str().unwrap().into()
                }
            );
        }
        for target in [
            json!(42),
            json!(""),
            json!("  "),
            json!("x\0y"),
            json!("../x/*"),
            json!(r"src\..\x"),
            json!("~/x"),
            json!("src/$HOME"),
            json!("%HOME%"),
            json!("`cmd`"),
        ] {
            for (tool, key) in [
                ("LS", "path"),
                ("Grep", "path"),
                ("Grep", "file_path"),
                ("Glob", "pattern"),
                ("Grep", "glob"),
            ] {
                assert_eq!(
                    intent_of(tool, &json!({(key):target})),
                    ToolIntent::Other,
                    "{tool} {key} {target}"
                );
            }
        }
        for input in [
            json!(null),
            json!({"paths":["src"]}),
            json!({"files":[]}),
            json!({"include":"*.key"}),
            json!({"path":"src","file_path":"../x"}),
            json!({"glob":null}),
            json!({"glob":"**/.[e]nv"}),
            json!({"glob":"!../x"}),
        ] {
            assert_eq!(intent_of("Grep", &input), ToolIntent::Other);
        }
        assert_eq!(
            intent_of("Glob", &json!({"pattern":"{src,..}/x"})),
            ToolIntent::Other
        );
        assert_eq!(
            intent_of("Glob", &json!({"pattern":null})),
            ToolIntent::Other
        );
    }

    #[test]
    fn search_rejects_secret_filters_and_reports_paths() {
        for name in [
            "*.env",
            "**/*.pem",
            "**/id_rsa",
            "a.KEY",
            "a.pfx",
            "a.p12",
            "id_ed25519",
            "id_ecdsa",
            "credentials",
            "AUTH.json",
            "oauth_creds",
            ".netrc",
            ".npmrc",
            ".pypirc",
            ".SSH",
            ".aws",
            ".gnupg",
            ".claude",
            ".codex",
            ".gemini",
            ".docker",
        ] {
            assert_eq!(intent_of("Grep", &json!({"glob":name})), ToolIntent::Other);
            assert_eq!(
                intent_of("Glob", &json!({"pattern":name})),
                ToolIntent::Other
            );
            assert_eq!(
                intent_of("LS", &json!({"path":format!("src/{name}")})),
                ToolIntent::FileSearch {
                    path: format!("src/{name}")
                }
            );
        }
    }
}
