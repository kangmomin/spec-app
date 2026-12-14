use spec_core::AppError;
use spec_core::author::Author;
use spec_core::project::{self, ProjectInfo};
use tauri::State;

use super::{AppPaths, ProjectState, blocking};

#[tauri::command]
pub async fn get_project(state: State<'_, ProjectState>) -> Result<Option<ProjectInfo>, AppError> {
    Ok(state.0.lock().await.as_ref().map(|ctx| ctx.info().clone()))
}

// Why: 실패하면 이전 프로젝트를 그대로 열어 둔다.
#[tauri::command]
pub async fn create_project(
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    path: String,
    name: String,
    prefix: String,
    author: Option<Author>,
) -> Result<ProjectInfo, AppError> {
    let config_dir = paths.config_dir.clone();
    let mut guard = state.0.lock().await;
    let ctx = blocking(move || {
        let sources = AppPaths { config_dir }.author_sources();
        project::create_project(&path, &name, &prefix, author, &sources)
    })
    .await?;
    let info = ctx.info().clone();
    *guard = Some(ctx);
    Ok(info)
}

#[tauri::command]
pub async fn open_project(state: State<'_, ProjectState>, path: String) -> Result<ProjectInfo, AppError> {
    let mut guard = state.0.lock().await;
    let ctx = blocking(move || project::open_project(&path)).await?;
    let info = ctx.info().clone();
    *guard = Some(ctx);
    Ok(info)
}
