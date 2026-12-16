//! 협업 서버 프로젝트 요청: 인증 요청(링크 주소·토큰 origin), 오류 매핑, 401 처리, 링크 파일·exclude.

pub mod transfer;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use spec_core::access::{Grant, ObjectType, Role};
use spec_core::project::SPEC_DIR;
use spec_core::vcs::repo;
use spec_core::{AppError, ErrorCode, fsio};

use crate::account::{AccountState, StoredToken, login, transfer_client};

/// `.spec/server.json`
pub const LINK_FILE: &str = "server.json";
/// `.spec/upload-key`
pub const UPLOAD_KEY_FILE: &str = "upload-key";

const SIGN_IN_MESSAGE: &str = "서버에 로그인하십시오";
const SIGNED_OUT_MESSAGE: &str = "서버 로그인이 끝났습니다. 다시 로그인하십시오";
const BAD_RESPONSE_MESSAGE: &str = "서버 응답을 읽을 수 없습니다";
const LINK_INVALID_MESSAGE: &str = "서버 연결 정보 파일(.spec/server.json)을 읽을 수 없습니다";
const NOT_LINKED_MESSAGE: &str = "서버에 올린 프로젝트가 아닙니다";
const MEMBER_NOT_FOUND_MESSAGE: &str = "멤버를 찾을 수 없습니다";
const SHARE_LINK_NOT_FOUND_MESSAGE: &str = "공유 링크를 찾을 수 없습니다";
const SHARE_KEY_NOT_FOUND_MESSAGE: &str = "access key를 찾을 수 없습니다";
const MEMBER_NOT_PROJECT_MESSAGE: &str = "프로젝트 전체 대상 멤버만 역할을 바꿀 수 있습니다";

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

/// `GET /api/projects/{id}/access` 응답.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AccessBody {
    pub role: Option<Role>,
    #[serde(default)]
    pub grants: Vec<Grant>,
}

#[derive(Serialize)]
struct MemberRequest<'a> {
    email: &'a str,
    role: Role,
    target: MemberTarget,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: Option<String>,
    message: Option<String>,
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

/// 요청 대상 서버와 그 서버의 토큰.
// Why: Debug를 구현하지 않는다. 토큰 원문을 가지고 있다.
pub(crate) struct Session {
    pub origin: String,
    token: StoredToken,
}

/// 실시간 sync WebSocket의 서버 주소와 토큰.
// Why: Debug를 구현하지 않는다. 토큰 원문을 가지고 있다.
#[derive(Clone)]
pub(crate) struct LiveAuth {
    pub origin: String,
    pub token: String,
}

// Why: Debug를 구현하지 않는다. 토큰 저장소를 가진 AccountState를 가지고 있다.
#[derive(Clone)]
pub struct ServerClient {
    account: AccountState,
    options: ServerOptions,
    notify: AccountNotifier,
    transfer: Arc<OnceLock<reqwest::Client>>,
    // Why: 같은 프로젝트의 올리기를 1개만 실행한다. 두 번째 호출이 같은 키로 중복 요청하지 않게 한다.
    uploading: Arc<Mutex<HashSet<PathBuf>>>,
}

