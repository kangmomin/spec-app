use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, ConnectionError};
use iroh::{Endpoint, EndpointAddr};
use serde_json::{Value, json};
use spec_remote_proto::{
    ALPN, AuthRequest, AuthResponse, ConnectionInfo, FrameError, MAX_AUTH_BYTES, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, close,
    read_frame, write_frame,
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, Semaphore, mpsc};
use tokio::task::JoinSet;

#[cfg(test)]
mod tests;

pub const ENV_VAR: &str = "SPEC_APP_CONNECT";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
// Why: 앱이 연결 1개에 허용하는 동시 스트림 수와 같다. 더 보내도 앱 쪽에서 기다린다.
const MAX_IN_FLIGHT: usize = 8;
// Why: 앱이 받는 요청 크기와 같다. 이보다 긴 줄은 보낼 수 없으므로 끝까지 모으지 않고 버린다.
const MAX_LINE_BYTES: usize = MAX_REQUEST_BYTES;
const PARSE_ERROR: i64 = -32700;
const INTERNAL_ERROR: i64 = -32603;
const CONNECT_FAILED: i64 = -32000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientError {
    Unreachable,
    AuthRejected,
    Blocked,
    Revoked,
    Lost,
    TooLarge,
    Protocol,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable => "앱에 연결할 수 없습니다",
            Self::AuthRejected => "access key가 맞지 않거나 삭제되었습니다",
            Self::Blocked => "이 연결 프로그램이 연결에 여러 번 실패해서 앱이 잠시 거부합니다. 연결 문자열이 맞는지 확인하고 몇 분 뒤 다시 시도하세요",
            Self::Revoked => "access key가 삭제되어 연결이 끊겼습니다",
            Self::Lost => "앱과의 연결이 끊겼습니다. 다시 시도하세요",
            Self::TooLarge => "메시지가 너무 큽니다(최대 4 MiB)",
            Self::Protocol => "앱의 응답을 읽을 수 없습니다. 앱과 연결 프로그램의 버전을 맞추세요",
        })
    }
}

impl std::error::Error for ClientError {}

// Why: 앱이 알려 준 종료 코드로 원인을 고른다. 코드가 없으면 네트워크 문제로 끊긴 것이다.
fn closed_because(conn: &Connection, otherwise: ClientError) -> ClientError {
    match conn.close_reason() {
        Some(ConnectionError::ApplicationClosed(reason)) => match u32::try_from(reason.error_code.into_inner()) {
            Ok(close::AUTH_FAILED) => ClientError::AuthRejected,
            Ok(close::BLOCKED) => ClientError::Blocked,
            Ok(close::KEY_REVOKED) => ClientError::Revoked,
            Ok(close::TOO_LARGE) => ClientError::TooLarge,
            Ok(close::PROTOCOL) => ClientError::Protocol,
            _ => ClientError::Lost,
        },
        Some(_) => ClientError::Lost,
        None => otherwise,
    }
}

// Why: 앱은 할 일이 없는 연결만 유휴로 닫고, 닫은 뒤에 온 스트림은 처리하지 않는다. 그래서 이 경우에만 요청을 다시 보내도 두 번 실행되지 않는다.
fn closed_while_idle(conn: &Connection) -> bool {
    matches!(conn.close_reason(), Some(ConnectionError::ApplicationClosed(r)) if r.error_code.into_inner() == u64::from(close::IDLE))
}

// Why: Debug를 구현하지 않는다. access key를 가지고 있다.
pub struct Client {
    endpoint: Endpoint,
    target: EndpointAddr,
    info: ConnectionInfo,
    connect_timeout: Duration,
    conn: Mutex<Option<Connection>>,
}

