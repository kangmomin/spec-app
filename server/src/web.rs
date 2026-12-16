use std::path::Path;

use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower_http::services::{ServeDir, ServeFile};

use crate::error::{ApiError, ErrorCode};

pub const CONTENT_SECURITY_POLICY: &str =
    "default-src 'self'; img-src 'self' data:; font-src 'self' data:; frame-ancestors 'none'";
pub const STRICT_TRANSPORT_SECURITY: &str = "max-age=31536000";

// Why: 웹은 화면 주소를 직접 처리하므로, 없는 파일 요청은 index.html로 돌려 화면이 주소를 해석하게 한다.
pub fn spa(web_dir: &Path) -> ServeDir<ServeFile> {
    ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")))
}

pub fn is_api_or_auth(path: &str) -> bool {
    ["/api", "/auth", "/mcp"].iter().any(|p| {
        path == *p
            || path
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

const LINK_PREFIXES: [&str; 2] = ["/s/", "/api/s/"];

pub fn is_link_path(path: &str) -> bool {
    LINK_PREFIXES.iter().any(|p| path.starts_with(p))
}

pub fn redact_path(path: &str) -> String {
    for prefix in LINK_PREFIXES {
        if let Some(rest) = path.strip_prefix(prefix) {
            let tail = rest.find('/').map_or("", |i| &rest[i..]);
            return format!("{prefix}***{tail}");
        }
    }
    path.to_string()
}

// Why: AI 도구는 401을 받으면 OAuth 탐색 주소를 읽는다. 웹 화면(index.html)을 주면 설정 문서로 잘못 읽으므로 JSON 404로 끝낸다.
pub async fn oauth_discovery_not_found(request: Request, next: Next) -> Response {
    if request.uri().path().starts_with("/.well-known/oauth-") {
        return ApiError::new(ErrorCode::NotFound).into_response();
    }
    next.run(request).await
}

pub async fn security_headers(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let api_or_auth = is_api_or_auth(path);
    let link = is_link_path(path);
    let mut resp = next.run(request).await;
    let headers = resp.headers_mut();
    // Why: 링크 화면에서 밖으로 나가는 요청의 Referer에 토큰 주소가 실리지 않게 한다.
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if link {
        headers.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    }
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static(STRICT_TRANSPORT_SECURITY),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    if api_or_auth {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/html"))
    {
        // Why: index.html이 옛 빌드의 파일 이름을 가리키지 않게 매번 다시 확인시킨다.
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    resp
}

// Why: 쿼리와 Authorization에는 코드·토큰이 들어가므로 경로만 남기고, 경로 속 링크 토큰도 가린다.
pub async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = redact_path(request.uri().path());
    let started = std::time::Instant::now();
    let resp = next.run(request).await;
    println!(
        "{method} {path} {} {}ms",
        resp.status().as_u16(),
        started.elapsed().as_millis()
    );
    resp
}
