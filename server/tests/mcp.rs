mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::live::*;
use common::*;
use serde_json::{Value, json};
use spec_app_server::Config;
use spec_core::collab::frame::FrameKind;

const TOOLS: &str = include_str!("../../contract/mcp/tools.json");
const REFUND: &str = "결제/환불.md";
const READ_TOOLS: [&str; 4] = ["get_status", "list_docs", "read_doc", "search_docs"];

async fn make_key(p: &LiveProj, scope: &str) -> String {
    let resp = post_as(
        &p.app,
        &p.uri("keys"),
        &p.owner,
        &json!({ "name": format!("{scope} 봇"), "scope": scope, "expires": "never" }),
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    resp.json()["secret"].as_str().expect("secret").to_string()
}

fn mcp_req(project: &str, secret: Option<&str>) -> axum::http::request::Builder {
    let mut b = req(Method::POST, &format!("/mcp/{project}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(s) = secret {
        b = b.header(header::AUTHORIZATION, format!("Bearer {s}"));
    }
    b
}

fn rpc_body(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

async fn post_raw(app: &TestApp, request: Request<Body>) -> Resp {
    send(&app.router, request).await
}

async fn mcp(p: &LiveProj, secret: &str, body: &Value) -> Resp {
    post_raw(
        &p.app,
        mcp_req(&p.id, Some(secret))
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

async fn rpc(p: &LiveProj, secret: &str, method: &str, params: Value) -> Value {
    let resp = mcp(p, secret, &rpc_body(method, params)).await;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.text());
    let body = resp.json();
    assert_eq!(body["jsonrpc"], "2.0", "{body}");
    assert_eq!(body["id"], 1, "{body}");
    body
}

struct ToolOut {
    is_error: bool,
    value: Value,
}

async fn call(p: &LiveProj, secret: &str, name: &str, args: Value) -> ToolOut {
    let body = rpc(
        p,
        secret,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    )
    .await;
    let result = &body["result"];
    assert!(result.is_object(), "{body}");
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("글자 결과 없음: {body}"));
    assert_eq!(result["content"][0]["type"], "text", "{body}");
    ToolOut {
        is_error: result["isError"] == true,
        value: serde_json::from_str(text).unwrap_or_else(|e| panic!("JSON 아님({e}): {text}")),
    }
}

async fn ok(p: &LiveProj, secret: &str, name: &str, args: Value) -> Value {
    let out = call(p, secret, name, args).await;
    assert!(!out.is_error, "{name}: {}", out.value);
    out.value
}

async fn tool_error(p: &LiveProj, secret: &str, name: &str, args: Value) -> String {
    let out = call(p, secret, name, args).await;
    assert!(out.is_error, "{name}: 오류여야 함: {}", out.value);
    assert!(out.value["message"].is_string(), "{}", out.value);
    out.value["code"].as_str().unwrap_or_default().to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn read(p: &LiveProj, secret: &str, path: &str) -> Value {
    ok(p, secret, "read_doc", json!({ "path": path })).await
}

fn update_args(doc: &Value, body: &str) -> Value {
    json!({ "path": doc["path"], "baseHash": doc["hash"], "body": body, "meta": doc["meta"] })
}

async fn doc_state(p: &LiveProj, doc_id: &str) -> Option<(i64, i64)> {
    sqlx::query_as(
        "SELECT edit_seq, recorded_seq FROM doc_states WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(&p.id)
    .bind(doc_id)
    .fetch_optional(&p.app.pool)
    .await
    .expect("doc_states")
}

fn head_hash(p: &LiveProj, path: &str) -> String {
    sha256_hex(&p.blob_at(p.head(), path).expect("HEAD 파일"))
}

fn assert_unauthorized(resp: &Resp) {
    assert_api_error(resp, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED");
    assert!(
        resp.header("www-authenticate").is_none(),
        "WWW-Authenticate 없음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_bad_keys_are_401_without_www_authenticate() {
    let p = live_setup(|_| {}).await;
    let good = make_key(&p, "full").await;
    let other = upload_files(&p.app, &p.owner, &live_files(), &idem_key(2)).await;
    assert_eq!(other.status, StatusCode::CREATED, "{}", other.text());
    let other_id = other.json()["id"].as_str().unwrap().to_string();
    let ping = rpc_body("ping", json!({}));

    let expired = make_key(&p, "read").await;
    sqlx::query(
        "UPDATE access_keys SET expires_at = now() - interval '1 second' WHERE token_hash = $1",
    )
    .bind(sha256(&expired))
    .execute(&p.app.pool)
    .await
    .unwrap();
    let deleted = make_key(&p, "read").await;
    let (deleted_id,): (i64,) = sqlx::query_as("SELECT id FROM access_keys WHERE token_hash = $1")
        .bind(sha256(&deleted))
        .fetch_one(&p.app.pool)
        .await
        .unwrap();
    let gone = send(
        &p.app.router,
        bearer(
            Method::DELETE,
            &p.uri(&format!("keys/{deleted_id}")),
            &p.owner,
        )
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(gone.status, StatusCode::OK, "{}", gone.text());

    let random = format!("spk_{}", "A".repeat(43));
    for secret in [
        None,
        Some(random.as_str()),
        Some("A".repeat(43).as_str()),
        Some(&good[4..]),
        Some(expired.as_str()),
        Some(deleted.as_str()),
        Some(p.owner.as_str()),
    ] {
        let r = post_raw(
            &p.app,
            mcp_req(&p.id, secret)
                .body(Body::from(ping.to_string()))
                .unwrap(),
        )
        .await;
        assert_unauthorized(&r);
    }
    let basic = post_raw(
        &p.app,
        mcp_req(&p.id, None)
            .header(header::AUTHORIZATION, format!("Basic {good}"))
            .body(Body::from(ping.to_string()))
            .unwrap(),
    )
    .await;
    assert_unauthorized(&basic);
    let elsewhere = post_raw(
        &p.app,
        mcp_req(&other_id, Some(&good))
            .body(Body::from(ping.to_string()))
            .unwrap(),
    )
    .await;
    assert_unauthorized(&elsewhere);
    let missing = post_raw(
        &p.app,
        mcp_req("noSuchProject12345678", Some(&good))
            .body(Body::from(ping.to_string()))
            .unwrap(),
    )
    .await;
    assert_unauthorized(&missing);

    let fine = mcp(&p, &good, &ping).await;
    assert_eq!(fine.status, StatusCode::OK, "{}", fine.text());
    assert_eq!(fine.json()["result"], json!({}));
    assert_eq!(
        fine.header("cache-control").as_deref(),
        Some("no-store"),
        "MCP 응답은 저장하지 않음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_browser_origin_is_403() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    for origin in [PUBLIC_URL, "https://evil.example"] {
        let r = post_raw(
            &p.app,
            mcp_req(&p.id, Some(&key))
                .header(header::ORIGIN, origin)
                .body(Body::from(rpc_body("ping", json!({})).to_string()))
                .unwrap(),
        )
        .await;
        assert_api_error(&r, StatusCode::FORBIDDEN, "FORBIDDEN");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_failed_keys_are_limited_per_ip() {
    let p = live_setup(|c| c.key_fail_limit = 3).await;
    let key = make_key(&p, "full").await;
    let wrong = format!("spk_{}", "B".repeat(43));
    let ping = rpc_body("ping", json!({}));
    for _ in 0..3 {
        assert_unauthorized(&mcp(&p, &wrong, &ping).await);
    }
    assert_api_error(
        &mcp(&p, &wrong, &ping).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );
    assert_api_error(
        &mcp(&p, &key, &ping).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_requests_are_limited_per_key_and_update_last_used() {
    let p = live_setup(|c| c.mcp_rate_limit = 2).await;
    let a = make_key(&p, "full").await;
    let b = make_key(&p, "read").await;
    let ping = rpc_body("ping", json!({}));
    for _ in 0..2 {
        assert_eq!(mcp(&p, &a, &ping).await.status, StatusCode::OK);
    }
    assert_api_error(
        &mcp(&p, &a, &ping).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );
    assert_eq!(
        mcp(&p, &b, &ping).await.status,
        StatusCode::OK,
        "다른 key는 따로 센다"
    );

    let listed = get_as(&p.app, &p.uri("keys"), &p.owner).await.json();
    for k in listed.as_array().unwrap() {
        assert!(k["lastUsedAt"].is_string(), "마지막 사용 시각: {listed}");
    }
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_requests_are_limited_per_ip_before_key_check() {
    let p = live_setup(|c| c.mcp_ip_rate_limit = 2).await;
    let key = make_key(&p, "full").await;
    let ping = rpc_body("ping", json!({}));
    let anonymous = || {
        mcp_req(&p.id, None)
            .body(Body::from(ping.to_string()))
            .unwrap()
    };
    assert_unauthorized(&post_raw(&p.app, anonymous()).await);
    assert_unauthorized(&post_raw(&p.app, anonymous()).await);
    assert_api_error(
        &post_raw(&p.app, anonymous()).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );
    assert_api_error(
        &mcp(&p, &key, &ping).await,
        StatusCode::TOO_MANY_REQUESTS,
        "RATE_LIMITED",
    );
    let api = get_as(&p.app, &p.uri("keys"), &p.owner).await;
    assert_eq!(api.status, StatusCode::OK, "/api 한도와 따로 센다");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_cookie_without_origin_reaches_mcp_handler() {
    let p = live_setup(|_| {}).await;
    let r = post_raw(
        &p.app,
        mcp_req(&p.id, None)
            .header(header::COOKIE, sid_cookie("whatever"))
            .body(Body::from(rpc_body("ping", json!({})).to_string()))
            .unwrap(),
    )
    .await;
    assert_unauthorized(&r);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_protocol_errors() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;

    let big = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{{\"x\":\"{}\"}}}}",
        "a".repeat(4 * 1024 * 1024)
    );
    let r = post_raw(
        &p.app,
        mcp_req(&p.id, Some(&key)).body(Body::from(big)).unwrap(),
    )
    .await;
    assert_api_error(&r, StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE");

    let batch = mcp(&p, &key, &json!([rpc_body("ping", json!({}))])).await;
    assert_eq!(batch.json()["error"]["code"], -32600, "{}", batch.text());
    assert_eq!(batch.json()["id"], Value::Null);

    let not_json = post_raw(
        &p.app,
        mcp_req(&p.id, Some(&key))
            .body(Body::from("{nope"))
            .unwrap(),
    )
    .await;
    assert_eq!(
        not_json.json()["error"]["code"],
        -32700,
        "{}",
        not_json.text()
    );

    let no_version = mcp(&p, &key, &json!({ "id": 3, "method": "ping" })).await;
    assert_eq!(
        no_version.status,
        StatusCode::BAD_REQUEST,
        "{}",
        no_version.text()
    );
    assert_eq!(no_version.json()["error"]["code"], -32600);
    assert_eq!(no_version.json()["id"], 3);

    let unknown = rpc(&p, &key, "resources/list", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32601, "{unknown}");

    for body in [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }),
        json!({ "jsonrpc": "2.0", "id": 7, "result": {} }),
        json!({ "jsonrpc": "2.0", "id": 8, "error": { "code": -1, "message": "x" } }),
    ] {
        let r = mcp(&p, &key, &body).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{body}: {}", r.text());
        assert!(r.body.is_empty(), "{body}: {}", r.text());
    }

    let get = send(
        &p.app.router,
        req(Method::GET, &format!("/mcp/{}", p.id))
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(get.status, StatusCode::METHOD_NOT_ALLOWED, "{}", get.text());

    let bad_version = post_raw(
        &p.app,
        mcp_req(&p.id, Some(&key))
            .header("mcp-protocol-version", "1999-01-01")
            .body(Body::from(rpc_body("ping", json!({})).to_string()))
            .unwrap(),
    )
    .await;
    assert_api_error(&bad_version, StatusCode::BAD_REQUEST, "BAD_REQUEST");
    let good_version = post_raw(
        &p.app,
        mcp_req(&p.id, Some(&key))
            .header("mcp-protocol-version", "2025-06-18")
            .body(Body::from(rpc_body("ping", json!({})).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(
        good_version.status,
        StatusCode::OK,
        "{}",
        good_version.text()
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct02_oauth_discovery_is_404_json_not_spa() {
    let p = live_setup(|_| {}).await;
    for path in [
        "/.well-known/oauth-protected-resource".to_string(),
        format!("/.well-known/oauth-protected-resource/mcp/{}", p.id),
        "/.well-known/oauth-authorization-server".to_string(),
    ] {
        let r = send(&p.app.router, get(&path)).await;
        assert_api_error(&r, StatusCode::NOT_FOUND, "NOT_FOUND");
        assert!(!r.text().contains(INDEX_MARKER), "{path}");
    }
    let unauth = post_raw(
        &p.app,
        mcp_req(&p.id, None)
            .body(Body::from(rpc_body("ping", json!({})).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(unauth.header("cache-control").as_deref(), Some("no-store"));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_initialize_negotiates_version_and_ping() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "read").await;
    let init = |v: &str| json!({ "protocolVersion": v, "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } });
    for v in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"] {
        let r = rpc(&p, &key, "initialize", init(v)).await;
        assert_eq!(r["result"]["protocolVersion"], v, "{r}");
    }
    let r = rpc(&p, &key, "initialize", init("1999-01-01")).await;
    let result = &r["result"];
    assert_eq!(result["protocolVersion"], "2025-11-25", "{r}");
    assert!(result["capabilities"]["tools"].is_object(), "{r}");
    assert_eq!(result["serverInfo"]["name"], "spec-app", "{r}");
    assert!(result["serverInfo"]["version"].is_string(), "{r}");
    assert!(
        result["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("baseHash")),
        "{r}"
    );
    assert_eq!(rpc(&p, &key, "ping", json!({})).await["result"], json!({}));
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_tools_list_matches_contract_and_scope() {
    let p = live_setup(|_| {}).await;
    let full = make_key(&p, "full").await;
    let read_only = make_key(&p, "read").await;
    let contract: Value = serde_json::from_str(TOOLS).unwrap();
    let contract = contract["tools"].as_array().unwrap();

    let listed = rpc(&p, &full, "tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    let mut expected: Vec<&str> = contract
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    expected.sort();
    assert_eq!(names, expected);
    assert_eq!(names.len(), 11);
    for c in contract {
        let t = tools.iter().find(|t| t["name"] == c["name"]).expect("도구");
        assert_eq!(t["inputSchema"], c["inputSchema"], "{}", c["name"]);
        assert!(
            t["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{t}"
        );
        let read_hint = t["annotations"]["readOnlyHint"] == true;
        assert_eq!(read_hint, c["readOnly"] == true, "{t}");
    }

    let listed = rpc(&p, &read_only, "tools/list", json!({})).await;
    let mut names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, READ_TOOLS);
    let read_contract: Vec<&str> = contract
        .iter()
        .filter(|t| t["readOnly"] == true)
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let mut read_contract = read_contract;
    read_contract.sort();
    assert_eq!(read_contract, READ_TOOLS);
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_read_tools_follow_head_when_nothing_is_edited() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "read").await;

    let tree = ok(&p, &key, "list_docs", json!({})).await;
    let names: Vec<&str> = tree
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["결제", "비공개", "수업", "개요.md"],
        "폴더 먼저, 이름순"
    );
    let refund = &tree[0]["children"][0];
    assert_eq!(refund["kind"], "doc");
    assert_eq!(refund["path"], REFUND);
    assert_eq!(refund["id"], REFUND_ID);
    assert_eq!(refund["title"], "환불");
    assert_eq!(refund["metaError"], false);
    assert_eq!(tree[0]["kind"], "folder");
    assert_eq!(tree[0]["prefix"], "PAY");

    let doc = read(&p, &key, REFUND).await;
    assert_eq!(doc["path"], REFUND);
    assert_eq!(doc["meta"]["id"], REFUND_ID);
    assert_eq!(doc["meta"]["status"], "draft");
    assert_eq!(doc["body"], "\n환불 규칙\n");
    assert_eq!(doc["metaError"], Value::Null);
    assert_eq!(doc["hash"], json!(head_hash(&p, "docs/결제/환불.md")));

    let hits = ok(&p, &key, "search_docs", json!({ "query": "환불" })).await;
    assert_eq!(hits[0]["path"], REFUND, "{hits}");
    assert_eq!(
        hits[0]["matches"][0],
        json!({ "line": 2, "text": "환불 규칙" })
    );
    let limited = ok(
        &p,
        &key,
        "search_docs",
        json!({ "query": "draft", "limit": 0 }),
    )
    .await;
    assert_eq!(limited, json!([]));
    assert_eq!(
        tool_error(&p, &key, "search_docs", json!({ "query": "  " })).await,
        "NAME_INVALID"
    );

    let status = ok(&p, &key, "get_status", json!({})).await;
    assert_eq!(status, json!({ "hasChanges": false, "changedDocs": [] }));

    for path in ["결제/없음.md", "결제", "../밖.md", ""] {
        assert_eq!(
            tool_error(&p, &key, "read_doc", json!({ "path": path })).await,
            "NOT_FOUND",
            "{path}"
        );
    }
    let bad_args = rpc(
        &p,
        &key,
        "tools/call",
        json!({ "name": "read_doc", "arguments": {} }),
    )
    .await;
    assert_eq!(bad_args["error"]["code"], -32602, "{bad_args}");
    let no_tool = rpc(
        &p,
        &key,
        "tools/call",
        json!({ "name": "nope", "arguments": {} }),
    )
    .await;
    assert_eq!(no_tool["error"]["code"], -32602, "{no_tool}");
    assert!(
        doc_state(&p, REFUND_ID).await.is_none(),
        "읽기는 방·행을 만들지 않음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_read_only_key_cannot_write() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "read").await;
    let doc = read(&p, &key, REFUND).await;
    let head = p.head();
    let calls = [
        ("update_doc", update_args(&doc, "바꿈\n")),
        (
            "create_doc",
            json!({ "folderPath": "결제", "title": "새 문서" }),
        ),
        (
            "create_folder",
            json!({ "parentPath": "", "name": "새 폴더", "prefix": "NEW" }),
        ),
        (
            "rename_entry",
            json!({ "path": REFUND, "newName": "새 이름" }),
        ),
        (
            "move_doc",
            json!({ "path": REFUND, "targetFolderPath": "수업" }),
        ),
        ("delete_entry", json!({ "path": REFUND })),
        ("record_changes", json!({ "reason": "기록" })),
    ];
    for (name, args) in calls {
        assert_eq!(
            tool_error(&p, &key, name, args).await,
            "FORBIDDEN",
            "{name}"
        );
    }
    assert_eq!(p.head(), head, "아무것도 바뀌지 않음");
    assert!(doc_state(&p, REFUND_ID).await.is_none());
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_update_doc_goes_live_without_duplicating_body() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let reader = make_key(&p, "read").await;
    let doc = read(&p, &key, REFUND).await;
    let mut meta = doc["meta"].clone();
    meta["status"] = json!("review");
    meta["features"] = json!(["결제"]);
    let args = json!({
        "path": REFUND, "baseHash": doc["hash"], "body": "환불 규칙\n\nAI가 더한 문단\n", "meta": meta
    });
    let done = ok(&p, &key, "update_doc", args).await;
    assert_eq!(done["written"], true, "{done}");

    let after = read(&p, &reader, REFUND).await;
    assert_eq!(after["hash"], done["hash"], "결과 hash = 다시 읽은 hash");
    let body = after["body"].as_str().unwrap();
    assert_eq!(
        body.matches("환불 규칙").count(),
        1,
        "본문이 2번 들어가지 않음: {body}"
    );
    assert!(body.contains("AI가 더한 문단"), "{body}");
    assert_eq!(after["meta"]["status"], "review");
    assert_eq!(after["meta"]["features"], json!(["결제"]));
    assert_eq!(after["meta"]["id"], REFUND_ID);
    assert_ne!(after["hash"], json!(head_hash(&p, "docs/결제/환불.md")));

    let status = ok(&p, &reader, "get_status", json!({})).await;
    assert_eq!(status["hasChanges"], true);
    assert_eq!(
        status["changedDocs"],
        json!([{ "path": REFUND, "title": "환불" }])
    );
    let hits = ok(&p, &reader, "search_docs", json!({ "query": "AI가 더한" })).await;
    assert_eq!(hits[0]["path"], REFUND, "검색도 실시간 기준: {hits}");

    assert!(
        p.app.state.hub.loaded_room(&p.id, REFUND_ID).is_none(),
        "MCP만 연 방은 적용 뒤 내림"
    );
    assert_eq!(p.app.state.hub.room_count(), 0);
    let (edit, recorded) = doc_state(&p, REFUND_ID).await.expect("저장된 행");
    assert!(edit > recorded, "저장했고 기록 전: {edit} {recorded}");

    let same = ok(&p, &key, "update_doc", update_args(&after, body)).await;
    assert_eq!(same["written"], false, "{same}");
    assert_eq!(same["hash"], after["hash"]);
    assert_eq!(
        doc_state(&p, REFUND_ID).await,
        Some((edit, recorded)),
        "seq 변화 없음"
    );

    assert_eq!(
        tool_error(&p, &key, "update_doc", update_args(&doc, "옛 hash\n")).await,
        "CONFLICT"
    );
    let mut stale = update_args(&after, "x\n");
    stale["baseHash"] = json!("0".repeat(64));
    assert_eq!(tool_error(&p, &key, "update_doc", stale).await, "CONFLICT");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_update_doc_input_errors() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let doc = read(&p, &key, REFUND).await;

    assert_eq!(
        tool_error(
            &p,
            &key,
            "update_doc",
            update_args(&doc, "<div>상자</div>\n")
        )
        .await,
        "UNSUPPORTED"
    );
    let mut long = update_args(&doc, "본문\n");
    long["meta"]["version"] = json!("v".repeat(1001));
    assert_eq!(
        tool_error(&p, &key, "update_doc", long).await,
        "INVALID_INPUT"
    );
    let mut many = update_args(&doc, "본문\n");
    many["meta"]["qa"] = json!((0..101).map(|i| format!("TC-{i}")).collect::<Vec<_>>());
    assert_eq!(
        tool_error(&p, &key, "update_doc", many).await,
        "INVALID_INPUT"
    );
    let mut missing = update_args(&doc, "본문\n");
    missing["path"] = json!("결제/없음.md");
    assert_eq!(
        tool_error(&p, &key, "update_doc", missing).await,
        "NOT_FOUND"
    );
    let bad_status = rpc(
        &p,
        &key,
        "tools/call",
        json!({ "name": "update_doc", "arguments": {
            "path": REFUND, "baseHash": doc["hash"], "body": "x",
            "meta": { "id": "PAY-1", "title": "환불", "status": "done", "version": "", "features": [], "related": [], "qa": [] }
        } }),
    )
    .await;
    assert_eq!(bad_status["error"]["code"], -32602, "{bad_status}");
    assert!(
        doc_state(&p, REFUND_ID).await.is_none(),
        "입력 오류는 방을 열지 않음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_write_tools_reject_dev_refs() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let doc = read(&p, &key, REFUND).await;
    let head = p.head();

    let mut meta_ref = update_args(&doc, "본문\n");
    meta_ref["meta"]["features"] = json!(["d03e23b 반영"]);
    let rejected = [
        ("update_doc", update_args(&doc, "PR #12에서 바꿈\n")),
        ("update_doc", meta_ref),
        (
            "create_doc",
            json!({ "folderPath": "", "title": "이슈 #3" }),
        ),
        (
            "create_folder",
            json!({ "parentPath": "", "name": "PR 4", "prefix": "PRF" }),
        ),
        (
            "rename_entry",
            json!({ "path": REFUND, "newName": "1a2b3c4 정리" }),
        ),
        (
            "record_changes",
            json!({ "reason": "https://github.com/o/r/pull/5 반영" }),
        ),
    ];
    for (name, args) in rejected {
        assert_eq!(
            tool_error(&p, &key, name, args).await,
            "INVALID_INPUT",
            "{name}"
        );
    }

    assert_eq!(p.head(), head, "거부한 요청은 기록하지 않음");
    assert!(
        doc_state(&p, REFUND_ID).await.is_none(),
        "거부한 요청은 방을 열지 않음"
    );
    assert_eq!(
        tool_error(
            &p,
            &key,
            "update_doc",
            update_args(&doc, "<div>PR #12</div>\n")
        )
        .await,
        "INVALID_INPUT",
        "Markdown 검사보다 먼저 거부"
    );

    // 기록할 편집이 있어도 사유가 틀리면 기록하지 않는다.
    ok(&p, &key, "update_doc", update_args(&doc, "기획 본문\n")).await;
    let pending = doc_state(&p, REFUND_ID).await;
    assert_eq!(
        tool_error(&p, &key, "record_changes", json!({ "reason": "PR 9 반영" })).await,
        "INVALID_INPUT"
    );
    assert_eq!(p.head(), head);
    assert_eq!(doc_state(&p, REFUND_ID).await, pending);
    let init = rpc(
        &p,
        &key,
        "initialize",
        json!({ "protocolVersion": "2025-11-25" }),
    )
    .await;
    assert!(
        init["result"]["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("planning content only")),
        "{init}"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_write_tools_record_with_key_author() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;

    let folder = ok(
        &p,
        &key,
        "create_folder",
        json!({ "parentPath": "", "name": "정책", "prefix": "POL" }),
    )
    .await;
    assert_eq!(folder["path"], "정책");
    let made = ok(
        &p,
        &key,
        "create_doc",
        json!({ "folderPath": "정책", "title": "보존" }),
    )
    .await;
    assert_eq!(made["path"], "정책/보존.md");
    assert_eq!(made["id"], "POL-001");
    let c = p.commit(p.head());
    assert_eq!(c.author_name, "full 봇 (AI)");
    assert!(
        c.author_email.ends_with("@keys.invalid"),
        "{}",
        c.author_email
    );

    let renamed = ok(
        &p,
        &key,
        "rename_entry",
        json!({ "path": "정책/보존.md", "newName": "보관" }),
    )
    .await;
    assert_eq!(renamed["path"], "정책/보관.md");
    let moved = ok(
        &p,
        &key,
        "move_doc",
        json!({ "path": "정책/보관.md", "targetFolderPath": "수업" }),
    )
    .await;
    assert_eq!(moved["path"], "수업/보관.md");
    assert_eq!(
        tool_error(
            &p,
            &key,
            "create_doc",
            json!({ "folderPath": "수업", "title": "보관" })
        )
        .await,
        "PATH_EXISTS"
    );
    assert_eq!(
        tool_error(&p, &key, "delete_entry", json!({ "path": "없는/곳.md" })).await,
        "NOT_FOUND"
    );
    let deleted = ok(&p, &key, "delete_entry", json!({ "path": "수업/보관.md" })).await;
    assert_eq!(deleted["path"], "수업/보관.md");

    assert_eq!(
        tool_error(&p, &key, "record_changes", json!({ "reason": "아무것도" })).await,
        "NO_CHANGES"
    );
    let doc = read(&p, &key, REFUND).await;
    ok(
        &p,
        &key,
        "update_doc",
        update_args(&doc, "AI가 고친 본문\n"),
    )
    .await;
    assert_eq!(
        tool_error(&p, &key, "record_changes", json!({ "reason": "  " })).await,
        "REASON_EMPTY"
    );
    let recorded = ok(&p, &key, "record_changes", json!({ "reason": "AI 정리" })).await;
    assert_eq!(recorded["fileCount"], 1, "{recorded}");
    let head = p.head();
    assert_eq!(recorded["commitId"], json!(head.to_string()));
    let c = p.commit(head);
    assert!(c.message.starts_with("AI 정리"), "{}", c.message);
    assert_eq!(c.author_name, "full 봇 (AI)");
    assert!(
        p.text_at(head, "docs/결제/환불.md")
            .unwrap()
            .contains("AI가 고친 본문")
    );
    assert_eq!(
        ok(&p, &key, "get_status", json!({})).await["hasChanges"],
        false
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_live_disabled_blocks_write_tools() {
    let p = live_setup(|c| c.live_enabled = false).await;
    let key = make_key(&p, "full").await;
    let doc = read(&p, &key, REFUND).await;
    assert_eq!(
        tool_error(&p, &key, "update_doc", update_args(&doc, "x\n")).await,
        "UNAVAILABLE"
    );
    assert_eq!(
        tool_error(
            &p,
            &key,
            "create_doc",
            json!({ "folderPath": "", "title": "a" })
        )
        .await,
        "UNAVAILABLE"
    );
    assert_eq!(
        tool_error(&p, &key, "record_changes", json!({ "reason": "r" })).await,
        "UNAVAILABLE"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_clean_row_reads_head_and_dirty_row_reads_live_state() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.close().await;
    assert_eq!(doc_state(&p, REFUND_ID).await, Some((0, 0)), "편집 없는 행");
    let clean = read(&p, &key, REFUND).await;
    assert_eq!(clean["hash"], json!(head_hash(&p, "docs/결제/환불.md")));

    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.edit_saved(REFUND_ID, "사람의 문단").await;
    a.close().await;
    // Why: 새 서버 상태는 메모리 방이 없어 DB 행만 남은 경우다.
    let fresh = p.restart(|_| {});
    assert!(fresh.app.state.hub.loaded_room(&p.id, REFUND_ID).is_none());
    let dirty = read(&fresh, &key, REFUND).await;
    assert!(
        dirty["body"].as_str().unwrap().contains("사람의 문단"),
        "{dirty}"
    );
    assert_ne!(dirty["hash"], clean["hash"]);
    let status = ok(&fresh, &key, "get_status", json!({})).await;
    assert_eq!(status["changedDocs"][0]["path"], REFUND, "{status}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_read_uses_room_without_saving() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "read").await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    let from = a.mark();
    let seq = a.edit(REFUND_ID, "저장 전 문단").await;
    assert!(a.wait_ack(from, REFUND_ID, seq).await);

    let doc = read(&p, &key, REFUND).await;
    assert!(
        doc["body"].as_str().unwrap().contains("저장 전 문단"),
        "{doc}"
    );
    assert_eq!(
        doc_state(&p, REFUND_ID).await,
        Some((0, 0)),
        "읽기가 DB 저장을 일으키지 않음"
    );
    assert!(
        a.frames[from..]
            .iter()
            .all(|f| !is_kind(f, FrameKind::Saved, REFUND_ID)),
        "읽기가 saved를 보내지 않음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_update_during_record_keeps_human_edit() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.edit_saved(REFUND_ID, "사람의 문단").await;
    let doc = read(&p, &key, REFUND).await;
    let body = format!("{}\nAI의 문단\n", doc["body"].as_str().unwrap());

    let (recorded, updated) = tokio::join!(
        p.records(&p.owner, "사람 기록"),
        call(&p, &key, "update_doc", update_args(&doc, &body))
    );
    assert_eq!(recorded.status, StatusCode::CREATED, "{}", recorded.text());
    assert!(!updated.is_error, "{}", updated.value);
    assert_eq!(updated.value["written"], true);

    let both = |m: &str| m.contains("사람의 문단") && m.contains("AI의 문단");
    assert!(
        a.wait_doc(REFUND_ID, WAIT, both).await,
        "{}",
        a.markdown(REFUND_ID)
    );
    let now = read(&p, &key, REFUND).await;
    let text = now["body"].as_str().unwrap();
    assert!(both(text), "{text}");
    assert_eq!(text.matches("사람의 문단").count(), 1, "{text}");
    let head_text = p.text_at(p.head(), "docs/결제/환불.md").unwrap();
    assert!(head_text.contains("사람의 문단"), "{head_text}");
    assert!(
        p.app.state.hub.loaded_room(&p.id, REFUND_ID).is_some(),
        "연결이 있는 방은 내리지 않음"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_update_that_cannot_be_saved_is_conflict() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let server = p.serve().await;
    let mut a = connect(&server, &p.id, &p.owner).await;
    a.join(REFUND_ID).await;
    a.close().await;
    let room = p
        .app
        .state
        .hub
        .loaded_room(&p.id, REFUND_ID)
        .expect("연결이 나간 뒤에도 방은 남음");
    let deadline = std::time::Instant::now() + WAIT;
    while room.member_count() > 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(room.member_count(), 0);
    // Why: 다른 서버가 행을 새로 만든 경우처럼 gen을 바꿔 방의 저장이 갈 곳을 잃게 한다.
    sqlx::query(
        "UPDATE doc_states SET gen = gen_random_uuid() WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(&p.id)
    .bind(REFUND_ID)
    .execute(&p.app.pool)
    .await
    .unwrap();

    let doc = read(&p, &key, REFUND).await;
    assert_eq!(
        tool_error(
            &p,
            &key,
            "update_doc",
            update_args(&doc, "저장 못 할 문단\n")
        )
        .await,
        "CONFLICT"
    );
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_concurrent_updates_do_not_fail_internally() {
    let p = live_setup(|_| {}).await;
    let key = make_key(&p, "full").await;
    let refund = read(&p, &key, REFUND).await;
    let guide = read(&p, &key, "수업/안내.md").await;
    let (a, b, c) = tokio::join!(
        call(&p, &key, "update_doc", update_args(&refund, "환불 A\n")),
        call(&p, &key, "update_doc", update_args(&refund, "환불 B\n")),
        call(&p, &key, "update_doc", update_args(&guide, "안내 C\n")),
    );
    let codes: Vec<String> = [&a, &b]
        .iter()
        .map(|o| {
            if o.is_error {
                o.value["code"].as_str().unwrap().to_string()
            } else {
                "OK".to_string()
            }
        })
        .collect();
    let mut sorted = codes.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        ["CONFLICT", "OK"],
        "같은 hash로 둘 중 하나만: {codes:?}"
    );
    assert!(!c.is_error, "{}", c.value);
    assert_eq!(p.app.state.hub.room_count(), 0, "MCP만 연 방은 모두 내림");
    let body = read(&p, &key, REFUND).await["body"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(body == "\n환불 A\n" || body == "\n환불 B\n", "{body}");
}

#[tokio::test]
#[ignore = "TEST_DATABASE_URL 필요"]
async fn ct03_too_large_update_is_rejected() {
    let p = live_setup(|c: &mut Config| c.doc_max_bytes = 2000).await;
    let key = make_key(&p, "full").await;
    let doc = read(&p, &key, REFUND).await;
    assert_eq!(
        tool_error(
            &p,
            &key,
            "update_doc",
            update_args(&doc, &"긴 글 ".repeat(1000))
        )
        .await,
        "TOO_LARGE"
    );
    assert_eq!(read(&p, &key, REFUND).await["hash"], doc["hash"]);
}
