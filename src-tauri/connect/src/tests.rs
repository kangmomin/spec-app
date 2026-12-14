use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use iroh::endpoint::{Connection, VarInt};
use iroh::{Endpoint, EndpointId, SecretKey};
use serde_json::{Value, json};
use spec_remote_proto::{
    ALPN, AccessKey, AuthRequest, AuthResponse, ConnectionInfo, MAX_AUTH_BYTES, MAX_REQUEST_BYTES, Network, Scope, close,
    read_frame, write_frame,
};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::task::JoinHandle;

use super::{Client, ClientError, run};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Echo,
    CloseAfterEachRequest,
    Reply(Reply),
}

// Why: 앱이 보낼 수 있는 이상한 응답이다. 연결 프로그램이 이를 AI 도구에 그대로 넘기지 않는지 확인한다.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reply {
    TwoLines,
    OtherId,
    ServerRequest,
    Pretty,
}

impl Reply {
    fn body(self, id: &Value) -> Vec<u8> {
        let text = match self {
            Self::TwoLines => format!(
                "{}\n{}",
                json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                json!({ "jsonrpc": "2.0", "id": 999, "method": "sampling/createMessage", "params": {} })
            ),
            Self::OtherId => json!({ "jsonrpc": "2.0", "id": 999, "result": {} }).to_string(),
            Self::ServerRequest => json!({ "jsonrpc": "2.0", "id": id, "method": "sampling/createMessage", "params": {} }).to_string(),
            Self::Pretty => serde_json::to_string_pretty(&json!({ "jsonrpc": "2.0", "id": id, "result": { "text": "줄\n바꿈" } })).unwrap(),
        };
        text.into_bytes()
    }
}

// Why: 앱 대신 같은 전송 형식으로 답하는 가짜 앱이다. 연결 수와 받은 스트림 수를 센다.
struct FakeApp {
    endpoint: Endpoint,
    key: AccessKey,
    connections: Arc<AtomicUsize>,
    streams: Arc<AtomicUsize>,
    _task: JoinHandle<()>,
}

impl FakeApp {
    async fn start(mode: Mode) -> Self {
        let endpoint =
            Network::Local.builder().secret_key(SecretKey::generate()).alpns(vec![ALPN.to_vec()]).bind().await.unwrap();
        let key = AccessKey::generate();
        let connections = Arc::new(AtomicUsize::new(0));
        let streams = Arc::new(AtomicUsize::new(0));
        let (ep, k, c, s) = (endpoint.clone(), key.clone(), connections.clone(), streams.clone());
        let task = tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let Ok(conn) = incoming.await else { continue };
                c.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(serve(conn, k.clone(), mode, s.clone()));
            }
        });
        Self { endpoint, key, connections, streams, _task: task }
    }

    fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    fn addr(&self) -> SocketAddr {
        self.endpoint.bound_sockets()[0]
    }

    async fn client(&self, key: AccessKey, id: EndpointId) -> Client {
        let endpoint = Network::Local.builder().bind().await.unwrap();
        Client::new(endpoint, ConnectionInfo { endpoint_id: id, access_key: key }, Some(self.addr()))
            .with_connect_timeout(Duration::from_secs(3))
    }
}

async fn serve(conn: Connection, key: AccessKey, mode: Mode, streams: Arc<AtomicUsize>) {
    let Ok((mut send, mut recv)) = conn.accept_bi().await else { return };
    streams.fetch_add(1, Ordering::SeqCst);
    let Ok(body) = read_frame(&mut recv, MAX_AUTH_BYTES).await else { return };
    let ok = serde_json::from_slice::<AuthRequest>(&body)
        .ok()
        .and_then(|r| AccessKey::from_text(&r.key))
        .is_some_and(|k| k.hash().matches(&key.hash()));
    let reply = AuthResponse { ok, scope: ok.then_some(Scope::Full) };
    let _ = write_frame(&mut send, &serde_json::to_vec(&reply).unwrap()).await;
    if !ok {
        let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
        conn.close(VarInt::from_u32(close::AUTH_FAILED), b"");
        return;
    }
    while let Ok((mut send, mut recv)) = conn.accept_bi().await {
        streams.fetch_add(1, Ordering::SeqCst);
        let Ok(body) = read_frame(&mut recv, MAX_REQUEST_BYTES).await else { return };
        let message: Value = serde_json::from_slice(&body).unwrap();
        let out = match (mode, message.get("id")) {
            (_, None) => Vec::new(),
            (Mode::Reply(reply), Some(id)) => reply.body(id),
            (_, Some(id)) => json!({ "jsonrpc": "2.0", "id": id, "result": { "method": message["method"] } }).to_string().into_bytes(),
        };
        let _ = write_frame(&mut send, &out).await;
        if mode == Mode::CloseAfterEachRequest {
            let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
            conn.close(VarInt::from_u32(close::IDLE), b"");
            return;
        }
    }
}

