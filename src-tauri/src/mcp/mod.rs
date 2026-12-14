mod tools;

#[cfg(test)]
mod tests;

use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tauri::async_runtime::{self, JoinHandle};
use tokio_util::sync::CancellationToken;

pub use tools::{Notify, ToolDeps};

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
