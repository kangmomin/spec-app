//! WebSocket `GET /api/projects/{id}/live`: 업그레이드 전 판정(503·403·401·404·429)과 연결 1개의 작업.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;
use spec_core::access::{Access, access};
use spec_core::collab::codes::{
    self, CLOSE_NO_ACCESS, CLOSE_RATE_LIMITED, CLOSE_RESTART, CLOSE_UNAUTHENTICATED,
};
use spec_core::collab::frame::{Frame, FrameKind, SMALL_FRAME_MAX, max_frame_bytes};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::hub::{MAX_CONNS_PER_USER, OpenError, member};
use super::room::{Applied, Cmd, ConnId, Room, frame_bytes};
use crate::AppState;
use crate::error::{ApiError, ErrorCode};
use crate::manifest::DocLookup;
use crate::projects::{Membership, member_or_404, membership};
use crate::session::{Credential, CurrentUser, credential};

/// 연결 1개가 1초에 보낼 수 있는 메시지 수.
pub const MESSAGES_PER_SEC: u32 = 50;
/// 연결 1개가 1초에 보낼 수 있는 join 수.
pub const JOINS_PER_SEC: u32 = 5;
/// 연결 1개가 동시에 들어갈 수 있는 문서 방 수.
pub const MAX_JOINED: usize = 50;
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENT_LIMIT: Duration = Duration::from_secs(90);
const RECHECK_EVERY: Duration = Duration::from_secs(60);
const OUTBOX: usize = 1024;
/// 받는 쪽이 밀려 보낼 곳이 찼을 때의 닫기 코드(다시 연결하면 sv 차이로 따라잡는다).
const CLOSE_OVERLOADED: u16 = 1013;
const CLOSE_INTERNAL: u16 = 1011;
const CLOSE_SILENT: u16 = 1001;
/// 이보다 큰 update는 blocking 스레드에서 적용한다.
const BLOCKING_APPLY_BYTES: usize = 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new().route("/projects/{id}/live", get(upgrade))
}

async fn upgrade(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    user: Result<CurrentUser, ApiError>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if !state.config.live_enabled {
        return ApiError::new(ErrorCode::Unavailable).into_response();
    }
    // Why: 브라우저는 다른 사이트에서 연 WebSocket에도 쿠키를 붙이므로 쿠키 인증은 같은 출처만 받는다.
    if matches!(credential(&headers, &state.config), Credential::Cookie(_)) {
        let same_origin = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|o| o == state.config.public_origin());
        if !same_origin {
            return ApiError::new(ErrorCode::Forbidden).into_response();
        }
    }
    let user = match user {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = member_or_404(&state, &id, user.user_id).await {
        return e.into_response();
    }
    if state.hub.user_conn_count(user.user_id) >= MAX_CONNS_PER_USER {
        return ApiError::new(ErrorCode::RateLimited).into_response();
    }
    let ws = match ws {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    let doc_max = usize::try_from(state.config.doc_max_bytes).unwrap_or(usize::MAX);
    let max = max_frame_bytes(FrameKind::Update, doc_max).saturating_add(SMALL_FRAME_MAX);
    ws.max_message_size(max)
        .max_frame_size(max)
        .on_upgrade(move |socket| async move {
            Conn::new(state, id, user).run(socket).await;
        })
}

struct Joined {
    room: Arc<Room>,
    editable: bool,
}

struct Window {
    start: Instant,
    count: u32,
}

impl Window {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            count: 0,
        }
    }

    /// 이 1초 창의 수를 1 늘린다. 반환: 상한 안인지.
    fn hit(&mut self, limit: u32) -> bool {
        let now = Instant::now();
        if now.duration_since(self.start) >= Duration::from_secs(1) {
            self.start = now;
            self.count = 0;
        }
        self.count += 1;
        self.count <= limit
    }
}

#[derive(Deserialize)]
struct JoinOpts {
    #[serde(default)]
    background: bool,
}

#[derive(Deserialize)]
struct SeqJson {
    seq: Option<u64>,
}

type Flow = ControlFlow<u16>;

struct Conn {
    state: AppState,
    project_id: String,
    user: CurrentUser,
    id: ConnId,
    tx: mpsc::Sender<Cmd>,
    rx: mpsc::Receiver<Cmd>,
    kill: CancellationToken,
    joined: HashMap<String, Joined>,
    messages: Window,
    joins: Window,
    last_recv: Instant,
    doc_max: usize,
}

fn error_frame(doc_id: &str, code: &str, message: &str, seq: Option<u64>) -> Frame {
    let body = match seq {
        Some(seq) => json!({ "code": code, "message": message, "seq": seq }),
        None => json!({ "code": code, "message": message }),
    };
    Frame::new(FrameKind::Error, doc_id).with_json(&body)
}

