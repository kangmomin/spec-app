use std::collections::HashMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::AppState;
use crate::config::Config;
use crate::error::{ApiError, ErrorCode, bytes_rejection};
use crate::google::{ClaimsError, VerifiedIdentity, verify_claims};
use crate::invites::apply_invites;
use crate::limit::ClientKey;
use crate::projects::is_project_id;
use crate::session::{
    Credential, SessionKind, create_session, credential, delete_session, hash_token, new_token,
    read_cookie,
};

pub const OAUTH_TX_MAX_AGE_SECS: i64 = 600;
pub const SESSION_MAX_AGE_SECS: i64 = 2_592_000;
pub const APP_CODE_TTL_SECS: i64 = 300;

const MIN_PORT: u16 = 1024;
const MAX_CODE_LEN: usize = 128;
// Why: 정상 쿠키는 수백 바이트라, 큰 값은 디코딩하기 전에 버린다.
pub const MAX_TX_COOKIE_LEN: usize = 2048;
const APP_FAILURE_TEXT: &str = "로그인하지 못했습니다. 앱에서 취소를 누르고 다시 시도하십시오";
const BAD_START_TEXT: &str = "로그인 요청이 올바르지 않습니다";
const WEB_HOME: &str = "/projects";
const MAX_NEXT_DOC_ID_LEN: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientKind {
    Web,
    App,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTx {
    pub state: String,
    pub client: ClientKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

impl OAuthTx {
    pub fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("OAuthTx 직렬화"))
    }

    // Why: 쿠키는 브라우저가 돌려주는 값이라 start와 같은 형식 검사를 다시 한다.
    pub fn decode(value: &str) -> Option<Self> {
        if value.len() > MAX_TX_COOKIE_LEN {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
        let tx: Self = serde_json::from_slice(&bytes).ok()?;
        tx.is_well_formed().then_some(tx)
    }

    fn is_well_formed(&self) -> bool {
        if !is_base64url(&self.state, 16, 128) {
            return false;
        }
        match self.client {
            ClientKind::Web => {
                self.port.is_none()
                    && self.challenge.is_none()
                    && self.app_state.is_none()
                    && self.next.as_deref().is_none_or(is_safe_next)
            }
            ClientKind::App => {
                self.next.is_none()
                    && self.port.is_some_and(|p| p >= MIN_PORT)
                    && self.challenge.as_deref().is_some_and(is_valid_challenge)
                    && self.app_state.as_deref().is_some_and(is_valid_app_state)
            }
        }
    }

    fn failure_location(&self, failure: LoginFailure) -> String {
        match (self.client, self.port, self.app_state.as_deref()) {
            (ClientKind::App, Some(port), Some(app_state)) => format!(
                "http://127.0.0.1:{port}/callback?error={}&state={app_state}",
                failure.as_str()
            ),
            _ => web_failure_location(failure),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginFailure {
    State,
    Cancelled,
    Email,
    Google,
    Rate,
}

impl LoginFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Cancelled => "cancelled",
            Self::Email => "email",
            Self::Google => "google",
            Self::Rate => "rate",
        }
    }
}

fn web_failure_location(failure: LoginFailure) -> String {
    format!("/login?error={}", failure.as_str())
}

// Why: 열린 이동(open redirect)을 막으려고 웹 화면 주소 몇 가지만 정확히 받는다.
// `^/projects$` 또는 `^/p/{22자 id}(/share)?(\?doc={docId})?$`, docId는 `[A-Za-z0-9][A-Za-z0-9_-]{0,63}`.
pub fn is_safe_next(next: &str) -> bool {
    if next == WEB_HOME {
        return true;
    }
    let Some(rest) = next.strip_prefix("/p/") else {
        return false;
    };
    let (Some(id), Some(rest)) = (rest.get(..22), rest.get(22..)) else {
        return false;
    };
    if !is_project_id(id) {
        return false;
    }
    let rest = rest.strip_prefix("/share").unwrap_or(rest);
    if rest.is_empty() {
        return true;
    }
    let Some(doc) = rest.strip_prefix("?doc=") else {
        return false;
    };
    doc.len() <= MAX_NEXT_DOC_ID_LEN
        && doc
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && doc
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_base64url(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_valid_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

// Why: S256만 받으므로 challenge는 항상 SHA-256(32바이트)의 base64url, 43자다.
pub fn is_valid_challenge(challenge: &str) -> bool {
    is_base64url(challenge, 43, 43)
}

pub fn is_valid_app_state(state: &str) -> bool {
    is_base64url(state, 16, 128)
}

pub fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || raw.len() > 5 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u16>().ok().filter(|p| *p >= MIN_PORT)
}

pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    constant_time_eq(s256_challenge(verifier).as_bytes(), challenge.as_bytes())
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn session_cookie_name(config: &Config) -> &'static str {
    if config.secure_cookies() {
        "__Host-sid"
    } else {
        "sid"
    }
}

pub fn oauth_tx_cookie_name(config: &Config) -> &'static str {
    if config.secure_cookies() {
        "__Host-oauth_tx"
    } else {
        "oauth_tx"
    }
}

