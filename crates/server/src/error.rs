use acz_storage::{ApprovalConflict, StoreError};
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

/// API のエラー応答。本文は `{"error": <識別子>, "message": <説明>, ...}`。
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: Value,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: json!({ "error": code, "message": message.into() }),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match &err {
            StoreError::InvalidTemplate => {
                Self::bad_request("役割、構成、またはプロファイルの指定を確認してください")
            }
            StoreError::ThreadArchived => Self::new(
                StatusCode::CONFLICT,
                "thread_archived",
                "保管済みのスレッドです",
            ),
            StoreError::NotFound { .. } => Self::not_found(err.to_string()),
            StoreError::Approval(ApprovalConflict::AlreadyResolved { state, resolved_by }) => {
                Self {
                    status: StatusCode::CONFLICT,
                    body: json!({
                        "error": "already_resolved",
                        "message": err.to_string(),
                        "state": state.as_str(),
                        "resolved_by": resolved_by,
                    }),
                }
            }
            StoreError::Approval(ApprovalConflict::VersionMismatch { current, .. }) => Self {
                status: StatusCode::CONFLICT,
                body: json!({
                    "error": "version_mismatch",
                    "message": err.to_string(),
                    "current_version": current,
                }),
            },
            _ => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "保存層でエラーが起きました",
            ),
        }
    }
}
