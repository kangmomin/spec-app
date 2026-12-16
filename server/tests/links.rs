mod common;

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use common::live::*;
use common::*;
use serde_json::{Value, json};

const LINK_CREATE_REQUEST: &str = include_str!("../../contract/http/link_create_request.json");
const LINKS: &str = include_str!("../../contract/http/links.json");
const LINK_CREATED: &str = include_str!("../../contract/http/link_created.json");
const SHARE_LINK: &str = include_str!("../../contract/http/share_link.json");
const SHARE_LINK_DOC: &str = include_str!("../../contract/http/share_link_doc.json");

fn link_body(ty: &str, path: &str, expires: &str) -> Value {
    json!({ "target": { "type": ty, "path": path }, "expires": expires })
}

async fn create(p: &LiveProj, token: &str, body: &Value) -> Resp {
    post_as(&p.app, &p.uri("links"), token, body).await
}

async fn list(p: &LiveProj, token: &str) -> Resp {
    get_as(&p.app, &p.uri("links"), token).await
}

async fn revoke(p: &LiveProj, token: &str, link_id: &str) -> Resp {
    send(
        &p.app.router,
        bearer(Method::DELETE, &p.uri(&format!("links/{link_id}")), token)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

fn token_of(url: &str) -> String {
    url.rsplit('/').next().expect("토큰").to_string()
}

async fn make_link(p: &LiveProj, ty: &str, path: &str, expires: &str) -> (String, String) {
    let resp = create(p, &p.owner, &link_body(ty, path, expires)).await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let body = resp.json();
    let id = body["link"]["id"].as_str().expect("id").to_string();
    (id, token_of(body["url"].as_str().expect("url")))
}

async fn open(p: &LiveProj, token: &str) -> Resp {
    send(&p.app.router, get(&format!("/api/s/{token}"))).await
}

async fn open_doc(p: &LiveProj, token: &str, doc_id: &str) -> Resp {
    send(&p.app.router, get(&format!("/api/s/{token}/docs/{doc_id}"))).await
}

fn get_from(uri: &str, addr: &str) -> Request<Body> {
    let addr: SocketAddr = addr.parse().unwrap();
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .extension(ConnectInfo(addr))
        .body(Body::empty())
        .unwrap()
}

static TOKEN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

async fn insert_link(p: &LiveProj, ty: &str, path: &str) -> String {
    let n = TOKEN_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let token = format!("direct{n:037}");
    assert_eq!(token.len(), 43);
    sqlx::query(
        "INSERT INTO links (project_id, token_hash, object_type, object_path) VALUES ($1, $2, $3, $4)",
    )
    .bind(&p.id)
    .bind(sha256(&token))
    .bind(ty)
    .bind(path)
    .execute(&p.app.pool)
    .await
    .expect("links 행");
    token
}

async fn link_rows(p: &LiveProj) -> i64 {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM links WHERE project_id = $1")
        .bind(&p.id)
        .fetch_one(&p.app.pool)
        .await
        .expect("links");
    n
}

fn is_utc_time(v: &Value) -> bool {
    let Some(s) = v.as_str() else { return false };
    let b = s.as_bytes();
    b.len() == 20
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
}

fn is_link_token(t: &str) -> bool {
    t.len() == 43
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn targets(list: &Value) -> Vec<(String, String)> {
    list.as_array()
        .unwrap_or_else(|| panic!("배열 아님: {list}"))
        .iter()
        .map(|l| {
            (
                l["target"]["type"].as_str().unwrap_or_default().to_string(),
                l["target"]["path"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn doc_paths(share: &Value) -> Vec<(String, String)> {
    share["docs"]
        .as_array()
        .unwrap_or_else(|| panic!("docs 배열 아님: {share}"))
        .iter()
        .map(|d| {
            (
                d["docId"].as_str().unwrap_or_default().to_string(),
                d["path"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_owner_creates_lists_and_revokes_links() {
    let p = live_setup(|_| {}).await;

    let request: Value = serde_json::from_str(LINK_CREATE_REQUEST).expect("요청 사례");
    let made = create(&p, &p.owner, &request).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let made = made.json();
    assert_same_shape(&made, LINK_CREATED);
    let url = made["url"].as_str().expect("url");
    assert!(url.starts_with(&format!("{PUBLIC_URL}/s/")), "{url}");
    let folder_token = token_of(url);
    assert!(is_link_token(&folder_token), "{folder_token}");
    assert_eq!(
        made["link"]["target"],
        json!({ "type": "folder", "path": "결제" })
    );
    assert!(is_utc_time(&made["link"]["createdAt"]), "{made}");
    assert!(is_utc_time(&made["link"]["expiresAt"]), "{made}");
    assert_eq!(made["link"]["expired"], false);
    let folder_id = made["link"]["id"].as_str().unwrap().to_string();

    let (doc_id, _) = make_link(&p, "doc", "결제/환불.md", "never").await;
    let (month_id, _) = make_link(&p, "folder", "수업", "30d").await;

    let (hashed,): (i64,) = sqlx::query_as("SELECT count(*) FROM links WHERE token_hash = $1")
        .bind(sha256(&folder_token))
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
    assert_eq!(hashed, 1);
    let (raw,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM links WHERE token_hash = convert_to($1, 'UTF8') \
         OR object_path = $1",
    )
    .bind(&folder_token)
    .fetch_one(&p.app.pool)
    .await
    .unwrap();
    assert_eq!(raw, 0, "토큰 원문이 DB에 있음");
    for (id, days) in [(&folder_id, 7), (&month_id, 30)] {
        let (ok,): (bool,) = sqlx::query_as(
            "SELECT expires_at - created_at = make_interval(days => $2) FROM links WHERE id = $1",
        )
        .bind(id.parse::<i64>().unwrap())
        .bind(days)
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
        assert!(ok, "{days}일 만료");
    }

    let listed = list(&p, &p.owner).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text());
    let listed = listed.json();
    assert_eq!(
        targets(&listed),
        vec![
            pair("folder", "결제"),
            pair("doc", "결제/환불.md"),
            pair("folder", "수업")
        ],
        "만든 순"
    );
    assert!(listed[1]["expiresAt"].is_null());
    assert!(
        !listed.to_string().contains(&folder_token),
        "목록에 토큰 없음"
    );
    let first_two = Value::Array(listed.as_array().unwrap()[..2].to_vec());
    assert_same_shape(&first_two, LINKS);

    sqlx::query("UPDATE links SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(month_id.parse::<i64>().unwrap())
        .execute(&p.app.pool)
        .await
        .unwrap();
    let listed = list(&p, &p.owner).await.json();
    assert_eq!(listed[2]["expired"], true, "{listed}");
    assert_eq!(listed[0]["expired"], false, "{listed}");

    assert_eq!(open(&p, &folder_token).await.status, StatusCode::OK);
    let revoked = revoke(&p, &p.owner, &folder_id).await;
    assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.text());
    let revoked = revoked.json();
    assert_eq!(
        targets(&revoked),
        vec![pair("doc", "결제/환불.md"), pair("folder", "수업")]
    );
    assert_eq!(revoked[0]["id"], doc_id.as_str());
    assert_api_error(
        &open(&p, &folder_token).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_decision_order_401_404_403_400_404_409() {
    let p = live_setup(|c| c.link_max_per_project = 2).await;
    let admin = p.member("adm", "관리", &[("project", "", "admin")]).await;
    let editor = p.member("ed", "편집", &[("project", "", "editor")]).await;
    let stranger = login_as(&p.app, "out", "남").await;
    let bad_body = json!({ "target": { "type": "project", "path": "" }, "expires": "7d" });

    let anon = send(&p.app.router, get(&p.uri("links"))).await;
    assert_api_error(&anon, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
    let anon = send(&p.app.router, post_json(&p.uri("links"), &bad_body)).await;
    assert_api_error(&anon, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
    let anon = send(
        &p.app.router,
        req(Method::DELETE, &p.uri("links/1"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_api_error(&anon, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");

    assert_api_error(
        &list(&p, &stranger).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &create(&p, &stranger, &bad_body).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &revoke(&p, &stranger, "1").await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    let unknown = get_as(
        &p.app,
        &format!("/api/projects/{}/links", fake_project_id(9)),
        &p.owner,
    )
    .await;
    assert_api_error(&unknown, StatusCode::NOT_FOUND, "NOT_FOUND");

    for token in [&admin, &editor] {
        assert_api_error(&list(&p, token).await, StatusCode::FORBIDDEN, "FORBIDDEN");
        assert_api_error(
            &create(&p, token, &bad_body).await,
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
        );
        assert_api_error(
            &revoke(&p, token, "abc").await,
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
        );
    }

    let bad_bodies = [
        bad_body.clone(),
        link_body("project", "결제", "7d"),
        link_body("folder", "", "7d"),
        link_body("folder", "../결제", "7d"),
        link_body("folder", "/결제", "7d"),
        link_body("doc", "결제/환불.md", "1d"),
        link_body("doc", "결제/환불.md", ""),
        link_body("file", "결제/환불.md", "7d"),
        json!({ "target": { "type": "doc", "path": "결제/환불.md" } }),
        json!({ "expires": "7d" }),
    ];
    for b in &bad_bodies {
        assert_api_error(
            &create(&p, &p.owner, b).await,
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
        );
    }

    for (ty, path) in [
        ("folder", "없는 폴더"),
        ("doc", "결제/없음.md"),
        ("folder", "결제/환불.md"),
        ("doc", "결제"),
    ] {
        assert_api_error(
            &create(&p, &p.owner, &link_body(ty, path, "7d")).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
    }

    make_link(&p, "folder", "결제", "7d").await;
    make_link(&p, "doc", "결제/환불.md", "never").await;
    assert_api_error(
        &create(&p, &p.owner, &link_body("folder", "수업", "7d")).await,
        StatusCode::CONFLICT,
        "QUOTA",
    );
    assert_api_error(
        &create(&p, &p.owner, &link_body("folder", "없는 폴더", "7d")).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_eq!(link_rows(&p).await, 2);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_expired_links_count_toward_quota_and_concurrent_posts_respect_it() {
    let p = live_setup(|c| c.link_max_per_project = 3).await;
    let (id, _) = make_link(&p, "folder", "결제", "7d").await;
    sqlx::query("UPDATE links SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(id.parse::<i64>().unwrap())
        .execute(&p.app.pool)
        .await
        .unwrap();

    let body = link_body("folder", "수업", "never");
    let results = futures_util::future::join_all((0..6).map(|_| create(&p, &p.owner, &body))).await;
    let created = results
        .iter()
        .filter(|r| r.status == StatusCode::CREATED)
        .count();
    let quota = results
        .iter()
        .filter(|r| r.status == StatusCode::CONFLICT && r.json()["code"] == "QUOTA")
        .count();
    assert_eq!((created, quota), (2, 4));
    assert_eq!(link_rows(&p).await, 3);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_bad_or_foreign_link_id_returns_404() {
    let p = live_setup(|_| {}).await;
    let (mine, _) = make_link(&p, "folder", "결제", "7d").await;
    let resp = upload_files(&p.app, &p.owner, &live_files(), &idem_key(2)).await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let other = LiveProj {
        app: p.app.restart(|_| {}),
        owner: p.owner.clone(),
        id: resp.json()["id"].as_str().unwrap().to_string(),
    };
    let (foreign, _) = make_link(&other, "folder", "결제", "7d").await;

    for link_id in ["abc", "99999999", "-1", "1.5", foreign.as_str()] {
        assert_api_error(
            &revoke(&p, &p.owner, link_id).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
    }
    assert_eq!(link_rows(&other).await, 1, "다른 프로젝트 링크는 그대로");
    assert_eq!(revoke(&p, &p.owner, &mine).await.status, StatusCode::OK);
    assert_api_error(
        &revoke(&p, &p.owner, &mine).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_cookie_post_and_delete_need_same_origin() {
    let p = live_setup(|_| {}).await;
    let sid = web_login(&p.app, "sub-owner", "owner@example.com").await;
    let cookie_req = |method: Method, uri: &str, origin: Option<&str>, body: Option<&Value>| {
        let mut b = req(method, uri).header(header::COOKIE, sid_cookie(&sid));
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        match body {
            Some(v) => b
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    };
    let body = link_body("folder", "결제", "7d");

    let denied = send(
        &p.app.router,
        cookie_req(Method::POST, &p.uri("links"), None, Some(&body)),
    )
    .await;
    assert_api_error(&denied, StatusCode::FORBIDDEN, "FORBIDDEN");
    assert_eq!(link_rows(&p).await, 0);

    let made = send(
        &p.app.router,
        cookie_req(Method::POST, &p.uri("links"), Some(PUBLIC_URL), Some(&body)),
    )
    .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let id = made.json()["link"]["id"].as_str().unwrap().to_string();

    let uri = p.uri(&format!("links/{id}"));
    let denied = send(&p.app.router, cookie_req(Method::DELETE, &uri, None, None)).await;
    assert_api_error(&denied, StatusCode::FORBIDDEN, "FORBIDDEN");
    let denied = send(
        &p.app.router,
        cookie_req(Method::DELETE, &uri, Some("https://evil.example.net"), None),
    )
    .await;
    assert_api_error(&denied, StatusCode::FORBIDDEN, "FORBIDDEN");
    assert_eq!(link_rows(&p).await, 1);
    let ok = send(
        &p.app.router,
        cookie_req(Method::DELETE, &uri, Some(PUBLIC_URL), None),
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    assert_eq!(link_rows(&p).await, 0);
}

const PART_REFUND: &str =
    "---\nid: PAY-2\ntitle: 부분 환불\nstatus: review\nversion: v1.2\n---\n\n부분 환불 규칙\n";
const OUTSIDE: &str = "---\nid: PAY-3\ntitle: 밖\nstatus: draft\n---\n\n밖 문서\n";
const DUP: &str = "---\nid: DUP-1\ntitle: 중복\nstatus: draft\n---\n\n중복\n";
const BAD_ID: &str = "---\nid: PAY 9\ntitle: 잘못된 번호\nstatus: draft\n---\n\n잘못\n";
const BROKEN: &str = "front matter 없음\n";

fn share_files() -> Files {
    let mut files = live_files();
    files.push(file("docs/결제/세부/부분 환불.md", PART_REFUND));
    files.push(file("docs/결제안내/.gitkeep", ""));
    files.push(file("docs/결제안내/밖.md", OUTSIDE));
    files.push(file("docs/결제/중복.md", DUP));
    files.push(file("docs/수업/중복.md", DUP));
    files.push(file("docs/결제/잘못된 번호.md", BAD_ID));
    files.push(file("docs/결제/깨진.md", BROKEN));
    files
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_folder_link_lists_docs_under_folder_only() {
    let p = live_setup_files(share_files(), |_| {}).await;
    let (_, token) = make_link(&p, "folder", "결제", "7d").await;

    let resp = open(&p, &token).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let share = resp.json();
    assert_same_shape(&share, SHARE_LINK);
    assert_eq!(share["projectName"], PROJECT_NAME);
    assert_eq!(share["target"], json!({ "type": "folder", "name": "결제" }));
    assert!(is_utc_time(&share["recordedAt"]), "{share}");
    assert_eq!(
        doc_paths(&share),
        vec![pair("PAY-2", "세부/부분 환불.md"), pair("PAY-1", "환불.md")],
        "하위 포함, 경로 사전순, 상대 경로, 겹친·잘못된 id·front matter 없음 제외"
    );
    assert_eq!(share["docs"][0]["title"], "부분 환불");

    let part = open_doc(&p, &token, "PAY-2").await;
    assert_eq!(part.status, StatusCode::OK, "{}", part.text());
    let part = part.json();
    assert_eq!(part["path"], "세부/부분 환불.md");
    assert_eq!(part["status"], "review");
    assert_eq!(part["version"], "v1.2");
    assert_eq!(part["recordedAt"], share["recordedAt"]);

    for outside in ["PAY-3", "CLS-1", "SP-1", "DUP-1", "PAY%209", "NONE-1"] {
        assert_api_error(
            &open_doc(&p, &token, outside).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
    }

    let (_, sub) = make_link(&p, "folder", "결제/세부", "never").await;
    let sub = open(&p, &sub).await;
    assert_eq!(sub.status, StatusCode::OK, "{}", sub.text());
    let sub_json = sub.json();
    assert_eq!(
        sub_json["target"],
        json!({ "type": "folder", "name": "세부" })
    );
    assert_eq!(doc_paths(&sub_json), vec![pair("PAY-2", "부분 환불.md")]);
    assert!(!sub.text().contains("결제/"), "{}", sub.text());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_doc_link_shows_one_doc_from_head_without_live_edits() {
    let p = live_setup_files(share_files(), |_| {}).await;
    let (_, token) = make_link(&p, "doc", "결제/환불.md", "never").await;

    let share = open(&p, &token).await;
    assert_eq!(share.status, StatusCode::OK, "{}", share.text());
    let share_json = share.json();
    assert_eq!(
        share_json["target"],
        json!({ "type": "doc", "name": "환불.md" })
    );
    assert_eq!(doc_paths(&share_json), vec![pair("PAY-1", "환불.md")]);
    assert_eq!(share_json["docs"][0]["title"], "환불");
    assert!(!share.text().contains('@'), "이메일 없음: {}", share.text());

    let doc = open_doc(&p, &token, REFUND_ID).await;
    assert_eq!(doc.status, StatusCode::OK, "{}", doc.text());
    let doc_json = doc.json();
    assert_same_shape(&doc_json, SHARE_LINK_DOC);
    assert_eq!(
        doc_json,
        json!({
            "docId": "PAY-1",
            "path": "환불.md",
            "title": "환불",
            "status": "draft",
            "version": null,
            "body": "\n환불 규칙\n",
            "recordedAt": share_json["recordedAt"],
        })
    );
    assert!(!doc.text().contains('@'), "이메일 없음");
    assert_api_error(
        &open_doc(&p, &token, "PAY-2").await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );

    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.edit_saved(REFUND_ID, "기록 전 문단").await;
    let before = open_doc(&p, &token, REFUND_ID).await.json();
    assert_eq!(before["body"], "\n환불 규칙\n");
    let recorded = p.records(&p.owner, "공유 확인").await;
    assert_eq!(recorded.status, StatusCode::CREATED, "{}", recorded.text());
    let after = open_doc(&p, &token, REFUND_ID).await.json();
    assert!(
        after["body"].as_str().unwrap().contains("기록 전 문단"),
        "{after}"
    );
    assert!(is_utc_time(&after["recordedAt"]), "{after}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_doc_over_size_limit_is_not_read() {
    let base = live_setup(|_| {}).await;
    let (_, token) = make_link(&base, "doc", "결제/환불.md", "never").await;
    assert_eq!(
        open_doc(&base, &token, REFUND_ID).await.status,
        StatusCode::OK
    );

    let small = base.restart(|c| c.doc_max_bytes = 8);
    assert_api_error(
        &open_doc(&small, &token, REFUND_ID).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_filtered_docs_cannot_be_linked_or_opened() {
    let p = live_setup_files(share_files(), |_| {}).await;
    for path in ["결제/중복.md", "결제/잘못된 번호.md", "결제/깨진.md"] {
        assert_api_error(
            &create(&p, &p.owner, &link_body("doc", path, "7d")).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
    }
    for (ty, path) in [
        ("doc", "결제/중복.md"),
        ("doc", "결제/잘못된 번호.md"),
        ("doc", "결제/깨진.md"),
        ("doc", "결제/없음.md"),
        ("folder", "없는 폴더"),
        ("folder", "결제/환불.md"),
        ("doc", "결제"),
    ] {
        let token = insert_link(&p, ty, path).await;
        assert_api_error(&open(&p, &token).await, StatusCode::NOT_FOUND, "NOT_FOUND");
        assert_api_error(
            &open_doc(&p, &token, REFUND_ID).await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_expired_revoked_malformed_unknown_tokens_get_same_404() {
    let p = live_setup(|_| {}).await;
    let (expired_id, expired) = make_link(&p, "folder", "결제", "7d").await;
    sqlx::query("UPDATE links SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(expired_id.parse::<i64>().unwrap())
        .execute(&p.app.pool)
        .await
        .unwrap();
    let (revoked_id, revoked) = make_link(&p, "folder", "결제", "never").await;
    assert_eq!(
        revoke(&p, &p.owner, &revoked_id).await.status,
        StatusCode::OK
    );
    let unknown = "A".repeat(43);
    let bad_tokens = [
        expired,
        revoked,
        unknown,
        "abc".to_string(),
        "A".repeat(44),
        "A".repeat(42),
        format!("{}.", "A".repeat(42)),
    ];

    let reference = open(&p, &bad_tokens[0]).await;
    assert_api_error(&reference, StatusCode::NOT_FOUND, "NOT_FOUND");
    for t in &bad_tokens {
        let list = open(&p, t).await;
        assert_eq!(list.status, StatusCode::NOT_FOUND, "{t}");
        assert_eq!(list.body, reference.body, "{t}");
        let doc = open_doc(&p, t, REFUND_ID).await;
        assert_eq!(doc.status, StatusCode::NOT_FOUND, "{t}");
        assert_eq!(doc.body, reference.body, "{t}");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_token_failures_are_limited_per_ip() {
    let p = live_setup(|c| c.link_fail_limit = 30).await;
    let (_, token) = make_link(&p, "folder", "결제", "7d").await;
    let bad = "B".repeat(43);

    for i in 0..29 {
        assert_eq!(open(&p, &bad).await.status, StatusCode::NOT_FOUND, "{i}");
    }
    for _ in 0..10 {
        assert_api_error(
            &open_doc(&p, &token, "NONE-1").await,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
        assert_eq!(open(&p, &token).await.status, StatusCode::OK);
    }
    assert_eq!(
        open(&p, "short").await.status,
        StatusCode::NOT_FOUND,
        "30번째"
    );

    let limited = open(&p, &bad).await;
    assert_api_error(&limited, StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED");
    assert_api_error(
        &open(&p, &token).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );
    assert_api_error(
        &open_doc(&p, &token, REFUND_ID).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );

    let elsewhere = send(
        &p.app.router,
        get_from(&format!("/api/s/{token}"), "198.51.100.20:5000"),
    )
    .await;
    assert_eq!(elsewhere.status, StatusCode::OK, "다른 IP는 따로 센다");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_public_read_works_without_cookie_and_sets_headers() {
    let p = live_setup(|_| {}).await;
    let (_, token) = make_link(&p, "doc", "결제/환불.md", "7d").await;
    for uri in [
        format!("/api/s/{token}"),
        format!("/api/s/{token}/docs/{REFUND_ID}"),
    ] {
        let resp = send(&p.app.router, get(&uri)).await;
        assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
        assert_eq!(resp.header("cache-control").as_deref(), Some("no-store"));
        assert_eq!(resp.header("x-robots-tag").as_deref(), Some("noindex"));
        assert_eq!(
            resp.header("referrer-policy").as_deref(),
            Some("no-referrer")
        );
        assert!(resp.set_cookies().is_empty());
    }
}

#[tokio::test]
async fn ct02_link_paths_have_noindex_and_no_referrer_without_db() {
    let app = app_without_db(|_| {});
    let api = send(&app.router, get("/api/s/abc")).await;
    assert_api_error(&api, StatusCode::NOT_FOUND, "NOT_FOUND");
    assert_eq!(api.header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(api.header("x-robots-tag").as_deref(), Some("noindex"));
    assert_eq!(
        api.header("referrer-policy").as_deref(),
        Some("no-referrer")
    );

    let page = send(&app.router, get(&format!("/s/{}", "A".repeat(43)))).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text().contains(INDEX_MARKER));
    assert_eq!(page.header("x-robots-tag").as_deref(), Some("noindex"));
    assert_eq!(
        page.header("referrer-policy").as_deref(),
        Some("no-referrer")
    );

    for path in ["/projects", "/api/me", "/sx/abc"] {
        let other = send(&app.router, get(path)).await;
        assert_eq!(
            other.header("referrer-policy").as_deref(),
            Some("no-referrer"),
            "{path}"
        );
        assert_eq!(other.header("x-robots-tag"), None, "{path}");
    }
}

#[test]
fn ct02_request_log_hides_link_tokens() {
    use spec_app_server::web::redact_path;
    let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCd";
    for (path, want) in [
        (format!("/s/{token}"), "/s/***".to_string()),
        (format!("/api/s/{token}"), "/api/s/***".to_string()),
        (
            format!("/api/s/{token}/docs/PAY-1"),
            "/api/s/***/docs/PAY-1".to_string(),
        ),
        (
            "/api/projects/x/links".into(),
            "/api/projects/x/links".into(),
        ),
        ("/s".into(), "/s".into()),
        ("/sx/abc".into(), "/sx/abc".into()),
        ("/api/sx/abc".into(), "/api/sx/abc".into()),
    ] {
        let got = redact_path(&path);
        assert_eq!(got, want, "{path}");
        assert!(!got.contains(token));
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_rename_and_move_keep_links_on_new_paths() {
    let p = live_setup(|_| {}).await;
    let (_, folder) = make_link(&p, "folder", "결제", "7d").await;
    let (_, doc) = make_link(&p, "doc", "결제/환불.md", "never").await;

    let renamed = p.tree_op(&p.owner, &op_rename("결제", "지불")).await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text());
    let share = open(&p, &folder).await.json();
    assert_eq!(share["target"]["name"], "지불", "{share}");
    assert_eq!(doc_paths(&share), vec![pair("PAY-1", "환불.md")]);
    assert_eq!(open_doc(&p, &doc, REFUND_ID).await.status, StatusCode::OK);
    assert_eq!(
        targets(&list(&p, &p.owner).await.json()),
        vec![pair("folder", "지불"), pair("doc", "지불/환불.md")]
    );

    let moved = p.tree_op(&p.owner, &op_move("지불/환불.md", "수업")).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text());
    assert_eq!(open_doc(&p, &doc, REFUND_ID).await.status, StatusCode::OK);
    assert_eq!(doc_paths(&open(&p, &folder).await.json()), vec![]);
    assert_eq!(
        targets(&list(&p, &p.owner).await.json()),
        vec![pair("folder", "지불"), pair("doc", "수업/환불.md")]
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_delete_then_recreate_same_path_keeps_old_link_dead() {
    let p = live_setup(|_| {}).await;
    let (_, doc) = make_link(&p, "doc", "수업/안내.md", "never").await;
    let (_, folder) = make_link(&p, "folder", "비공개", "never").await;
    let (_, kept) = make_link(&p, "folder", "결제", "never").await;

    let deleted = p.tree_op(&p.owner, &op_delete("수업/안내.md")).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text());
    let deleted = p.tree_op(&p.owner, &op_delete("비공개")).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text());
    assert_api_error(&open(&p, &doc).await, StatusCode::NOT_FOUND, "NOT_FOUND");
    assert_api_error(&open(&p, &folder).await, StatusCode::NOT_FOUND, "NOT_FOUND");
    assert_eq!(
        targets(&list(&p, &p.owner).await.json()),
        vec![pair("folder", "결제")]
    );

    let again = p.tree_op(&p.owner, &op_create_doc("수업", "안내")).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.text());
    assert_eq!(again.json()["path"], "수업/안내.md");
    assert_api_error(&open(&p, &doc).await, StatusCode::NOT_FOUND, "NOT_FOUND");

    let stale_doc = insert_link(&p, "doc", "수업/새 문서.md").await;
    let stale_folder = insert_link(&p, "folder", "새 폴더").await;
    let made = p.tree_op(&p.owner, &op_create_doc("수업", "새 문서")).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    let made = p
        .tree_op(&p.owner, &op_create_folder("", "새 폴더", "NEW"))
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text());
    assert_api_error(
        &open(&p, &stale_doc).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &open(&p, &stale_folder).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_eq!(open(&p, &kept).await.status, StatusCode::OK);
    assert_eq!(link_rows(&p).await, 1);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_move_removes_stale_links_at_target_path() {
    let p = live_setup(|_| {}).await;
    let stale = insert_link(&p, "doc", "수업/환불.md").await;
    let (_, doc) = make_link(&p, "doc", "결제/환불.md", "never").await;

    let moved = p.tree_op(&p.owner, &op_move("결제/환불.md", "수업")).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text());

    assert_api_error(&open(&p, &stale).await, StatusCode::NOT_FOUND, "NOT_FOUND");
    let share = open(&p, &doc).await.json();
    assert_eq!(doc_paths(&share), vec![pair("PAY-1", "환불.md")]);
    assert_eq!(
        targets(&list(&p, &p.owner).await.json()),
        vec![pair("doc", "수업/환불.md")]
    );
}

fn wildcard_files() -> Files {
    let mut config = live_config();
    let prefixes = config["folderPrefixes"].as_object_mut().unwrap();
    for (folder, prefix) in [("a_b", "AB"), ("axb", "AX"), ("50%", "PC"), ("50x", "PX")] {
        prefixes.insert(folder.into(), prefix.into());
    }
    let mut files = with(live_files(), config_file(&config));
    for (folder, prefix) in [("a_b", "AB"), ("axb", "AX"), ("50%", "PC"), ("50x", "PX")] {
        files.push(file(&format!("docs/{folder}/.gitkeep"), ""));
        files.push(file(
            &format!("docs/{folder}/문서.md"),
            format!("---\nid: {prefix}-1\ntitle: 문서\nstatus: draft\n---\n\n{folder} 본문\n"),
        ));
    }
    files
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_wildcard_characters_in_paths_are_literal() {
    let p = live_setup_files(wildcard_files(), |_| {}).await;
    make_link(&p, "folder", "a_b", "never").await;
    make_link(&p, "folder", "axb", "never").await;
    let (_, axb_doc) = make_link(&p, "doc", "axb/문서.md", "never").await;
    make_link(&p, "doc", "50%/문서.md", "never").await;
    let (_, px) = make_link(&p, "doc", "50x/문서.md", "never").await;

    let renamed = p.tree_op(&p.owner, &op_rename("a_b", "a_c")).await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text());
    let moved = p.tree_op(&p.owner, &op_move("50%/문서.md", "수업")).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text());
    let deleted = p.tree_op(&p.owner, &op_delete("50%")).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text());

    assert_eq!(
        targets(&list(&p, &p.owner).await.json()),
        vec![
            pair("folder", "a_c"),
            pair("folder", "axb"),
            pair("doc", "axb/문서.md"),
            pair("doc", "수업/문서.md"),
            pair("doc", "50x/문서.md"),
        ]
    );
    assert_eq!(open(&p, &px).await.status, StatusCode::OK);
    let axb = open(&p, &axb_doc).await;
    assert_eq!(axb.status, StatusCode::OK, "{}", axb.text());
    assert_eq!(doc_paths(&axb.json()), vec![pair("AX-1", "문서.md")]);
}