impl ServerClient {
    pub fn new(account: AccountState, options: ServerOptions, notify: AccountNotifier) -> Self {
        Self {
            account,
            options,
            notify,
            transfer: Arc::new(OnceLock::new()),
            uploading: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub(crate) fn options(&self) -> &ServerOptions {
        &self.options
    }

    /// 지금 계정 서버로 보내는 요청의 세션.
    pub(crate) fn account_session(&self) -> Result<Session, AppError> {
        let origin = self.account.server_url();
        let token = self.account.stored_token()?.filter(|t| t.origin == origin);
        let token = token.ok_or_else(|| AppError::new(ErrorCode::NotSignedIn, SIGN_IN_MESSAGE))?;
        Ok(Session { origin, token })
    }

    /// 연결된 프로젝트의 요청은 link 서버로 보내고, 그 서버에서 받은 토큰만 쓴다.
    fn link_session(&self, link: &ServerLink) -> Result<Session, AppError> {
        let origin = link.server_url.clone();
        let token = self.account.stored_token()?.filter(|t| t.origin == origin);
        let token = token.ok_or_else(|| {
            AppError::new(ErrorCode::NotSignedIn, format!("이 프로젝트의 서버({origin})에 로그인하십시오"))
        })?;
        Ok(Session { origin, token })
    }

    pub(crate) fn http(&self) -> Result<reqwest::Client, AppError> {
        self.account.http()
    }

    pub(crate) fn transfer_http(&self) -> Result<reqwest::Client, AppError> {
        if let Some(client) = self.transfer.get() {
            return Ok(client.clone());
        }
        let client = transfer_client(self.options.connect_timeout)?;
        Ok(self.transfer.get_or_init(|| client).clone())
    }

    /// 2xx만 돌려준다. 401이면 같은 토큰일 때만 지우고 알린다.
    pub(crate) async fn send(&self, session: &Session, request: reqwest::RequestBuilder) -> Result<reqwest::Response, AppError> {
        let response = request.bearer_auth(&session.token.token).send().await.map_err(|_| login::unreachable())?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            if self.account.forget_token(&session.token)? {
                (self.notify)();
            }
            return Err(AppError::new(ErrorCode::NotSignedIn, SIGNED_OUT_MESSAGE));
        }
        Err(map_error(status, response.bytes().await.unwrap_or_default().as_ref()))
    }

    async fn get_json<T: DeserializeOwned>(&self, session: &Session, path: &str) -> Result<T, AppError> {
        let request = self.http()?.get(format!("{}{path}", session.origin)).timeout(self.options.request_timeout);
        read_json(self.send(session, request).await?).await
    }

    /// `/access`: 200 → fresh 저장 / 404 → revoked 저장 / 401·연결 실패·주소 다름 → 저장값 + stale.
    pub async fn refresh_link(&self, root: &Path) -> Result<Option<ServerLink>, AppError> {
        let Some(saved) = read_link(root)? else { return Ok(None) };
        let stale = ServerLink { state: LinkState::Stale, ..saved.clone() };
        let Ok(session) = self.link_session(&saved) else { return Ok(Some(stale)) };
        let path = format!("/api/projects/{}/access", saved.project_id);
        let next = match self.get_json::<AccessBody>(&session, &path).await {
            Ok(body) => ServerLink { role: body.role, grants: body.grants, state: LinkState::Fresh, ..saved },
            Err(e) if e.code == ErrorCode::NotFound => {
                ServerLink { role: None, grants: Vec::new(), state: LinkState::Revoked, ..saved }
            }
            // Why: 확인하지 못한 경우는 저장한 권한을 그대로 쓰고 오래된 값이라고만 알린다.
            Err(_) => return Ok(Some(stale)),
        };
        write_link(root, &next)?;
        Ok(Some(next))
    }

    /// 현재 계정 서버의 프로젝트 목록.
    pub async fn list_projects(&self) -> Result<Vec<ServerProject>, AppError> {
        let session = self.account_session()?;
        self.get_json(&session, "/api/projects").await
    }

    pub async fn list_members(&self, root: &Path) -> Result<Vec<Member>, AppError> {
        let (link, session) = self.linked(root)?;
        self.get_json(&session, &members_path(&link)).await
    }

    pub async fn invite_member(&self, root: &Path, email: &str, role: Role, target: MemberTarget) -> Result<Vec<Member>, AppError> {
        let (link, session) = self.linked(root)?;
        self.post_member(&link, &session, email, role, target).await
    }

    /// 연결된 프로젝트의 manifest(서버 응답 그대로).
    pub async fn get_manifest(&self, root: &Path) -> Result<serde_json::Value, AppError> {
        let (link, session) = self.linked(root)?;
        self.get_json(&session, &format!("/api/projects/{}/manifest", link.project_id)).await
    }

    /// 연결된 프로젝트의 공유 링크 목록(서버 응답 그대로).
    pub async fn list_share_links(&self, root: &Path) -> Result<serde_json::Value, AppError> {
        let (link, session) = self.linked(root)?;
        self.get_json(&session, &format!("/api/projects/{}/links", link.project_id)).await
    }

    /// 공유 링크를 만든다. 응답의 url에만 토큰 원문이 있다.
    pub async fn create_share_link(&self, root: &Path, target: MemberTarget, expires: &str) -> Result<serde_json::Value, AppError> {
        let (link, session) = self.linked(root)?;
        let request = self
            .http()?
            .post(format!("{}/api/projects/{}/links", session.origin, link.project_id))
            .json(&serde_json::json!({ "target": target, "expires": expires }))
            .timeout(self.options.request_timeout);
        read_json(self.send(&session, request).await?).await
    }

    /// 링크를 끊고 남은 목록을 돌려준다.
    pub async fn revoke_share_link(&self, root: &Path, link_id: &str) -> Result<serde_json::Value, AppError> {
        // Why: link_id를 URL 경로에 그대로 넣는다. 숫자가 아니면 요청하지 않는다.
        if link_id.is_empty() || !link_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::new(ErrorCode::NotFound, SHARE_LINK_NOT_FOUND_MESSAGE));
        }
        let (link, session) = self.linked(root)?;
        let url = format!("{}/api/projects/{}/links/{link_id}", session.origin, link.project_id);
        let request = self.http()?.delete(url).timeout(self.options.request_timeout);
        read_json(self.send(&session, request).await?).await
    }

    /// 연결된 프로젝트의 access key 목록(서버 응답 그대로).
    pub async fn list_share_keys(&self, root: &Path) -> Result<serde_json::Value, AppError> {
        let (link, session) = self.linked(root)?;
        self.get_json(&session, &format!("/api/projects/{}/keys", link.project_id)).await
    }

    /// access key를 만든다. 응답의 secret에만 key 원문이 있다.
    pub async fn create_share_key(&self, root: &Path, name: &str, scope: &str, expires: &str) -> Result<serde_json::Value, AppError> {
        let (link, session) = self.linked(root)?;
        let request = self
            .http()?
            .post(format!("{}/api/projects/{}/keys", session.origin, link.project_id))
            .json(&serde_json::json!({ "name": name, "scope": scope, "expires": expires }))
            .timeout(self.options.request_timeout);
        read_json(self.send(&session, request).await?).await
    }

    /// key를 지우고 남은 목록을 돌려준다.
    pub async fn revoke_share_key(&self, root: &Path, key_id: &str) -> Result<serde_json::Value, AppError> {
        // Why: key_id를 URL 경로에 그대로 넣는다. 숫자가 아니면 요청하지 않는다.
        if key_id.is_empty() || !key_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::new(ErrorCode::NotFound, SHARE_KEY_NOT_FOUND_MESSAGE));
        }
        let (link, session) = self.linked(root)?;
        let url = format!("{}/api/projects/{}/keys/{key_id}", session.origin, link.project_id);
        let request = self.http()?.delete(url).timeout(self.options.request_timeout);
        read_json(self.send(&session, request).await?).await
    }

    /// project 행만 바꾼다.
    // Why: 끝점 표에 역할 변경 전용 끝점이 없다. 같은 사람·같은 대상의 초대는 서버가 역할을 바꾼다(upsert).
    pub async fn set_member_role(&self, root: &Path, member_id: &str, role: Role) -> Result<Vec<Member>, AppError> {
        let (link, session) = self.linked(root)?;
        let members: Vec<Member> = self.get_json(&session, &members_path(&link)).await?;
        let member = members
            .into_iter()
            .find(|m| m.id == member_id)
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, MEMBER_NOT_FOUND_MESSAGE))?;
        if member.target.object_type != ObjectType::Project {
            return Err(AppError::new(ErrorCode::InvalidInput, MEMBER_NOT_PROJECT_MESSAGE));
        }
        let target = MemberTarget { object_type: ObjectType::Project, path: String::new() };
        self.post_member(&link, &session, &member.email, role, target).await
    }

    pub async fn remove_member(&self, root: &Path, member_id: &str) -> Result<Vec<Member>, AppError> {
        if member_id.is_empty() || !member_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::new(ErrorCode::NotFound, MEMBER_NOT_FOUND_MESSAGE));
        }
        let (link, session) = self.linked(root)?;
        let url = format!("{}{}/{member_id}", session.origin, members_path(&link));
        let request = self.http()?.delete(url).timeout(self.options.request_timeout);
        read_json(self.send(&session, request).await?).await
    }

    async fn post_member(
        &self,
        link: &ServerLink,
        session: &Session,
        email: &str,
        role: Role,
        target: MemberTarget,
    ) -> Result<Vec<Member>, AppError> {
        let body = MemberRequest { email, role, target };
        let request = self
            .http()?
            .post(format!("{}{}", session.origin, members_path(link)))
            .json(&body)
            .timeout(self.options.request_timeout);
        read_json(self.send(session, request).await?).await
    }

    fn linked(&self, root: &Path) -> Result<(ServerLink, Session), AppError> {
        let link = read_link(root)?.ok_or_else(|| AppError::new(ErrorCode::NotFound, NOT_LINKED_MESSAGE))?;
        let session = self.link_session(&link)?;
        Ok((link, session))
    }

    /// 실시간 sync의 WebSocket 인증 값(링크 서버의 토큰).
    pub(crate) fn live_auth(&self, link: &ServerLink) -> Result<LiveAuth, AppError> {
        let session = self.link_session(link)?;
        Ok(LiveAuth { origin: session.origin, token: session.token.token })
    }

    /// WebSocket 4401·업그레이드 401: HTTP 401과 같게 그 토큰만 지우고 알린다.
    pub(crate) fn forget_live_token(&self, auth: &LiveAuth) -> Result<(), AppError> {
        let token = StoredToken { origin: auth.origin.clone(), token: auth.token.clone() };
        if self.account.forget_token(&token)? {
            (self.notify)();
        }
        Ok(())
    }

    /// 링크 서버의 `/api/projects/{id}/{path}` 요청. 2xx 응답 JSON을 돌려준다.
    pub(crate) async fn project_request<T: DeserializeOwned>(
        &self,
        link: &ServerLink,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<T, AppError> {
        let session = self.link_session(link)?;
        let url = format!("{}/api/projects/{}/{path}", session.origin, link.project_id);
        let mut request = self.http()?.request(method, url).timeout(timeout);
        if let Some(body) = body {
            request = request.json(body);
        }
        read_json(self.send(&session, request).await?).await
    }

    /// 올리기 진행 중 표시. 이미 있으면 None.
    pub(crate) fn claim_upload(&self, root: &Path) -> Option<UploadClaim> {
        let mut set = self.uploading.lock().unwrap_or_else(PoisonError::into_inner);
        set.insert(root.to_path_buf()).then(|| UploadClaim { set: self.uploading.clone(), root: root.to_path_buf() })
    }
}

