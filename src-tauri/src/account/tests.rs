use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use spec_core::ErrorCode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::Notify;

use super::login::{Opener, TokenResponse};
use super::{
    ACCOUNT_FILE, AccountOptions, AccountState, AccountStatus, Me, MemoryStore, StoredToken, TokenStore, TokenStoreError, http_client,
    normalize_server_url,
};

const APP_TOKEN_OK: &str = include_str!("../../../contract/http/app_token_ok.json");
const ME_OK: &str = include_str!("../../../contract/http/me_ok.json");
const INVALID_CODE: &str = include_str!("../../../contract/http/error_invalid_code.json");
const RATE_LIMITED: &str = include_str!("../../../contract/http/error_rate_limited.json");
const UNAUTHENTICATED: &str = include_str!("../../../contract/http/error_unauthenticated.json");
const EMAIL: &str = "user@example.com";
const NAME: &str = "Example User";
const CODE: &str = "one-time-code-from-server";
const TIMEOUT_MESSAGE: &str = "브라우저가 앱으로 돌아오지 못했습니다";
// Why: 구현이 멈추면 테스트가 끝나지 않는 대신 실패하게 한다.
const WAIT: Duration = Duration::from_secs(10);
// Why: login이 대기 중에 잠금을 쥐면 취소가 이 시간 안에 끝나지 않는다.
const QUICK: Duration = Duration::from_secs(2);

fn issued_token() -> String {
    let body: Value = serde_json::from_str(APP_TOKEN_OK).unwrap();
    body["token"].as_str().unwrap().to_string()
}

async fn within<T>(fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, fut).await.expect("10초 안에 끝나야 한다")
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}


fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn s256(verifier: &str) -> String {
    let hex = spec_core::docs::sha256_hex(verifier.as_bytes());
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    base64url(&bytes)
}

fn is_base64url(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}


#[derive(Default)]
struct Gate {
    arrived: Notify,
    release: Notify,
}

impl Gate {
    async fn pass(&self) {
        self.arrived.notify_one();
        self.release.notified().await;
    }
}

struct Spec {
    health: StatusCode,
    token: StatusCode,
    me: StatusCode,
    logout: StatusCode,
    token_gate: Option<Arc<Gate>>,
    me_gate: Option<Arc<Gate>>,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            health: StatusCode::OK,
            token: StatusCode::OK,
            me: StatusCode::OK,
            logout: StatusCode::NO_CONTENT,
            token_gate: None,
            me_gate: None,
        }
    }
}

#[derive(Default)]
struct Log {
    health: usize,
    token: Vec<Value>,
    me: Vec<Option<String>>,
    logout: Vec<Option<String>>,
}

struct Fake {
    spec: Spec,
    log: Mutex<Log>,
    challenge: Mutex<Option<String>>,
}

fn json_response(status: StatusCode, body: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::to_string)
}

async fn healthz(State(fake): State<Arc<Fake>>) -> Response {
    lock(&fake.log).health += 1;
    (fake.spec.health, "ok").into_response()
}

async fn app_token(State(fake): State<Arc<Fake>>, body: String) -> Response {
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    lock(&fake.log).token.push(request.clone());
    if let Some(gate) = &fake.spec.token_gate {
        gate.pass().await;
    }
    match fake.spec.token {
        StatusCode::OK => {
            let verifier = request["verifier"].as_str().unwrap_or_default();
            let challenge = lock(&fake.challenge).clone();
            if request["code"] != CODE || challenge.as_deref() != Some(s256(verifier).as_str()) {
                return json_response(StatusCode::BAD_REQUEST, INVALID_CODE);
            }
            json_response(StatusCode::OK, APP_TOKEN_OK)
        }
        StatusCode::BAD_REQUEST => json_response(StatusCode::BAD_REQUEST, INVALID_CODE),
        StatusCode::TOO_MANY_REQUESTS => json_response(StatusCode::TOO_MANY_REQUESTS, RATE_LIMITED),
        other => (other, "").into_response(),
    }
}

