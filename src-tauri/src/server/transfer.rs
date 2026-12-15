//! 올리기(PackBuilder), 받기(full·partial), 받은 경로 재검증, 실패 때 만든 항목만 정리.

use std::path::Path;

use spec_core::AppError;
use spec_core::project::ProjectInfo;

use super::{ServerClient, ServerLink, not_implemented};
use crate::commands::ProjectState;

/// 잠금 안에서 상태 검사·pack 생성, 잠금 밖에서 `check` → 전송.
pub async fn upload_project(_client: &ServerClient, _project: &ProjectState) -> Result<ServerLink, AppError> {
    Err(not_implemented())
}

/// 잠금 없이 받기·쓰기, 마지막 열기에서만 `ProjectState` 잠금 + 최근 목록.
pub async fn download_project(
    _client: &ServerClient,
    _project: &ProjectState,
    _config_dir: &Path,
    _project_id: &str,
    _path: &str,
) -> Result<ProjectInfo, AppError> {
    Err(not_implemented())
}
