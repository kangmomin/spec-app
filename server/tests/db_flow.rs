mod common;

use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use common::*;
use serde_json::json;
use spec_app_server::cleanup;

async fn me_with_cookie(app: &TestApp, sid: &str) -> Resp {
    send(&app.router, get_with_cookie("/api/me", &sid_cookie(sid))).await
}

async fn me_with_bearer(app: &TestApp, token: &str) -> Resp {
    send(&app.router, get_with_bearer("/api/me", token)).await
}

async fn exchange(app: &TestApp, code: &str, verifier: &str) -> Resp {
    send(
        &app.router,
        post_json(
            "/auth/app/token",
            &json!({ "code": code, "verifier": verifier }),
        ),
    )
    .await
}

fn assert_invalid_code(resp: &Resp) {
    assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{}", resp.text());
    assert_eq!(resp.json()["code"], "INVALID_CODE");
}

fn assert_unauthenticated(resp: &Resp) {
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{}", resp.text());
    assert_eq!(resp.json()["code"], "UNAUTHENTICATED");
}

// --- CT-01 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct01_web_callback_sets_session_cookie_and_redirects_projects() {
    let app = app_with_db(|_| {}).await;
    let resp = web_login_with(
        &app,
        claims("sub-ct01", "ct01@example.com", Some("CT One")),
        None,
    )
    .await;

    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    assert_eq!(resp.location(), "/projects");
    let sid = resp.set_cookie(SID).expect("세션 쿠키 없음");
    for a in [
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(has_attr(&sid, a), "{a} 없음: {sid}");
    }
    assert_removal(&resp.set_cookie(TX).expect("oauth_tx 삭제 쿠키 없음"));

    let token = cookie_value(&sid);
    assert_eq!(token.len(), 43, "32바이트 base64url");
    let (kind, ok_ttl): (String, bool) = sqlx::query_as(
        "SELECT kind, expires_at BETWEEN now() + interval '29 days 23 hours' AND now() + interval '30 days 1 minute' \
         FROM sessions WHERE token_hash = $1",
    )
    .bind(sha256(&token))
    .fetch_one(&app.pool)
    .await
    .expect("DB에는 토큰의 SHA-256만 있어야 함");
    assert_eq!(kind, "web");
    assert!(ok_ttl, "세션 수명 30일");

    let me = me_with_cookie(&app, &token).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.text());
    assert_eq!(
        me.json(),
        json!({ "email": "ct01@example.com", "name": "CT One" })
    );
}

// --- CT-02 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_app_callback_redirects_loopback_with_code_and_app_state() {
    let app = app_with_db(|_| {}).await;
    let started = start_app(&app).await;
    app.google.set(
        "code-ct02",
        Ok(claims("sub-ct02", "ct02@example.com", None)),
    );
    let resp = callback(
        &app,
        &started,
        &format!("code=code-ct02&state={}", started.state),
    )
    .await;

    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    let loc = resp.location();
    assert_eq!(
        url_base(&loc),
        format!("http://127.0.0.1:{APP_PORT}/callback")
    );
    assert_eq!(query_param(&loc, "state").as_deref(), Some(APP_STATE));
    let code = query_param(&loc, "code").expect("code 없음");
    assert!(!code.is_empty());
    assert_ne!(code, "code-ct02", "Google 코드를 그대로 넘기면 안 됨");
    assert!(
        resp.set_cookie(SID).is_none(),
        "앱 로그인은 웹 세션 쿠키를 만들지 않음"
    );
    assert_removal(&resp.set_cookie(TX).expect("oauth_tx 삭제 쿠키 없음"));

    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM app_codes \
         WHERE expires_at BETWEEN now() + interval '4 minutes' AND now() + interval '5 minutes 5 seconds'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(n, 1, "1회 코드 수명 5분");
}

