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
use super::store::{self, LocalDoc, LogOp, write_backup};
use super::{ChannelSink, CollabOpened, CollabReason, Core, Inner, NoticeKind, SyncEvent, SyncState, lock, random_id};

/// 연결 하나에서 background join으로 동시에 열어 두는 문서 수(서버 상한 50보다 낮게).
const MAX_BACKGROUND: usize = 40;
/// `collab_open`이 `joined`를 기다리는 상한. 넘으면 `connecting`으로 열고 뒤에 `ready`를 보낸다.
const JOIN_WAIT: Duration = Duration::from_secs(8);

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

    fn from_local(local: &LocalDoc, unconfirmed: bool, path: Option<String>) -> Self {
        let mut entry = Self::empty(path);
        let doc = ydoc::new_doc(None);
        if ydoc::apply_update(&doc, &local.state).is_ok() {
            entry.doc = doc;
            entry.has_state = true;
        }
        entry.generation = local.generation.clone();
        entry.client_id = local.client_id;
        if local.client_id != 0 {
            entry.mine.push(local.client_id);
        }
        entry.acked_sv = local.acked_sv.clone();
        entry.md_sv = local.md_sv.clone();
        entry.unconfirmed = unconfirmed;
        if local.is_pending() || unconfirmed {
            entry.pending_since = Some(Instant::now());
        }
        entry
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

    pub(crate) fn on_disconnect(&mut self) {
        self.join = Join::None;
        self.clear_outbox();
        self.last_sent = None;
        self.acked_latest = true;
        self.waiters.clear();
    }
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
        let active = self.docs.values().filter(|e| e.background()).count();
        let mut ids: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, e)| e.sessions.is_empty() && e.join == Join::None && e.unsaved())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        for id in ids.into_iter().take(MAX_BACKGROUND.saturating_sub(active)) {
            let Some(entry) = self.docs.get(&id) else { continue };
            let frame = join_frame(&id, entry, true);
            if self.send_server(frame)
                && let Some(entry) = self.docs.get_mut(&id)
            {
                entry.join = Join::Joining { background: true };
            }
        }
    }

    /// 로컬 Y를 서버 상태로 다시 만든다: leave 뒤 빈 sv로 다시 join(받은 전체 상태로 `reset`).
    fn start_rebuild(&mut self, doc_id: &str) {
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
}

fn join_frame(doc_id: &str, entry: &DocEntry, background: bool) -> Frame {
    let sv = if entry.has_state && !entry.resetting { entry.sv_bytes() } else { StateVector::default().encode_v1() };
    let frame = Frame::new(FrameKind::Join, doc_id).with_sv(sv);
    if background { frame.with_json(&json!({ "background": true })) } else { frame }
}

