//! 실제 서버(자식 프로세스 + 테스트 DB)와 sync 관리자 2개(A = owner, B = editor)의 왕복.
//! 환경 변수 `TEST_DATABASE_URL`(테스트 DB)과 `SPEC_SERVER_BIN`(서버 바이너리 경로)이 있을 때만 돈다.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::*;
use crate::commands::ProjectState;
use crate::server::{MemberTarget, read_link};
use crate::server::transfer::{download_project, upload_project};
use crate::sync::to_docs_rel;

/// A·B 편집기의 Y client id. 두 사람의 편집이 겹치지 않게 다른 값을 쓴다.
const A_CLIENT: u64 = 4101;
const B_CLIENT: u64 = 4102;
const RECEIVE_LIMIT: Duration = Duration::from_secs(2);
const READY_LIMIT: Duration = Duration::from_secs(60);

static SCHEMA_SEQ: AtomicU64 = AtomicU64::new(0);

/// (DB 주소, 서버 바이너리). 하나라도 없으면 None(시험을 건너뜀).
fn settings() -> Option<(String, PathBuf)> {
    let db = std::env::var("TEST_DATABASE_URL").ok().filter(|v| !v.trim().is_empty());
    let bin = std::env::var("SPEC_SERVER_BIN").ok().filter(|v| !v.trim().is_empty()).map(PathBuf::from);
    match (db, bin) {
        (Some(db), Some(bin)) => {
            assert!(bin.is_file(), "SPEC_SERVER_BIN이 가리키는 서버 바이너리가 없습니다");
            Some((db, bin))
        }
        _ => {
            eprintln!("건너뜀: 환경 변수 TEST_DATABASE_URL과 SPEC_SERVER_BIN이 필요합니다");
            None
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn two_docs() -> Vec<(&'static str, Vec<u8>)> {
    vec![("a.md", doc_bytes("SP-1", "a", "가나다")), ("b.md", doc_bytes("SP-2", "b", "라마바"))]
}

// ---------- 실제 서버 ----------

struct RealServer {
    url: String,
    child: Child,
    db: tokio_postgres::Client,
    schema: String,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

impl RealServer {
    async fn start(db_url: &str, bin: &Path) -> Self {
        let (db, connection) = tokio_postgres::connect(db_url, tokio_postgres::NoTls).await.expect("테스트 DB 연결");
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let schema = format!("ct11_{}_{}_{}", std::process::id(), nanos, SCHEMA_SEQ.fetch_add(1, Ordering::SeqCst));
        // Why: 시험마다 새 스키마를 써서 서버 마이그레이션·행이 다른 시험과 섞이지 않게 한다. 이름은 숫자로만 만들어 직접 넣어도 안전하다.
        db.batch_execute(&format!("CREATE SCHEMA {schema}; SET search_path TO {schema}")).await.expect("스키마 생성");

        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        let data = dir.path().join("data");
        fs::create_dir(&web).unwrap();
        fs::write(web.join("index.html"), "<!doctype html><title>ct11</title>").unwrap();
        fs::create_dir(&data).unwrap();
        let log = dir.path().join("server.log");
        let out = File::create(&log).unwrap();
        let port = free_port();
        let url = format!("http://127.0.0.1:{port}");
        let sep = if db_url.contains('?') { '&' } else { '?' };
        let child = Command::new(bin)
            .env("DATABASE_URL", format!("{db_url}{sep}options[search_path]={schema}"))
            .env("GOOGLE_CLIENT_ID", "ct11-client.apps.googleusercontent.com")
            .env("GOOGLE_CLIENT_SECRET", "ct11-unused")
            .env("PUBLIC_URL", &url)
            .env("PORT", port.to_string())
            .env("WEB_DIR", &web)
            .env("DATA_DIR", &data)
            .env("AUTH_RATE_LIMIT", "10000")
            .env("API_RATE_LIMIT", "10000")
            .env("LIVE_ENABLED", "true")
            .env_remove("IP_HEADER")
            .env_remove("TRUST_PROXY_HOPS")
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .expect("서버 바이너리 실행");
        let mut server = Self { url, child, db, schema, log, _dir: dir };
        server.wait_ready().await;
        server
    }

    async fn wait_ready(&mut self) {
        let http = crate::account::http_client().unwrap();
        let deadline = Instant::now() + READY_LIMIT;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                panic!("서버가 준비 전에 끝남({status})");
            }
            let health = http.get(format!("{}/healthz", self.url)).timeout(Duration::from_secs(2)).send().await;
            if health.is_ok_and(|r| r.status().is_success()) {
                return;
            }
            assert!(Instant::now() < deadline, "서버가 시간 안에 준비되지 않음");
            pause(100).await;
        }
    }

    /// 사용자 1명과 그 사람의 앱 세션을 넣는다. 반환: (이메일, 토큰 원문).
    async fn user(&self, name: &str) -> (String, String) {
        let email = format!("{name}@example.com");
        let row = self
            .db
            .query_one(
                "INSERT INTO users (google_sub, email, name) VALUES ($1, $2, $3) RETURNING id",
                &[&format!("sub-{name}"), &email, &name],
            )
            .await
            .expect("users 행");
        let id: i64 = row.get(0);
        let token = format!("ct11-{}", crate::sync::random_id());
        // Why: 서버는 토큰 원문이 아니라 SHA-256만 저장한다. 앱 로그인으로 받은 토큰과 같은 행을 만든다.
        self.db
            .execute(
                "INSERT INTO sessions (token_hash, user_id, kind, expires_at) \
                 VALUES (sha256(convert_to($1::text, 'UTF8')), $2, 'app', now() + interval '1 day')",
                &[&token, &id],
            )
            .await
            .expect("sessions 행");
        (email, token)
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

}

/// 서버를 끝내고 이 시험의 스키마를 지운다.
impl Drop for RealServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("--- 서버 로그 ---\n{}", self.log_text());
        }
        // Why: 실패한 시험도 스키마를 남기지 않게 Drop에서 지운다. DB 연결 작업은 시험 runtime 위에서 돌므로 그 runtime으로 기다린다.
        let sql = format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema);
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        {
            let drop_schema = tokio::time::timeout(Duration::from_secs(5), self.db.batch_execute(&sql));
            let _ = tokio::task::block_in_place(|| handle.block_on(drop_schema));
        }
    }
}

