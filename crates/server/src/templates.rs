use crate::{AppState, ServerEvent, api, config, error::ApiError, threads};
use acz_core_domain::{NewProject, TemplateFields};
use acz_storage::StoreError;
use axum::{
    Json, Router,
    extract::{FromRequest, Path, Request, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/templates", get(list))
        .route("/api/templates/launch", post(launch))
        .route("/api/threads/{thread_id}/template", put(attach))
}

struct Input<T>(T);
impl<T: DeserializeOwned> FromRequest<AppState> for Input<T> {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &AppState) -> Result<Self, ApiError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(t)| Self(t))
            .map_err(|_| ApiError::bad_request("入力の項目または形式が正しくありません"))
    }
}

async fn list(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = s.store();
    Ok(Json(json!({"templates":db.templates()?,"sets":db.sets()?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    cwd: String,
    template_id: Option<String>,
    set_id: Option<String>,
}

async fn launch(
    State(s): State<AppState>,
    Input(body): Input<Launch>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if body.template_id.is_some() == body.set_id.is_some() {
        return Err(ApiError::bad_request(
            "テンプレートか構成セットの一方を指定してください",
        ));
    }
    let cwd = api::existing_dir(&body.cwd)?;
    let profiles = s.profiles.resolve(Some(cwd)).profiles;
    let project = NewProject {
        name: cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| body.cwd.clone()),
        root_path: body.cwd.clone(),
        config_json: json!({}),
    };
    let resolve = |t: &TemplateFields| {
        let Some(profile) = &t.profile else {
            return Ok(json!({
                "provider": s.providers.default_provider(),
                "model": null, "effort": null, "profile": null
            }));
        };
        let choice = config::resolve_launch(&profiles, Some(profile), None, None)
            .map_err(|_| StoreError::InvalidTemplate)?;
        if !s.providers.contains(&choice.provider) {
            return Err(StoreError::InvalidTemplate);
        }
        Ok(json!({
            "provider": choice.provider, "model": choice.model,
            "effort": choice.effort, "profile": profile
        }))
    };
    let created = s
        .store()
        .launch_templates(project, body.template_id, body.set_id, resolve)?;
    for thread in &created {
        s.publish(ServerEvent::ThreadCreated {
            thread_id: thread.thread_id.clone(),
        });
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "threads": threads::thread_views(&s, &created),
            "primary_thread_id": created[0].thread_id,
        })),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attach {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    template_id: Option<String>,
}

async fn attach(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Input(body): Input<Attach>,
) -> Result<Json<Value>, ApiError> {
    let thread = s
        .store()
        .attach_template(&id, body.template_id.as_deref())?;
    s.publish_status(&id);
    Ok(Json(json!({"thread": threads::thread_view(&s, &thread)})))
}