async fn api_me(State(fake): State<Arc<Fake>>, headers: HeaderMap) -> Response {
    let token = bearer(&headers);
    lock(&fake.log).me.push(token.clone());
    if let Some(gate) = &fake.spec.me_gate {
        gate.pass().await;
    }
    match fake.spec.me {
        StatusCode::OK if token == Some(issued_token()) => json_response(StatusCode::OK, ME_OK),
        StatusCode::OK | StatusCode::UNAUTHORIZED => json_response(StatusCode::UNAUTHORIZED, UNAUTHENTICATED),
        other => (other, "").into_response(),
    }
}

async fn auth_logout(State(fake): State<Arc<Fake>>, headers: HeaderMap) -> Response {
    lock(&fake.log).logout.push(bearer(&headers));
    fake.spec.logout.into_response()
}

struct FakeServer {
    url: String,
    fake: Arc<Fake>,
    task: tokio::task::JoinHandle<()>,
}

impl FakeServer {
    async fn start(spec: Spec) -> Self {
        let fake = Arc::new(Fake { spec, log: Mutex::default(), challenge: Mutex::default() });
        let router = Router::new()
            .route("/healthz", get(healthz))
            .route("/auth/app/token", post(app_token))
            .route("/api/me", get(api_me))
            .route("/auth/logout", post(auth_logout))
            .with_state(fake.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self { url, fake, task }
    }

    fn log(&self) -> MutexGuard<'_, Log> {
        lock(&self.fake.log)
    }

    fn stop(&self) {
        self.task.abort();
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn dead_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    format!("http://127.0.0.1:{port}")
}


#[derive(Clone, Copy)]
enum Hit {
    Code,
    Error(&'static str),
    // Why: 다른 state로 온 요청이다. 앱은 이 요청만 400으로 거절하고 계속 기다려야 한다.
    OtherState(&'static str),
}

struct Opened {
    url: reqwest::Url,
    port: u16,
    state: String,
    challenge: String,
}

fn parse_opened(url: &str) -> Opened {
    let url = reqwest::Url::parse(url).unwrap();
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).unwrap_or_default();
    let port = param("port").parse().unwrap_or(0);
    let (state, challenge) = (param("state"), param("challenge"));
    Opened { url, port, state, challenge }
}

async fn browser_get(port: u16, query: String) -> (u16, String) {
    let request = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let head = format!("GET /callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(head.as_bytes()).await.ok()?;
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw).await;
        Some(String::from_utf8_lossy(&raw).into_owned())
    };
    let text = tokio::time::timeout(Duration::from_secs(5), request).await.ok().flatten().unwrap_or_default();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, text)
}

struct FakeBrowser {
    runtime: Handle,
    fake: Option<Arc<Fake>>,
    hits: Vec<Hit>,
    opened: Mutex<Vec<String>>,
    opened_signal: Notify,
    responses: Arc<Mutex<Vec<(u16, String)>>>,
}

impl FakeBrowser {
    fn new(server: Option<&FakeServer>, hits: &[Hit]) -> Arc<Self> {
        Arc::new(Self {
            runtime: Handle::current(),
            fake: server.map(|s| s.fake.clone()),
            hits: hits.to_vec(),
            opened: Mutex::default(),
            opened_signal: Notify::new(),
            responses: Arc::default(),
        })
    }

    fn idle() -> Arc<Self> {
        Self::new(None, &[])
    }

    fn opened(&self) -> Vec<String> {
        lock(&self.opened).clone()
    }

    async fn wait_opened(&self) {
        within(self.opened_signal.notified()).await;
    }

