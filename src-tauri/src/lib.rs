mod commands;
mod mcp;
mod recent;
mod remote;

use commands::{AppPaths, ProjectState};
use mcp::{McpState, ToolDeps};
use remote::{RemoteOptions, RemoteState};
use spec_core::author::{CONFIG_DIR_ENV, choose_config_dir};
use tauri::Manager;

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
        .manage(ProjectState::default())
        .setup(|app| {
            let config_dir = choose_config_dir(std::env::var_os(CONFIG_DIR_ENV), app.path().app_config_dir().ok())
                .ok_or("앱 설정 폴더를 찾을 수 없습니다")?;
            let paths = AppPaths { config_dir };
            // Why: 화면이 get_project를 부르기 전에 넣어야 시작 화면이 잠깐 보이지 않는다. 이 시점에는 잠금을 쥔 곳이 없다.
            if let Some(ctx) = recent::restore_last(&paths.config_dir) {
                *app.state::<ProjectState>().0.blocking_lock() = Some(ctx);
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
