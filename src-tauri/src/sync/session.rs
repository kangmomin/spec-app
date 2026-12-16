//! 편집기 세션(세션 id, channel, refcount, `reset` 때 새 세션으로 옮기기)과 문서별 로컬 Y, 서버 프레임 처리.

use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use futures_util::stream::SplitSink;
use serde::Deserialize;
use serde_json::json;
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::collab::{self, codes, ydoc};
use spec_core::docs::{EditableMeta, frontmatter};
use spec_core::relpath::RelPath;
use spec_core::{AppError, ErrorCode, fsio};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Doc, ReadTxn, StateVector, Transact, Update};

use super::client::{Limiter, Ws};
use super::docs::{self as md, render_from_state};
use super::store::{self, DocFlags, LocalDoc, LogOp, write_backup};
use super::{ChannelSink, CollabOpened, CollabReason, Core, Inner, NoticeKind, SyncEvent, SyncState, lock, random_id};

/// 서버가 연결 1개에 열어 두는 문서 방 상한. 열린 문서와 background join을 합쳐 이 아래로 둔다.
const ROOM_LIMIT: usize = 50;
/// `collab_open`이 `joined`를 기다리는 상한. 넘으면 `connecting`으로 열고 뒤에 `ready`를 보낸다.
const JOIN_WAIT: Duration = Duration::from_secs(8);
/// reset 직전 백업을 다시 확인하는 횟수(백업하는 동안 들어온 편집).
const HELD_BACKUP_TRIES: usize = 3;
const SESSION_CHANGED_MESSAGE: &str = "편집 세션이 바뀌었습니다. 문서를 다시 여십시오";

/// 쓰기 작업으로 보내는 일.
pub(crate) enum Out {
    Frame(Frame),
    /// 그 문서에 쌓인 update를 합쳐 보낸다.
    Updates(String),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Join {
    None,
    Joining { background: bool },
    Joined { background: bool },
}

pub(crate) struct SessionInfo {
    pub doc_id: String,
    pub sink: ChannelSink,
    /// 로컬 Y 없이 열었다. join되면 `ready`를 보낸다.
    pub waiting_ready: bool,
}

/// 메모리의 문서 1개(열린 문서·`pending` 문서).
pub(crate) struct DocEntry {
    pub doc: Doc,
    pub has_state: bool,
    pub generation: String,
    pub client_id: u64,
    /// 이 PC 편집기의 client id(pending 판정).
    pub mine: Vec<u64>,
    pub acked_sv: Vec<u8>,
    pub md_sv: Vec<u8>,
    pub unconfirmed: bool,
    pub sessions: Vec<String>,
    pub join: Join,
    pub editable: bool,
    /// 0 = 없음, 1 = 첫 TOO_LARGE 백업·reset 함, 2 = 읽기 전용.
    pub too_large: u8,
    pub resetting: bool,
    /// 다시 만들기를 시작할 때(백업한 내용)의 sv. reset 때 이보다 바뀌었으면 그 사이 편집을 다시 백업한다.
    pub reset_from: Vec<u8>,
    /// 백업하지 못해 서버와 맞추지 않은 문서. 이번 연결에서는 다시 join하지 않는다.
    pub hold: bool,
    pub pending_since: Option<Instant>,
    pub last_sent: Option<u64>,
    pub acked_latest: bool,
    pub outbox: Vec<Vec<u8>>,
    pub outbox_editors: Vec<(String, u64)>,
    pub waiters: Vec<oneshot::Sender<()>>,
    pub md_scheduled: bool,
    pub log_bytes: u64,
    pub path: Option<String>,
}

impl DocEntry {
    fn empty(path: Option<String>) -> Self {
        Self {
            doc: ydoc::new_doc(None),
            has_state: false,
            generation: String::new(),
            client_id: 0,
            mine: Vec::new(),
            acked_sv: Vec::new(),
            md_sv: Vec::new(),
            unconfirmed: false,
            sessions: Vec::new(),
            join: Join::None,
            editable: true,
            too_large: 0,
            resetting: false,
            reset_from: Vec::new(),
            hold: false,
            pending_since: None,
            last_sent: None,
            acked_latest: true,
            outbox: Vec::new(),
            outbox_editors: Vec::new(),
            waiters: Vec::new(),
            md_scheduled: false,
            log_bytes: 0,
            path,
        }
    }

    /// 디스크의 로컬 Y로 만든다. 상태를 적용하지 못하면 None(그 파일은 건드리지 않는다).
    pub(crate) fn from_local(local: &LocalDoc, flags: &DocFlags, path: Option<String>) -> Option<Self> {
        let mut entry = Self::empty(path);
        let doc = ydoc::new_doc(None);
        ydoc::apply_update(&doc, &local.state).ok()?;
        entry.doc = doc;
        entry.has_state = true;
        entry.generation = local.generation.clone();
        entry.client_id = local.client_id;
        entry.mine = flags.mine.clone();
        if local.client_id != 0 && !entry.mine.contains(&local.client_id) {
            entry.mine.push(local.client_id);
        }
        entry.acked_sv = local.acked_sv.clone();
        entry.md_sv = local.md_sv.clone();
        entry.unconfirmed = flags.unconfirmed;
        if entry.unsaved() {
            entry.pending_since = Some(Instant::now());
        }
        Some(entry)
    }

    fn sv(&self) -> StateVector {
        self.doc.transact().state_vector()
    }

    pub(crate) fn sv_bytes(&self) -> Vec<u8> {
        self.sv().encode_v1()
    }

    pub(crate) fn state(&self) -> Vec<u8> {
        ydoc::encode_state(&self.doc)
    }

    /// 서버에 저장되었다고 확인하지 못한 내 편집이 있다.
    pub(crate) fn unsaved(&self) -> bool {
        self.has_state && (self.unconfirmed || store::is_ahead(&self.sv(), &store::decode_sv(&self.acked_sv), &self.mine))
    }

    /// 기록 전에 `saved`를 기다릴 문서. 두 번째 TOO_LARGE 뒤의 변경은 서버가 받지 않으므로 기다리지 않는다.
    pub(crate) fn awaiting_save(&self) -> bool {
        self.unsaved() && self.too_large < 2 && !self.hold
    }

    fn editable_now(&self) -> bool {
        self.editable && self.too_large < 2
    }

    fn reason(&self) -> Option<CollabReason> {
        if self.editable_now() {
            None
        } else if self.too_large >= 2 {
            Some(CollabReason::TooLarge)
        } else {
            Some(CollabReason::Viewer)
        }
    }

    fn background(&self) -> bool {
        matches!(self.join, Join::Joining { background: true } | Join::Joined { background: true })
    }

    fn joined(&self) -> bool {
        matches!(self.join, Join::Joined { .. })
    }

