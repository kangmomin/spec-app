pub mod config;
// Why: 원격 연결 모듈을 더하기 전까지는 테스트만 쓴다.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod direct;
mod tools;

#[cfg(test)]
mod tests;

use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde::Serialize;
use spec_core::{AppError, ErrorCode};
use tauri::async_runtime::{self, JoinHandle, Mutex};
use tokio_util::sync::CancellationToken;

use crate::commands::blocking;
use config::McpConfig;
#[cfg_attr(not(test), allow(unused_imports))]
pub use direct::JsonHandler;
pub use tools::{Notify, ToolDeps};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub url: String,
    pub error: Option<String>,
}

pub struct McpState {
    deps: ToolDeps,
    config_dir: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    config: McpConfig,
    server: Option<ServerHandle>,
    error: Option<String>,
}

impl McpState {
    // Why: 앱 setup(동기)에서 부른다. 지난 실행에서 켜 둔 설정이면 바로 시작한다.
    pub fn init(deps: ToolDeps, config_dir: PathBuf) -> Self {
        let mut inner = Inner { config: config::load(&config_dir), server: None, error: None };
        if inner.config.enabled {
            inner.start(&deps);
        }
        Self { deps, config_dir, inner: Mutex::new(inner) }
    }

    pub async fn status(&self) -> McpStatus {
        self.inner.lock().await.status()
    }

    // Why: 시작에 실패해도 켜기 설정은 저장한다. 다음 앱 시작 때 다시 시도하고, 화면은 오류와 포트 입력란을 보여 준다.
    pub async fn set_enabled(&self, enabled: bool, port: Option<i64>) -> Result<McpStatus, AppError> {
        let port = port.map(check_port).transpose()?;
        let mut inner = self.inner.lock().await;
        let next = McpConfig { enabled, port: port.unwrap_or(inner.config.port) };
        // Why: 설정을 저장하지 못해도 끄기는 바로 멈춘다. 저장 오류 때문에 AI가 계속 문서를 바꿀 수 있으면 안 된다.
        if !enabled {
            if let Some(server) = inner.server.take() {
                server.stop().await;
            }
            inner.error = None;
        }
        let dir = self.config_dir.clone();
        blocking(move || config::save(&dir, &next)).await?;
        inner.config = next;
        let keep = enabled && inner.server.as_ref().is_some_and(|s| s.port() == next.port && s.is_running());
        if !keep {
            if let Some(server) = inner.server.take() {
                server.stop().await;
            }
            inner.error = None;
            if enabled {
                inner.start(&self.deps);
            }
        }
        Ok(inner.status())
    }
}

impl Inner {
    fn start(&mut self, deps: &ToolDeps) {
        match start(deps.clone(), self.config.port) {
            Ok(server) => self.server = Some(server),
            Err(_) => self.error = Some(port_unavailable(self.config.port)),
        }
    }

    fn status(&self) -> McpStatus {
        let port = self.config.port;
        let running = self.server.as_ref().is_some_and(ServerHandle::is_running);
        McpStatus { enabled: self.config.enabled, running, port, url: url(port), error: self.error.clone() }
    }
}

fn check_port(port: i64) -> Result<u16, AppError> {
    u16::try_from(port)
        .ok()
        .filter(|p| *p >= config::MIN_PORT)
        .ok_or_else(|| AppError::new(ErrorCode::NameInvalid, "포트는 1024~65535 사이의 숫자입니다"))
}

// Why: 숫자를 한국어로 읽은 끝소리에 맞춰 조사를 고른다. 끝자리 2·4·5·9(이·사·오·구)만 받침이 없고, 0이면 십·백·천·만으로 끝난다.
pub fn port_unavailable(port: u16) -> String {
    let particle = if matches!(port % 10, 2 | 4 | 5 | 9) { "를" } else { "을" };
    format!("포트 {port}{particle} 사용할 수 없습니다")
}

pub const MCP_PATH: &str = "/mcp";
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct ServerHandle {
    port: u16,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn is_running(&self) -> bool {
        !self.task.inner().is_finished()
    }

    pub async fn stop(self) {
        self.cancel.cancel();
        let mut task = self.task;
        // Why: 응답을 끝내지 않는 연결이 있어도 끄기가 멈추지 않고 포트를 풀게 한다.
        if tokio::time::timeout(STOP_TIMEOUT, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
    }
}

pub fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{MCP_PATH}")
}

// Why: DNS rebinding으로 들어온 요청(다른 Host)을 막으려고 loopback 이름과 이 포트만 받는다.
fn allowed_hosts(port: u16) -> [String; 3] {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}"), format!("[::1]:{port}")]
}

// Why: 동기 함수로 bind 해야 포트 사용 중 오류를 바로 돌려주고, 앱 setup(동기)에서도 부를 수 있다.
pub fn start(deps: ToolDeps, port: u16) -> std::io::Result<ServerHandle> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let cancel = CancellationToken::new();
    // Why: 웹 브라우저 요청(Origin 헤더 있음)은 모두 거부한다. 연결 키가 없어서 웹 페이지가 문서를 바꾸면 안 된다.
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_allowed_hosts(allowed_hosts(port))
        .enforce_origin_validation()
        .with_cancellation_token(cancel.child_token());
    let service = StreamableHttpService::new(
        move || Ok(tools::SpecTools::new(deps.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    let router = axum::Router::new().route_service(MCP_PATH, service);
    let shutdown = cancel.clone();
    let task = async_runtime::spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
        let _ = axum::serve(listener, router).with_graceful_shutdown(shutdown.cancelled_owned()).await;
    });
    Ok(ServerHandle { port, cancel, task })
}
