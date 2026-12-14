use std::fs;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, ConnectionError};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde_json::{Value, json};
use spec_app_connect::{Client, ClientError};
use spec_core::ErrorCode;
use spec_remote_proto::{
    ALPN, AccessKey, AuthRequest, AuthResponse, ConnectionInfo, FrameError, MAX_AUTH_BYTES, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES,
    Network, Scope, close, read_frame, write_frame,
};

use super::identity::MemoryStore;
use super::keys::{self, REMOTE_FILE, RemoteConfig};
use super::{CreatedAccessKey, RemoteOptions, RemoteState, RemoteStatus};
use crate::mcp::tests::{Setup, TOOL_NAMES, setup};

fn options() -> RemoteOptions {
    RemoteOptions {
        network: Network::Local,
        auth_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(600),
        write_timeout: Duration::from_secs(60),
    }
}

fn state_with(s: &Setup, options: RemoteOptions) -> RemoteState {
    RemoteState::new(s.deps.clone(), s.dir.path().join("app-config"), Arc::new(MemoryStore::default()), options)
}

async fn enabled_with(s: &Setup, options: RemoteOptions) -> RemoteState {
    let state = state_with(s, options);
    let status = state.set_enabled(true).await.unwrap();
    assert!(status.running && status.error.is_none(), "{status:?}");
    state
}

async fn enabled(s: &Setup) -> RemoteState {
    enabled_with(s, options()).await
}

async fn create(state: &RemoteState, name: &str, scope: Scope) -> CreatedAccessKey {
    state.create_access_key(name.into(), scope).await.unwrap()
}

async fn local_endpoint() -> Endpoint {
    Network::Local.builder().bind().await.unwrap()
}

async fn client_on(state: &RemoteState, endpoint: Endpoint, connection: &str) -> Client {
    Client::new(endpoint, ConnectionInfo::decode(connection).unwrap(), state.local_addr().await)
        .with_connect_timeout(Duration::from_secs(3))
}

async fn client(state: &RemoteState, connection: &str) -> Client {
    client_on(state, local_endpoint().await, connection).await
}

fn wrong_key(connection: &str) -> String {
    let info = ConnectionInfo::decode(connection).unwrap();
    ConnectionInfo { endpoint_id: info.endpoint_id, access_key: AccessKey::generate() }.encode()
}

async fn call(c: &Client, method: &str, params: Value) -> Result<Value, ClientError> {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
    Ok(serde_json::from_slice(&c.request(body.as_bytes()).await?.expect("요청에는 응답이 있다")).unwrap())
}

fn tool_names(response: &Value) -> Vec<String> {
    let mut names: Vec<String> =
        response["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    names
}

// Why: 연결 프로그램을 거치지 않고 전송 형식을 직접 다뤄 인증 순서·크기 제한을 확인한다.
async fn raw_connect(state: &RemoteState) -> Result<(Endpoint, Connection), String> {
    let endpoint = local_endpoint().await;
    let id: EndpointId = state.status().await.endpoint_id.unwrap().parse().unwrap();
    let addr = EndpointAddr::new(id).with_ip_addr(state.local_addr().await.unwrap());
    let conn = tokio::time::timeout(Duration::from_secs(3), endpoint.connect(addr, ALPN))
        .await
        .map_err(|_| "시간 초과".to_string())?
        .map_err(|e| e.to_string())?;
    Ok((endpoint, conn))
}

async fn try_auth(conn: &Connection, key: &AccessKey) -> Result<AuthResponse, FrameError> {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &serde_json::to_vec(&AuthRequest { key: key.to_text() }).unwrap()).await.unwrap();
    Ok(serde_json::from_slice(&read_frame(&mut recv, MAX_AUTH_BYTES).await?).unwrap())
}

async fn raw_auth(conn: &Connection, key: &AccessKey) -> AuthResponse {
    try_auth(conn, key).await.unwrap()
}

fn access_key(created: &CreatedAccessKey) -> AccessKey {
    ConnectionInfo::decode(&created.connection_string).unwrap().access_key
}

async fn closed_code(conn: &Connection) -> Option<u32> {
    match tokio::time::timeout(Duration::from_secs(5), conn.closed()).await {
        Ok(ConnectionError::ApplicationClosed(reason)) => u32::try_from(reason.error_code.into_inner()).ok(),
        _ => None,
    }
}

fn saved(s: &Setup) -> Option<Value> {
    fs::read(s.dir.path().join("app-config").join(REMOTE_FILE)).ok().map(|b| serde_json::from_slice(&b).unwrap())
}

