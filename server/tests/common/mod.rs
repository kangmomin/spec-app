#![allow(dead_code)]

pub mod live;

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use git2::{ObjectType, Oid, Repository};
use serde_json::{Value, json};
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
        data_dir: web_dir.path().join("data"),
        project_limit: 5,
        // "100 MB"를 10^8 바이트로 둔다. 테스트는 이 값에 기대지 않고 필요하면 작게 바꾼다.
        project_max_bytes: 100_000_000,
        doc_max_bytes: DOC_MAX,
        object_max_bytes: 16 * 1024 * 1024,
        tree_max_entries: 100_000,
        pack_max_objects: 1_000_000,
        live_enabled: true,
        auto_record_idle_secs: 300,
        auto_record_scan_secs: 30,
        live_room_idle_secs: 60,
        link_max_per_project: 100,
        // Why: 한 테스트가 같은 IP로 토큰 실패를 여러 번 낸다. 실패 상한 테스트만 작게 바꾼다.
        link_fail_limit: 10_000,
        key_max_per_project: 20,
        key_fail_limit: 10_000,
        mcp_rate_limit: 10_000,
        mcp_ip_rate_limit: 10_000,
        key_create_daily_limit: 10_000,
        fault_point: None,
    }
}

pub const DOC_MAX: u64 = 4 * 1024 * 1024;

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
    pub state: AppState,
    pub google: Arc<FakeGoogle>,
    pub pool: PgPool,
    /// 이 앱의 `DATA_DIR` (테스트마다 새 임시 폴더 안).
    pub data_dir: PathBuf,
    web_dir: Arc<TempDir>,
}

impl TestApp {
    /// 같은 DB·`DATA_DIR`을 쓰는 새 서버 상태(서버 재시작). 메모리 상태는 새로 시작한다.
    pub fn restart(&self, adjust: impl FnOnce(&mut Config)) -> TestApp {
        let mut cfg = (*self.state.config).clone();
        cfg.fault_point = None;
        adjust(&mut cfg);
        let google = Arc::new(FakeGoogle::default());
        let state = AppState::new(cfg, self.pool.clone(), google.clone());
        TestApp {
            router: router(state.clone()),
            state,
            google,
            pool: self.pool.clone(),
            data_dir: self.data_dir.clone(),
            web_dir: self.web_dir.clone(),
        }
    }
}

fn web_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("임시 폴더");
    std::fs::write(
        dir.path().join("index.html"),
        format!("<!doctype html><title>{INDEX_MARKER}</title>"),
    )
    .expect("index.html");
    std::fs::create_dir_all(dir.path().join("data")).expect("DATA_DIR");
    dir
}

