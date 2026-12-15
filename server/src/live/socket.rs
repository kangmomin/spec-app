//! WebSocket `GET /api/projects/{id}/live`: 업그레이드 전 판정(503·403·401·404·429)과 연결 1개의 작업.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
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
    is_valid_doc_id,
};
use spec_core::collab::frame::{Frame, FrameKind, SMALL_FRAME_MAX, max_frame_bytes};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::hub::{OpenError, Registration};
use super::room::{Applied, Cmd, ConnId, Outbox, Room, frame_bytes};
use crate::AppState;
use crate::error::{ApiError, ErrorCode};
use crate::manifest::DocLookup;
use crate::projects::{Membership, member_or_404, membership};
use crate::session::{Credential, CurrentUser, credential};

/// 연결 1개가 1초에 보낼 수 있는 메시지 수(바이너리·글자·WebSocket 제어 프레임 모두).
pub const MESSAGES_PER_SEC: u32 = 50;
/// 연결 1개가 1초에 보낼 수 있는 join 수.
pub const JOINS_PER_SEC: u32 = 5;
/// 연결 1개가 동시에 들어갈 수 있는 문서 방 수.
pub const MAX_JOINED: usize = 50;
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENT_LIMIT: Duration = Duration::from_secs(90);
const RECHECK_EVERY: Duration = Duration::from_secs(60);
/// 재판정 DB 오류가 이만큼 이어지면 연결을 닫는다.
pub const RECHECK_FAIL_LIMIT: u32 = 3;
/// 보낼 대기열의 명령 수 상한.
const OUTBOX: usize = 1024;
/// 보낼 대기열의 바이트 상한 = update 프레임 최대 크기의 이 배수.
const OUTBOX_FRAMES: usize = 4;
/// 프레임 1개를 보내는 시간 상한(받는 쪽이 읽지 않으면 끊는다).
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// 받는 쪽이 밀려 보낼 곳이 찼을 때의 닫기 코드(다시 연결하면 sv 차이로 따라잡는다).
const CLOSE_OVERLOADED: u16 = 1013;
const CLOSE_INTERNAL: u16 = 1011;
const CLOSE_SILENT: u16 = 1001;
/// 이보다 큰 update는 blocking 스레드에서 적용한다.
const BLOCKING_APPLY_BYTES: usize = 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new().route("/projects/{id}/live", get(upgrade))
}

