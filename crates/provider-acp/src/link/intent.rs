//! 許可を求められたツール呼び出しから、何をしようとしているかを読み取る。

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};

use acz_os_platform::workspace_path_key;
use acz_provider_traits::{ShellOrigin, ToolIntent};
use serde_json::{Value, json};

#[cfg(test)]
pub(super) fn intent_of(tool_call: &Value) -> ToolIntent {
    intent_in(tool_call, None)
}

pub(super) fn intent_in(tool_call: &Value, cwd: Option<&str>) -> ToolIntent {
    parse_intent(tool_call, cwd).unwrap_or(ToolIntent::Other)
}

fn nonblank(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
}

// Compare lexical components only. Never rewrite the path sent to the rule engine.
fn comparison_key(value: &str, cwd: Option<&str>) -> Option<(PathBuf, bool)> {
    let key = |s: &str| PathBuf::from(workspace_path_key(&s.replace('\\', "/")));
    let mut path = key(value);
    let absolute = path.is_absolute();
    if !absolute {
        // A drive-relative path cannot be resolved from the session directory alone.
        if matches!(path.components().next(), Some(Component::Prefix(_))) {
            return None;
        }
        if let Some(base) = cwd.map(key).filter(|base| base.is_absolute()) {
            path = base.join(path);
        }
    }
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                if result.file_name().is_some() {
                    result.pop();
                } else if result.has_root() {
                    return None;
                } else {
                    result.push("..");
                }
            }
            Component::Normal(name) if Path::new(name).components().next() != Some(part) => {
                return None;
            }
            _ => result.push(part),
        }
    }
    Some((result, absolute))
}

fn parse_intent(call: &Value, cwd: Option<&str>) -> Option<ToolIntent> {
    let kind = call.get("kind")?.as_str()?;
    let raw = &call["rawInput"];
    if !raw.is_null() && !raw.is_object() {
        return None;
    }
    // 先頭の場所だけで複数ファイルの操作を許可しない。
    let mut path = match call.get("locations") {
        None | Some(Value::Null) => None,
        Some(locations) => match locations.as_array()?.as_slice() {
            [] => None,
            [location] => Some(nonblank(&location["path"])?),
            _ => return None,
        },
    };
    let mut commands = ["command", "CommandLine"]
        .into_iter()
        .filter_map(|key| raw.get(key));
    if kind == "execute" {
        let command = match commands.next()? {
            Value::Array(words) if !words.is_empty() => words
                .iter()
                .map(nonblank)
                .collect::<Option<Vec<_>>>()?
                .join(" "),
            value => nonblank(value)?.to_owned(),
        };
        let mut directory = None;
        for field in [
            &raw["cwd"],
            &raw["Cwd"],
            &raw["WorkingDirectory"],
            &call["cwd"],
        ] {
            if !field.is_null() {
                let path = nonblank(field)?;
                if directory.is_some_and(|d| d != path) {
                    return None;
                }
                directory = Some(path);
            }
        }
        let cwd = directory
            .map(|d| ShellOrigin::Directory(d.to_owned()))
            .unwrap_or_default();
        return commands
            .next()
            .is_none()
            .then_some(ToolIntent::Shell { command, cwd });
    }

    // 表示名からは推測しない。場所と入力が両方ある場合は一致を求める。
    if commands.next().is_some()
        || [
            "paths",
            "Paths",
            "files",
            "Files",
            "file_paths",
            "FilePaths",
        ]
        .iter()
        .any(|key| raw.get(*key).is_some())
    {
        return None;
    }
    for key in [
        "path",
        "Path",
        "file_path",
        "FilePath",
        "abs_path",
        "AbsPath",
        "TargetFile",
    ] {
        if let Some(value) = raw.get(key) {
            let candidate = nonblank(value)?;
            if let Some(existing) = path {
                let (left, existing_absolute) = comparison_key(existing, cwd)?;
                let (right, candidate_absolute) = comparison_key(candidate, cwd)?;
                if left != right {
                    return None;
                }
                if existing_absolute || !candidate_absolute {
                    continue;
                }
            }
            path = Some(candidate);
        }
    }
    let path = path?.to_owned();
    match kind {
        "search" => Some(ToolIntent::FileSearch { path }),
        "read" => Some(ToolIntent::FileRead { path }),
        "edit" | "write" => Some(ToolIntent::FileWrite { path }),
        "delete" => Some(ToolIntent::FileDelete { path }),
        // move は移動元と移動先の両方を単一の書き込みでは表せない。
        _ => None,
    }
}

