use spec_core::AppError;
use spec_core::author::{self, Author, AuthorSources};
use spec_core::project::ProjectCtx;
use spec_core::vcs::record::{self, RecordInfo, StatusInfo};
use tauri::{AppHandle, State};

use super::sync::linked_manager;
use super::{AppPaths, ProjectState, blocking, with_project};
use crate::sync::SyncRecordInfo;

// Why: 연결된 프로젝트의 기록 상태·기록은 서버가 출처다(로컬 Git은 서버 HEAD를 받기만 한다).
#[tauri::command]
pub async fn get_status(app: AppHandle, state: State<'_, ProjectState>) -> Result<StatusInfo, AppError> {
    match linked_manager(&app, &state).await? {
        Some(manager) => manager.get_status().await,
        None => with_project(&state, record::get_status).await,
    }
}

// Why: 화면과 MCP가 같은 작성자 조회 순서(프로젝트 Git 설정 → 앱 설정 → 전역 Git 설정)로 기록해야 한다.
pub(crate) fn record_with_author(ctx: &ProjectCtx, sources: &AuthorSources, reason: &str) -> Result<RecordInfo, AppError> {
    let author = author::lookup_author(Some(ctx.root()), sources);
    record::record_changes(ctx, reason, author.as_ref())
}

#[tauri::command]
pub async fn record_changes(
    app: AppHandle,
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    reason: String,
) -> Result<SyncRecordInfo, AppError> {
    if let Some(manager) = linked_manager(&app, &state).await? {
        return manager.record_changes(&reason).await;
    }
    let config_dir = paths.config_dir.clone();
    let info = with_project(&state, move |ctx| record_with_author(ctx, &AppPaths { config_dir }.author_sources(), &reason)).await?;
    Ok(SyncRecordInfo { commit_id: info.commit_id, file_count: info.file_count, skipped: Vec::new() })
}

#[tauri::command]
pub async fn get_author(state: State<'_, ProjectState>, paths: State<'_, AppPaths>) -> Result<Option<Author>, AppError> {
    let config_dir = paths.config_dir.clone();
    let guard = state.0.lock().await;
    let root = guard.as_ref().map(|ctx| ctx.root().to_path_buf());
    let found = blocking(move || {
        let sources = AppPaths { config_dir }.author_sources();
        Ok(author::lookup_author(root.as_deref(), &sources))
    })
    .await;
    drop(guard);
    found
}

#[tauri::command]
pub async fn set_author(
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    name: String,
    email: String,
) -> Result<(), AppError> {
    let config_dir = paths.config_dir.clone();
    let guard = state.0.lock().await;
    let saved = blocking(move || author::save_author(&config_dir, &Author { name, email }).map(|_| ())).await;
    drop(guard);
    saved
}
