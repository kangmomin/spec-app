#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tempfile::TempDir;
use tower::ServiceExt;

use spec_app_server::{
    AppState, Audience, BoxFuture, Config, ExchangeError, IdTokenClaims, IdentityProvider,
    MIGRATOR, router,
};

pub const PUBLIC_URL: &str = "https://spec.example.test";
pub const CLIENT_ID: &str = "test-client.apps.googleusercontent.com";
pub const FAKE_AUTHORIZE: &str = "https://accounts.google.test/o/oauth2/v2/auth";
pub const SID: &str = "__Host-sid";
pub const TX: &str = "__Host-oauth_tx";
pub const INDEX_MARKER: &str = "spec-web-index-marker";
pub const APP_PORT: u16 = 53123;
pub const APP_STATE: &str = "YXBwLXN0YXRlLWZvci10ZXN0cw";
// Why: RFC 7636 부록 B 값이라 challenge 계산을 테스트 안에서 다시 하지 않아도 된다.
pub const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
pub const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
pub const DB_IGNORE: &str = "TEST_DATABASE_URL 필요";

pub fn test_config(web_dir: &TempDir) -> Config {
    Config {
        database_url: "postgres://unused".into(),
        google_client_id: CLIENT_ID.into(),
        google_client_secret: "test-secret".into(),
        public_url: PUBLIC_URL.into(),
        port: 8080,
        web_dir: web_dir.path().to_path_buf(),
        ip_header: None,
        trust_proxy_hops: 0,
        auth_rate_limit: 30,
        api_rate_limit: 300,
    }
}

#[derive(Default)]
pub struct FakeGoogle {
    responses: Mutex<HashMap<String, Result<IdTokenClaims, ExchangeError>>>,
    pub authorize_calls: Mutex<Vec<(String, String)>>,
    pub exchange_calls: Mutex<Vec<(String, String)>>,
}

impl FakeGoogle {
    pub fn set(&self, code: &str, result: Result<IdTokenClaims, ExchangeError>) {
        self.responses.lock().unwrap().insert(code.into(), result);
    }

    pub fn exchange_count(&self) -> usize {
        self.exchange_calls.lock().unwrap().len()
    }
}

impl IdentityProvider for FakeGoogle {
    fn authorize_url(&self, state: &str, redirect_uri: &str) -> String {
        self.authorize_calls
            .lock()
            .unwrap()
            .push((state.into(), redirect_uri.into()));
        format!("{FAKE_AUTHORIZE}?state={state}")
    }

    fn exchange<'a>(
        &'a self,
        code: &'a str,
        redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<IdTokenClaims, ExchangeError>> {
        Box::pin(async move {
            self.exchange_calls
                .lock()
                .unwrap()
                .push((code.into(), redirect_uri.into()));
            self.responses
                .lock()
                .unwrap()
                .get(code)
                .cloned()
                .unwrap_or_else(|| Err(ExchangeError("unknown code".into())))
        })
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub fn claims(sub: &str, email: &str, name: Option<&str>) -> IdTokenClaims {
    IdTokenClaims {
        iss: "https://accounts.google.com".into(),
        aud: Audience::One(CLIENT_ID.into()),
        azp: None,
        exp: now_unix() + 3600,
        sub: Some(sub.into()),
        email: Some(email.into()),
        email_verified: Some(true),
        name: name.map(str::to_string),
    }
}

pub struct TestApp {
    pub router: Router,
    pub google: Arc<FakeGoogle>,
    pub pool: PgPool,
    _web_dir: TempDir,
}

fn web_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("임시 폴더");
    std::fs::write(
        dir.path().join("index.html"),
        format!("<!doctype html><title>{INDEX_MARKER}</title>"),
    )
    .expect("index.html");
    dir
}

fn build(pool: PgPool, dir: TempDir, adjust: impl FnOnce(&mut Config)) -> TestApp {
    let mut cfg = test_config(&dir);
    adjust(&mut cfg);
    let google = Arc::new(FakeGoogle::default());
    let state = AppState::new(cfg, pool.clone(), google.clone());
    TestApp {
        router: router(state),
        google,
        pool,
        _web_dir: dir,
    }
}

// Why: DB 없이 도는 테스트용. 연결하지 않는 pool이라 DB를 쓰면 1초 안에 실패한다.
pub fn app_without_db(adjust: impl FnOnce(&mut Config)) -> TestApp {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy("postgres://nobody:nothing@127.0.0.1:1/none")
        .expect("lazy pool");
    build(pool, web_dir(), adjust)
}

static SCHEMA_SEQ: AtomicU64 = AtomicU64::new(0);

// Why: 테스트마다 새 스키마를 만들어 병렬 테스트끼리 행이 섞이지 않게 한다.
pub async fn app_with_db(adjust: impl FnOnce(&mut Config)) -> TestApp {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL 환경 변수 필요");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!(
        "t_{}_{}_{}",
        std::process::id(),
        nanos,
        SCHEMA_SEQ.fetch_add(1, Ordering::SeqCst)
    );

    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("테스트 DB 연결");
    // Why: 스키마 이름은 이 함수가 숫자로만 만든 값이라 직접 넣어도 안전하다.
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .expect("스키마 생성");
    admin.close().await;