// --- CT-03 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_app_token_with_correct_verifier_returns_token_and_user() {
    let app = app_with_db(|_| {}).await;
    let code = app_code(
        &app,
        claims("sub-ct03", "ct03@example.com", Some("App Person")),
    )
    .await;
    let resp = exchange(&app, &code, VERIFIER).await;

    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    assert_same_shape(&body, include_str!("../../contract/http/app_token_ok.json"));
    assert_eq!(
        body["user"],
        json!({ "email": "ct03@example.com", "name": "App Person" })
    );
    let token = body["token"].as_str().unwrap();

    let (kind,): (String,) = sqlx::query_as("SELECT kind FROM sessions WHERE token_hash = $1")
        .bind(sha256(token))
        .fetch_one(&app.pool)
        .await
        .expect("앱 세션 행");
    assert_eq!(kind, "app");

    let me = me_with_bearer(&app, token).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.text());
    assert_same_shape(&me.json(), include_str!("../../contract/http/me_ok.json"));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_wrong_verifier_returns_invalid_code() {
    let app = app_with_db(|_| {}).await;
    let code = app_code(&app, claims("sub-ct03w", "w@example.com", None)).await;
    let resp = exchange(&app, &code, &"x".repeat(43)).await;
    assert_invalid_code(&resp);
    assert_same_shape(
        &resp.json(),
        include_str!("../../contract/http/error_invalid_code.json"),
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_malformed_verifier_or_unknown_code_returns_invalid_code() {
    let app = app_with_db(|_| {}).await;
    let code = app_code(&app, claims("sub-ct03m", "m@example.com", None)).await;
    assert_invalid_code(&exchange(&app, &code, &VERIFIER[..42]).await);
    assert_invalid_code(&exchange(&app, "no-such-code", VERIFIER).await);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_reused_code_returns_invalid_code() {
    let app = app_with_db(|_| {}).await;
    let code = app_code(&app, claims("sub-ct03r", "r@example.com", None)).await;
    assert_eq!(exchange(&app, &code, VERIFIER).await.status, StatusCode::OK);
    assert_invalid_code(&exchange(&app, &code, VERIFIER).await);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_expired_code_returns_invalid_code() {
    let app = app_with_db(|_| {}).await;
    let code = app_code(&app, claims("sub-ct03e", "e@example.com", None)).await;
    sqlx::query("UPDATE app_codes SET expires_at = now() - interval '1 second'")
        .execute(&app.pool)
        .await
        .unwrap();
    assert_invalid_code(&exchange(&app, &code, VERIFIER).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_concurrent_exchanges_only_one_succeeds() {
    let app = app_with_db(|_| {}).await;
    let code = app_code(&app, claims("sub-ct03c", "c@example.com", None)).await;
    let body = json!({ "code": code, "verifier": VERIFIER });
    let (a, b) = tokio::join!(
        send(&app.router, post_json("/auth/app/token", &body)),
        send(&app.router, post_json("/auth/app/token", &body)),
    );
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 400], "a: {} / b: {}", a.text(), b.text());
}

// --- CT-04 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_me_with_valid_cookie_returns_user() {
    let app = app_with_db(|_| {}).await;
    let sid = web_login(&app, "sub-ct04", "ct04@example.com").await;
    let me = me_with_cookie(&app, &sid).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.text());
    assert_same_shape(&me.json(), include_str!("../../contract/http/me_ok.json"));
    assert_eq!(me.json()["email"], "ct04@example.com");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_expired_session_returns_401() {
    let app = app_with_db(|_| {}).await;
    let sid = web_login(&app, "sub-ct04x", "x@example.com").await;
    let token = app_login(&app, "sub-ct04y", "y@example.com").await;
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 second'")
        .execute(&app.pool)
        .await
        .unwrap();
    assert_unauthenticated(&me_with_cookie(&app, &sid).await);
    assert_unauthenticated(&me_with_bearer(&app, &token).await);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct04_unknown_token_returns_401() {
    let app = app_with_db(|_| {}).await;
    let fake = "c2Vzc2lvbi10b2tlbi1ub3QtaW4tZGItYXQtYWxsLTEy";
    assert_unauthenticated(&me_with_cookie(&app, fake).await);
    assert_unauthenticated(&me_with_bearer(&app, fake).await);
}

// --- CT-05 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_cookie_logout_revokes_session_and_clears_cookie() {
    let app = app_with_db(|_| {}).await;
    let sid = web_login(&app, "sub-ct05", "ct05@example.com").await;
    let resp = send(
        &app.router,
        req(Method::POST, "/auth/logout")
            .header(header::COOKIE, sid_cookie(&sid))
            .header(header::ORIGIN, PUBLIC_URL)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT, "{}", resp.text());
    // Why: CT-14의 쿠키 삭제 속성도 같은 응답에서 확인한다.
    assert_removal(&resp.set_cookie(SID).expect("세션 삭제 쿠키 없음"));
    assert_unauthenticated(&me_with_cookie(&app, &sid).await);

    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM sessions WHERE token_hash = $1")
        .bind(sha256(&sid))
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "세션 행이 지워져야 함");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_bearer_logout_needs_no_origin() {
    let app = app_with_db(|_| {}).await;
    let token = app_login(&app, "sub-ct05b", "b@example.com").await;
    let resp = send(
        &app.router,
        req(Method::POST, "/auth/logout")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT, "{}", resp.text());
    assert_unauthenticated(&me_with_bearer(&app, &token).await);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct05_logout_with_unknown_session_returns_204() {
    let app = app_with_db(|_| {}).await;
    let resp = send(
        &app.router,
        req(Method::POST, "/auth/logout")
            .header(
                header::COOKIE,
                sid_cookie("c2Vzc2lvbi10b2tlbi1ub3QtaW4tZGI"),
            )
            .header(header::ORIGIN, PUBLIC_URL)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT, "{}", resp.text());
    assert_removal(&resp.set_cookie(SID).expect("세션 삭제 쿠키 없음"));
}

// --- CT-08 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct08_healthz_returns_ok() {
    let app = app_with_db(|_| {}).await;
    let resp = send(&app.router, get("/healthz")).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), "ok");
}

// --- CT-14 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_session_kinds_are_not_interchangeable() {
    let app = app_with_db(|_| {}).await;
    let web = web_login(&app, "sub-ct14w", "w14@example.com").await;
    let app_token = app_login(&app, "sub-ct14a", "a14@example.com").await;
    assert_unauthenticated(&me_with_bearer(&app, &web).await);
    assert_unauthenticated(&me_with_cookie(&app, &app_token).await);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct14_me_success_is_not_cached() {
    let app = app_with_db(|_| {}).await;
    let sid = web_login(&app, "sub-ct14c", "c14@example.com").await;
    let me = me_with_cookie(&app, &sid).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.header("cache-control").as_deref(), Some("no-store"));
}