fn cookie(config: &Config, name: &str, value: &str, max_age: i64) -> String {
    let secure = if config.secure_cookies() {
        "; Secure"
    } else {
        ""
    };
    format!("{name}={value}; HttpOnly{secure}; SameSite=Lax; Path=/; Max-Age={max_age}")
}

pub fn session_cookie(config: &Config, token: &str) -> String {
    cookie(
        config,
        session_cookie_name(config),
        token,
        SESSION_MAX_AGE_SECS,
    )
}

pub fn session_cookie_removal(config: &Config) -> String {
    cookie(config, session_cookie_name(config), "", 0)
}

pub fn oauth_tx_cookie(config: &Config, tx: &OAuthTx) -> String {
    cookie(
        config,
        oauth_tx_cookie_name(config),
        &tx.encode(),
        OAUTH_TX_MAX_AGE_SECS,
    )
}

pub fn oauth_tx_cookie_removal(config: &Config) -> String {
    cookie(config, oauth_tx_cookie_name(config), "", 0)
}

// Why: Host 헤더는 요청자가 바꿀 수 있으므로 Google에 넘기는 주소는 설정값으로만 만든다.
pub fn redirect_uri(config: &Config) -> String {
    format!("{}/auth/google/callback", config.public_url)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/google/start", get(start))
        .route("/google/callback", get(callback))
        .route("/app/token", post(app_token))
        .route("/logout", post(logout))
        .fallback(crate::error::not_found)
}

fn query_map(uri: &Uri) -> HashMap<String, String> {
    Query::<HashMap<String, String>>::try_from_uri(uri)
        .map(|q| q.0)
        .unwrap_or_default()
}

fn redirect(location: &str, cookies: &[String]) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    let headers = resp.headers_mut();
    let Ok(location) = HeaderValue::from_str(location) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    headers.insert(header::LOCATION, location);
    for c in cookies {
        let Ok(value) = HeaderValue::from_str(c) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        headers.append(header::SET_COOKIE, value);
    }
    resp
}

fn error_page(text: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"ko\"><head><meta charset=\"utf-8\"><title>{text}</title></head>\
         <body><p>{text}</p></body></html>"
    );
    (StatusCode::BAD_REQUEST, Html(html)).into_response()
}

