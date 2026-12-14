mod commands;

use commands::{AppPaths, ProjectState};
use spec_core::author::{CONFIG_DIR_ENV, choose_config_dir};
use tauri::Manager;
use tauri::async_runtime::Mutex;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(ProjectState(Mutex::new(None)))
        .setup(|app| {
            let config_dir = choose_config_dir(std::env::var_os(CONFIG_DIR_ENV), app.path().app_config_dir().ok())
                .ok_or("앱 설정 폴더를 찾을 수 없습니다")?;
            app.manage(AppPaths { config_dir });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::project::get_project,
            commands::project::create_project,
            commands::project::open_project,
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
