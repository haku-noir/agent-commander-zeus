//! コマンド実行の承認モード。
//!
//! ツールの規則の結論を、どこまで確認なしで通すかを、利用者が画面から選ぶ。
//! 対象はツールの実行許可だけ。選んだ値は、アプリのデータ領域に残す。
//! 読み替えの決まりは `acz_tool_rules::verdict_under` にある。

use std::path::PathBuf;
use std::sync::Mutex;

use acz_tool_rules::ApprovalMode;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::{AppState, ServerEvent};

const FILE_NAME: &str = "approval-mode.json";

/// いまの承認モードと、その置き場所。
pub struct ApprovalModeHub {
    mode: Mutex<ApprovalMode>,
    /// 画面から切り替えた値を残すフォルダ。無ければ、残さない。
    state_dir: Option<PathBuf>,
}

impl Default for ApprovalModeHub {
    fn default() -> Self {
        Self::new(ApprovalMode::Default, None)
    }
}

impl ApprovalModeHub {
    /// `initial` は、設定に書かれた値。画面から切り替えた値が残っていれば、そちらを使う。
    pub fn new(initial: ApprovalMode, state_dir: Option<PathBuf>) -> Self {
        let saved = state_dir
            .as_ref()
            .and_then(|dir| std::fs::read_to_string(dir.join(FILE_NAME)).ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value["mode"].as_str().and_then(ApprovalMode::parse));
        Self {
            mode: Mutex::new(saved.unwrap_or(initial)),
            state_dir,
        }
    }

    pub fn get(&self) -> ApprovalMode {
        *self.mode.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn set(&self, mode: ApprovalMode) {
        *self.mode.lock().unwrap_or_else(|p| p.into_inner()) = mode;
        if let Some(dir) = &self.state_dir
            && std::fs::create_dir_all(dir).is_ok()
        {
            let _ = std::fs::write(
                dir.join(FILE_NAME),
                json!({ "mode": mode.as_str() }).to_string(),
            );
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new().route("/api/approval-mode", get(read).post(write))
}

fn view(mode: ApprovalMode) -> Value {
    json!({
        "mode": mode.as_str(),
        "modes": ApprovalMode::ALL.map(ApprovalMode::as_str),
        // 「auto」で、確認せずに通す規則。
        "auto_rules": acz_tool_rules::AUTO_RULES,
    })
}

async fn read(State(state): State<AppState>) -> Json<Value> {
    Json(view(state.approval_mode.get()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeBody {
    mode: String,
}

/// 承認モードを切り替える。次の許可の要求から効く。すでに出ている確認は、そのまま残る。
async fn write(
    State(state): State<AppState>,
    Json(body): Json<ModeBody>,
) -> Result<Json<Value>, ApiError> {
    let mode = ApprovalMode::parse(&body.mode)
        .ok_or_else(|| ApiError::bad_request("承認モードの値が正しくありません"))?;
    state.approval_mode.set(mode);
    state.publish(ServerEvent::ApprovalMode {
        mode: mode.as_str().to_string(),
    });
    Ok(Json(view(mode)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_choice_wins_over_the_configured_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let hub = ApprovalModeHub::new(ApprovalMode::Auto, Some(root.clone()));
        assert_eq!(
            hub.get(),
            ApprovalMode::Auto,
            "残した値が無ければ、設定の値"
        );
        for mode in [ApprovalMode::RequestReview, ApprovalMode::FullAccess] {
            hub.set(mode);
            assert_eq!(
                ApprovalModeHub::new(ApprovalMode::Auto, Some(root.clone())).get(),
                mode
            );
        }
        // 読めない中身は、無いものとして扱う。
        std::fs::write(root.join(FILE_NAME), "{\"mode\": \"yolo\"}").unwrap();
        assert_eq!(
            ApprovalModeHub::new(ApprovalMode::Default, Some(root)).get(),
            ApprovalMode::Default
        );
        // 置き場所が無ければ、その場だけで切り替わる。
        let plain = ApprovalModeHub::default();
        plain.set(ApprovalMode::Turbo);
        assert_eq!(plain.get(), ApprovalMode::Turbo);
    }
}