    async fn responses(&self, count: usize) -> Vec<(u16, String)> {
        within(async {
            loop {
                let got = lock(&self.responses).clone();
                if got.len() >= count {
                    return got;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
    }
}

impl Opener for FakeBrowser {
    fn open(&self, url: &str) -> Result<(), String> {
        lock(&self.opened).push(url.to_string());
        self.opened_signal.notify_one();
        let opened = parse_opened(url);
        if let Some(fake) = &self.fake {
            *lock(&fake.challenge) = Some(opened.challenge.clone());
        }
        let (hits, responses, port, state) = (self.hits.clone(), self.responses.clone(), opened.port, opened.state);
        self.runtime.spawn(async move {
            for hit in hits {
                let query = match hit {
                    Hit::Code => format!("code={CODE}&state={state}"),
                    Hit::Error(value) => format!("error={value}&state={state}"),
                    Hit::OtherState(rest) => format!("{rest}&state=another-login-state-value"),
                };
                let response = browser_get(port, query).await;
                lock(&responses).push(response);
            }
        });
        Ok(())
    }
}


fn options(server_url: &str, login_timeout: Duration) -> AccountOptions {
    AccountOptions {
        default_server_url: server_url.to_string(),
        login_timeout,
        request_timeout: Duration::from_secs(5),
        logout_timeout: Duration::from_secs(3),
    }
}

fn account_with(dir: &Path, server_url: &str, store: Arc<dyn TokenStore>, opener: Arc<dyn Opener>, login_timeout: Duration) -> AccountState {
    AccountState::new(dir.join("app-config"), store, opener, options(server_url, login_timeout))
}

fn account(dir: &Path, server_url: &str, store: Arc<dyn TokenStore>, opener: Arc<dyn Opener>) -> AccountState {
    account_with(dir, server_url, store, opener, Duration::from_secs(600))
}

fn seed(store: &dyn TokenStore, origin: &str) {
    store.save(&StoredToken { origin: origin.to_string(), token: issued_token() }).unwrap();
}

fn stored(store: &dyn TokenStore) -> Option<(String, String)> {
    store.load().ok().flatten().map(|t| (t.origin, t.token))
}

fn account_file(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("app-config").join(ACCOUNT_FILE)).ok()
}

fn spawn_login(state: &AccountState) -> tokio::task::JoinHandle<Result<AccountStatus, spec_core::AppError>> {
    let state = state.clone();
    tokio::spawn(async move { state.login().await })
}

async fn join_login(task: tokio::task::JoinHandle<Result<AccountStatus, spec_core::AppError>>) -> Result<AccountStatus, spec_core::AppError> {
    within(task).await.expect("login 작업이 panic 없이 끝나야 한다")
}

fn error_code(result: Result<AccountStatus, spec_core::AppError>) -> ErrorCode {
    result.expect_err("로그인은 실패해야 한다").code
}

struct FailingSave;

impl TokenStore for FailingSave {
    fn load(&self) -> Result<Option<StoredToken>, TokenStoreError> {
        Ok(None)
    }
    fn save(&self, _: &StoredToken) -> Result<(), TokenStoreError> {
        Err(TokenStoreError)
    }
    fn delete(&self) -> Result<(), TokenStoreError> {
        Ok(())
    }
}


#[test]
fn server_url_is_normalized_to_an_origin() {
    let cases = [
        ("https://spec.example.com", "https://spec.example.com"),
        ("https://spec.example.com/", "https://spec.example.com"),
        ("https://spec.example.com:8443/", "https://spec.example.com:8443"),
        ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
        ("http://localhost:8080/", "http://localhost:8080"),
    ];
    for (input, expected) in cases {
        assert_eq!(normalize_server_url(input).ok().as_deref(), Some(expected), "{input}");
    }
}

#[test]
fn server_url_rejects_non_https_paths_and_queries() {
    let cases = [
        "",
        "spec.example.com",
        "http://spec.example.com",
        "ftp://spec.example.com",
        "https://spec.example.com/app",
        "https://spec.example.com/?next=1",
        "https://spec.example.com?next=1",
    ];
    for input in cases {
        let code = normalize_server_url(input).err().map(|e| e.code);
        assert_eq!(code, Some(ErrorCode::ServerUrlInvalid), "{input:?}");
    }
}


#[test]
fn contract_account_status_serializes_with_ipc_ts_keys() {
    let status = AccountStatus {
        server_url: "https://spec.example.com".into(),
        signed_in: true,
        email: Some(EMAIL.into()),
        name: None,
        login_pending: false,
        reachable: true,
    };

    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!({
            "serverUrl": "https://spec.example.com",
            "signedIn": true,
            "email": EMAIL,
            "name": null,
            "loginPending": false,
            "reachable": true,
        })
    );
}

#[test]
fn contract_http_examples_deserialize_into_app_types() {
    let token: TokenResponse = serde_json::from_str(APP_TOKEN_OK).unwrap();
    let me: Me = serde_json::from_str(ME_OK).unwrap();

    assert_eq!(token.token, issued_token());
    assert_eq!(token.user, Me { email: EMAIL.into(), name: NAME.into() });
    assert_eq!(me, Me { email: EMAIL.into(), name: NAME.into() });
}

#[test]
fn http_client_installs_ring_provider_and_can_be_built_twice() {
    assert!(http_client().is_ok());
    assert!(http_client().is_ok(), "provider가 이미 설치되어 있어도 실패하면 안 된다");
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
}


#[tokio::test(flavor = "multi_thread")]
async fn ct10_login_success_stores_token_in_rust_and_shows_email() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let browser = FakeBrowser::new(Some(&server), &[Hit::Code]);
    let store = Arc::new(MemoryStore::default());
    let state = account(dir.path(), &server.url, store.clone(), browser.clone());

    let status = within(state.login()).await.unwrap();

    assert_eq!(
        status,
        AccountStatus {
            server_url: server.url.clone(),
            signed_in: true,
            email: Some(EMAIL.into()),
            name: Some(NAME.into()),
            login_pending: false,
            reachable: true,
        }
    );
    assert!(!serde_json::to_string(&status).unwrap().contains(&issued_token()), "토큰은 화면에 보내지 않는다");
    assert_eq!(stored(store.as_ref()), Some((server.url.clone(), issued_token())));

    let opened = browser.opened();
    assert_eq!(opened.len(), 1);
    let start = parse_opened(&opened[0]);
    assert_eq!(start.url.origin().ascii_serialization(), server.url);
    assert_eq!(start.url.path(), "/auth/google/start");
    assert!(start.url.query_pairs().any(|(k, v)| k == "client" && v == "app"));
    assert!(start.port >= 1024);
    assert!((16..=128).contains(&start.state.len()) && is_base64url(&start.state), "{}", start.state);
    assert!(start.challenge.len() == 43 && is_base64url(&start.challenge), "{}", start.challenge);

    let token_requests = server.log().token.clone();
    assert_eq!(token_requests.len(), 1);
    assert_eq!(token_requests[0]["code"], CODE);

    let responses = browser.responses(1).await;
    assert_eq!(responses[0].0, 200);
    assert!(responses[0].1.contains("로그인했습니다"), "{}", responses[0].1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct11_login_ignores_callbacks_with_another_state_and_keeps_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let browser = FakeBrowser::new(Some(&server), &[Hit::OtherState("code=stolen-code"), Hit::OtherState("error=cancelled"), Hit::Code]);
    let store = Arc::new(MemoryStore::default());
    let state = account(dir.path(), &server.url, store.clone(), browser.clone());

    let status = within(state.login()).await.unwrap();

    assert!(status.signed_in);
    let responses = browser.responses(3).await;
    assert_eq!(responses[0].0, 400);
    assert_eq!(responses[1].0, 400);
    let token_requests = server.log().token.clone();
    assert_eq!(token_requests.len(), 1, "state가 다른 code는 교환하지 않는다");
    assert_eq!(token_requests[0]["code"], CODE);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct11_callback_errors_end_login_with_mapped_error_codes() {
    let cases = [
        ("cancelled", ErrorCode::LoginDenied),
        ("email", ErrorCode::EmailNotVerified),
        ("rate", ErrorCode::RateLimited),
        ("google", ErrorCode::LoginFailed),
        ("something_new", ErrorCode::LoginFailed),
    ];
    for (value, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let server = FakeServer::start(Spec::default()).await;
        let browser = FakeBrowser::new(Some(&server), &[Hit::Error(value)]);
        let store = Arc::new(MemoryStore::default());
        let state = account(dir.path(), &server.url, store.clone(), browser);

        let code = error_code(within(state.login()).await);
        let after = within(state.status()).await.unwrap();

        assert_eq!(code, expected, "error={value}");
        assert!(server.log().token.is_empty(), "error={value}: 코드 교환을 하지 않는다");
        assert!(!after.signed_in && !after.login_pending, "error={value}");
        assert_eq!(stored(store.as_ref()), None, "error={value}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ct03_token_exchange_failures_map_to_error_codes() {
    let cases = [
        (StatusCode::BAD_REQUEST, ErrorCode::LoginFailed),
        (StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::LoginFailed),
        (StatusCode::BAD_GATEWAY, ErrorCode::LoginFailed),
        (StatusCode::TOO_MANY_REQUESTS, ErrorCode::RateLimited),
    ];
    for (status, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let server = FakeServer::start(Spec { token: status, ..Spec::default() }).await;
        let browser = FakeBrowser::new(Some(&server), &[Hit::Code]);
        let store = Arc::new(MemoryStore::default());
        let state = account(dir.path(), &server.url, store.clone(), browser);

        let code = error_code(within(state.login()).await);

        assert_eq!(code, expected, "/auth/app/token {status}");
        assert_eq!(server.log().token.len(), 1, "{status}");
        assert_eq!(stored(store.as_ref()), None, "{status}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn login_times_out_when_the_browser_does_not_return() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let browser = FakeBrowser::idle();
    let state = account_with(dir.path(), &server.url, Arc::new(MemoryStore::default()), browser.clone(), Duration::from_millis(300));

    let error = within(state.login()).await.expect_err("시간 초과로 끝나야 한다");
    let after = within(state.status()).await.unwrap();

    assert_eq!(error.code, ErrorCode::LoginTimeout);
    assert_eq!(error.message, TIMEOUT_MESSAGE);
    assert_eq!(browser.opened().len(), 1);
    assert!(!after.login_pending && !after.signed_in);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_login_ends_a_waiting_login_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let browser = FakeBrowser::idle();
    let state = account(dir.path(), &server.url, Arc::new(MemoryStore::default()), browser.clone());

    let idle = within(state.cancel_login()).await.unwrap();
    assert!(!idle.login_pending, "진행 중이 아니면 상태만 돌려준다");

    let login = spawn_login(&state);
    browser.wait_opened().await;
    let cancelled = tokio::time::timeout(QUICK, state.cancel_login()).await.expect("login 대기가 cancel_login을 막으면 안 된다").unwrap();
    let result = join_login(login).await;

    assert!(!cancelled.login_pending);
    assert_eq!(error_code(result), ErrorCode::LoginCancelled);
}

#[tokio::test(flavor = "multi_thread")]
async fn second_login_while_pending_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let browser = FakeBrowser::idle();
    let state = account(dir.path(), &server.url, Arc::new(MemoryStore::default()), browser.clone());

    let first = spawn_login(&state);
    browser.wait_opened().await;
    let pending = tokio::time::timeout(QUICK, state.status()).await.expect("대기 중에도 상태를 읽을 수 있어야 한다").unwrap();
    let second = within(state.login()).await;
    within(state.cancel_login()).await.unwrap();
    let _ = join_login(first).await;

    assert!(pending.login_pending);
    assert_eq!(error_code(second), ErrorCode::LoginInProgress);
    assert_eq!(browser.opened().len(), 1, "두 번째 login은 브라우저를 열지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn login_does_not_open_browser_when_server_is_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let down = FakeServer::start(Spec { health: StatusCode::SERVICE_UNAVAILABLE, ..Spec::default() }).await;
    let dead = dead_url().await;

    for url in [dead.as_str(), down.url.as_str()] {
        let browser = FakeBrowser::idle();
        let state = account(dir.path(), url, Arc::new(MemoryStore::default()), browser.clone());

        let code = error_code(within(state.login()).await);

        assert_eq!(code, ErrorCode::ServerUnreachable, "{url}");
        assert!(browser.opened().is_empty(), "{url}: 브라우저를 열지 않는다");
    }
    assert_eq!(down.log().health, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn token_save_failure_is_io_and_logs_out_on_server() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let browser = FakeBrowser::new(Some(&server), &[Hit::Code]);
    let state = account(dir.path(), &server.url, Arc::new(FailingSave), browser);

    let code = error_code(within(state.login()).await);

    assert_eq!(code, ErrorCode::Io);
    assert_eq!(server.log().logout, vec![Some(issued_token())], "저장하지 못한 토큰은 서버에서 로그아웃한다");
}


#[tokio::test(flavor = "multi_thread")]
async fn status_without_token_makes_no_network_call() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let state = account(dir.path(), &server.url, Arc::new(MemoryStore::default()), FakeBrowser::idle());

    let status = within(state.status()).await.unwrap();

    assert_eq!(
        status,
        AccountStatus { server_url: server.url.clone(), signed_in: false, email: None, name: None, login_pending: false, reachable: true }
    );
    assert!(server.log().me.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn ct04_restored_session_is_confirmed_with_api_me() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let store = Arc::new(MemoryStore::default());
    seed(store.as_ref(), &server.url);
    let state = account(dir.path(), &server.url, store.clone(), FakeBrowser::idle());

    let status = within(state.status()).await.unwrap();

    assert!(status.signed_in && status.reachable);
    assert_eq!((status.email.as_deref(), status.name.as_deref()), (Some(EMAIL), Some(NAME)));
    assert_eq!(server.log().me, vec![Some(issued_token())]);
    assert!(account_file(dir.path()).is_some_and(|text| text.contains(EMAIL)), "이메일을 account.json에 캐시한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct04_restored_session_rejected_with_401_signs_out() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec { me: StatusCode::UNAUTHORIZED, ..Spec::default() }).await;
    let store = Arc::new(MemoryStore::default());
    seed(store.as_ref(), &server.url);
    let state = account(dir.path(), &server.url, store.clone(), FakeBrowser::idle());

    let status = within(state.status()).await.unwrap();

    assert!(!status.signed_in && status.reachable);
    assert_eq!(status.email, None);
    assert_eq!(stored(store.as_ref()), None, "401이면 토큰을 지운다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct10_restored_session_with_unreachable_server_shows_cached_email() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let store = Arc::new(MemoryStore::default());
    seed(store.as_ref(), &server.url);
    let first = account(dir.path(), &server.url, store.clone(), FakeBrowser::idle());
    assert!(within(first.status()).await.unwrap().signed_in);
    server.stop();

    // Why: 앱을 다시 시작한 경우다. 메모리 상태 없이 파일 캐시와 저장소만 남는다.
    let restarted = account(dir.path(), &server.url, store.clone(), FakeBrowser::idle());
    let status = within(restarted.status()).await.unwrap();

    assert!(status.signed_in && !status.reachable);
    assert_eq!((status.email.as_deref(), status.name.as_deref()), (Some(EMAIL), Some(NAME)));
    assert_eq!(stored(store.as_ref()), Some((server.url.clone(), issued_token())), "연결 실패로 토큰을 지우지 않는다");
}


#[tokio::test(flavor = "multi_thread")]
async fn ct10_logout_deletes_token_even_when_server_fails() {
    let dir = tempfile::tempdir().unwrap();
    let failing = FakeServer::start(Spec { logout: StatusCode::INTERNAL_SERVER_ERROR, ..Spec::default() }).await;
    let dead = dead_url().await;

    for url in [failing.url.as_str(), dead.as_str()] {
        let store = Arc::new(MemoryStore::default());
        seed(store.as_ref(), url);
        let state = account(dir.path(), url, store.clone(), FakeBrowser::idle());

        let status = within(state.logout()).await.unwrap();

        assert!(!status.signed_in, "{url}");
        assert_eq!((status.email, status.name), (None, None), "{url}");
        assert_eq!(stored(store.as_ref()), None, "{url}");
    }
    assert_eq!(failing.log().logout, vec![Some(issued_token())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_server_url_signs_out_from_the_old_server_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let old = FakeServer::start(Spec::default()).await;
    let store = Arc::new(MemoryStore::default());
    seed(store.as_ref(), &old.url);
    let state = account(dir.path(), &old.url, store.clone(), FakeBrowser::idle());
    assert!(within(state.status()).await.unwrap().signed_in);

    let invalid = within(state.set_server_url("http://spec.example.com")).await;
    assert_eq!(invalid.err().map(|e| e.code), Some(ErrorCode::ServerUrlInvalid));
    assert_eq!(stored(store.as_ref()), Some((old.url.clone(), issued_token())), "잘못된 주소는 아무것도 바꾸지 않는다");

    let status = within(state.set_server_url("https://other.example.com/")).await.unwrap();

    assert_eq!(status.server_url, "https://other.example.com");
    assert!(!status.signed_in);
    assert_eq!(status.email, None);
    assert_eq!(stored(store.as_ref()), None);
    assert_eq!(old.log().logout, vec![Some(issued_token())], "옛 서버에 로그아웃을 시도한다");

    let restarted = account(dir.path(), &old.url, store.clone(), FakeBrowser::idle());
    assert_eq!(within(restarted.status()).await.unwrap().server_url, "https://other.example.com");
}

#[tokio::test(flavor = "multi_thread")]
async fn default_server_url_is_not_written_to_account_json() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start(Spec::default()).await;
    let state = account(dir.path(), &server.url, Arc::new(MemoryStore::default()), FakeBrowser::idle());

    let status = within(state.set_server_url(&format!("{}/", server.url))).await.unwrap();

    assert_eq!(status.server_url, server.url);
    assert_eq!(account_file(dir.path()), None);
}


struct Interrupted {
    result: Result<AccountStatus, spec_core::AppError>,
    store: Arc<MemoryStore>,
    server: FakeServer,
    state: AccountState,
    _dir: tempfile::TempDir,
}

async fn exchange_interrupted_by(action: impl AsyncFnOnce(&AccountState)) -> Interrupted {
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(Gate::default());
    let server = FakeServer::start(Spec { token_gate: Some(gate.clone()), ..Spec::default() }).await;
    let browser = FakeBrowser::new(Some(&server), &[Hit::Code]);
    let store = Arc::new(MemoryStore::default());
    let state = account(dir.path(), &server.url, store.clone(), browser);

    let login = spawn_login(&state);
    within(gate.arrived.notified()).await;
    tokio::time::timeout(QUICK, action(&state)).await.expect("코드 교환 중에도 명령이 막히면 안 된다");
    gate.release.notify_one();
    let result = join_login(login).await;
    // Why: 버린 토큰의 서버 로그아웃은 login이 끝난 뒤에 올 수 있다.
    tokio::time::sleep(Duration::from_millis(200)).await;
    Interrupted { result, store, server, state, _dir: dir }
}

#[tokio::test(flavor = "multi_thread")]
async fn ct13_cancel_during_code_exchange_does_not_store_the_old_token() {
    let Interrupted { result, store, server, state, .. } = exchange_interrupted_by(async |s| {
        s.cancel_login().await.unwrap();
    })
    .await;

    assert_eq!(error_code(result), ErrorCode::LoginCancelled);
    assert_eq!(stored(store.as_ref()), None);
    assert!(!within(state.status()).await.unwrap().signed_in);
    assert_eq!(server.log().logout, vec![Some(issued_token())], "버리는 토큰은 서버에서 로그아웃한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct13_server_url_change_during_code_exchange_does_not_store_the_old_token() {
    let Interrupted { result, store, server, state, .. } = exchange_interrupted_by(async |s| {
        s.set_server_url("https://other.example.com").await.unwrap();
    })
    .await;

    assert!(result.is_err());
    assert_eq!(stored(store.as_ref()), None);
    let after = within(state.status()).await.unwrap();
    assert_eq!(after.server_url, "https://other.example.com");
    assert!(!after.signed_in);
    assert_eq!(server.log().logout, vec![Some(issued_token())], "버리는 토큰은 발급한 서버에서 로그아웃한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct13_logout_during_code_exchange_does_not_store_the_old_token() {
    let Interrupted { result, store, server, state, .. } = exchange_interrupted_by(async |s| {
        s.logout().await.unwrap();
    })
    .await;

    assert!(result.is_err());
    assert_eq!(stored(store.as_ref()), None);
    assert!(!within(state.status()).await.unwrap().signed_in);
    assert!(server.log().logout.contains(&Some(issued_token())), "버리는 토큰은 서버에서 로그아웃한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct13_late_api_me_response_does_not_overwrite_new_state() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(Gate::default());
    let server = FakeServer::start(Spec { me_gate: Some(gate.clone()), ..Spec::default() }).await;
    let store = Arc::new(MemoryStore::default());
    seed(store.as_ref(), &server.url);
    let state = account(dir.path(), &server.url, store.clone(), FakeBrowser::idle());

    let reading = {
        let state = state.clone();
        tokio::spawn(async move { state.status().await })
    };
    within(gate.arrived.notified()).await;
    let logged_out = tokio::time::timeout(QUICK, state.logout()).await.expect("/api/me 대기가 logout을 막으면 안 된다").unwrap();
    gate.release.notify_one();
    let _ = within(reading).await;
    let after = within(state.status()).await.unwrap();

    assert!(!logged_out.signed_in);
    assert!(!after.signed_in);
    assert_eq!((after.email, after.name), (None, None));
    assert_eq!(stored(store.as_ref()), None);
    assert!(!account_file(dir.path()).is_some_and(|text| text.contains(EMAIL)), "늦은 응답의 이메일을 캐시하지 않는다");
}
