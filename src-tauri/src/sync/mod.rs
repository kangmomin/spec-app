//! 서버에 연결한 프로젝트의 실시간 sync: 프로젝트별 관리자, 화면 이벤트, 트리 조작·기록 중계.

pub mod client;
pub mod docs;
pub mod reconcile;
pub mod session;
pub mod store;

// Why: 테스트 파일에 아직 쓰지 않는 도우미(`two_docs`)가 있다. 테스트 파일은 이 단계에서 고치지 않는다.
#[cfg(test)]
#[allow(dead_code)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use spec_core::collab::codes;
use spec_core::collab::frame::Frame;
use spec_core::docs::{CreatedDoc, TreeNode};
use spec_core::project::ProjectCtx;
use spec_core::vcs::record::StatusInfo;
use spec_core::{AppError, ErrorCode};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use crate::server::{LinkState, ServerClient, ServerLink, read_link};
use client::{ConnectError, Ws};
use session::{DocEntry, Out, SessionInfo};
use store::{LogWriter, SyncSettings, SyncStore};

pub const SYNC_STATUS_EVENT: &str = "sync-status";
pub const SYNC_NOTICE_EVENT: &str = "sync-notice";
pub const SERVER_LINK_CHANGED_EVENT: &str = "server-link-changed";
pub const RECORDS_CHANGED_EVENT: &str = "records-changed";

