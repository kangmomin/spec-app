use spec_core::AppError;
use tauri::{AppHandle, State};

use crate::account::{AccountState, AccountStatus};

pub const ACCOUNT_CHANGED_EVENT: &str = "account-changed";

#[tauri::command]
pub async fn get_account_status(account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let _ = account;
    todo!()
}

#[tauri::command]
pub async fn set_server_url(app: AppHandle, account: State<'_, AccountState>, url: String) -> Result<AccountStatus, AppError> {
    let _ = (app, account, url);
    todo!()
}

#[tauri::command]
pub async fn login(app: AppHandle, account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let _ = (app, account);
    todo!()
}

#[tauri::command]
pub async fn cancel_login(app: AppHandle, account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let _ = (app, account);
    todo!()
}

#[tauri::command]
pub async fn logout(app: AppHandle, account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let _ = (app, account);
    todo!()
}