fn update_is_empty(update: &[u8]) -> bool {
    Update::decode_v1(update).map(|u| u.is_empty()).unwrap_or(true)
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
        tokio::spawn(async move {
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
            if !entry.has_state {
                return Ok(false);
            }
            let sv = entry.sv_bytes();
            if sv == entry.md_sv && !force {
                return Ok(false);
            }
            (entry.state(), sv, path.or_else(|| entry.path.clone()))
        };
        let Some(path) = path else { return Ok(false) };
        let file = md::fs_path(self.ctx.docs_dir(), &path);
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
            self.log.post(LogOp::Meta(doc_id.to_string(), entry.local_doc(false), entry.unconfirmed));
        }
        Ok(true)
    }

    /// 백업 폴더 1개에 문서들을 `render_doc` 결과로 남긴다. 돌려주는 값 = 화면에 보일 폴더 경로.
    pub(crate) fn backup_items(&self, items: &[BackupItem], raw: &[(String, Vec<u8>)]) -> Option<String> {
        if items.is_empty() && raw.is_empty() {
            return None;
        }
        let tmp = self.store.begin_backup().ok()?;
        for (path, doc_id, state) in items {
            let file = md::fs_path(self.ctx.docs_dir(), path);
            let base = self.store.load_base(doc_id).ok().flatten().or_else(|| fs::read(&file).ok());
            let content = base
                .and_then(|b| render_from_state(&b, state).ok())
                .or_else(|| collab::update_to_markdown(state).ok().map(String::into_bytes))
                .unwrap_or_default();
            let _ = write_backup(&tmp, path, &content);
        }
        for (path, bytes) in raw {
            let _ = write_backup(&tmp, path, bytes);
        }
        let dir = self.store.finish_backup(&tmp).ok()?;
        Some(self.store.display_path(&dir))
    }

    fn backup_and_notify(&self, items: Vec<BackupItem>) {
        let count = items.len();
        if let Some(dir) = self.backup_items(&items, &[]) {
            self.notice(NoticeKind::BackedUp, None, count, Some(dir));
        }
    }

    fn backup_item(core: &Core, doc_id: &str) -> Option<BackupItem> {
        let entry = core.docs.get(doc_id)?;
        let path = core.paths.get(doc_id).cloned().or_else(|| entry.path.clone())?;
        Some((path, doc_id.to_string(), entry.state()))
    }

    // ---------- 시작·재연결 ----------

    pub(crate) fn load_paths(&self) {
        let Ok(Some(manifest)) = self.store.read_manifest() else { return };
        let prefix = self.ctx.docs_repo_prefix();
        let paths = super::reconcile::doc_paths(&prefix, &manifest);
        lock(&self.core).paths = paths;
    }

    /// 디스크의 로컬 Y를 불러온다. `.md`가 Y와 다르면 다시 쓰고, 보내지 않은 변경이 없으면 Y를 지운다.
    pub(crate) async fn load_local_docs(self: &Arc<Self>) {
        let ids = self.store.local_doc_ids();
        if ids.is_empty() {
            return;
        }
        let mut scanned: Option<HashMap<String, String>> = None;
        for id in ids {
            let Ok(Some((local, unconfirmed))) = self.store.load_doc_full(&id) else { continue };
            let known = lock(&self.core).paths.get(&id).cloned();
            let path = known.or_else(|| scanned.get_or_insert_with(|| self.scan_doc_ids()).get(&id).cloned());
            let entry = DocEntry::from_local(&local, unconfirmed, path);
            let unsaved = entry.unsaved();
            lock(&self.core).docs.insert(id.clone(), entry);
            let _ = self.write_md(&id).await;
            if !unsaved {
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
            if let Ok(Some((local, unconfirmed))) = self.store.load_doc_full(&id) {
                let path = core.paths.get(&id).cloned();
                core.docs.insert(id, DocEntry::from_local(&local, unconfirmed, path));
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
                let op = if entry.unsaved() || !entry.sessions.is_empty() {
                    LogOp::Save(id.clone(), entry.local_doc(true), entry.unconfirmed)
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
        let session = random_id();
        let mut title = match &parsed {
            Some(Ok(p)) => p.meta.title.clone(),
            _ => file_stem(rel.as_str()),
        };
        let read_only = |reason: CollabReason, doc_id: &str, title: &str| CollabOpened {
            session: session.clone(),
            doc_id: doc_id.to_string(),
            generation: String::new(),
            path: rel.as_str().to_string(),
            title: title.to_string(),
            editable: false,
            reason: Some(reason),
            update: Vec::new(),
        };
        let by_param = doc_id.is_some();
        let doc_id = match (doc_id, &parsed) {
            (Some(id), _) => id.to_string(),
            (None, Some(Ok(p))) => p.meta.id.clone(),
            (None, Some(Err(_))) => return Ok(read_only(CollabReason::MetaError, "", &title)),
            (None, None) => return Err(AppError::not_found()),
        };
        if !codes::is_valid_doc_id(&doc_id) {
            return Ok(read_only(CollabReason::Unsupported, &doc_id, &title));
        }
        let mut result_path = rel.as_str().to_string();
        if let Some(manifest) = self.store.read_manifest()? {
            let prefix = self.ctx.docs_repo_prefix();
            let found: Vec<_> = manifest
                .entries
                .iter()
                .filter(|e| e.kind == store::ManifestKind::Doc && e.doc_id.as_deref() == Some(doc_id.as_str()))
                .collect();
            let Some(entry) = found.first() else { return Ok(read_only(CollabReason::NotInManifest, &doc_id, &title)) };
            let Some(server_path) = super::to_docs_rel(&prefix, &entry.path) else {
                return Ok(read_only(CollabReason::NotInManifest, &doc_id, &title));
            };
            if found.len() > 1 || entry.syncable == Some(false) {
                return Ok(read_only(CollabReason::Unsupported, &doc_id, &title));
            }
            if server_path != result_path {
                // Why: docId 없이 연 경로가 서버의 그 문서 경로와 다르면 서버에 없는 파일이다(같은 id를 가진 사본 등).
                if !by_param {
                    return Ok(read_only(CollabReason::NotInManifest, &doc_id, &title));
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
        let waiter = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            if !core.docs.contains_key(&doc_id) {
                let entry = match self.store.load_doc_full(&doc_id).ok().flatten() {
                    Some((local, unconfirmed)) => DocEntry::from_local(&local, unconfirmed, Some(result_path.clone())),
                    None => DocEntry::empty(Some(result_path.clone())),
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
                Join::None if connected => {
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
        if let Some(rx) = waiter {
            let _ = tokio::time::timeout(JOIN_WAIT, rx).await;
        }
        let mut guard = lock(&self.core);
        let core = &mut *guard;
        let state = core.state;
        let Some(entry) = core.docs.get(&doc_id) else { return Ok(read_only(CollabReason::NotInManifest, &doc_id, &title)) };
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
            let Some(info) = core.sessions.get(session) else { return Ok(()) };
            let doc_id = info.doc_id.clone();
            let Some(entry) = core.docs.get_mut(&doc_id) else { return Ok(()) };
            if !entry.has_state || entry.resetting || !entry.editable_now() {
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
                    }
                    new_client |= entry.client_id != id;
                    entry.client_id = id;
                }
            }
            entry.unconfirmed = true;
            entry.pending_since.get_or_insert_with(Instant::now);
            entry.log_bytes += update.len() as u64 + 8;
            let compact = entry.log_bytes > self.options.log_compact_bytes;
            let done = if compact {
                entry.log_bytes = 0;
                self.log.send(LogOp::Save(doc_id.clone(), entry.local_doc(true), true))
            } else {
                if new_client {
                    self.log.post(LogOp::Meta(doc_id.clone(), entry.local_doc(false), true));
                }
                self.log.send(LogOp::Append(doc_id.clone(), update.clone()))
            };
            self.schedule_md(entry, &doc_id);
            let frame = Frame::new(FrameKind::Update, &doc_id).with_bin(update.clone());
            if let Ok(bytes) = frame.encode() {
                for other in entry.sessions.iter().filter(|s| s.as_str() != session) {
                    if let Some(info) = core.sessions.get(other) {
                        (info.sink)(bytes.clone());
                    }
                }
            }
            Self::queue_outbox(core, &doc_id, update, Some((session.to_string(), seq)));
            done
        };
        done.await.map_err(|_| AppError::new(ErrorCode::Io, "로컬 저장을 끝내지 못했습니다"))?
    }

    pub(crate) async fn flush(&self, session: &str) -> Result<(), AppError> {
        if !lock(&self.core).sessions.contains_key(session) {
            return Ok(());
        }
        self.log.send(LogOp::Barrier).await.map_err(|_| AppError::new(ErrorCode::Io, "로컬 저장을 끝내지 못했습니다"))?
    }

    pub(crate) async fn close(self: &Arc<Self>, session: &str) -> Result<(), AppError> {
        let doc_id = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            if core.retired.remove(session) {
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
            if entry.unsaved() {
                // Why: saved 전에 닫은 문서는 로컬 Y를 남기고 background로 남아 saved를 기다린다.
                entry.join = match entry.join {
                    Join::Joined { .. } => Join::Joined { background: true },
                    Join::Joining { .. } => Join::Joining { background: true },
                    Join::None => Join::None,
                };
                entry.log_bytes = 0;
                self.log.send(LogOp::Save(doc_id.clone(), entry.local_doc(true), entry.unconfirmed))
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
        done.await.map_err(|_| AppError::new(ErrorCode::Io, "로컬 저장을 끝내지 못했습니다"))?
    }

    /// saved로 보내지 않은 변경이 없어진 닫힌 문서: `.md`를 맞추고 leave, 로컬 Y 삭제.
    async fn finish_background(self: &Arc<Self>, doc_id: String) {
        let _fs = self.fs_lock.lock().await;
        let _ = self.write_md_locked(&doc_id, false);
        let done = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get(&doc_id) else { return };
            if !entry.sessions.is_empty() || entry.unsaved() {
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

    fn on_joined(self: &Arc<Self>, frame: Frame) {
        let Ok(Some(info)) = frame.json::<JoinedJson>() else { return };
        let doc_id = frame.doc_id.clone();
        let mut backup = None;
        let mut merged = false;
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get_mut(&doc_id) else {
                core.send_server(Frame::new(FrameKind::Leave, &doc_id));
                return;
            };
            let background = entry.background();
            if entry.has_state && !entry.resetting && entry.generation != info.generation {
                // Why: 계보(gen)가 다르면 로컬 Y의 update를 서버 상태에 합칠 수 없다. 보내지 않은 변경은 백업한다.
                if entry.unsaved() {
                    backup = Self::backup_item(core, &doc_id);
                }
                core.start_rebuild(&doc_id);
            } else if entry.resetting || !entry.has_state {
                let doc = ydoc::new_doc(None);
                if ydoc::apply_update(&doc, &frame.bin).is_err() {
                    return;
                }
                let was_resetting = entry.resetting;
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
                self.log.post(LogOp::Save(doc_id.clone(), entry.local_doc(true), false));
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
                            core.retired.insert(old.clone());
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
                    for waiter in entry.waiters.drain(..) {
                        let _ = waiter.send(());
                    }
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
                entry.join = Join::Joined { background };
                for waiter in entry.waiters.drain(..) {
                    let _ = waiter.send(());
                }
                if changed {
                    merged = true;
                    self.log.post(LogOp::Append(doc_id.clone(), frame.bin.clone()));
                    self.schedule_md(entry, &doc_id);
                    core.send_sessions(&doc_id, &Frame::new(FrameKind::Update, &doc_id).with_bin(frame.bin.clone()));
                }
                if was_editable != now_editable {
                    core.send_sessions(&doc_id, &access_frame(&doc_id, now_editable, false));
                }
                if !update_is_empty(&diff) {
                    Self::queue_outbox(core, &doc_id, diff, None);
                }
            }
        }
        if merged {
            self.notice(NoticeKind::Merged, None, 1, None);
        }
        if let Some(item) = backup {
            self.backup_and_notify(vec![item]);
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
            self.log.post(LogOp::Meta(doc_id.clone(), entry.local_doc(false), entry.unconfirmed));
            entry.sessions.is_empty() && !entry.unsaved()
        };
        if finish {
            let inner = self.clone();
            tokio::spawn(async move { inner.finish_background(doc_id).await });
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
        let backup = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some(entry) = core.docs.get_mut(&doc_id) else { return };
            entry.editable = editable;
            let now = entry.editable_now();
            let rebuild = !editable && entry.has_state && !entry.resetting && entry.unsaved();
            core.send_sessions(&doc_id, &access_frame(&doc_id, now, false));
            if rebuild {
                let item = Self::backup_item(core, &doc_id);
                core.start_rebuild(&doc_id);
                item
            } else {
                None
            }
        };
        if let Some(item) = backup {
            self.backup_and_notify(vec![item]);
        }
        self.spawn_link_refresh();
    }

    fn on_gone(self: &Arc<Self>, frame: Frame) {
        let reason = frame.json::<ReasonJson>().ok().flatten().map(|r| r.reason).unwrap_or_default();
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            core.send_sessions(&frame.doc_id, &frame);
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
        let backup = {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let Some((doc_id, editors)) = core.sent.remove(&seq) else { return };
            for (session, editor_seq) in editors {
                core.send_session(&session, &Frame::new(FrameKind::Rejected, &doc_id).with_json(&json!({ "seq": editor_seq })));
            }
            if error.code != codes::FORBIDDEN && error.code != codes::TOO_LARGE {
                return;
            }
            let Some(entry) = core.docs.get_mut(&doc_id) else { return };
            if entry.resetting {
                return;
            }
            if error.code == codes::TOO_LARGE {
                if entry.too_large >= 1 {
                    // Why: 두 번째부터는 백업·reset을 되풀이하지 않고 읽기 전용으로 둔다.
                    entry.too_large = 2;
                    entry.clear_outbox();
                    core.send_sessions(&doc_id, &access_frame(&doc_id, false, true));
                    return;
                }
                entry.too_large = 1;
            }
            let item = Self::backup_item(core, &doc_id);
            core.start_rebuild(&doc_id);
            item
        };
        if let Some(item) = backup {
            self.backup_and_notify(vec![item]);
        }
    }

    fn spawn_reconcile(self: &Arc<Self>) {
        let inner = self.clone();
        tokio::spawn(async move {
            let _ = inner.reconcile_now().await;
        });
    }

    /// 권한이 바뀌었을 수 있다: 링크를 다시 읽고 화면에 알린다.
    pub(crate) fn spawn_link_refresh(self: &Arc<Self>) {
        let inner = self.clone();
        tokio::spawn(async move {
            if let Ok(Some(_)) = inner.client.refresh_link(inner.ctx.root()).await {
                inner.emit(SyncEvent::ServerLinkChanged);
            }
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
