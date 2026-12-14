use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, Incoming, QuicTransportConfig, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointId, SecretKey};
use spec_remote_proto::{
    ALPN, AccessKey, AuthRequest, AuthResponse, FrameError, MAX_AUTH_BYTES, MAX_REQUEST_BYTES, Network, Scope, close, read_frame,
    write_frame,
};
use tauri::async_runtime::{self, JoinHandle};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{Authed, Denied, Shared};
use crate::mcp::{JsonHandler, ToolDeps};

pub const MAX_CONNECTIONS: usize = 4;
pub const MAX_CONNECTIONS_PER_KEY: usize = 2;
// Why: 인증 전 연결은 인증 후 연결과 따로 센다. 인증하지 않은 연결이 맞는 key를 가진 사용자의 자리를 차지하지 못한다.
const MAX_PENDING: usize = 8;
pub const MAX_STREAMS: u32 = 8;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(60);
const REJECT_FLUSH: Duration = Duration::from_secs(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub struct Timeouts {
    pub auth: Duration,
    pub idle: Duration,
    pub write: Duration,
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
    // Why: 상대가 동시에 열 수 있는 스트림 수를 QUIC 단계에서 제한한다. 인증 전에는 인증 스트림 1개만 열 수 있고, 인증 뒤에 늘린다.
    // 한 방향 스트림과 datagram은 쓰지 않으므로 받지 않는다.
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .datagram_receive_buffer_size(None)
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
    let pending = Arc::new(Semaphore::new(MAX_PENDING));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { break };
                // Why: 주소를 확인하지 않은 첫 시도에는 retry 패킷만 보낸다. 직접 연결에서는 위조한 주소로 자리와 핸드셰이크 비용을 쓰게 할 수 없다.
                if !incoming.remote_addr_validated() {
                    if let Err(e) = incoming.retry() {
                        e.into_incoming().refuse();
                    }
                    continue;
                }
                // Why: 인증 후 자리가 모두 찼으면 인증해도 받을 수 없으므로 핸드셰이크를 하지 않고 거절한다.
                match pending.clone().try_acquire_owned() {
                    Ok(permit) if !ctx.shared.is_full() => {
                        let ctx = ctx.clone();
                        tasks.spawn(async move { handle_connection(&ctx, incoming, permit).await });
                    }
                    _ => incoming.refuse(),
                }
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    tasks.shutdown().await;
    endpoint.close().await;
}

async fn handle_connection(ctx: &Ctx, incoming: Incoming, pending: OwnedSemaphorePermit) {
    // Why: 0-RTT를 쓰지 않는다. 핸드셰이크가 끝난 뒤에만 스트림을 읽으므로 다시 보낸 0-RTT 데이터로 인증·요청이 실행되지 않는다.
    let Ok(Ok(conn)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming).await else { return };
    let peer = conn.remote_id();
    if ctx.shared.limiter().is_blocked(&peer, Instant::now()) {
        conn.close(VarInt::from_u32(close::BLOCKED), b"");
        return;
    }
    let result = tokio::time::timeout(ctx.timeouts.auth, authenticate(ctx, &conn)).await;
    drop(pending);
    let code = match result {
        Ok(Ok(authed)) => {
            ctx.shared.limiter().record_success(&peer);
            serve(ctx, conn, authed).await;
            return;
        }
        // Why: 맞는 key이므로 실패로 세지 않는다.
        Ok(Err(close::BUSY)) => {
            conn.close(VarInt::from_u32(close::BUSY), b"");
            return;
        }
        Ok(Err(code)) => code,
        Err(_) => close::PROTOCOL,
    };
    ctx.shared.limiter().record_failure(peer, Instant::now());
    conn.close(VarInt::from_u32(code), b"");
}

// Why: 연결마다 첫 스트림에서 1번만 인증한다. 인증 전에는 QUIC이 스트림을 1개만 허용하고, 인증 메시지를 읽는 동안 다른 스트림이 오면 끊는다.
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
    let authed = match ctx.shared.authenticate(&key.hash(), conn) {
        Ok(authed) => authed,
        Err(Denied::Busy) => return Err(close::BUSY),
        Err(Denied::UnknownKey) => {
            let reply = serde_json::to_vec(&AuthResponse { ok: false, scope: None }).unwrap_or_default();
            if write_frame(&mut send, &reply).await.is_ok() {
                let _ = tokio::time::timeout(REJECT_FLUSH, send.stopped()).await;
            }
            return Err(close::AUTH_FAILED);
        }
    };
    // Why: 응답보다 먼저 한도를 늘려서, 연결 프로그램이 응답을 받자마자 요청 스트림을 열 수 있게 한다.
    conn.set_max_concurrent_bi_streams(VarInt::from_u32(MAX_STREAMS));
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
                tasks.spawn(handle_stream(ctx.mcp.clone(), authed.scope, ctx.timeouts.write, conn.clone(), send, recv));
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

async fn handle_stream(mcp: JsonHandler, scope: Scope, write_timeout: Duration, conn: Connection, mut send: SendStream, mut recv: RecvStream) {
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
    // Why: 응답을 읽지 않는 상대가 작업과 메모리를 계속 잡지 못하게 한다. 제한 시간을 넘기면 보내지 않은 부분과 함께 스트림을 버린다.
    if tokio::time::timeout(write_timeout, write_frame(&mut send, &response)).await.is_err() {
        let _ = send.reset(VarInt::from_u32(0));
    }
}