    let opts = PgConnectOptions::from_str(&url)
        .expect("DB 주소")
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect_with(opts)
        .await
        .expect("스키마 연결");
    MIGRATOR.run(&pool).await.expect("마이그레이션");
    build(pool, web_dir(), adjust)
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("JSON 아님({e}): {}", self.text()))
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .map(|v| v.to_str().expect("헤더 문자열").to_string())
    }

    pub fn location(&self) -> String {
        self.header("location")
            .unwrap_or_else(|| panic!("Location 없음 (status {})", self.status))
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect()
    }

    pub fn set_cookie(&self, name: &str) -> Option<String> {
        self.set_cookies()
            .into_iter()
            .find(|c| c.starts_with(&format!("{name}=")))
    }
}

pub fn cookie_value(set_cookie: &str) -> String {
    let first = set_cookie.split(';').next().unwrap();
    first.split_once('=').unwrap().1.to_string()
}

pub fn cookie_attrs(set_cookie: &str) -> Vec<String> {
    set_cookie
        .split(';')
        .skip(1)
        .map(|a| a.trim().to_ascii_lowercase())
        .collect()
}

pub fn has_attr(set_cookie: &str, attr: &str) -> bool {
    cookie_attrs(set_cookie)
        .iter()
        .any(|a| a == &attr.to_ascii_lowercase())
}

pub fn assert_removal(set_cookie: &str) {
    assert_eq!(cookie_value(set_cookie), "", "삭제 쿠키 값이 비어 있지 않음: {set_cookie}");
    for a in ["Secure", "Path=/", "Max-Age=0"] {
        assert!(has_attr(set_cookie, a), "{a} 없음: {set_cookie}");
    }
}

pub fn query_param(url: &str, key: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key).then(|| v.to_string())
    })
}

pub fn url_base(url: &str) -> &str {
    url.split_once('?').map(|(b, _)| b).unwrap_or(url)
}

pub fn peer() -> SocketAddr {
    "203.0.113.7:40000".parse().unwrap()
}

pub fn req(method: Method, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .extension(ConnectInfo(peer()))
}

pub fn get(uri: &str) -> Request<Body> {
    req(Method::GET, uri).body(Body::empty()).unwrap()
}

