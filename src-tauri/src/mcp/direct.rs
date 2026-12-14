use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::{Value, json};
use spec_remote_proto::{MAX_REQUEST_BYTES, Scope};
use tokio_util::sync::CancellationToken;

use super::MCP_PATH;
use super::tools::SpecTools;
use super::ToolDeps;

type Service = StreamableHttpService<SpecTools, NeverSessionManager>;

// Why: 소켓 없이 만든 요청에만 쓰는 이름이다. .invalid는 실제 DNS에서 쓰이지 않는다.
const DIRECT_HOST: &str = "remote.spec-app.invalid";
const JSON_MIME: &str = "application/json";
const INVALID_REQUEST: i64 = -32600;
const INTERNAL_ERROR: i64 = -32603;

// Why: 로컬 HTTP 서버와 같은 rmcp 서비스(같은 검사·같은 응답)를 TCP 없이 부른다. HTTP 경로의 코드는 바꾸지 않는다.
#[derive(Clone)]
pub struct JsonHandler {
    full: Service,
    read: Service,
}

impl JsonHandler {
    pub fn new(deps: ToolDeps, cancel: CancellationToken) -> Self {
        Self { full: service(deps.clone(), Scope::Full, &cancel), read: service(deps, Scope::Read, &cancel) }
    }

    // Why: 응답이 없는 알림이면 None을 돌려준다. 그 밖의 모든 경우에는 JSON-RPC 응답 1개를 돌려준다.
    pub async fn handle_json(&self, scope: Scope, request: &[u8]) -> Option<Vec<u8>> {
        // Why: rmcp는 배치를 받지 않지만 권한 검사를 rmcp의 해석에 기대지 않도록 배열은 먼저 거부한다.
        if request.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
            return Some(error_body(Value::Null, INVALID_REQUEST, "Batch requests are not supported"));
        }
        let service = match scope {
            Scope::Full => &self.full,
            Scope::Read => &self.read,
        };
        let http_request = Request::builder()
            .method(Method::POST)
            .uri(MCP_PATH)
            .header(header::HOST, DIRECT_HOST)
            .header(header::CONTENT_TYPE, JSON_MIME)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .body(Body::from(request.to_vec()))
            .expect("고정된 값으로 만든 요청이다");
        let response = service.handle(http_request).await;
        let status = response.status();
        let is_json = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with(JSON_MIME));
        let body = to_bytes(Body::new(response.into_body()), usize::MAX).await.unwrap_or_default();
        if status == StatusCode::ACCEPTED {
            return None;
        }
        if is_json {
            return Some(body.to_vec());
        }
        // Why: rmcp가 JSON이 아닌 HTTP 오류(예: 413)를 돌려준 경우이다. 연결 프로그램은 HTTP 상태를 모르므로 JSON-RPC 오류로 바꾼다.
        let id = serde_json::from_slice::<Value>(request).ok().and_then(|v| v.get("id").cloned()).unwrap_or(Value::Null);
        Some(error_body(id, INTERNAL_ERROR, &String::from_utf8_lossy(&body)))
    }
}

fn service(deps: ToolDeps, scope: Scope, cancel: &CancellationToken) -> Service {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_allowed_hosts([DIRECT_HOST])
        .enforce_origin_validation()
        .with_max_request_body_bytes(MAX_REQUEST_BYTES)
        .with_cancellation_token(cancel.child_token());
    StreamableHttpService::new(move || Ok(SpecTools::with_scope(deps.clone(), scope)), Arc::new(NeverSessionManager::default()), config)
}

fn error_body(id: Value, code: i64, message: &str) -> Vec<u8> {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string().into_bytes()
}