    pub(crate) fn flags(&self) -> DocFlags {
        DocFlags { unconfirmed: self.unconfirmed, mine: self.mine.clone() }
    }

    pub(crate) fn local_doc(&self, with_state: bool) -> LocalDoc {
        LocalDoc {
            generation: self.generation.clone(),
            client_id: self.client_id,
            state: if with_state { self.state() } else { Vec::new() },
            acked_sv: self.acked_sv.clone(),
            md_sv: self.md_sv.clone(),
        }
    }

    fn clear_outbox(&mut self) {
        self.outbox.clear();
        self.outbox_editors.clear();
    }

    fn release_waiters(&mut self) {
        for waiter in self.waiters.drain(..) {
            let _ = waiter.send(());
        }
    }

    pub(crate) fn on_disconnect(&mut self) {
        self.join = Join::None;
        self.clear_outbox();
        self.last_sent = None;
        self.acked_latest = true;
        self.hold = false;
        self.waiters.clear();
    }
}

/// 다시 만들기 시작의 결과.
pub(crate) enum RebuildStep {
    /// 끝(이미 leave·join을 보냈거나, 다시 만들지 않기로 함).
    Done,
    /// 이 백업이 성공하면 다시 만든다.
    Backup(BackupItem),
}

impl Core {
    fn send_server(&self, frame: Frame) -> bool {
        self.out.as_ref().is_some_and(|out| out.send(Out::Frame(frame)).is_ok())
    }

    pub(crate) fn send_sessions(&self, doc_id: &str, frame: &Frame) {
        let Some(entry) = self.docs.get(doc_id) else { return };
        let Ok(bytes) = frame.encode() else { return };
        for session in &entry.sessions {
            if let Some(info) = self.sessions.get(session) {
                (info.sink)(bytes.clone());
            }
        }
    }

    fn send_session(&self, session: &str, frame: &Frame) {
        if let (Some(info), Ok(bytes)) = (self.sessions.get(session), frame.encode()) {
            (info.sink)(bytes);
        }
    }

    /// 보내지 않은 변경이 있는 닫힌 문서를 상한 안에서 차례로 background join한다.
    pub(crate) fn schedule_background(&mut self) {
        if self.out.is_none() {
            return;
        }
        // Why: 서버의 연결당 방 상한은 열린 문서와 background를 합친 수다.
        let open = self.docs.values().filter(|e| e.join != Join::None && !e.background()).count();
        let active = self.docs.values().filter(|e| e.background()).count();
        let mut ids: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, e)| e.sessions.is_empty() && e.join == Join::None && e.awaiting_save())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        for id in ids.into_iter().take(ROOM_LIMIT.saturating_sub(open).saturating_sub(active)) {
            let Some(entry) = self.docs.get(&id) else { continue };
            let frame = join_frame(&id, entry, true);
            if self.send_server(frame)
                && let Some(entry) = self.docs.get_mut(&id)
            {
                entry.join = Join::Joining { background: true };
            }
        }
    }

    /// 로컬 Y를 서버 상태로 다시 만들기 시작한다. `backup`이면 먼저 백업할 내용을 돌려주고 leave·join은 백업 뒤로 미룬다.
    pub(crate) fn begin_rebuild(&mut self, doc_id: &str, backup: bool) -> RebuildStep {
        let Some(entry) = self.docs.get_mut(doc_id) else { return RebuildStep::Done };
        if entry.resetting {
            return RebuildStep::Done;
        }
        if !backup {
            entry.reset_from = entry.sv_bytes();
            self.start_rebuild(doc_id);
            return RebuildStep::Done;
        }
        let Some(item) = Inner::backup_item(self, doc_id) else {
            // Why: 경로를 모르면 백업할 수 없다. 보내지 않은 변경을 지키려고 다시 만들지 않는다.
            self.abort_rebuild(doc_id);
            return RebuildStep::Done;
        };
        if let Some(entry) = self.docs.get_mut(doc_id) {
            // Why: 백업하는 동안의 편집은 옛 Y에 넣어 두고 서버로 보내지 않는다(resetting).
            entry.resetting = true;
            entry.reset_from = entry.sv_bytes();
        }
        RebuildStep::Backup(item)
    }

    /// 로컬 Y를 서버 상태로 다시 만든다: leave 뒤 빈 sv로 다시 join(받은 전체 상태로 `reset`).
    pub(crate) fn start_rebuild(&mut self, doc_id: &str) {
        let connected = self.out.is_some();
        let Some(entry) = self.docs.get_mut(doc_id) else { return };
        entry.resetting = true;
        entry.unconfirmed = false;
        entry.clear_outbox();
        let background = entry.sessions.is_empty();
        let was_joined = entry.join != Join::None;
        entry.join = if connected { Join::Joining { background } } else { Join::None };
        if was_joined {
            self.send_server(Frame::new(FrameKind::Leave, doc_id));
        }
        let mut join = Frame::new(FrameKind::Join, doc_id).with_sv(StateVector::default().encode_v1());
        if background {
            join = join.with_json(&json!({ "background": true }));
        }
        self.send_server(join);
    }

    /// 백업하지 못했다: 로컬 Y를 그대로 두고 이번 연결에서는 서버와 맞추지 않는다.
    pub(crate) fn abort_rebuild(&mut self, doc_id: &str) {
        let Some(entry) = self.docs.get_mut(doc_id) else { return };
        let was_joined = entry.join != Join::None;
        entry.resetting = false;
        entry.hold = true;
        entry.join = Join::None;
        entry.clear_outbox();
        entry.release_waiters();
        if was_joined {
            self.send_server(Frame::new(FrameKind::Leave, doc_id));
        }
    }
}

fn join_frame(doc_id: &str, entry: &DocEntry, background: bool) -> Frame {
    let sv = if entry.has_state && !entry.resetting { entry.sv_bytes() } else { StateVector::default().encode_v1() };
    let frame = Frame::new(FrameKind::Join, doc_id).with_sv(sv);
    if background { frame.with_json(&json!({ "background": true })) } else { frame }
}

/// `diff`에 서버가 모르는 변경이 있는지: 서버 sv 밖의 블록, 또는 서버가 보낸 update의 delete set에 없는 삭제.
// Why: diff는 로컬의 delete set 전부를 담는다. 삭제를 한 번이라도 한 문서는 join할 때마다 빈 변경을 다시 보내게 된다.
pub(crate) fn adds_to_server(local_sv: &StateVector, server_sv: &StateVector, diff: &[u8], server_update: &[u8]) -> bool {
    if local_sv.iter().any(|(client, clock)| *clock > server_sv.get(client)) {
        return true;
    }
    let Ok(diff) = Update::decode_v1(diff) else { return true };
    let server = Update::decode_v1(server_update).unwrap_or_default();
    !diff.delete_set().diff(server.delete_set()).is_empty()
}

