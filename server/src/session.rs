use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::AppState;
use crate::auth::session_cookie_name;
use crate::config::Config;
use crate::error::{ApiError, ErrorCode};

pub const SESSION_TTL_DAYS: i64 = 30;
const MAX_TOKEN_LEN: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Web,
    App,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::App => "app",
        }
    }
}

pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS 난수");
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// 요청이 어떤 자격 증명을 보냈는지. Bearer가 있으면 쿠키는 보지 않는다.
#[derive(Debug, PartialEq, Eq)]
pub enum Credential {
    Bearer(String),
    Cookie(String),
    /// Authorization 헤더가 있지만 Bearer 형식이 아님.
    Invalid,
    None,
}

pub fn credential(headers: &HeaderMap, config: &Config) -> Credential {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let token = value
            .to_str()
            .ok()
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, t)| t.trim())
            .filter(|t| !t.is_empty());
        return match token {
            Some(t) => Credential::Bearer(t.to_string()),
            None => Credential::Invalid,
        };
    }
    match read_cookie(headers, session_cookie_name(config)) {
        Some(t) if !t.is_empty() => Credential::Cookie(t),
        _ => Credential::None,
    }
}

pub fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
}

pub async fn create_session(
    pool: &PgPool,
    user_id: i64,
    kind: SessionKind,
) -> Result<String, sqlx::Error> {
    let token = new_token();
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, kind, expires_at) \
         VALUES ($1, $2, $3, now() + make_interval(days => $4::int))",
    )
    .bind(hash_token(&token).as_slice())
    .bind(user_id)
    .bind(kind.as_str())
    .bind(SESSION_TTL_DAYS as i32)
    .execute(pool)
    .await?;
    Ok(token)
}

pub async fn delete_session(
    pool: &PgPool,
    token: &str,
    kind: SessionKind,
) -> Result<(), sqlx::Error> {
    if token.len() > MAX_TOKEN_LEN {
        return Ok(());
    }
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1 AND kind = $2")
        .bind(hash_token(token).as_slice())
        .bind(kind.as_str())
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub user_id: i64,
    pub email: String,
    pub name: String,
    pub kind: SessionKind,
    pub token_hash: [u8; 32],
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let (token, kind) = match credential(&parts.headers, &state.config) {
            Credential::Bearer(t) => (t, SessionKind::App),
            Credential::Cookie(t) => (t, SessionKind::Web),
            Credential::Invalid | Credential::None => {
                return Err(ErrorCode::Unauthenticated.into());
            }
        };
        if token.len() > MAX_TOKEN_LEN {
            return Err(ErrorCode::Unauthenticated.into());
        }
        let token_hash = hash_token(&token);
        let row: Option<(i64, String, String)> = sqlx::query_as(
            "SELECT u.id, u.email, u.name FROM sessions s JOIN users u ON u.id = s.user_id \
             WHERE s.token_hash = $1 AND s.kind = $2 AND s.expires_at > now()",
        )
        .bind(token_hash.as_slice())
        .bind(kind.as_str())
        .fetch_optional(&state.pool)
        .await?;
        let (user_id, email, name) =
            row.ok_or_else(|| ApiError::new(ErrorCode::Unauthenticated))?;
        Ok(Self {
            user_id,
            email,
            name,
            kind,
            token_hash,
        })
    }
}

// Why: 쿠키는 브라우저가 다른 사이트 요청에도 붙이므로, 쿠키로 인증하는 변경 요청은 같은 출처에서 온 것만 받는다.
pub async fn require_same_origin(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    // Why: /mcp는 쿠키를 쓰지 않고, Origin이 있는 요청은 핸들러가 모두 거부한다.
    let path = request.uri().path();
    let mcp = path == "/mcp" || path.starts_with("/mcp/");
    let mutating = !mcp
        && matches!(
            *request.method(),
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        );
    if mutating
        && matches!(
            credential(request.headers(), &state.config),
            Credential::Cookie(_)
        )
    {
        let origin_ok = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|o| o == state.config.public_origin());
        if !origin_ok {
            return ApiError::new(ErrorCode::Forbidden).into_response();
        }
    }
    next.run(request).await
}
