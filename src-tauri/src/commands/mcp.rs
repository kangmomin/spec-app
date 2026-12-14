use std::sync::Arc;

use serde::Serialize;
use spec_core::AppError;
use tauri::{AppHandle, Emitter, State};

use crate::mcp::{McpState, McpStatus, Notify};

pub const DOCS_CHANGED_EVENT: &str = "docs-changed";

#[derive(Clone, Serialize)]
struct DocsChanged {
    paths: Vec<String>,
}

// Why: AI가 바꾼 문서를 화면이 바로 다시 읽게 한다. paths가 비어 있으면 화면은 무엇이 바뀌었는지 모른다고 보고 전체를 다시 읽는다.
pub fn docs_changed_notifier(app: AppHandle) -> Notify {
    Arc::new(move |paths| {
        let _ = app.emit(DOCS_CHANGED_EVENT, DocsChanged { paths });
    })
}

#[tauri::command]
pub async fn get_mcp_status(mcp: State<'_, McpState>) -> Result<McpStatus, AppError> {
    Ok(mcp.status().await)
}

#[tauri::command]
pub async fn set_mcp_enabled(mcp: State<'_, McpState>, enabled: bool, port: Option<i64>) -> Result<McpStatus, AppError> {
    mcp.set_enabled(enabled, port).await
}