// 同じセッションの未完了の呼び出しだけを、最終通知の順に保持する。
const MAX_TOOL_CALLS: usize = 128;
const TOOL_FIELDS: [&str; 4] = ["kind", "locations", "rawInput", "cwd"];

#[derive(Default)]
pub(super) struct ToolCalls(VecDeque<CachedCall>);

struct CachedCall {
    id: String,
    fields: Value,
    kind_conflict: bool,
}

impl ToolCalls {
    pub(super) fn observe(&mut self, update: &Value) {
        let Some(event @ ("tool_call" | "tool_call_update")) = update["sessionUpdate"].as_str()
        else {
            return;
        };
        let Some(id) = nonblank(&update["toolCallId"]) else {
            return;
        };
        let previous = self
            .0
            .iter()
            .position(|entry| entry.id == id)
            .and_then(|index| self.0.remove(index));
        if matches!(update["status"].as_str(), Some("completed" | "failed")) {
            return;
        }

        // 新しい開始通知では、同じ ID の古い入力を引き継がない。
        let mut entry = match previous {
            Some(entry) if event == "tool_call_update" => entry,
            _ => CachedCall {
                id: id.to_owned(),
                fields: json!({}),
                kind_conflict: false,
            },
        };
        let fields = &mut entry.fields;
        entry.kind_conflict |= !fields["kind"].is_null()
            && !update["kind"].is_null()
            && fields["kind"] != update["kind"];
        if !update["rawInput"]["cwd"].is_null() {
            fields["cwd"] = update["rawInput"]["cwd"].clone();
        }
        for key in TOOL_FIELDS {
            if !update[key].is_null() {
                fields[key] = update[key].clone();
            }
        }
        if self.0.len() == MAX_TOOL_CALLS {
            self.0.pop_front();
        }
        self.0.push_back(entry);
    }

    pub(super) fn permission(&self, cwd: Option<&str>, call: &mut Value) -> ToolIntent {
        let Some(id) = nonblank(&call["toolCallId"]) else {
            return ToolIntent::Other;
        };
        if let Some(entry) = self.0.iter().find(|entry| entry.id == id) {
            let fields = &entry.fields;
            if entry.kind_conflict
                || !fields["kind"].is_null()
                    && !call["kind"].is_null()
                    && fields["kind"] != call["kind"]
            {
                return ToolIntent::Other;
            }
            // rawInput は丸ごと置き換える。異なるコマンドの引数を混ぜない。
            for key in TOOL_FIELDS {
                if key == "cwd" && !call["rawInput"]["cwd"].is_null() {
                    continue;
                }
                if call[key].is_null() && !fields[key].is_null() {
                    call[key] = fields[key].clone();
                }
            }
        }
        intent_in(call, cwd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_calls_are_read_into_intents() {
        let call = |kind: &str, extra: Value| {
            let mut call = json!({ "toolCallId": "c1", "kind": kind });
            for (key, value) in extra.as_object().unwrap() {
                call[key] = value.clone();
            }
            intent_of(&call)
        };
        assert_eq!(
            call("execute", json!({ "rawInput": { "command": "git push" } })),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git push".into()
            }
        );
        assert_eq!(
            call(
                "execute",
                json!({ "rawInput": { "command": ["git", "status"] } })
            ),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git status".into()
            }
        );
        assert_eq!(
            call("edit", json!({ "locations": [{ "path": "src/a.rs" }] })),
            ToolIntent::FileWrite {
                path: "src/a.rs".into()
            }
        );
        assert_eq!(
            call("delete", json!({ "rawInput": { "path": "old.txt" } })),
            ToolIntent::FileDelete {
                path: "old.txt".into()
            }
        );
        // 読み取れない要求は、規則にかけずに人へ回す。
        assert_eq!(
            call("execute", json!({ "rawInput": {} })),
            ToolIntent::Other
        );
        assert_eq!(call("fetch", json!({})), ToolIntent::Other);
        assert_eq!(call("edit", json!({})), ToolIntent::Other);
    }

