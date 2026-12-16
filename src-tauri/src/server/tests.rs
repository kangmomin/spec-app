//! CT-08(올리기·받기 왕복), CT-09(오류 매핑·401·링크 주소·refresh) 앱 Rust 계약 테스트.
//! 가짜 서버는 axum으로 띄우고, 요청을 모두 기록한다.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use spec_core::access::{Grant, ObjectType, Relation, Role};
use spec_core::author::{Author, AuthorSources};
use spec_core::project::{Config, ProjectCtx, create_project, open_project};
use spec_core::vcs::record::{get_status, record_changes};
use spec_core::{AppError, ErrorCode};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use super::transfer::{download_project, upload_project};
use super::{LinkState, Member, MemberTarget, ServerClient, ServerLink, ServerOptions, ServerProject, read_link};
use crate::account::{AccountOptions, AccountState, MemoryStore, Opener, StoredToken, TokenStore};
use crate::commands::ProjectState;
use crate::mcp::tests::isolate_git;
use crate::recent;

const APP_TOKEN_OK: &str = include_str!("../../../contract/http/app_token_ok.json");
const ME_OK: &str = include_str!("../../../contract/http/me_ok.json");
const UNAUTHENTICATED: &str = include_str!("../../../contract/http/error_unauthenticated.json");
const RATE_LIMITED: &str = include_str!("../../../contract/http/error_rate_limited.json");
const ERROR_QUOTA: &str = include_str!("../../../contract/http/error_quota.json");
const PROJECTS_LIST: &str = include_str!("../../../contract/http/projects_list.json");
const PROJECT_CREATED: &str = include_str!("../../../contract/http/project_created.json");
const PROJECT_CHECK_EXISTING: &str = include_str!("../../../contract/http/project_check_existing.json");
const ACCESS: &str = include_str!("../../../contract/http/access.json");
const FILES: &str = include_str!("../../../contract/http/files.json");
const MEMBERS: &str = include_str!("../../../contract/http/members.json");
const MEMBERS_INVITE_FOLDER: &str = include_str!("../../../contract/http/members_invite_folder.json");
const MANIFEST: &str = include_str!("../../../contract/http/manifest.json");

const PROJECT_ID: &str = "Ab3dEf6hIj9kLm2nOp5qRs";
const PROJECT_NAME: &str = "수강 정책";
const PERMISSION_CHANGED: &str = "권한이 바뀌었습니다. 목록을 다시 여십시오";
const DOWNLOAD_COMMIT: &str = "서버에서 받기";
// Why: 구현이 멈추면 테스트가 끝나지 않는 대신 실패하게 한다.
const WAIT: Duration = Duration::from_secs(20);

fn issued_token() -> String {
    let body: Value = serde_json::from_str(APP_TOKEN_OK).unwrap();
    body["token"].as_str().unwrap().to_string()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn within<T>(fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, fut).await.expect("20초 안에 끝나야 한다")
}

fn author() -> Author {
    Author { name: "테스트 작성자".into(), email: "tester@example.com".into() }
}

fn path_str(path: &Path) -> String {
    path.to_str().unwrap().to_string()
}

fn access_path(kind: &str) -> String {
    format!("GET /api/projects/{PROJECT_ID}/{kind}")
}

fn is_idempotency_key(key: &str) -> bool {
    (22..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// ---------- 가짜 서버 ----------

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: u16, body: &str) -> Self {
        Self { status, headers: vec![("content-type".into(), "application/json".into())], body: body.as_bytes().to_vec() }
    }

    fn empty(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: Vec::new() }
    }

    fn pack(head: &str, bytes: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), "application/octet-stream".into()), ("x-spec-head".into(), head.into())],
            body: bytes,
        }
    }
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let mut builder = Response::builder().status(StatusCode::from_u16(self.status).unwrap());
        for (k, v) in self.headers {
            builder = builder.header(k, v);
        }
        builder.body(axum::body::Body::from(self.body)).unwrap()
    }
}

#[derive(Clone)]
struct Seen {
    method: String,
    path: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Seen {
    fn key(&self) -> String {
        format!("{} {}", self.method, self.path)
    }

    fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
    }

