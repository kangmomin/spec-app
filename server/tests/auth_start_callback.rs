mod common;

use axum::http::{StatusCode, header};
use common::*;
use spec_app_server::auth::{ClientKind, OAuthTx};
use spec_app_server::{ExchangeError, IdTokenClaims};

const APP_PAGE_TEXT: &str = "로그인하지 못했습니다. 앱에서 취소를 누르고 다시 시도하십시오";

fn assert_web_failure(resp: &Resp, error: &str) {
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    assert_eq!(resp.location(), format!("/login?error={error}"));
}

fn assert_app_failure(resp: &Resp, error: &str) {
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    let loc = resp.location();
    assert_eq!(
        url_base(&loc),
        format!("http://127.0.0.1:{APP_PORT}/callback")
    );
    assert_eq!(query_param(&loc, "error").as_deref(), Some(error), "{loc}");
    assert_eq!(
        query_param(&loc, "state").as_deref(),
        Some(APP_STATE),
        "{loc}"
    );
    assert_eq!(query_param(&loc, "code"), None, "{loc}");
}

fn assert_tx_removed(resp: &Resp) {
    let c = resp.set_cookie(TX).expect("oauth_tx 삭제 쿠키 없음");
    assert_removal(&c);
}

// --- start ---

#[tokio::test]
async fn start_web_sets_tx_cookie_and_redirects_to_google() {
    let app = app_without_db(|_| {});
    let request = req(axum::http::Method::GET, "/auth/google/start?client=web")
        .header(header::HOST, "evil.example.net")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = send(&app.router, request).await;

    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    assert!(
        resp.location().starts_with(FAKE_AUTHORIZE),
        "{}",
        resp.location()
    );
    let tx = resp.set_cookie(TX).expect("oauth_tx 쿠키 없음");
    for a in [
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/",
        "Max-Age=600",
    ] {
        assert!(has_attr(&tx, a), "{a} 없음: {tx}");
    }

    let calls = app.google.authorize_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].1,
        format!("{PUBLIC_URL}/auth/google/callback"),
        "Host 헤더를 쓰면 안 됨"
    );

    let decoded = OAuthTx::decode(&cookie_value(&tx)).expect("쿠키 형식");
    assert_eq!(decoded.client, ClientKind::Web);
    assert_eq!(
        decoded.state, calls[0].0,
        "쿠키 state와 Google state가 같아야 함"
    );
}

#[tokio::test]
async fn start_app_keeps_app_values_in_tx_cookie() {
    let app = app_without_db(|_| {});
    let started = start_app(&app).await;
    for a in [
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/",
        "Max-Age=600",
    ] {
        assert!(has_attr(&started.tx_cookie, a), "{a} 없음");
    }
    let tx = OAuthTx::decode(&cookie_value(&started.tx_cookie)).expect("쿠키 형식");
    assert_eq!(tx.client, ClientKind::App);
    assert_eq!(tx.port, Some(APP_PORT));
    assert_eq!(tx.challenge.as_deref(), Some(CHALLENGE));
    assert_eq!(tx.app_state.as_deref(), Some(APP_STATE));
    assert_eq!(tx.state, started.state);
    assert_ne!(tx.state, APP_STATE, "Google state는 서버가 따로 만든다");
}

#[tokio::test]
async fn start_app_rejects_bad_format_with_html_400() {
    let app = app_without_db(|_| {});
    let short_state = "A".repeat(15);
    let bad = [
        format!("port=80&challenge={CHALLENGE}&state={APP_STATE}"),
        format!("port=65536&challenge={CHALLENGE}&state={APP_STATE}"),
        format!("port=abc&challenge={CHALLENGE}&state={APP_STATE}"),
        format!("challenge={CHALLENGE}&state={APP_STATE}"),
        format!("port={APP_PORT}&challenge=short&state={APP_STATE}"),
        format!("port={APP_PORT}&state={APP_STATE}"),
        format!("port={APP_PORT}&challenge={CHALLENGE}&state={short_state}"),
        format!("port={APP_PORT}&challenge={CHALLENGE}&state=bad.state.value.123"),
        format!("port={APP_PORT}&challenge={CHALLENGE}"),
    ];
    for q in bad {
        let resp = send(
            &app.router,
            get(&format!("/auth/google/start?client=app&{q}")),
        )
        .await;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{q}");
        let ct = resp.header("content-type").unwrap_or_default();
        assert!(ct.starts_with("text/html"), "{q}: {ct}");
        assert!(resp.set_cookie(TX).is_none(), "{q}: 쿠키를 만들면 안 됨");
    }
    assert!(app.google.authorize_calls.lock().unwrap().is_empty());
}