// ---------- 앱 2개 ----------

/// 앱 1개: 계정(토큰 저장소)·서버 요청·화면 이벤트 기록.
struct Person {
    dir: tempfile::TempDir,
    client: ServerClient,
    events: Arc<Mutex<Vec<SyncEvent>>>,
}

impl Person {
    fn new(url: &str, token: String) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(MemoryStore::default());
        tokens.save(&StoredToken { origin: url.to_string(), token }).unwrap();
        let options = AccountOptions {
            default_server_url: url.to_string(),
            login_timeout: Duration::from_secs(600),
            request_timeout: Duration::from_secs(5),
            logout_timeout: Duration::from_secs(3),
        };
        let account = AccountState::new(dir.path().join("app-config"), tokens, Arc::new(NoBrowser), options);
        let server_options = ServerOptions {
            request_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(5),
            transfer_timeout: Duration::from_secs(30),
        };
        let client = ServerClient::new(account, server_options, Arc::new(|| {}));
        Self { dir, client, events: Arc::new(Mutex::new(Vec::new())) }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("proj")
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("app-config")
    }

    fn has_notice(&self, kind: NoticeKind, reason: Option<NoticeReason>) -> bool {
        lock(&self.events).iter().any(|e| matches!(e, SyncEvent::Notice(n) if n.kind == kind && n.reason == reason))
    }
}

/// A가 만들어 올린 프로젝트를 B가 editor로 받은 상태.
struct Pair {
    server: RealServer,
    a: Person,
    b: Person,
    a_ctx: ProjectCtx,
    b_ctx: ProjectCtx,
    project_id: String,
    b_email: String,
}

