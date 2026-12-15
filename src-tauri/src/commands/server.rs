use spec_core::AppError;
use spec_core::access::Role;
use spec_core::project::ProjectInfo;
use tauri::State;

use super::{AppPaths, ProjectState};
use crate::server::{Member, ServerClient, ServerLink, ServerProject, not_implemented};

// TODO(Green): 스텁이다. crate::server의 함수를 부른다.

#[tauri::command]
pub async fn get_server_link(state: State<'_, ProjectState>) -> Result<Option<ServerLink>, AppError> {
    let _ = &state;
    Err(not_implemented())
}

#[tauri::command]
pub async fn refresh_server_link(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
) -> Result<Option<ServerLink>, AppError> {
    let _ = (&state, &client);
    Err(not_implemented())
}

#[tauri::command]
pub async fn list_server_projects(client: State<'_, ServerClient>) -> Result<Vec<ServerProject>, AppError> {
    let _ = &client;
    Err(not_implemented())
}

#[tauri::command]
pub async fn upload_project(state: State<'_, ProjectState>, client: State<'_, ServerClient>) -> Result<ServerLink, AppError> {
    let _ = (&state, &client);
    Err(not_implemented())
}

#[tauri::command]
pub async fn download_project(
    state: State<'_, ProjectState>,
    paths: State<'_, AppPaths>,
    client: State<'_, ServerClient>,
    project_id: String,
    path: String,
) -> Result<ProjectInfo, AppError> {
    let _ = (&state, &paths, &client, project_id, path);
    Err(not_implemented())
}

#[tauri::command]
pub async fn list_members(state: State<'_, ProjectState>, client: State<'_, ServerClient>) -> Result<Vec<Member>, AppError> {
    let _ = (&state, &client);
    Err(not_implemented())
}

#[tauri::command]
pub async fn invite_member(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    email: String,
    role: Role,
) -> Result<Vec<Member>, AppError> {
    let _ = (&state, &client, email, role);
    Err(not_implemented())
}

#[tauri::command]
pub async fn set_member_role(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    member_id: String,
    role: Role,
) -> Result<Vec<Member>, AppError> {
    let _ = (&state, &client, member_id, role);
    Err(not_implemented())
}

#[tauri::command]
pub async fn remove_member(
    state: State<'_, ProjectState>,
    client: State<'_, ServerClient>,
    member_id: String,
) -> Result<Vec<Member>, AppError> {
    let _ = (&state, &client, member_id);
    Err(not_implemented())
}
