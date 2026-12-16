mod common;

use axum::body::Body;
use axum::http::{Method, StatusCode};
use common::live::*;
use common::*;
use serde_json::{Value, json};

const KEY_CREATE_REQUEST: &str = include_str!("../../contract/http/key_create_request.json");
const KEY_CREATED: &str = include_str!("../../contract/http/key_created.json");
const KEYS: &str = include_str!("../../contract/http/keys.json");

fn key_body(name: &str, scope: &str, expires: &str) -> Value {
    json!({ "name": name, "scope": scope, "expires": expires })
}

async fn create(p: &LiveProj, token: &str, body: &Value) -> Resp {
    post_as(&p.app, &p.uri("keys"), token, body).await
}

async fn list(p: &LiveProj, token: &str) -> Resp {
    get_as(&p.app, &p.uri("keys"), token).await
}

async fn revoke(p: &LiveProj, token: &str, key_id: &str) -> Resp {
    send(
        &p.app.router,
        bearer(Method::DELETE, &p.uri(&format!("keys/{key_id}")), token)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

fn is_secret(s: &str) -> bool {
    s.strip_prefix("spk_").is_some_and(|t| {
        t.len() == 43
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

fn is_utc_time(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 20 && s.ends_with('Z') && s.as_bytes()[10] == b'T' && s.as_bytes()[4] == b'-'
    })
}

fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap_or_else(|| panic!("배열 아님: {list}"))
        .iter()
        .map(|k| k["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_owner_creates_lists_and_revokes_keys() {
    let p = live_setup(|_| {}).await;

    let read = create(&p, &p.owner, &key_body("검토용", "read", "never")).await;
    assert_eq!(read.status, StatusCode::CREATED, "{}", read.text());
    let read = read.json();
    assert_eq!(read["key"]["scope"], "read");
    assert_eq!(read["key"]["expiresAt"], Value::Null);
    let read_id = read["key"]["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE access_keys SET last_used_at = now() WHERE id = $1")
        .bind(read_id.parse::<i64>().unwrap())
        .execute(&p.app.pool)
        .await
        .unwrap();

    let request: Value = serde_json::from_str(KEY_CREATE_REQUEST).expect("요청 사례");
    let made = create(&p, &p.owner, &request).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let made = made.json();
    assert_same_shape(&made, KEY_CREATED);
    let secret = made["secret"].as_str().expect("secret").to_string();
    assert!(is_secret(&secret), "{secret}");
    assert_eq!(
        made["mcpUrl"],
        json!(format!("{PUBLIC_URL}/mcp/{}", p.id)),
        "{made}"
    );
    assert_eq!(made["key"]["name"], "내 노트북 Claude");
    assert_eq!(made["key"]["scope"], "full");
    assert!(is_utc_time(&made["key"]["createdAt"]), "{made}");
    assert!(is_utc_time(&made["key"]["expiresAt"]), "{made}");
    assert_eq!(made["key"]["expired"], false);
    assert_eq!(made["key"]["lastUsedAt"], Value::Null);
    let first_id = made["key"]["id"].as_str().expect("id").to_string();

    let (ok,): (bool,) = sqlx::query_as(
        "SELECT expires_at - created_at = make_interval(days => 30) FROM access_keys WHERE id = $1",
    )
    .bind(first_id.parse::<i64>().unwrap())
    .fetch_one(&p.app.pool)
    .await
    .unwrap();
    assert!(ok, "30일 만료");
    let (hashed,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM access_keys WHERE token_hash = $1")
            .bind(sha256(&secret))
            .fetch_one(&p.app.pool)
            .await
            .unwrap();
    assert_eq!(hashed, 1, "해시만 저장");
    let (raw,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM access_keys WHERE token_hash = convert_to($1, 'UTF8') OR name = $1",
    )
    .bind(&secret)
    .fetch_one(&p.app.pool)
    .await
    .unwrap();
    assert_eq!(raw, 0, "원문이 DB에 있음");

    let listed = list(&p, &p.owner).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text());
    let listed = listed.json();
    assert_eq!(names(&listed), ["검토용", "내 노트북 Claude"], "만든 순");
    assert_same_shape(&listed, KEYS);
    assert!(is_utc_time(&listed[0]["lastUsedAt"]), "{listed}");
    assert!(!listed.to_string().contains(&secret), "목록에 secret 없음");
    assert!(!listed.to_string().contains("spk_"), "목록에 secret 없음");

    let after = revoke(&p, &p.owner, &first_id).await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.text());
    assert_eq!(names(&after.json()), ["검토용"]);
    assert_eq!(after.json()[0]["id"], json!(read_id));
    assert_api_error(
        &revoke(&p, &p.owner, &first_id).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &revoke(&p, &p.owner, "abc").await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_eq!(names(&list(&p, &p.owner).await.json()), ["검토용"]);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_only_owner_manages_keys() {
    let p = live_setup(|_| {}).await;
    let admin = p
        .member("admin", "관리자", &[("project", "", "admin")])
        .await;
    let stranger = login_as(&p.app, "stranger", "남").await;
    let made = create(&p, &p.owner, &key_body("주인 key", "full", "7d")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let key_id = made.json()["key"]["id"].as_str().unwrap().to_string();

    assert_api_error(&list(&p, &admin).await, StatusCode::FORBIDDEN, "FORBIDDEN");
    assert_api_error(
        &create(&p, &admin, &key_body("x", "read", "7d")).await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );
    assert_api_error(
        &revoke(&p, &admin, &key_id).await,
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
    );
    assert_api_error(
        &list(&p, &stranger).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &create(&p, &stranger, &key_body("x", "read", "7d")).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    assert_api_error(
        &revoke(&p, &stranger, &key_id).await,
        StatusCode::NOT_FOUND,
        "NOT_FOUND",
    );
    let anonymous = send(&p.app.router, get(&p.uri("keys"))).await;
    assert_api_error(&anonymous, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
    assert_eq!(names(&list(&p, &p.owner).await.json()), ["주인 key"]);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_key_input_is_validated() {
    let p = live_setup(|_| {}).await;
    let bad = [
        key_body("", "read", "7d"),
        key_body("   ", "read", "7d"),
        key_body(&"가".repeat(41), "read", "7d"),
        key_body("줄\n바꿈", "read", "7d"),
        key_body("탭\t중간", "read", "7d"),
        key_body("이름", "write", "7d"),
        key_body("이름", "READ", "7d"),
        key_body("이름", "read", "1d"),
        key_body("이름", "read", "Never"),
        json!({ "name": "이름", "scope": "read" }),
    ];
    for body in &bad {
        assert_api_error(
            &create(&p, &p.owner, body).await,
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
        );
    }
    let longest = create(&p, &p.owner, &key_body(&"가".repeat(40), "read", "never")).await;
    assert_eq!(longest.status, StatusCode::CREATED, "{}", longest.text());
    let trimmed = create(&p, &p.owner, &key_body("  앞뒤 공백  ", "full", "7d")).await;
    assert_eq!(trimmed.json()["key"]["name"], "앞뒤 공백");
    assert_eq!(list(&p, &p.owner).await.json().as_array().unwrap().len(), 2);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_key_count_is_capped_per_project() {
    let p = live_setup(|c| c.key_max_per_project = 2).await;
    for n in 0..2 {
        let r = create(&p, &p.owner, &key_body(&format!("k{n}"), "read", "7d")).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    assert_api_error(
        &create(&p, &p.owner, &key_body("넘침", "read", "7d")).await,
        StatusCode::CONFLICT,
        "QUOTA",
    );
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM access_keys WHERE project_id = $1")
        .bind(&p.id)
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
    assert_eq!(n, 2);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_key_creation_is_capped_per_owner_per_day() {
    let p = live_setup(|c| c.key_create_daily_limit = 2).await;
    for n in 0..2 {
        let r = create(&p, &p.owner, &key_body(&format!("k{n}"), "read", "7d")).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        let id = r.json()["key"]["id"].as_str().unwrap().to_string();
        assert_eq!(revoke(&p, &p.owner, &id).await.status, StatusCode::OK);
    }
    assert_api_error(
        &create(&p, &p.owner, &key_body("세 번째", "read", "7d")).await,
        StatusCode::CONFLICT,
        "QUOTA",
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_expired_key_is_marked_in_list() {
    let p = live_setup(|_| {}).await;
    let made = create(&p, &p.owner, &key_body("지난 key", "read", "7d")).await;
    let id: i64 = made.json()["key"]["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE access_keys SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(&p.app.pool)
        .await
        .unwrap();
    let listed = list(&p, &p.owner).await.json();
    assert_eq!(listed[0]["expired"], true, "{listed}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_key_user_is_internal_and_cannot_be_invited() {
    let p = live_setup(|_| {}).await;
    let made = create(&p, &p.owner, &key_body("검토 봇", "full", "never")).await;
    let id: i64 = made.json()["key"]["id"].as_str().unwrap().parse().unwrap();

    let (kind, sub, name, email): (String, String, String, String) = sqlx::query_as(
        "SELECT u.kind, u.google_sub, u.name, u.email FROM access_keys k \
         JOIN users u ON u.id = k.user_id WHERE k.id = $1",
    )
    .bind(id)
    .fetch_one(&p.app.pool)
    .await
    .expect("key 사용자");
    assert_eq!(kind, "key");
    assert_eq!(name, "검토 봇 (AI)");
    let uuid = sub.strip_prefix("key:").expect("google_sub 형식");
    assert_eq!(uuid.len(), 36, "{sub}");
    assert_eq!(email, format!("key-{uuid}@keys.invalid"));
    let (owner_kind,): (String,) =
        sqlx::query_as("SELECT kind FROM users WHERE email = 'owner@example.com'")
            .fetch_one(&p.app.pool)
            .await
            .unwrap();
    assert_eq!(owner_kind, "google", "로그인 사용자는 기본 google");

    let members = get_as(&p.app, &p.uri("members"), &p.owner).await.json();
    assert!(!members.to_string().contains("keys.invalid"), "{members}");
    assert!(!members.to_string().contains("(AI)"), "{members}");

    let invited = p.set_role(&email, "editor", "project", "").await;
    assert!(invited.status.is_success(), "{}", invited.text());
    let (linked,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM tuples t JOIN users u ON u.id = t.subject_user_id \
         WHERE t.project_id = $1 AND u.kind = 'key'",
    )
    .bind(&p.id)
    .fetch_one(&p.app.pool)
    .await
    .unwrap();
    assert_eq!(linked, 0, "key 사용자에게 tuple이 붙지 않음");

    let r = revoke(&p, &p.owner, &id.to_string()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let (left,): (i64,) = sqlx::query_as("SELECT count(*) FROM users WHERE google_sub = $1")
        .bind(&sub)
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
    assert_eq!(left, 1, "key를 지워도 사용자는 남음(기록 이력)");
}