/// 놓으면 진행 중 표시를 지운다(성공·실패 모두).
pub(crate) struct UploadClaim {
    set: Arc<Mutex<HashSet<PathBuf>>>,
    root: PathBuf,
}

impl Drop for UploadClaim {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.root);
    }
}

fn members_path(link: &ServerLink) -> String {
    format!("/api/projects/{}/members", link.project_id)
}

pub(crate) fn bad_response() -> AppError {
    AppError::new(ErrorCode::Io, BAD_RESPONSE_MESSAGE)
}

pub(crate) async fn read_json<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, AppError> {
    let bytes = response.bytes().await.map_err(|_| login::unreachable())?;
    serde_json::from_slice(&bytes).map_err(|_| bad_response())
}

// Why: 서버 상태 코드를 앱 ErrorCode로 바꾼다. 문구는 서버 문구를 쓰고, 없으면 기본 문구를 쓴다.
fn map_error(status: reqwest::StatusCode, body: &[u8]) -> AppError {
    let body: Option<ErrorBody> = serde_json::from_slice(body).ok();
    let (server_code, server_message) = body.map_or((None, None), |b| (b.code, b.message));
    let message = |default: &str| server_message.clone().unwrap_or_else(|| default.to_string());
    let status = status.as_u16();
    // Why: 서버 형식이 아닌 404(프록시·다른 주소)를 "없음"으로 읽으면 권한 회수로 오판해 로컬 파일을 지울 수 있다.
    if status == 404 && server_code.as_deref() != Some("NOT_FOUND") {
        return AppError::new(ErrorCode::ServerUnreachable, "서버에 연결할 수 없습니다");
    }
    // Why: 서버 code가 앱 ErrorCode에도 있으면 화면이 원인별 문구를 고르도록 그대로 쓴다.
    if let Some(code) = server_code.as_deref().and_then(ErrorCode::from_code) {
        let default = match code {
            ErrorCode::NotFound => "찾을 수 없습니다",
            ErrorCode::Forbidden => "권한이 없습니다",
            ErrorCode::Quota => "서버 사용량 상한을 넘었습니다",
            ErrorCode::OwnerRequired => "소유자는 1명 이상이어야 합니다",
            ErrorCode::TooLarge => "너무 큽니다",
            ErrorCode::RateLimited => "잠시 뒤 다시 시도하십시오",
            _ => "서버가 요청을 거절했습니다",
        };
        return AppError::new(code, message(default));
    }
    match status {
        400 => AppError::new(ErrorCode::InvalidInput, message("요청 형식이 틀렸습니다")),
        403 => AppError::new(ErrorCode::Forbidden, message("권한이 없습니다")),
        413 => AppError::new(ErrorCode::TooLarge, message("너무 큽니다")),
        429 => AppError::new(ErrorCode::RateLimited, message("잠시 뒤 다시 시도하십시오")),
        code => AppError::new(ErrorCode::Io, message(&format!("서버 오류입니다 ({code})"))),
    }
}