    #[test]
    fn agy_permissions_preserve_commands_and_file_operations() {
        for input in [json!("git status"), json!(["git", "status"])] {
            let call = json!({"kind":"execute", "title":"git status", "locations":[],
                "rawInput":{"CommandLine":input, "WaitMsBeforeAsync":100, "toolSummary":"status"}});
            assert_eq!(
                intent_of(&call),
                ToolIntent::Shell {
                    cwd: ShellOrigin::Session,
                    command: "git status".into()
                }
            );
        }
        for (kind, expected) in [
            ("read", ToolIntent::FileRead { path: "a".into() }),
            ("search", ToolIntent::FileSearch { path: "a".into() }),
            ("edit", ToolIntent::FileWrite { path: "a".into() }),
            ("write", ToolIntent::FileWrite { path: "a".into() }),
            ("delete", ToolIntent::FileDelete { path: "a".into() }),
        ] {
            assert_eq!(
                intent_of(&json!({"kind":kind,"rawInput":{"Path":"a"}})),
                expected
            );
        }
        for key in ["file_path", "abs_path", "FilePath", "AbsPath", "TargetFile"] {
            assert_eq!(
                intent_of(
                    &json!({"kind":"edit","locations":[{"path":"a"}],"rawInput":{(key):"a"}})
                ),
                ToolIntent::FileWrite { path: "a".into() }
            );
        }
    }

