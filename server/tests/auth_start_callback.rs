mod common;

use axum::http::{StatusCode, header};
use common::*;
use spec_app_server::auth::{ClientKind, MAX_TX_COOKIE_LEN, OAuthTx};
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

const PROJECT: &str = "AbCdEfGhIjKlMnOpQr_-12";

// Why: 쿼리 값으로 넣을 때 영숫자 밖의 모든 바이트를 %XX로 바꿔, 서버가 디코딩한 값이 원래 글자가 되게 한다.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn accepted_next() -> Vec<String> {
    vec![
        "/projects".to_string(),
        format!("/p/{PROJECT}"),
        format!("/p/{PROJECT}/share"),
        format!("/p/{PROJECT}?doc=PAY-1"),
        format!("/p/{PROJECT}/share?doc=A{}", "b_-".repeat(21)),
    ]
}

fn rejected_next() -> Vec<String> {
    vec![
        "//evil.example".to_string(),
        "https://evil.example/projects".to_string(),
        "/\\evil.example".to_string(),
        "\\\\evil.example".to_string(),
        "/auth/google/start?client=web".to_string(),
        "/auth/logout".to_string(),
        format!("/s/{}", "A".repeat(43)),
        format!("/p/{}가", &PROJECT[..21]),
        format!("/p/{PROJECT}?doc=환불"),
        format!("/p/{PROJECT}/../../auth/logout"),
        format!("/p/{PROJECT}?doc={}", "A".repeat(600)),
        format!("/p/{PROJECT}?doc=A{}", "b".repeat(64)),
        format!("/p/{PROJECT}?doc=-PAY"),
        format!("/p/{PROJECT}?doc="),
        format!("/p/{PROJECT}?doc=PAY-1&x=1"),
        format!("/p/{PROJECT}#x"),
        format!("/p/{PROJECT}/share/x"),
        format!("/p/{}", &PROJECT[..21]),
        format!("/p/{PROJECT}A"),
        "/projects/".to_string(),
        "/projects?x=1".to_string(),
        "/PROJECTS".to_string(),
        "projects".to_string(),
        "/".to_string(),
        String::new(),
        "/projects\n".to_string(),
        format!("/p/{PROJECT}\r\n"),
        "/projects%00".to_string(),
        format!("/p/{PROJECT}%00"),
        format!("/p/{PROJECT}?doc=PAY-1%00"),
        "/projects+".to_string(),
        format!("/p/{PROJECT}?doc=PAY+1"),
    ]
}

// Why: 디코딩을 한 번만 하는지 보려고 이미 인코딩된 글자를 그대로 쿼리에 넣는다.
fn rejected_raw_queries() -> Vec<String> {
    vec![
        "%2Fp%2F%2e%2e%2Fauth%2Flogout".to_string(),
        format!("/p/{PROJECT}/%2e%2e/%2e%2e/auth/logout"),
        "%252Fprojects".to_string(),
        format!("%252Fp%252F{PROJECT}"),
        format!("/p/{PROJECT}%253Fdoc%253DPAY-1"),
        "%2F%2Fevil.example".to_string(),
        "%5Cevil.example".to_string(),
    ]
}

async fn start_web_raw(app: &TestApp, raw_next: &str) -> Started {
    let resp = send(
        &app.router,
        get(&format!("/auth/google/start?client=web&next={raw_next}")),
    )
    .await;
    assert_eq!(
        resp.status,
        StatusCode::FOUND,
        "{raw_next}: {}",
        resp.text()
    );
    let state = query_param(&resp.location(), "state").expect("Google 주소에 state 없음");
    let tx_cookie = resp.set_cookie(TX).expect("oauth_tx 쿠키 없음");
    Started {
        resp,
        state,
        tx_cookie,
    }
}

fn tx_of(started: &Started) -> OAuthTx {
    OAuthTx::decode(&cookie_value(&started.tx_cookie)).expect("쿠키 형식")
}

#[tokio::test]
async fn ct02_start_keeps_only_exact_next_paths() {
    let app = app_without_db(|c| c.auth_rate_limit = 10_000);
    for next in accepted_next() {
        let tx = tx_of(&start_web_raw(&app, &enc(&next)).await);
        assert_eq!(tx.next.as_deref(), Some(next.as_str()), "{next}");
    }
    for next in rejected_next() {
        let started = start_web_raw(&app, &enc(&next)).await;
        assert_eq!(tx_of(&started).next, None, "{next:?}는 무시해야 함");
    }
    for raw in rejected_raw_queries() {
        let started = start_web_raw(&app, &raw).await;
        assert_eq!(tx_of(&started).next, None, "{raw}는 무시해야 함");
    }
}