/// 서버 프로젝트 id 형식(`^[A-Za-z0-9_-]{22}$`). 주소에 넣기 전에 확인한다.
pub(crate) fn is_project_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn link_path(root: &Path) -> PathBuf {
    root.join(SPEC_DIR).join(LINK_FILE)
}

/// `.spec/server.json`만 읽는다(네트워크 없음). 파일이 없으면 None.
pub fn read_link(root: &Path) -> Result<Option<ServerLink>, AppError> {
    let bytes = match fs::read(link_path(root)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let invalid = || AppError::new(ErrorCode::ConfigInvalid, LINK_INVALID_MESSAGE);
    let link: ServerLink = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    // Why: id는 요청 주소에 들어간다. 손으로 고친 파일이 다른 경로를 가리키지 못하게 한다.
    if !is_project_id(&link.project_id) {
        return Err(invalid());
    }
    Ok(Some(link))
}

pub(crate) fn write_link(root: &Path, link: &ServerLink) -> Result<(), AppError> {
    ensure_excluded(root)?;
    let mut json = serde_json::to_vec_pretty(link).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    json.push(b'\n');
    fsio::write_atomic(&link_path(root), &json)?;
    Ok(())
}

// Why: 사용자가 `.gitignore`를 바꿔도 링크 파일이 기록·상태 검사에 들어가지 않게 저장소 로컬 제외 목록에 둔다.
pub(crate) fn ensure_excluded(root: &Path) -> Result<(), AppError> {
    let repo = repo::open_repo(root)?;
    let info = repo.path().join("info");
    fs::create_dir_all(&info)?;
    let exclude = info.join("exclude");
    let mut text = match fs::read_to_string(&exclude) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let before = text.len();
    // Why: sync 설정·로컬 Y·백업도 기록·상태 검사에 들어가지 않아야 한다.
    for name in [LINK_FILE, UPLOAD_KEY_FILE, "sync.json", "sync/"] {
        let line = format!("{SPEC_DIR}/{name}");
        if !text.lines().any(|l| l.trim() == line) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
            text.push('\n');
        }
    }
    if text.len() != before {
        fsio::write_atomic(&exclude, text.as_bytes())?;
    }
    Ok(())
}
