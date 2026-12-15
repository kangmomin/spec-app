//! 프로젝트 끝점 통합 테스트.
//! 근거: CT-01, CT-02, CT-04, CT-05, CT-07, CT-14(서버 자동 부분), Plan "올리기 처리 순서", "받기 데이터".

mod common;

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::*;
use serde_json::{Value, json};
use spec_app_server::projects::sweep_data_dir;

const HEAD_HEX: &str = "0123456789abcdef0123456789abcdef01234567";
const MEMBER_ID_SAMPLE: &str = "1";

async fn owner_app(adjust: impl FnOnce(&mut spec_app_server::Config)) -> (TestApp, String, i64) {
    let app = project_app(adjust).await;
    let token = login(&app, "owner").await;
    let owner = user_id(&app, "owner@example.com").await;
    (app, token, owner)
}

/// 실패한 올리기는 `projects/`와 `tmp/`에 아무것도 남기지 않는다.
fn assert_no_leftovers(app: &TestApp) {
    let projects = dir_entries(&app.data_dir.join("projects"));
    assert!(projects.is_empty(), "projects/에 남은 항목: {projects:?}");
    let tmp = dir_entries(&app.data_dir.join("tmp"));
    assert!(tmp.is_empty(), "tmp/에 남은 항목: {tmp:?}");
}

fn contract_item(contract: &str, index: usize) -> String {
    let v: Value = serde_json::from_str(contract).unwrap();
    v[index].to_string()
}

