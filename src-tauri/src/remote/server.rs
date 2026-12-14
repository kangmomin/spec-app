use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, Incoming, QuicTransportConfig, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointId, SecretKey};
use spec_remote_proto::{
    ALPN, AccessKey, AuthRequest, AuthResponse, FrameError, MAX_AUTH_BYTES, MAX_REQUEST_BYTES, Network, Scope, close, read_frame,
    write_frame,
};
use tauri::async_runtime::{self, JoinHandle};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{Authed, Shared};
use crate::mcp::{JsonHandler, ToolDeps};

pub const MAX_CONNECTIONS: usize = 4;
pub const MAX_STREAMS: u32 = 8;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(60);
const REJECT_FLUSH: Duration = Duration::from_secs(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub struct Timeouts {
    pub auth: Duration,
    pub idle: Duration,
}

struct Ctx {
    shared: Arc<Shared>,
    mcp: JsonHandler,
    timeouts: Timeouts,
}

pub struct ServerHandle {
    endpoint: Endpoint,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl ServerHandle {
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    #[cfg(test)]
    pub fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.endpoint.bound_sockets().into_iter().next()
    }

    pub fn is_running(&self) -> bool {
        !self.task.inner().is_finished()
    }

    pub async fn stop(self) {
        self.cancel.cancel();
        let mut task = self.task;
        // Why: 끝나지 않는 연결이 있어도 끄기가 멈추지 않게 한다. 작업을 중간에 멈췄어도 연결점은 닫는다.
        if tokio::time::timeout(STOP_TIMEOUT, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
        let _ = tokio::time::timeout(STOP_TIMEOUT, self.endpoint.close()).await;
    }
}

pub async fn start(
    shared: Arc<Shared>,
    deps: ToolDeps,
    secret: SecretKey,
    network: &Network,
    timeouts: Timeouts,
) -> Result<ServerHandle, String> {
    // Why: 상대가 동시에 열 수 있는 스트림 수를 QUIC 단계에서 제한한다. 한 방향 스트림은 쓰지 않으므로 열 수 없게 한다.
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_STREAMS))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .build();
    let endpoint = network
        .builder()
        .secret_key(secret)
        .alpns(vec![ALPN.to_vec()])
        .transport_config(transport)
        .bind()
        .await
        .map_err(|e| e.to_string())?;
    let cancel = CancellationToken::new();
    let ctx = Arc::new(Ctx { shared, mcp: JsonHandler::new(deps, cancel.child_token()), timeouts });
    let task = async_runtime::spawn(accept_loop(endpoint.clone(), ctx, cancel.clone()));
    Ok(ServerHandle { endpoint, cancel, task })
}

async fn accept_loop(endpoint: Endpoint, ctx: Arc<Ctx>, cancel: CancellationToken) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                // Why: 인증 전의 연결도 자리를 차지한다. 상한을 넘으면 핸드셰이크를 하지 않고 거절한다.
                match slots.clone().try_acquire_owned() {
                    Ok(permit) => {
                        let ctx = ctx.clone();
                        tasks.spawn(async move {
                            handle_connection(&ctx, incoming).await;
                            drop(permit);
                        });
                    }
                    Err(_) => incoming.refuse(),
                }
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    tasks.shutdown().await;
    endpoint.close().await;
}

async fn handle_connection(ctx: &Ctx, incoming: Incoming) {
    let Ok(Ok(conn)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming).await else { return };
    let peer = conn.remote_id();
    if ctx.shared.limiter().is_blocked(&peer, Instant::now()) {
        conn.close(VarInt::from_u32(close::BLOCKED), b"");
        return;
    }
    let code = match tokio::time::timeout(ctx.timeouts.auth, authenticate(ctx, &conn)).await {
        Ok(Ok(authed)) => {
            ctx.shared.limiter().record_success(&peer);
            serve(ctx, conn, authed).await;
            return;
        }
        Ok(Err(code)) => code,
        Err(_) => close::PROTOCOL,
    };
    ctx.shared.limiter().record_failure(peer, Instant::now());
    conn.close(VarInt::from_u32(code), b"");
}

// Why: 연결마다 첫 스트림에서 1번만 인증한다. 인증이 끝나기 전에 다른 스트림을 열면 인증 실패로 보고 끊는다.
async fn authenticate(ctx: &Ctx, conn: &Connection) -> Result<Authed, u32> {
    let (mut send, mut recv) = conn.accept_bi().await.map_err(|_| close::PROTOCOL)?;
    let body = tokio::select! {
        body = read_frame(&mut recv, MAX_AUTH_BYTES) => body.map_err(|e| match e {
            FrameError::TooLarge => close::TOO_LARGE,
            FrameError::Io(_) => close::PROTOCOL,
        })?,
        _ = conn.accept_bi() => return Err(close::PROTOCOL),
    };
    let key = serde_json::from_slice::<AuthRequest>(&body).ok().and_then(|r| AccessKey::from_text(&r.key)).ok_or(close::PROTOCOL)?;
    let Some(authed) = ctx.shared.authenticate(&key.hash(), conn) else {
        let reply = serde_json::to_vec(&AuthResponse { ok: false, scope: None }).unwrap_or_default();
        if write_frame(&mut send, &reply).await.is_ok() {
            let _ = tokio::time::timeout(REJECT_FLUSH, send.stopped()).await;
        }
        return Err(close::AUTH_FAILED);
    };
    let reply = serde_json::to_vec(&AuthResponse { ok: true, scope: Some(authed.scope) }).unwrap_or_default();
    write_frame(&mut send, &reply).await.map_err(|_| close::PROTOCOL)?;
    Ok(authed)
}

// Why: QUIC 연결 유지 신호가 오가므로 QUIC 유휴 시간 제한은 동작하지 않는다. 요청이 없는 시간을 직접 재서 닫는다.
async fn serve(ctx: &Ctx, conn: Connection, authed: Authed) {
    if authed.save_usage {
        let shared = ctx.shared.clone();
        tokio::spawn(async move {
            let _ = shared.persist().await;
        });
    }
    let mut tasks = JoinSet::new();
    let idle = tokio::time::sleep(ctx.timeouts.idle);
    tokio::pin!(idle);
    loop {
        tokio::select! {
            accepted = conn.accept_bi() => {
                let Ok((send, recv)) = accepted else { break };
                tasks.spawn(handle_stream(ctx.mcp.clone(), authed.scope, conn.clone(), send, recv));
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {
                if tasks.is_empty() {
                    idle.as_mut().reset(tokio::time::Instant::now() + ctx.timeouts.idle);
                }
            }
            () = &mut idle, if tasks.is_empty() => {
                conn.close(VarInt::from_u32(close::IDLE), b"");
                break;
            }
        }
    }
    tasks.shutdown().await;
    drop(authed);
}

async fn handle_stream(mcp: JsonHandler, scope: Scope, conn: Connection, mut send: SendStream, mut recv: RecvStream) {
    let body = match tokio::time::timeout(REQUEST_READ_TIMEOUT, read_frame(&mut recv, MAX_REQUEST_BYTES)).await {
        Ok(Ok(body)) => body,
        // Why: 길이만 보고 끊는다. 본문을 읽지 않으므로 큰 요청이 메모리를 차지하지 못한다.
        Ok(Err(FrameError::TooLarge)) => {
            conn.close(VarInt::from_u32(close::TOO_LARGE), b"");
            return;
        }
        _ => {
            let _ = send.reset(VarInt::from_u32(0));
            return;
        }
    };
    let response = mcp.handle_json(scope, &body).await.unwrap_or_default();
    let _ = write_frame(&mut send, &response).await;
}
