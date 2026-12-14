pub mod docs;
pub mod project;
pub mod update;
pub mod vcs;

use std::path::PathBuf;

use spec_core::author::{AuthorSources, default_global_git_configs};
use spec_core::project::ProjectCtx;
use spec_core::{AppError, ErrorCode};
use tauri::async_runtime::Mutex;

pub struct ProjectState(pub Mutex<Option<ProjectCtx>>);

pub struct AppPaths {
    pub config_dir: PathBuf,
}

impl AppPaths {
    pub fn author_sources(&self) -> AuthorSources {
        AuthorSources { app_config_dir: self.config_dir.clone(), global_git_configs: default_global_git_configs() }
    }
}

fn no_project() -> AppError {
    AppError::new(ErrorCode::NotAProject, "열린 프로젝트가 없습니다")
}

// Why: 파일·Git 작업이 화면 스레드(async 런타임)를 막지 않게 한다.
async fn blocking<T, F>(f: F) -> Result<T, AppError>
where
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?
}

// Why: 명령을 잠금 1개 안에서 하나씩 실행해야 ID 중복과 저장 순서 뒤바뀜이 없다. 잠금은 작업이 끝날 때까지 쥔다.
async fn with_project<T, F>(state: &ProjectState, f: F) -> Result<T, AppError>
where
    F: FnOnce(&ProjectCtx) -> Result<T, AppError> + Send + 'static,
    T: Send + 'static,
{
    let guard = state.0.lock().await;
    let ctx = guard.clone().ok_or_else(no_project)?;
    let result = blocking(move || f(&ctx)).await;
    drop(guard);
    result
}
