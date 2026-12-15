use std::time::Duration;

use serde::Deserialize;
use spec_core::{AppError, ErrorCode};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{Me, base64url};

const TIMEOUT_MESSAGE: &str = "브라우저가 앱으로 돌아오지 못했습니다";
const CANCELLED_MESSAGE: &str = "로그인을 취소했습니다";
const UNREACHABLE_MESSAGE: &str = "서버에 연결할 수 없습니다";
const DENIED_MESSAGE: &str = "Google 로그인을 취소했습니다";
const EMAIL_MESSAGE: &str = "이메일이 확인된 Google 계정만 쓸 수 있습니다";
const RATE_MESSAGE: &str = "잠시 뒤 다시 시도하십시오";
const FAILED_MESSAGE: &str = "로그인하지 못했습니다";
const OPEN_FAILED_MESSAGE: &str = "브라우저를 열 수 없습니다";
const PORT_FAILED_MESSAGE: &str = "로그인 응답을 받을 포트를 열 수 없습니다";

const PAGE_OK: &str = "로그인했습니다. 앱으로 돌아가십시오";
const PAGE_FAILED: &str = "로그인하지 못했습니다. 앱의 안내를 확인하십시오";
const PAGE_OTHER_STATE: &str = "이 앱이 시작한 로그인 요청이 아닙니다";
const PAGE_NOT_FOUND: &str = "없는 주소입니다";

// Why: 브라우저가 미리 열어 두고 보내지 않는 연결이 있다. 이 시간이 지나면 그 연결만 닫는다.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REQUEST_HEAD: usize = 8 * 1024;

// Why: 실제 구현은 tauri-plugin-opener를 쓴다. 테스트는 열린 주소를 받아 loopback에 직접 요청하는 가짜를 쓴다.
pub trait Opener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), String>;
}

pub struct TauriOpener(pub AppHandle);

impl Opener for TauriOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        self.0.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
    }
}

// Why: Debug를 구현하지 않는다. 세션 토큰 원문을 가지고 있다.
#[derive(Deserialize)]
pub struct TokenResponse {
    pub token: String,
    pub user: Me,
}

enum Callback {
    Code(String),
    Error(String),
    Empty,
}

fn error(code: ErrorCode, message: &str) -> AppError {
    AppError::new(code, message)
}

pub fn unreachable() -> AppError {
    error(ErrorCode::ServerUnreachable, UNREACHABLE_MESSAGE)
}

pub fn cancelled() -> AppError {
    error(ErrorCode::LoginCancelled, CANCELLED_MESSAGE)
}

fn failed() -> AppError {
    error(ErrorCode::LoginFailed, FAILED_MESSAGE)
}

fn rate_limited() -> AppError {
    error(ErrorCode::RateLimited, RATE_MESSAGE)
}

// Why: 서버의 실패 이동 값을 앱 ErrorCode로 바꾼다. 모르는 값은 일반 실패로 둔다.
fn callback_error(value: &str) -> AppError {
    match value {
        "cancelled" => error(ErrorCode::LoginDenied, DENIED_MESSAGE),
        "email" => error(ErrorCode::EmailNotVerified, EMAIL_MESSAGE),
        "rate" => rate_limited(),
        _ => failed(),
    }
}

fn challenge_of(verifier: &str) -> String {
    let hex = spec_core::docs::sha256_hex(verifier.as_bytes());
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect();
    base64url(&bytes)
}

fn random_text() -> String {
    base64url(&spec_remote_proto::random_bytes::<32>())
}

