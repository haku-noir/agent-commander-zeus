//! 道具の分類の口。決めるのは、画面からだけ（12章）。エージェントは、どれも呼べない。

use std::collections::BTreeMap;

use acz_store::{Operation, Writer};
use acz_tool_rules::mcp_key;
use axum::Router;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

/// 道具の鍵の長さ
const LONGEST: usize = 500;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/tool-classes", get(list).put(set))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Class {
    Read,
    External,
}

impl Class {
    fn of(external: bool) -> Self {
        match external {
            true => Self::External,
            false => Self::Read,
        }
    }

    fn external(self) -> bool {
        matches!(self, Self::External)
    }
}

#[derive(Serialize)]
struct Tool {
    /// 分類を決めるときに渡す鍵
    tool: String,
    server: String,
    name: String,
    class: Option<Class>,
}

#[derive(Serialize)]
struct All {
    /// 分類したものと、許可を尋ねたことのあるもの。鍵の順
    tools: Vec<Tool>,
}

async fn list(screen: Screen) -> Result<Json<All>, Refused> {
    let read = move || {
        screen
            .desk
            .read(|reader| Ok((reader.asked_tools()?, reader.tool_classes()?)))
    };
    let (asked, classes) = blocking(read).await??;
    let mut all = BTreeMap::new();
    for (server, name) in asked {
        all.insert(mcp_key(&server, &name), (server, name, None));
    }
    for (key, external) in classes {
        // 鍵のサーバーの名前は、`%` と `/` を置き換えてある（[`mcp_key`]）
        let (server, name) = key.split_once('/').unwrap_or(("", &key));
        let server = server.replace("%2F", "/").replace("%25", "%");
        let name = name.to_owned();
        all.insert(key, (server, name, Some(Class::of(external))));
    }
    let tools = all.into_iter().map(|(tool, (server, name, class))| Tool {
        tool,
        server,
        name,
        class,
    });
    Ok(Json(All {
        tools: tools.collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    operation: String,
    tool: String,
    class: Class,
    /// 見ていた分類。まだなければ `null`。項目そのものは省けない
    #[serde(deserialize_with = "Option::deserialize")]
    seen: Option<Class>,
}

async fn set(screen: Screen, Body(ask): Body<Set>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    if !ask.tool.contains('/') || ask.tool.len() > LONGEST {
        return Err(Refused::invalid("道具は、一覧の `tool` で書く"));
    }
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "tool": ask.tool, "class": ask.class, "seen": ask.seen });
        let operation = Operation {
            id,
            name: "tool_class",
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| {
            let seen = ask.seen.map(Class::external);
            writer.set_tool_class(&operation, &ask.tool, ask.class.external(), seen)
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.tell(Change::Settings);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}