impl Pair {
    /// 환경 변수가 없으면 None.
    async fn new(docs: Files<'_>) -> Option<Self> {
        let (db_url, bin) = settings()?;
        isolate_git();
        let server = RealServer::start(&db_url, &bin).await;
        let (a_email, a_token) = server.user("ct11-a").await;
        let (b_email, b_token) = server.user("ct11-b").await;
        let a = Person::new(&server.url, a_token);
        let b = Person::new(&server.url, b_token);

        fs::create_dir(a.root()).unwrap();
        let sources = AuthorSources { app_config_dir: a.config_dir(), global_git_configs: Vec::new() };
        let author = Author { name: "A 작성자".into(), email: a_email };
        let a_ctx = create_project(a.root().to_str().unwrap(), "수강 정책", "SP", Some(author.clone()), &sources).unwrap();
        for (path, bytes) in docs {
            let file = a_ctx.docs_dir().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        record_changes(&a_ctx, "문서 추가", Some(&author)).unwrap();
        let a_state = ProjectState(Arc::new(tokio::sync::Mutex::new(Some(a_ctx.clone()))));
        let link = within(upload_project(&a.client, &a_state)).await.expect("A가 프로젝트 올리기");
        let project_target = MemberTarget { object_type: spec_core::access::ObjectType::Project, path: String::new() };
        within(a.client.invite_member(&a.root(), &b_email, Role::Editor, project_target)).await.expect("A가 B를 editor로 초대");

        fs::create_dir(b.root()).unwrap();
        let b_state = ProjectState(Arc::new(tokio::sync::Mutex::new(None)));
        let b_root = b.root().to_str().unwrap().to_string();
        within(download_project(&b.client, &b_state, &b.config_dir(), &link.project_id, &b_root)).await.expect("B가 프로젝트 받기");
        let b_ctx = b_state.0.lock().await.clone().expect("받은 프로젝트");
        Some(Self { server, a, b, a_ctx, b_ctx, project_id: link.project_id, b_email })
    }

    fn manager(person: &Person, ctx: &ProjectCtx) -> SyncManager {
        let events = person.events.clone();
        let sink = Arc::new(move |event: SyncEvent| lock(&events).push(event));
        SyncManager::new(ctx.clone(), person.client.clone(), fast_options(), sink)
    }

    /// 두 관리자를 시작하고 둘 다 연결될 때까지 기다린다.
    async fn online(&self) -> (SyncManager, SyncManager) {
        let a = Self::manager(&self.a, &self.a_ctx);
        let b = Self::manager(&self.b, &self.b_ctx);
        within(a.start()).await.expect("A sync 시작");
        within(b.start()).await.expect("B sync 시작");
        eventually("A·B 연결", || a.status().state == SyncState::On && b.status().state == SyncState::On).await;
        (a, b)
    }

    fn read_a(&self, rel: &str) -> String {
        fs::read(self.a_ctx.docs_dir().join(rel)).map(|b| text_of(&b)).unwrap_or_default()
    }

    fn read_b(&self, rel: &str) -> String {
        fs::read(self.b_ctx.docs_dir().join(rel)).map(|b| text_of(&b)).unwrap_or_default()
    }

    // Why: 관리자를 먼저 닫아야 서버를 끈 뒤 재연결 시도가 남지 않는다.
    async fn stop(self, managers: [SyncManager; 2]) {
        for manager in managers {
            within(manager.shutdown()).await;
        }
        drop(self.server);
    }
}

/// 편집기 자신의 상태(열 때 받은 상태 + 자기 편집)에 channel로 온 update를 모두 합친 본문(편집기가 보는 내용).
fn editor_markdown(own: &[u8], channel: &Captured) -> String {
    let state = channel.of(FrameKind::Update).iter().fold(own.to_vec(), |state, f| merged(&state, &f.bin));
    markdown_of(&state)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "TEST_DATABASE_URL과 서버 바이너리 필요"]
async fn ct11_a_typing_reaches_b_within_two_seconds() {
    let Some(pair) = Pair::new(&two_docs()).await else { return };
    let (ma, mb) = pair.online().await;
    let (ca, cb) = (Captured::default(), Captured::default());
    let oa = open(&ma, "a.md", &ca).await;
    let ob = open(&mb, "a.md", &cb).await;
    assert!(oa.editable && ob.editable, "owner·editor 모두 편집 가능: {:?} / {:?}", oa.reason, ob.reason);
    assert_eq!(oa.generation, ob.generation, "같은 서버 문서 계보");
    assert_eq!(markdown_of(&oa.update), markdown_of(&ob.update), "같은 본문에서 시작");

    let (a_state, update) = edit(&oa.update, A_CLIENT, "A가 입력한 문단");
    let want = markdown_of(&a_state);
    let started = Instant::now();
    within(ma.push(&oa.session, 1, update)).await.expect("A collab_push");
    loop {
        if editor_markdown(&ob.update, &cb) == want {
            break;
        }
        assert!(started.elapsed() < RECEIVE_LIMIT, "B가 2초 안에 같은 본문을 받지 못함: {}", editor_markdown(&ob.update, &cb));
        pause(10).await;
    }
    eprintln!("B 편집기 수신까지 {:?}", started.elapsed());
    eventually("B의 .md에도 씀", || pair.read_b("a.md").contains("A가 입력한 문단")).await;
    pair.stop([ma, mb]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "TEST_DATABASE_URL과 서버 바이너리 필요"]
async fn ct11_both_edit_while_off_then_both_edits_remain() {
    let Some(pair) = Pair::new(&two_docs()).await else { return };
    let (ma, mb) = pair.online().await;
    let (ca, cb) = (Captured::default(), Captured::default());
    let oa = open(&ma, "a.md", &ca).await;
    let ob = open(&mb, "a.md", &cb).await;

    within(ma.set_enabled(false)).await.expect("A set_sync(false)");
    within(mb.set_enabled(false)).await.expect("B set_sync(false)");
    eventually("A·B 꺼짐", || ma.status().state == SyncState::Off && mb.status().state == SyncState::Off).await;
    let (a_own, ua) = edit(&oa.update, A_CLIENT, "A가 꺼진 동안 쓴 문단");
    within(ma.push(&oa.session, 1, ua)).await.expect("A collab_push");
    let (b_own, ub) = edit(&ob.update, B_CLIENT, "B가 꺼진 동안 쓴 문단");
    within(mb.push(&ob.session, 1, ub)).await.expect("B collab_push");
    pause(300).await;
    assert!(!pair.read_b("a.md").contains("A가 꺼진 동안"), "꺼진 동안에는 서로 받지 않는다");
    assert!(!pair.read_a("a.md").contains("B가 꺼진 동안"), "꺼진 동안에는 서로 받지 않는다");

    let a_store = SyncStore::new(pair.a_ctx.root(), &pair.project_id);
    let a_pending = || a_store.load_doc("SP-1").ok().flatten().is_some_and(|d| d.is_pending());
    eventually("A 로컬 Y에 보내지 않은 변경", a_pending).await;

    // Why: `merged`는 다시 켠 뒤 join으로 로컬 sv가 바뀐 쪽에만 온다. A의 편집이 서버에 저장된 뒤 B를 켜서 B 쪽을 확정한다.
    within(ma.set_enabled(true)).await.expect("A set_sync(true)");
    eventually("A 편집이 서버에 저장됨(saved)", || !a_pending()).await;
    within(mb.set_enabled(true)).await.expect("B set_sync(true)");
    let both = |text: &str| text.contains("A가 꺼진 동안 쓴 문단") && text.contains("B가 꺼진 동안 쓴 문단");
    eventually("A의 .md에 둘 다 남음", || both(&pair.read_a("a.md"))).await;
    eventually("B의 .md에 둘 다 남음", || both(&pair.read_b("a.md"))).await;
    eventually("B merged 알림", || pair.b.has_notice(NoticeKind::Merged, None)).await;
    eventually("A·B 편집기에도 상대 편집이 감", || both(&editor_markdown(&a_own, &ca)) && both(&editor_markdown(&b_own, &cb))).await;
    pair.stop([ma, mb]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "TEST_DATABASE_URL과 서버 바이너리 필요"]
async fn ct11_removed_member_loses_manifest_files() {
    let Some(pair) = Pair::new(&two_docs()).await else { return };
    let (ma, mb) = pair.online().await;
    let store = SyncStore::new(pair.b_ctx.root(), &pair.project_id);
    let prefix = pair.b_ctx.docs_repo_prefix();
    let manifest = store.read_manifest().expect("B manifest 읽기").expect("B manifest");
    let files: Vec<String> = manifest.entries.iter().filter_map(|e| to_docs_rel(&prefix, &e.path)).collect();
    for name in ["a.md", "b.md"] {
        assert!(files.iter().any(|f| f == name), "manifest에 {name}: {files:?}");
    }
    assert!(files.iter().all(|f| pair.b_ctx.docs_dir().join(f).exists()), "제거 전에는 B에 파일이 있다");

    let members = within(pair.a.client.list_members(&pair.a.root())).await.expect("멤버 목록");
    let member = members.iter().find(|m| m.email == pair.b_email).expect("B 멤버 행");
    within(pair.a.client.remove_member(&pair.a.root(), &member.id)).await.expect("A가 B를 제거");

    eventually("B 회수 상태", || mb.status().state == SyncState::Revoked).await;
    eventually("B의 manifest 파일 삭제", || files.iter().all(|f| !pair.b_ctx.docs_dir().join(f).exists())).await;
    let link = read_link(pair.b_ctx.root()).expect("링크 읽기").expect("링크 파일은 남는다");
    assert_eq!(link.state, LinkState::Revoked);
    assert!(pair.b.has_notice(NoticeKind::Removed, Some(NoticeReason::Revoked)), "removed{{revoked}} 알림");
    assert!(backup_files(&store).is_empty(), "보내지 않은 변경이 없으면 백업하지 않는다");
    assert!(!pair.b.has_notice(NoticeKind::BackedUp, None));
    assert!(pair.b_ctx.root().join(".git").is_dir(), ".git은 남긴다");
    assert!(pair.b_ctx.root().join(".spec").join("config.json").is_file(), ".spec은 남긴다");

    assert_eq!(ma.status().state, SyncState::On, "owner A는 그대로 연결");
    assert!(pair.read_a("a.md").contains("가나다") && pair.read_a("b.md").contains("라마바"), "A의 파일은 그대로");
    pair.stop([ma, mb]).await;
}
