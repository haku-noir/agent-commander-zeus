//! リポジトリの公開の区分と、pushの方針。エージェントは、どれも呼べない。

use acz_rules::{Audience, PushPolicy};
use acz_store::{Operation, RepositoryChange, RepositoryRow};
use acz_workspace_git::is_ref_name;
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, patch};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;
use crate::desk::works::Work;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/repositories", get(list))
        .route("/api/v1/repositories/{repository}", patch(change))
        .route("/api/v1/works", get(works))
}

#[derive(Serialize)]
struct All {
    repositories: Vec<RepositoryRow>,
}

async fn list(screen: Screen) -> Result<Json<All>, Refused> {
    let read = move || screen.desk.read(|reader| reader.repositories());
    let repositories = blocking(read).await??;
    Ok(Json(All { repositories }))
}

#[derive(Serialize)]
struct Works {
    works: Vec<Work>,
}

/// 長くかかる仕事の様子。新しい順。
async fn works(screen: Screen) -> Json<Works> {
    let works = screen.desk.works.all();
    Json(Works { works })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    /// `public`、`private`、`local`
    audience: Option<String>,
    /// `deny`、`listed`、`confirm`
    push_policy: Option<String>,
    /// `listed` のとき、送ってよいブランチとタグ。`refs/heads/main` のように、名前の全体。
    push_refs: Option<Vec<String>>,
}

fn audience(name: &str) -> Result<Audience, Refused> {
    Ok(match name {
        "public" => Audience::Public,
        "private" => Audience::Private,
        "local" => Audience::Local,
        _ => return Err(Refused::invalid("その公開の区分はない")),
    })
}

fn policy(name: Option<&str>, refs: Option<Vec<String>>) -> Result<Option<PushPolicy>, Refused> {
    let of = |name: &str| name.starts_with("refs/heads/") || name.starts_with("refs/tags/");
    Ok(Some(match (name, refs) {
        (None, None) => return Ok(None),
        (Some("deny"), None) => PushPolicy::Deny,
        (Some("confirm"), None) => PushPolicy::Confirm,
        (Some("listed"), Some(mut refs)) if !refs.is_empty() => {
            if !refs.iter().all(|name| of(name) && is_ref_name(name)) {
                let say = "ブランチとタグは、`refs/heads/main` のように、名前の全体で書く";
                return Err(Refused::invalid(say));
            }
            refs.sort();
            refs.dedup();
            PushPolicy::Listed(refs)
        }
        (Some("listed"), _) => return Err(Refused::invalid("`listed` には、`push_refs` が要る")),
        (_, Some(_)) => return Err(Refused::invalid("`push_refs` は、`listed` のときだけ書く")),
        _ => return Err(Refused::invalid("そのpushの方針はない")),
    }))
}

/// 公開の区分と、pushの方針を決める。
async fn change(
    screen: Screen,
    Path(repository): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let input = json!({ "repository": repository, "audience": ask.audience,
                        "push_policy": ask.push_policy, "push_refs": ask.push_refs });
    let change = RepositoryChange {
        audience: ask.audience.as_deref().map(audience).transpose()?,
        policy: policy(ask.push_policy.as_deref(), ask.push_refs)?,
    };
    let work = move || {
        let operation = Operation {
            id,
            name: "repository",
            caller: &screen.caller(),
            input: &input,
        };
        let save = |writer: &mut acz_store::Writer| {
            writer.change_repository(&operation, &repository, &change)
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        // 許しが終わることもある
        for change in [Change::Repositories, Change::Workspaces, Change::Approvals] {
            screen.desk.changes.tell(change);
        }
        Ok(Json(done.into()))
    };
    blocking(work).await?
}