// Why: 토큰 저장 결과까지 브라우저에 알린다. 앱이 토큰을 버렸는데 브라우저가 성공을 보이지 않게 한다.
pub async fn run_login<T, E, F>(
    client: &reqwest::Client,
    server_url: &str,
    opener: &dyn Opener,
    timeouts: (Duration, Duration),
    cancel: CancellationToken,
    finish: F,
) -> Result<Result<T, E>, AppError>
where
    F: FnOnce(TokenResponse) -> Result<T, E>,
{
    let (login_timeout, request_timeout) = timeouts;
    // Why: 서버가 늦게 깨어나는 동안 취소하면 브라우저를 열지 않아야 한다.
    let healthy = tokio::select! {
        _ = cancel.cancelled() => return Err(cancelled()),
        r = client.get(format!("{server_url}/healthz")).timeout(request_timeout).send() => r,
    };
    if !healthy.is_ok_and(|r| r.status().is_success()) {
        return Err(unreachable());
    }

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|_| error(ErrorCode::Io, PORT_FAILED_MESSAGE))?;
    let port = listener.local_addr().map_err(|_| error(ErrorCode::Io, PORT_FAILED_MESSAGE))?.port();
    let state = random_text();
    let verifier = random_text();
    let (port_text, challenge) = (port.to_string(), challenge_of(&verifier));
    let start = reqwest::Url::parse_with_params(
        &format!("{server_url}/auth/google/start"),
        [("client", "app"), ("port", port_text.as_str()), ("challenge", challenge.as_str()), ("state", state.as_str())],
    )
    .map_err(|_| failed())?;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    opener.open(start.as_str()).map_err(|_| error(ErrorCode::OpenBrowserFailed, OPEN_FAILED_MESSAGE))?;

    let (mut stream, callback) = tokio::select! {
        _ = cancel.cancelled() => return Err(cancelled()),
        _ = tokio::time::sleep(login_timeout) => return Err(error(ErrorCode::LoginTimeout, TIMEOUT_MESSAGE)),
        found = wait_for_callback(listener, state) => found,
    };

    // Why: 코드 교환은 취소하지 않는다. 서버가 이미 세션을 만들었을 수 있어서 토큰을 받아야 그 세션을 로그아웃할 수 있다.
    let result = match callback {
        Callback::Code(code) => exchange(client, server_url, request_timeout, &code, &verifier).await.map(finish),
        Callback::Error(value) => Err(callback_error(&value)),
        Callback::Empty => Err(failed()),
    };
    let page = if matches!(result, Ok(Ok(_))) { PAGE_OK } else { PAGE_FAILED };
    let _ = respond(&mut stream, 200, page).await;
    result
}

async fn exchange(client: &reqwest::Client, server_url: &str, timeout: Duration, code: &str, verifier: &str) -> Result<TokenResponse, AppError> {
    let body = serde_json::json!({ "code": code, "verifier": verifier });
    let response =
        client.post(format!("{server_url}/auth/app/token")).json(&body).timeout(timeout).send().await.map_err(|_| unreachable())?;
    match response.status().as_u16() {
        200 => response.json::<TokenResponse>().await.map_err(|_| failed()),
        429 => Err(rate_limited()),
        _ => Err(failed()),
    }
}

// Why: 연결마다 따로 읽는다. 브라우저가 미리 연 빈 연결이 진짜 콜백을 막지 않게 한다.
async fn wait_for_callback(listener: TcpListener, state: String) -> (TcpStream, Callback) {
    let (tx, mut rx) = mpsc::channel::<(TcpStream, Callback)>(1);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    let (tx, state) = (tx.clone(), state.clone());
                    tokio::spawn(async move {
                        if let Some(found) = handle_connection(stream, &state).await {
                            let _ = tx.send(found).await;
                        }
                    });
                }
            }
            Some(found) = rx.recv() => return found,
        }
    }
}

// Why: state가 같은 요청만 결과로 넘긴다. 다른 요청은 그 요청만 거절하고 로그인은 계속 기다린다.
async fn handle_connection(mut stream: TcpStream, state: &str) -> Option<(TcpStream, Callback)> {
    let target = tokio::time::timeout(READ_TIMEOUT, read_target(&mut stream)).await.ok().flatten()?;
    let Some(url) = target.and_then(|t| reqwest::Url::parse(&format!("http://127.0.0.1{t}")).ok()).filter(|u| u.path() == "/callback")
    else {
        let _ = respond(&mut stream, 404, PAGE_NOT_FOUND).await;
        return None;
    };
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if param("state").as_deref() != Some(state) {
        let _ = respond(&mut stream, 400, PAGE_OTHER_STATE).await;
        return None;
    }
    let callback = match (param("error"), param("code")) {
        (Some(value), _) => Callback::Error(value),
        (None, Some(code)) => Callback::Code(code),
        (None, None) => Callback::Empty,
    };
    Some((stream, callback))
}

// Why: GET이 아니면 Some(None)으로 구분한다. 그 요청에는 404를 보내고, 읽지 못한 연결은 응답 없이 닫는다.
async fn read_target(stream: &mut TcpStream) -> Option<Option<String>> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 || head.len() + n > MAX_REQUEST_HEAD {
            return None;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_string();
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?, parts.next()?);
    Some((method == "GET" && target.starts_with('/')).then(|| target.to_string()))
}

async fn respond(stream: &mut TcpStream, status: u16, message: &str) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = format!(
        "<!doctype html><html lang=\"ko\"><head><meta charset=\"utf-8\"><title>spec-app</title></head><body><p>{message}</p></body></html>"
    );
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await
}
