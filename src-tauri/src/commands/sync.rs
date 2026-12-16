use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use spec_core::collab::codes;
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::{AppError, ErrorCode};
use tauri::ipc::{Channel, InvokeBody, InvokeResponseBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager, State};

use super::mcp::DOCS_CHANGED_EVENT;
use super::{ProjectState, blocking};
use crate::server::{ServerClient, read_link};
use crate::sync::{
    self, ChannelSink, EventSink, RECORDS_CHANGED_EVENT, SERVER_LINK_CHANGED_EVENT, SYNC_NOTICE_EVENT, SYNC_STATUS_EVENT, SyncEvent,
    SyncManager, SyncOptions, SyncStatus,
};

const EXIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(3);

struct Active {
    root: PathBuf,
    manager: Arc<SyncManager>,
}

/// 열린 프로젝트의 sync 관리자 1개. 연결된 프로젝트를 처음 쓸 때 만들고 시작한다.
#[derive(Clone, Default)]
pub struct SyncHub(Arc<tauri::async_runtime::Mutex<Option<Active>>>);

impl SyncHub {
    /// 지금 프로젝트가 연결된 프로젝트면 그 관리자. 아니면 None(지금과 같은 로컬 동작).
    pub(crate) async fn manager(&self, app: &AppHandle, state: &ProjectState) -> Result<Option<Arc<SyncManager>>, AppError> {
        // Why: 네트워크를 기다리는 동안 프로젝트 잠금을 쥐지 않는다. 프로젝트 정보만 읽고 바로 놓는다.
        let ctx = state.0.lock().await.clone();
        let mut guard = self.0.lock().await;
        let Some(ctx) = ctx else {
            if let Some(old) = guard.take() {
                stop(old).await;
            }
            return Ok(None);
        };
        let root = ctx.root().to_path_buf();
        let check = root.clone();
        let linked = blocking(move || Ok(read_link(&check).map(|l| l.is_some()))).await?;
        let same_root = guard.as_ref().is_some_and(|a| a.root == root);
        let step = next_step(same_root, linked);
        if let (ManagerStep::Reuse, Some(active)) = (&step, guard.as_ref()) {
            return Ok(Some(active.manager.clone()));
        }
        if let Some(old) = guard.take() {
            stop(old).await;
        }
        match step {
            ManagerStep::Reuse | ManagerStep::Start => {}
            ManagerStep::Unlinked => return Ok(None),
            ManagerStep::Fail(e) => return Err(e),
        }
        let client = app.state::<ServerClient>().inner().clone();
        let manager = Arc::new(SyncManager::new(ctx, client, SyncOptions::production(), event_sink(app.clone())));
        manager.start().await?;
        sync::set_active(Some((root.clone(), manager.clone())));
        *guard = Some(Active { root, manager: manager.clone() });
        Ok(Some(manager))
    }

    /// 앱 종료: 로컬 Y 쓰기 대기열만 비운다(`.md`는 다음 시작 때 맞춘다).
    pub async fn flush_on_exit(&self) {
        let manager = self.0.lock().await.as_ref().map(|a| a.manager.clone());
        if let Some(manager) = manager {
            let _ = tokio::time::timeout(EXIT_FLUSH_TIMEOUT, manager.flush_all()).await;
        }
    }
}

/// 링크를 읽은 뒤 관리자를 어떻게 할지.
#[derive(Debug)]
enum ManagerStep {
    Reuse,
    Start,
    Unlinked,
    Fail(AppError),
}

fn next_step(same_root: bool, linked: Result<bool, AppError>) -> ManagerStep {
    match linked {
        Ok(true) if same_root => ManagerStep::Reuse,
        Ok(true) => ManagerStep::Start,
        Ok(false) => ManagerStep::Unlinked,
        // Why: 링크 파일을 잠깐 읽지 못한 것으로 관리자를 다시 만들면 연결·편집 세션이 끊긴다. 지금 것을 그대로 쓴다.
        Err(_) if same_root => ManagerStep::Reuse,
        // Why: 연결 여부를 모르면 로컬 동작으로 넘어가지 않는다(화면은 오류와 다시 읽기를 보인다).
        Err(e) => ManagerStep::Fail(e),
    }
}

async fn stop(old: Active) {
    sync::set_active(None);
    old.manager.shutdown().await;
}

fn event_sink(app: AppHandle) -> EventSink {
    Arc::new(move |event: SyncEvent| {
        let _ = match event {
            SyncEvent::Status(status) => app.emit(SYNC_STATUS_EVENT, status),
            SyncEvent::Notice(notice) => app.emit(SYNC_NOTICE_EVENT, notice),
            SyncEvent::DocsChanged(changed) => app.emit(DOCS_CHANGED_EVENT, changed),
            SyncEvent::ServerLinkChanged => app.emit(SERVER_LINK_CHANGED_EVENT, ()),
            SyncEvent::RecordsChanged => app.emit(RECORDS_CHANGED_EVENT, ()),
        };
    })
}

