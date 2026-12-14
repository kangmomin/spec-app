use spec_core::AppError;
use spec_core::author::{self, Author};
use spec_core::vcs::record::{self, RecordInfo, StatusInfo};
use tauri::State;

use super::{AppPaths, ProjectState, blocking, with_project};

#[tauri::command]
pub async fn get_status(state: State<'_, ProjectState>) -> Result<StatusInfo, AppError> {
    with_project(&state, record::get_status).await
}

#[tauri::command]
pub async fn record_changes(
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    reason: String,
) -> Result<RecordInfo, AppError> {
    let config_dir = paths.config_dir.clone();
    with_project(&state, move |ctx| {
        let sources = AppPaths { config_dir }.author_sources();
        let author = author::lookup_author(Some(ctx.root()), &sources);
        record::record_changes(ctx, &reason, author.as_ref())
    })
    .await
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
