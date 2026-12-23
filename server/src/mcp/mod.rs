mod tools;

use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path as UrlPath, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::AppState;
use crate::error::{ApiError, ErrorCode, bytes_rejection};
use crate::keys;
use crate::limit::ClientKey;

// Why: JSON escape 때문에 4 MiB에 가까운 문서는 이 상한 안에 들어가지 않을 수 있다(update_doc 설명에 적음).
pub const BODY_MAX: usize = 4 * 1024 * 1024;
pub const PROTOCOL_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const LATEST_VERSION: &str = "2025-11-25";
const SERVER_NAME: &str = "spec-app";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

const INSTRUCTIONS: &str = "Planning documents of a spec-app project on its server. \
    Paths are relative to the docs folder, use '/', and '' means the docs folder itself. \
    Reads show the live documents, including edits that are not recorded yet. \
    Call read_doc before update_doc and pass its hash as baseHash. \
    Documents are planning documents. Write planning content only: goals, user scenarios, rules, screens, and policies. \
    Do not write development details such as code, file paths, function or API names, PR or issue numbers, \
    links to PRs, issues, or commits, or commit hashes. \
    Saves that contain PR or issue numbers, such links, or commit hashes are refused with INVALID_INPUT. \
    update_doc changes the live document that other people may have open; \
    the server records it in the project history a few minutes after the last edit, or call record_changes. \
    Folder and document operations (create, rename, move, delete) are recorded at once. \
    Tool errors are JSON with code and message.";

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/mcp/{project_id}",
        post(handle).layer(DefaultBodyLimit::max(BODY_MAX)),
    )
}

pub(crate) struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn rpc_error(status: StatusCode, id: Value, code: i64, message: &str) -> Response {
    let body = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } });
    (status, Json(body)).into_response()
}

fn invalid_request(id: Value) -> Response {
    rpc_error(
        StatusCode::BAD_REQUEST,
        id,
        INVALID_REQUEST,
        "Invalid request",
    )
}

// Why: 세션 없는 Streamable HTTP(JSON 응답)만 쓴다. 앱 로컬 MCP(rmcp, stateless + JSON 응답)와 같은 모양이다.
async fn handle(
    State(state): State<AppState>,
    ClientKey(ip): ClientKey,
    UrlPath(project_id): UrlPath<String>,
    request: Request,
) -> Response {
    // Why: key 없는 요청도 key 조회로 DB 연결을 쓰므로 조회 전에 IP별로 센다.
    if !state.mcp_ip_limiter.check(ip, Instant::now()) {
        return ApiError::new(ErrorCode::RateLimited).into_response();
    }
    // Why: AI 도구는 Origin을 보내지 않는다. 브라우저 요청이 key를 써서 문서를 바꾸지 못하게 모두 거부한다.
    if request.headers().contains_key(header::ORIGIN) {
        return ApiError::with_message(ErrorCode::Forbidden, "브라우저 요청은 받지 않습니다")
            .into_response();
    }
    let key = match keys::authenticate(&state, request.headers(), ip, &project_id).await {
        Ok(k) => k,
        Err(e) => return e.into_response(),
    };
    let version = request.headers().get("mcp-protocol-version");
    if version.is_some_and(|v| !v.to_str().is_ok_and(|v| PROTOCOL_VERSIONS.contains(&v))) {
        return ApiError::with_message(
            ErrorCode::BadRequest,
            "지원하지 않는 MCP 프로토콜 버전입니다",
        )
        .into_response();
    }
    let bytes = match Bytes::from_request(request, &state).await {
        Ok(b) => b,
        Err(rejection) => return bytes_rejection(rejection).into_response(),
    };
    let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Value::Null,
            PARSE_ERROR,
            "Parse error",
        );
    };
    let message = match message {
        Value::Object(m) => m,
        Value::Array(_) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                INVALID_REQUEST,
                "Batch requests are not supported",
            );
        }
        _ => return invalid_request(Value::Null),
    };
    let id = message.get("id").cloned();
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid_request(id.unwrap_or(Value::Null));
    }
    let Some(method) = message.get("method") else {
        // Why: 클라이언트가 보낸 JSON-RPC 응답이다. 이 서버는 클라이언트에 요청하지 않으므로 받기만 한다.
        if message.contains_key("result") || message.contains_key("error") {
            return StatusCode::ACCEPTED.into_response();
        }
        return invalid_request(id.unwrap_or(Value::Null));
    };
    let Some(method) = method.as_str() else {
        return invalid_request(id.unwrap_or(Value::Null));
    };
    let Some(id) = id else {
        return StatusCode::ACCEPTED.into_response();
    };
    if !(id.is_string() || id.is_number()) {
        return invalid_request(Value::Null);
    }
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools::list(key.scope)),
        "tools/call" => tools::call(state, project_id, key, params).await,
        _ => Err(RpcError::new(METHOD_NOT_FOUND, "Method not found")),
    };
    match result {
        Ok(result) => Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response(),
        Err(e) => rpc_error(StatusCode::OK, id, e.code, &e.message),
    }
}

fn initialize(params: &Value) -> Value {
    let asked = params["protocolVersion"].as_str().unwrap_or_default();
    let version = PROTOCOL_VERSIONS
        .iter()
        .find(|v| **v == asked)
        .copied()
        .unwrap_or(LATEST_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_keeps_known_version_and_falls_back_to_latest() {
        for v in PROTOCOL_VERSIONS {
            assert_eq!(
                initialize(&json!({ "protocolVersion": v }))["protocolVersion"],
                v
            );
        }
        assert_eq!(
            initialize(&json!({ "protocolVersion": "2099-01-01" }))["protocolVersion"],
            LATEST_VERSION
        );
        assert_eq!(initialize(&Value::Null)["protocolVersion"], LATEST_VERSION);
        assert_eq!(PROTOCOL_VERSIONS.last(), Some(&LATEST_VERSION));
    }
}
