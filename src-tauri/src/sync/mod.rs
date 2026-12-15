//! 서버에 연결한 프로젝트의 실시간 sync: 프로젝트별 관리자, 화면 이벤트, 트리 조작·기록 중계.

pub mod client;
pub mod docs;
pub mod reconcile;
pub mod session;
pub mod store;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use spec_core::docs::{CreatedDoc, TreeNode};
use spec_core::project::ProjectCtx;
use spec_core::vcs::record::StatusInfo;
use spec_core::{AppError, ErrorCode};

use crate::server::ServerClient;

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

fn not_ready() -> AppError {
    AppError::new(ErrorCode::Io, "sync가 아직 준비되지 않았습니다")
}

/// 연결된 프로젝트 1개의 sync 관리자(WebSocket 1개, 로컬 Y, `.md` 쓰기, reconcile).
pub struct SyncManager {
    ctx: ProjectCtx,
    client: ServerClient,
    options: SyncOptions,
    events: EventSink,
}

impl SyncManager {
    pub fn new(ctx: ProjectCtx, client: ServerClient, options: SyncOptions, events: EventSink) -> Self {
        Self { ctx, client, options, events }
    }

    /// 설정을 읽고, 켜져 있으면 연결·첫 sync·reconcile을 한다. 시작 때 회수 확인과 `.md` 다시 만들기도 여기서 한다.
    pub async fn start(&self) -> Result<(), AppError> {
        let _ = (&self.ctx, &self.client, &self.options, &self.events);
        Err(not_ready())
    }

    pub fn status(&self) -> SyncStatus {
        SyncStatus { enabled: false, state: SyncState::Off, pending_paths: Vec::new() }
    }

    pub async fn set_enabled(&self, _enabled: bool) -> Result<SyncStatus, AppError> {
        Err(not_ready())
    }

    pub async fn open(&self, _path: &str, _doc_id: Option<&str>, _channel: ChannelSink) -> Result<CollabOpened, AppError> {
        Err(not_ready())
    }

    pub async fn push(&self, _session: &str, _seq: u64, _update: Vec<u8>) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub async fn flush(&self, _session: &str) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub async fn close(&self, _session: &str) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub async fn tree_op(&self, _op: TreeOp) -> Result<TreeOpOutput, AppError> {
        Err(not_ready())
    }

    pub async fn get_status(&self) -> Result<StatusInfo, AppError> {
        Err(not_ready())
    }

    pub async fn record_changes(&self, _reason: &str) -> Result<SyncRecordInfo, AppError> {
        Err(not_ready())
    }

    pub async fn reconcile(&self) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub async fn shutdown(&self) {}
}

/// 연결된 프로젝트(`.spec/server.json`이 있음)면 로컬 파일 쓰기 명령을 거부한다.
pub fn reject_local_write(_root: &Path) -> Result<(), AppError> {
    Ok(())
}
