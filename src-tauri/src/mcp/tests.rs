use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};

use serde_json::{Value, json};
use spec_core::author::{Author, AuthorSources};
use spec_core::project::create_project;
use spec_remote_proto::Scope;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use super::config::{self, MCP_FILE, McpConfig};
use super::{JsonHandler, McpState, McpStatus, ServerHandle, ToolDeps, port_unavailable, start, url};
use crate::commands::ProjectState;

pub(crate) const TOOL_NAMES: [&str; 11] = [
    "create_doc",
    "create_folder",
    "delete_entry",
    "get_status",
    "list_docs",
    "move_doc",
    "read_doc",
    "record_changes",
    "rename_entry",
    "search_docs",
    "update_doc",
];

// Why: 테스트가 PC의 전역 Git 설정을 읽지 않게 한다(core testutil::isolate_git과 같은 방식).
pub(crate) fn isolate_git() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let none = std::env::temp_dir().join("spec-app-tests-no-git-config");
        for level in [git2::ConfigLevel::ProgramData, git2::ConfigLevel::System, git2::ConfigLevel::XDG, git2::ConfigLevel::Global] {
            // Why: Once 안에서 1번만 바꾼다. git2를 쓰는 테스트는 모두 이 함수가 끝난 뒤에 시작하므로 안전하다.
            unsafe { git2::opts::set_search_path(level, none.as_path()) }.expect("libgit2 검색 경로 설정");
        }
    });
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    events: Arc<Mutex<Vec<Vec<String>>>>,
    server: ServerHandle,
}

impl Env {
    fn port(&self) -> u16 {
        self.server.port()
    }

    fn docs(&self) -> PathBuf {
        self.root.join("docs")
    }

    fn events(&self) -> Vec<Vec<String>> {
        self.events.lock().unwrap().clone()
    }
}

fn sources_in(dir: &Path) -> AuthorSources {
    AuthorSources { app_config_dir: dir.join("app-config"), global_git_configs: Vec::new() }
}

pub(crate) struct Setup {
    pub dir: tempfile::TempDir,
    pub root: PathBuf,
    pub events: Arc<Mutex<Vec<Vec<String>>>>,
    pub deps: ToolDeps,
}

// Why: 원격 연결 테스트도 같은 방식으로 임시 프로젝트와 알림 기록을 만든다.
pub(crate) fn setup(with_project: bool) -> Setup {
    isolate_git();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    fs::create_dir(&root).unwrap();
    let sources = sources_in(dir.path());
    let project = ProjectState::default();
    if with_project {
        let author = Author { name: "테스트 작성자".into(), email: "tester@example.com".into() };
        let ctx = create_project(root.to_str().unwrap(), "테스트", "NSI", Some(author), &sources).unwrap();
        *project.0.try_lock().unwrap() = Some(ctx);
    }
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let deps = ToolDeps { project, sources, notify: Arc::new(move |paths| sink.lock().unwrap().push(paths)) };
    Setup { dir, root, events, deps }
}

fn env(with_project: bool) -> Env {
    let Setup { dir, root, events, deps } = setup(with_project);
    let server = start(deps, 0).unwrap();
    Env { _dir: dir, root, events, server }
}