fn message(resp: &Resp) -> String {
    resp.json()["message"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

// --- CT-01 (AC-03) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_upload_returns_201_owner_tuple_and_full_history() {
    let (app, token, owner) = owner_app(|_| {}).await;
    let repo = TestRepo::new();
    let commits = project_history(&repo);
    let head = *commits.last().unwrap();

    let resp = upload(&app, &token, repo.pack(head), head, &idem_key(1)).await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let body = resp.json();
    assert_same_shape(
        &body,
        include_str!("../../contract/http/project_created.json"),
    );
    let id = body["id"].as_str().unwrap().to_string();
    assert!(is_project_id(&id), "id 형식: {id}");
    assert_eq!(body["name"], PROJECT_NAME);
    assert_eq!(body["role"], "owner");
    assert_eq!(body["access"], "full");

    let rows: Vec<(String, String, String, Option<i64>)> = sqlx::query_as(
        "SELECT object_type, object_path, relation, subject_user_id FROM tuples WHERE project_id = $1",
    )
    .bind(&id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![("project".into(), "".into(), "owner".into(), Some(owner))]
    );

    let stored =
        git2::Repository::open_bare(repo_dir(&app, &id)).expect("projects/{id}.git 저장소");
    let stored_head = stored
        .revparse_single("HEAD")
        .unwrap()
        .peel_to_commit()
        .unwrap()
        .id();
    assert_eq!(stored_head, head, "서버 HEAD = 보낸 head");
    for c in &commits {
        stored
            .find_commit(*c)
            .expect("이전 commit이 모두 있어야 함");
    }
}

// --- CT-02 (AC-05, EC-12, EC-13) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_sixth_project_returns_409_quota() {
    let (app, token, owner) = owner_app(|_| {}).await;
    for n in 0..5 {
        insert_owned_project(&app, owner, &fake_project_id(n)).await;
    }
    let resp = upload_files(&app, &token, &base_files(), &idem_key(6)).await;
    assert_api_error(&resp, StatusCode::CONFLICT, "QUOTA");
    assert_same_shape(
        &resp.json(),
        include_str!("../../contract/http/error_quota.json"),
    );
    assert_eq!(owner_count(&app, owner).await, 5);
    assert_no_leftovers(&app);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_body_over_project_max_returns_409_quota_with_or_without_content_length() {
    let (app, token, owner) = owner_app(|c| c.project_max_bytes = 64 * 1024).await;
    let body = vec![7u8; 128 * 1024];

    let with_len = send(
        &app.router,
        upload_req(&token, body.clone(), HEAD_HEX, &idem_key(1)),
    )
    .await;
    assert_api_error(&with_len, StatusCode::CONFLICT, "QUOTA");

    // Content-Length 없이 보내면 읽는 중 합계로 거부한다.
    let no_len = send(
        &app.router,
        bearer(Method::POST, "/api/projects", &token)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("x-spec-head", HEAD_HEX)
            .header("idempotency-key", idem_key(2))
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    assert_api_error(&no_len, StatusCode::CONFLICT, "QUOTA");
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_doc_over_4mib_returns_413_too_large_with_path() {
    let (app, token, owner) = owner_app(|_| {}).await;
    let big = vec![b'a'; DOC_MAX as usize + 1];
    let files = with(base_files(), file("docs/결제/큰 문서.md", &big));
    let resp = upload_files(&app, &token, &files, &idem_key(1)).await;
    assert_api_error(&resp, StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE");
    assert!(
        message(&resp).contains("docs/결제/큰 문서.md"),
        "{}",
        resp.text()
    );
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_pack_missing_parent_commit_returns_400_invalid_project() {
    let (app, token, owner) = owner_app(|_| {}).await;
    let repo = TestRepo::new();
    let commits = project_history(&repo);
    let resp = upload(
        &app,
        &token,
        repo.pack_commit_only(commits[2]),
        commits[2],
        &idem_key(1),
    )
    .await;
    assert_api_error(&resp, StatusCode::BAD_REQUEST, "INVALID_PROJECT");
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);
}

async fn assert_tree_rejected(files: Files, needle: Option<&str>) {
    let (app, token, owner) = owner_app(|_| {}).await;
    let resp = upload_files(&app, &token, &files, &idem_key(1)).await;
    assert_api_error(&resp, StatusCode::BAD_REQUEST, "INVALID_PROJECT");
    if let Some(n) = needle {
        assert!(
            message(&resp).contains(n),
            "message에 {n} 없음: {}",
            resp.text()
        );
    }
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_dotdot_tree_entry_returns_400_with_path() {
    assert_tree_rejected(with(base_files(), file("docs/../x.md", "x")), Some("..")).await;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_symlink_entry_returns_400_with_path() {
    assert_tree_rejected(
        with(
            base_files(),
            link("docs/결제/링크.md", "../../../etc/passwd"),
        ),
        Some("docs/결제/링크.md"),
    )
    .await;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_dot_git_tree_entry_returns_400_with_path() {
    assert_tree_rejected(with(base_files(), file(".git/config", "x")), Some(".git")).await;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_missing_config_returns_400_invalid_project() {
    assert_tree_rejected(without(base_files(), ".spec/config.json"), None).await;
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_delta_bomb_returns_409_quota() {
    let (app, token, owner) = owner_app(|c| c.object_max_bytes = 1024 * 1024).await;
    // pack은 4 KiB 미만이지만 delta 결과는 4 MiB
    let resp = send(
        &app.router,
        upload_req(&token, bomb_pack(&[64]), HEAD_HEX, &idem_key(1)),
    )
    .await;
    assert_api_error(&resp, StatusCode::CONFLICT, "QUOTA");
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_concurrent_uploads_never_exceed_five_projects() {
    let (app, token, owner) = owner_app(|_| {}).await;
    for n in 0..4 {
        insert_owned_project(&app, owner, &fake_project_id(n)).await;
    }
    let repo = TestRepo::new();
    let head = repo.commit(&base_files(), &[]);
    let pack = repo.pack(head);
    let (k1, k2) = (idem_key(1), idem_key(2));
    let (a, b) = tokio::join!(
        upload(&app, &token, pack.clone(), head, &k1),
        upload(&app, &token, pack, head, &k2),
    );
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort();
    assert!(
        statuses == [201, 409] || statuses == [201, 503],
        "1개만 성공해야 함: {statuses:?} / {} / {}",
        a.text(),
        b.text()
    );
    assert_eq!(owner_count(&app, owner).await, 5);
}

fn raw_upload(
    token: &str,
    content_type: Option<&str>,
    head: Option<&str>,
    key: Option<&str>,
    body: Vec<u8>,
) -> Request<Body> {
    let mut b = bearer(Method::POST, "/api/projects", token);
    if let Some(ct) = content_type {
        b = b.header(header::CONTENT_TYPE, ct);
    }
    if let Some(h) = head {
        b = b.header("x-spec-head", h);
    }
    if let Some(k) = key {
        b = b.header("idempotency-key", k);
    }
    b.body(Body::from(body)).unwrap()
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_upload_with_bad_headers_returns_400_bad_request() {
    let (app, token, owner) = owner_app(|_| {}).await;
    let repo = TestRepo::new();
    let head = repo.commit(&base_files(), &[]);
    let pack = repo.pack(head);
    let head_owned = head.to_string();
    let h = head_owned.as_str();
    let key_owned = idem_key(1);
    let k = key_owned.as_str();
    let octet = Some("application/octet-stream");
    let long_owned = "k".repeat(65);
    let long_key = long_owned.as_str();
    let cases: Vec<(&str, Option<&str>, Option<&str>, Option<&str>)> = vec![
        (
            "Content-Type JSON",
            Some("application/json"),
            Some(h),
            Some(k),
        ),
        ("Content-Type 없음", None, Some(h), Some(k)),
        ("X-Spec-Head 없음", octet, None, Some(k)),
        ("X-Spec-Head 39자", octet, Some(&h[..39]), Some(k)),
        (
            "X-Spec-Head hex 아님",
            octet,
            Some("g123456789abcdef0123456789abcdef01234567"),
            Some(k),
        ),
        ("Idempotency-Key 없음", octet, Some(h), None),
        (
            "Idempotency-Key 21자",
            octet,
            Some(h),
            Some("idem-key-000000000001"),
        ),
        ("Idempotency-Key 65자", octet, Some(h), Some(long_key)),
        (
            "Idempotency-Key base64url 아님",
            octet,
            Some(h),
            Some("idem+key/000000000000001"),
        ),
    ];
    for (name, ct, head, key) in cases {
        let resp = send(&app.router, raw_upload(&token, ct, head, key, pack.clone())).await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "{name}: {}",
            resp.text()
        );
        assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    }
    assert_eq!(owner_count(&app, owner).await, 0);
}

// --- CT-04 (AC-04, AC-14) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_files_for_folder_editor_return_only_that_folder_and_filtered_config() {
    let (app, owner_token, _) = owner_app(|_| {}).await;
    let (id, head) = upload_ok(&app, &owner_token, &idem_key(1)).await;
    let pay = login(&app, "pay").await;
    grant(
        &app,
        &id,
        user_id(&app, "pay@example.com").await,
        "folder",
        "결제",
        "editor",
    )
    .await;

    let resp = get_as(&app, &format!("/api/projects/{id}/files"), &pay).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    let keys: BTreeSet<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["head", "config", "files"]));
    assert_eq!(body["head"], head.to_string());

    let config = &body["config"];
    assert_eq!(config["folderPrefixes"], json!({ "결제": "PAY" }));
    assert_eq!(config["lastNumbers"], json!({ "SP": 3, "PAY": 2 }));
    assert_eq!(config["remoteUrl"], Value::Null);
    assert_eq!(config["name"], PROJECT_NAME);
    assert_eq!(config["prefix"], "SP");
    assert_eq!(config["docsRoot"], "docs");

    let files = body["files"].as_array().expect("files 배열");
    let mut paths = BTreeSet::new();
    for f in files {
        let fkeys: BTreeSet<&str> = f.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(fkeys, BTreeSet::from(["path", "contentBase64"]), "{f}");
        paths.insert(f["path"].as_str().unwrap().to_string());
    }
    let required = [
        "docs/결제/환불.md",
        "docs/결제/.gitkeep",
        ".gitignore",
        ".gitattributes",
    ];
    for p in required {
        assert!(paths.contains(p), "{p} 없음: {paths:?}");
    }
    // docs root의 .gitkeep은 있어도 되고 없어도 된다(앱이 항상 만든다).
    let allowed: BTreeSet<&str> = required.into_iter().chain(["docs/.gitkeep"]).collect();
    for p in &paths {
        assert!(allowed.contains(p.as_str()), "권한 밖 파일: {p}");
    }
    let refund = files
        .iter()
        .find(|f| f["path"] == "docs/결제/환불.md")
        .unwrap();
    let decoded = STANDARD
        .decode(refund["contentBase64"].as_str().unwrap())
        .expect("표준 base64");
    assert_eq!(decoded, REFUND_DOC.as_bytes());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_access_and_list_show_partial_member_only_own_grants() {
    let (app, owner_token, _) = owner_app(|_| {}).await;
    let (id, _) = upload_ok(&app, &owner_token, &idem_key(1)).await;
    let pay = login(&app, "pay").await;
    grant(
        &app,
        &id,
        user_id(&app, "pay@example.com").await,
        "folder",
        "결제",
        "editor",
    )
    .await;
    let _other = login(&app, "other").await;
    grant(
        &app,
        &id,
        user_id(&app, "other@example.com").await,
        "folder",
        "수업",
        "viewer",
    )
    .await;

    let access = get_as(&app, &format!("/api/projects/{id}/access"), &pay).await;
    assert_eq!(access.status, StatusCode::OK, "{}", access.text());
    assert_same_shape(
        &access.json(),
        include_str!("../../contract/http/access.json"),
    );
    assert_eq!(
        access.json(),
        json!({ "role": null, "grants": [{ "type": "folder", "path": "결제", "relation": "editor" }] })
    );

    let list = get_as(&app, "/api/projects", &pay).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text());
    let contract = include_str!("../../contract/http/projects_list.json");
    let items = list.json();
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_same_shape(&items[0], &contract_item(contract, 1));
    assert_eq!(
        items[0],
        json!({ "id": id, "name": PROJECT_NAME, "role": null, "access": "partial" })
    );

    let owner_list = get_as(&app, "/api/projects", &owner_token).await;
    assert_eq!(owner_list.status, StatusCode::OK, "{}", owner_list.text());
    let owner_items = owner_list.json();
    assert_same_shape(&owner_items[0], &contract_item(contract, 0));
    assert_eq!(
        owner_items,
        json!([{ "id": id, "name": PROJECT_NAME, "role": "owner", "access": "full" }])
    );
}

// --- CT-05 (EC-02, EC-03) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_pack_for_project_relation_returns_full_history_and_head() {
    let (app, token, _) = owner_app(|_| {}).await;
    let repo = TestRepo::new();
    let commits = project_history(&repo);
    let head = *commits.last().unwrap();
    let created = upload(&app, &token, repo.pack(head), head, &idem_key(1)).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let id = created.json()["id"].as_str().unwrap().to_string();

    let viewer = login(&app, "viewer").await;
    grant(
        &app,
        &id,
        user_id(&app, "viewer@example.com").await,
        "project",
        "",
        "viewer",
    )
    .await;

    for t in [&token, &viewer] {
        let resp = get_as(&app, &format!("/api/projects/{id}/pack"), t).await;
        assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
        assert_eq!(
            resp.header("content-type").as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(resp.header("x-spec-head"), Some(head.to_string()));
        let (_dir, got) = unpack(&resp.body);
        for c in &commits {
            got.find_commit(*c).expect("pack에 이력 전체");
        }
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_pack_for_partial_member_returns_403() {
    let (app, token, _) = owner_app(|_| {}).await;
    let (id, _) = upload_ok(&app, &token, &idem_key(1)).await;
    let pay = login(&app, "pay").await;
    grant(
        &app,
        &id,
        user_id(&app, "pay@example.com").await,
        "folder",
        "결제",
        "editor",
    )
    .await;
    let resp = get_as(&app, &format!("/api/projects/{id}/pack"), &pay).await;
    assert_api_error(&resp, StatusCode::FORBIDDEN, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_non_member_unknown_other_or_malformed_id_returns_404() {
    let (app, token, _) = owner_app(|_| {}).await;
    let (id, _) = upload_ok(&app, &token, &idem_key(1)).await;
    let owner2 = login(&app, "owner2").await;
    let (other_id, _) = upload_ok(&app, &owner2, &idem_key(2)).await;
    let stranger = login(&app, "stranger").await;

    let mut cases: Vec<(&str, String)> = vec![
        (stranger.as_str(), id.clone()),
        (token.as_str(), other_id),
        (token.as_str(), fake_project_id(99)),
    ];
    for bad in [
        "abc",
        &"x".repeat(23),
        "abc.defghijklmnopqrstu",
        "abc~defghijklmnopqrstu",
    ] {
        cases.push((token.as_str(), bad.to_string()));
    }
    for (t, pid) in cases {
        for ep in ["pack", "files", "access"] {
            let resp = get_as(&app, &format!("/api/projects/{pid}/{ep}"), t).await;
            assert_api_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
        }
    }
}

// --- CT-07 ---

fn all_endpoints() -> Vec<(Method, String)> {
    let id = fake_project_id(1);
    vec![
        (Method::GET, "/api/projects".into()),
        (Method::POST, "/api/projects/check".into()),
        (Method::POST, "/api/projects".into()),
        (Method::GET, format!("/api/projects/{id}/access")),
        (Method::GET, format!("/api/projects/{id}/pack")),
        (Method::GET, format!("/api/projects/{id}/files")),
        (Method::GET, format!("/api/projects/{id}/members")),
        (Method::POST, format!("/api/projects/{id}/members")),
        (
            Method::DELETE,
            format!("/api/projects/{id}/members/{MEMBER_ID_SAMPLE}"),
        ),
    ]
}

#[tokio::test]
async fn ct07_project_endpoints_without_session_return_401() {
    let app = app_without_db(|_| {});
    for (method, uri) in all_endpoints() {
        let resp = send(
            &app.router,
            req(method.clone(), &uri).body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(
            resp.status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri}: {}",
            resp.text()
        );
        assert_api_error(&resp, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
    }
}

#[tokio::test]
async fn ct07_cookie_mutations_from_other_origin_return_403() {
    let app = app_without_db(|_| {});
    for (method, uri) in all_endpoints() {
        if method == Method::GET {
            continue;
        }
        let resp = send(
            &app.router,
            req(method.clone(), &uri)
                .header(
                    header::COOKIE,
                    sid_cookie("c2Vzc2lvbi10b2tlbi1ub3QtaW4tZGI"),
                )
                .header(header::ORIGIN, "https://evil.example.net")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(
            resp.status,
            StatusCode::FORBIDDEN,
            "{method} {uri}: {}",
            resp.text()
        );
        assert_api_error(&resp, StatusCode::FORBIDDEN, "FORBIDDEN");
    }
}

fn json_post(uri: &str, token: &str, content_type: &str, body: impl Into<Body>) -> Request<Body> {
    bearer(Method::POST, uri, token)
        .header(header::CONTENT_TYPE, content_type)
        .header("idempotency-key", idem_key(50))
        .body(body.into())
        .unwrap()
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct07_json_request_errors_use_code_message_body() {
    let (app, token, _) = owner_app(|_| {}).await;
    let (id, _) = upload_ok(&app, &token, &idem_key(1)).await;
    let members_uri = format!("/api/projects/{id}/members");
    let cases: Vec<(&str, Request<Body>)> = vec![
        (
            "check 깨진 JSON",
            json_post("/api/projects/check", &token, "application/json", "{bad"),
        ),
        (
            "check sizeBytes 문자열",
            json_post(
                "/api/projects/check",
                &token,
                "application/json",
                r#"{"sizeBytes":"x"}"#,
            ),
        ),
        (
            "check Content-Type text",
            json_post(
                "/api/projects/check",
                &token,
                "text/plain",
                r#"{"sizeBytes":1}"#,
            ),
        ),
        (
            "members 깨진 JSON",
            json_post(&members_uri, &token, "application/json", "{bad"),
        ),
        (
            "members 필드 없음",
            json_post(&members_uri, &token, "application/json", "{}"),
        ),
        (
            "members Content-Type text",
            json_post(
                &members_uri,
                &token,
                "text/plain",
                r#"{"email":"a@example.com","role":"viewer","target":{"type":"project","path":""}}"#,
            ),
        ),
    ];
    for (name, request) in cases {
        let resp = send(&app.router, request).await;
        assert_eq!(
            resp.status,
            StatusCode::BAD_REQUEST,
            "{name}: {}",
            resp.text()
        );
        assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    }

    // 본문 상한을 넘는 JSON도 {code,message}로 거부한다.
    let huge = format!(
        r#"{{"sizeBytes":1,"pad":"{}"}}"#,
        "a".repeat(3 * 1024 * 1024)
    );
    let resp = send(
        &app.router,
        json_post("/api/projects/check", &token, "application/json", huge),
    )
    .await;
    assert_eq!(
        resp.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        resp.text()
    );
    let ct = resp.header("content-type").unwrap_or_default();
    assert!(ct.starts_with("application/json"), "{ct}: {}", resp.text());
    assert!(
        resp.json()["code"].is_string() && resp.json()["message"].is_string(),
        "{}",
        resp.text()
    );
}

// --- CT-14 (서버 자동 부분) ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_check_returns_204_then_409_for_size_and_count() {
    let (app, token, owner) = owner_app(|c| c.project_max_bytes = 1_000_000).await;
    let ok = check(&app, &token, 1_000, &idem_key(1)).await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT, "{}", ok.text());
    assert!(ok.body.is_empty());

    let at_limit = check(&app, &token, 1_000_000, &idem_key(1)).await;
    assert_eq!(
        at_limit.status,
        StatusCode::NO_CONTENT,
        "{}",
        at_limit.text()
    );

    let big = check(&app, &token, 1_000_001, &idem_key(1)).await;
    assert_api_error(&big, StatusCode::CONFLICT, "QUOTA");
    assert_same_shape(
        &big.json(),
        include_str!("../../contract/http/error_quota.json"),
    );

    for n in 0..5 {
        insert_owned_project(&app, owner, &fake_project_id(n)).await;
    }
    let full = check(&app, &token, 1_000, &idem_key(2)).await;
    assert_api_error(&full, StatusCode::CONFLICT, "QUOTA");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_check_with_bad_idempotency_key_returns_400() {
    let (app, token, _) = owner_app(|_| {}).await;
    for key in ["short", "idem+key/000000000000001"] {
        let resp = check(&app, &token, 1_000, key).await;
        assert_api_error(&resp, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_check_with_same_key_returns_200_existing_project() {
    let (app, token, _) = owner_app(|_| {}).await;
    let key = idem_key(1);
    let (id, head) = upload_ok(&app, &token, &key).await;

    let resp = check(&app, &token, 1_000, &key).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert_same_shape(
        &resp.json(),
        include_str!("../../contract/http/project_check_existing.json"),
    );
    assert_eq!(
        resp.json(),
        json!({ "id": id, "name": PROJECT_NAME, "role": "owner", "access": "full", "head": head.to_string() })
    );

    // 같은 키라도 다른 사용자면 기존 프로젝트가 아니다.
    let other = login(&app, "other").await;
    let resp = check(&app, &other, 1_000, &key).await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT, "{}", resp.text());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_upload_retry_with_same_key_returns_201_same_id_without_reading_body() {
    let (app, token, owner) = owner_app(|_| {}).await;
    let key = idem_key(1);
    let (id, _) = upload_ok(&app, &token, &key).await;

    let retry = send(
        &app.router,
        upload_req(&token, b"not a pack".to_vec(), HEAD_HEX, &key),
    )
    .await;
    assert_eq!(retry.status, StatusCode::CREATED, "{}", retry.text());
    assert_same_shape(
        &retry.json(),
        include_str!("../../contract/http/project_created.json"),
    );
    assert_eq!(retry.json()["id"], id.as_str());
    assert_eq!(owner_count(&app, owner).await, 1);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_fifth_project_retry_after_lost_response_returns_same_id() {
    let (app, token, owner) = owner_app(|_| {}).await;
    for n in 0..4 {
        insert_owned_project(&app, owner, &fake_project_id(n)).await;
    }
    let key = idem_key(5);
    let (id, _) = upload_ok(&app, &token, &key).await;

    let checked = check(&app, &token, 1_000, &key).await;
    assert_eq!(
        checked.status,
        StatusCode::OK,
        "상한이어도 같은 키는 200: {}",
        checked.text()
    );
    assert_eq!(checked.json()["id"], id.as_str());

    let retry = send(
        &app.router,
        upload_req(&token, b"not a pack".to_vec(), HEAD_HEX, &key),
    )
    .await;
    assert_eq!(retry.status, StatusCode::CREATED, "{}", retry.text());
    assert_eq!(retry.json()["id"], id.as_str());
    assert_eq!(owner_count(&app, owner).await, 5);
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// HTTP/1.1 응답 1개를 읽는다. 반환: (상태 줄, 헤더 전체 소문자, 본문).
fn read_http_response(s: &mut TcpStream) -> (String, String, Vec<u8>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(end) = find(&buf, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map(|v| v.trim().parse::<usize>().unwrap());
            if let Some(len) = len
                && buf.len() >= end + 4 + len
            {
                let status = head.lines().next().unwrap_or_default().to_string();
                return (status, head, buf[end + 4..end + 4 + len].to_vec());
            }
        }
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => panic!(
                "응답 읽기 실패: {e} / 받은 것: {}",
                String::from_utf8_lossy(&buf)
            ),
        }
    }
    panic!(
        "응답이 끝나기 전에 연결이 닫힘: {}",
        String::from_utf8_lossy(&buf)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_raw_tcp_header_only_large_content_length_returns_409_json() {
    let (app, token, _) = owner_app(|_| {}).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });

    // 본문은 보내지 않는다. 서버는 본문을 기다리지 않고 헤더만 보고 409 JSON을 돌려줘야 한다.
    let request = format!(
        "POST /api/projects HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/octet-stream\r\nX-Spec-Head: {HEAD_HEX}\r\n\
         Idempotency-Key: {}\r\nContent-Length: 200000000\r\n\r\n",
        idem_key(1)
    );
    let (status, head, body) = tokio::task::spawn_blocking(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        read_http_response(&mut s)
    })
    .await
    .unwrap();
    server.abort();

    assert!(status.starts_with("http/1.1 409"), "{status}\n{head}");
    assert!(head.contains("content-type: application/json"), "{head}");
    let json: Value = serde_json::from_slice(&body).expect("JSON 본문");
    assert_eq!(json["code"], "QUOTA", "{json}");
    assert!(json["message"].is_string());
}

fn fake_bare_repo(path: &std::path::Path) {
    git2::Repository::init_bare(path).expect("bare init");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_startup_moves_orphan_repos_and_clears_tmp() {
    let (app, _, owner) = owner_app(|_| {}).await;
    let (a, b, orphan) = (fake_project_id(1), fake_project_id(2), fake_project_id(3));
    insert_owned_project(&app, owner, &a).await;
    insert_owned_project(&app, owner, &b).await;
    for id in [&a, &b, &orphan] {
        fake_bare_repo(&repo_dir(&app, id));
    }
    let tmp = app.data_dir.join("tmp");
    fake_bare_repo(&tmp.join("half-done.git"));
    std::fs::write(tmp.join("upload.pack"), b"partial").unwrap();

    sweep_data_dir(&app.pool, &app.data_dir)
        .await
        .expect("정리");

    assert!(
        repo_dir(&app, &a).exists() && repo_dir(&app, &b).exists(),
        "DB 행이 있는 저장소는 그대로"
    );
    assert!(
        !repo_dir(&app, &orphan).exists(),
        "고아 저장소는 projects/에서 빠져야 함"
    );
    let orphans_dir = app.data_dir.join("orphans");
    let moved = dir_entries(&orphans_dir);
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(moved[0].starts_with(&format!("{orphan}-")), "{moved:?}");
    assert!(
        orphans_dir.join(&moved[0]).join("HEAD").exists(),
        "지우지 않고 옮기기만 함"
    );
    assert!(dir_entries(&tmp).is_empty(), "tmp/를 비워야 함");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_startup_keeps_orphans_when_db_has_no_rows() {
    let app = project_app(|_| {}).await;
    let orphan = fake_project_id(1);
    fake_bare_repo(&repo_dir(&app, &orphan));

    sweep_data_dir(&app.pool, &app.data_dir)
        .await
        .expect("정리");

    assert!(repo_dir(&app, &orphan).exists(), "행 0개면 옮기지 않음");
    assert!(dir_entries(&app.data_dir.join("orphans")).is_empty());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_startup_keeps_orphans_when_more_orphans_than_rows() {
    let (app, _, owner) = owner_app(|_| {}).await;
    let kept = fake_project_id(1);
    insert_owned_project(&app, owner, &kept).await;
    let orphans = [fake_project_id(2), fake_project_id(3)];
    for id in [&kept, &orphans[0], &orphans[1]] {
        fake_bare_repo(&repo_dir(&app, id));
    }

    sweep_data_dir(&app.pool, &app.data_dir)
        .await
        .expect("정리");

    for id in [&kept, &orphans[0], &orphans[1]] {
        assert!(
            repo_dir(&app, id).exists(),
            "고아가 행보다 많으면 옮기지 않음: {id}"
        );
    }
    assert!(dir_entries(&app.data_dir.join("orphans")).is_empty());
}

// --- 트리 fan-out·객체 수 상한, pack 캐시 위치 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn upload_tree_fanout_bomb_returns_409_quota_and_normal_project_passes() {
    let (app, token, owner) = owner_app(|_| {}).await;
    let repo = TestRepo::new();
    let head = commit_with_docs_subtree(&repo, "bomb", fanout_tree(&repo, 20));
    let pack = repo.pack(head);
    assert!(
        pack.len() < 16 * 1024,
        "bomb pack은 작아야 함: {}",
        pack.len()
    );

    let resp = upload(&app, &token, pack, head, &idem_key(1)).await;
    assert_api_error(&resp, StatusCode::CONFLICT, "QUOTA");
    assert!(message(&resp).contains("100000"), "{}", resp.text());
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);

    upload_ok(&app, &token, &idem_key(2)).await;
    assert_eq!(owner_count(&app, owner).await, 1);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn upload_with_more_objects_than_pack_max_objects_returns_409_quota() {
    let (app, token, owner) = owner_app(|c| c.pack_max_objects = 3).await;
    let resp = upload_files(&app, &token, &base_files(), &idem_key(1)).await;
    assert_api_error(&resp, StatusCode::CONFLICT, "QUOTA");
    assert!(message(&resp).contains("3개"), "{}", resp.text());
    assert_eq!(owner_count(&app, owner).await, 0);
    assert_no_leftovers(&app);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn pack_download_cache_is_stored_under_repo_and_tmp_stays_empty() {
    let (app, token, _) = owner_app(|_| {}).await;
    let (id, head) = upload_ok(&app, &token, &idem_key(1)).await;
    let resp = get_as(&app, &format!("/api/projects/{id}/pack"), &token).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    assert_eq!(
        dir_entries(&repo_dir(&app, &id).join("cache")),
        vec![format!("{head}.pack")]
    );
    let tmp = dir_entries(&app.data_dir.join("tmp"));
    assert!(tmp.is_empty(), "tmp/에 남은 항목: {tmp:?}");
}