fn gone_frame(doc_id: &str, reason: &str) -> Frame {
    Frame::new(FrameKind::Gone, doc_id).with_json(&json!({ "reason": reason }))
}

impl Conn {
    fn new(state: AppState, project_id: String, user: CurrentUser) -> Self {
        let (tx, rx) = mpsc::channel(OUTBOX);
        let kill = CancellationToken::new();
        let id = state.hub.register(
            &project_id,
            user.user_id,
            user.token_hash,
            tx.clone(),
            kill.clone(),
        );
        let doc_max = usize::try_from(state.config.doc_max_bytes).unwrap_or(usize::MAX);
        Self {
            state,
            project_id,
            user,
            id,
            tx,
            rx,
            kill,
            joined: HashMap::new(),
            messages: Window::new(),
            joins: Window::new(),
            last_recv: Instant::now(),
            doc_max,
        }
    }

    async fn run(mut self, mut socket: WebSocket) {
        let cancel = self.state.hub.cancel_token();
        let start = tokio::time::Instant::now();
        let mut ping = tokio::time::interval_at(start + PING_EVERY, PING_EVERY);
        let mut recheck = tokio::time::interval_at(start + RECHECK_EVERY, RECHECK_EVERY);
        let close_code = loop {
            let flow = tokio::select! {
                biased;
                _ = cancel.cancelled() => Flow::Break(CLOSE_RESTART),
                _ = self.kill.cancelled() => Flow::Break(CLOSE_OVERLOADED),
                cmd = self.rx.recv() => match cmd {
                    Some(cmd) => self.on_cmd(&mut socket, cmd).await,
                    None => Flow::Break(CLOSE_RESTART),
                },
                msg = socket.recv() => match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        self.last_recv = Instant::now();
                        self.on_binary(&mut socket, &bytes).await
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        self.leave_all();
                        self.state.hub.unregister(self.id);
                        return;
                    }
                    Some(Ok(_)) => {
                        self.last_recv = Instant::now();
                        Flow::Continue(())
                    }
                },
                _ = ping.tick() => {
                    if self.last_recv.elapsed() > SILENT_LIMIT {
                        Flow::Break(CLOSE_SILENT)
                    } else {
                        send(&mut socket, &Frame::new(FrameKind::Ping, "")).await
                    }
                }
                _ = recheck.tick() => self.recheck(&mut socket, true).await,
            };
            if let Flow::Break(code) = flow {
                break code;
            }
        };
        self.leave_all();
        self.state.hub.unregister(self.id);
        close(socket, close_code).await;
    }

    fn leave_all(&mut self) {
        for (_, j) in self.joined.drain() {
            j.room.leave(self.id);
        }
    }

    async fn on_cmd(&mut self, socket: &mut WebSocket, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Frame(bytes) => send_bytes(socket, bytes).await,
            Cmd::Close(code) => Flow::Break(code),
            Cmd::Recheck => self.recheck(socket, false).await,
            Cmd::Gone { doc_id, reason } => {
                if self.joined.remove(&doc_id).is_some() {
                    send(socket, &gone_frame(&doc_id, reason)).await
                } else {
                    Flow::Continue(())
                }
            }
        }
    }

    async fn on_binary(&mut self, socket: &mut WebSocket, bytes: &[u8]) -> Flow {
        if !self.messages.hit(MESSAGES_PER_SEC) {
            return Flow::Break(CLOSE_RATE_LIMITED);
        }
        let frame = match Frame::decode_limited(bytes, self.doc_max) {
            Ok(f) => f,
            Err(e) => {
                let msg = if e.code() == codes::TOO_LARGE {
                    "프레임이 너무 큽니다"
                } else {
                    "프레임을 읽을 수 없습니다"
                };
                return send(socket, &error_frame("", e.code(), msg, None)).await;
            }
        };
        match frame.kind {
            FrameKind::Join => self.on_join(socket, frame).await,
            FrameKind::Update => self.on_update(socket, frame).await,
            FrameKind::Leave => {
                if let Some(j) = self.joined.remove(&frame.doc_id) {
                    j.room.leave(self.id);
                }
                Flow::Continue(())
            }
            FrameKind::Ping => send(socket, &Frame::new(FrameKind::Pong, "")).await,
            FrameKind::Pong => Flow::Continue(()),
            _ => {
                let f = error_frame(
                    &frame.doc_id,
                    codes::BAD_REQUEST,
                    "보낼 수 없는 프레임입니다",
                    None,
                );
                send(socket, &f).await
            }
        }
    }

    async fn on_join(&mut self, socket: &mut WebSocket, frame: Frame) -> Flow {
        if !self.joins.hit(JOINS_PER_SEC) {
            return Flow::Break(CLOSE_RATE_LIMITED);
        }
        let doc_id = frame.doc_id.clone();
        if doc_id.is_empty() {
            let f = error_frame("", codes::BAD_REQUEST, "문서 id가 없습니다", None);
            return send(socket, &f).await;
        }
        let background = frame
            .json::<JoinOpts>()
            .ok()
            .flatten()
            .is_some_and(|o| o.background);
        if !self.joined.contains_key(&doc_id) && self.joined.len() >= MAX_JOINED {
            let f = error_frame(
                &doc_id,
                codes::RATE_LIMITED,
                "동시에 열 수 있는 문서 수를 넘었습니다",
                None,
            );
            return send(socket, &f).await;
        }
        let m = match self.membership().await {
            Ok(Some(m)) => m,
            Ok(None) => return Flow::Break(CLOSE_NO_ACCESS),
            Err(code) => return Flow::Break(code),
        };
        let index = match self
            .state
            .heads
            .get(&self.state.config, &self.project_id)
            .await
        {
            Ok(i) => i,
            Err(_) => return Flow::Break(CLOSE_INTERNAL),
        };
        let doc = match index.doc(&doc_id) {
            DocLookup::Found(d) => d.clone(),
            DocLookup::Duplicate(rels) => {
                let visible = rels
                    .iter()
                    .any(|r| access(m.role, &m.grants, r) >= Access::View);
                let reason = if visible { "unsupported" } else { "hidden" };
                return send(socket, &gone_frame(&doc_id, reason)).await;
            }
            DocLookup::Missing => return send(socket, &gone_frame(&doc_id, "hidden")).await,
        };
        let acc = access(m.role, &m.grants, &doc.rel);
        if acc < Access::View {
            return send(socket, &gone_frame(&doc_id, "hidden")).await;
        }
        if !doc.syncable {
            return send(socket, &gone_frame(&doc_id, "unsupported")).await;
        }
        if let Some(old) = self.joined.remove(&doc_id) {
            old.room.leave(self.id);
        }
        let mut joined = None;
        for _ in 0..3 {
            let room = match self.state.hub.open_room(&self.project_id, &doc).await {
                Ok(r) => r,
                Err(OpenError::Busy) => {
                    let f = error_frame(
                        &doc_id,
                        codes::RATE_LIMITED,
                        "서버가 바빠 문서를 열 수 없습니다",
                        None,
                    );
                    return send(socket, &f).await;
                }
                Err(OpenError::Unsupported) => {
                    return send(socket, &gone_frame(&doc_id, "unsupported")).await;
                }
                Err(OpenError::Failed) => return Flow::Break(CLOSE_INTERNAL),
            };
            let who = member(
                self.user.user_id,
                &self.user.name,
                background,
                &self.tx,
                &self.kill,
            );
            if let Some(info) = room.join(self.id, who, &frame.sv) {
                joined = Some((room, info));
                break;
            }
        }
        let Some((room, info)) = joined else {
            return Flow::Break(CLOSE_INTERNAL);
        };
        let editable = acc >= Access::Edit;
        self.joined
            .insert(doc_id.clone(), Joined { room, editable });
        let reply = Frame::new(FrameKind::Joined, &doc_id)
            .with_json(&json!({
                "gen": info.generation,
                "editable": editable,
                "path": doc.path,
                "title": doc.title,
            }))
            .with_bin(info.diff)
            .with_sv(info.sv);
        if let Flow::Break(code) = send(socket, &reply).await {
            return Flow::Break(code);
        }
        send(
            socket,
            &Frame::new(FrameKind::Saved, &doc_id).with_sv(info.saved_sv),
        )
        .await
    }

    async fn on_update(&mut self, socket: &mut WebSocket, frame: Frame) -> Flow {
        let seq = match frame.json::<SeqJson>() {
            Ok(v) => v.and_then(|s| s.seq),
            Err(_) => {
                let f = error_frame(
                    &frame.doc_id,
                    codes::BAD_REQUEST,
                    "JSON을 읽을 수 없습니다",
                    None,
                );
                return send(socket, &f).await;
            }
        };
        let doc_id = frame.doc_id.clone();
        let Some(j) = self.joined.get(&doc_id) else {
            let f = error_frame(&doc_id, codes::BAD_REQUEST, "들어가지 않은 문서입니다", seq);
            return send(socket, &f).await;
        };
        if !j.editable {
            let f = error_frame(&doc_id, codes::FORBIDDEN, "편집 권한이 없습니다", seq);
            return send(socket, &f).await;
        }
        if frame.bin.is_empty() {
            let f = error_frame(&doc_id, codes::BAD_REQUEST, "변경 내용이 없습니다", seq);
            return send(socket, &f).await;
        }
        let room = j.room.clone();
        let max_state = self.doc_max.saturating_mul(2);
        let (conn, uid) = (self.id, self.user.user_id);
        let applied = if frame.bin.len() > BLOCKING_APPLY_BYTES {
            let r = room.clone();
            let bin = frame.bin;
            match tokio::task::spawn_blocking(move || r.apply(conn, uid, &bin, max_state)).await {
                Ok(a) => a,
                Err(_) => Applied::Broken,
            }
        } else {
            room.apply(conn, uid, &frame.bin, max_state)
        };
        let f = match applied {
            Applied::Ok => Frame::new(FrameKind::Ack, &doc_id).with_json(&json!({ "seq": seq })),
            Applied::TooLarge => error_frame(
                &doc_id,
                codes::TOO_LARGE,
                "문서 상태가 상한을 넘습니다",
                seq,
            ),
            Applied::Invalid => error_frame(
                &doc_id,
                codes::BAD_REQUEST,
                "변경 내용을 읽을 수 없습니다",
                seq,
            ),
            Applied::Gone => {
                self.joined.remove(&doc_id);
                gone_frame(&doc_id, "deleted")
            }
            Applied::Broken => {
                self.joined.remove(&doc_id);
                self.state.hub.room_broken(&room);
                return Flow::Break(CLOSE_RESTART);
            }
        };
        send(socket, &f).await
    }

    async fn membership(&self) -> Result<Option<Membership>, u16> {
        membership(&self.state.pool, &self.project_id, self.user.user_id)
            .await
            .map_err(|e| {
                eprintln!("멤버십 확인 실패: {}", e.message);
                CLOSE_INTERNAL
            })
    }

    /// 재판정: (주기면) 세션 → 멤버십 → 들어간 문서마다 권한.
    async fn recheck(&mut self, socket: &mut WebSocket, periodic: bool) -> Flow {
        if periodic {
            let alive: Result<Option<(i32,)>, _> = sqlx::query_as(
                "SELECT 1 FROM sessions WHERE token_hash = $1 AND kind = $2 AND expires_at > now()",
            )
            .bind(self.user.token_hash.as_slice())
            .bind(self.user.kind.as_str())
            .fetch_optional(&self.state.pool)
            .await;
            match alive {
                Ok(Some(_)) => {}
                Ok(None) => return Flow::Break(CLOSE_UNAUTHENTICATED),
                Err(e) => {
                    eprintln!("세션 확인 실패: {e}");
                    return Flow::Continue(());
                }
            }
        }
        let m = match self.membership().await {
            Ok(Some(m)) => m,
            Ok(None) => return Flow::Break(CLOSE_NO_ACCESS),
            Err(_) => return Flow::Continue(()),
        };
        let mut frames = Vec::new();
        let mut hidden = Vec::new();
        for (doc_id, j) in self.joined.iter_mut() {
            let rel = j.room.location().rel;
            let acc = access(m.role, &m.grants, &rel);
            if acc < Access::View {
                hidden.push(doc_id.clone());
                continue;
            }
            let editable = acc >= Access::Edit;
            if editable != j.editable {
                j.editable = editable;
                frames.push(
                    Frame::new(FrameKind::Access, doc_id)
                        .with_json(&json!({ "editable": editable })),
                );
            }
        }
        for doc_id in hidden {
            if let Some(j) = self.joined.remove(&doc_id) {
                j.room.leave(self.id);
            }
            frames.push(gone_frame(&doc_id, "hidden"));
        }
        for f in frames {
            if let Flow::Break(code) = send(socket, &f).await {
                return Flow::Break(code);
            }
        }
        Flow::Continue(())
    }
}

async fn send(socket: &mut WebSocket, frame: &Frame) -> Flow {
    send_bytes(socket, frame_bytes(frame)).await
}

async fn send_bytes(socket: &mut WebSocket, bytes: axum::body::Bytes) -> Flow {
    match socket.send(Message::Binary(bytes)).await {
        Ok(()) => Flow::Continue(()),
        // Why: 보내기가 실패하면 연결이 이미 끊긴 것이다. 닫기 코드는 전달되지 않는다.
        Err(_) => Flow::Break(CLOSE_SILENT),
    }
}

/// 닫기 프레임을 보내고 상대의 닫기 응답까지 받는다(남은 입력을 읽어야 닫기 프레임이 버려지지 않는다).
async fn close(mut socket: WebSocket, code: u16) {
    let frame = CloseFrame {
        code,
        reason: "".into(),
    };
    if socket.send(Message::Close(Some(frame))).await.is_err() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(msg)) = socket.recv().await {
            if matches!(msg, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
}