async fn start(State(state): State<AppState>, ClientKey(key): ClientKey, uri: Uri) -> Response {
    let params = query_map(&uri);
    let tx = match params.get("client").map(String::as_str) {
        Some("web") => OAuthTx {
            state: new_token(),
            client: ClientKind::Web,
            port: None,
            challenge: None,
            app_state: None,
            // Why: 맞지 않는 값은 오류로 막지 않고 버린다. 로그인은 기본 화면으로 끝난다.
            next: params.get("next").filter(|n| is_safe_next(n)).cloned(),
        },
        Some("app") => {
            let port = params.get("port").and_then(|p| parse_port(p));
            let challenge = params.get("challenge").filter(|c| is_valid_challenge(c));
            let app_state = params.get("state").filter(|s| is_valid_app_state(s));
            let (Some(port), Some(challenge), Some(app_state)) = (port, challenge, app_state)
            else {
                return error_page(APP_FAILURE_TEXT);
            };
            OAuthTx {
                state: new_token(),
                client: ClientKind::App,
                port: Some(port),
                challenge: Some(challenge.clone()),
                app_state: Some(app_state.clone()),
                next: None,
            }
        }
        _ => return error_page(BAD_START_TEXT),
    };

    if !state.auth_limiter.check(key, Instant::now()) {
        return redirect(&tx.failure_location(LoginFailure::Rate), &[]);
    }
    let location = state
        .google
        .authorize_url(&tx.state, &redirect_uri(&state.config));
    redirect(&location, &[oauth_tx_cookie(&state.config, &tx)])
}

async fn callback(
    State(state): State<AppState>,
    ClientKey(key): ClientKey,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let config = &state.config;
    let params = query_map(&uri);
    let tx = read_cookie(&headers, oauth_tx_cookie_name(config)).and_then(|v| OAuthTx::decode(&v));
    let Some(tx) = tx else {
        // Why: 쿠키가 없으면 앱 요청인지 알 수 없다. 앱은 브라우저가 돌아오지 않아 시간 초과로 끝난다.
        return redirect(&web_failure_location(LoginFailure::State), &[]);
    };
    let url_state = params.get("state").map_or("", String::as_str);
    if !constant_time_eq(url_state.as_bytes(), tx.state.as_bytes()) {
        // Why: 다른 탭에서 진행 중인 로그인의 쿠키일 수 있으므로 지우지 않는다.
        return match tx.client {
            ClientKind::Web => redirect(&web_failure_location(LoginFailure::State), &[]),
            ClientKind::App => error_page(APP_FAILURE_TEXT),
        };
    }

    let clear_tx = oauth_tx_cookie_removal(config);
    match finish_login(&state, key, &tx, &params, &headers).await {
        Ok((location, Some(session))) => redirect(&location, &[clear_tx, session]),
        Ok((location, None)) => redirect(&location, &[clear_tx]),
        Err(failure) => redirect(&tx.failure_location(failure), &[clear_tx]),
    }
}