#[derive(Deserialize)]
struct JoinedJson {
    #[serde(rename = "gen")]
    generation: String,
    editable: bool,
}

#[derive(Deserialize)]
struct SeqJson {
    seq: u64,
}

#[derive(Deserialize)]
struct EditableJson {
    editable: bool,
}

#[derive(Deserialize)]
struct ReasonJson {
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct ErrorJson {
    code: String,
    #[serde(default)]
    seq: Option<u64>,
}

/// 백업할 문서: (문서 폴더 기준 경로, docId, Y 상태).
pub(crate) type BackupItem = (String, String, Vec<u8>);

/// 쓰기 작업: 속도 제한을 지키며 프레임을 보내고 ping을 보낸다.
pub(crate) async fn writer_loop(
    inner: Arc<Inner>,
    mut sink: SplitSink<Ws, Message>,
    mut rx: mpsc::UnboundedReceiver<Out>,
    cancel: CancellationToken,
) {
    let mut limiter = Limiter::new(inner.options.joins_per_sec, inner.options.messages_per_sec);
    let mut ping = tokio::time::interval(inner.options.ping_interval);
    ping.tick().await;
    loop {
        let frame = tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ping.tick() => Frame::new(FrameKind::Ping, ""),
            message = rx.recv() => match message {
                None | Some(Out::Close) => break,
                Some(Out::Frame(frame)) => frame,
                Some(Out::Updates(doc_id)) => {
                    if !inner.has_outbox(&doc_id) {
                        continue;
                    }
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = limiter.acquire(false) => {}
                    }
                    // Why: 기다리는 동안 쌓인 update를 한 번에 합쳐 보낸다.
                    let Some(frame) = inner.take_outbox(&doc_id) else { continue };
                    let Ok(bytes) = frame.encode() else { continue };
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                    continue;
                }
            },
        };
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = limiter.acquire(frame.kind == FrameKind::Join) => {}
        }
        let Ok(bytes) = frame.encode() else { continue };
        if sink.send(Message::Binary(bytes.into())).await.is_err() {
            break;
        }
    }
    let _ = sink.send(Message::Close(None)).await;
    let _ = sink.close().await;
}

fn read_only_result(session: &str, path: &str, reason: CollabReason, doc_id: &str, title: &str) -> CollabOpened {
    CollabOpened {
        session: session.to_string(),
        doc_id: doc_id.to_string(),
        generation: String::new(),
        path: path.to_string(),
        title: title.to_string(),
        editable: false,
        reason: Some(reason),
        update: Vec::new(),
    }
}

fn local_save_error() -> AppError {
    AppError::new(ErrorCode::Io, "로컬 저장을 끝내지 못했습니다")
}

impl Inner {
    fn has_outbox(&self, doc_id: &str) -> bool {
        lock(&self.core).docs.get(doc_id).is_some_and(|e| !e.outbox.is_empty())
    }

    fn take_outbox(&self, doc_id: &str) -> Option<Frame> {
        let mut guard = lock(&self.core);
        let core = &mut *guard;
        let entry = core.docs.get_mut(doc_id)?;
        if entry.outbox.is_empty() || !entry.joined() || entry.resetting {
            return None;
        }
        let updates = std::mem::take(&mut entry.outbox);
        let editors = std::mem::take(&mut entry.outbox_editors);
        let update = if updates.len() == 1 { updates.into_iter().next()? } else { yrs::merge_updates_v1(&updates).ok()? };
        core.next_seq += 1;
        let seq = core.next_seq;
        entry.last_sent = Some(seq);
        entry.acked_latest = false;
        core.sent.insert(seq, (doc_id.to_string(), editors));
        Some(Frame::new(FrameKind::Update, doc_id).with_json(&json!({ "seq": seq })).with_bin(update))
    }

    fn queue_outbox(core: &mut Core, doc_id: &str, update: Vec<u8>, editor: Option<(String, u64)>) {
        let Some(entry) = core.docs.get_mut(doc_id) else { return };
        if !entry.joined() || entry.resetting {
            return;
        }
        entry.outbox.push(update);
        entry.outbox_editors.extend(editor);
        if let Some(out) = &core.out {
            let _ = out.send(Out::Updates(doc_id.to_string()));
        }
    }

    /// Y가 바뀌었으면 디바운스 뒤 `.md`를 쓴다.
    fn schedule_md(self: &Arc<Self>, entry: &mut DocEntry, doc_id: &str) {
        if entry.md_scheduled {
            return;
        }
        entry.md_scheduled = true;
        let inner = self.clone();
        let doc_id = doc_id.to_string();
        let delay = self.options.md_debounce;
        self.spawn_bg(async move {
            tokio::time::sleep(delay).await;
            let _ = inner.write_md(&doc_id).await;
        });
    }

    pub(crate) async fn write_md(self: &Arc<Self>, doc_id: &str) -> Result<bool, AppError> {
        let _fs = self.fs_lock.lock().await;
        self.write_md_locked(doc_id, false)
    }