fn build(pool: PgPool, dir: TempDir, adjust: impl FnOnce(&mut Config)) -> TestApp {
    let mut cfg = test_config(&dir);
    adjust(&mut cfg);
    let data_dir = cfg.data_dir.clone();
    let google = Arc::new(FakeGoogle::default());
    let state = AppState::new(cfg, pool.clone(), google.clone());
    TestApp {
        router: router(state.clone()),
        state,
        google,
        pool,
        data_dir,
        web_dir: Arc::new(dir),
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
    assert_eq!(
        cookie_value(set_cookie),
        "",
        "삭제 쿠키 값이 비어 있지 않음: {set_cookie}"
    );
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
    assert_eq!(
        resp.status,
        StatusCode::FOUND,
        "start 실패: {}",
        resp.text()
    );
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
    let resp = callback(
        app,
        &started,
        &format!("code={code}&state={}", started.state),
    )
    .await;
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

// ===== 묶음 2: 프로젝트 올리기·받기·멤버 테스트 도우미 =====

/// 프로젝트 테스트용 앱. 테스트 하나에서 여러 사람이 로그인하므로 요청 수 제한을 넉넉히 둔다.
pub async fn project_app(adjust: impl FnOnce(&mut Config)) -> TestApp {
    app_with_db(|c| {
        c.auth_rate_limit = 10_000;
        c.api_rate_limit = 10_000;
        adjust(c);
    })
    .await
}

/// `name@example.com`으로 앱 로그인하고 Bearer 토큰을 돌려준다.
pub async fn login(app: &TestApp, name: &str) -> String {
    app_login(app, &format!("sub-{name}"), &format!("{name}@example.com")).await
}

pub async fn user_id(app: &TestApp, email: &str) -> i64 {
    let (id,): (i64,) = sqlx::query_as("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(&app.pool)
        .await
        .expect("사용자 행");
    id
}

pub enum Entry {
    File(Vec<u8>),
    Exec(Vec<u8>),
    Link(String),
}

impl Entry {
    fn mode(&self) -> u32 {
        match self {
            Entry::File(_) => 0o100644,
            Entry::Exec(_) => 0o100755,
            Entry::Link(_) => 0o120000,
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Entry::File(b) | Entry::Exec(b) => b,
            Entry::Link(t) => t.as_bytes(),
        }
    }
}

pub type Files = Vec<(String, Entry)>;

pub fn file(path: &str, content: impl AsRef<[u8]>) -> (String, Entry) {
    (path.into(), Entry::File(content.as_ref().to_vec()))
}

pub fn exec(path: &str, content: impl AsRef<[u8]>) -> (String, Entry) {
    (path.into(), Entry::Exec(content.as_ref().to_vec()))
}

pub fn link(path: &str, target: &str) -> (String, Entry) {
    (path.into(), Entry::Link(target.into()))
}

pub fn without(mut files: Files, path: &str) -> Files {
    files.retain(|(p, _)| p != path);
    files
}

pub fn with(mut files: Files, entry: (String, Entry)) -> Files {
    files.retain(|(p, _)| *p != entry.0);
    files.push(entry);
    files
}

pub const PROJECT_NAME: &str = "수강 정책";
pub const REFUND_DOC: &str = "---\nid: PAY-1\n---\n환불 규칙\n";

pub fn base_config() -> Value {
    json!({
        "version": 1,
        "name": PROJECT_NAME,
        "prefix": "SP",
        "docsRoot": "docs",
        "folderPrefixes": { "결제": "PAY", "수업": "CLS" },
        "lastNumbers": { "SP": 3, "PAY": 2, "CLS": 5 },
        "remoteUrl": "https://git.example.test/spec.git"
    })
}

pub fn config_file(config: &Value) -> (String, Entry) {
    file(
        ".spec/config.json",
        serde_json::to_vec_pretty(config).unwrap(),
    )
}

/// 앱이 만드는 프로젝트 모양: config, `.gitignore`, `.gitattributes`, 폴더 `결제`·`수업`.
pub fn base_files() -> Files {
    vec![
        config_file(&base_config()),
        file(".gitignore", ".spec/*\n!.spec/config.json\n*.spec-tmp\n"),
        file(".gitattributes", "* text=auto eol=lf\n"),
        file("docs/.gitkeep", ""),
        file("docs/개요.md", "---\nid: SP-1\n---\n개요\n"),
        file("docs/결제/.gitkeep", ""),
        file("docs/결제/환불.md", REFUND_DOC),
        file("docs/수업/.gitkeep", ""),
        file("docs/수업/안내.md", "---\nid: CLS-1\n---\n수업 안내\n"),
    ]
}

/// 테스트용 bare 저장소. 객체를 직접 써서 앱이 만들 수 없는(거부해야 할) 트리도 만든다.
pub struct TestRepo {
    _dir: TempDir,
    pub repo: Repository,
    clock: Cell<i64>,
}

impl TestRepo {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("임시 폴더");
        let repo = Repository::init_bare(dir.path()).expect("bare init");
        Self {
            _dir: dir,
            repo,
            clock: Cell::new(1_700_000_000),
        }
    }

    pub fn blob(&self, data: &[u8]) -> Oid {
        self.repo
            .odb()
            .unwrap()
            .write(ObjectType::Blob, data)
            .unwrap()
    }

    // Why: TreeBuilder는 `..`·`.git` 같은 이름을 막는다. 거부 사례를 만들려고 트리 객체를 직접 쓴다.
    pub fn tree(&self, files: &[(String, Entry)]) -> Oid {
        let items: Vec<(Vec<&str>, &Entry)> = files
            .iter()
            .map(|(p, e)| (p.split('/').collect(), e))
            .collect();
        self.write_tree(&items)
    }

    fn write_tree<'a>(&self, items: &[(Vec<&'a str>, &'a Entry)]) -> Oid {
        let mut entries: Vec<(String, u32, Oid)> = Vec::new();
        let mut dirs: BTreeMap<&'a str, Vec<(Vec<&'a str>, &'a Entry)>> = BTreeMap::new();
        for (segs, e) in items {
            if segs.len() == 1 {
                entries.push((segs[0].to_string(), e.mode(), self.blob(e.bytes())));
            } else {
                dirs.entry(segs[0])
                    .or_default()
                    .push((segs[1..].to_vec(), *e));
            }
        }
        for (name, children) in dirs {
            entries.push((name.to_string(), 0o40000, self.write_tree(&children)));
        }
        // Why: Git 트리 정렬은 폴더 이름 끝에 '/'가 붙은 것으로 비교한다.
        entries.sort_by_key(|(name, mode, _)| {
            let mut k = name.as_bytes().to_vec();
            if *mode == 0o40000 {
                k.push(b'/');
            }
            k
        });
        let mut raw = Vec::new();
        for (name, mode, oid) in entries {
            raw.extend_from_slice(format!("{mode:o} {name}\0").as_bytes());
            raw.extend_from_slice(oid.as_bytes());
        }
        self.repo
            .odb()
            .unwrap()
            .write(ObjectType::Tree, &raw)
            .unwrap()
    }

    pub fn commit_tree(&self, tree: Oid, parents: &[Oid]) -> Oid {
        let t = self.clock.get();
        self.clock.set(t + 60);
        let mut raw = format!("tree {tree}\n");
        for p in parents {
            raw.push_str(&format!("parent {p}\n"));
        }
        raw.push_str(&format!(
            "author Test <test@example.com> {t} +0000\ncommitter Test <test@example.com> {t} +0000\n\ncommit {t}\n"
        ));
        self.repo
            .odb()
            .unwrap()
            .write(ObjectType::Commit, raw.as_bytes())
            .unwrap()
    }

    pub fn commit(&self, files: &[(String, Entry)], parents: &[Oid]) -> Oid {
        self.commit_tree(self.tree(files), parents)
    }

    /// head와 모든 조상 commit, 그 트리·blob을 담은 pack과 객체 수.
    pub fn pack_with_count(&self, head: Oid) -> (Vec<u8>, usize) {
        let mut pb = self.repo.packbuilder().unwrap();
        pb.set_threads(1);
        let mut walk = self.repo.revwalk().unwrap();
        walk.push(head).unwrap();
        pb.insert_walk(&mut walk).unwrap();
        let count = pb.object_count();
        let mut buf = git2::Buf::new();
        pb.write_buf(&mut buf).unwrap();
        (buf.to_vec(), count)
    }

    pub fn pack(&self, head: Oid) -> Vec<u8> {
        self.pack_with_count(head).0
    }

    /// 부모 commit은 빼고 이 commit과 그 트리만 담은 pack(이력이 끊긴 pack).
    pub fn pack_commit_only(&self, commit: Oid) -> Vec<u8> {
        let mut pb = self.repo.packbuilder().unwrap();
        pb.set_threads(1);
        pb.insert_commit(commit).unwrap();
        let mut buf = git2::Buf::new();
        pb.write_buf(&mut buf).unwrap();
        buf.to_vec()
    }
}

/// `x.md` 1개인 트리 위에 "같은 하위 트리를 `a`·`b` 두 이름으로 가리키는" 단계를 `levels`번 쌓는다.
/// 객체는 `levels + 2`개뿐이지만 걸으면 방문 항목이 약 2^(levels+1)개다.
pub fn fanout_tree(repo: &TestRepo, levels: usize) -> Oid {
    nested_tree(repo, levels, &["a", "b"])
}

/// `x.md` 1개인 트리를 이름 `names`(모두 같은 하위 트리)로 `levels`번 감싼다.
pub fn nested_tree(repo: &TestRepo, levels: usize, names: &[&str]) -> Oid {
    let mut tb = repo.repo.treebuilder(None).unwrap();
    tb.insert("x.md", repo.blob(b"x"), 0o100644).unwrap();
    let mut tree = tb.write().unwrap();
    for _ in 0..levels {
        let mut tb = repo.repo.treebuilder(None).unwrap();
        for name in names {
            tb.insert(name, tree, 0o040000).unwrap();
        }
        tree = tb.write().unwrap();
    }
    tree
}

/// 기본 프로젝트(`base_files`)의 `docs/` 아래에 `sub` 트리를 폴더 `name`으로 넣은 commit.
pub fn commit_with_docs_subtree(repo: &TestRepo, name: &str, sub: Oid) -> Oid {
    let root = repo.repo.find_tree(repo.tree(&base_files())).unwrap();
    let docs_id = root.get_name("docs").expect("docs 폴더").id();
    let docs = repo.repo.find_tree(docs_id).unwrap();
    let mut docs_b = repo.repo.treebuilder(Some(&docs)).unwrap();
    docs_b.insert(name, sub, 0o040000).unwrap();
    let docs_id = docs_b.write().unwrap();
    let mut root_b = repo.repo.treebuilder(Some(&root)).unwrap();
    root_b.insert("docs", docs_id, 0o040000).unwrap();
    let root_id = root_b.write().unwrap();
    repo.commit_tree(root_id, &[])
}

/// 3개 commit 이력(c1 → c2 → c3). 반환: `[c1, c2, c3]`.
pub fn project_history(repo: &TestRepo) -> Vec<Oid> {
    let files = base_files();
    let c1 = repo.commit(&files, &[]);
    let files = with(files, file("docs/결제/환불-2.md", "---\nid: PAY-2\n---\n"));
    let c2 = repo.commit(&files, &[c1]);
    let files = with(
        files,
        file("docs/개요.md", "---\nid: SP-1\n---\n개요 (고침)\n"),
    );
    let c3 = repo.commit(&files, &[c2]);
    vec![c1, c2, c3]
}

pub enum RawObject {
    Blob(Vec<u8>),
    RefDelta { base: Oid, delta: Vec<u8> },
}

fn push_varint(mut n: u64, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// pack 형식(v2)을 직접 쓴다. PackBuilder가 만들지 않는 delta bomb을 만들 때 쓴다.
pub fn raw_pack(objects: &[RawObject]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use sha1::{Digest, Sha1};

    let mut out = b"PACK".to_vec();
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&(objects.len() as u32).to_be_bytes());
    for o in objects {
        let (kind, data, base) = match o {
            RawObject::Blob(d) => (3u8, d, None),
            RawObject::RefDelta { base, delta } => (7u8, delta, Some(base)),
        };
        let mut size = data.len() as u64;
        let mut byte = (kind << 4) | (size & 0x0f) as u8;
        size >>= 4;
        while size > 0 {
            out.push(byte | 0x80);
            byte = (size & 0x7f) as u8;
            size >>= 7;
        }
        out.push(byte);
        if let Some(b) = base {
            out.extend_from_slice(b.as_bytes());
        }
        let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
        z.write_all(data).unwrap();
        out.extend_from_slice(&z.finish().unwrap());
    }
    let sum = Sha1::digest(&out);
    out.extend_from_slice(sum.as_slice());
    out
}

pub const BOMB_BASE_LEN: usize = 0x10000;

/// 64 KiB base를 `copies`번 복사하는 delta. 명령 1바이트(0x80 = offset 0, 크기 0x10000)가 결과 64 KiB가 된다.
pub fn bomb_delta(copies: usize) -> Vec<u8> {
    let mut d = Vec::new();
    push_varint(BOMB_BASE_LEN as u64, &mut d);
    push_varint((copies * BOMB_BASE_LEN) as u64, &mut d);
    d.extend(std::iter::repeat_n(0x80u8, copies));
    d
}

/// base blob 1개 + `copies` 목록마다 delta 1개(결과 크기 = copies × 64 KiB)인 pack.
pub fn bomb_pack(copies: &[usize]) -> Vec<u8> {
    let base = vec![b'a'; BOMB_BASE_LEN];
    let base_id = Oid::hash_object(ObjectType::Blob, &base).unwrap();
    let mut objects = vec![RawObject::Blob(base)];
    for &c in copies {
        objects.push(RawObject::RefDelta {
            base: base_id,
            delta: bomb_delta(c),
        });
    }
    raw_pack(&objects)
}

/// 받은 pack을 새 bare 저장소에 넣는다(객체가 모두 있는지 확인할 때 쓴다).
pub fn unpack(pack: &[u8]) -> (TempDir, Repository) {
    let dir = tempfile::tempdir().expect("임시 폴더");
    let repo = Repository::init_bare(dir.path()).expect("bare init");
    {
        let odb = repo.odb().unwrap();
        let mut w = odb.packwriter().expect("packwriter");
        w.write_all(pack).expect("pack 쓰기");
        w.commit().expect("pack 색인");
    }
    (dir, repo)
}

/// 22자 base64url 멱등 키.
pub fn idem_key(n: u32) -> String {
    format!("idem-key-{n:013}")
}

/// DB에만 넣는 프로젝트 id(22자).
pub fn fake_project_id(n: u32) -> String {
    format!("fakeProject{n:011}")
}

pub fn bearer(method: Method, uri: &str, token: &str) -> axum::http::request::Builder {
    req(method, uri).header(header::AUTHORIZATION, format!("Bearer {token}"))
}

pub async fn get_as(app: &TestApp, uri: &str, token: &str) -> Resp {
    send(
        &app.router,
        bearer(Method::GET, uri, token).body(Body::empty()).unwrap(),
    )
    .await
}

pub fn upload_req(token: &str, pack: Vec<u8>, head: &str, key: &str) -> Request<Body> {
    bearer(Method::POST, "/api/projects", token)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, pack.len())
        .header("x-spec-head", head)
        .header("idempotency-key", key)
        .body(Body::from(pack))
        .unwrap()
}