async fn finish_login(
    state: &AppState,
    key: std::net::IpAddr,
    tx: &OAuthTx,
    params: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Result<(String, Option<String>), LoginFailure> {
    let config = &state.config;
    if !state.auth_limiter.check(key, Instant::now()) {
        return Err(LoginFailure::Rate);
    }
    if let Some(error) = params.get("error") {
        return Err(match error.as_str() {
            "access_denied" => LoginFailure::Cancelled,
            _ => LoginFailure::Google,
        });
    }
    let code = params
        .get("code")
        .filter(|c| !c.is_empty())
        .ok_or(LoginFailure::Google)?;

    let claims = state
        .google
        .exchange(code, &redirect_uri(config))
        .await
        .map_err(|e| {
            eprintln!("Google 토큰 교환 실패: {}", e.0);
            LoginFailure::Google
        })?;
    let identity =
        verify_claims(&claims, &config.google_client_id, now_unix()).map_err(|e| match e {
            ClaimsError::EmailNotVerified => LoginFailure::Email,
            other => {
                eprintln!("id_token 클레임 거부: {other:?}");
                LoginFailure::Google
            }
        })?;

    let pool = &state.pool;
    let user_id = upsert_user(pool, &identity).await.map_err(db_failure)?;
    match tx.client {
        ClientKind::Web => {
            if let Some(old) = read_cookie(headers, session_cookie_name(config)) {
                delete_session(pool, &old, SessionKind::Web)
                    .await
                    .map_err(db_failure)?;
            }
            let token = create_session(pool, user_id, SessionKind::Web)
                .await
                .map_err(db_failure)?;
            let location = tx.next.clone().unwrap_or_else(|| WEB_HOME.to_string());
            Ok((location, Some(session_cookie(config, &token))))
        }
        ClientKind::App => {
            let (Some(port), Some(challenge), Some(app_state)) =
                (tx.port, tx.challenge.as_deref(), tx.app_state.as_deref())
            else {
                return Err(LoginFailure::Google);
            };
            let code = create_app_code(pool, user_id, challenge)
                .await
                .map_err(db_failure)?;
            Ok((
                format!("http://127.0.0.1:{port}/callback?code={code}&state={app_state}"),
                None,
            ))
        }
    }
}

// Why: 실패 이동 표에 서버 오류 값이 없으므로, DB 오류는 일반 문구가 나오는 google로 보낸다.
fn db_failure(err: sqlx::Error) -> LoginFailure {
    eprintln!("로그인 처리 중 DB 오류: {err}");
    LoginFailure::Google
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn display_name(identity: &VerifiedIdentity, email: &str) -> String {
    match identity.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => email.split('@').next().unwrap_or(email).to_string(),
    }
}

// Why: 사용자 행과 초대 적용을 한 트랜잭션으로 묶어, 로그인 직후 첫 요청부터 초대받은 프로젝트가 보이게 한다.
async fn upsert_user(pool: &PgPool, identity: &VerifiedIdentity) -> Result<i64, sqlx::Error> {
    let email = identity.email.to_lowercase();
    let name = display_name(identity, &email);
    let mut tx = pool.begin().await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO users (google_sub, email, name) VALUES ($1, $2, $3) \
         ON CONFLICT (google_sub) DO UPDATE \
         SET email = EXCLUDED.email, name = EXCLUDED.name, updated_at = now() \
         RETURNING id",
    )
    .bind(&identity.sub)
    .bind(&email)
    .bind(&name)
    .fetch_one(&mut *tx)
    .await?;
    apply_invites(&mut tx, id, &email).await?;
    tx.commit().await?;
    Ok(id)
}

async fn create_app_code(
    pool: &PgPool,
    user_id: i64,
    challenge: &str,
) -> Result<String, sqlx::Error> {
    let code = new_token();
    sqlx::query(
        "INSERT INTO app_codes (code_hash, user_id, challenge, expires_at) \
         VALUES ($1, $2, $3, now() + make_interval(secs => $4::float8))",
    )
    .bind(hash_token(&code).as_slice())
    .bind(user_id)
    .bind(challenge)
    .bind(APP_CODE_TTL_SECS as f64)
    .execute(pool)
    .await?;
    Ok(code)
}

#[derive(Deserialize)]
struct TokenRequest {
    code: String,
    verifier: String,
}

#[derive(Serialize)]
pub struct UserBody {
    pub email: String,
    pub name: String,
}

#[derive(Serialize)]
struct TokenResponse {
    token: String,
    user: UserBody,
}