// --- CT-06 web ---

#[tokio::test]
async fn ct06_web_callback_without_tx_cookie_redirects_state() {
    let app = app_without_db(|_| {});
    let resp = send(
        &app.router,
        get(&format!("/auth/google/callback?code=c&state={APP_STATE}")),
    )
    .await;
    assert_web_failure(&resp, "state");
    assert_eq!(app.google.exchange_count(), 0);
}

#[tokio::test]
async fn ct06_web_state_mismatch_keeps_tx_cookie() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    let other = "b3RoZXItc3RhdGUtdmFsdWUtMTIzNDU2Nzg";
    assert_ne!(other, started.state);
    let resp = callback(&app, &started, &format!("code=c&state={other}")).await;
    assert_web_failure(&resp, "state");
    assert!(
        resp.set_cookie(TX).is_none(),
        "state가 다르면 oauth_tx를 지우면 안 됨"
    );
    assert_eq!(app.google.exchange_count(), 0);
}

#[tokio::test]
async fn ct06_web_access_denied_redirects_cancelled() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    let resp = callback(
        &app,
        &started,
        &format!("error=access_denied&state={}", started.state),
    )
    .await;
    assert_web_failure(&resp, "cancelled");
    assert_tx_removed(&resp);
    assert_eq!(app.google.exchange_count(), 0);
}

#[tokio::test]
async fn ct06_web_unverified_email_redirects_email() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    let c = IdTokenClaims {
        email_verified: Some(false),
        ..claims("sub-unverified", "u@example.com", None)
    };
    app.google.set("code-unverified", Ok(c));
    let resp = callback(
        &app,
        &started,
        &format!("code=code-unverified&state={}", started.state),
    )
    .await;
    assert_web_failure(&resp, "email");
    assert_tx_removed(&resp);
    assert!(resp.set_cookie(SID).is_none());
}

#[tokio::test]
async fn ct06_web_exchange_failure_redirects_google() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    app.google
        .set("code-fail", Err(ExchangeError("boom".into())));
    let resp = callback(
        &app,
        &started,
        &format!("code=code-fail&state={}", started.state),
    )
    .await;
    assert_web_failure(&resp, "google");
    assert_tx_removed(&resp);
    let calls = app.google.exchange_calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![(
            "code-fail".to_string(),
            format!("{PUBLIC_URL}/auth/google/callback")
        )]
    );
}

#[tokio::test]
async fn ct06_web_other_google_error_redirects_google() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    let resp = callback(
        &app,
        &started,
        &format!("error=server_error&state={}", started.state),
    )
    .await;
    assert_web_failure(&resp, "google");
}

#[tokio::test]
async fn ct06_web_callback_without_code_and_error_redirects_google() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    let resp = callback(&app, &started, &format!("state={}", started.state)).await;
    assert_web_failure(&resp, "google");
}

#[tokio::test]
async fn ct06_web_missing_sub_or_email_redirects_google() {
    let app = app_without_db(|_| {});
    let cases = [
        IdTokenClaims {
            sub: None,
            ..claims("x", "x@example.com", None)
        },
        IdTokenClaims {
            email: None,
            ..claims("sub-no-email", "x@example.com", None)
        },
    ];
    for (i, c) in cases.into_iter().enumerate() {
        let started = start_web(&app).await;
        let code = format!("code-missing-{i}");
        app.google.set(&code, Ok(c));
        let resp = callback(
            &app,
            &started,
            &format!("code={code}&state={}", started.state),
        )
        .await;
        assert_web_failure(&resp, "google");
    }
}