fn request(id: u64, method: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} }).to_string()
}

// Why: stdin 대신 줄 묶음을, stdout 대신 메모리 파이프를 넘겨 실행 결과를 모은다.
async fn run_output(client: Client, input: &str) -> String {
    let (writer, mut reader) = tokio::io::duplex(1 << 20);
    let collect = tokio::spawn(async move {
        let mut out = String::new();
        reader.read_to_string(&mut out).await.unwrap();
        out
    });
    run(Arc::new(client), BufReader::new(input.as_bytes()), writer).await.unwrap();
    let out = collect.await.unwrap();
    assert!(out.is_empty() || out.ends_with('\n'), "{out:?}");
    out
}

async fn run_lines(client: Client, input: &str) -> Vec<Value> {
    let out = run_output(client, input).await;
    let mut lines: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    lines.sort_by_key(|v| v["id"].as_u64());
    lines
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_stdin_lines_go_to_app_and_each_response_is_one_stdout_line() {
    let app = FakeApp::start(Mode::Echo).await;
    let client = app.client(app.key.clone(), app.id()).await;
    let input = format!(
        "{}\n{}\nnot json\n\n{}\r\n",
        request(1, "initialize"),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        request(2, "tools/list")
    );

    let lines = run_lines(client, &input).await;

    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0]["id"], Value::Null);
    assert_eq!(lines[0]["error"]["code"], -32700);
    assert_eq!(lines[1], json!({ "jsonrpc": "2.0", "id": 1, "result": { "method": "initialize" } }));
    assert_eq!(lines[2], json!({ "jsonrpc": "2.0", "id": 2, "result": { "method": "tools/list" } }));
    assert_eq!(app.connections.load(Ordering::SeqCst), 1);
    assert_eq!(app.streams.load(Ordering::SeqCst), 4, "인증 1 + 요청 2 + 알림 1");
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_reconnects_after_the_app_closes_the_connection() {
    let app = FakeApp::start(Mode::CloseAfterEachRequest).await;
    let client = app.client(app.key.clone(), app.id()).await;

    let first = client.request(request(1, "a").as_bytes()).await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let second = client.request(request(2, "b").as_bytes()).await.unwrap().unwrap();
    let third = client.request(request(3, "c").as_bytes()).await.unwrap().unwrap();

    assert_eq!(serde_json::from_slice::<Value>(&first).unwrap()["id"], 1);
    assert_eq!(serde_json::from_slice::<Value>(&second).unwrap()["id"], 2);
    assert_eq!(serde_json::from_slice::<Value>(&third).unwrap()["id"], 3);
    assert_eq!(app.connections.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_unreachable_app_returns_error_per_request_and_keeps_running() {
    let app = FakeApp::start(Mode::Echo).await;
    let client = app.client(app.key.clone(), app.id()).await.with_connect_timeout(Duration::from_secs(1));
    app.endpoint.close().await;
    let input = format!("{}\n{}\n{}\n", request(1, "a"), json!({ "jsonrpc": "2.0", "method": "notifications/x" }), request(2, "b"));

    let lines = run_lines(client, &input).await;

    assert_eq!(lines.len(), 2, "{lines:?}");
    for (line, id) in lines.iter().zip([1, 2]) {
        assert_eq!(line["id"], id);
        assert_eq!(line["error"]["message"], "앱에 연결할 수 없습니다");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_refuses_an_app_with_a_different_public_key() {
    let app = FakeApp::start(Mode::Echo).await;
    let other = SecretKey::generate().public();
    let client = app.client(app.key.clone(), other).await;

    let err = client.request(request(1, "a").as_bytes()).await.unwrap_err();

    assert_eq!(err, ClientError::Unreachable);
    assert_eq!(app.streams.load(Ordering::SeqCst), 0, "다른 앱에는 key를 보내지 않아야 한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_wrong_key_is_rejected_and_never_printed() {
    let app = FakeApp::start(Mode::Echo).await;
    let wrong = AccessKey::generate();
    let shown = [wrong.to_text(), ConnectionInfo { endpoint_id: app.id(), access_key: wrong.clone() }.encode()];
    let client = app.client(wrong.clone(), app.id()).await;
    assert_eq!(client.request(request(1, "a").as_bytes()).await.unwrap_err(), ClientError::AuthRejected);

    let lines = run_lines(app.client(wrong, app.id()).await, &format!("{}\n", request(2, "b"))).await;

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["error"]["message"], ClientError::AuthRejected.to_string());
    let text = format!("{lines:?} {}", ClientError::AuthRejected);
    assert!(shown.iter().all(|secret| !text.contains(secret.as_str())));
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_too_large_request_is_refused_before_sending() {
    let app = FakeApp::start(Mode::Echo).await;
    let client = app.client(app.key.clone(), app.id()).await;
    let big = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"x\",\"params\":\"{}\"}}", "a".repeat(MAX_REQUEST_BYTES));

    let err = client.request(big.as_bytes()).await.unwrap_err();

    assert_eq!(err, ClientError::TooLarge);
    assert_eq!(app.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_writes_only_one_error_line_for_a_broken_app_response() {
    for reply in [Reply::TwoLines, Reply::OtherId, Reply::ServerRequest] {
        let app = FakeApp::start(Mode::Reply(reply)).await;
        let client = app.client(app.key.clone(), app.id()).await;

        let out = run_output(client, &format!("{}\n", request(1, "tools/list"))).await;

        assert_eq!(out.lines().count(), 1, "{reply:?} {out:?}");
        let line: Value = serde_json::from_str(out.trim_end()).unwrap();
        assert_eq!(line["id"], 1, "{reply:?} {out:?}");
        assert_eq!(line["error"]["code"], -32603, "{reply:?} {out:?}");
        assert!(line.get("result").is_none() && line.get("method").is_none(), "{reply:?} {out:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_rewrites_a_multi_line_app_response_as_one_line() {
    let app = FakeApp::start(Mode::Reply(Reply::Pretty)).await;
    let client = app.client(app.key.clone(), app.id()).await;

    let out = run_output(client, &format!("{}\n", request(1, "a"))).await;

    assert_eq!(out.lines().count(), 1, "{out:?}");
    assert_eq!(
        serde_json::from_str::<Value>(out.trim_end()).unwrap(),
        json!({ "jsonrpc": "2.0", "id": 1, "result": { "text": "줄\n바꿈" } })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_drops_a_stdin_line_over_four_mib_and_keeps_reading() {
    let app = FakeApp::start(Mode::Echo).await;
    let client = app.client(app.key.clone(), app.id()).await;
    let big = format!("{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"x\",\"params\":\"{}\"}}", "a".repeat(MAX_REQUEST_BYTES));

    let lines = run_lines(client, &format!("{big}\n{}\n", request(2, "tools/list"))).await;

    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["id"], Value::Null, "버린 줄의 id는 알 수 없다");
    assert_eq!(lines[0]["error"]["message"], ClientError::TooLarge.to_string());
    assert_eq!(lines[1], json!({ "jsonrpc": "2.0", "id": 2, "result": { "method": "tools/list" } }));
    assert_eq!(app.streams.load(Ordering::SeqCst), 2, "인증 1 + 요청 1");
}

#[test]
fn connect_client_does_not_implement_debug() {
    assert!(!spec_remote_proto::implements_debug!(Client));
}