    fn bearer(&self) -> Option<String> {
        self.header(header::AUTHORIZATION.as_str())?.strip_prefix("Bearer ").map(str::to_string)
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

type Route = Arc<dyn Fn(&Seen) -> Reply + Send + Sync>;

#[derive(Default)]
struct Gate {
    arrived: Notify,
    release: Notify,
}

#[derive(Default)]
struct Fake {
    routes: Mutex<HashMap<String, Route>>,
    seen: Mutex<Vec<Seen>>,
    gates: Mutex<HashMap<String, Arc<Gate>>>,
}

fn default_reply(seen: &Seen) -> Reply {
    if seen.key() == "GET /api/me" {
        return if seen.bearer() == Some(issued_token()) {
            Reply::json(200, ME_OK)
        } else {
            Reply::json(401, UNAUTHENTICATED)
        };
    }
    Reply::json(404, r#"{"code":"NOT_FOUND","message":"찾을 수 없습니다"}"#)
}

async fn handle(State(fake): State<Arc<Fake>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.map(|b| b.to_vec()).unwrap_or_default();
    let seen = Seen { method: parts.method.to_string(), path: parts.uri.path().to_string(), headers: parts.headers, body };
    let key = seen.key();
    lock(&fake.seen).push(seen.clone());
    let gate = lock(&fake.gates).get(&key).cloned();
    if let Some(gate) = gate {
        gate.arrived.notify_one();
        gate.release.notified().await;
    }
    let route = lock(&fake.routes).get(&key).cloned();
    match route {
        Some(route) => route(&seen).into_response(),
        None => default_reply(&seen).into_response(),
    }
}

struct FakeServer {
    url: String,
    fake: Arc<Fake>,
    task: tokio::task::JoinHandle<()>,
}

impl FakeServer {
    async fn start() -> Self {
        let fake = Arc::new(Fake::default());
        let router = Router::new().fallback(handle).with_state(fake.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self { url, fake, task }
    }

    fn route(&self, key: &str, reply: impl Fn(&Seen) -> Reply + Send + Sync + 'static) {
        lock(&self.fake.routes).insert(key.to_string(), Arc::new(reply));
    }

    fn gate(&self, key: &str) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        lock(&self.fake.gates).insert(key.to_string(), gate.clone());
        gate
    }

    fn all(&self, key: &str) -> Vec<Seen> {
        lock(&self.fake.seen).iter().filter(|s| s.key() == key).cloned().collect()
    }

    fn count(&self, key: &str) -> usize {
        self.all(key).len()
    }

    fn one(&self, key: &str) -> Seen {
        let all = self.all(key);
        assert_eq!(all.len(), 1, "{key} 요청은 1번이어야 한다");
        all.into_iter().next().unwrap()
    }

    fn project_requests(&self) -> usize {
        lock(&self.fake.seen).iter().filter(|s| s.path.starts_with("/api/projects")).count()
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

struct NoBrowser;

impl Opener for NoBrowser {
    fn open(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

// ---------- 테스트 환경 ----------

struct Env {
    dir: tempfile::TempDir,
    fake: FakeServer,
    store: Arc<MemoryStore>,
    client: ServerClient,
    project: ProjectState,
    config_dir: PathBuf,
    notified: Arc<AtomicUsize>,
}

impl Env {
    async fn start(signed_in: bool, with_project: bool) -> Self {
        isolate_git();
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeServer::start().await;
        let store = Arc::new(MemoryStore::default());
        if signed_in {
            store.save(&StoredToken { origin: fake.url.clone(), token: issued_token() }).unwrap();
        }
        let config_dir = dir.path().join("app-config");
        let options = AccountOptions {
            default_server_url: fake.url.clone(),
            login_timeout: Duration::from_secs(600),
            request_timeout: Duration::from_secs(5),
            logout_timeout: Duration::from_secs(3),
        };
        let account = AccountState::new(config_dir.clone(), store.clone(), Arc::new(NoBrowser), options);
        let notified = Arc::new(AtomicUsize::new(0));
        let counter = notified.clone();
        let server_options = ServerOptions {
            request_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(5),
            transfer_timeout: Duration::from_secs(30),
        };
        let client = ServerClient::new(
            account,
            server_options,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let project = ProjectState::default();
        let env = Self { dir, fake, store, client, project, config_dir, notified };
        if with_project {
            let ctx = env.make_project("proj");
            *env.project.0.try_lock().unwrap() = Some(ctx);
        }
        env
    }

    fn sources(&self) -> AuthorSources {
        AuthorSources { app_config_dir: self.config_dir.clone(), global_git_configs: Vec::new() }
    }

    /// 커밋 2개인 프로젝트를 만든다(프로젝트 생성 + 문서 추가).
    fn make_project(&self, name: &str) -> ProjectCtx {
        let root = self.dir.path().join(name);
        fs::create_dir(&root).unwrap();
        let ctx = create_project(&path_str(&root), PROJECT_NAME, "SP", Some(author()), &self.sources()).unwrap();
        fs::create_dir_all(root.join("docs/결제")).unwrap();
        fs::write(root.join("docs/결제/환불.md"), "---\nid: SP-1\n---\n환불 규칙\n").unwrap();
        record_changes(&ctx, "환불 문서 추가", Some(&author())).unwrap();
        ctx
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("proj")
    }

    fn target(&self, name: &str) -> PathBuf {
        let target = self.dir.path().join(name);
        fs::create_dir(&target).unwrap();
        target
    }

    fn token(&self) -> Option<String> {
        self.store.load().ok().flatten().map(|t| t.token)
    }

    async fn upload(&self) -> Result<ServerLink, AppError> {
        within(upload_project(&self.client, &self.project)).await
    }

    async fn download(&self, target: &Path) -> Result<spec_core::project::ProjectInfo, AppError> {
        within(download_project(&self.client, &self.project, &self.config_dir, PROJECT_ID, &path_str(target))).await
    }

    /// `check`가 200(같은 키의 프로젝트 있음)이면 본문 없이 연결된다. refresh·멤버 테스트의 준비 단계로 쓴다.
    async fn link(&self) -> ServerLink {
        self.fake.route("POST /api/projects/check", |_| Reply::json(200, PROJECT_CHECK_EXISTING));
        let link = self.upload().await.expect("check 200이면 링크를 저장해야 한다");
        lock(&self.fake.fake.routes).remove("POST /api/projects/check");
        link
    }

    /// 다른 프로젝트(서버 쪽 원본)를 만들고 커밋을 1개 더 쌓은 뒤 (head, pack)을 돌려준다.
    fn server_pack(&self) -> (String, Vec<u8>, Vec<git2::Oid>) {
        let ctx = self.make_project("server-src");
        fs::create_dir_all(ctx.root().join("docs/수강")).unwrap();
        fs::write(ctx.root().join("docs/수강/a.md"), "---\nid: SP-2\n---\n수강\n").unwrap();
        record_changes(&ctx, "수강 문서 추가", Some(&author())).unwrap();
        let repo = git2::Repository::open(ctx.root()).unwrap();
        let head = repo.head().unwrap().peel_to_commit().unwrap().id();
        let mut walk = repo.revwalk().unwrap();
        walk.push(head).unwrap();
        let mut builder = repo.packbuilder().unwrap();
        builder.insert_walk(&mut walk).unwrap();
        let mut buf = git2::Buf::new();
        builder.write_buf(&mut buf).unwrap();
        (head.to_string(), buf.to_vec(), history(ctx.root()))
    }
}

fn history(root: &Path) -> Vec<git2::Oid> {
    let repo = git2::Repository::open(root).unwrap();
    let mut walk = repo.revwalk().unwrap();
    walk.push_head().unwrap();
    walk.map(|oid| oid.unwrap()).collect()
}

fn head_of(root: &Path) -> String {
    git2::Repository::open(root).unwrap().head().unwrap().peel_to_commit().unwrap().id().to_string()
}

fn index_pack(dir: &Path, pack: &[u8]) -> git2::Repository {
    let repo = git2::Repository::init_bare(dir).unwrap();
    {
        let odb = repo.odb().unwrap();
        let mut writer = odb.packwriter().unwrap();
        writer.write_all(pack).unwrap();
        writer.commit().unwrap();
    }
    repo
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

fn error_code<T: std::fmt::Debug>(result: Result<T, AppError>) -> ErrorCode {
    result.expect_err("실패해야 한다").code
}

fn opened_root(project: &ProjectState) -> Option<PathBuf> {
    project.0.try_lock().ok()?.as_ref().map(|ctx| ctx.root().to_path_buf())
}

fn link_of(url: &str, role: Option<Role>, grants: Vec<Grant>, state: LinkState) -> ServerLink {
    ServerLink { server_url: url.to_string(), project_id: PROJECT_ID.to_string(), role, grants, state }
}

fn project_target() -> MemberTarget {
    MemberTarget { object_type: ObjectType::Project, path: String::new() }
}

fn folder_grant(path: &str, relation: Relation) -> Grant {
    Grant { object_type: ObjectType::Folder, path: path.into(), relation }
}

// ---------- 계약 형식 ----------

#[test]
fn contract_server_types_match_ipc_ts_and_http_examples() {
    let projects: Vec<ServerProject> = serde_json::from_str(PROJECTS_LIST).unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[1].role, None);
    assert_eq!(serde_json::to_value(&projects).unwrap(), serde_json::from_str::<Value>(PROJECTS_LIST).unwrap());

    let members: Vec<Member> = serde_json::from_str(MEMBERS).unwrap();
    assert_eq!(serde_json::to_value(&members).unwrap(), serde_json::from_str::<Value>(MEMBERS).unwrap());

    let link = link_of("https://spec.example.com", None, vec![folder_grant("결제", Relation::Editor)], LinkState::Stale);
    assert_eq!(
        serde_json::to_value(link).unwrap(),
        json!({
            "serverUrl": "https://spec.example.com",
            "projectId": PROJECT_ID,
            "role": null,
            "grants": [{ "type": "folder", "path": "결제", "relation": "editor" }],
            "state": "stale",
        })
    );
}

// ---------- CT-08 올리기 ----------

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_sends_full_history_with_headers_and_saves_link() {
    let env = Env::start(true, true).await;
    let local_head = head_of(&env.root());
    env.fake.route("POST /api/projects/check", |_| Reply::empty(204));
    env.fake.route("POST /api/projects", |_| Reply::json(201, PROJECT_CREATED));

    let link = env.upload().await.unwrap();

    assert_eq!(link, link_of(&env.fake.url, Some(Role::Owner), vec![], LinkState::Fresh));
    let check = env.fake.one("POST /api/projects/check");
    let key = check.header("idempotency-key").expect("check에 Idempotency-Key가 있어야 한다");
    assert!(is_idempotency_key(&key), "{key}");
    assert_eq!(check.bearer(), Some(issued_token()));
    let post = env.fake.one("POST /api/projects");
    assert_eq!(post.header("content-type").as_deref(), Some("application/octet-stream"));
    assert_eq!(post.header("x-spec-head"), Some(local_head));
    assert_eq!(post.header("idempotency-key"), Some(key));
    assert_eq!(post.bearer(), Some(issued_token()));
    assert_eq!(check.json()["sizeBytes"].as_u64(), Some(post.body.len() as u64), "check의 크기는 보낼 pack 크기이다");
    // 이력 보존: 로컬의 모든 commit이 pack에 있어야 한다.
    let bare = index_pack(&env.dir.path().join("received.git"), &post.body);
    let local = history(&env.root());
    assert_eq!(local.len(), 2);
    for oid in local {
        assert!(bare.find_commit(oid).is_ok(), "pack에 commit {oid}가 없다");
    }
    assert_eq!(read_link(&env.root()).unwrap(), Some(link));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_link_files_are_not_recorded_even_without_gitignore() {
    let env = Env::start(true, true).await;
    let ctx = open_project(&path_str(&env.root())).unwrap();
    fs::remove_file(env.root().join(".gitignore")).unwrap();
    record_changes(&ctx, ".gitignore 제거", Some(&author())).unwrap();
    env.fake.route("POST /api/projects/check", |_| Reply::empty(204));
    env.fake.route("POST /api/projects", |_| Reply::json(201, PROJECT_CREATED));

    env.upload().await.unwrap();

    assert!(env.root().join(".spec/server.json").is_file());
    assert!(env.root().join(".spec/upload-key").is_file());
    let exclude = fs::read_to_string(env.root().join(".git/info/exclude")).unwrap();
    assert!(exclude.contains(".spec/server.json"), "{exclude}");
    assert!(exclude.contains(".spec/upload-key"), "{exclude}");
    assert!(!get_status(&ctx).unwrap().has_changes, "링크 파일이 기록 안 한 변경으로 보이면 안 된다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_requires_sign_in_without_requests() {
    let env = Env::start(false, true).await;

    let err = env.upload().await.unwrap_err();

    assert_eq!(err.code, ErrorCode::NotSignedIn);
    assert_eq!(env.fake.project_requests(), 0);
    assert_eq!(read_link(&env.root()).unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_rejects_unrecorded_changes_without_requests() {
    let env = Env::start(true, true).await;
    fs::write(env.root().join("docs/결제/새 문서.md"), "---\nid: SP-9\n---\n").unwrap();

    let err = env.upload().await.unwrap_err();

    assert_eq!(err.code, ErrorCode::UnrecordedChanges);
    assert_eq!(env.fake.project_requests(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_rejects_already_linked_project_including_revoked() {
    let env = Env::start(true, true).await;
    env.link().await;
    let before = env.fake.project_requests();

    assert_eq!(error_code(env.upload().await), ErrorCode::AlreadyUploaded);
    assert_eq!(env.fake.project_requests(), before, "이미 연결된 프로젝트는 서버에 요청하지 않는다");

    env.fake.route(&access_path("access"), |_| Reply::json(404, r#"{"code":"NOT_FOUND","message":"찾을 수 없습니다"}"#));
    let revoked = within(env.client.refresh_link(&env.root())).await.unwrap().unwrap();
    assert_eq!(revoked.state, LinkState::Revoked);
    let before = env.fake.project_requests();

    assert_eq!(error_code(env.upload().await), ErrorCode::AlreadyUploaded);
    assert_eq!(env.fake.project_requests(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_check_200_links_existing_project_without_sending_pack() {
    let env = Env::start(true, true).await;
    env.fake.route("POST /api/projects/check", |_| Reply::json(200, PROJECT_CHECK_EXISTING));

    let link = env.upload().await.unwrap();

    assert_eq!(link, link_of(&env.fake.url, Some(Role::Owner), vec![], LinkState::Fresh));
    assert_eq!(env.fake.count("POST /api/projects"), 0, "같은 키의 프로젝트가 있으면 본문을 보내지 않는다");
    assert_eq!(read_link(&env.root()).unwrap(), Some(link));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_check_quota_stops_before_sending() {
    let env = Env::start(true, true).await;
    env.fake.route("POST /api/projects/check", |_| Reply::json(409, ERROR_QUOTA));

    let err = env.upload().await.unwrap_err();

    assert_eq!(err.code, ErrorCode::Quota);
    let expected: Value = serde_json::from_str(ERROR_QUOTA).unwrap();
    assert_eq!(err.message, expected["message"].as_str().unwrap());
    assert_eq!(env.fake.count("POST /api/projects"), 0);
    assert_eq!(read_link(&env.root()).unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_retry_reuses_same_idempotency_key() {
    let env = Env::start(true, true).await;
    let posts = Arc::new(AtomicUsize::new(0));
    let counter = posts.clone();
    env.fake.route("POST /api/projects/check", |_| Reply::empty(204));
    env.fake.route("POST /api/projects", move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Reply::json(503, r#"{"code":"UNAVAILABLE","message":"잠시 뒤 다시 시도하십시오"}"#)
        } else {
            Reply::json(201, PROJECT_CREATED)
        }
    });

    assert!(env.upload().await.is_err());
    assert_eq!(read_link(&env.root()).unwrap(), None);
    let saved_key = fs::read_to_string(env.root().join(".spec/upload-key")).expect("키 파일을 남겨 재시도에 쓴다");
    env.upload().await.expect("재시도는 성공해야 한다(진행 중 플래그가 풀려야 함)");

    let keys: Vec<String> = env
        .fake
        .all("POST /api/projects/check")
        .into_iter()
        .chain(env.fake.all("POST /api/projects"))
        .map(|s| s.header("idempotency-key").unwrap())
        .collect();
    assert_eq!(keys.len(), 4);
    assert!(keys.iter().all(|k| k == saved_key.trim()), "{keys:?} / {saved_key}");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_concurrent_calls_run_only_once() {
    let env = Env::start(true, true).await;
    let gate = env.fake.gate("POST /api/projects/check");
    env.fake.route("POST /api/projects/check", |_| Reply::empty(204));
    env.fake.route("POST /api/projects", |_| Reply::json(201, PROJECT_CREATED));
    let (client, project) = (env.client.clone(), env.project.clone());
    let first = tokio::spawn(async move { upload_project(&client, &project).await });
    within(gate.arrived.notified()).await;

    let second = env.upload().await;

    assert_eq!(error_code(second), ErrorCode::AlreadyUploaded);
    gate.release.notify_one();
    within(first).await.unwrap().unwrap();
    assert_eq!(env.fake.count("POST /api/projects/check"), 1);
    assert_eq!(env.fake.count("POST /api/projects"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_upload_does_not_hold_project_lock_while_sending() {
    let env = Env::start(true, true).await;
    let gate = env.fake.gate("POST /api/projects");
    env.fake.route("POST /api/projects/check", |_| Reply::empty(204));
    env.fake.route("POST /api/projects", |_| Reply::json(201, PROJECT_CREATED));
    let (client, project) = (env.client.clone(), env.project.clone());
    let task = tokio::spawn(async move { upload_project(&client, &project).await });
    within(gate.arrived.notified()).await;

    let free = env.project.0.try_lock().is_ok();

    gate.release.notify_one();
    within(task).await.unwrap().unwrap();
    assert!(free, "전송 중에는 프로젝트 잠금을 쥐면 안 된다");
}

// ---------- CT-08 받기 ----------

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_full_restores_history_and_opens_project() {
    let env = Env::start(true, false).await;
    let (head, pack, server_history) = env.server_pack();
    env.fake.route(&access_path("access"), |_| Reply::json(200, r#"{"role":"viewer","grants":[]}"#));
    env.fake.route(&access_path("pack"), move |_| Reply::pack(&head, pack.clone()));
    let target = env.target("받은 프로젝트");

    let info = env.download(&target).await.unwrap();

    assert_eq!(info.path, path_str(&target));
    assert_eq!(info.name, PROJECT_NAME);
    let repo = git2::Repository::open(&target).unwrap();
    assert_eq!(repo.head().unwrap().name().ok(), Some("refs/heads/main"));
    assert_eq!(history(&target), server_history, "이력 전체가 있어야 한다");
    assert_eq!(fs::read_to_string(target.join("docs/수강/a.md")).unwrap(), "---\nid: SP-2\n---\n수강\n");
    let packs: Vec<_> = fs::read_dir(target.join(".git/objects/pack")).unwrap().map(|e| e.unwrap().path()).collect();
    assert!(packs.iter().any(|p| p.extension().is_some_and(|x| x == "idx")), "pack의 .idx를 만들어야 한다: {packs:?}");
    assert_eq!(env.fake.count(&access_path("files")), 0);
    assert_eq!(read_link(&target).unwrap(), Some(link_of(&env.fake.url, Some(Role::Viewer), vec![], LinkState::Fresh)));
    assert!(!get_status(&open_project(&path_str(&target)).unwrap()).unwrap().has_changes);
    assert_eq!(opened_root(&env.project), Some(target.clone()), "받은 프로젝트를 연다");
    assert!(recent::load(&env.config_dir).iter().any(|r| r.path == path_str(&target)), "최근 목록에 넣는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_partial_writes_only_given_files_with_one_commit() {
    let env = Env::start(true, false).await;
    env.fake.route(&access_path("access"), |_| Reply::json(200, ACCESS));
    env.fake.route(&access_path("files"), |_| Reply::json(200, FILES));
    let target = env.target("일부 문서");

    let info = env.download(&target).await.unwrap();

    assert_eq!(info.path, path_str(&target));
    assert_eq!(env.fake.count(&access_path("pack")), 0, "project 관계가 없으면 pack을 받지 않는다");
    assert_eq!(fs::read_to_string(target.join("docs/결제/환불.md")).unwrap(), "---\nid: PAY-1\n---\n");
    assert!(target.join("docs/결제/.gitkeep").is_file());
    assert!(target.join("docs/.gitkeep").is_file(), "docs root와 .gitkeep은 항상 만든다");
    assert!(!target.join("docs/수강").exists());
    let files: Value = serde_json::from_str(FILES).unwrap();
    let expected: Config = serde_json::from_value(files["config"].clone()).unwrap();
    let written: Config = serde_json::from_slice(&fs::read(target.join(".spec/config.json")).unwrap()).unwrap();
    assert_eq!(written, expected);
    let repo = git2::Repository::open(&target).unwrap();
    let commits = history(&target);
    assert_eq!(commits.len(), 1);
    let commit = repo.find_commit(commits[0]).unwrap();
    assert_eq!(commit.message().ok(), Some(DOWNLOAD_COMMIT));
    let me: Value = serde_json::from_str(ME_OK).unwrap();
    assert_eq!(commit.author().name().ok(), me["name"].as_str());
    assert_eq!(commit.author().email().ok(), me["email"].as_str());
    assert_eq!(
        read_link(&target).unwrap(),
        Some(link_of(&env.fake.url, None, vec![folder_grant("결제", Relation::Editor)], LinkState::Fresh))
    );
    assert!(!get_status(&open_project(&path_str(&target)).unwrap()).unwrap().has_changes);
    assert_eq!(opened_root(&env.project), Some(target));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_rejects_unsafe_paths_and_removes_only_created_items() {
    let env = Env::start(true, false).await;
    env.fake.route(&access_path("access"), |_| Reply::json(200, ACCESS));
    fs::write(env.dir.path().join("keep.txt"), "keep").unwrap();
    for (i, bad) in ["docs/../밖.md", "../밖.md", ".git/hooks/pre-commit", "docs/결제/../../밖.md", ".spec/server.json"]
        .into_iter()
        .enumerate()
    {
        let mut files: Value = serde_json::from_str(FILES).unwrap();
        files["files"].as_array_mut().unwrap().push(json!({ "path": bad, "contentBase64": "eA==" }));
        let body = files.to_string();
        env.fake.route(&access_path("files"), move |_| Reply::json(200, &body));
        let target = env.target(&format!("받기-{i}"));

        let result = env.download(&target).await;

        assert!(result.is_err(), "{bad} 경로는 거부해야 한다");
        assert!(target.is_dir(), "{bad}: 사용자가 고른 폴더는 남긴다");
        assert_eq!(entries(&target), 0, "{bad}: 만든 항목을 모두 지워야 한다");
        assert!(!env.dir.path().join("밖.md").exists(), "{bad}");
        assert!(env.dir.path().join("keep.txt").is_file());
        assert_eq!(opened_root(&env.project), None);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_requires_existing_empty_folder() {
    let env = Env::start(true, false).await;
    env.fake.route(&access_path("access"), |_| Reply::json(200, ACCESS));
    env.fake.route(&access_path("files"), |_| Reply::json(200, FILES));
    let full = env.target("차 있는 폴더");
    fs::write(full.join("기존.md"), "keep").unwrap();
    let missing = env.dir.path().join("없는 폴더");

    assert_eq!(error_code(env.download(&full).await), ErrorCode::PathNotEmpty);
    assert_eq!(fs::read_to_string(full.join("기존.md")).unwrap(), "keep");
    assert_eq!(entries(&full), 1);
    assert_eq!(error_code(env.download(&missing).await), ErrorCode::NotFound);
    assert!(!missing.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_pack_forbidden_reports_permission_changed() {
    let env = Env::start(true, false).await;
    env.fake.route(&access_path("access"), |_| Reply::json(200, r#"{"role":"viewer","grants":[]}"#));
    env.fake.route(&access_path("pack"), |_| Reply::json(403, r#"{"code":"FORBIDDEN","message":"권한이 없습니다"}"#));
    let target = env.target("받기");

    let err = env.download(&target).await.unwrap_err();

    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(err.message, PERMISSION_CHANGED);
    assert_eq!(entries(&target), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_does_not_hold_project_lock_while_receiving() {
    let env = Env::start(true, true).await;
    let (head, pack, _) = env.server_pack();
    env.fake.route(&access_path("access"), |_| Reply::json(200, r#"{"role":"editor","grants":[]}"#));
    env.fake.route(&access_path("pack"), move |_| Reply::pack(&head, pack.clone()));
    let gate = env.fake.gate(&access_path("pack"));
    let target = env.target("받기");
    let (client, project, config_dir, target_str) =
        (env.client.clone(), env.project.clone(), env.config_dir.clone(), path_str(&target));
    let task = tokio::spawn(async move { download_project(&client, &project, &config_dir, PROJECT_ID, &target_str).await });
    within(gate.arrived.notified()).await;

    let free = env.project.0.try_lock().is_ok();

    gate.release.notify_one();
    within(task).await.unwrap().unwrap();
    assert!(free, "받는 중에는 프로젝트 잠금을 쥐면 안 된다");
    assert_eq!(opened_root(&env.project), Some(target));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_download_rechecks_empty_folder_right_before_writing() {
    let env = Env::start(true, false).await;
    let (head, pack, _) = env.server_pack();
    env.fake.route(&access_path("access"), |_| Reply::json(200, r#"{"role":"editor","grants":[]}"#));
    env.fake.route(&access_path("pack"), move |_| Reply::pack(&head, pack.clone()));
    let gate = env.fake.gate(&access_path("pack"));
    let target = env.target("받기");
    let (client, project, config_dir, target_str) =
        (env.client.clone(), env.project.clone(), env.config_dir.clone(), path_str(&target));
    let task = tokio::spawn(async move { download_project(&client, &project, &config_dir, PROJECT_ID, &target_str).await });
    within(gate.arrived.notified()).await;

    fs::write(target.join("받는 중에 생긴 파일.md"), "keep").unwrap();
    gate.release.notify_one();

    let err = within(task).await.unwrap().unwrap_err();
    assert_eq!(err.code, ErrorCode::PathNotEmpty);
    assert_eq!(fs::read_to_string(target.join("받는 중에 생긴 파일.md")).unwrap(), "keep");
    assert_eq!(entries(&target), 1, "사용자 파일만 남고 이 명령은 아무것도 만들지 않는다");
    assert_eq!(opened_root(&env.project), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct08_ec16_same_account_downloads_into_two_folders() {
    let env = Env::start(true, false).await;
    let (head, pack, server_history) = env.server_pack();
    env.fake.route(&access_path("access"), |_| Reply::json(200, r#"{"role":"owner","grants":[]}"#));
    env.fake.route(&access_path("pack"), move |_| Reply::pack(&head, pack.clone()));
    let first = env.target("첫째");
    let second = env.target("둘째");

    env.download(&first).await.unwrap();
    env.download(&second).await.unwrap();

    for target in [&first, &second] {
        assert_eq!(history(target), server_history);
        assert_eq!(read_link(target).unwrap().map(|l| l.project_id), Some(PROJECT_ID.to_string()));
    }
}

// ---------- CT-09 오류 매핑 ----------

#[tokio::test(flavor = "multi_thread")]
async fn ct09_http_errors_map_to_app_error_codes() {
    let cases: [(u16, &str, ErrorCode, Option<&str>); 20] = [
        (400, r#"{"code":"BAD_REQUEST","message":"요청 형식이 틀렸습니다"}"#, ErrorCode::InvalidInput, None),
        (401, UNAUTHENTICATED, ErrorCode::NotSignedIn, None),
        (403, r#"{"code":"FORBIDDEN","message":"권한이 없습니다"}"#, ErrorCode::Forbidden, None),
        (404, r#"{"code":"NOT_FOUND","message":"찾을 수 없습니다"}"#, ErrorCode::NotFound, None),
        (409, ERROR_QUOTA, ErrorCode::Quota, Some("프로젝트 크기 상한(100 MB)을 넘었습니다")),
        (409, r#"{"code":"OWNER_REQUIRED","message":"소유자는 1명 이상이어야 합니다"}"#, ErrorCode::OwnerRequired, Some("소유자는 1명 이상이어야 합니다")),
        (413, r#"{"code":"TOO_LARGE","message":"문서가 너무 큽니다: docs/a.md"}"#, ErrorCode::TooLarge, None),
        (429, RATE_LIMITED, ErrorCode::RateLimited, None),
        (503, r#"{"code":"UNAVAILABLE","message":"서버가 바쁩니다"}"#, ErrorCode::Io, Some("서버가 바쁩니다")),
        (500, r#"{"code":"INTERNAL","message":"서버 내부 오류"}"#, ErrorCode::Io, Some("서버 내부 오류")),
        (404, "Not Found", ErrorCode::ServerUnreachable, None),
        (404, r#"{"message":"없음"}"#, ErrorCode::ServerUnreachable, None),
        (400, r#"{"code":"NAME_INVALID","message":"사용할 수 없는 이름입니다"}"#, ErrorCode::NameInvalid, Some("사용할 수 없는 이름입니다")),
        (409, r#"{"code":"PATH_EXISTS","message":"같은 이름이 이미 있습니다"}"#, ErrorCode::PathExists, None),
        (409, r#"{"code":"PATH_NOT_EMPTY","message":"폴더가 비어 있지 않습니다"}"#, ErrorCode::PathNotEmpty, None),
        (400, r#"{"code":"PREFIX_INVALID","message":"x"}"#, ErrorCode::PrefixInvalid, None),
        (409, r#"{"code":"PREFIX_DUPLICATE","message":"x"}"#, ErrorCode::PrefixDuplicate, None),
        (409, r#"{"code":"NO_CHANGES","message":"기록할 변경이 없습니다"}"#, ErrorCode::NoChanges, None),
        (400, r#"{"code":"REASON_EMPTY","message":"x"}"#, ErrorCode::ReasonEmpty, None),
        (409, r#"{"code":"UNSUPPORTED","message":"표시할 수 없는 형식"}"#, ErrorCode::Unsupported, Some("표시할 수 없는 형식")),
    ];
    for (status, body, code, message) in cases {
        let env = Env::start(true, false).await;
        env.fake.route("GET /api/projects", move |_| Reply::json(status, body));

        let err = within(env.client.list_projects()).await.unwrap_err();

        assert_eq!(err.code, code, "{status} {body}");
        if let Some(message) = message {
            assert!(err.message.contains(message), "{status}: {}", err.message);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_list_projects_returns_contract_list() {
    let env = Env::start(true, false).await;
    env.fake.route("GET /api/projects", |_| Reply::json(200, PROJECTS_LIST));

    let projects = within(env.client.list_projects()).await.unwrap();

    assert_eq!(projects, serde_json::from_str::<Vec<ServerProject>>(PROJECTS_LIST).unwrap());
    assert_eq!(env.fake.one("GET /api/projects").bearer(), Some(issued_token()));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_connection_failure_is_server_unreachable_and_keeps_token() {
    let env = Env::start(true, false).await;
    env.fake.stop();

    let err = within(env.client.list_projects()).await.unwrap_err();

    assert_eq!(err.code, ErrorCode::ServerUnreachable);
    assert_eq!(env.token(), Some(issued_token()));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_not_signed_in_without_token_sends_nothing() {
    let env = Env::start(false, false).await;

    assert_eq!(error_code(within(env.client.list_projects()).await), ErrorCode::NotSignedIn);
    assert_eq!(env.fake.project_requests(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_unauthorized_deletes_same_token_and_notifies() {
    let env = Env::start(true, false).await;
    env.fake.route("GET /api/projects", |_| Reply::json(401, UNAUTHENTICATED));

    let err = within(env.client.list_projects()).await.unwrap_err();

    assert_eq!(err.code, ErrorCode::NotSignedIn);
    assert_eq!(env.token(), None, "401이면 같은 토큰을 지운다");
    assert_eq!(env.notified.load(Ordering::SeqCst), 1, "account-changed를 1번 보낸다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_unauthorized_keeps_token_replaced_during_request() {
    let env = Env::start(true, false).await;
    env.fake.route("GET /api/projects", |_| Reply::json(401, UNAUTHENTICATED));
    let gate = env.fake.gate("GET /api/projects");
    let client = env.client.clone();
    let task = tokio::spawn(async move { client.list_projects().await });
    within(gate.arrived.notified()).await;
    env.store.save(&StoredToken { origin: env.fake.url.clone(), token: "new-session-token".into() }).unwrap();

    gate.release.notify_one();
    let err = within(task).await.unwrap().unwrap_err();

    assert_eq!(err.code, ErrorCode::NotSignedIn);
    assert_eq!(env.token().as_deref(), Some("new-session-token"), "요청 뒤 바뀐 토큰은 지우지 않는다");
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_link_server_differs_from_token_origin_is_not_signed_in() {
    let env = Env::start(true, true).await;
    let link = env.link().await;
    env.store.save(&StoredToken { origin: "https://other.example.com".into(), token: issued_token() }).unwrap();
    let before = env.fake.project_requests();

    let err = within(env.client.list_members(&env.root())).await.unwrap_err();

    assert_eq!(err.code, ErrorCode::NotSignedIn);
    assert_eq!(err.message, format!("이 프로젝트의 서버({})에 로그인하십시오", link.server_url));
    assert_eq!(env.fake.project_requests(), before, "다른 서버의 토큰은 보내지 않는다");

    let refreshed = within(env.client.refresh_link(&env.root())).await.unwrap().unwrap();
    assert_eq!(refreshed, ServerLink { state: LinkState::Stale, ..link });
    assert_eq!(env.fake.project_requests(), before);
}

// ---------- CT-09 refresh ----------

#[tokio::test(flavor = "multi_thread")]
async fn ct09_refresh_200_saves_fresh_access() {
    let env = Env::start(true, true).await;
    env.link().await;
    env.fake.route(&access_path("access"), |_| Reply::json(200, ACCESS));

    let link = within(env.client.refresh_link(&env.root())).await.unwrap();

    let expected = link_of(&env.fake.url, None, vec![folder_grant("결제", Relation::Editor)], LinkState::Fresh);
    assert_eq!(link, Some(expected.clone()));
    assert_eq!(read_link(&env.root()).unwrap(), Some(expected));
    assert_eq!(env.fake.one(&access_path("access")).bearer(), Some(issued_token()));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_refresh_404_saves_revoked_without_role() {
    let env = Env::start(true, true).await;
    env.link().await;
    env.fake.route(&access_path("access"), |_| Reply::json(404, r#"{"code":"NOT_FOUND","message":"찾을 수 없습니다"}"#));

    let link = within(env.client.refresh_link(&env.root())).await.unwrap();

    let expected = link_of(&env.fake.url, None, vec![], LinkState::Revoked);
    assert_eq!(link, Some(expected.clone()));
    assert_eq!(read_link(&env.root()).unwrap(), Some(expected));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_refresh_401_returns_saved_link_as_stale() {
    let env = Env::start(true, true).await;
    let saved = env.link().await;
    env.fake.route(&access_path("access"), |_| Reply::json(401, UNAUTHENTICATED));

    let link = within(env.client.refresh_link(&env.root())).await.unwrap();

    assert_eq!(link, Some(ServerLink { state: LinkState::Stale, ..saved.clone() }));
    let on_disk = read_link(&env.root()).unwrap().unwrap();
    assert_eq!((on_disk.role, on_disk.grants), (saved.role, saved.grants), "401은 저장한 권한을 바꾸지 않는다");
    assert_eq!(env.token(), None);
    assert_eq!(env.notified.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_refresh_unreachable_returns_saved_link_as_stale() {
    let env = Env::start(true, true).await;
    let saved = env.link().await;
    env.fake.stop();

    let link = within(env.client.refresh_link(&env.root())).await.unwrap();

    assert_eq!(link, Some(ServerLink { state: LinkState::Stale, ..saved }));
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_refresh_without_link_returns_none_without_requests() {
    let env = Env::start(true, true).await;

    assert_eq!(within(env.client.refresh_link(&env.root())).await.unwrap(), None);
    assert_eq!(env.fake.project_requests(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn ct09_get_server_link_reads_only_link_file() {
    let env = Env::start(true, true).await;
    assert_eq!(read_link(&env.root()).unwrap(), None);

    let link = env.link().await;
    env.fake.stop();
    assert_eq!(read_link(&env.root()).unwrap(), Some(link));

    fs::write(env.root().join(".spec/server.json"), "{ 깨진 파일").unwrap();
    assert!(read_link(&env.root()).is_err(), "깨진 링크 파일은 오류이다(화면은 읽기 전용)");
}

// ---------- 앱 IPC: 멤버 ----------

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_member_commands_use_link_project_and_return_members() {
    let env = Env::start(true, true).await;
    env.link().await;
    let members_path = format!("/api/projects/{PROJECT_ID}/members");
    let with_editor = r#"[{"id":"1","email":"owner@example.com","name":"Owner","role":"owner","target":{"type":"project","path":""},"pending":false,"isMe":true},{"id":"3","email":"editor@example.com","name":null,"role":"editor","target":{"type":"project","path":""},"pending":false,"isMe":false}]"#;
    env.fake.route(&format!("GET {members_path}"), move |_| Reply::json(200, with_editor));
    env.fake.route(&format!("POST {members_path}"), |_| Reply::json(201, MEMBERS));
    env.fake.route(&format!("DELETE {members_path}/2"), |_| Reply::json(200, MEMBERS));
    let expected: Vec<Member> = serde_json::from_str(MEMBERS).unwrap();

    let listed = within(env.client.list_members(&env.root())).await.unwrap();
    assert_eq!(listed, serde_json::from_str::<Vec<Member>>(with_editor).unwrap());

    let invited = within(env.client.invite_member(&env.root(), "new@example.com", Role::Editor, project_target())).await.unwrap();
    assert_eq!(invited, expected);
    assert_eq!(
        env.fake.one(&format!("POST {members_path}")).json(),
        json!({ "email": "new@example.com", "role": "editor", "target": { "type": "project", "path": "" } })
    );

    let changed = within(env.client.set_member_role(&env.root(), "3", Role::Viewer)).await.unwrap();
    assert_eq!(changed, expected);
    let posts = env.fake.all(&format!("POST {members_path}"));
    assert_eq!(
        posts.last().unwrap().json(),
        json!({ "email": "editor@example.com", "role": "viewer", "target": { "type": "project", "path": "" } })
    );

    let removed = within(env.client.remove_member(&env.root(), "2")).await.unwrap();
    assert_eq!(removed, expected);
    assert_eq!(env.fake.count(&format!("DELETE {members_path}/2")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_invite_member_posts_folder_and_doc_target_as_given() {
    let env = Env::start(true, true).await;
    env.link().await;
    let post = format!("POST /api/projects/{PROJECT_ID}/members");
    env.fake.route(&post, |_| Reply::json(201, MEMBERS));
    let folder: Value = serde_json::from_str(MEMBERS_INVITE_FOLDER).unwrap();
    let target: MemberTarget = serde_json::from_value(folder["target"].clone()).unwrap();
    let role: Role = serde_json::from_value(folder["role"].clone()).unwrap();

    let invited = within(env.client.invite_member(&env.root(), folder["email"].as_str().unwrap(), role, target)).await.unwrap();

    assert_eq!(invited, serde_json::from_str::<Vec<Member>>(MEMBERS).unwrap());
    assert_eq!(env.fake.one(&post).json(), folder);

    let doc = MemberTarget { object_type: ObjectType::Doc, path: "결제/환불.md".into() };
    within(env.client.invite_member(&env.root(), "doc@example.com", Role::Viewer, doc)).await.unwrap();
    assert_eq!(
        env.fake.all(&post).last().unwrap().json(),
        json!({ "email": "doc@example.com", "role": "viewer", "target": { "type": "doc", "path": "결제/환불.md" } })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_get_manifest_returns_server_body_as_is() {
    let env = Env::start(true, true).await;
    env.link().await;
    let get = access_path("manifest");
    env.fake.route(&get, |_| Reply::json(200, MANIFEST));

    let manifest = within(env.client.get_manifest(&env.root())).await.unwrap();

    assert_eq!(manifest, serde_json::from_str::<Value>(MANIFEST).unwrap());
    assert_eq!(env.fake.one(&get).bearer(), Some(issued_token()));
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_invite_and_manifest_without_link_fail_without_requests() {
    let env = Env::start(true, true).await;
    let folder = MemberTarget { object_type: ObjectType::Folder, path: "결제".into() };

    let invite = within(env.client.invite_member(&env.root(), "lee@example.com", Role::Editor, folder)).await;
    let manifest = within(env.client.get_manifest(&env.root())).await;

    assert_eq!(error_code(invite), ErrorCode::NotFound);
    assert_eq!(error_code(manifest), ErrorCode::NotFound);
    assert_eq!(env.fake.project_requests(), 0);
}

// ---------- 앱 IPC: 공유 링크 ----------

const LINKS: &str = include_str!("../../../contract/http/links.json");
const LINK_CREATE_REQUEST: &str = include_str!("../../../contract/http/link_create_request.json");
const LINK_CREATED: &str = include_str!("../../../contract/http/link_created.json");

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_share_link_commands_send_method_path_body_and_return_server_body() {
    let env = Env::start(true, true).await;
    env.link().await;
    let links_path = format!("/api/projects/{PROJECT_ID}/links");
    env.fake.route(&format!("GET {links_path}"), |_| Reply::json(200, LINKS));
    env.fake.route(&format!("POST {links_path}"), |_| Reply::json(201, LINK_CREATED));
    env.fake.route(&format!("DELETE {links_path}/1"), |_| Reply::json(200, LINKS));

    let listed = within(env.client.list_share_links(&env.root())).await.unwrap();
    assert_eq!(listed, serde_json::from_str::<Value>(LINKS).unwrap());
    assert_eq!(env.fake.one(&format!("GET {links_path}")).bearer(), Some(issued_token()));

    let request: Value = serde_json::from_str(LINK_CREATE_REQUEST).unwrap();
    let target: MemberTarget = serde_json::from_value(request["target"].clone()).unwrap();
    let created = within(env.client.create_share_link(&env.root(), target, request["expires"].as_str().unwrap())).await.unwrap();
    assert_eq!(created, serde_json::from_str::<Value>(LINK_CREATED).unwrap());
    assert_eq!(env.fake.one(&format!("POST {links_path}")).json(), request);

    let revoked = within(env.client.revoke_share_link(&env.root(), "1")).await.unwrap();
    assert_eq!(revoked, serde_json::from_str::<Value>(LINKS).unwrap());
    assert_eq!(env.fake.count(&format!("DELETE {links_path}/1")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_create_share_link_maps_quota_error() {
    let env = Env::start(true, true).await;
    env.link().await;
    env.fake.route(&format!("POST /api/projects/{PROJECT_ID}/links"), |_| Reply::json(409, ERROR_QUOTA));
    let target = MemberTarget { object_type: ObjectType::Folder, path: "결제".into() };

    let created = within(env.client.create_share_link(&env.root(), target, "7d")).await;

    assert_eq!(error_code(created), ErrorCode::Quota);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_share_links_without_link_or_bad_id_fail_without_requests() {
    let env = Env::start(true, true).await;
    let target = MemberTarget { object_type: ObjectType::Folder, path: "결제".into() };
    assert_eq!(error_code(within(env.client.list_share_links(&env.root())).await), ErrorCode::NotFound);
    assert_eq!(error_code(within(env.client.create_share_link(&env.root(), target, "7d")).await), ErrorCode::NotFound);
    assert_eq!(error_code(within(env.client.revoke_share_link(&env.root(), "1")).await), ErrorCode::NotFound);

    env.link().await;
    let before = env.fake.project_requests();
    assert_eq!(error_code(within(env.client.revoke_share_link(&env.root(), "../x")).await), ErrorCode::NotFound);
    assert_eq!(env.fake.project_requests(), before);
}

// ---------- 앱 IPC: access key ----------

const KEYS: &str = include_str!("../../../contract/http/keys.json");
const KEY_CREATE_REQUEST: &str = include_str!("../../../contract/http/key_create_request.json");
const KEY_CREATED: &str = include_str!("../../../contract/http/key_created.json");

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_share_key_commands_send_method_path_body_and_return_server_body() {
    let env = Env::start(true, true).await;
    env.link().await;
    let keys_path = format!("/api/projects/{PROJECT_ID}/keys");
    env.fake.route(&format!("GET {keys_path}"), |_| Reply::json(200, KEYS));
    env.fake.route(&format!("POST {keys_path}"), |_| Reply::json(201, KEY_CREATED));
    env.fake.route(&format!("DELETE {keys_path}/1"), |_| Reply::json(200, KEYS));

    let listed = within(env.client.list_share_keys(&env.root())).await.unwrap();
    assert_eq!(listed, serde_json::from_str::<Value>(KEYS).unwrap());
    assert_eq!(env.fake.one(&format!("GET {keys_path}")).bearer(), Some(issued_token()));

    let request: Value = serde_json::from_str(KEY_CREATE_REQUEST).unwrap();
    let name = request["name"].as_str().unwrap();
    let scope = request["scope"].as_str().unwrap();
    let expires = request["expires"].as_str().unwrap();
    let created = within(env.client.create_share_key(&env.root(), name, scope, expires)).await.unwrap();
    assert_eq!(created, serde_json::from_str::<Value>(KEY_CREATED).unwrap());
    assert_eq!(env.fake.one(&format!("POST {keys_path}")).json(), request);

    let revoked = within(env.client.revoke_share_key(&env.root(), "1")).await.unwrap();
    assert_eq!(revoked, serde_json::from_str::<Value>(KEYS).unwrap());
    assert_eq!(env.fake.count(&format!("DELETE {keys_path}/1")), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_create_share_key_maps_quota_and_bad_request_errors() {
    let env = Env::start(true, true).await;
    env.link().await;
    let post = format!("POST /api/projects/{PROJECT_ID}/keys");
    env.fake.route(&post, |_| Reply::json(409, ERROR_QUOTA));
    let quota = within(env.client.create_share_key(&env.root(), "노트북", "read", "7d")).await;
    assert_eq!(error_code(quota), ErrorCode::Quota);

    env.fake.route(&post, |_| Reply::json(400, r#"{"code":"BAD_REQUEST","message":"이름이 올바르지 않습니다"}"#));
    let bad = within(env.client.create_share_key(&env.root(), "노트북", "read", "7d")).await;
    assert_eq!(error_code(bad), ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_ipc_share_keys_without_link_or_bad_id_fail_without_requests() {
    let env = Env::start(true, true).await;
    assert_eq!(error_code(within(env.client.list_share_keys(&env.root())).await), ErrorCode::NotFound);
    assert_eq!(error_code(within(env.client.create_share_key(&env.root(), "노트북", "read", "7d")).await), ErrorCode::NotFound);
    assert_eq!(error_code(within(env.client.revoke_share_key(&env.root(), "1")).await), ErrorCode::NotFound);

    env.link().await;
    let before = env.fake.project_requests();
    for bad in ["", "../x", "1/2", "a"] {
        assert_eq!(error_code(within(env.client.revoke_share_key(&env.root(), bad)).await), ErrorCode::NotFound);
    }
    assert_eq!(env.fake.project_requests(), before);
}
