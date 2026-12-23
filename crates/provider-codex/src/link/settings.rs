//! 起動の設定。利用者の設定に頼らず毎回渡し、効いていることを確かめる（11 章）。

use std::collections::HashSet;
use std::path::Path;

use acz_os_platform::workspace_path_key;
use acz_provider_traits::link::OpenSpec;
use serde_json::{Value, json};

/// Codex に元から付いている、アプリの道具の MCP。許可は `apps` の設定で決まる。
pub(super) const APPS: &str = "codex_apps";

/// 引数に書く、設定の場所の一部。引用の書き方がないので、そのまま書ける名前だけを受ける。
fn plain(name: &str) -> Result<&str, String> {
    let odd = |c: char| c.is_whitespace() || c.is_control() || ".=\"'[]{}#".contains(c);
    match name.is_empty() || name.contains(odd) {
        true => Err(format!("MCP の名前を設定に書けません: {name}")),
        false => Ok(name),
    }
}

/// 利用者の設定にある MCP のうち、動くもの。許可の設定を上書きするために、名前だけを覚える。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Server {
    name: String,
    /// 審査役を決めている。
    reviewer: bool,
    /// 道具ごとの上書き。名前、許可の決め方があるか、審査役があるか。
    tools: Vec<(String, bool, bool)>,
}

/// 効いている設定から、動く MCP を選ぶ。中身は、誤りの文にも入れない。
pub(super) fn servers(config: &Value) -> Result<Vec<Server>, String> {
    let mut found = Vec::new();
    for (name, server) in config["mcp_servers"].as_object().into_iter().flatten() {
        if server["enabled"] == false {
            continue;
        }
        let tools = server["tools"].as_object().into_iter().flatten();
        let mut own = Vec::new();
        for (tool, body) in tools {
            let mode = !body["approval_mode"].is_null();
            let reviewer = !body["approvals_reviewer"].is_null();
            if mode || reviewer {
                own.push((plain(tool)?.to_string(), mode, reviewer));
            }
        }
        found.push(Server {
            name: plain(name)?.to_string(),
            reviewer: !server["approvals_reviewer"].is_null(),
            tools: own,
        });
    }
    Ok(found)
}

impl Server {
    /// 必ず利用者に尋ねる設定。ない欄は、版によって知らないと言われるので、あるときだけ渡す。
    fn settings(&self) -> Vec<String> {
        let place = format!("mcp_servers.{}", self.name);
        let mut settings = vec![format!("{place}.default_tools_approval_mode=\"prompt\"")];
        if self.reviewer {
            settings.push(format!("{place}.approvals_reviewer=\"user\""));
        }
        for (tool, mode, reviewer) in &self.tools {
            if *mode {
                settings.push(format!("{place}.tools.{tool}.approval_mode=\"prompt\""));
            }
            if *reviewer {
                settings.push(format!("{place}.tools.{tool}.approvals_reviewer=\"user\""));
            }
        }
        settings
    }
}

fn search(spec: &OpenSpec) -> &'static str {
    match spec.web_search {
        true => "cached",
        false => "disabled",
    }
}

/// 起動の引数。環境変数は名前だけを書き、値は書かない。
///
/// `servers` は、先に調べた MCP。調べるときは空。
pub(super) fn args(spec: &OpenSpec, servers: &[Server]) -> Vec<String> {
    // JSON の文字列と配列は、TOML でも同じ意味になる。
    let text = |value: &str| json!(value).to_string();
    let filters: Vec<String> = spec
        .env
        .iter()
        .map(|(name, _)| format!("{}=\"include\"", text(name)))
        .collect();
    let writable: Vec<String> = spec
        .writable
        .iter()
        .map(|path| text(&path.to_string_lossy()))
        .collect();
    let mut settings = vec![
        format!("web_search={}", text(search(spec))),
        "features.view_image=false".into(),
        // プラグインの MCP は、動き出すまで名前が分からず、尋ねる設定にできない。
        "features.plugins=false".into(),
        "shell_environment_policy.inherit=\"all\"".into(),
        "shell_environment_policy.ignore_default_excludes=true".into(),
        format!("shell_environment_policy.filters={{{}}}", filters.join(",")),
        // 渡さないと、利用者の設定にある場所と通信が許される。
        format!(
            "sandbox_workspace_write.writable_roots=[{}]",
            writable.join(",")
        ),
        "sandbox_workspace_write.network_access=false".into(),
        "apps._default.default_tools_approval_mode=\"prompt\"".into(),
        "apps._default.approvals_reviewer=\"user\"".into(),
    ];
    settings.extend(servers.iter().flat_map(Server::settings));
    let mut args = vec!["app-server".to_string(), "--stdio".into()];
    for setting in settings {
        args.extend(["-c".into(), setting]);
    }
    args
}