// Why: 화면 `src/lib/ipc.ts`의 SyncState와 글자가 같아야 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncState {
    Off,
    Connecting,
    On,
    Offline,
    SignedOut,
    Revoked,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub enabled: bool,
    pub state: SyncState,
    /// 화면에 "보내지 않은 변경"을 표시할 문서(문서 폴더 기준 경로).
    pub pending_paths: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeKind {
    Merged,
    Removed,
    BackedUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeReason {
    Revoked,
    Hidden,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncNotice {
    pub kind: NoticeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<NoticeReason>,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocMove {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocsChanged {
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<DocMove>,
}

/// 관리자가 화면에 알리는 일. 명령 계층이 Tauri 이벤트로 바꿔 보낸다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    Status(SyncStatus),
    Notice(SyncNotice),
    DocsChanged(DocsChanged),
    ServerLinkChanged,
    RecordsChanged,
}

pub type EventSink = Arc<dyn Fn(SyncEvent) + Send + Sync>;

/// 세션 channel로 보내는 raw 프레임(`spec_core::collab::frame`).
pub type ChannelSink = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

// Why: 화면 `src/lib/ipc.ts`의 CollabReason과 글자가 같아야 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollabReason {
    Unsupported,
    MetaError,
    NoLocalState,
    Connecting,
    Viewer,
    NotInManifest,
    TooLarge,
}

/// `collab_open` 결과. `update`는 로컬 Y 전체 상태(v1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollabOpened {
    pub session: String,
    pub doc_id: String,
    pub generation: String,
    pub path: String,
    pub title: String,
    pub editable: bool,
    pub reason: Option<CollabReason>,
    pub update: Vec<u8>,
}

/// 연결된 프로젝트의 트리 조작. 경로는 문서 폴더 기준이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeOp {
    CreateFolder { parent_path: String, name: String, prefix: String },
    CreateDoc { folder_path: String, title: String },
    Rename { path: String, new_name: String },
    Move { path: String, target_folder_path: String },
    Delete { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeOpOutput {
    Folder(TreeNode),
    Doc(CreatedDoc),
    Path(String),
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordSkipped {
    pub path: String,
    pub code: ErrorCode,
}

// Why: 화면 `src/lib/ipc.ts`의 RecordInfo와 필드 이름이 같아야 한다. 로컬 기록에는 skipped가 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRecordInfo {
    pub commit_id: String,
    pub file_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<RecordSkipped>,
}

#[derive(Clone, Debug)]
pub struct SyncOptions {
    /// 재연결 대기의 처음 값과 상한(2·4·8…30초).
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    pub ping_interval: Duration,
    /// `saved`를 받지 못한 채 이 시간이 지나면 화면에 "보내지 않은 변경"을 표시한다.
    pub pending_display_after: Duration,
    /// 기록 전에 `pending` 문서가 `saved`되기를 기다리는 상한.
    pub record_wait: Duration,
    /// Y → `.md` 쓰기 디바운스.
    pub md_debounce: Duration,
    /// 앱 쪽 token bucket(서버 상한보다 낮게).
    pub joins_per_sec: u32,
    pub messages_per_sec: u32,
    /// `.ylog` group commit 단위.
    pub log_sync_interval: Duration,
    /// `.ylog`가 이 크기를 넘으면 `.ydoc`으로 합친다.
    pub log_compact_bytes: u64,
}

impl SyncOptions {
    pub fn production() -> Self {
        Self {
            reconnect_min: Duration::from_secs(2),
            reconnect_max: Duration::from_secs(30),
            ping_interval: Duration::from_secs(30),
            pending_display_after: Duration::from_secs(5),
            record_wait: Duration::from_secs(3),
            md_debounce: Duration::from_secs(1),
            joins_per_sec: 4,
            messages_per_sec: 40,
            log_sync_interval: Duration::from_millis(100),
            log_compact_bytes: 4 * 1024 * 1024,
        }
    }
}

const LINKED_EDIT_MESSAGE: &str = "서버에 연결된 프로젝트는 앱에서 편집하십시오";
const OFFLINE_MESSAGE: &str = "서버에 연결되면 할 수 있습니다";
const STATUS_TICK: Duration = Duration::from_millis(100);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 연결 1개가 끝난 이유.
enum Closed {
    Cancelled,
    Code(u16),
    Lost,
    Failed,
}

/// 관리자 상태(짧게 잡는 잠금 1개). 파일 이동·쓰기는 `Inner::fs_lock`으로 따로 차례를 맞춘다.
pub(crate) struct Core {
    enabled: bool,
    state: SyncState,
    docs: HashMap<String, DocEntry>,
    sessions: HashMap<String, SessionInfo>,
    /// `reset`으로 바뀐 옛 세션. close·flush는 ok·no-op.
    retired: HashSet<String>,
    /// docId → 문서 폴더 기준 경로(마지막 manifest).
    paths: HashMap<String, String>,
    out: Option<mpsc::UnboundedSender<Out>>,
    next_seq: u64,
    /// 서버로 보낸 update seq → (docId, 편집기 세션·seq 목록).
    sent: HashMap<u64, (String, Vec<(String, u64)>)>,
    last_status: Option<SyncStatus>,
    records_notified: bool,
    /// 내가 보낸 delete의 docId. 그 삭제는 알리지 않는다.
    own_deletes: HashSet<String>,
}

pub(crate) struct Inner {
    ctx: ProjectCtx,
    client: ServerClient,
    options: SyncOptions,
    events: EventSink,
    project_id: Option<String>,
    store: Arc<SyncStore>,
    log: LogWriter,
    core: Mutex<Core>,
    /// 문서 파일 이동·쓰기(reconcile, Y → `.md`)의 차례.
    fs_lock: tokio::sync::Mutex<()>,
    cancel: CancellationToken,
    /// 지금 연결 반복의 취소. sync를 끄면 이것만 끈다.
    conn: Mutex<Option<CancellationToken>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// 로그인·다시 켬 등으로 재연결 대기를 깨운다.
    wake: Notify,
    started: AtomicBool,
}

/// 연결된 프로젝트 1개의 sync 관리자(WebSocket 1개, 로컬 Y, `.md` 쓰기, reconcile).
pub struct SyncManager {
    inner: Arc<Inner>,
}

impl Drop for SyncManager {
    fn drop(&mut self) {
        self.inner.cancel.cancel();
    }
}

impl SyncManager {
    pub fn new(ctx: ProjectCtx, client: ServerClient, options: SyncOptions, events: EventSink) -> Self {
        let link = read_link(ctx.root()).ok().flatten();
        let project_id = link.map(|l| l.project_id);
        let store = Arc::new(SyncStore::new(ctx.root(), project_id.as_deref().unwrap_or("none")));
        let log = LogWriter::spawn(store.clone(), options.log_sync_interval);
        let core = Core {
            enabled: false,
            state: SyncState::Off,
            docs: HashMap::new(),
            sessions: HashMap::new(),
            retired: HashSet::new(),
            paths: HashMap::new(),
            out: None,
            next_seq: 0,
            sent: HashMap::new(),
            last_status: None,
            records_notified: false,
            own_deletes: HashSet::new(),
        };
        let inner = Inner {
            ctx,
            client,
            options,
            events,
            project_id,
            store,
            log,
            core: Mutex::new(core),
            fs_lock: tokio::sync::Mutex::new(()),
            cancel: CancellationToken::new(),
            conn: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
            wake: Notify::new(),
            started: AtomicBool::new(false),
        };
        Self { inner: Arc::new(inner) }
    }

    /// 설정을 읽고, 켜져 있으면 연결·첫 sync·reconcile을 한다. 시작 때 회수 확인과 `.md` 다시 만들기도 여기서 한다.
    pub async fn start(&self) -> Result<(), AppError> {
        let inner = &self.inner;
        if inner.started.swap(true, Ordering::SeqCst) || inner.project_id.is_none() {
            return Ok(());
        }
        let settings = inner.store.read_settings()?;
        {
            let mut core = lock(&inner.core);
            core.enabled = settings.enabled;
            core.state = if settings.enabled { SyncState::Connecting } else { SyncState::Off };
        }
        inner.load_paths();
        inner.load_local_docs().await;
        let ticker = tokio::spawn(status_ticker(inner.clone()));
        lock(&inner.tasks).push(ticker);
        if settings.enabled {
            inner.spawn_connection();
        }
        inner.emit_status();
        Ok(())
    }

    pub fn status(&self) -> SyncStatus {
        self.inner.compute_status(&lock(&self.inner.core))
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<SyncStatus, AppError> {
        let inner = &self.inner;
        inner.store.write_settings(&SyncSettings { enabled })?;
        let was = {
            let mut core = lock(&inner.core);
            let was = core.enabled;
            core.enabled = enabled;
            if !enabled {
                core.state = SyncState::Off;
            } else if !was {
                core.state = SyncState::Connecting;
            }
            was
        };
        if enabled && !was {
            if inner.started.load(Ordering::SeqCst) {
                inner.spawn_connection();
            }
        } else if !enabled && was {
            let token = lock(&inner.conn).take();
            if let Some(token) = token {
                token.cancel();
            }
            inner.disconnected();
        }
        inner.emit_status();
        Ok(self.status())
    }

    /// 로그인 상태가 바뀌었을 때 재연결 대기를 깨운다.
    pub fn wake(&self) {
        self.inner.wake.notify_waiters();
    }

    pub async fn open(&self, path: &str, doc_id: Option<&str>, channel: ChannelSink) -> Result<CollabOpened, AppError> {
        self.inner.open(path, doc_id, channel).await
    }

    pub async fn push(&self, session: &str, seq: u64, update: Vec<u8>) -> Result<(), AppError> {
        self.inner.push(session, seq, update).await
    }

    pub async fn flush(&self, session: &str) -> Result<(), AppError> {
        self.inner.flush(session).await
    }

    pub async fn close(&self, session: &str) -> Result<(), AppError> {
        self.inner.close(session).await
    }

    pub async fn tree_op(&self, op: TreeOp) -> Result<TreeOpOutput, AppError> {
        self.inner.tree_op(op).await
    }

    pub async fn get_status(&self) -> Result<StatusInfo, AppError> {
        self.inner.server_status().await
    }

    pub async fn record_changes(&self, reason: &str) -> Result<SyncRecordInfo, AppError> {
        self.inner.record(reason).await
    }

    pub async fn reconcile(&self) -> Result<(), AppError> {
        self.inner.require_online()?;
        self.inner.reconcile_now().await.map(|_| ())
    }

    /// 로컬 Y 쓰기 대기열이 디스크에 끝날 때까지 기다린다(앱 종료).
    pub async fn flush_all(&self) {
        let _ = self.inner.log.send(store::LogOp::Barrier).await;
    }

    /// 연결을 닫고 `.md`·로컬 Y를 디스크에 맞춘 뒤 돌아온다.
    pub async fn shutdown(&self) {
        let inner = &self.inner;
        inner.cancel.cancel();
        let tasks: Vec<JoinHandle<()>> = lock(&inner.tasks).drain(..).collect();
        for task in tasks {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, task).await;
        }
        inner.persist_all().await;
    }
}

/// 연결된 프로젝트(`.spec/server.json`이 있음)면 로컬 파일 쓰기 명령을 거부한다.
pub fn reject_local_write(root: &Path) -> Result<(), AppError> {
    match read_link(root) {
        Ok(Some(_)) | Err(_) => Err(AppError::sync_required()),
        Ok(None) => Ok(()),
    }
}

/// 로컬 MCP·원격 쓰기 도구용: 연결된 프로젝트면 FORBIDDEN.
pub fn reject_tool_write(root: &Path) -> Result<(), AppError> {
    match read_link(root) {
        Ok(Some(_)) | Err(_) => Err(AppError::new(ErrorCode::Forbidden, LINKED_EDIT_MESSAGE)),
        Ok(None) => Ok(()),
    }
}

// Why: MCP·원격 도구는 명령 계층 상태를 받지 못한다(ToolDeps 고정). 지금 열린 프로젝트의 관리자를 여기서 찾는다.
static ACTIVE: OnceLock<Mutex<Option<ActiveManager>>> = OnceLock::new();

/// 열린 프로젝트 폴더와 그 관리자.
pub(crate) type ActiveManager = (std::path::PathBuf, Arc<SyncManager>);

pub(crate) fn set_active(entry: Option<ActiveManager>) {
    *lock(ACTIVE.get_or_init(|| Mutex::new(None))) = entry;
}

/// 로그인 상태가 바뀌었을 때 열린 프로젝트의 재연결 대기를 깨운다.
pub(crate) fn wake_active() {
    if let Some((_, manager)) = lock(ACTIVE.get_or_init(|| Mutex::new(None))).as_ref() {
        manager.wake();
    }
}

pub(crate) fn active_for(root: &Path) -> Option<Arc<SyncManager>> {
    lock(ACTIVE.get_or_init(|| Mutex::new(None))).as_ref().filter(|(r, _)| r == root).map(|(_, m)| m.clone())
}

async fn status_ticker(inner: Arc<Inner>) {
    let mut interval = tokio::time::interval(STATUS_TICK);
    loop {
        tokio::select! {
            _ = inner.cancel.cancelled() => return,
            _ = interval.tick() => inner.emit_status(),
        }
    }
}

impl Inner {
    fn emit(&self, event: SyncEvent) {
        (self.events)(event);
    }

    fn notice(&self, kind: NoticeKind, reason: Option<NoticeReason>, count: usize, dir: Option<String>) {
        self.emit(SyncEvent::Notice(SyncNotice { kind, reason, count, dir }));
    }

    fn link(&self) -> Result<ServerLink, AppError> {
        read_link(self.ctx.root())?.ok_or_else(|| AppError::new(ErrorCode::NotFound, "서버에 올린 프로젝트가 아닙니다"))
    }

    pub(crate) fn compute_status(&self, core: &Core) -> SyncStatus {
        let show_all = !matches!(core.state, SyncState::On | SyncState::Connecting);
        let mut pending_paths: Vec<String> = core
            .docs
            .iter()
            .filter(|(_, e)| e.unsaved())
            .filter(|(_, e)| show_all || e.pending_since.is_some_and(|t| t.elapsed() >= self.options.pending_display_after))
            .filter_map(|(id, e)| core.paths.get(id).cloned().or_else(|| e.path.clone()))
            .collect();
        pending_paths.sort();
        pending_paths.dedup();
        SyncStatus { enabled: core.enabled, state: core.state, pending_paths }
    }

    /// 화면 표시가 바뀌었을 때만 `sync-status`를 보낸다.
    fn emit_status(&self) {
        let changed = {
            let mut core = lock(&self.core);
            let status = self.compute_status(&core);
            if core.last_status.as_ref() == Some(&status) {
                None
            } else {
                core.last_status = Some(status.clone());
                Some(status)
            }
        };
        if let Some(status) = changed {
            self.emit(SyncEvent::Status(status));
        }
    }

    /// 꺼져 있으면 상태를 바꾸지 않는다(`off` 유지).
    fn set_state(&self, state: SyncState) {
        {
            let mut core = lock(&self.core);
            if !core.enabled && state != SyncState::Revoked {
                return;
            }
            core.state = state;
        }
        self.emit_status();
    }

    fn state(&self) -> SyncState {
        lock(&self.core).state
    }

    /// 트리 조작·기록·서버 상태 조회의 조건: 연결됨.
    pub(crate) fn require_online(&self) -> Result<(), AppError> {
        match self.state() {
            SyncState::On => Ok(()),
            SyncState::Off => Err(AppError::sync_required()),
            SyncState::SignedOut => Err(AppError::new(ErrorCode::NotSignedIn, "서버에 로그인하십시오")),
            SyncState::Revoked => Err(AppError::new(ErrorCode::Forbidden, "이 프로젝트의 권한이 없습니다")),
            SyncState::Connecting | SyncState::Offline | SyncState::Disabled => {
                Err(AppError::new(ErrorCode::ServerUnreachable, OFFLINE_MESSAGE))
            }
        }
    }

    fn spawn_connection(self: &Arc<Self>) {
        let token = self.cancel.child_token();
        if let Some(old) = lock(&self.conn).replace(token.clone()) {
            old.cancel();
        }
        let task = tokio::spawn(connection_loop(self.clone(), token));
        lock(&self.tasks).push(task);
    }

    /// 연결이 끊겼을 때: 보내기 통로를 닫고 문서를 join 전 상태로 둔다(다음 연결에서 sv 차이로 다시 보낸다).
    fn disconnected(&self) {
        let mut core = lock(&self.core);
        core.out = None;
        core.sent.clear();
        for entry in core.docs.values_mut() {
            entry.on_disconnect();
        }
    }

    /// 대기 → 깨움·취소. 취소면 false.
    async fn sleep(&self, cancel: &CancellationToken, duration: Duration) -> bool {
        tokio::select! {
            _ = cancel.cancelled() => false,
            _ = self.wake.notified() => true,
            _ = tokio::time::sleep(duration) => true,
        }
    }

    /// `/access` 다시 확인. 회수(서버 형식 404)면 정리하고 true.
    async fn check_revoked(self: &Arc<Self>) -> bool {
        let before = read_link(self.ctx.root()).ok().flatten();
        let Ok(Some(after)) = self.client.refresh_link(self.ctx.root()).await else { return false };
        if after.state != LinkState::Revoked {
            if before.as_ref().map(|l| (&l.role, &l.grants)) != Some((&after.role, &after.grants)) {
                self.emit(SyncEvent::ServerLinkChanged);
            }
            return false;
        }
        // Why: 이미 회수 처리한 링크(역할을 모름)를 다시 지우지 않는다. 마지막 역할이 owner면 파일을 남긴다.
        let keep = before.as_ref().is_none_or(|l| l.state == LinkState::Revoked || l.role == Some(spec_core::access::Role::Owner));
        self.revoke(keep).await;
        true
    }

    /// 연결 하나: 쓰기 작업을 띄우고 reconcile·join 뒤 받기를 돈다.
    async fn run_connection(self: &Arc<Self>, ws: Ws, cancel: &CancellationToken) -> Closed {
        let (sink, mut stream) = ws.split();
        let (tx, rx) = mpsc::unbounded_channel();
        let conn_cancel = cancel.child_token();
        let writer = tokio::spawn(session::writer_loop(self.clone(), sink, rx, conn_cancel.clone()));
        lock(&self.core).out = Some(tx);
        let closed = match self.reconcile_now().await {
            Err(_) => Closed::Failed,
            Ok(_) => {
                self.rejoin_all().await;
                self.set_state(SyncState::On);
                loop {
                    tokio::select! {
                        _ = conn_cancel.cancelled() => break Closed::Cancelled,
                        message = stream.next() => match message {
                            Some(Ok(Message::Binary(bytes))) => {
                                if let Ok(frame) = Frame::decode(&bytes) {
                                    self.on_frame(frame);
                                }
                            }
                            Some(Ok(Message::Close(frame))) => break frame.map_or(Closed::Lost, |f| Closed::Code(u16::from(f.code))),
                            Some(Ok(_)) => {}
                            Some(Err(_)) | None => break Closed::Lost,
                        },
                    }
                }
            }
        };
        let _ = lock(&self.core).out.take().map(|tx| tx.send(Out::Close));
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, writer).await;
        conn_cancel.cancel();
        self.disconnected();
        closed
    }
}

async fn connection_loop(inner: Arc<Inner>, cancel: CancellationToken) {
    let options = inner.options.clone();
    let mut backoff = options.reconnect_min;
    if inner.check_revoked().await {
        return;
    }
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let Ok(Some(link)) = read_link(inner.ctx.root()) else {
            inner.set_state(SyncState::Offline);
            if !inner.sleep(&cancel, backoff).await {
                return;
            }
            continue;
        };
        if link.state == LinkState::Revoked {
            inner.set_state(SyncState::Revoked);
            return;
        }
        let Ok(auth) = inner.client.live_auth(&link) else {
            inner.set_state(SyncState::SignedOut);
            if !inner.sleep(&cancel, options.reconnect_max).await {
                return;
            }
            continue;
        };
        let timeout = inner.client.options().request_timeout.max(Duration::from_secs(5));
        let result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = client::connect(&auth.origin, &link.project_id, &auth.token, timeout) => result,
        };
        let next_state = match result {
            Ok(ws) => match inner.run_connection(ws, &cancel).await {
                Closed::Cancelled => return,
                Closed::Code(codes::CLOSE_UNAUTHENTICATED) => {
                    let _ = inner.client.forget_live_token(&auth);
                    SyncState::SignedOut
                }
                Closed::Code(codes::CLOSE_NO_ACCESS) => {
                    if inner.check_revoked().await {
                        return;
                    }
                    SyncState::Offline
                }
                // Why: 제한에 걸린 뒤에는 대기를 처음 값으로 되돌리지 않는다.
                Closed::Code(codes::CLOSE_RATE_LIMITED) => SyncState::Offline,
                Closed::Code(_) | Closed::Lost => {
                    backoff = options.reconnect_min;
                    SyncState::Offline
                }
                Closed::Failed => SyncState::Offline,
            },
            Err(ConnectError::Status(401)) => {
                let _ = inner.client.forget_live_token(&auth);
                SyncState::SignedOut
            }
            Err(ConnectError::Status(404)) => {
                if inner.check_revoked().await {
                    return;
                }
                SyncState::Offline
            }
            Err(ConnectError::Status(503)) => SyncState::Disabled,
            Err(_) => SyncState::Offline,
        };
        if cancel.is_cancelled() {
            return;
        }
        inner.set_state(next_state);
        let wait = if next_state == SyncState::SignedOut { options.reconnect_max } else { backoff };
        if !inner.sleep(&cancel, wait).await {
            return;
        }
        backoff = (backoff * 2).min(options.reconnect_max);
    }
}

/// 서버 기준 경로(`docs/…`) → 문서 폴더 기준 경로. 문서 폴더 밖이면 None.
pub(crate) fn to_docs_rel(prefix: &str, repo_path: &str) -> Option<String> {
    let rel = repo_path.strip_prefix(prefix)?;
    if rel.is_empty() || rel.split('/').any(|s| s.is_empty() || s.starts_with('.') && s != ".gitkeep") {
        return None;
    }
    Some(rel.to_string())
}

pub(crate) fn random_id() -> String {
    crate::account::base64url(&spec_remote_proto::random_bytes::<16>())
}

pub(crate) fn offline_error() -> AppError {
    AppError::new(ErrorCode::ServerUnreachable, OFFLINE_MESSAGE)
}