impl Client {
    // Why: direct는 테스트에서 주소 조회 없이 연결할 주소이다. 실제 실행에서는 n0 주소 조회가 앱의 주소를 찾는다.
    pub fn new(endpoint: Endpoint, info: ConnectionInfo, direct: Option<std::net::SocketAddr>) -> Self {
        let mut target = EndpointAddr::new(info.endpoint_id);
        if let Some(addr) = direct {
            target = target.with_ip_addr(addr);
        }
        Self { endpoint, target, info, connect_timeout: CONNECT_TIMEOUT, conn: Mutex::new(None) }
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    // Why: 응답이 없는 알림이면 Ok(None)이다. 앱이 보낸 응답 JSON은 그대로 돌려준다.
    pub async fn request(&self, body: &[u8]) -> Result<Option<Vec<u8>>, ClientError> {
        if body.len() > MAX_REQUEST_BYTES {
            return Err(ClientError::TooLarge);
        }
        let mut retried = false;
        loop {
            let conn = self.connection().await?;
            let Ok((mut send, mut recv)) = conn.open_bi().await else {
                self.forget(&conn).await;
                if retried {
                    return Err(closed_because(&conn, ClientError::Lost));
                }
                retried = true;
                continue;
            };
            let result = match write_frame(&mut send, body).await {
                Ok(()) => read_frame(&mut recv, MAX_RESPONSE_BYTES).await,
                Err(e) => Err(FrameError::Io(e)),
            };
            match result {
                Ok(response) => return Ok((!response.is_empty()).then_some(response)),
                Err(FrameError::TooLarge) => return Err(ClientError::Protocol),
                Err(FrameError::Io(_)) => {
                    self.forget(&conn).await;
                    if closed_while_idle(&conn) && !retried {
                        retried = true;
                        continue;
                    }
                    return Err(closed_because(&conn, ClientError::Lost));
                }
            }
        }
    }

    // Why: 잠금을 쥔 채 연결한다. 동시에 온 요청들이 연결·인증을 여러 번 하지 않게 한다.
    async fn connection(&self) -> Result<Connection, ClientError> {
        let mut slot = self.conn.lock().await;
        if let Some(conn) = slot.as_ref().filter(|c| c.close_reason().is_none()) {
            return Ok(conn.clone());
        }
        *slot = None;
        let conn = self.connect_and_authenticate().await?;
        *slot = Some(conn.clone());
        Ok(conn)
    }

    async fn forget(&self, conn: &Connection) {
        let mut slot = self.conn.lock().await;
        if slot.as_ref().is_some_and(|c| c.stable_id() == conn.stable_id()) {
            *slot = None;
        }
    }

    // Why: iroh가 TLS에서 상대의 공개 키를 연결 문자열의 키와 비교한다. 다른 앱이면 여기서 실패하므로 key를 보내지 않는다.
    async fn connect_and_authenticate(&self) -> Result<Connection, ClientError> {
        let conn = match tokio::time::timeout(self.connect_timeout, self.endpoint.connect(self.target.clone(), ALPN)).await {
            Ok(Ok(conn)) => conn,
            _ => return Err(ClientError::Unreachable),
        };
        let auth = async {
            let (mut send, mut recv) = conn.open_bi().await.map_err(|_| ClientError::Lost)?;
            let request = serde_json::to_vec(&AuthRequest { key: self.info.access_key.to_text() }).map_err(|_| ClientError::Protocol)?;
            write_frame(&mut send, &request).await.map_err(|_| ClientError::Lost)?;
            let reply = read_frame(&mut recv, MAX_AUTH_BYTES).await.map_err(|_| ClientError::Lost)?;
            serde_json::from_slice::<AuthResponse>(&reply).map_err(|_| ClientError::Protocol)
        };
        let result = match tokio::time::timeout(AUTH_TIMEOUT, auth).await {
            Ok(Ok(AuthResponse { ok: true, .. })) => return Ok(conn),
            Ok(Ok(AuthResponse { ok: false, .. })) => ClientError::AuthRejected,
            Ok(Err(e)) => closed_because(&conn, e),
            Err(_) => ClientError::Lost,
        };
        conn.close(0u32.into(), b"");
        Err(result)
    }
}

fn error_line(id: Value, code: i64, message: &str) -> Vec<u8> {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string().into_bytes()
}

// Why: 앱의 응답을 그대로 쓰지 않는다. 이 요청에 대한 응답 객체인지 확인하고 다시 직렬화해서 1줄로 쓴다.
// 줄바꿈으로 다른 메시지를 끼워 넣거나 AI 도구에 요청을 보내지 못한다.
fn checked_response(response: &[u8], request_id: Option<&Value>) -> Option<Vec<u8>> {
    let value = serde_json::from_slice::<Value>(response).ok()?;
    let object = value.as_object()?;
    let same_id = object.get("id") == Some(request_id.unwrap_or(&Value::Null));
    let is_response = (object.contains_key("result") || object.contains_key("error")) && !object.contains_key("method");
    if !(same_id && is_response) {
        return None;
    }
    serde_json::to_vec(&value).ok()
}

// Why: 응답을 받을 쪽(id가 있는 요청)에만 오류를 돌려준다. 알림에 응답을 쓰면 AI 도구가 모르는 메시지를 받는다.
async fn handle_line(client: &Client, line: &[u8]) -> Option<Vec<u8>> {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Some(error_line(Value::Null, PARSE_ERROR, "Parse error"));
    };
    let (code, error) = match client.request(line).await {
        Ok(None) => return None,
        Ok(Some(response)) => match checked_response(&response, message.get("id")) {
            Some(checked) => return Some(checked),
            None => (INTERNAL_ERROR, ClientError::Protocol),
        },
        Err(e) => (CONNECT_FAILED, e),
    };
    eprintln!("spec-app-connect: {error}");
    let id = message.get("id").filter(|_| message.get("method").is_some()).cloned()?;
    Some(error_line(id, code, &error.to_string()))
}

