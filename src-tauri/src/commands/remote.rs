use spec_core::AppError;
use spec_remote_proto::Scope;
use tauri::State;

use crate::remote::{CreatedAccessKey, RemoteState, RemoteStatus};

#[tauri::command]
pub async fn get_remote_status(remote: State<'_, RemoteState>) -> Result<RemoteStatus, AppError> {
    Ok(remote.status().await)
}

#[tauri::command]
pub async fn set_remote_enabled(remote: State<'_, RemoteState>, enabled: bool) -> Result<RemoteStatus, AppError> {
    remote.set_enabled(enabled).await
}

#[tauri::command]
pub async fn create_access_key(remote: State<'_, RemoteState>, name: String, scope: Scope) -> Result<CreatedAccessKey, AppError> {
    remote.create_access_key(name, scope).await
}

#[tauri::command]
pub async fn delete_access_key(remote: State<'_, RemoteState>, id: String) -> Result<RemoteStatus, AppError> {
    remote.delete_access_key(&id).await
}