fn not_linked() -> AppError {
    AppError::new(ErrorCode::NotFound, "서버에 올린 프로젝트가 아닙니다")
}

pub(crate) async fn linked_manager(app: &AppHandle, state: &ProjectState) -> Result<Option<Arc<SyncManager>>, AppError> {
    app.state::<SyncHub>().manager(app, state).await
}

async fn require_manager(app: &AppHandle, state: &ProjectState) -> Result<Arc<SyncManager>, AppError> {
    linked_manager(app, state).await?.ok_or_else(not_linked)
}

#[tauri::command]
pub async fn get_sync_status(app: AppHandle, state: State<'_, ProjectState>) -> Result<Option<SyncStatus>, AppError> {
    Ok(linked_manager(&app, &state).await?.map(|m| m.status()))
}

#[tauri::command]
pub async fn set_sync(app: AppHandle, state: State<'_, ProjectState>, enabled: bool) -> Result<(), AppError> {
    require_manager(&app, &state).await?.set_enabled(enabled).await.map(|_| ())
}

/// raw 응답: 프레임(`joined`) — JSON `{session, docId, gen, path, title, editable, reason?}` + bin = Y 전체 상태.
#[tauri::command]
pub async fn collab_open(
    app: AppHandle,
    state: State<'_, ProjectState>,
    path: String,
    doc_id: Option<String>,
    channel: Channel,
) -> Result<Response, AppError> {
    let manager = require_manager(&app, &state).await?;
    let sink: ChannelSink = Arc::new(move |bytes: Vec<u8>| {
        let _ = channel.send(InvokeResponseBody::Raw(bytes));
    });
    let opened = manager.open(&path, doc_id.as_deref(), sink).await?;
    let mut info = json!({
        "session": opened.session,
        "docId": opened.doc_id,
        "gen": opened.generation,
        "path": opened.path,
        "title": opened.title,
        "editable": opened.editable,
    });
    if let Some(reason) = opened.reason {
        info["reason"] = json!(reason);
    }
    let frame_doc = if codes::is_valid_doc_id(&opened.doc_id) { opened.doc_id.clone() } else { String::new() };
    let frame = Frame::new(FrameKind::Joined, frame_doc).with_json(&info).with_bin(opened.update);
    let bytes = frame.encode().map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    Ok(Response::new(bytes))
}

#[derive(Deserialize)]
struct PushJson {
    session: String,
    seq: u64,
}

/// raw body: 프레임(`update`) — JSON `{session, seq}` + bin = 편집기 update.
#[tauri::command]
pub async fn collab_push(app: AppHandle, state: State<'_, ProjectState>, request: Request<'_>) -> Result<(), AppError> {
    let invalid = || AppError::new(ErrorCode::InvalidInput, "변경 형식이 틀렸습니다");
    // Why: 보통은 raw body다. IPC가 postMessage로 대체되면 숫자 배열(JSON)로 온다.
    let bytes = match request.body() {
        InvokeBody::Raw(bytes) => bytes.clone(),
        InvokeBody::Json(value) => serde_json::from_value::<Vec<u8>>(value.clone()).map_err(|_| invalid())?,
    };
    let frame = Frame::decode(&bytes).map_err(|e| AppError::new(ErrorCode::InvalidInput, e.to_string()))?;
    let push = frame
        .json::<PushJson>()
        .ok()
        .flatten()
        .ok_or_else(invalid)?;
    require_manager(&app, &state).await?.push(&push.session, push.seq, frame.bin).await
}

#[tauri::command]
pub async fn collab_flush(app: AppHandle, state: State<'_, ProjectState>, session: String) -> Result<(), AppError> {
    match linked_manager(&app, &state).await? {
        Some(manager) => manager.flush(&session).await,
        None => Ok(()),
    }
}

#[tauri::command]
pub async fn collab_close(app: AppHandle, state: State<'_, ProjectState>, session: String) -> Result<(), AppError> {
    match linked_manager(&app, &state).await? {
        Some(manager) => manager.close(&session).await,
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_read_error_keeps_the_running_manager() {
        assert!(matches!(next_step(true, Err(AppError::new(ErrorCode::Io, "busy"))), ManagerStep::Reuse));
        assert!(matches!(next_step(false, Err(AppError::new(ErrorCode::Io, "busy"))), ManagerStep::Fail(_)));
        assert!(matches!(next_step(true, Ok(true)), ManagerStep::Reuse));
        assert!(matches!(next_step(false, Ok(true)), ManagerStep::Start));
        assert!(matches!(next_step(true, Ok(false)), ManagerStep::Unlinked));
    }
}