async fn app_token(
    State(state): State<AppState>,
    ClientKey(key): ClientKey,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<TokenResponse>, ApiError> {
    if !state.auth_limiter.check(key, Instant::now()) {
        return Err(ErrorCode::RateLimited.into());
    }
    let body = body.map_err(|rejection| match bytes_rejection(rejection) {
        e if e.code == ErrorCode::TooLarge => e,
        _ => ApiError::new(ErrorCode::InvalidCode),
    })?;
    let request: TokenRequest =
        serde_json::from_slice(&body).map_err(|_| ApiError::new(ErrorCode::InvalidCode))?;
    if !is_valid_verifier(&request.verifier)
        || request.code.is_empty()
        || request.code.len() > MAX_CODE_LEN
    {
        return Err(ErrorCode::InvalidCode.into());
    }

    // Why: 먼저 지우고 결과를 받으므로 같은 코드로 동시에 온 요청은 1건만 행을 얻는다.
    let row: Option<(i64, String, String, String)> = sqlx::query_as(
        "WITH used AS ( \
           DELETE FROM app_codes WHERE code_hash = $1 AND expires_at > now() \
           RETURNING user_id, challenge \
         ) \
         SELECT used.user_id, used.challenge, u.email, u.name FROM used JOIN users u ON u.id = used.user_id",
    )
    .bind(hash_token(&request.code).as_slice())
    .fetch_optional(&state.pool)
    .await?;
    let Some((user_id, challenge, email, name)) = row else {
        return Err(ErrorCode::InvalidCode.into());
    };
    if !verify_pkce(&request.verifier, &challenge) {
        return Err(ErrorCode::InvalidCode.into());
    }

    let token = create_session(&state.pool, user_id, SessionKind::App).await?;
    Ok(Json(TokenResponse {
        token,
        user: UserBody { email, name },
    }))
}

async fn logout(
    State(state): State<AppState>,
    ClientKey(key): ClientKey,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !state.auth_limiter.check(key, Instant::now()) {
        return Err(ErrorCode::RateLimited.into());
    }
    let token = match credential(&headers, &state.config) {
        Credential::Bearer(token) => {
            delete_session(&state.pool, &token, SessionKind::App).await?;
            Some(token)
        }
        Credential::Cookie(token) => {
            delete_session(&state.pool, &token, SessionKind::Web).await?;
            Some(token)
        }
        Credential::Invalid | Credential::None => None,
    };
    if let Some(token) = token {
        state.hub.close_session(&crate::session::hash_token(&token));
    }
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, session_cookie_removal(&state.config))],
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // Why: 표준 예시 값(RFC 7636 부록 B)으로 S256 계산 결과를 고정한다.
    const RFC_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const RFC_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const SERVER_STATE: &str = "c2VydmVyLXN0YXRlLWV4YW1wbGUtMzItYnl0ZXMtYWJj";

    fn config(public_url: &str) -> Config {
        Config {
            database_url: "postgres://unused".into(),
            google_client_id: "client".into(),
            google_client_secret: "secret".into(),
            public_url: public_url.into(),
            port: 8080,
            web_dir: PathBuf::from("dist-web"),
            ip_header: None,
            trust_proxy_hops: 0,
            auth_rate_limit: 30,
            api_rate_limit: 300,
            data_dir: PathBuf::from("data"),
            project_limit: 5,
            project_max_bytes: 100_000_000,
            doc_max_bytes: 4 * 1024 * 1024,
            object_max_bytes: 16 * 1024 * 1024,
            tree_max_entries: 100_000,
            pack_max_objects: 1_000_000,
            live_enabled: true,
            auto_record_idle_secs: 300,
            auto_record_scan_secs: 30,
            live_room_idle_secs: 60,
            link_max_per_project: 100,
            link_fail_limit: 30,
            key_max_per_project: 20,
            key_fail_limit: 30,
            mcp_rate_limit: 120,
            mcp_ip_rate_limit: 300,
            key_create_daily_limit: 50,
            fault_point: None,
        }
    }

    fn attrs(cookie: &str) -> Vec<String> {
        cookie
            .split(';')
            .skip(1)
            .map(|a| a.trim().to_ascii_lowercase())
            .collect()
    }

    fn has_attr(cookie: &str, attr: &str) -> bool {
        attrs(cookie)
            .iter()
            .any(|a| a == &attr.to_ascii_lowercase())
    }

    fn app_tx() -> OAuthTx {
        OAuthTx {
            state: SERVER_STATE.into(),
            client: ClientKind::App,
            port: Some(53123),
            challenge: Some(RFC_CHALLENGE.into()),
            app_state: Some("YXBwLXN0YXRlLTE2Ynl0ZXM".into()),
            next: None,
        }
    }

    fn web_tx() -> OAuthTx {
        OAuthTx {
            state: SERVER_STATE.into(),
            client: ClientKind::Web,
            port: None,
            challenge: None,
            app_state: None,
            next: None,
        }
    }

    #[test]
    fn verifier_length_must_be_43_to_128() {
        assert!(is_valid_verifier(&"a".repeat(43)));
        assert!(is_valid_verifier(&"a".repeat(128)));
        assert!(!is_valid_verifier(&"a".repeat(42)));
        assert!(!is_valid_verifier(&"a".repeat(129)));
        assert!(!is_valid_verifier(""));
    }

    #[test]
    fn verifier_allows_only_unreserved_characters() {
        assert!(is_valid_verifier(RFC_VERIFIER));
        assert!(is_valid_verifier(&format!("{}-._~", "A1".repeat(20))));
        for bad in ['+', '/', '=', ' ', '%', 'é'] {
            let v = format!("{}{bad}", "a".repeat(43));
            assert!(!is_valid_verifier(&v), "{bad:?} 허용됨");
        }
    }

    #[test]
    fn challenge_must_be_s256_base64url() {
        assert!(is_valid_challenge(RFC_CHALLENGE));
        assert!(!is_valid_challenge(&RFC_CHALLENGE[..42]));
        assert!(!is_valid_challenge(&format!("{RFC_CHALLENGE}A")));
        assert!(!is_valid_challenge(&format!("{}+", &RFC_CHALLENGE[..42])));
        assert!(!is_valid_challenge(&format!("{}=", &RFC_CHALLENGE[..42])));
    }

    #[test]
    fn app_state_must_be_16_to_128_base64url() {
        assert!(is_valid_app_state(&"A".repeat(16)));
        assert!(is_valid_app_state(&"A".repeat(128)));
        assert!(is_valid_app_state("abcDEF0123-_xyz9"));
        assert!(!is_valid_app_state(&"A".repeat(15)));
        assert!(!is_valid_app_state(&"A".repeat(129)));
        for bad in ['.', '~', '+', '/', '=', ' '] {
            let s = format!("{}{bad}", "A".repeat(16));
            assert!(!is_valid_app_state(&s), "{bad:?} 허용됨");
        }
    }

    #[test]
    fn port_must_be_1024_to_65535() {
        assert_eq!(parse_port("1024"), Some(1024));
        assert_eq!(parse_port("53123"), Some(53123));
        assert_eq!(parse_port("65535"), Some(65535));
        for bad in ["1023", "80", "0", "65536", "70000", "-1", "abc", ""] {
            assert_eq!(parse_port(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn s256_matches_rfc7636_vector() {
        assert_eq!(s256_challenge(RFC_VERIFIER), RFC_CHALLENGE);
    }

    #[test]
    fn verify_pkce_accepts_only_matching_verifier() {
        assert!(verify_pkce(RFC_VERIFIER, RFC_CHALLENGE));
        assert!(!verify_pkce(&"a".repeat(43), RFC_CHALLENGE));
        assert!(!verify_pkce(RFC_VERIFIER, &"A".repeat(43)));
    }

    #[test]
    fn oauth_tx_roundtrips_and_is_cookie_safe() {
        for tx in [web_tx(), app_tx()] {
            let encoded = tx.encode();
            assert!(
                encoded
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "base64url 아님: {encoded}"
            );
            assert_eq!(OAuthTx::decode(&encoded), Some(tx));
        }
    }

    #[test]
    fn oauth_tx_decode_rechecks_formats() {
        assert_eq!(OAuthTx::decode("not base64 !!"), None);

        let bad_port = OAuthTx {
            port: Some(80),
            ..app_tx()
        };
        assert_eq!(OAuthTx::decode(&bad_port.encode()), None);

        let no_port = OAuthTx {
            port: None,
            ..app_tx()
        };
        assert_eq!(OAuthTx::decode(&no_port.encode()), None);

        let bad_challenge = OAuthTx {
            challenge: Some("short".into()),
            ..app_tx()
        };
        assert_eq!(OAuthTx::decode(&bad_challenge.encode()), None);

        let bad_app_state = OAuthTx {
            app_state: Some("bad state!".into()),
            ..app_tx()
        };
        assert_eq!(OAuthTx::decode(&bad_app_state.encode()), None);
    }

    #[test]
    fn session_cookie_has_required_attributes() {
        let cfg = config("https://spec.example.test");
        let c = session_cookie(&cfg, "tok123");
        assert!(c.starts_with("__Host-sid=tok123;"), "{c}");
        for a in [
            "HttpOnly",
            "Secure",
            "SameSite=Lax",
            "Path=/",
            "Max-Age=2592000",
        ] {
            assert!(has_attr(&c, a), "{a} 없음: {c}");
        }
        assert!(!attrs(&c).iter().any(|a| a.starts_with("domain")), "{c}");
        assert_eq!(session_cookie_name(&cfg), "__Host-sid");
    }

    #[test]
    fn oauth_tx_cookie_has_required_attributes() {
        let cfg = config("https://spec.example.test");
        let tx = web_tx();
        let c = oauth_tx_cookie(&cfg, &tx);
        assert!(
            c.starts_with(&format!("__Host-oauth_tx={};", tx.encode())),
            "{c}"
        );
        for a in [
            "HttpOnly",
            "Secure",
            "SameSite=Lax",
            "Path=/",
            "Max-Age=600",
        ] {
            assert!(has_attr(&c, a), "{a} 없음: {c}");
        }
        assert_eq!(oauth_tx_cookie_name(&cfg), "__Host-oauth_tx");
    }

    #[test]
    fn removal_cookies_keep_secure_and_path() {
        let cfg = config("https://spec.example.test");
        for (c, name) in [
            (session_cookie_removal(&cfg), "__Host-sid"),
            (oauth_tx_cookie_removal(&cfg), "__Host-oauth_tx"),
        ] {
            assert!(c.starts_with(&format!("{name}=;")), "{c}");
            for a in ["Secure", "Path=/", "Max-Age=0"] {
                assert!(has_attr(&c, a), "{a} 없음: {c}");
            }
        }
    }

    #[test]
    fn http_public_url_drops_host_prefix_and_secure() {
        let cfg = config("http://localhost:8080");
        assert_eq!(session_cookie_name(&cfg), "sid");
        assert_eq!(oauth_tx_cookie_name(&cfg), "oauth_tx");

        let cookies = [
            session_cookie(&cfg, "tok123"),
            oauth_tx_cookie(&cfg, &web_tx()),
            session_cookie_removal(&cfg),
            oauth_tx_cookie_removal(&cfg),
        ];
        for c in cookies {
            assert!(!c.starts_with("__Host-"), "{c}");
            assert!(!has_attr(&c, "Secure"), "{c}");
            assert!(has_attr(&c, "Path=/"), "{c}");
        }
        let s = session_cookie(&cfg, "tok123");
        assert!(s.starts_with("sid=tok123;"), "{s}");
        assert!(
            has_attr(&s, "HttpOnly") && has_attr(&s, "SameSite=Lax"),
            "{s}"
        );
    }

    #[test]
    fn login_failure_values_match_redirect_table() {
        assert_eq!(LoginFailure::State.as_str(), "state");
        assert_eq!(LoginFailure::Cancelled.as_str(), "cancelled");
        assert_eq!(LoginFailure::Email.as_str(), "email");
        assert_eq!(LoginFailure::Google.as_str(), "google");
        assert_eq!(LoginFailure::Rate.as_str(), "rate");
    }
}