pub async fn upload(app: &TestApp, token: &str, pack: Vec<u8>, head: Oid, key: &str) -> Resp {
    send(&app.router, upload_req(token, pack, &head.to_string(), key)).await
}

/// `files`를 commit 1개로 만들어 올린다.
pub async fn upload_files(app: &TestApp, token: &str, files: &Files, key: &str) -> Resp {
    let repo = TestRepo::new();
    let head = repo.commit(files, &[]);
    upload(app, token, repo.pack(head), head, key).await
}

/// 기본 프로젝트(commit 1개)를 올리고 201을 확인한다. 반환: (프로젝트 id, head).
pub async fn upload_ok(app: &TestApp, token: &str, key: &str) -> (String, Oid) {
    let repo = TestRepo::new();
    let head = repo.commit(&base_files(), &[]);
    let resp = upload(app, token, repo.pack(head), head, key).await;
    assert_eq!(
        resp.status,
        StatusCode::CREATED,
        "올리기 실패: {}",
        resp.text()
    );
    let id = resp.json()["id"].as_str().expect("id").to_string();
    (id, head)
}

pub async fn check(app: &TestApp, token: &str, size: u64, key: &str) -> Resp {
    send(
        &app.router,
        bearer(Method::POST, "/api/projects/check", token)
            .header(header::CONTENT_TYPE, "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({ "sizeBytes": size }).to_string()))
            .unwrap(),
    )
    .await
}

/// 저장소 없이 DB에만 owner 프로젝트를 넣는다(개수 상한 시험용). 상한은 owner tuple 수로 센다.
pub async fn insert_owned_project(app: &TestApp, owner: i64, id: &str) {
    sqlx::query(
        "INSERT INTO projects (id, name, created_by, idempotency_key, size_bytes) VALUES ($1, $1, $2, $1, 0)",
    )
    .bind(id)
    .bind(owner)
    .execute(&app.pool)
    .await
    .expect("projects 행");
    sqlx::query(
        "INSERT INTO tuples (project_id, object_type, object_path, relation, subject_user_id) \
         VALUES ($1, 'project', '', 'owner', $2)",
    )
    .bind(id)
    .bind(owner)
    .execute(&app.pool)
    .await
    .expect("owner tuple");
}

/// tuple을 DB에 직접 넣는다(멤버 끝점과 무관하게 권한을 준비할 때).
pub async fn grant(
    app: &TestApp,
    project: &str,
    user: i64,
    object_type: &str,
    path: &str,
    relation: &str,
) {
    sqlx::query(
        "INSERT INTO tuples (project_id, object_type, object_path, relation, subject_user_id) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(project)
    .bind(object_type)
    .bind(path)
    .bind(relation)
    .bind(user)
    .execute(&app.pool)
    .await
    .expect("tuple");
}

pub async fn owner_count(app: &TestApp, user: i64) -> i64 {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM tuples WHERE subject_user_id = $1 AND relation = 'owner'",
    )
    .bind(user)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    n
}

pub fn repo_dir(app: &TestApp, id: &str) -> PathBuf {
    app.data_dir.join("projects").join(format!("{id}.git"))
}

/// 폴더 안 항목 이름(없는 폴더는 빈 목록).
pub fn dir_entries(path: &Path) -> Vec<String> {
    match std::fs::read_dir(path) {
        Ok(rd) => rd
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub fn assert_api_error(resp: &Resp, status: StatusCode, code: &str) {
    assert_eq!(resp.status, status, "{}", resp.text());
    let ct = resp.header("content-type").unwrap_or_default();
    assert!(
        ct.starts_with("application/json"),
        "content-type: {ct} / {}",
        resp.text()
    );
    let body = resp.json();
    assert_eq!(body["code"], code, "{body}");
    assert!(body["message"].is_string(), "{body}");
}

pub fn is_project_id(id: &str) -> bool {
    id.len() == 22
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
