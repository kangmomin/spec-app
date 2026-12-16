use std::path::PathBuf;

use spec_core::AppError;
use spec_core::access::Role;
use spec_core::project::ProjectInfo;
use tauri::{AppHandle, State};

use super::sync::linked_manager;
use super::{AppPaths, ProjectState, blocking, no_project};
use crate::server::{self, Member, MemberTarget, ServerClient, ServerLink, ServerProject, transfer};

// Why: 네트워크를 기다리는 동안 프로젝트 잠금을 쥐지 않는다. 경로만 읽고 바로 놓는다.
async fn project_root(state: &ProjectState) -> Result<PathBuf, AppError> {
    let guard = state.0.lock().await;
    guard.as_ref().map(|ctx| ctx.root().to_path_buf()).ok_or_else(no_project)
}

#[tauri::command]
pub async fn get_server_link(state: State<'_, ProjectState>) -> Result<Option<ServerLink>, AppError> {
    let root = project_root(&state).await?;
    blocking(move || server::read_link(&root)).await
}

#[tauri::command]
pub async fn refresh_server_link(
    app: AppHandle,
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
) -> Result<Option<ServerLink>, AppError> {
    let root = project_root(&state).await?;
    let link = client.refresh_link(&root).await?;
    // Why: 권한(볼 수 있는 폴더)이 바뀌었으면 새로 보이게 된 파일도 받는다. 회수면 정리를 이어서 한다. 응답은 기다리지 않는다.
    if let Ok(Some(manager)) = linked_manager(&app, &state).await {
        tauri::async_runtime::spawn(async move {
            manager.after_link_refresh().await;
        });
    }
    Ok(link)
}

#[tauri::command]
pub async fn list_server_projects(client: State<'_, ServerClient>) -> Result<Vec<ServerProject>, AppError> {
    client.list_projects().await
}

#[tauri::command]
pub async fn upload_project(state: State<'_, ProjectState>, client: State<'_, ServerClient>) -> Result<ServerLink, AppError> {
    transfer::upload_project(&client, &state).await
}

#[tauri::command]
pub async fn download_project(
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    client: State<'_, ServerClient>,
    project_id: String,
    path: String,
) -> Result<ProjectInfo, AppError> {
    transfer::download_project(&client, &state, &paths.config_dir, &project_id, &path).await
}

#[tauri::command]
pub async fn list_members(state: State<'_, ProjectState>, client: State<'_, ServerClient>) -> Result<Vec<Member>, AppError> {
    let root = project_root(&state).await?;
    client.list_members(&root).await
}

#[tauri::command]
pub async fn invite_member(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    email: String,
    role: Role,
    target: MemberTarget,
) -> Result<Vec<Member>, AppError> {
    let root = project_root(&state).await?;
    client.invite_member(&root, &email, role, target).await
}

#[tauri::command]
pub async fn get_server_manifest(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.get_manifest(&root).await
}

#[tauri::command]
pub async fn set_member_role(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    member_id: String,
    role: Role,
) -> Result<Vec<Member>, AppError> {
    let root = project_root(&state).await?;
    client.set_member_role(&root, &member_id, role).await
}

#[tauri::command]
pub async fn remove_member(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    member_id: String,
) -> Result<Vec<Member>, AppError> {
    let root = project_root(&state).await?;
    client.remove_member(&root, &member_id).await
}

#[tauri::command]
pub async fn list_share_links(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.list_share_links(&root).await
}

#[tauri::command]
pub async fn create_share_link(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    target: MemberTarget,
    expires: String,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.create_share_link(&root, target, &expires).await
}

#[tauri::command]
pub async fn revoke_share_link(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    link_id: String,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.revoke_share_link(&root, &link_id).await
}

#[tauri::command]
pub async fn list_share_keys(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.list_share_keys(&root).await
}

#[tauri::command]
pub async fn create_share_key(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    name: String,
    scope: String,
    expires: String,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.create_share_key(&root, &name, &scope, &expires).await
}

#[tauri::command]
pub async fn revoke_share_key(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    key_id: String,
) -> Result<serde_json::Value, AppError> {
    let root = project_root(&state).await?;
    client.revoke_share_key(&root, &key_id).await
}