    /// 로컬 Y → `.md`. `force`면 sv가 그대로여도 쓴다(base가 바뀐 경우). `fs_lock`을 쥔 채 부른다.
    pub(crate) fn write_md_locked(&self, doc_id: &str, force: bool) -> Result<bool, AppError> {
        let (state, sv, path) = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let path = core.paths.get(doc_id).cloned();
            let Some(entry) = core.docs.get_mut(doc_id) else { return Ok(false) };
            entry.md_scheduled = false;
            // Why: 다시 만드는 동안의 Y는 버릴 상태다. reset 뒤에 새 상태로 쓴다.
            if !entry.has_state || entry.resetting {
                return Ok(false);
            }
            let sv = entry.sv_bytes();
            if sv == entry.md_sv && !force {
                return Ok(false);
            }
            (entry.state(), sv, path.or_else(|| entry.path.clone()))
        };
        let Some(path) = path else { return Ok(false) };
        let Some(file) = md::checked_path(self.ctx.docs_dir(), &path) else { return Ok(false) };
        let current = fs::read(&file).ok();
        let Some(base) = self.store.load_base(doc_id)?.or_else(|| current.clone()) else { return Ok(false) };
        let bytes = render_from_state(&base, &state)?;
        if current.as_deref() != Some(bytes.as_slice()) {
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent)?;
            }
            fsio::write_atomic(&file, &bytes)?;
        }
        let mut core = lock(&self.core);
        if let Some(entry) = core.docs.get_mut(doc_id) {
            entry.md_sv = sv;
            self.log.post(LogOp::Meta(doc_id.to_string(), entry.local_doc(false), entry.flags()));
        }
        Ok(true)
    }

    /// 백업 폴더 1개에 문서들을 `render_doc` 결과로 남긴다. 돌려주는 값 = 화면에 보일 폴더 경로.
    /// 하나라도 쓰지 못하면 폴더를 만들지 않고 실패한다(부른 쪽은 그 문서를 지우거나 다시 만들지 않는다).
    pub(crate) fn backup_items(&self, items: &[BackupItem], raw: &[(String, Vec<u8>)]) -> Result<Option<String>, AppError> {
        if items.is_empty() && raw.is_empty() {
            return Ok(None);
        }
        let tmp = self.store.begin_backup()?;
        let written = (|| -> Result<(), AppError> {
            for (path, doc_id, state) in items {
                write_backup(&tmp, path, &self.render_backup(path, doc_id, state)?)?;
            }
            for (path, bytes) in raw {
                write_backup(&tmp, path, bytes)?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            self.store.abort_backup(&tmp);
            return Err(e);
        }
        let dir = match self.store.finish_backup(&tmp) {
            Ok(dir) => dir,
            Err(e) => {
                self.store.abort_backup(&tmp);
                return Err(e);
            }
        };
        Ok(Some(self.store.display_path(&dir)))
    }

    /// 백업 내용: base(또는 지금 파일)의 front matter + Y 본문. 속성을 읽을 수 없으면 본문만. 그것도 못 하면 실패(빈 내용을 쓰지 않음).
    fn render_backup(&self, path: &str, doc_id: &str, state: &[u8]) -> Result<Vec<u8>, AppError> {
        let file = md::fs_path(self.ctx.docs_dir(), path);
        let bases = [self.store.load_base(doc_id).ok().flatten(), fs::read(&file).ok()];
        for base in bases.into_iter().flatten() {
            if let Ok(bytes) = render_from_state(&base, state) {
                return Ok(bytes);
            }
        }
        collab::update_to_markdown(state).map(String::into_bytes).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))
    }

    pub(crate) fn backup_item(core: &Core, doc_id: &str) -> Option<BackupItem> {
        let entry = core.docs.get(doc_id)?;
        let path = core.paths.get(doc_id).cloned().or_else(|| entry.path.clone())?;
        Some((path, doc_id.to_string(), entry.state()))
    }

    /// 로컬 Y를 서버 상태로 다시 만든다. `backup`이면 먼저 백업하고, 백업하지 못하면 다시 만들지 않는다(알림 없음).
    pub(crate) fn rebuild(self: &Arc<Self>, doc_id: &str, backup: bool) {
        let item = match lock(&self.core).begin_rebuild(doc_id, backup) {
            RebuildStep::Done => return,
            RebuildStep::Backup(item) => item,
        };
        match self.backup_items(&[item], &[]) {
            Ok(dir) => {
                lock(&self.core).start_rebuild(doc_id);
                if let Some(dir) = dir {
                    self.notice(NoticeKind::BackedUp, None, 1, Some(dir));
                }
            }
            Err(_) => self.keep_local(doc_id),
        }
    }

    /// 백업하지 못해 다시 만들지 않는다: 로컬 Y를 그대로 두고 `.md`를 로컬 Y에 맞춘다.
    fn keep_local(self: &Arc<Self>, doc_id: &str) {
        let mut guard = lock(&self.core);
        let core = &mut *guard;
        core.abort_rebuild(doc_id);
        if let Some(entry) = core.docs.get_mut(doc_id) {
            self.schedule_md(entry, doc_id);
        }
    }

    // ---------- 시작·재연결 ----------

    pub(crate) fn load_paths(&self) {
        let Ok(Some(manifest)) = self.store.read_manifest() else { return };
        let prefix = self.ctx.docs_repo_prefix();
        let paths = super::reconcile::doc_paths(&prefix, &manifest);
        lock(&self.core).paths = paths;
    }

    /// 디스크의 로컬 Y를 불러온다. `.md`가 Y와 다르면 다시 쓰고, 보내지 않은 변경이 없으면 Y를 지운다.
    /// 불러오지 못한 Y와 `.md`를 쓰지 못한 Y는 지우지 않는다.
    pub(crate) async fn load_local_docs(self: &Arc<Self>) {
        let ids = self.store.local_doc_ids();
        if ids.is_empty() {
            return;
        }
        let mut scanned: Option<HashMap<String, String>> = None;
        for id in ids {
            let Ok(Some((local, flags))) = self.store.load_doc_full(&id) else { continue };
            let known = lock(&self.core).paths.get(&id).cloned();
            let path = known.or_else(|| scanned.get_or_insert_with(|| self.scan_doc_ids()).get(&id).cloned());
            let Some(entry) = DocEntry::from_local(&local, &flags, path) else { continue };
            let unsaved = entry.unsaved();
            lock(&self.core).docs.insert(id.clone(), entry);
            let written = self.write_md(&id).await;
            if !unsaved && written.is_ok() {
                lock(&self.core).docs.remove(&id);
                let _ = self.log.send(LogOp::Delete(id)).await;
            }
        }
    }

    /// 문서 폴더의 docId → 경로.
    fn scan_doc_ids(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for path in md::scan_docs(self.ctx.docs_dir()) {
            if let Some(id) = fs::read(md::fs_path(self.ctx.docs_dir(), &path)).ok().and_then(|b| md::doc_id_of(&b)) {
                out.entry(id).or_insert(path);
            }
        }
        out
    }

    /// 연결 직후: 열린 문서는 join, 보내지 않은 변경이 있는 문서는 background join.
    pub(crate) async fn rejoin_all(self: &Arc<Self>) {
        let _ = self.log.send(LogOp::Barrier).await;
        let disk = self.store.local_doc_ids();
        let mut guard = lock(&self.core);
        let core = &mut *guard;
        for id in disk {
            if core.docs.contains_key(&id) {
                continue;
            }
            if let Ok(Some((local, flags))) = self.store.load_doc_full(&id) {
                let path = core.paths.get(&id).cloned();
                if let Some(entry) = DocEntry::from_local(&local, &flags, path) {
                    core.docs.insert(id, entry);
                }
            }
        }
        let open: Vec<String> =
            core.docs.iter().filter(|(_, e)| !e.sessions.is_empty() && e.join == Join::None).map(|(id, _)| id.clone()).collect();
        for id in open {
            let Some(entry) = core.docs.get(&id) else { continue };
            if core.send_server(join_frame(&id, entry, false))
                && let Some(entry) = core.docs.get_mut(&id)
            {
                entry.join = Join::Joining { background: false };
            }
        }
        core.schedule_background();
    }

    /// 종료: `.md`를 맞추고 로컬 Y를 `.ydoc`으로 합친다.
    pub(crate) async fn persist_all(self: &Arc<Self>) {
        let ids: Vec<String> = lock(&self.core).docs.keys().cloned().collect();
        for id in &ids {
            let _ = self.write_md(id).await;
        }
        {
            let core = lock(&self.core);
            for (id, entry) in &core.docs {
                if !entry.has_state {
                    continue;
                }
                let op = if entry.unsaved() || !entry.sessions.is_empty() || entry.resetting {
                    LogOp::Save(id.clone(), entry.local_doc(true), entry.flags())
                } else {
                    LogOp::Delete(id.clone())
                };
                self.log.post(op);
            }
        }
        let _ = self.log.send(LogOp::Barrier).await;
    }

    // ---------- 편집기 세션 ----------

    pub(crate) async fn open(self: &Arc<Self>, path: &str, doc_id: Option<&str>, channel: super::ChannelSink) -> Result<CollabOpened, AppError> {
        let rel = RelPath::parse_non_empty(path)?;
        let file = md::fs_path(self.ctx.docs_dir(), rel.as_str());
        let bytes = fs::read(&file).ok();
        let parsed = bytes.as_deref().map(frontmatter::parse);
        let mut session = random_id();
        let mut title = match &parsed {
            Some(Ok(p)) => p.meta.title.clone(),
            _ => file_stem(rel.as_str()),
        };
        let by_param = doc_id.is_some();
        let doc_id = match (doc_id, &parsed) {
            (Some(id), _) => id.to_string(),
            (None, Some(Ok(p))) => p.meta.id.clone(),
            (None, Some(Err(_))) => return Ok(read_only_result(&session, rel.as_str(), CollabReason::MetaError, "", &title)),
            (None, None) => return Err(AppError::not_found()),
        };
        if !codes::is_valid_doc_id(&doc_id) {
            return Ok(read_only_result(&session, rel.as_str(), CollabReason::Unsupported, &doc_id, &title));
        }
        let mut result_path = rel.as_str().to_string();
        if let Some(manifest) = self.store.read_manifest()? {
            let prefix = self.ctx.docs_repo_prefix();
            let found: Vec<_> = manifest
                .entries
                .iter()
                .filter(|e| e.kind == store::ManifestKind::Doc && e.doc_id.as_deref() == Some(doc_id.as_str()))
                .collect();
            let not_in_manifest = |title: &str| read_only_result(&session, rel.as_str(), CollabReason::NotInManifest, &doc_id, title);
            let Some(entry) = found.first() else { return Ok(not_in_manifest(&title)) };
            let Some(server_path) = super::to_docs_rel(&prefix, &entry.path) else { return Ok(not_in_manifest(&title)) };
            if found.len() > 1 || entry.syncable == Some(false) {
                return Ok(read_only_result(&session, rel.as_str(), CollabReason::Unsupported, &doc_id, &title));
            }
            if server_path != result_path {
                // Why: docId 없이 연 경로가 서버의 그 문서 경로와 다르면 서버에 없는 파일이다(같은 id를 가진 사본 등).
                if !by_param {
                    return Ok(not_in_manifest(&title));
                }
                result_path = server_path;
                if let Ok(b) = fs::read(md::fs_path(self.ctx.docs_dir(), &result_path))
                    && let Ok(p) = frontmatter::parse(&b)
                {
                    title = p.meta.title;
                }
            }
        }
        let file = md::fs_path(self.ctx.docs_dir(), &result_path);
        if !lock(&self.core).docs.contains_key(&doc_id) {
            // Why: 방금 닫힌 문서의 로컬 Y 삭제가 쓰기 대기열에 남아 있을 수 있다. 끝난 뒤에 디스크를 읽는다.
            let _ = self.log.send(LogOp::Barrier).await;
        }
        let mut quarantined = None;
        let waiter = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            if !core.docs.contains_key(&doc_id) {
                let entry = match self.store.load_doc_full(&doc_id) {
                    Ok(Some((local, flags))) => DocEntry::from_local(&local, &flags, Some(result_path.clone())),
                    Ok(None) => None,
                    Err(_) => None,
                };
                let entry = match entry {
                    Some(entry) => entry,
                    None => {
                        // Why: 읽을 수 없는 로컬 Y를 서버 상태로 덮어 지우지 않는다. 백업 폴더로 옮긴 뒤 새로 받는다.
                        quarantined = self.store.quarantine_doc(&doc_id)?;
                        DocEntry::empty(Some(result_path.clone()))
                    }
                };
                core.docs.insert(doc_id.clone(), entry);
            }
            let state = core.state;
            let connected = core.out.is_some() && state == SyncState::On;
            let entry = core.docs.get_mut(&doc_id).expect("방금 넣은 문서");
            entry.path = Some(result_path.clone());
            entry.sessions.push(session.clone());
            if !entry.has_state {
                // Why: 로컬 Y가 없으면 파일 = 서버 HEAD 내용이다. 그 front matter가 `.md`를 만들 때의 base다.
                if let Ok(b) = fs::read(&file) {
                    let _ = self.store.save_base(&doc_id, &b);
                }
            }
            let mut waiter = None;
            match entry.join {
                Join::Joined { .. } if entry.has_state && !entry.resetting => entry.join = Join::Joined { background: false },
                Join::Joining { .. } | Join::Joined { .. } => {
                    entry.join = match entry.join {
                        Join::Joined { .. } => Join::Joined { background: false },
                        _ => Join::Joining { background: false },
                    };
                    let (tx, rx) = oneshot::channel();
                    entry.waiters.push(tx);
                    waiter = Some(rx);
                }
                Join::None if connected && !entry.hold => {
                    let frame = join_frame(&doc_id, entry, false);
                    entry.join = Join::Joining { background: false };
                    let (tx, rx) = oneshot::channel();
                    entry.waiters.push(tx);
                    waiter = Some(rx);
                    core.send_server(frame);
                }
                Join::None => {}
            }
            core.sessions.insert(session.clone(), SessionInfo { doc_id: doc_id.clone(), sink: channel, waiting_ready: false });
            waiter
        };
        if let Some(dir) = quarantined {
            self.notice(NoticeKind::BackedUp, None, 1, Some(self.store.display_path(&dir)));
        }
        if let Some(rx) = waiter {
            let _ = tokio::time::timeout(JOIN_WAIT, rx).await;
        }
        let mut guard = lock(&self.core);
        let core = &mut *guard;
        // Why: 기다리는 동안 reset이 세션을 바꾸었으면 화면은 옛 세션을 모른다. 새 세션을 돌려준다.
        while let Some(next) = core.retired.remove(&session) {
            session = next;
        }
        let state = core.state;
        let Some(entry) = core.docs.get(&doc_id) else {
            return Ok(read_only_result(&session, &result_path, CollabReason::NotInManifest, &doc_id, &title));
        };
        if entry.has_state && !entry.resetting {
            return Ok(CollabOpened {
                session,
                doc_id,
                generation: entry.generation.clone(),
                path: result_path,
                title,
                editable: entry.editable_now(),
                reason: entry.reason(),
                update: entry.state(),
            });
        }
        let generation = entry.generation.clone();
        if let Some(info) = core.sessions.get_mut(&session) {
            info.waiting_ready = true;
        }
        let reason = match state {
            SyncState::Off | SyncState::SignedOut | SyncState::Revoked => CollabReason::NoLocalState,
            SyncState::Connecting | SyncState::On | SyncState::Offline | SyncState::Disabled => CollabReason::Connecting,
        };
        // Why: 서버 상태를 받기 전에도 읽을 수 있게 파일 내용으로 만든 Y를 보여 준다(읽기 전용, 서버로 보내지 않음).
        let display = bytes
            .as_deref()
            .and_then(|b| frontmatter::parse(b).ok())
            .and_then(|p| collab::initial_state(p.body, Some(&EditableMeta::from(&p.meta)), None).ok())
            .unwrap_or_default();
        Ok(CollabOpened { session, doc_id, generation, path: result_path, title, editable: false, reason: Some(reason), update: display })
    }

    pub(crate) async fn push(self: &Arc<Self>, session: &str, seq: u64, update: Vec<u8>) -> Result<(), AppError> {
        let done = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            if core.retired.contains_key(session) {
                // Why: reset 뒤 옛 세션의 편집은 새 Y에 맞지 않는다. 화면이 알고 문서를 다시 열게 한다.
                return Err(AppError::new(ErrorCode::Conflict, SESSION_CHANGED_MESSAGE));
            }
            let Some(info) = core.sessions.get(session) else { return Ok(()) };
            let doc_id = info.doc_id.clone();
            let Some(entry) = core.docs.get_mut(&doc_id) else { return Ok(()) };
            if !entry.has_state || !entry.editable_now() {
                return Ok(());
            }
            let before = entry.sv();
            ydoc::apply_update(&entry.doc, &update).map_err(|e| AppError::new(ErrorCode::InvalidInput, e.to_string()))?;
            let after = entry.sv();
            let mut new_client = false;
            for (client, clock) in after.iter() {
                if before.get(client) < *clock {
                    let id = client.get();
                    if !entry.mine.contains(&id) {
                        entry.mine.push(id);
                        new_client = true;
                    }
                    new_client |= entry.client_id != id;
                    entry.client_id = id;
                }
            }
            let frame = Frame::new(FrameKind::Update, &doc_id).with_bin(update.clone());
            if let Ok(bytes) = frame.encode() {
                for other in entry.sessions.iter().filter(|s| s.as_str() != session) {
                    if let Some(info) = core.sessions.get(other) {
                        (info.sink)(bytes.clone());
                    }
                }
            }
            if entry.resetting {
                // Why: 다시 만드는 동안의 편집은 옛 Y에만 넣고(reset 때 백업) 서버로 보내지 않는다.
                if new_client {
                    self.log.post(LogOp::Meta(doc_id.clone(), entry.local_doc(false), entry.flags()));
                }
                self.log.send(LogOp::Append(doc_id.clone(), update))
            } else {
                // Why: 지우기만 한 편집은 clock이 늘지 않는다. saved 뒤 첫 편집에서 "확인 안 됨"을 먼저 디스크에 남긴다.
                let first_unconfirmed = !entry.unconfirmed;
                entry.unconfirmed = true;
                entry.pending_since.get_or_insert_with(Instant::now);
                entry.log_bytes += update.len() as u64 + 8;
                let compact = entry.log_bytes > self.options.log_compact_bytes;
                let done = if compact {
                    entry.log_bytes = 0;
                    self.log.send(LogOp::Save(doc_id.clone(), entry.local_doc(true), entry.flags()))
                } else {
                    if new_client || first_unconfirmed {
                        self.log.post(LogOp::Meta(doc_id.clone(), entry.local_doc(false), entry.flags()));
                    }
                    self.log.send(LogOp::Append(doc_id.clone(), update.clone()))
                };
                self.schedule_md(entry, &doc_id);
                Self::queue_outbox(core, &doc_id, update, Some((session.to_string(), seq)));
                done
            }
        };
        done.await.map_err(|_| local_save_error())?
    }

    pub(crate) async fn flush(&self, session: &str) -> Result<(), AppError> {
        if !lock(&self.core).sessions.contains_key(session) {
            return Ok(());
        }
        self.log.send(LogOp::Barrier).await.map_err(|_| local_save_error())?
    }

    pub(crate) async fn close(self: &Arc<Self>, session: &str) -> Result<(), AppError> {
        let doc_id = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            if core.retired.remove(session).is_some() {
                return Ok(());
            }
            let Some(info) = core.sessions.remove(session) else { return Ok(()) };
            let Some(entry) = core.docs.get_mut(&info.doc_id) else { return Ok(()) };
            entry.sessions.retain(|s| s != session);
            if !entry.sessions.is_empty() {
                return Ok(());
            }
            info.doc_id
        };
        let fs_guard = self.fs_lock.lock().await;
        let _ = self.write_md_locked(&doc_id, false);
        let done = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get_mut(&doc_id) else { return Ok(()) };
            if !entry.sessions.is_empty() {
                return Ok(());
            }
            if entry.unsaved() || entry.resetting || entry.hold {
                // Why: saved 전에 닫은 문서는 로컬 Y를 남기고 background로 남아 saved를 기다린다.
                entry.join = match entry.join {
                    Join::Joined { .. } => Join::Joined { background: true },
                    Join::Joining { .. } => Join::Joining { background: true },
                    Join::None => Join::None,
                };
                entry.log_bytes = 0;
                self.log.send(LogOp::Save(doc_id.clone(), entry.local_doc(true), entry.flags()))
            } else {
                if entry.join != Join::None {
                    core.send_server(Frame::new(FrameKind::Leave, &doc_id));
                }
                core.docs.remove(&doc_id);
                core.schedule_background();
                self.log.send(LogOp::Delete(doc_id.clone()))
            }
        };
        drop(fs_guard);
        done.await.map_err(|_| local_save_error())?
    }

    /// saved로 보내지 않은 변경이 없어진 닫힌 문서: `.md`를 맞추고 leave, 로컬 Y 삭제.
    async fn finish_background(self: &Arc<Self>, doc_id: String) {
        let _fs = self.fs_lock.lock().await;
        let _ = self.write_md_locked(&doc_id, false);
        let done = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get(&doc_id) else { return };
            if !entry.sessions.is_empty() || entry.unsaved() || entry.resetting {
                return;
            }
            if entry.join != Join::None {
                core.send_server(Frame::new(FrameKind::Leave, &doc_id));
            }
            core.docs.remove(&doc_id);
            core.schedule_background();
            self.log.send(LogOp::Delete(doc_id.clone()))
        };
        let _ = done.await;
    }

    // ---------- 서버 프레임 ----------

    pub(crate) fn on_frame(self: &Arc<Self>, frame: Frame) {
        match frame.kind {
            FrameKind::Joined => self.on_joined(frame),
            FrameKind::Saved => self.on_saved(frame),
            FrameKind::Ack => self.on_ack(frame),
            FrameKind::Update => self.on_remote_update(frame),
            FrameKind::Presence => lock(&self.core).send_sessions(&frame.doc_id.clone(), &frame),
            FrameKind::Access => self.on_access(frame),
            FrameKind::Gone => self.on_gone(frame),
            FrameKind::Tree => self.on_tree(),
            FrameKind::Error => self.on_error(frame),
            _ => {}
        }
    }

    /// reset 직전: 다시 만드는 동안 옛 Y에 넣어 둔 편집이 있으면 먼저 백업한다. 백업하지 못하면 false(reset하지 않음).
    fn backup_held_edits(self: &Arc<Self>, doc_id: &str) -> bool {
        for _ in 0..HELD_BACKUP_TRIES {
            let captured = {
                let core = lock(&self.core);
                let Some(entry) = core.docs.get(doc_id) else { return true };
                if !entry.resetting || entry.sv_bytes() == entry.reset_from {
                    return true;
                }
                Inner::backup_item(&core, doc_id).map(|item| (item, entry.sv_bytes()))
            };
            let Some((item, sv)) = captured else {
                self.keep_local(doc_id);
                return false;
            };
            match self.backup_items(&[item], &[]) {
                Ok(dir) => {
                    if let Some(entry) = lock(&self.core).docs.get_mut(doc_id) {
                        entry.reset_from = sv;
                    }
                    if let Some(dir) = dir {
                        self.notice(NoticeKind::BackedUp, None, 1, Some(dir));
                    }
                }
                Err(_) => {
                    self.keep_local(doc_id);
                    return false;
                }
            }
        }
        true
    }

    fn on_joined(self: &Arc<Self>, frame: Frame) {
        let Ok(Some(info)) = frame.json::<JoinedJson>() else { return };
        let doc_id = frame.doc_id.clone();
        if !self.backup_held_edits(&doc_id) {
            return;
        }
        let mut merged = false;
        let mut rebuild = None;
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let notify_merged = core.notify_merged;
            let Some(entry) = core.docs.get_mut(&doc_id) else {
                core.send_server(Frame::new(FrameKind::Leave, &doc_id));
                return;
            };
            let background = entry.background();
            if entry.hold {
                // Why: 백업하지 못해 맞추지 않기로 한 문서다. 늦게 온 joined로 덮지 않는다.
                core.send_server(Frame::new(FrameKind::Leave, &doc_id));
                if let Some(entry) = core.docs.get_mut(&doc_id) {
                    entry.join = Join::None;
                }
                return;
            }
            if entry.has_state && !entry.resetting && entry.generation != info.generation {
                // Why: 계보(gen)가 다르면 로컬 Y의 update를 서버 상태에 합칠 수 없다. 보내지 않은 변경은 백업한다.
                rebuild = Some(entry.unsaved());
            } else if entry.resetting || !entry.has_state {
                let doc = ydoc::new_doc(None);
                if ydoc::apply_update(&doc, &frame.bin).is_err() {
                    return;
                }
                let was_resetting = entry.resetting;
                if entry.generation != info.generation {
                    // Why: 다른 계보의 saved sv로는 새 상태의 pending을 판정할 수 없다. 다음 saved까지 비운다.
                    entry.acked_sv = Vec::new();
                }
                entry.doc = doc;
                entry.has_state = true;
                entry.resetting = false;
                entry.generation = info.generation;
                entry.editable = info.editable;
                entry.unconfirmed = false;
                entry.clear_outbox();
                entry.join = Join::Joined { background };
                entry.pending_since = entry.unsaved().then(Instant::now);
                entry.log_bytes = 0;
                let state = entry.state();
                let editable = entry.editable_now();
                self.log.post(LogOp::Replace(doc_id.clone(), entry.local_doc(true), entry.flags()));
                let sessions = entry.sessions.clone();
                let mut renamed = Vec::new();
                for old in sessions {
                    if was_resetting {
                        let new = random_id();
                        if let Some(info) = core.sessions.remove(&old) {
                            let frame = Frame::new(FrameKind::Reset, &doc_id)
                                .with_json(&json!({ "session": new, "editable": editable }))
                                .with_bin(state.clone());
                            if let Ok(bytes) = frame.encode() {
                                (info.sink)(bytes);
                            }
                            core.sessions.insert(new.clone(), SessionInfo { waiting_ready: false, ..info });
                            core.retired.insert(old.clone(), new.clone());
                            renamed.push((old, new));
                        }
                    } else if let Some(info) = core.sessions.get_mut(&old).filter(|i| i.waiting_ready) {
                        info.waiting_ready = false;
                        let frame = Frame::new(FrameKind::Ready, &doc_id).with_json(&json!({ "editable": editable })).with_bin(state.clone());
                        if let Ok(bytes) = frame.encode() {
                            (info.sink)(bytes);
                        }
                    }
                }
                if let Some(entry) = core.docs.get_mut(&doc_id) {
                    for (old, new) in renamed {
                        if let Some(s) = entry.sessions.iter_mut().find(|s| **s == old) {
                            *s = new;
                        }
                    }
                    entry.release_waiters();
                    self.schedule_md(entry, &doc_id);
                }
            } else {
                let before = entry.sv();
                if ydoc::apply_update(&entry.doc, &frame.bin).is_err() {
                    return;
                }
                let changed = entry.sv() != before;
                let was_editable = entry.editable_now();
                entry.editable = info.editable;
                let now_editable = entry.editable_now();
                let server_sv = store::decode_sv(&frame.sv);
                let diff = entry.doc.transact().encode_diff_v1(&server_sv);
                let send_diff = entry.too_large < 2 && adds_to_server(&entry.sv(), &server_sv, &diff, &frame.bin);
                entry.join = Join::Joined { background };
                entry.release_waiters();
                if changed {
                    merged = notify_merged;
                    self.log.post(LogOp::Append(doc_id.clone(), frame.bin.clone()));
                    self.schedule_md(entry, &doc_id);
                    core.send_sessions(&doc_id, &Frame::new(FrameKind::Update, &doc_id).with_bin(frame.bin.clone()));
                }
                if was_editable != now_editable {
                    core.send_sessions(&doc_id, &access_frame(&doc_id, now_editable, false));
                }
                if send_diff {
                    Self::queue_outbox(core, &doc_id, diff, None);
                }
            }
        }
        if merged {
            self.notice(NoticeKind::Merged, None, 1, None);
        }
        if let Some(backup) = rebuild {
            self.rebuild(&doc_id, backup);
        }
    }

    fn on_saved(self: &Arc<Self>, frame: Frame) {
        let doc_id = frame.doc_id.clone();
        let finish = {
            let mut core = lock(&self.core);
            let Some(entry) = core.docs.get_mut(&doc_id) else { return };
            if entry.resetting || !entry.has_state {
                return;
            }
            entry.acked_sv = frame.sv;
            if entry.acked_latest && entry.outbox.is_empty() {
                entry.unconfirmed = false;
            }
            if !entry.unsaved() {
                entry.pending_since = None;
            }
            self.log.post(LogOp::Meta(doc_id.clone(), entry.local_doc(false), entry.flags()));
            entry.sessions.is_empty() && !entry.unsaved()
        };
        if finish {
            let inner = self.clone();
            self.spawn_bg(async move { inner.finish_background(doc_id).await });
        }
    }

    fn on_ack(&self, frame: Frame) {
        let Ok(Some(SeqJson { seq })) = frame.json::<SeqJson>() else { return };
        let notify = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            if let Some((doc_id, editors)) = core.sent.remove(&seq) {
                for (session, editor_seq) in editors {
                    core.send_session(&session, &Frame::new(FrameKind::Ack, &doc_id).with_json(&json!({ "seq": editor_seq })));
                }
                if let Some(entry) = core.docs.get_mut(&doc_id)
                    && entry.last_sent == Some(seq)
                {
                    entry.acked_latest = true;
                }
            }
            !std::mem::replace(&mut core.records_notified, true)
        };
        if notify {
            self.emit(SyncEvent::RecordsChanged);
        }
    }

    fn on_remote_update(self: &Arc<Self>, frame: Frame) {
        let doc_id = frame.doc_id.clone();
        let notify = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get_mut(&doc_id) else { return };
            if !entry.has_state || entry.resetting || ydoc::apply_update(&entry.doc, &frame.bin).is_err() {
                return;
            }
            entry.log_bytes += frame.bin.len() as u64 + 8;
            self.log.post(LogOp::Append(doc_id.clone(), frame.bin.clone()));
            self.schedule_md(entry, &doc_id);
            core.send_sessions(&doc_id, &frame);
            !std::mem::replace(&mut core.records_notified, true)
        };
        if notify {
            self.emit(SyncEvent::RecordsChanged);
        }
    }

    fn on_access(self: &Arc<Self>, frame: Frame) {
        let Ok(Some(EditableJson { editable })) = frame.json::<EditableJson>() else { return };
        let doc_id = frame.doc_id.clone();
        let rebuild = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get_mut(&doc_id) else { return };
            entry.editable = editable;
            let now = entry.editable_now();
            let rebuild = !editable && entry.has_state && !entry.resetting && entry.unsaved();
            core.send_sessions(&doc_id, &access_frame(&doc_id, now, false));
            rebuild
        };
        if rebuild {
            self.rebuild(&doc_id, true);
        }
        self.spawn_link_refresh();
    }

    fn on_gone(self: &Arc<Self>, frame: Frame) {
        let reason = frame.json::<ReasonJson>().ok().flatten().map(|r| r.reason).unwrap_or_default();
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            // Why: 내가 지운 문서의 gone은 알리지 않는다. 세션은 reconcile이 조용히 닫는다.
            if !core.own_deletes.contains(&frame.doc_id) {
                core.send_sessions(&frame.doc_id, &frame);
            }
            if let Some(entry) = core.docs.get_mut(&frame.doc_id) {
                entry.join = Join::None;
                entry.clear_outbox();
                entry.waiters.clear();
                if reason == "unsupported" {
                    entry.editable = false;
                }
            }
        }
        if reason != "unsupported" {
            self.spawn_reconcile();
        }
        self.spawn_link_refresh();
    }

    fn on_tree(self: &Arc<Self>) {
        lock(&self.core).records_notified = false;
        self.emit(SyncEvent::RecordsChanged);
        self.spawn_reconcile();
        self.spawn_link_refresh();
    }

    fn on_error(self: &Arc<Self>, frame: Frame) {
        let Ok(Some(error)) = frame.json::<ErrorJson>() else { return };
        let Some(seq) = error.seq else { return };
        if error.code != codes::FORBIDDEN && error.code != codes::TOO_LARGE {
            // Why: 거부(rejected)는 서버가 버린 변경만이다. 그 밖(제한 초과 등)은 연결이 닫히고 다시 보낸다.
            lock(&self.core).sent.remove(&seq);
            return;
        }
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some((doc_id, editors)) = core.sent.remove(&seq) else { return };
            for (session, editor_seq) in editors {
                core.send_session(&session, &Frame::new(FrameKind::Rejected, &doc_id).with_json(&json!({ "seq": editor_seq })));
            }
            let Some(entry) = core.docs.get_mut(&doc_id) else { return };
            if entry.resetting {
                return;
            }
            if error.code == codes::TOO_LARGE {
                if entry.too_large >= 1 {
                    // Why: 두 번째부터는 백업·reset을 되풀이하지 않고 읽기 전용으로 둔다. 같은 변경을 다시 보내지 않는다.
                    entry.too_large = 2;
                    entry.clear_outbox();
                    core.send_sessions(&doc_id, &access_frame(&doc_id, false, true));
                    return;
                }
                entry.too_large = 1;
            }
            drop(guard);
            self.rebuild(&doc_id, true);
        }
    }

    fn spawn_reconcile(self: &Arc<Self>) {
        let inner = self.clone();
        self.spawn_bg(async move {
            let _ = inner.reconcile_now().await;
        });
    }

    /// 권한이 바뀌었을 수 있다: 링크를 다시 읽고 화면에 알린다. 회수면 정리한다.
    pub(crate) fn spawn_link_refresh(self: &Arc<Self>) {
        let inner = self.clone();
        self.spawn_bg(async move {
            if let Ok(Some(_)) = inner.client.refresh_link(inner.ctx.root()).await {
                inner.emit(SyncEvent::ServerLinkChanged);
            }
            inner.sync_revocation().await;
        });
    }
}

fn access_frame(doc_id: &str, editable: bool, too_large: bool) -> Frame {
    let json = if too_large { json!({ "editable": editable, "reason": "tooLarge" }) } else { json!({ "editable": editable }) };
    Frame::new(FrameKind::Access, doc_id).with_json(&json)
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(spec_core::docs::DOC_EXT).unwrap_or(name).to_string()
}