enum Line {
    Text,
    TooLong,
    End,
}

// Why: 줄 1개를 상한까지만 모은다. 상한을 넘으면 그 줄의 나머지는 읽고 버리기만 해서 메모리를 더 쓰지 않는다.
async fn read_line<R: AsyncBufRead + Unpin>(input: &mut R, buf: &mut Vec<u8>) -> io::Result<Line> {
    buf.clear();
    let mut too_long = false;
    loop {
        let chunk = input.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(match (too_long, buf.is_empty()) {
                (true, _) => Line::TooLong,
                (false, true) => Line::End,
                (false, false) => Line::Text,
            });
        }
        let newline = chunk.iter().position(|&b| b == b'\n');
        let end = newline.unwrap_or(chunk.len());
        if !too_long && buf.len() + end > MAX_LINE_BYTES {
            too_long = true;
            buf.clear();
        }
        if !too_long {
            buf.extend_from_slice(&chunk[..end]);
        }
        input.consume(newline.map_or(end, |i| i + 1));
        if newline.is_some() {
            return Ok(if too_long { Line::TooLong } else { Line::Text });
        }
    }
}

// Why: 한 줄 = MCP 메시지 1개. 요청을 동시에 처리하고, 출력은 작업 1개가 줄 단위로 써서 줄이 섞이지 않게 한다. 입력이 끝나면 남은 응답을 다 쓰고 끝낸다.
pub async fn run<R, W>(client: Arc<Client>, mut input: R, output: W) -> io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(mut line) = rx.recv().await {
            line.push(b'\n');
            output.write_all(&line).await?;
            output.flush().await?;
        }
        output.shutdown().await
    });
    let limit = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let mut tasks = JoinSet::new();
    let mut buf = Vec::new();
    loop {
        match read_line(&mut input, &mut buf).await? {
            Line::End => break,
            Line::TooLong => {
                eprintln!("spec-app-connect: {}", ClientError::TooLarge);
                let _ = tx.send(error_line(Value::Null, CONNECT_FAILED, &ClientError::TooLarge.to_string()));
                continue;
            }
            Line::Text => {}
        }
        let line = buf.trim_ascii().to_vec();
        if line.is_empty() {
            continue;
        }
        let permit = limit.clone().acquire_owned().await.expect("세마포어를 닫지 않는다");
        let (client, tx) = (client.clone(), tx.clone());
        tasks.spawn(async move {
            if let Some(out) = handle_line(&client, &line).await {
                let _ = tx.send(out);
            }
            drop(permit);
        });
        while tasks.try_join_next().is_some() {}
    }
    while tasks.join_next().await.is_some() {}
    drop(tx);
    writer.await.map_err(io::Error::other)?
}