#[tokio::test]
async fn ct06_web_rate_limit_redirects_rate_before_exchange() {
    let app = app_without_db(|c| c.auth_rate_limit = 1);
    let started = start_web(&app).await;
    app.google
        .set("code-rate", Ok(claims("sub-rate", "r@example.com", None)));
    let resp = callback(
        &app,
        &started,
        &format!("code=code-rate&state={}", started.state),
    )
    .await;
    assert_web_failure(&resp, "rate");
    assert_eq!(
        app.google.exchange_count(),
        0,
        "제한 초과면 Google 교환을 하면 안 됨"
    );
}

#[tokio::test]
async fn ct06_cookie_check_runs_before_rate_limit() {
    let app = app_without_db(|c| c.auth_rate_limit = 1);
    let _ = start_web(&app).await;
    let resp = send(
        &app.router,
        get(&format!("/auth/google/callback?code=c&state={APP_STATE}")),
    )
    .await;
    assert_web_failure(&resp, "state");
}

// --- CT-06 app ---

#[tokio::test]
async fn ct06_app_state_mismatch_shows_html_page_and_keeps_cookie() {
    let app = app_without_db(|_| {});
    let started = start_app(&app).await;
    let other = "b3RoZXItc3RhdGUtdmFsdWUtMTIzNDU2Nzg";
    let resp = callback(&app, &started, &format!("code=c&state={other}")).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    let ct = resp.header("content-type").unwrap_or_default();
    assert!(ct.starts_with("text/html"), "{ct}");
    assert!(resp.text().contains(APP_PAGE_TEXT), "{}", resp.text());
    assert!(resp.header("location").is_none());
    assert!(resp.set_cookie(TX).is_none());
}

#[tokio::test]
async fn ct06_app_access_denied_redirects_cancelled() {
    let app = app_without_db(|_| {});
    let started = start_app(&app).await;
    let resp = callback(
        &app,
        &started,
        &format!("error=access_denied&state={}", started.state),
    )
    .await;
    assert_app_failure(&resp, "cancelled");
    assert_tx_removed(&resp);
}

#[tokio::test]
async fn ct06_app_unverified_email_redirects_email() {
    let app = app_without_db(|_| {});
    let started = start_app(&app).await;
    let c = IdTokenClaims {
        email_verified: Some(false),
        ..claims("sub-app-unv", "u@example.com", None)
    };
    app.google.set("code-app-unv", Ok(c));
    let resp = callback(
        &app,
        &started,
        &format!("code=code-app-unv&state={}", started.state),
    )
    .await;
    assert_app_failure(&resp, "email");
}

#[tokio::test]
async fn ct06_app_exchange_failure_redirects_google() {
    let app = app_without_db(|_| {});
    let started = start_app(&app).await;
    let resp = callback(
        &app,
        &started,
        &format!("code=unknown-code&state={}", started.state),
    )
    .await;
    assert_app_failure(&resp, "google");
}

#[tokio::test]
async fn ct06_app_other_error_and_empty_callback_redirect_google() {
    let app = app_without_db(|_| {});
    let started = start_app(&app).await;
    let resp = callback(
        &app,
        &started,
        &format!("error=temporarily_unavailable&state={}", started.state),
    )
    .await;
    assert_app_failure(&resp, "google");

    let started = start_app(&app).await;
    let resp = callback(&app, &started, &format!("state={}", started.state)).await;
    assert_app_failure(&resp, "google");
}

#[tokio::test]
async fn ct06_app_rate_limit_redirects_rate() {
    let app = app_without_db(|c| c.auth_rate_limit = 1);
    let started = start_app(&app).await;
    app.google.set(
        "code-app-rate",
        Ok(claims("sub-app-rate", "r@example.com", None)),
    );
    let resp = callback(
        &app,
        &started,
        &format!("code=code-app-rate&state={}", started.state),
    )
    .await;
    assert_app_failure(&resp, "rate");
    assert_eq!(app.google.exchange_count(), 0);
}

#[tokio::test]
async fn ct14_callback_responses_are_not_cached() {
    let app = app_without_db(|_| {});
    let started = start_web(&app).await;
    assert_eq!(
        started.resp.header("cache-control").as_deref(),
        Some("no-store")
    );
    let resp = callback(
        &app,
        &started,
        &format!("error=access_denied&state={}", started.state),
    )
    .await;
    assert_eq!(resp.header("cache-control").as_deref(), Some("no-store"));
}