#[tokio::test]
async fn ct02_tx_cookie_with_longest_next_fits_cookie_limit() {
    let app = app_without_db(|_| {});
    let longest = accepted_next().into_iter().max_by_key(String::len).unwrap();
    let started = start_web_raw(&app, &enc(&longest)).await;
    let value = cookie_value(&started.tx_cookie);
    assert!(
        value.len() <= MAX_TX_COOKIE_LEN,
        "{} > {MAX_TX_COOKIE_LEN}",
        value.len()
    );
    assert_eq!(tx_of(&started).next.as_deref(), Some(longest.as_str()));
}

#[tokio::test]
async fn ct02_app_start_ignores_next() {
    let app = app_without_db(|_| {});
    let resp = send(
        &app.router,
        get(&format!(
            "/auth/google/start?client=app&port={APP_PORT}&challenge={CHALLENGE}&state={APP_STATE}&next=%2Fprojects"
        )),
    )
    .await;
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    let tx = OAuthTx::decode(&cookie_value(&resp.set_cookie(TX).expect("쿠키"))).expect("형식");
    assert_eq!(tx.client, ClientKind::App);
    assert_eq!(tx.next, None);
}

fn forged(client: ClientKind, next: &str) -> OAuthTx {
    let app = client == ClientKind::App;
    OAuthTx {
        state: "Zm9yZ2VkLXN0YXRlLXZhbHVlLTEyMzQ1Njc4".into(),
        client,
        port: app.then_some(APP_PORT),
        challenge: app.then(|| CHALLENGE.to_string()),
        app_state: app.then(|| APP_STATE.to_string()),
        next: Some(next.to_string()),
    }
}

#[tokio::test]
async fn ct02_tx_decode_rechecks_next() {
    for next in accepted_next() {
        let tx = forged(ClientKind::Web, &next);
        assert_eq!(OAuthTx::decode(&tx.encode()), Some(tx), "{next}");
    }
    for next in rejected_next() {
        let tx = forged(ClientKind::Web, &next);
        assert_eq!(OAuthTx::decode(&tx.encode()), None, "{next:?}");
    }
    let app_tx = forged(ClientKind::App, "/projects");
    assert_eq!(OAuthTx::decode(&app_tx.encode()), None, "앱 tx에 next");
}

#[tokio::test]
async fn ct02_callback_with_forged_next_cookie_redirects_state() {
    let app = app_without_db(|_| {});
    let tx = forged(ClientKind::Web, "//evil.example");
    let resp = send(
        &app.router,
        get_with_cookie(
            &format!("/auth/google/callback?code=c&state={}", tx.state),
            &format!("{TX}={}", tx.encode()),
        ),
    )
    .await;
    assert_web_failure(&resp, "state");
    assert_eq!(app.google.exchange_count(), 0);
}

async fn web_login_location(app: &TestApp, raw_next: &str, n: usize) -> String {
    let started = start_web_raw(app, raw_next).await;
    let code = format!("code-next-{n}");
    app.google
        .set(&code, Ok(claims("sub-next", "next@example.com", None)));
    let resp = callback(
        app,
        &started,
        &format!("code={code}&state={}", started.state),
    )
    .await;
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    assert!(resp.set_cookie(SID).is_some(), "{raw_next}: 세션 쿠키 없음");
    resp.location()
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_web_callback_redirects_to_next_or_projects() {
    let app = project_app(|_| {}).await;
    let mut n = 0;
    for next in accepted_next() {
        n += 1;
        assert_eq!(web_login_location(&app, &enc(&next), n).await, next);
    }
    for next in rejected_next() {
        n += 1;
        assert_eq!(
            web_login_location(&app, &enc(&next), n).await,
            "/projects",
            "{next:?}"
        );
    }
    for raw in rejected_raw_queries() {
        n += 1;
        assert_eq!(
            web_login_location(&app, &raw, n).await,
            "/projects",
            "{raw}"
        );
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_app_login_with_next_param_is_unchanged() {
    let app = project_app(|_| {}).await;
    let resp = send(
        &app.router,
        get(&format!(
            "/auth/google/start?client=app&port={APP_PORT}&challenge={CHALLENGE}&state={APP_STATE}&next=%2Fprojects"
        )),
    )
    .await;
    let state = query_param(&resp.location(), "state").expect("state");
    let started = Started {
        tx_cookie: resp.set_cookie(TX).expect("쿠키"),
        resp,
        state,
    };
    app.google.set(
        "code-app-next",
        Ok(claims("sub-app-next", "a@example.com", None)),
    );
    let resp = callback(
        &app,
        &started,
        &format!("code=code-app-next&state={}", started.state),
    )
    .await;
    assert_eq!(resp.status, StatusCode::FOUND, "{}", resp.text());
    let loc = resp.location();
    assert_eq!(
        url_base(&loc),
        format!("http://127.0.0.1:{APP_PORT}/callback")
    );
    assert!(query_param(&loc, "code").is_some(), "{loc}");
    assert_eq!(
        query_param(&loc, "state").as_deref(),
        Some(APP_STATE),
        "{loc}"
    );
    assert!(resp.set_cookie(SID).is_none(), "앱은 웹 세션 쿠키 없음");
}
