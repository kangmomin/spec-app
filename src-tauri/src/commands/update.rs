const NO_UPDATE_ENV: &str = "SPEC_APP_NO_UPDATE";

// Why: 개발 실행과 E2E(디버그 빌드)가 GitHub 릴리즈를 받아 설치하지 않게 한다.
#[tauri::command]
pub fn update_enabled() -> bool {
    !cfg!(debug_assertions) && std::env::var_os(NO_UPDATE_ENV).is_none()
}
