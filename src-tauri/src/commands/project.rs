use spec_core::AppError;
use spec_core::author::Author;
use std::path::Path;

use spec_core::project::{self, ProjectCtx, ProjectInfo};
use tauri::State;

use super::{AppPaths, ProjectState, blocking};
use crate::recent::{self, RecentProject};
use crate::remote::keys::now;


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
        let sources = AppPaths { config_dir: config_dir.clone() }.author_sources();
        let ctx = project::create_project(&path, &name, &prefix, author, &sources)?;
        remember(&config_dir, &ctx);
        Ok(ctx)
    })
    .await?;
    let info = ctx.info().clone();
    *guard = Some(ctx);
    Ok(info)
}

#[tauri::command]
pub async fn open_project(
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    path: String,
) -> Result<ProjectInfo, AppError> {
    let config_dir = paths.config_dir.clone();
    let mut guard = state.0.lock().await;
    let ctx = blocking(move || {
        let ctx = project::open_project(&path)?;
        remember(&config_dir, &ctx);
        Ok(ctx)
    })
    .await?;
    let info = ctx.info().clone();
    *guard = Some(ctx);
    Ok(info)
}

// Why: 최근 목록을 저장하지 못해도 프로젝트 열기는 성공이다. 목록만 갱신되지 않는다.
fn remember(config_dir: &Path, ctx: &ProjectCtx) {
    let _ = recent::touch(config_dir, ctx, now());
}

#[tauri::command]
pub async fn get_recent_projects(paths: State<'_, AppPaths>) -> Result<Vec<RecentProject>, AppError> {
    let config_dir = paths.config_dir.clone();
    blocking(move || Ok(recent::load(&config_dir))).await
}

#[tauri::command]
pub async fn remove_recent_project(paths: State<'_, AppPaths>, path: String) -> Result<Vec<RecentProject>, AppError> {
    let config_dir = paths.config_dir.clone();
    blocking(move || recent::remove(&config_dir, &path)).await
}
