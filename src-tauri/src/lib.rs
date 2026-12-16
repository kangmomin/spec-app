mod account;
mod commands;
mod mcp;
mod recent;
mod remote;
mod server;
mod sync;

use commands::sync::SyncHub;
use commands::{AppPaths, ProjectState};
use mcp::{McpState, ToolDeps};
use remote::{RemoteOptions, RemoteState};
use spec_core::author::{CONFIG_DIR_ENV, choose_config_dir};
use tauri::Manager;

// Why: 이 시간 안에 마지막 프로젝트를 열지 못하면 시작 화면을 보여 준다. 사용자가 목록에서 직접 다시 열 수 있다.
const RESTORE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Why: 두 번째 앱이 시작하며 업데이트를 설치하면 설치 프로그램이 첫 창을 강제로 끝내 저장 전 입력을 잃는다.
        // 다른 플러그인 setup보다 먼저 두 번째 실행을 찾아야 해서 첫 번째로 등록한다.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Why: 링크 클릭 처리 스크립트를 넣지 않는다. 편집기 안 링크의 기존 동작을 바꾸지 않고 Rust에서만 브라우저를 연다.
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build())
        .manage(ProjectState::default())
        .manage(SyncHub::default())
        .setup(|app| {
            let config_dir = choose_config_dir(std::env::var_os(CONFIG_DIR_ENV), app.path().app_config_dir().ok())
                .ok_or("앱 설정 폴더를 찾을 수 없습니다")?;
            let paths = AppPaths { config_dir };
            // Why: setup은 화면 스레드에서 실행된다. 끊긴 네트워크 드라이브의 폴더를 여기서 열면 창이 멈춘다.
            // 잠금만 먼저 쥐고 열기는 뒤에서 한다. get_project가 이 잠금을 기다리므로 시작 화면이 잠깐 보이지 않는다.
            if let Ok(mut guard) = app.state::<ProjectState>().0.clone().try_lock_owned() {
                let dir = paths.config_dir.clone();
                tauri::async_runtime::spawn(async move {
                    let restore = commands::blocking(move || Ok(recent::restore_last(&dir)));
                    if let Ok(Ok(Some(ctx))) = tokio::time::timeout(RESTORE_TIMEOUT, restore).await {
                        *guard = Some(ctx);
                    }
                });
            }
            let deps = ToolDeps {
                project: app.state::<ProjectState>().inner().clone(),
                sources: paths.author_sources(),
                notify: commands::mcp::docs_changed_notifier(app.handle().clone()),
            };
            // Why: 격리 실행(E2E·수동 확인)에서는 사용자의 실제 신원 키를 쓰지 않는다.
            let isolated = std::env::var_os(CONFIG_DIR_ENV).is_some_and(|dir| !dir.is_empty());
            let identity = remote::identity::default_store(isolated);
            app.manage(RemoteState::init(deps.clone(), paths.config_dir.clone(), identity, RemoteOptions::n0()));
            app.manage(McpState::init(deps, paths.config_dir.clone()));
            let opener = std::sync::Arc::new(account::login::TauriOpener(app.handle().clone()));
            let tokens = account::default_store(isolated);
            let account = account::AccountState::new(paths.config_dir.clone(), tokens, opener, account::AccountOptions::production());
            let handle = app.handle().clone();
            // Why: 서버 요청이 401로 토큰을 지우면 화면이 계정·링크 상태를 다시 읽게 한다.
            let notify: server::AccountNotifier = std::sync::Arc::new(move || {
                use tauri::Emitter;
                let _ = handle.emit(commands::account::ACCOUNT_CHANGED_EVENT, ());
            });
            app.manage(server::ServerClient::new(account.clone(), server::ServerOptions::production(), notify));
            app.manage(account);
            app.manage(paths);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::project::get_project,
            commands::project::create_project,
            commands::project::open_project,
            commands::project::get_recent_projects,
            commands::project::remove_recent_project,
            commands::docs::get_tree,
            commands::docs::create_folder,
            commands::docs::create_doc,
            commands::docs::read_doc,
            commands::docs::write_doc,
            commands::docs::rename_entry,
            commands::docs::move_doc,
            commands::docs::delete_entry,
            commands::vcs::get_status,
            commands::vcs::record_changes,
            commands::vcs::get_author,
            commands::vcs::set_author,
            commands::update::update_enabled,
            commands::mcp::get_mcp_status,
            commands::mcp::set_mcp_enabled,
            commands::remote::get_remote_status,
            commands::remote::set_remote_enabled,
            commands::remote::create_access_key,
            commands::remote::delete_access_key,
            commands::account::get_account_status,
            commands::account::set_server_url,
            commands::account::login,
            commands::account::cancel_login,
            commands::account::logout,
            commands::server::get_server_link,
            commands::server::refresh_server_link,
            commands::server::list_server_projects,
            commands::server::upload_project,
            commands::server::download_project,
            commands::server::list_members,
            commands::server::invite_member,
            commands::server::get_server_manifest,
            commands::server::set_member_role,
            commands::server::remove_member,
            commands::server::list_share_links,
            commands::server::create_share_link,
            commands::server::revoke_share_link,
            commands::server::list_share_keys,
            commands::server::create_share_key,
            commands::server::revoke_share_key,
            commands::sync::get_sync_status,
            commands::sync::set_sync,
            commands::sync::collab_open,
            commands::sync::collab_push,
            commands::sync::collab_flush,
            commands::sync::collab_close,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            // Why: 편집기 push는 fsync 뒤에 돌아오지만, 종료 직전 대기열에 남은 로컬 Y 쓰기를 끝낸다.
            if let tauri::RunEvent::Exit = event {
                let hub = app.state::<SyncHub>().inner().clone();
                tauri::async_runtime::block_on(hub.flush_on_exit());
            }
        });
}