async fn http(port: u16, extra_headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if !extra_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        request.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in extra_headers {
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

async fn rpc(port: u16, method: &str, params: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
    let (status, text) = http(port, &[], &body).await;
    assert_eq!(status, 200, "{text}");
    serde_json::from_str(&text).unwrap()
}

// Why: 도구 결과는 JSON 문자열 1개(text)이다. 성공이면 값, 실패면 AppError JSON을 돌려준다.
async fn call(port: u16, name: &str, args: Value) -> Result<Value, Value> {
    let response = rpc(port, "tools/call", json!({ "name": name, "arguments": args })).await;
    let result = &response["result"];
    assert!(result.is_object(), "{response}");
    let content = result["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "{response}");
    let value: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    if result["isError"] == json!(true) { Err(value) } else { Ok(value) }
}

async fn create_doc(e: &Env, folder: &str, title: &str) -> String {
    let created = call(e.port(), "create_doc", json!({ "folderPath": folder, "title": title })).await.unwrap();
    created["path"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_initialize_returns_server_info_and_tools_capability() {
    let e = env(true);

    let response = rpc(
        e.port(),
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    )
    .await;

    assert_eq!(response["result"]["serverInfo"]["name"], "spec-app");
    assert!(response["result"]["capabilities"]["tools"].is_object(), "{response}");
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_lists_eleven_tools_with_hints_and_camel_case_inputs() {
    let e = env(true);

    let response = rpc(e.port(), "tools/list", json!({})).await;

    let tools = response["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, TOOL_NAMES);
    let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap().clone();
    for name in ["list_docs", "read_doc", "search_docs", "get_status"] {
        assert_eq!(tool(name)["annotations"]["readOnlyHint"], true, "{name}");
    }
    assert_eq!(tool("delete_entry")["annotations"]["destructiveHint"], true);
    let props = |name: &str| tool(name)["inputSchema"]["properties"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(props("update_doc"), ["baseHash", "body", "meta", "path"]);
    assert_eq!(props("create_folder"), ["name", "parentPath", "prefix"]);
    assert_eq!(props("create_doc"), ["folderPath", "title"]);
    assert_eq!(props("rename_entry"), ["newName", "path"]);
    assert_eq!(props("move_doc"), ["path", "targetFolderPath"]);
    assert_eq!(props("search_docs"), ["limit", "query"]);
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_read_then_update_doc_writes_file_and_notifies() {
    let e = env(true);
    let path = create_doc(&e, "", "개요").await;

    let doc = call(e.port(), "read_doc", json!({ "path": path })).await.unwrap();
    let mut meta = doc["meta"].clone();
    meta["status"] = json!("review");
    let written = call(
        e.port(),
        "update_doc",
        json!({ "path": path, "baseHash": doc["hash"], "body": "# 개요\n\nAI가 쓴 본문\n", "meta": meta }),
    )
    .await
    .unwrap();

    assert_eq!(written["written"], true);
    let text = fs::read_to_string(e.docs().join("개요.md")).unwrap();
    assert!(text.ends_with("---\n# 개요\n\nAI가 쓴 본문\n"), "{text}");
    assert!(text.contains("status: review"), "{text}");
    let again = call(e.port(), "read_doc", json!({ "path": "개요.md" })).await.unwrap();
    assert_eq!(again["hash"], written["hash"]);
    assert_eq!(e.events(), vec![vec!["개요.md".to_string()], vec!["개요.md".to_string()]]);
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_update_doc_with_stale_hash_returns_conflict() {
    let e = env(true);
    let path = create_doc(&e, "", "개요").await;
    let doc = call(e.port(), "read_doc", json!({ "path": path })).await.unwrap();
    let before = fs::read_to_string(e.docs().join("개요.md")).unwrap();

    let err = call(e.port(), "update_doc", json!({ "path": path, "baseHash": "0000", "body": "덮어쓰기", "meta": doc["meta"] }))
        .await
        .unwrap_err();

    assert_eq!(err["code"], "CONFLICT");
    assert!(err["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert_eq!(fs::read_to_string(e.docs().join("개요.md")).unwrap(), before);
    assert_eq!(e.events().len(), 1, "생성 알림만 있어야 한다");
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_write_tools_reject_dev_refs_without_changing_anything() {
    let e = env(true);
    let path = create_doc(&e, "", "개요").await;
    let doc = call(e.port(), "read_doc", json!({ "path": path })).await.unwrap();
    let before = snapshot(&e.root);
    let head = git_head(&e.root);
    let mut meta = doc["meta"].clone();
    meta["qa"] = json!(["d03e23b 확인"]);

    let rejected = [
        ("update_doc", json!({ "path": path, "baseHash": doc["hash"], "body": "PR #12에서 바꿈\n", "meta": doc["meta"] })),
        ("update_doc", json!({ "path": path, "baseHash": doc["hash"], "body": "기획\n", "meta": meta })),
        ("update_doc", json!({ "path": path, "baseHash": doc["hash"], "body": "<div>PR #12</div>\n", "meta": doc["meta"] })),
        ("create_doc", json!({ "folderPath": "", "title": "이슈 #3" })),
        ("create_folder", json!({ "parentPath": "", "name": "PR 4", "prefix": "PRF" })),
        ("rename_entry", json!({ "path": path, "newName": "1a2b3c4 정리" })),
        ("record_changes", json!({ "reason": "https://github.com/o/r/pull/5 반영" })),
    ];
    for (name, args) in rejected {
        let err = call(e.port(), name, args).await.unwrap_err();
        assert_eq!(err["code"], "INVALID_INPUT", "{name}");
    }

    assert_eq!(snapshot(&e.root), before);
    assert_eq!(git_head(&e.root), head, "거부한 요청은 기록하지 않는다");
    assert_eq!(e.events().len(), 1, "생성 알림만 있어야 한다");
    let response = rpc(e.port(), "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } })).await;
    assert!(response["result"]["instructions"].as_str().is_some_and(|s| s.contains("planning content only")), "{response}");
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_rejects_paths_outside_project() {
    let e = env(true);
    fs::write(e.root.join("밖.md"), "x").unwrap();

    for path in ["../밖.md", "..", ".spec/config.json", "C:/Windows/win.ini"] {
        let err = call(e.port(), "read_doc", json!({ "path": path })).await.unwrap_err();
        assert_eq!(err["code"], "PATH_OUTSIDE_PROJECT", "{path}");
        let err = call(e.port(), "delete_entry", json!({ "path": path })).await.unwrap_err();
        assert_eq!(err["code"], "PATH_OUTSIDE_PROJECT", "{path}");
    }
    assert!(e.root.join("밖.md").is_file());
    assert!(e.events().is_empty());
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_without_open_project_returns_not_a_project() {
    let e = env(false);

    for (name, args) in [("list_docs", json!({})), ("read_doc", json!({ "path": "a.md" })), ("record_changes", json!({ "reason": "r" }))] {
        let err = call(e.port(), name, args).await.unwrap_err();
        assert_eq!(err["code"], "NOT_A_PROJECT", "{name}");
    }
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_rejects_browser_origin_and_foreign_host() {
    let e = env(true);
    let port = e.port();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string();
    let rejected = [
        ("Origin", "http://evil.example".to_string()),
        ("Origin", "null".to_string()),
        ("Origin", format!("http://127.0.0.1:{port}")),
        ("Host", "evil.example".to_string()),
        ("Host", format!("evil.example:{port}")),
        ("Host", format!("127.0.0.1:{}", port.wrapping_add(1).max(1))),
    ];

    for (name, value) in &rejected {
        let (status, text) = http(port, &[(name, value.as_str())], &body).await;
        assert_eq!(status, 403, "{name}: {value} {text}");
    }
    for host in [format!("localhost:{port}"), format!("127.0.0.1:{port}")] {
        let (status, _) = http(port, &[("Host", host.as_str())], &body).await;
        assert_eq!(status, 200, "{host}");
    }
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_list_search_and_status() {
    let e = env(true);
    call(e.port(), "create_folder", json!({ "parentPath": "", "name": "수강", "prefix": "ENR" })).await.unwrap();
    let path = create_doc(&e, "수강", "환불 정책").await;

    let tree = call(e.port(), "list_docs", json!({})).await.unwrap();
    let hits = call(e.port(), "search_docs", json!({ "query": "환불" })).await.unwrap();
    let status = call(e.port(), "get_status", json!({})).await.unwrap();
    let empty = call(e.port(), "search_docs", json!({ "query": "  " })).await.unwrap_err();

    assert_eq!(tree[0]["path"], "수강");
    assert_eq!(tree[0]["children"][0]["id"], "ENR-001");
    assert_eq!(hits, json!([{ "path": path, "id": "ENR-001", "title": "환불 정책", "matches": [] }]));
    assert_eq!(status["changedDocs"], json!([path]));
    assert_eq!(status["hasChanges"], true);
    assert_eq!(empty["code"], "NAME_INVALID");
    assert_eq!(e.events(), vec![vec!["수강".to_string()], vec![path.clone()]]);
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_search_limit_defaults_to_twenty_and_caps_at_hundred() {
    let e = env(true);
    for i in 0..105 {
        fs::write(e.docs().join(format!("문서{i:03}.md")), format!("---\nid: NSI-{i:03}\ntitle: 문서{i:03}\nstatus: draft\n---\n공통\n")).unwrap();
    }

    let default = call(e.port(), "search_docs", json!({ "query": "공통" })).await.unwrap();
    let three = call(e.port(), "search_docs", json!({ "query": "공통", "limit": 3 })).await.unwrap();
    let huge = call(e.port(), "search_docs", json!({ "query": "공통", "limit": 1000 })).await.unwrap();

    assert_eq!(default.as_array().unwrap().len(), 20);
    assert_eq!(three.as_array().unwrap().len(), 3);
    assert_eq!(huge.as_array().unwrap().len(), 100);
    assert_eq!(huge[99]["path"], "문서099.md");
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_rename_move_delete_and_record_changes() {
    let e = env(true);
    call(e.port(), "create_folder", json!({ "parentPath": "", "name": "결제", "prefix": "PAY" })).await.unwrap();
    let a = create_doc(&e, "", "가").await;
    let b = create_doc(&e, "", "나").await;

    let renamed = call(e.port(), "rename_entry", json!({ "path": a, "newName": "가나다" })).await.unwrap();
    let moved = call(e.port(), "move_doc", json!({ "path": b, "targetFolderPath": "결제" })).await.unwrap();
    let deleted = call(e.port(), "delete_entry", json!({ "path": "가나다.md" })).await.unwrap();
    let recorded = call(e.port(), "record_changes", json!({ "reason": "AI 정리" })).await.unwrap();
    let nothing = call(e.port(), "record_changes", json!({ "reason": "다시" })).await.unwrap_err();

    assert_eq!(renamed, json!("가나다.md"));
    assert_eq!(moved, json!("결제/나.md"));
    assert_eq!(deleted, Value::Null);
    assert!(!e.docs().join("가나다.md").exists());
    assert!(e.docs().join("결제/나.md").is_file());
    assert!(recorded["commitId"].as_str().is_some_and(|id| id.len() == 40), "{recorded}");
    assert!(recorded["fileCount"].as_u64().unwrap() >= 2, "{recorded}");
    assert_eq!(nothing["code"], "NO_CHANGES");
    let repo = git2::Repository::open(&e.root).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    assert_eq!(head.message_bytes(), "AI 정리".as_bytes());
    assert_eq!(head.author().email_bytes(), b"tester@example.com");
    let events = e.events();
    assert_eq!(
        events[3..],
        [
            vec!["가.md".to_string(), "가나다.md".to_string()],
            vec!["나.md".to_string(), "결제/나.md".to_string()],
            vec!["가나다.md".to_string()],
            vec![],
        ]
    );
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_write_tool_failing_after_disk_change_notifies_full_reload() {
    let e = env(true);
    call(e.port(), "create_folder", json!({ "parentPath": "", "name": "결제", "prefix": "PAY" })).await.unwrap();
    create_doc(&e, "결제", "환불").await;
    // Why: 폴더를 지운 다음 단계(설정 저장)가 실패하게 한다. 임시 파일 자리에 폴더가 있으면 파일을 만들 수 없다.
    fs::create_dir(e.root.join(".spec").join("config.json.spec-tmp")).unwrap();

    let err = call(e.port(), "delete_entry", json!({ "path": "결제" })).await.unwrap_err();

    assert_eq!(err["code"], "IO");
    assert!(!e.docs().join("결제").exists(), "폴더는 이미 지워졌다");
    assert_eq!(e.events(), vec![vec!["결제".to_string()], vec!["결제/환불.md".to_string()], vec![]]);
    e.server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_start_on_busy_port_fails_and_stop_releases_port() {
    let e = env(true);
    let port = e.port();
    let deps = || ToolDeps { project: ProjectState::default(), sources: sources_in(e.root.as_path()), notify: Arc::new(|_| {}) };

    let busy = start(deps(), port);
    assert!(busy.is_err());
    let _ = rpc(port, "tools/list", json!({})).await;
    e.server.stop().await;

    let again = start(deps(), port).expect("끈 뒤 같은 포트로 다시 켤 수 있어야 한다");
    let response = rpc(again.port(), "tools/list", json!({})).await;
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), TOOL_NAMES.len());
    again.stop().await;
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err(), "끈 뒤에는 연결을 받지 않아야 한다");
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

fn state_in(dir: &Path) -> McpState {
    let deps = ToolDeps { project: ProjectState::default(), sources: sources_in(dir), notify: Arc::new(|_| {}) };
    McpState::init(deps, dir.join("app-config"))
}

fn saved(dir: &Path) -> Option<Value> {
    fs::read(dir.join("app-config").join(MCP_FILE)).ok().map(|b| serde_json::from_slice(&b).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_state_is_off_by_default() {
    let dir = tempfile::tempdir().unwrap();

    let status = state_in(dir.path()).status().await;

    assert_eq!(
        status,
        McpStatus { enabled: false, running: false, port: 47600, url: "http://127.0.0.1:47600/mcp".into(), error: None }
    );
    assert_eq!(saved(dir.path()), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_state_enable_starts_server_and_disable_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path());
    let port = free_port();

    let on = state.set_enabled(true, Some(i64::from(port))).await.unwrap();
    let listed = rpc(port, "tools/list", json!({})).await;
    let off = state.set_enabled(false, None).await.unwrap();

    assert_eq!(on, McpStatus { enabled: true, running: true, port, url: url(port), error: None });
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), TOOL_NAMES.len());
    assert_eq!(off, McpStatus { enabled: false, running: false, port, url: url(port), error: None });
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    assert_eq!(saved(dir.path()), Some(json!({ "enabled": false, "port": port })));
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_state_disable_stops_server_even_when_saving_fails() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path());
    let port = free_port();
    state.set_enabled(true, Some(i64::from(port))).await.unwrap();
    let config_dir = dir.path().join("app-config");
    fs::remove_dir_all(&config_dir).unwrap();
    fs::write(&config_dir, "설정 폴더 자리에 파일").unwrap();

    let err = state.set_enabled(false, None).await.unwrap_err();

    assert_eq!(serde_json::to_value(&err).unwrap()["code"], "IO");
    assert!(!state.status().await.running);
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err(), "저장에 실패해도 끈 뒤에는 연결을 받지 않아야 한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_state_busy_port_saves_enabled_and_reports_error_then_retry_starts() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path());
    let blocker = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = blocker.local_addr().unwrap().port();

    let failed = state.set_enabled(true, Some(i64::from(port))).await.unwrap();

    assert_eq!(failed, McpStatus { enabled: true, running: false, port, url: url(port), error: Some(port_unavailable(port)) });
    assert_eq!(saved(dir.path()), Some(json!({ "enabled": true, "port": port })));
    drop(blocker);
    let retried = state.set_enabled(true, None).await.unwrap();
    assert_eq!((retried.running, retried.error), (true, None));
    state.set_enabled(false, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_state_rejects_port_out_of_range_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_in(dir.path());

    for port in [-1, 0, 80, 1023, 65536, 70000] {
        let err = state.set_enabled(true, Some(port)).await.unwrap_err();
        assert_eq!(serde_json::to_value(&err).unwrap()["code"], "NAME_INVALID", "{port}");
    }
    assert_eq!(saved(dir.path()), None);
    assert!(!state.status().await.running);
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_state_init_starts_server_when_saved_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    config::save(&dir.path().join("app-config"), &McpConfig { enabled: true, port }).unwrap();

    let state = state_in(dir.path());

    assert_eq!(state.status().await, McpStatus { enabled: true, running: true, port, url: url(port), error: None });
    let listed = rpc(port, "tools/list", json!({})).await;
    assert!(listed["result"]["tools"].is_array());
    state.set_enabled(false, None).await.unwrap();
}

#[test]
fn mcp_port_unavailable_message_uses_korean_particle() {
    assert_eq!(port_unavailable(47600), "포트 47600을 사용할 수 없습니다");
    assert_eq!(port_unavailable(47601), "포트 47601을 사용할 수 없습니다");
    assert_eq!(port_unavailable(47602), "포트 47602를 사용할 수 없습니다");
    assert_eq!(port_unavailable(50004), "포트 50004를 사용할 수 없습니다");
    assert_eq!(port_unavailable(50005), "포트 50005를 사용할 수 없습니다");
    assert_eq!(port_unavailable(50009), "포트 50009를 사용할 수 없습니다");
    assert_eq!(port_unavailable(50010), "포트 50010을 사용할 수 없습니다");
}

#[test]
fn contract_mcp_status_serializes_camel_case() {
    let status = McpStatus { enabled: true, running: false, port: 47600, url: url(47600), error: Some("e".into()) };
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!({ "enabled": true, "running": false, "port": 47600, "url": "http://127.0.0.1:47600/mcp", "error": "e" })
    );
}

// Why: 아래는 원격 연결이 HTTP 없이 부르는 경로(handle_json)의 테스트이다.
const READ_TOOLS: [&str; 4] = ["get_status", "list_docs", "read_doc", "search_docs"];

fn json_handler(s: &Setup) -> JsonHandler {
    JsonHandler::new(s.deps.clone(), CancellationToken::new())
}

async fn json_rpc(h: &JsonHandler, scope: Scope, method: &str, params: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params }).to_string();
    let out = h.handle_json(scope, body.as_bytes()).await.expect("요청에는 응답이 있어야 한다");
    serde_json::from_slice(&out).unwrap()
}

fn tool_names(response: &Value) -> Vec<String> {
    let mut names: Vec<String> =
        response["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    names
}

fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

fn git_head(root: &Path) -> Option<git2::Oid> {
    git2::Repository::open(root).unwrap().head().ok().and_then(|h| h.target())
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_json_full_scope_initializes_and_lists_eleven_tools() {
    let s = setup(true);
    let h = json_handler(&s);

    let init = json_rpc(
        &h,
        Scope::Full,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    )
    .await;
    let listed = json_rpc(&h, Scope::Full, "tools/list", json!({})).await;

    assert_eq!(init["id"], 7);
    assert_eq!(init["result"]["serverInfo"]["name"], "spec-app");
    assert_eq!(tool_names(&listed), TOOL_NAMES);
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_json_read_scope_lists_and_runs_only_read_tools() {
    let s = setup(true);
    let h = json_handler(&s);
    let created = json_rpc(&h, Scope::Full, "tools/call", json!({ "name": "create_doc", "arguments": { "folderPath": "", "title": "개요" } })).await;
    assert_eq!(created["result"]["isError"], false, "{created}");

    let listed = json_rpc(&h, Scope::Read, "tools/list", json!({})).await;
    let read = json_rpc(&h, Scope::Read, "tools/call", json!({ "name": "read_doc", "arguments": { "path": "개요.md" } })).await;
    let tree = json_rpc(&h, Scope::Read, "tools/call", json!({ "name": "list_docs", "arguments": {} })).await;

    assert_eq!(tool_names(&listed), READ_TOOLS);
    assert_eq!(read["result"]["isError"], false, "{read}");
    assert_eq!(tree["result"]["isError"], false, "{tree}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_json_read_scope_rejects_every_write_tool_without_running_it() {
    let s = setup(true);
    let h = json_handler(&s);
    json_rpc(&h, Scope::Full, "tools/call", json!({ "name": "create_folder", "arguments": { "parentPath": "", "name": "결제", "prefix": "PAY" } }))
        .await;
    json_rpc(&h, Scope::Full, "tools/call", json!({ "name": "create_doc", "arguments": { "folderPath": "", "title": "개요" } })).await;
    let doc = json_rpc(&h, Scope::Read, "tools/call", json!({ "name": "read_doc", "arguments": { "path": "개요.md" } })).await;
    let doc: Value = serde_json::from_str(doc["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let before = (snapshot(&s.root), s.events.lock().unwrap().len(), git_head(&s.root));
    let writes = [
        ("create_folder", json!({ "parentPath": "", "name": "새 폴더", "prefix": "NEW" })),
        ("create_doc", json!({ "folderPath": "", "title": "새 문서" })),
        ("update_doc", json!({ "path": "개요.md", "baseHash": doc["hash"], "body": "바뀐 본문\n", "meta": doc["meta"] })),
        ("rename_entry", json!({ "path": "개요.md", "newName": "바뀐 이름" })),
        ("move_doc", json!({ "path": "개요.md", "targetFolderPath": "결제" })),
        ("delete_entry", json!({ "path": "개요.md" })),
        ("record_changes", json!({ "reason": "원격에서 기록" })),
    ];
    let mut write_names: Vec<&str> = writes.iter().map(|(n, _)| *n).chain(READ_TOOLS).collect();
    write_names.sort();
    assert_eq!(write_names, TOOL_NAMES, "도구가 늘면 이 테스트에 더해야 한다");

    for (name, args) in writes {
        let response = json_rpc(&h, Scope::Read, "tools/call", json!({ "name": name, "arguments": args })).await;
        assert!(response["error"].is_object(), "{name}: {response}");
        assert!(response.get("result").is_none(), "{name}: {response}");
    }
    for name in ["UPDATE_DOC", "update_doc ", "delete_entry\u{0}", "", "tools/call"] {
        let response = json_rpc(&h, Scope::Read, "tools/call", json!({ "name": name, "arguments": { "path": "개요.md" } })).await;
        assert!(response["error"].is_object(), "{name:?}: {response}");
    }

    assert_eq!((snapshot(&s.root), s.events.lock().unwrap().len(), git_head(&s.root)), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_json_rejects_batch_without_running_any_request() {
    let s = setup(true);
    let h = json_handler(&s);
    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "create_doc", "arguments": { "folderPath": "", "title": "배치" } } },
        { "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }
    ])
    .to_string();

    for scope in [Scope::Read, Scope::Full] {
        for body in [batch.as_str(), "  [ ]", "[]"] {
            let out = h.handle_json(scope, body.as_bytes()).await.expect("배치에도 오류 응답이 있어야 한다");
            let response: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(response["error"]["code"], -32600, "{scope:?} {body}: {response}");
            assert_eq!(response["id"], Value::Null);
        }
    }

    assert!(!s.root.join("docs").join("배치.md").exists());
    assert!(s.events.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_json_notification_has_no_response_and_broken_json_is_parse_error() {
    let s = setup(true);
    let h = json_handler(&s);

    let note = h.handle_json(Scope::Read, br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
    let broken: Value = serde_json::from_slice(&h.handle_json(Scope::Full, b"{ broken").await.unwrap()).unwrap();

    assert_eq!(note, None);
    assert_eq!(broken["error"]["code"], -32700, "{broken}");
}

const TOOLS_CONTRACT_PATH: &str = "../contract/mcp/tools.json";

// Why: 서버 MCP가 앱과 같은 도구 이름·입력을 쓰는지 같은 파일로 확인한다. 설명은 서버가 따로 쓰므로 넣지 않는다.
async fn tools_contract() -> String {
    let e = env(true);
    let response = rpc(e.port(), "tools/list", json!({})).await;
    e.server.stop().await;
    let mut tools: Vec<Value> = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap();
            json!({
                "name": name,
                "readOnly": super::tools::READ_TOOLS.contains(&name),
                "inputSchema": t["inputSchema"],
            })
        })
        .collect();
    tools.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    serde_json::to_string_pretty(&json!({ "tools": tools })).unwrap() + "\n"
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn write_tools_contract() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(TOOLS_CONTRACT_PATH);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, tools_contract().await).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_contract_file_is_current() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(TOOLS_CONTRACT_PATH);
    let saved: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let now: Value = serde_json::from_str(&tools_contract().await).unwrap();
    assert_eq!(saved, now, "contract/mcp/tools.json이 오래되었습니다. write_tools_contract를 실행하십시오");
}