pub fn get_with_cookie(uri: &str, cookie: &str) -> Request<Body> {
    req(Method::GET, uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

pub fn get_with_bearer(uri: &str, token: &str) -> Request<Body> {
    req(Method::GET, uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

pub fn post_json(uri: &str, body: &Value) -> Request<Body> {
    req(Method::POST, uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

pub async fn send(router: &Router, request: Request<Body>) -> Resp {
    let resp = router.clone().oneshot(request).await.expect("응답");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("본문")
        .to_vec();
    Resp {
        status,
        headers,
        body,
    }
}

// Why: 계약 예시와 응답을 값이 아닌 키 구조(키 이름과 값 종류)로 비교한다.
pub fn json_shape(v: &Value) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), json_shape(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(json_shape).collect()),
        Value::String(_) => Value::from("string"),
        Value::Number(_) => Value::from("number"),
        Value::Bool(_) => Value::from("bool"),
        Value::Null => Value::from("null"),
    }
}

pub fn assert_same_shape(actual: &Value, contract_json: &str) {
    let contract: Value = serde_json::from_str(contract_json).expect("계약 예시 JSON");
    assert_eq!(json_shape(actual), json_shape(&contract), "응답: {actual}");
}

pub fn sha256(s: &str) -> Vec<u8> {
    Sha256::digest(s.as_bytes()).to_vec()
}

pub struct Started {
    pub resp: Resp,
    pub state: String,
    pub tx_cookie: String,
}

impl Started {
    pub fn cookie_header(&self) -> String {
        format!("{TX}={}", cookie_value(&self.tx_cookie))
    }
}

async fn start(app: &TestApp, uri: &str) -> Started {
    let resp = send(&app.router, get(uri)).await;
    assert_eq!(resp.status, StatusCode::FOUND, "start 실패: {}", resp.text());
    let location = resp.location();
    let state = query_param(&location, "state").expect("Google 주소에 state 없음");
    let tx_cookie = resp.set_cookie(TX).expect("oauth_tx 쿠키 없음");
    Started {
        resp,
        state,
        tx_cookie,
    }
}

pub async fn start_web(app: &TestApp) -> Started {
    start(app, "/auth/google/start?client=web").await
}

pub async fn start_app(app: &TestApp) -> Started {
    start(
        app,
        &format!(
            "/auth/google/start?client=app&port={APP_PORT}&challenge={CHALLENGE}&state={APP_STATE}"
        ),
    )
    .await
}

pub async fn callback(app: &TestApp, started: &Started, query: &str) -> Resp {
    send(
        &app.router,
        get_with_cookie(
            &format!("/auth/google/callback?{query}"),
            &started.cookie_header(),
        ),
    )
    .await
}

static CODE_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn next_code() -> String {
    format!("google-code-{}", CODE_SEQ.fetch_add(1, Ordering::SeqCst))
}

// Why: 웹 로그인 성공까지 진행하고 세션 쿠키 값을 돌려준다.
pub async fn web_login_with(app: &TestApp, c: IdTokenClaims, extra_cookie: Option<&str>) -> Resp {
    let started = start_web(app).await;
    let code = next_code();
    app.google.set(&code, Ok(c));
    let mut cookie = started.cookie_header();
    if let Some(extra) = extra_cookie {
        cookie = format!("{cookie}; {extra}");
    }
    send(
        &app.router,
        get_with_cookie(
            &format!("/auth/google/callback?code={code}&state={}", started.state),
            &cookie,
        ),
    )
    .await
}

pub async fn web_login(app: &TestApp, sub: &str, email: &str) -> String {
    let resp = web_login_with(app, claims(sub, email, Some("Web User")), None).await;
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    let sid = resp.set_cookie(SID).expect("세션 쿠키 없음");
    cookie_value(&sid)
}

pub async fn app_code(app: &TestApp, c: IdTokenClaims) -> String {
    let started = start_app(app).await;
    let code = next_code();
    app.google.set(&code, Ok(c));
    let resp = callback(app, &started, &format!("code={code}&state={}", started.state)).await;
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    query_param(&resp.location(), "code").expect("앱 1회 코드 없음")
}

pub async fn app_login(app: &TestApp, sub: &str, email: &str) -> String {
    let code = app_code(app, claims(sub, email, Some("App User"))).await;
    let resp = send(
        &app.router,
        post_json(
            "/auth/app/token",
            &serde_json::json!({ "code": code, "verifier": VERIFIER }),
        ),
    )
    .await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    resp.json()["token"].as_str().expect("token").to_string()
}

pub fn sid_cookie(token: &str) -> String {
    format!("{SID}={token}")
}
