//! 협업 서버 프로젝트 요청: 인증 요청(링크 주소·토큰 origin), 오류 매핑, 401 처리, 링크 파일·exclude.

pub mod transfer;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use spec_core::access::{Grant, ObjectType, Role};
use spec_core::{AppError, ErrorCode};

use crate::account::AccountState;

/// `.spec/server.json`
pub const LINK_FILE: &str = "server.json";
/// `.spec/upload-key`
pub const UPLOAD_KEY_FILE: &str = "upload-key";

// Why: 화면 `src/lib/ipc.ts`의 ServerLinkState와 글자가 같아야 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkState {
    Fresh,
    Stale,
    Revoked,
}

// Why: 화면 `src/lib/ipc.ts`의 ServerLink와 필드 이름이 같아야 한다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerLink {
    pub server_url: String,
    pub project_id: String,
    pub role: Option<Role>,
    pub grants: Vec<Grant>,
    pub state: LinkState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectAccess {
    Full,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProject {
    pub id: String,
    pub name: String,
    pub role: Option<Role>,
    pub access: ProjectAccess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberTarget {
    #[serde(rename = "type")]
    pub object_type: ObjectType,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
    pub role: Role,
    pub target: MemberTarget,
    pub pending: bool,
    pub is_me: bool,
}

#[derive(Clone)]
pub struct ServerOptions {
    /// 일반 요청 전체 상한
    pub request_timeout: Duration,
    /// 올리기·받기 연결 상한
    pub connect_timeout: Duration,
    /// 올리기·받기 전체 상한
    pub transfer_timeout: Duration,
}

impl ServerOptions {
    pub fn production() -> Self {
        Self {
            request_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(5),
            transfer_timeout: Duration::from_secs(10 * 60),
        }
    }
}

/// 401로 토큰을 지웠을 때 부른다. 명령 계층에서 `account-changed` 이벤트를 보낸다.
pub type AccountNotifier = Arc<dyn Fn() + Send + Sync>;

pub(crate) fn not_implemented() -> AppError {
    AppError::new(ErrorCode::Io, "미구현")
}

// Why: Debug를 구현하지 않는다. 토큰 저장소를 가진 AccountState를 가지고 있다.
#[derive(Clone)]
pub struct ServerClient {
    #[allow(dead_code)] // TODO(Green): 인증 요청에서 쓴다
    account: AccountState,
    #[allow(dead_code)] // TODO(Green): 요청 상한에서 쓴다
    options: ServerOptions,
    #[allow(dead_code)] // TODO(Green): 401 처리에서 쓴다
    notify: AccountNotifier,
}

impl ServerClient {
    pub fn new(account: AccountState, options: ServerOptions, notify: AccountNotifier) -> Self {
        Self { account, options, notify }
    }

    /// `/access`: 200 → fresh 저장 / 404 → revoked 저장 / 401·연결 실패·주소 다름 → 저장값 + stale.
    pub async fn refresh_link(&self, _root: &Path) -> Result<Option<ServerLink>, AppError> {
        Err(not_implemented())
    }

    /// 현재 계정 서버의 프로젝트 목록.
    pub async fn list_projects(&self) -> Result<Vec<ServerProject>, AppError> {
        Err(not_implemented())
    }

    pub async fn list_members(&self, _root: &Path) -> Result<Vec<Member>, AppError> {
        Err(not_implemented())
    }

    /// target = project.
    pub async fn invite_member(&self, _root: &Path, _email: &str, _role: Role) -> Result<Vec<Member>, AppError> {
        Err(not_implemented())
    }

    /// project 행만 바꾼다.
    pub async fn set_member_role(&self, _root: &Path, _member_id: &str, _role: Role) -> Result<Vec<Member>, AppError> {
        Err(not_implemented())
    }

    pub async fn remove_member(&self, _root: &Path, _member_id: &str) -> Result<Vec<Member>, AppError> {
        Err(not_implemented())
    }
}

/// `.spec/server.json`만 읽는다(네트워크 없음). 파일이 없으면 None.
pub fn read_link(_root: &Path) -> Result<Option<ServerLink>, AppError> {
    Err(not_implemented())
}
