use spec_core::AppError;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::account::{AccountState, AccountStatus};

pub const ACCOUNT_CHANGED_EVENT: &str = "account-changed";

// Why: 설정 화면을 벗어났다 돌아온 경우에도 화면이 상태를 다시 읽게 한다. 성공·실패 모두 알린다.
fn notify<T>(app: &AppHandle, result: Result<T, AppError>) -> Result<T, AppError> {
    let _ = app.emit(ACCOUNT_CHANGED_EVENT, ());
    // Why: 로그인하면 sync가 다음 재연결 대기(최대 30초)를 기다리지 않고 바로 연결한다.
    crate::sync::wake_active();
    result
}

// Why: 이 명령은 이벤트를 보내지 않는다. 화면이 이벤트를 받아 이 명령을 부르므로 보내면 호출이 반복된다.
#[tauri::command]
pub async fn get_account_status(account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    account.status().await
}

#[tauri::command]
pub async fn set_server_url(app: AppHandle, account: State<'_, AccountState>, url: String) -> Result<AccountStatus, AppError> {
    let result = account.set_server_url(&url).await;
    notify(&app, result)
}

#[tauri::command]
pub async fn login(app: AppHandle, account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let result = account.login().await;
    if result.as_ref().is_ok_and(|status| status.signed_in)
        && let Some(window) = app.get_webview_window("main")
    {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    notify(&app, result)
}

#[tauri::command]
pub async fn cancel_login(app: AppHandle, account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let result = account.cancel_login().await;
    notify(&app, result)
}

#[tauri::command]
pub async fn logout(app: AppHandle, account: State<'_, AccountState>) -> Result<AccountStatus, AppError> {
    let result = account.logout().await;
    notify(&app, result)
}
