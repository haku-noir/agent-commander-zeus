//! 利用者が保存した指示だけを、会話記録とは別に各ターンに添える。
use crate::{error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/instructions/global",
            get(|State(s): State<AppState>| async move { read(&s, None) }).post(
                |State(s): State<AppState>, Json(req): Json<Change>| async move {
                    save(&s, None, req)
                },
            ),
        )
        .route(
            "/api/instructions/projects/{id}",
            get(
                |State(s): State<AppState>, Path(id): Path<String>| async move {
                    read(&s, Some(&id))
                },
            )
            .post(
                |State(s): State<AppState>, Path(id): Path<String>, Json(req): Json<Change>| async move {
                    save(&s, Some(&id), req)
                },
            ),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    body: String,
    revision: i64,
}

fn read(state: &AppState, project: Option<&str>) -> Result<Json<Value>, ApiError> {
    let store = state.store();
    if let Some(id) = project {
        store.get_project(id)?;
    }
    let current = store.saved_instruction(project)?;
    Ok(Json(
        json!({"body":current.body,"revision":current.revision}),
    ))
}

fn save(state: &AppState, project: Option<&str>, req: Change) -> Result<Json<Value>, ApiError> {
    let body = req.body.trim();
    if req.revision < 0 || body.len() > 4096 || body.contains('\0') {
        return Err(ApiError::bad_request(
            "指示は NUL を含まない 4096 バイト以内の文章にしてください",
        ));
    }
    let store = state.store();
    if let Some(id) = project {
        store.get_project(id)?;
    }
    if !store.set_instruction(project, body, req.revision)? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "instruction_changed",
            "別の画面で変更されました。読み直してください",
        ));
    }
    Ok(Json(json!({"body":body,"revision":req.revision+1})))
}

pub fn apply(state: &AppState, thread_id: &str, text: &mut String) -> Result<(), ApiError> {
    let store = state.store();
    let thread = store.get_thread(thread_id)?;
    let global = store.saved_instruction(None)?;
    let project = store.saved_instruction(Some(&thread.project_id))?;
    let role = store.linked_template(thread_id)?;
    if global.revision == 0 && project.revision == 0 && role.is_none() {
        return Ok(());
    }
    text.push_str("\n\n---\n（ACZ の保存指示。以前の保存指示は無効です。作業場所の AGENTS.md・CLAUDE.md と今回の依頼を優先し、両立する範囲で以下を適用してください。保存指示同士ではプロジェクトを優先します。空欄は指定なしです。）");
    text.push_str("\n【全体】\n");
    text.push_str(&global.body);
    text.push_str("\n【このプロジェクト】\n");
    text.push_str(&project.body);
    if let Some((t, peers)) = role {
        let mut body = t.fields.instruction;
        for (slot, id) in &peers {
            body = body.replace(&format!("{{{{peer:{slot}}}}}"), id);
        }
        text.push_str(&format!(
            "\n【このスレッドの役割（{}）】\n{body}",
            t.fields.name
        ));
        if !peers.is_empty() {
            text.push_str("\n【相方のスレッド】");
            for (slot, id) in peers {
                text.push_str(&format!("\n{slot}: {id}"));
            }
        }
    }
    Ok(())
}