async fn eventually<F: Fn() -> bool>(check: F) -> bool {
    for _ in 0..100 {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_is_off_by_default_and_status_serializes_camel_case() {
    let s = setup(true);
    let state = state_with(&s, options());

    let status = state.status().await;

    assert_eq!(status, RemoteStatus { enabled: false, running: false, endpoint_id: None, error: None, keys: vec![], connections: 0 });
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        json!({ "enabled": false, "running": false, "endpointId": null, "error": null, "keys": [], "connections": 0 })
    );
    assert_eq!(saved(&s), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_full_key_sees_eleven_tools_and_its_writes_notify_the_screen() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let c = client(&state, &created.connection_string).await;

    let init = call(
        &c,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    )
    .await
    .unwrap();
    let listed = call(&c, "tools/list", json!({})).await.unwrap();
    let made = call(&c, "tools/call", json!({ "name": "create_doc", "arguments": { "folderPath": "", "title": "원격" } })).await.unwrap();

    assert_eq!(init["result"]["serverInfo"]["name"], "spec-app");
    assert_eq!(tool_names(&listed), TOOL_NAMES);
    assert_eq!(made["result"]["isError"], false, "{made}");
    assert!(s.root.join("docs").join("원격.md").is_file());
    assert_eq!(s.events.lock().unwrap().clone(), vec![vec!["원격.md".to_string()]]);
    let status = state.status().await;
    assert_eq!(status.connections, 1);
    assert_eq!((status.keys[0].id.as_str(), status.keys[0].scope), (created.key.id.as_str(), Scope::Full));
    assert!(status.keys[0].last_used_at.is_some());
    assert_eq!(created.key.last_used_at, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_read_key_sees_four_tools_and_cannot_update_a_doc() {
    let s = setup(true);
    let state = enabled(&s).await;
    let full = client(&state, &create(&state, "전체", Scope::Full).await.connection_string).await;
    call(&full, "tools/call", json!({ "name": "create_doc", "arguments": { "folderPath": "", "title": "개요" } })).await.unwrap();
    let read = client(&state, &create(&state, "읽기", Scope::Read).await.connection_string).await;
    let before = fs::read(s.root.join("docs").join("개요.md")).unwrap();

    let listed = call(&read, "tools/list", json!({})).await.unwrap();
    let doc = call(&read, "tools/call", json!({ "name": "read_doc", "arguments": { "path": "개요.md" } })).await.unwrap();
    let doc: Value = serde_json::from_str(doc["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let update = call(
        &read,
        "tools/call",
        json!({ "name": "update_doc", "arguments": { "path": "개요.md", "baseHash": doc["hash"], "body": "원격 변경\n", "meta": doc["meta"] } }),
    )
    .await
    .unwrap();

    assert_eq!(tool_names(&listed), ["get_status", "list_docs", "read_doc", "search_docs"]);
    assert!(update["error"].is_object() && update.get("result").is_none(), "{update}");
    assert_eq!(fs::read(s.root.join("docs").join("개요.md")).unwrap(), before);
    assert_eq!(s.events.lock().unwrap().len(), 1, "생성 알림만 있어야 한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_wrong_key_is_rejected() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;

    let err = call(&client(&state, &wrong_key(&created.connection_string)).await, "tools/list", json!({})).await.unwrap_err();

    assert_eq!(err, ClientError::AuthRejected);
    assert_eq!(state.status().await.connections, 0);
    assert_eq!(state.status().await.keys[0].last_used_at, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_five_failures_block_that_peer_but_not_others() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let attacker = local_endpoint().await;
    let wrong = client_on(&state, attacker.clone(), &wrong_key(&created.connection_string)).await;

    for i in 0..5 {
        assert_eq!(call(&wrong, "tools/list", json!({})).await.unwrap_err(), ClientError::AuthRejected, "{i}");
    }
    let blocked = call(&wrong, "tools/list", json!({})).await.unwrap_err();
    let right_from_same_peer = client_on(&state, attacker, &created.connection_string).await;
    let same_peer = call(&right_from_same_peer, "tools/list", json!({})).await.unwrap_err();
    let other_peer = call(&client(&state, &created.connection_string).await, "tools/list", json!({})).await.unwrap();

    assert_eq!(blocked, ClientError::Blocked);
    assert_eq!(same_peer, ClientError::Blocked, "차단된 상대는 맞는 key여도 거부한다");
    assert_eq!(tool_names(&other_peer).len(), TOOL_NAMES.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_deleting_a_key_closes_its_connection_and_refuses_it_later() {
    let s = setup(true);
    let state = enabled(&s).await;
    let doomed = create(&state, "잃어버린 노트북", Scope::Full).await;
    let kept = create(&state, "집 PC", Scope::Read).await;
    let (_ep, conn) = raw_connect(&state).await.unwrap();
    assert!(raw_auth(&conn, &ConnectionInfo::decode(&doomed.connection_string).unwrap().access_key).await.ok);
    let kept_client = client(&state, &kept.connection_string).await;
    call(&kept_client, "tools/list", json!({})).await.unwrap();
    assert_eq!(state.status().await.connections, 2);

    let status = state.delete_access_key(&doomed.key.id).await.unwrap();

    assert_eq!(closed_code(&conn).await, Some(close::KEY_REVOKED));
    assert_eq!(status.keys.iter().map(|k| k.id.as_str()).collect::<Vec<_>>(), [kept.key.id.as_str()]);
    assert!(eventually(|| state.connection_count() == 1).await);
    call(&kept_client, "tools/list", json!({})).await.unwrap();
    let again = call(&client(&state, &doomed.connection_string).await, "tools/list", json!({})).await.unwrap_err();
    assert_eq!(again, ClientError::AuthRejected);
    let file = fs::read_to_string(s.dir.path().join("app-config").join(REMOTE_FILE)).unwrap();
    assert!(!file.contains(&doomed.key.id), "{file}");
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_request_before_auth_is_rejected() {
    let s = setup(true);
    let state = enabled_with(&s, RemoteOptions { auth_timeout: Duration::from_secs(2), ..options() }).await;
    create(&state, "노트북", Scope::Full).await;
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string();

    let (_ep1, first_is_request) = raw_connect(&state).await.unwrap();
    let (mut send, mut recv) = first_is_request.open_bi().await.unwrap();
    write_frame(&mut send, request.as_bytes()).await.unwrap();
    let reply = read_frame(&mut recv, MAX_REQUEST_BYTES).await;

    let (_ep2, second_stream_first) = raw_connect(&state).await.unwrap();
    let (_auth_send, _auth_recv) = second_stream_first.open_bi().await.unwrap();
    let second = tokio::time::timeout(Duration::from_millis(300), second_stream_first.open_bi()).await;

    assert!(reply.is_err(), "인증 전 요청에 응답하면 안 된다");
    assert!(second.is_err(), "인증 전에는 두 번째 스트림을 열 수 없어야 한다");
    assert_eq!(closed_code(&first_is_request).await, Some(close::PROTOCOL));
    assert_eq!(closed_code(&second_stream_first).await, Some(close::PROTOCOL));
    assert_eq!(state.status().await.connections, 0);
    assert_eq!(state.status().await.keys[0].last_used_at, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_allows_several_streams_at_once_after_auth() {
    let s = setup(true);
    let state = enabled(&s).await;
    let key = access_key(&create(&state, "노트북", Scope::Full).await);
    let (_ep, conn) = raw_connect(&state).await.unwrap();
    assert!(raw_auth(&conn, &key).await.ok);

    let mut opened = Vec::new();
    while let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_millis(300), conn.open_bi()).await {
        opened.push(stream);
        assert!(opened.len() <= 8, "동시 스트림은 8개를 넘을 수 없어야 한다");
    }

    // Why: 인증 스트림이 아직 자리를 차지하고, QUIC은 한도를 조금씩 늘려 알리므로 정확히 8개가 아닐 수 있다.
    assert!(opened.len() >= 2, "인증 뒤에는 스트림을 여러 개 함께 열 수 있어야 한다: {}", opened.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_does_not_accept_datagrams() {
    let s = setup(true);
    let state = enabled(&s).await;

    let (_ep, conn) = raw_connect(&state).await.unwrap();

    assert_eq!(conn.max_datagram_size(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_request_over_four_mib_closes_the_connection_without_reading_it() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let (_ep, conn) = raw_connect(&state).await.unwrap();
    assert!(raw_auth(&conn, &ConnectionInfo::decode(&created.connection_string).unwrap().access_key).await.ok);

    let (mut send, _recv) = conn.open_bi().await.unwrap();
    send.write_all(&u32::try_from(MAX_REQUEST_BYTES + 1).unwrap().to_be_bytes()).await.unwrap();

    assert_eq!(closed_code(&conn).await, Some(close::TOO_LARGE));
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_auth_must_arrive_in_time() {
    let s = setup(true);
    let state = enabled_with(&s, RemoteOptions { auth_timeout: Duration::from_millis(300), ..options() }).await;
    let (_ep, conn) = raw_connect(&state).await.unwrap();

    assert_eq!(closed_code(&conn).await, Some(close::PROTOCOL));
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_idle_connection_is_closed_and_client_reconnects() {
    let s = setup(true);
    let state = enabled_with(&s, RemoteOptions { idle_timeout: Duration::from_millis(300), ..options() }).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let (_ep, conn) = raw_connect(&state).await.unwrap();
    assert!(raw_auth(&conn, &ConnectionInfo::decode(&created.connection_string).unwrap().access_key).await.ok);
    let c = client(&state, &created.connection_string).await;
    call(&c, "tools/list", json!({})).await.unwrap();

    assert_eq!(closed_code(&conn).await, Some(close::IDLE));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(call(&c, "tools/list", json!({})).await.is_ok(), "유휴로 끊긴 뒤 다음 요청에서 다시 연결한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_allows_four_connections_at_once() {
    let s = setup(true);
    let state = enabled(&s).await;
    let keys = [access_key(&create(&state, "노트북", Scope::Full).await), access_key(&create(&state, "집 PC", Scope::Full).await)];
    let mut open = Vec::new();
    for i in 0..4 {
        let (ep, conn) = raw_connect(&state).await.unwrap();
        assert!(raw_auth(&conn, &keys[i % 2]).await.ok);
        open.push((ep, conn));
    }

    let fifth = raw_connect(&state).await;
    let (_ep, first) = open.remove(0);
    first.close(0u32.into(), b"");
    assert!(eventually(|| state.connection_count() == 3).await);
    let after_close = raw_connect(&state).await;

    assert!(fifth.is_err(), "다섯 번째 연결은 받지 않아야 한다");
    assert!(after_close.is_ok(), "{:?}", after_close.err());
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_unauthenticated_connections_do_not_take_the_place_of_a_right_key() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let mut waiting = Vec::new();
    for _ in 0..4 {
        waiting.push(raw_connect(&state).await.unwrap());
    }

    let listed = call(&client(&state, &created.connection_string).await, "tools/list", json!({})).await;

    assert!(listed.is_ok(), "{:?}", listed.err());
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_one_key_holds_at_most_two_connections() {
    let s = setup(true);
    let state = enabled(&s).await;
    let laptop = access_key(&create(&state, "노트북", Scope::Full).await);
    let home = access_key(&create(&state, "집 PC", Scope::Read).await);
    let mut open = Vec::new();
    for _ in 0..2 {
        let (ep, conn) = raw_connect(&state).await.unwrap();
        assert!(raw_auth(&conn, &laptop).await.ok);
        open.push((ep, conn));
    }

    let (_ep3, third) = raw_connect(&state).await.unwrap();
    let third_auth = try_auth(&third, &laptop).await;
    let (_ep4, other) = raw_connect(&state).await.unwrap();
    let other_auth = raw_auth(&other, &home).await;

    assert!(third_auth.is_err(), "같은 key의 세 번째 연결은 받지 않아야 한다");
    assert_eq!(closed_code(&third).await, Some(close::BUSY));
    assert!(other_auth.ok, "다른 key는 연결할 수 있어야 한다");
    assert_eq!(state.status().await.connections, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_failures_from_many_peers_do_not_block_a_right_key() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let wrong = wrong_key(&created.connection_string);

    for peer in 0..7 {
        let c = client(&state, &wrong).await;
        for i in 0..5 {
            assert_eq!(call(&c, "tools/list", json!({})).await.unwrap_err(), ClientError::AuthRejected, "{peer} {i}");
        }
    }
    let listed = call(&client(&state, &created.connection_string).await, "tools/list", json!({})).await;

    assert!(listed.is_ok(), "실패가 30번을 넘어도 맞는 key는 연결해야 한다: {:?}", listed.err());
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_response_not_read_in_time_is_dropped() {
    let s = setup(true);
    let state = enabled_with(&s, RemoteOptions { write_timeout: Duration::from_millis(300), ..options() }).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let c = client(&state, &created.connection_string).await;
    call(&c, "tools/call", json!({ "name": "create_doc", "arguments": { "folderPath": "", "title": "큰문서" } })).await.unwrap();
    // Why: QUIC 흐름 제어 창(약 1.25 MB)보다 큰 응답이어야 상대가 읽지 않을 때 쓰기가 멈춘다.
    let path = s.root.join("docs").join("큰문서.md");
    let text = fs::read_to_string(&path).unwrap() + &"가".repeat(1024 * 1024);
    fs::write(&path, text).unwrap();
    let (_ep, conn) = raw_connect(&state).await.unwrap();
    assert!(raw_auth(&conn, &access_key(&created)).await.ok);
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "read_doc", "arguments": { "path": "큰문서.md" } }
    })
    .to_string();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, request.as_bytes()).await.unwrap();

    tokio::time::sleep(Duration::from_secs(2)).await;
    let late = read_frame(&mut recv, MAX_RESPONSE_BYTES).await;

    assert!(late.is_err(), "제한 시간 안에 읽지 않은 응답은 버려야 한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_disable_stops_even_when_saving_fails() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let config_dir = s.dir.path().join("app-config");
    fs::remove_dir_all(&config_dir).unwrap();
    fs::write(&config_dir, "설정 폴더 자리에 파일").unwrap();

    let err = state.set_enabled(false).await.unwrap_err();

    assert_eq!(err.code, ErrorCode::Io);
    assert!(!state.status().await.running);
    let c = client(&state, &created.connection_string).await.with_connect_timeout(Duration::from_secs(1));
    assert_eq!(call(&c, "tools/list", json!({})).await.unwrap_err(), ClientError::Unreachable);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_disable_then_enable_keeps_identity_and_keys() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let id = state.status().await.endpoint_id;
    let addr = state.local_addr().await;

    let off = state.set_enabled(false).await.unwrap();
    let c = Client::new(local_endpoint().await, ConnectionInfo::decode(&created.connection_string).unwrap(), addr)
        .with_connect_timeout(Duration::from_secs(1));
    let while_off = call(&c, "tools/list", json!({})).await.unwrap_err();
    let on = state.set_enabled(true).await.unwrap();

    assert_eq!((off.enabled, off.running, off.endpoint_id), (false, false, None));
    assert_eq!(off.keys.len(), 1);
    assert_eq!(while_off, ClientError::Unreachable);
    assert_eq!(on.endpoint_id, id);
    assert!(call(&client(&state, &created.connection_string).await, "tools/list", json!({})).await.is_ok());
    assert_eq!(saved(&s).unwrap()["enabled"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_init_starts_when_saved_enabled() {
    let s = setup(true);
    keys::save(&s.dir.path().join("app-config"), &RemoteConfig { enabled: true, ..RemoteConfig::default() }).unwrap();

    let state = RemoteState::init(s.deps.clone(), s.dir.path().join("app-config"), Arc::new(MemoryStore::default()), options());

    let mut running = false;
    for _ in 0..100 {
        running = state.status().await.running;
        if running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(running);
    state.set_enabled(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_key_names_and_count_are_limited() {
    let s = setup(true);
    let state = state_with(&s, options());

    for bad in ["", "   ", &"가".repeat(41)] {
        let err = state.create_access_key(bad.into(), Scope::Read).await.err().unwrap();
        assert_eq!(err.code, ErrorCode::NameInvalid, "{bad:?}");
    }
    for i in 0..keys::MAX_KEYS {
        create(&state, &format!("키 {i}"), Scope::Read).await;
    }
    let eleventh = state.create_access_key("하나 더".into(), Scope::Read).await.err().unwrap();
    let unknown = state.delete_access_key("없는-id").await.unwrap_err();

    assert_eq!(eleventh.code, ErrorCode::NameInvalid);
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert_eq!(state.status().await.keys.len(), keys::MAX_KEYS);
    assert_eq!(saved(&s).unwrap()["keys"].as_array().unwrap().len(), keys::MAX_KEYS);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_secrets_never_appear_in_saved_file_status_or_errors() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Full).await;
    let key = ConnectionInfo::decode(&created.connection_string).unwrap().access_key;
    let secrets = [created.connection_string.clone(), key.to_text()];

    let status = state.status().await;
    let errors = [
        state.delete_access_key("없는-id").await.unwrap_err(),
        state.create_access_key(String::new(), Scope::Full).await.err().unwrap(),
    ];
    let shown = format!(
        "{status:?} {} {errors:?} {}",
        serde_json::to_string(&status).unwrap(),
        fs::read_to_string(s.dir.path().join("app-config").join(REMOTE_FILE)).unwrap()
    );

    for secret in &secrets {
        assert!(!shown.contains(secret.as_str()));
    }
    assert!(shown.contains(&key.hash().to_hex()), "파일에는 해시가 있어야 한다");
    assert!(!spec_remote_proto::implements_debug!(CreatedAccessKey));
    assert!(!spec_remote_proto::implements_debug!(RemoteState));
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_last_used_at_is_saved_after_first_use() {
    let s = setup(true);
    let state = enabled(&s).await;
    let created = create(&state, "노트북", Scope::Read).await;
    assert_eq!(saved(&s).unwrap()["keys"][0]["lastUsedAt"], Value::Null);

    call(&client(&state, &created.connection_string).await, "tools/list", json!({})).await.unwrap();

    assert!(eventually(|| saved(&s).is_some_and(|v| v["keys"][0]["lastUsedAt"].is_string())).await);
}