// --- 그 밖의 Plan 항목 ---

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn relogin_upserts_user_by_sub_with_lowercase_email() {
    let app = app_with_db(|_| {}).await;
    let first = web_login_with(
        &app,
        claims("sub-upsert", "First@Example.COM", Some("First")),
        None,
    )
    .await;
    let sid1 = cookie_value(&first.set_cookie(SID).expect("첫 로그인"));
    assert_eq!(
        me_with_cookie(&app, &sid1).await.json(),
        json!({ "email": "first@example.com", "name": "First" })
    );

    let second = web_login_with(
        &app,
        claims("sub-upsert", "Second@Example.com", Some("")),
        None,
    )
    .await;
    let sid2 = cookie_value(&second.set_cookie(SID).expect("두 번째 로그인"));
    assert_eq!(
        me_with_cookie(&app, &sid2).await.json(),
        json!({ "email": "second@example.com", "name": "second" }),
        "이름이 비면 email 앞부분"
    );

    let (n, email): (i64, String) =
        sqlx::query_as("SELECT count(*) OVER (), email FROM users WHERE google_sub = 'sub-upsert'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(n, 1, "같은 sub는 행 1개");
    assert_eq!(email, "second@example.com");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn missing_name_falls_back_to_email_local_part() {
    let app = app_with_db(|_| {}).await;
    let resp = web_login_with(&app, claims("sub-noname", "NoName@example.com", None), None).await;
    let sid = cookie_value(&resp.set_cookie(SID).expect("로그인"));
    assert_eq!(me_with_cookie(&app, &sid).await.json()["name"], "noname");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn bearer_wins_when_cookie_and_bearer_are_both_sent() {
    let app = app_with_db(|_| {}).await;
    let web = web_login(&app, "sub-both-web", "web@example.com").await;
    let app_token = app_login(&app, "sub-both-app", "app@example.com").await;

    let both_valid = send(
        &app.router,
        req(Method::GET, "/api/me")
            .header(header::COOKIE, sid_cookie(&web))
            .header(header::AUTHORIZATION, format!("Bearer {app_token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(both_valid.status, StatusCode::OK, "{}", both_valid.text());
    assert_eq!(both_valid.json()["email"], "app@example.com");

    let bad_bearer = send(
        &app.router,
        req(Method::GET, "/api/me")
            .header(header::COOKIE, sid_cookie(&web))
            .header(
                header::AUTHORIZATION,
                "Bearer c2Vzc2lvbi10b2tlbi1ub3QtaW4tZGI",
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_unauthenticated(&bad_bearer);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn web_callback_deletes_previous_session() {
    let app = app_with_db(|_| {}).await;
    let old = web_login(&app, "sub-old-sid", "old@example.com").await;
    let resp = web_login_with(
        &app,
        claims("sub-old-sid", "old@example.com", Some("Old")),
        Some(&sid_cookie(&old)),
    )
    .await;
    let new = cookie_value(&resp.set_cookie(SID).expect("새 세션"));
    assert_ne!(new, old);
    assert_unauthenticated(&me_with_cookie(&app, &old).await);
    assert_eq!(me_with_cookie(&app, &new).await.status, StatusCode::OK);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn cleanup_deletes_only_expired_rows() {
    let app = app_with_db(|_| {}).await;
    let (uid,): (i64,) = sqlx::query_as(
        "INSERT INTO users (google_sub, email, name) VALUES ('sub-cleanup', 'c@example.com', 'c') RETURNING id",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    for (hash, offset_secs) in [(vec![1u8; 32], -60.0f64), (vec![2u8; 32], 86_400.0)] {
        sqlx::query(
            "INSERT INTO sessions (token_hash, user_id, kind, expires_at) \
             VALUES ($1, $2, 'web', now() + $3::float8 * interval '1 second')",
        )
        .bind(&hash)
        .bind(uid)
        .bind(offset_secs)
        .execute(&app.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO app_codes (code_hash, user_id, challenge, expires_at) \
             VALUES ($1, $2, 'ch', now() + $3::float8 * interval '1 second')",
        )
        .bind(&hash)
        .bind(uid)
        .bind(offset_secs)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let deleted = cleanup::delete_expired(&app.pool).await.expect("정리");
    assert_eq!(deleted, 2);

    let (s, c): (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM sessions), (SELECT count(*) FROM app_codes)")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!((s, c), (1, 1), "만료되지 않은 행은 남아야 함");
}
