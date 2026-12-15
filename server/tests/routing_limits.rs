mod common;

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use common::*;

const CSP: &str =
    "default-src 'self'; img-src 'self' data:; font-src 'self' data:; frame-ancestors 'none'";

fn assert_json_error(resp: &Resp, status: StatusCode, code: &str) {
    assert_eq!(resp.status, status, "{}", resp.text());
    let ct = resp.header("content-type").unwrap_or_default();
    assert!(ct.starts_with("application/json"), "{ct}");
    let body = resp.json();
    assert_eq!(body["code"], code, "{body}");
    assert!(body["message"].is_string(), "{body}");
}

fn assert_base_security_headers(resp: &Resp) {
    assert_eq!(resp.header("x-frame-options").as_deref(), Some("DENY"));
    assert_eq!(
        resp.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        resp.header("strict-transport-security").as_deref(),
        Some("max-age=31536000")
    );
    assert_eq!(resp.header("content-security-policy").as_deref(), Some(CSP));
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

fn logout_with_cookie(origin: Option<&str>) -> Request<Body> {
    let mut b = req(Method::POST, "/auth/logout").header(
        header::COOKIE,
        sid_cookie("c2Vzc2lvbi10b2tlbi1ub3QtaW4tZGI"),
    );
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    b.body(Body::empty()).unwrap()
}

// --- CT-07 ---

#[tokio::test]
async fn ct07_web_start_over_limit_redirects_login_rate() {
    let app = app_without_db(|_| {});
    for i in 0..30 {
        let resp = send(&app.router, get("/auth/google/start?client=web")).await;
        assert_eq!(resp.status, StatusCode::FOUND, "{i}");
        assert!(
            resp.location().starts_with(FAKE_AUTHORIZE),
            "{i}번째: {}",
            resp.location()
        );
    }
    let resp = send(&app.router, get("/auth/google/start?client=web")).await;
    assert_eq!(resp.status, StatusCode::FOUND);
    assert_eq!(resp.location(), "/login?error=rate");
}

#[tokio::test]
async fn ct07_app_start_over_limit_redirects_loopback_rate() {
    let app = app_without_db(|_| {});
    let uri = format!(
        "/auth/google/start?client=app&port={APP_PORT}&challenge={CHALLENGE}&state={APP_STATE}"
    );
    for i in 0..30 {
        let resp = send(&app.router, get(&uri)).await;
        assert!(resp.location().starts_with(FAKE_AUTHORIZE), "{i}번째");
    }
    let resp = send(&app.router, get(&uri)).await;
    assert_eq!(resp.status, StatusCode::FOUND);
    let loc = resp.location();
    assert_eq!(
        url_base(&loc),
        format!("http://127.0.0.1:{APP_PORT}/callback")
    );
    assert_eq!(query_param(&loc, "error").as_deref(), Some("rate"));
    assert_eq!(query_param(&loc, "state").as_deref(), Some(APP_STATE));
}

#[tokio::test]
async fn ct07_start_checks_format_before_limit() {
    let app = app_without_db(|c| c.auth_rate_limit = 1);
    let _ = start_web(&app).await;
    let resp = send(
        &app.router,
        get(&format!(
            "/auth/google/start?client=app&port=80&challenge={CHALLENGE}&state={APP_STATE}"
        )),
    )
    .await;
    assert_eq!(
        resp.status,
        StatusCode::BAD_REQUEST,
        "형식 오류가 제한보다 먼저"
    );
}

#[tokio::test]
async fn ct07_api_over_300_returns_429_rate_limited() {
    let app = app_without_db(|_| {});
    for i in 0..300 {
        let resp = send(&app.router, get("/api/me")).await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{i}번째");
    }
    let resp = send(&app.router, get("/api/me")).await;
    assert_json_error(&resp, StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED");
    assert_same_shape(
        &resp.json(),
        include_str!("../../contract/http/error_rate_limited.json"),
    );
}

#[tokio::test]
async fn ct07_auth_and_api_limits_are_separate() {
    let app = app_without_db(|c| c.auth_rate_limit = 1);
    let _ = start_web(&app).await;
    let over = send(&app.router, get("/auth/google/start?client=web")).await;
    assert_eq!(over.location(), "/login?error=rate");
    let resp = send(&app.router, get("/api/me")).await;
    assert_json_error(&resp, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
}

#[tokio::test]
async fn ct07_limit_is_per_client_ip() {
    let app = app_without_db(|c| c.auth_rate_limit = 1);
    let a = send(
        &app.router,
        get_from("/auth/google/start?client=web", "198.51.100.10:1000"),
    )
    .await;
    assert!(a.location().starts_with(FAKE_AUTHORIZE));
    let a2 = send(
        &app.router,
        get_from("/auth/google/start?client=web", "198.51.100.10:1001"),
    )
    .await;
    assert_eq!(a2.location(), "/login?error=rate");
    let b = send(
        &app.router,
        get_from("/auth/google/start?client=web", "198.51.100.11:1000"),
    )
    .await;
    assert!(
        b.location().starts_with(FAKE_AUTHORIZE),
        "다른 IP는 따로 센다"
    );
}

// --- CT-04 / 계약 예시 (DB 불필요) ---

#[tokio::test]
async fn ct04_me_without_session_returns_401_unauthenticated() {
    let app = app_without_db(|_| {});
    let resp = send(&app.router, get("/api/me")).await;
    assert_json_error(&resp, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
    assert_same_shape(
        &resp.json(),
        include_str!("../../contract/http/error_unauthenticated.json"),
    );
}

// --- CT-05 Origin ---

#[tokio::test]
async fn ct05_cookie_logout_without_origin_is_forbidden() {
    let app = app_without_db(|_| {});
    let resp = send(&app.router, logout_with_cookie(None)).await;
    assert_json_error(&resp, StatusCode::FORBIDDEN, "FORBIDDEN");
}

#[tokio::test]
async fn ct05_cookie_logout_with_other_origin_is_forbidden() {
    let app = app_without_db(|_| {});
    for origin in [
        "https://evil.example.net",
        "http://spec.example.test",
        "null",
    ] {
        let resp = send(&app.router, logout_with_cookie(Some(origin))).await;
        assert_json_error(&resp, StatusCode::FORBIDDEN, "FORBIDDEN");
    }
}

#[tokio::test]
async fn ct05_logout_without_credentials_returns_204() {
    let app = app_without_db(|_| {});
    let resp = send(
        &app.router,
        req(Method::POST, "/auth/logout")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT, "{}", resp.text());
}

// --- CT-08 ---

#[tokio::test]
async fn ct08_unknown_api_path_returns_json_404() {
    let app = app_without_db(|_| {});
    let resp = send(&app.router, get("/api/x")).await;
    assert_json_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
}

#[tokio::test]
async fn ct08_spa_paths_serve_index_html() {
    let app = app_without_db(|_| {});
    for path in ["/projects", "/login", "/some/deep/link"] {
        let resp = send(&app.router, get(path)).await;
        assert_eq!(resp.status, StatusCode::OK, "{path}");
        let ct = resp.header("content-type").unwrap_or_default();
        assert!(ct.starts_with("text/html"), "{path}: {ct}");
        assert!(resp.text().contains(INDEX_MARKER), "{path}");
    }
}

#[tokio::test]
async fn ct08_healthz_without_db_returns_503() {
    let app = app_without_db(|_| {});
    let resp = send(&app.router, get("/healthz")).await;
    assert_eq!(resp.status, StatusCode::SERVICE_UNAVAILABLE);
}

// --- CT-14 ---

#[tokio::test]
async fn ct14_unknown_auth_path_returns_json_404() {
    let app = app_without_db(|_| {});
    let resp = send(&app.router, get("/auth/x")).await;
    assert_json_error(&resp, StatusCode::NOT_FOUND, "NOT_FOUND");
    assert_eq!(resp.header("cache-control").as_deref(), Some("no-store"));
}

#[tokio::test]
async fn ct14_api_responses_have_security_headers_and_no_store() {
    let app = app_without_db(|_| {});
    for path in ["/api/me", "/api/x"] {
        let resp = send(&app.router, get(path)).await;
        assert_eq!(
            resp.header("cache-control").as_deref(),
            Some("no-store"),
            "{path}"
        );
        assert_base_security_headers(&resp);
    }
}

#[tokio::test]
async fn ct14_index_html_has_security_headers_and_no_cache() {
    let app = app_without_db(|_| {});
    let resp = send(&app.router, get("/projects")).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.header("cache-control").as_deref(), Some("no-cache"));
    assert_base_security_headers(&resp);
}

#[tokio::test]
async fn ct14_auth_start_has_security_headers() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    assert_eq!(
        started.resp.header("cache-control").as_deref(),
        Some("no-store")
    );
    assert_eq!(
        started.resp.header("x-frame-options").as_deref(),
        Some("DENY")
    );
    assert_eq!(
        started.resp.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
}