/// 연결 1개의 보낼 대기열 바이트 상한.
pub fn outbox_max_bytes(doc_max: usize) -> usize {
    max_frame_bytes(FrameKind::Update, doc_max).saturating_mul(OUTBOX_FRAMES)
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
    let doc_max = usize::try_from(state.config.doc_max_bytes).unwrap_or(usize::MAX);
    let (tx, rx) = mpsc::channel(OUTBOX);
    let kill = CancellationToken::new();
    let out = Outbox::new(tx, outbox_max_bytes(doc_max), kill.clone());
    // Why: 세기와 등록을 한 번에 해야 동시에 붙는 연결이 사용자 상한을 넘지 않는다.
    // 업그레이드가 끝나지 않으면 `reg`를 버리면서 등록이 풀린다.
    let Some(reg) = state
        .hub
        .try_register(&id, user.user_id, user.token_hash, out.clone())
    else {
        return ApiError::new(ErrorCode::RateLimited).into_response();
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    let max = max_frame_bytes(FrameKind::Update, doc_max).saturating_add(SMALL_FRAME_MAX);
    ws.max_message_size(max)
        .max_frame_size(max)
        .on_upgrade(move |socket| async move {
            let conn = Conn {
                state,
                project_id: id,
                user,
                id: reg.id,
                reg: Some(reg),
                rx,
                out,
                kill,
                joined: HashMap::new(),
                messages: Window::new(),
                joins: Window::new(),
                last_recv: Instant::now(),
                doc_max,
                recheck_fails: Streak::default(),
            };
            conn.run(socket).await;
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

/// 연속 실패 수.
#[derive(Default)]
struct Streak(u32);

impl Streak {
    /// 실패 1번. 반환: 상한에 닿았는지.
    fn fail(&mut self) -> bool {
        self.0 += 1;
        self.0 >= RECHECK_FAIL_LIMIT
    }

    fn ok(&mut self) {
        self.0 = 0;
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

/// 소켓 쓰기 쪽. 보내기는 시간 상한이 있고, 연결 kill·서버 종료가 오면 바로 멈춘다.
struct Link {
    socket: WebSocket,
    kill: CancellationToken,
    cancel: CancellationToken,
}

impl Link {
    async fn send(&mut self, frame: &Frame) -> Flow {
        self.send_bytes(frame_bytes(frame)).await
    }

    async fn send_bytes(&mut self, bytes: Bytes) -> Flow {
        let Link {
            socket,
            kill,
            cancel,
        } = self;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Flow::Break(CLOSE_RESTART),
            _ = kill.cancelled() => Flow::Break(CLOSE_OVERLOADED),
            sent = tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::Binary(bytes))) => match sent {
                Ok(Ok(())) => Flow::Continue(()),
                // Why: 보내기가 실패하거나 너무 오래 걸리면 연결이 끊긴 것으로 본다. 닫기 코드는 전달되지 않을 수 있다.
                _ => Flow::Break(CLOSE_SILENT),
            },
        }
    }

    /// 닫기 프레임을 보내고 상대의 닫기 응답까지 받는다(남은 입력을 읽어야 닫기 프레임이 버려지지 않는다).
    async fn close(mut self, code: u16) {
        let frame = CloseFrame {
            code,
            reason: "".into(),
        };
        let sent =
            tokio::time::timeout(CLOSE_TIMEOUT, self.socket.send(Message::Close(Some(frame))))
                .await;
        if !matches!(sent, Ok(Ok(()))) {
            return;
        }
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
            while let Some(Ok(msg)) = self.socket.recv().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        })
        .await;
    }
}

struct Conn {
    state: AppState,
    project_id: String,
    user: CurrentUser,
    id: ConnId,
    /// 등록. 버리면 등록이 풀린다(Drop 포함).
    reg: Option<Registration>,
    rx: mpsc::Receiver<Cmd>,
    out: Outbox,
    kill: CancellationToken,
    joined: HashMap<String, Joined>,
    messages: Window,
    joins: Window,
    last_recv: Instant,
    doc_max: usize,
    recheck_fails: Streak,
}

impl Drop for Conn {
    // Why: 어떤 경로로 끝나든(panic 포함) 방에서 나가야 방이 연결 없는 방으로 내려간다. 등록 해제는 `reg`가 한다.
    fn drop(&mut self) {
        self.leave_all();
    }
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

/// 크기 상한을 넘은 `update` 프레임의 머리(docId, JSON의 seq)만 읽는다. 읽을 수 없으면 빈 값.
pub fn peek_update_head(bytes: &[u8]) -> (String, Option<u64>) {
    let read = || -> Option<(String, Option<u64>)> {
        if *bytes.first()? != FrameKind::Update as u8 {
            return None;
        }
        let id_len = *bytes.get(1)? as usize;
        let id = std::str::from_utf8(bytes.get(2..2 + id_len)?).ok()?;
        let id = if is_valid_doc_id(id) { id } else { "" };
        let at = 2 + id_len;
        let len = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        if len == 0 || len > SMALL_FRAME_MAX {
            return Some((id.to_string(), None));
        }
        let seq = bytes
            .get(at + 4..at + 4 + len)
            .and_then(|json| serde_json::from_slice::<SeqJson>(json).ok())
            .and_then(|s| s.seq);
        Some((id.to_string(), seq))
    };
    read().unwrap_or_default()
}

impl Conn {
    async fn run(mut self, socket: WebSocket) {
        let cancel = self.state.hub.cancel_token();
        let mut link = Link {
            socket,
            kill: self.kill.clone(),
            cancel: cancel.clone(),
        };
        let start = tokio::time::Instant::now();
        let mut ping = tokio::time::interval_at(start + PING_EVERY, PING_EVERY);
        let mut recheck = tokio::time::interval_at(start + RECHECK_EVERY, RECHECK_EVERY);
        let close_code = loop {
            let flow = tokio::select! {
                biased;
                _ = cancel.cancelled() => Flow::Break(CLOSE_RESTART),
                _ = self.kill.cancelled() => Flow::Break(CLOSE_OVERLOADED),
                cmd = self.rx.recv() => match cmd {
                    Some(cmd) => {
                        self.out.taken(&cmd);
                        self.on_cmd(&mut link, cmd).await
                    }
                    None => Flow::Break(CLOSE_RESTART),
                },
                msg = link.socket.recv() => match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        self.last_recv = Instant::now();
                        self.on_binary(&mut link, &bytes).await
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                    Some(Ok(_)) => {
                        self.last_recv = Instant::now();
                        // Why: 글자 프레임·WebSocket ping도 서버 일을 만들므로 같은 메시지 상한에 센다.
                        if self.messages.hit(MESSAGES_PER_SEC) {
                            Flow::Continue(())
                        } else {
                            Flow::Break(CLOSE_RATE_LIMITED)
                        }
                    }
                },
                _ = ping.tick() => {
                    if self.last_recv.elapsed() > SILENT_LIMIT {
                        Flow::Break(CLOSE_SILENT)
                    } else {
                        link.send(&Frame::new(FrameKind::Ping, "")).await
                    }
                }
                _ = recheck.tick() => self.recheck(&mut link, true).await,
            };
            if let Flow::Break(code) = flow {
                break code;
            }
        };
        self.leave_all();
        // Why: 닫기 handshake(최대 몇 초)를 기다리는 동안 사용자 연결 수에 세지 않게 먼저 등록을 푼다.
        self.reg.take();
        link.close(close_code).await;
    }

    fn leave_all(&mut self) {
        for (_, j) in self.joined.drain() {
            j.room.leave(self.id);
        }
    }

    async fn on_cmd(&mut self, link: &mut Link, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Frame(bytes) => link.send_bytes(bytes).await,
            Cmd::Close(code) => Flow::Break(code),
            Cmd::Recheck => self.recheck(link, false).await,
            Cmd::Gone { doc_id, reason } => {
                if self.joined.remove(&doc_id).is_some() {
                    link.send(&gone_frame(&doc_id, reason)).await
                } else {
                    Flow::Continue(())
                }
            }
        }
    }

    async fn on_binary(&mut self, link: &mut Link, bytes: &[u8]) -> Flow {
        if !self.messages.hit(MESSAGES_PER_SEC) {
            return Flow::Break(CLOSE_RATE_LIMITED);
        }
        let frame = match Frame::decode_limited(bytes, self.doc_max) {
            Ok(f) => f,
            Err(e) => {
                let too_large = e.code() == codes::TOO_LARGE;
                // Why: 앱은 seq로 거부된 update를 찾는다. 너무 큰 update도 머리만 읽어 seq를 돌려준다.
                let (doc_id, seq) = if too_large {
                    peek_update_head(bytes)
                } else {
                    (String::new(), None)
                };
                let msg = if too_large {
                    "프레임이 너무 큽니다"
                } else {
                    "프레임을 읽을 수 없습니다"
                };
                return link.send(&error_frame(&doc_id, e.code(), msg, seq)).await;
            }
        };
        match frame.kind {
            FrameKind::Join => self.on_join(link, frame).await,
            FrameKind::Update => self.on_update(link, frame).await,
            FrameKind::Leave => {
                if let Some(j) = self.joined.remove(&frame.doc_id) {
                    j.room.leave(self.id);
                }
                Flow::Continue(())
            }
            FrameKind::Ping => link.send(&Frame::new(FrameKind::Pong, "")).await,
            FrameKind::Pong => Flow::Continue(()),
            _ => {
                let f = error_frame(
                    &frame.doc_id,
                    codes::BAD_REQUEST,
                    "보낼 수 없는 프레임입니다",
                    None,
                );
                link.send(&f).await
            }
        }
    }

    async fn on_join(&mut self, link: &mut Link, frame: Frame) -> Flow {
        if !self.joins.hit(JOINS_PER_SEC) {
            return Flow::Break(CLOSE_RATE_LIMITED);
        }
        let doc_id = frame.doc_id.clone();
        if doc_id.is_empty() {
            let f = error_frame("", codes::BAD_REQUEST, "문서 id가 없습니다", None);
            return link.send(&f).await;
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
            return link.send(&f).await;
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
                return link.send(&gone_frame(&doc_id, reason)).await;
            }
            DocLookup::Missing => return link.send(&gone_frame(&doc_id, "hidden")).await,
        };
        let acc = access(m.role, &m.grants, &doc.rel);
        if acc < Access::View {
            return link.send(&gone_frame(&doc_id, "hidden")).await;
        }
        if !doc.syncable {
            return link.send(&gone_frame(&doc_id, "unsupported")).await;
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
                    return link.send(&f).await;
                }
                Err(OpenError::Unsupported) => {
                    return link.send(&gone_frame(&doc_id, "unsupported")).await;
                }
                Err(OpenError::Deleted) => {
                    return link.send(&gone_frame(&doc_id, "deleted")).await;
                }
                Err(OpenError::Failed) => return Flow::Break(CLOSE_INTERNAL),
            };
            let who = self.state.hub.member(
                &self.project_id,
                self.user.user_id,
                &self.user.name,
                background,
                &self.out,
            );
            let (r, conn, sv) = (room.clone(), self.id, frame.sv.clone());
            // Why: 차이 update encode는 큰 문서에서 오래 걸리므로 async 작업 스레드를 막지 않게 한다.
            let info = tokio::task::spawn_blocking(move || r.join(conn, who, &sv))
                .await
                .ok()
                .flatten();
            if let Some(info) = info {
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
                "path": info.location.path,
                "title": info.location.title,
            }))
            .with_bin(info.diff)
            .with_sv(info.sv);
        if let Flow::Break(code) = link.send(&reply).await {
            return Flow::Break(code);
        }
        link.send(&Frame::new(FrameKind::Saved, &doc_id).with_sv(info.saved_sv))
            .await
    }

    async fn on_update(&mut self, link: &mut Link, frame: Frame) -> Flow {
        let seq = match frame.json::<SeqJson>() {
            Ok(v) => v.and_then(|s| s.seq),
            Err(_) => {
                let f = error_frame(
                    &frame.doc_id,
                    codes::BAD_REQUEST,
                    "JSON을 읽을 수 없습니다",
                    None,
                );
                return link.send(&f).await;
            }
        };
        let doc_id = frame.doc_id.clone();
        let Some(j) = self.joined.get(&doc_id) else {
            let f = error_frame(&doc_id, codes::BAD_REQUEST, "들어가지 않은 문서입니다", seq);
            return link.send(&f).await;
        };
        if !j.editable {
            let f = error_frame(&doc_id, codes::FORBIDDEN, "편집 권한이 없습니다", seq);
            return link.send(&f).await;
        }
        if frame.bin.is_empty() {
            let f = error_frame(&doc_id, codes::BAD_REQUEST, "변경 내용이 없습니다", seq);
            return link.send(&f).await;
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
        link.send(&f).await
    }

    async fn membership(&self) -> Result<Option<Membership>, u16> {
        membership(&self.state.pool, &self.project_id, self.user.user_id)
            .await
            .map_err(|e| {
                eprintln!("멤버십 확인 실패: {}", e.message);
                CLOSE_INTERNAL
            })
    }

    fn recheck_failed(&mut self) -> Flow {
        if self.recheck_fails.fail() {
            Flow::Break(CLOSE_INTERNAL)
        } else {
            Flow::Continue(())
        }
    }

    /// 재판정: (주기면) 세션 → 멤버십 → 들어간 문서마다 최신 HEAD에 있는지와 권한.
    async fn recheck(&mut self, link: &mut Link, periodic: bool) -> Flow {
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
                    return self.recheck_failed();
                }
            }
        }
        let m = match self.membership().await {
            Ok(Some(m)) => m,
            Ok(None) => return Flow::Break(CLOSE_NO_ACCESS),
            Err(_) => return self.recheck_failed(),
        };
        self.recheck_fails.ok();
        let index = match self
            .state
            .heads
            .get(&self.state.config, &self.project_id)
            .await
        {
            Ok(i) => Some(i),
            Err(e) => {
                eprintln!("재판정 HEAD 색인 실패: {}", e.message);
                None
            }
        };
        let mut frames = Vec::new();
        let mut gone: Vec<(String, &'static str)> = Vec::new();
        for (doc_id, j) in self.joined.iter_mut() {
            let rel = match index.as_deref().map(|i| i.doc(doc_id)) {
                Some(DocLookup::Missing) => {
                    gone.push((doc_id.clone(), "deleted"));
                    continue;
                }
                Some(DocLookup::Duplicate(_)) => {
                    gone.push((doc_id.clone(), "unsupported"));
                    continue;
                }
                Some(DocLookup::Found(d)) => d.rel.clone(),
                None => j.room.location().rel,
            };
            let acc = access(m.role, &m.grants, &rel);
            if acc < Access::View {
                gone.push((doc_id.clone(), "hidden"));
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
        for (doc_id, reason) in gone {
            if let Some(j) = self.joined.remove(&doc_id) {
                j.room.leave(self.id);
            }
            frames.push(gone_frame(&doc_id, reason));
        }
        for f in frames {
            if let Flow::Break(code) = link.send(&f).await {
                return Flow::Break(code);
            }
        }
        Flow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_reads_seq_of_oversized_update() {
        let frame = Frame::new(FrameKind::Update, "PAY-1")
            .with_json(&json!({ "seq": 42 }))
            .with_bin(vec![7u8; 1000]);
        let bytes = frame.encode().unwrap();
        assert_eq!(peek_update_head(&bytes), ("PAY-1".to_string(), Some(42)));
        assert_eq!(
            peek_update_head(&bytes[..20]),
            ("PAY-1".to_string(), None),
            "JSON이 잘렸으면 seq 없음"
        );
    }

    #[test]
    fn peek_ignores_other_kinds_and_garbage() {
        let join = Frame::new(FrameKind::Join, "PAY-1")
            .with_json(&json!({ "seq": 1 }))
            .encode()
            .unwrap();
        assert_eq!(peek_update_head(&join), (String::new(), None));
        assert_eq!(peek_update_head(&[]), (String::new(), None));
        let mut bad_id = Frame::new(FrameKind::Update, "")
            .with_json(&json!({ "seq": 3 }))
            .encode()
            .unwrap();
        bad_id[1] = 3;
        bad_id.splice(2..2, b"../".iter().copied());
        assert_eq!(peek_update_head(&bad_id), (String::new(), Some(3)));
    }

    #[test]
    fn recheck_streak_closes_after_three_failures_in_a_row() {
        let mut s = Streak::default();
        assert!(!s.fail());
        assert!(!s.fail());
        s.ok();
        assert!(!s.fail());
        assert!(!s.fail());
        assert!(s.fail(), "연속 3번이면 닫음");
    }

    #[test]
    fn outbox_limit_holds_several_full_size_updates() {
        let doc_max = 4 * 1024 * 1024;
        let frame = max_frame_bytes(FrameKind::Update, doc_max);
        assert_eq!(outbox_max_bytes(doc_max), frame * OUTBOX_FRAMES);
    }
}