/// 会話を開くときに渡す値。
pub(super) fn thread_params(spec: &OpenSpec) -> Value {
    let mut params = json!({
        "cwd": spec.cwd,
        "approvalPolicy": "untrusted",
        "sandbox": "workspace-write",
        // 審査を、自動の審査役に回さない。
        "approvalsReviewer": "user",
    });
    if let Some(model) = &spec.model {
        params["model"] = json!(model);
    }
    if let Some(instructions) = &spec.instructions {
        params["developerInstructions"] = json!(instructions);
    }
    params
}

/// 道具ごとの上書きも含めて、必ず問い合わせる設定か。
fn asks_always(server: &Value, inherited: bool) -> bool {
    let mode = &server["default_tools_approval_mode"];
    let prompt = |mode: &Value| mode == "prompt" || mode.is_null();
    let tools = server["tools"].as_object().into_iter().flatten();
    (mode == "prompt" || inherited && mode.is_null())
        && tools
            .into_iter()
            .all(|(_, tool)| prompt(&tool["approval_mode"]) && by_user(&tool["approvals_reviewer"]))
        && by_user(&server["approvals_reviewer"])
}

fn by_user(reviewer: &Value) -> bool {
    reviewer.is_null() || reviewer == "user"
}

/// 効いている設定を照らす。返すのは、必ず問い合わせると確かめた MCP の名前。
pub(super) fn check_config(config: &Value, spec: &OpenSpec) -> Result<HashSet<String>, String> {
    let same = |place: &str, found: &Value, want: Value| match *found == want {
        true => Ok(()),
        false => Err(format!("{place} が {want} になっていません（{found}）")),
    };
    same("web_search", &config["web_search"], json!(search(spec)))?;
    for name in ["view_image", "plugins"] {
        let found = &config["features"][name];
        same(&format!("features.{name}"), found, json!(false))?;
    }
    let policy = &config["shell_environment_policy"];
    same("環境変数の inherit", &policy["inherit"], json!("all"))?;
    same(
        "環境変数の ignore_default_excludes",
        &policy["ignore_default_excludes"],
        json!(true),
    )?;
    let filters: serde_json::Map<String, Value> = spec
        .env
        .iter()
        .map(|(name, _)| (name.to_string(), json!("include")))
        .collect();
    same("環境変数の filters", &policy["filters"], json!(filters))?;

    let off = |server: &Value| server["enabled"] == false;
    let apps = &config["apps"];
    let mut covered = HashSet::from([APPS.to_string()]);
    if !asks_always(&apps["_default"], false) {
        return Err("アプリの道具が、問い合わせる設定になっていません".into());
    }
    for (name, app) in apps.as_object().into_iter().flatten() {
        if name != "_default" && !off(app) && !asks_always(app, true) {
            return Err(format!(
                "アプリ {name} が、問い合わせる設定になっていません"
            ));
        }
    }
    for (name, server) in config["mcp_servers"].as_object().into_iter().flatten() {
        if off(server) {
            continue;
        }
        if !asks_always(server, false) {
            return Err(format!("MCP {name} が、問い合わせる設定になっていません"));
        }
        covered.insert(name.clone());
    }
    Ok(covered)
}

/// 会話を開いた返事に出る、効いている値を照らす。
pub(super) fn check_thread(started: &Value, spec: &OpenSpec) -> Result<(), String> {
    let same = |place: &str, found: &Value, want: &str| match found == want {
        true => Ok(()),
        false => Err(format!("{place} が {want} になっていません（{found}）")),
    };
    same("approvalPolicy", &started["approvalPolicy"], "untrusted")?;
    same("approvalsReviewer", &started["approvalsReviewer"], "user")?;
    let sandbox = &started["sandbox"];
    same("sandbox", &sandbox["type"], "workspaceWrite")?;
    if sandbox["networkAccess"] != false {
        return Err("囲いの中から、外へ通信できる設定になっています".into());
    }
    let key = |path: &str| workspace_path_key(path);
    let allowed: HashSet<String> = spec
        .writable
        .iter()
        .map(|path: &std::path::PathBuf| key(&Path::to_string_lossy(path)))
        .collect();
    let roots: Option<HashSet<String>> = sandbox["writableRoots"]
        .as_array()
        .and_then(|roots| roots.iter().map(|r| r.as_str().map(key)).collect());
    match roots {
        Some(roots) if roots == allowed => Ok(()),
        _ => Err(format!(
            "囲いの中から書ける場所が、渡したものと違います（{}）",
            sandbox["writableRoots"]
        )),
    }
}