    fn test_cwd() -> &'static str {
        if Path::new("C:/work/repo").is_absolute() {
            "C:/work/repo"
        } else {
            "/work/repo"
        }
    }

    #[test]
    fn equivalent_paths_keep_the_first_spelling_at_equal_priority() {
        let read = |path: &str| ToolIntent::FileRead { path: path.into() };
        let relative = r"src\file";
        assert_eq!(
            intent_of(&json!({"kind":"read","locations":[{"path":relative}],
            "rawInput":{"Path":"src/file","file_path":"./src/tmp/../file"}})),
            read(relative)
        );
        let abs = format!("{}/src/file", test_cwd());
        assert_eq!(
            intent_of(&json!({"kind":"read","locations":[{"path":abs}],
            "rawInput":{"FilePath":format!("{}/./src/file",test_cwd())}})),
            read(&abs)
        );
        assert_eq!(
            intent_of(&json!({"kind":"read","rawInput":{"TargetFile":r".\src\file"}})),
            read(r".\src\file")
        );
        let win = r"\\?\C:\work\repo\file";
        let plain = "c:/work/repo/file";
        let expected = if workspace_path_key(win) == workspace_path_key(plain) {
            read(win)
        } else {
            ToolIntent::Other
        };
        assert_eq!(
            intent_of(&json!({"kind":"read","locations":[{"path":win}],"rawInput":{"path":plain}})),
            expected
        );
    }

    #[test]
    fn cached_permissions_prefer_absolute_paths_only_with_matching_cwd() {
        let cwd = test_cwd();
        let abs = format!("{cwd}/file");
        let relative = r".\src\..\file";
        for (location, input) in [(relative, abs.as_str()), (abs.as_str(), relative)] {
            let mut calls = ToolCalls::default();
            calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"edit","locations":[{"path":location}]}));
            let mut call =
                json!({"toolCallId":"a","rawInput":{"AbsPath":input,"TargetFile":"file"}});
            assert_eq!(
                calls.permission(Some(cwd), &mut call),
                ToolIntent::FileWrite { path: abs.clone() }
            );
            assert_eq!(intent_of(&call), ToolIntent::Other);
        }
    }

    #[test]
    fn conflicting_or_above_root_paths_are_ambiguous() {
        let cwd = test_cwd();
        let abs = format!("{cwd}/file");
        for input in ["other", "../file", "../../../work/repo/file", "file\u{0}"] {
            assert_eq!(
                intent_in(
                    &json!({"kind":"read","locations":[{"path":abs}],"rawInput":{"path":input}}),
                    Some(cwd)
                ),
                ToolIntent::Other
            );
        }
        assert_eq!(
            intent_in(
                &json!({"kind":"read","rawInput":{"path":"src/file","FilePath":"src/other"}}),
                Some(cwd)
            ),
            ToolIntent::Other
        );
    }

    #[test]
    fn invalid_or_ambiguous_permissions_stay_unreadable() {
        for bad in [
            json!(""),
            json!(" \t"),
            json!(null),
            json!(2),
            json!([]),
            json!(["git", 1]),
            json!(["git", " "]),
        ] {
            for key in ["command", "CommandLine"] {
                assert_eq!(
                    intent_of(
                        &json!({"kind":"execute","title":"git status","rawInput":{(key):bad}})
                    ),
                    ToolIntent::Other
                );
            }
            assert_eq!(
                intent_of(
                    &json!({"kind":"read","locations":[{"path":"a"}],"rawInput":{"Path":bad}})
                ),
                ToolIntent::Other
            );
        }
        for call in [
            json!({"kind":"execute","rawInput":{"command":"git status","CommandLine":"git push"}}),
            json!({"kind":"fetch","rawInput":{"CommandLine":"git status","Path":"a"}}),
            json!({"kind":"read","rawInput":{"Path":"a","CommandLine":"git push"}}),
            json!({"kind":"edit","locations":[{"path":"a"},{"path":"b"}]}),
            json!({"kind":"delete","locations":[{"path":"a"}],"rawInput":{"Path":"b"}}),
            json!({"kind":"edit","locations":[{"path":"a"}],"rawInput":[{"Path":"b"}]}),
            json!({"kind":"edit","locations":[{"path":"a"}],"rawInput":{"Paths":["a","b"]}}),
            json!({"kind":"read","locations":{},"rawInput":{"Path":"a"}}),
            json!({"kind":"move","rawInput":{"Path":"a","Destination":"b"}}),
        ] {
            assert_eq!(intent_of(&call), ToolIntent::Other, "{call}");
        }
    }

    #[test]
    fn optional_tool_fields_can_be_null_but_not_malformed() {
        assert_eq!(
            intent_of(
                &json!({"kind":"execute","locations":null,"rawInput":{"CommandLine":"git status"}})
            ),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git status".into()
            }
        );
        for (kind, expected) in [
            ("read", ToolIntent::FileRead { path: "a".into() }),
            ("edit", ToolIntent::FileWrite { path: "a".into() }),
        ] {
            let mut call = json!({"kind":kind,"locations":[{"path":"a"}],"rawInput":null});
            assert_eq!(intent_of(&call), expected);
            for bad in [json!([]), json!("str")] {
                call["rawInput"] = bad;
                assert_eq!(intent_of(&call), ToolIntent::Other);
            }
        }
        assert_eq!(
            intent_of(
                &json!({"kind":"execute","locations":{},"rawInput":{"CommandLine":"git status"}})
            ),
            ToolIntent::Other
        );
    }

    #[test]
    fn permission_directory_belongs_to_one_call() {
        let mut calls = ToolCalls::default();
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"execute","rawInput":{"command":"pwd","cwd":"src"}}));
        for (id, raw, expected) in [
            (
                "a",
                json!({"command":"pwd"}),
                ShellOrigin::Directory("src".into()),
            ),
            (
                "a",
                json!({"command":"pwd","cwd":"lib"}),
                ShellOrigin::Directory("lib".into()),
            ),
            ("b", json!({"command":"pwd"}), ShellOrigin::Session),
        ] {
            let mut request = json!({"toolCallId":id,"kind":"execute","rawInput":raw});
            assert_eq!(
                calls.permission(None, &mut request),
                ToolIntent::Shell {
                    command: "pwd".into(),
                    cwd: expected
                }
            );
        }
        for bad in [json!(""), json!([])] {
            assert_eq!(
                intent_of(&json!({"kind":"execute","rawInput":{"command":"pwd","cwd":bad}})),
                ToolIntent::Other
            );
        }
    }

    #[test]
    fn permissions_use_only_missing_fields_from_the_matching_call() {
        let mut calls = ToolCalls::default();
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"execute","rawInput":{"CommandLine":"git status"}}));
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"b","kind":"read"}));
        calls.observe(&json!({"sessionUpdate":"tool_call_update","toolCallId":"b","kind":null,"locations":[{"path":"a"}]}));
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"b","locations":null})),
            ToolIntent::FileRead { path: "a".into() }
        );
        for mut call in [
            json!({"toolCallId":"a"}),
            json!({"toolCallId":"a","kind":null}),
        ] {
            call["rawInput"] = json!({"CommandLine":"git push"});
            assert_eq!(
                calls.permission(None, &mut call),
                ToolIntent::Shell {
                    cwd: ShellOrigin::Session,
                    command: "git push".into()
                }
            );
        }
        let mut call = json!({"toolCallId":"a","rawInput":null});
        assert_eq!(
            calls.permission(None, &mut call),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git status".into()
            }
        );
        assert_eq!(call["rawInput"]["CommandLine"], "git status");
        for mut bad in [
            json!({"toolCallId":"a","kind":"read","rawInput":{"Path":"a"}}),
            json!({"toolCallId":"a","rawInput":{}}),
            json!({"toolCallId":"a","rawInput":[]}),
            json!({"toolCallId":"b","rawInput":{"Path":"b"}}),
            json!({"toolCallId":"c","rawInput":{"CommandLine":"git status"}}),
            json!({"toolCallId":" ","kind":"read","rawInput":{"Path":"a"}}),
            json!({"kind":"read","rawInput":{"Path":"a"}}),
        ] {
            assert_eq!(calls.permission(None, &mut bad), ToolIntent::Other);
        }
        calls.observe(&json!({"sessionUpdate":"tool_call_update","toolCallId":"b","kind":"edit"}));
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"b","kind":"edit"})),
            ToolIntent::Other
        );
    }

    #[test]
    fn finished_reused_and_evicted_calls_do_not_supply_stale_inputs() {
        let mut calls = ToolCalls::default();
        let start = json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"read","rawInput":{"Path":"a"}});
        for status in ["completed", "failed"] {
            calls.observe(&start);
            calls.observe(
                &json!({"sessionUpdate":"tool_call_update","toolCallId":"a","status":status}),
            );
            assert_eq!(
                calls.permission(None, &mut json!({"toolCallId":"a"})),
                ToolIntent::Other
            );
        }
        calls.observe(&start);
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"edit"}));
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"a"})),
            ToolIntent::Other
        );
        calls.observe(&start);
        for i in 0..MAX_TOOL_CALLS {
            calls.observe(
                &json!({"sessionUpdate":"tool_call","toolCallId":i.to_string(),"kind":"read"}),
            );
        }
        assert_eq!(calls.0.len(), MAX_TOOL_CALLS);
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"a"})),
            ToolIntent::Other
        );
    }
}
