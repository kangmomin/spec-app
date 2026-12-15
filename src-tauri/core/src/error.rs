use serde::{Deserialize, Serialize};

// Why: 화면 `src/lib/ipc.ts`의 ErrorCode와 글자가 같아야 화면이 원인 문구를 고른다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotAProject,
    ConfigInvalid,
    PathNotEmpty,
    PrefixInvalid,
    PrefixDuplicate,
    NameInvalid,
    PathExists,
    NotFound,
    PathOutsideProject,
    FrontmatterInvalid,
    Conflict,
    NoChanges,
    ReasonEmpty,
    AuthorMissing,
    AuthorInvalid,
    Io,
    ServerUrlInvalid,
    ServerUnreachable,
    LoginInProgress,
    LoginCancelled,
    LoginTimeout,
    LoginDenied,
    LoginFailed,
    EmailNotVerified,
    RateLimited,
    OpenBrowserFailed,
    NotSignedIn,
    Forbidden,
    Quota,
    TooLarge,
    AlreadyUploaded,
    UnrecordedChanges,
    OwnerRequired,
    InvalidInput,
    SyncRequired,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, AppError>;

impl ErrorCode {
    /// 서버·화면이 쓰는 코드 글자에서 찾는다. 모르는 글자면 None.
    pub fn from_code(code: &str) -> Option<ErrorCode> {
        serde_json::from_value(serde_json::Value::String(code.to_string())).ok()
    }
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn not_found() -> Self {
        Self::new(ErrorCode::NotFound, "파일이나 폴더가 없습니다")
    }

    pub fn outside() -> Self {
        Self::new(ErrorCode::PathOutsideProject, "문서 위치 밖의 경로입니다")
    }

    pub fn name_invalid() -> Self {
        Self::new(ErrorCode::NameInvalid, "사용할 수 없는 이름입니다")
    }

    pub fn path_exists() -> Self {
        Self::new(ErrorCode::PathExists, "같은 이름이 이미 있습니다")
    }

    pub fn sync_required() -> Self {
        Self::new(ErrorCode::SyncRequired, "sync를 켜야 합니다")
    }

    pub fn config_invalid(detail: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::ConfigInvalid, format!("프로젝트 설정 파일을 읽을 수 없습니다: {detail}"))
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        Self::new(ErrorCode::Io, e.to_string())
    }
}

impl From<git2::Error> for AppError {
    fn from(e: git2::Error) -> Self {
        Self::new(ErrorCode::Io, e.message().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_app_error_serializes_code_and_message() {
        let json = serde_json::to_value(AppError::new(ErrorCode::NotAProject, "안내")).unwrap();
        assert_eq!(json, serde_json::json!({ "code": "NOT_A_PROJECT", "message": "안내" }));
    }

    #[test]
    fn contract_error_codes_match_ipc_ts() {
        let codes = [
            (ErrorCode::NotAProject, "NOT_A_PROJECT"),
            (ErrorCode::ConfigInvalid, "CONFIG_INVALID"),
            (ErrorCode::PathNotEmpty, "PATH_NOT_EMPTY"),
            (ErrorCode::PrefixInvalid, "PREFIX_INVALID"),
            (ErrorCode::PrefixDuplicate, "PREFIX_DUPLICATE"),
            (ErrorCode::NameInvalid, "NAME_INVALID"),
            (ErrorCode::PathExists, "PATH_EXISTS"),
            (ErrorCode::NotFound, "NOT_FOUND"),
            (ErrorCode::PathOutsideProject, "PATH_OUTSIDE_PROJECT"),
            (ErrorCode::FrontmatterInvalid, "FRONTMATTER_INVALID"),
            (ErrorCode::Conflict, "CONFLICT"),
            (ErrorCode::NoChanges, "NO_CHANGES"),
            (ErrorCode::ReasonEmpty, "REASON_EMPTY"),
            (ErrorCode::AuthorMissing, "AUTHOR_MISSING"),
            (ErrorCode::AuthorInvalid, "AUTHOR_INVALID"),
            (ErrorCode::Io, "IO"),
            (ErrorCode::ServerUrlInvalid, "SERVER_URL_INVALID"),
            (ErrorCode::ServerUnreachable, "SERVER_UNREACHABLE"),
            (ErrorCode::LoginInProgress, "LOGIN_IN_PROGRESS"),
            (ErrorCode::LoginCancelled, "LOGIN_CANCELLED"),
            (ErrorCode::LoginTimeout, "LOGIN_TIMEOUT"),
            (ErrorCode::LoginDenied, "LOGIN_DENIED"),
            (ErrorCode::LoginFailed, "LOGIN_FAILED"),
            (ErrorCode::EmailNotVerified, "EMAIL_NOT_VERIFIED"),
            (ErrorCode::RateLimited, "RATE_LIMITED"),
            (ErrorCode::OpenBrowserFailed, "OPEN_BROWSER_FAILED"),
            (ErrorCode::NotSignedIn, "NOT_SIGNED_IN"),
            (ErrorCode::Forbidden, "FORBIDDEN"),
            (ErrorCode::Quota, "QUOTA"),
            (ErrorCode::TooLarge, "TOO_LARGE"),
            (ErrorCode::AlreadyUploaded, "ALREADY_UPLOADED"),
            (ErrorCode::UnrecordedChanges, "UNRECORDED_CHANGES"),
            (ErrorCode::OwnerRequired, "OWNER_REQUIRED"),
            (ErrorCode::InvalidInput, "INVALID_INPUT"),
            (ErrorCode::SyncRequired, "SYNC_REQUIRED"),
            (ErrorCode::Unsupported, "UNSUPPORTED"),
        ];
        for (code, text) in codes {
            assert_eq!(serde_json::to_value(code).unwrap(), serde_json::json!(text));
            assert_eq!(ErrorCode::from_code(text), Some(code));
        }
        assert_eq!(ErrorCode::from_code("NOPE"), None);
    }
}
