//! 문서 방: yrs 문서 1개, 참여 연결, presence, 디바운스 저장(`saved`), 기록 상태(`edit_seq`·`recorded_seq`).
//! 방 잠금은 짧게만 잡고(await 없음) 연결에는 `Outbox`로만 보낸다.

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use serde_json::json;
use sha2::{Digest, Sha256};
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::collab::{Node, markdown, ydoc};
use spec_core::docs::{EditableMeta, frontmatter, sha256_hex};
use sqlx::PgPool;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Any, Doc, Map, ReadTxn, StateVector, Transact, Update};

use crate::records::{Skip, render_ydoc};

pub type ConnId = u64;

/// 디바운스: 마지막 update 뒤 이 시간 조용하면 저장한다.
pub const SAVE_DEBOUNCE: Duration = Duration::from_secs(1);
/// 계속 입력 중이어도 첫 미저장 변경 뒤 이 시간 안에 저장한다.
pub const SAVE_MAX_WAIT: Duration = Duration::from_secs(2);

/// 연결 task에 보내는 명령.
pub enum Cmd {
    Frame(Bytes),
    Close(u16),
    Recheck,
    Gone {
        doc_id: String,
        reason: &'static str,
    },
}

impl Cmd {
    fn bytes(&self) -> usize {
        match self {
            Cmd::Frame(b) => b.len(),
            _ => 0,
        }
    }
}

pub fn frame_bytes(frame: &Frame) -> Bytes {
    // Why: docId는 decode·색인에서 이미 형식을 확인했으므로 encode가 실패하지 않는다.
    Bytes::from(frame.encode().unwrap_or_default())
}

pub fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// HMAC-SHA256(RFC 2104). 키가 블록(64바이트)보다 길면 먼저 해시한다.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let ipad: Vec<u8> = block.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = block.iter().map(|b| b ^ 0x5c).collect();
    let inner = Sha256::new()
        .chain_update(&ipad)
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(&opad)
        .chain_update(inner)
        .finalize()
        .into()
}

/// presence의 사용자 id: 서버 비밀값으로 만든 HMAC(이메일·DB id를 드러내지 않고 밖에서 다시 계산할 수 없음).
pub fn opaque_user_id(key: &[u8], project_id: &str, user_id: i64) -> String {
    let mac = hmac_sha256(key, format!("{project_id}:{user_id}").as_bytes());
    let hex: String = mac.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("u_{hex}")
}

/// 연결 1개로 보낼 명령 대기열. 개수(채널 크기)와 바이트 합 둘 다 상한이 있다.
#[derive(Clone)]
pub struct Outbox {
    tx: mpsc::Sender<Cmd>,
    queued: Arc<AtomicUsize>,
    max_bytes: usize,
    kill: CancellationToken,
}

impl Outbox {
    pub fn new(tx: mpsc::Sender<Cmd>, max_bytes: usize, kill: CancellationToken) -> Self {
        Self {
            tx,
            queued: Arc::new(AtomicUsize::new(0)),
            max_bytes,
            kill,
        }
    }

    pub fn send(&self, cmd: Cmd) {
        let len = cmd.bytes();
        let before = self.queued.fetch_add(len, Ordering::AcqRel);
        // Why: 받는 쪽이 밀리면 기다리지 않고 그 연결을 끊는다(다시 연결하면 sv 차이로 따라잡는다).
        if before.saturating_add(len) > self.max_bytes {
            self.queued.fetch_sub(len, Ordering::AcqRel);
            self.kill.cancel();
            return;
        }
        if let Err(e) = self.tx.try_send(cmd) {
            self.queued.fetch_sub(len, Ordering::AcqRel);
            if matches!(e, mpsc::error::TrySendError::Full(_)) {
                self.kill.cancel();
            }
        }
    }

    /// 연결 task가 명령 1개를 꺼냈다.
    pub fn taken(&self, cmd: &Cmd) {
        self.queued.fetch_sub(cmd.bytes(), Ordering::AcqRel);
    }

    pub fn queued_bytes(&self) -> usize {
        self.queued.load(Ordering::Acquire)
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// hub 전체 메모리 예산: 메모리 방 수와 방 상태 바이트 합. 늘리고 줄이는 것은 원자적이다.
pub struct Budget {
    bytes: AtomicUsize,
    rooms: AtomicUsize,
    max_bytes: usize,
    max_rooms: usize,
}

impl Budget {
    pub fn new(max_rooms: usize, max_bytes: usize) -> Self {
        Self {
            bytes: AtomicUsize::new(0),
            rooms: AtomicUsize::new(0),
            max_bytes,
            max_rooms,
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.bytes.load(Ordering::Acquire)
    }

    pub fn rooms(&self) -> usize {
        self.rooms.load(Ordering::Acquire)
    }

    // Why: 먼저 더하고 넘으면 되돌린다. 동시에 잡는 쪽이 잠깐 실패할 수는 있어도 상한을 넘지는 않는다.
    fn try_add(&self, n: usize) -> bool {
        let before = self.bytes.fetch_add(n, Ordering::AcqRel);
        if before.saturating_add(n) > self.max_bytes {
            self.bytes.fetch_sub(n, Ordering::AcqRel);
            return false;
        }
        true
    }

    fn force_add(&self, n: usize) {
        self.bytes.fetch_add(n, Ordering::AcqRel);
    }

    /// 앞서 더한 만큼만 뺀다(호출자가 보장).
    fn sub(&self, n: usize) {
        self.bytes.fetch_sub(n, Ordering::AcqRel);
    }

    fn try_room(&self) -> bool {
        let before = self.rooms.fetch_add(1, Ordering::AcqRel);
        if before >= self.max_rooms {
            self.rooms.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        true
    }

    fn release_room(&self) {
        self.rooms.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 방을 열기 전에 잡은 예산(방 1칸 + 상태 바이트). 방이 되지 못하면 Drop이 돌려준다.
pub struct Reservation {
    budget: Arc<Budget>,
    bytes: usize,
    room: bool,
}

impl Reservation {
    /// 방 1칸을 잡는다. 방 수 상한이면 None.
    pub fn room(budget: &Arc<Budget>) -> Option<Reservation> {
        budget.try_room().then(|| Reservation {
            budget: budget.clone(),
            bytes: 0,
            room: true,
        })
    }

    /// 상태 바이트를 더 잡는다. 바이트 상한을 넘으면 false.
    pub fn bytes(&mut self, n: usize) -> bool {
        if self.budget.try_add(n) {
            self.bytes += n;
            true
        } else {
            false
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.sub(self.bytes);
        if self.room {
            self.budget.release_room();
        }
    }
}

#[derive(Clone)]
pub struct Member {
    pub user_id: i64,
    pub name: String,
    /// presence에 보이는 불투명 id.
    pub presence_id: String,
    pub background: bool,
    pub out: Outbox,
}

impl Member {
    pub fn send(&self, cmd: Cmd) {
        self.out.send(cmd);
    }
}

/// DB 행에서 읽은 방 상태.
pub struct Loaded {
    pub generation: String,
    pub state: Vec<u8>,
    pub edit_seq: i64,
    pub recorded_seq: i64,
    pub editors: Vec<(i64, i64)>,
    pub last_editor_id: Option<i64>,
    pub last_edit_at: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Location {
    /// 저장소 기준 경로.
    pub path: String,
    /// 문서 폴더 기준 경로(권한 판정).
    pub rel: String,
    pub title: String,
}

pub struct JoinedInfo {
    pub generation: String,
    pub location: Location,
    pub diff: Vec<u8>,
    pub sv: Vec<u8>,
    pub saved_sv: Vec<u8>,
}

pub enum Applied {
    Ok,
    TooLarge,
    Invalid,
    Gone,
    Broken,
}

pub struct Replacement<'a> {
    pub user_id: i64,
    pub base_hash: &'a str,
    pub body: &'a Node,
    pub body_len: usize,
    pub meta: &'a EditableMeta,
    pub head: &'a [u8],
    pub doc_max: u64,
    pub max_state: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Replaced {
    Done { written: bool, hash: String },
    Conflict,
    TooLarge,
    Unsupported,
    Gone,
    Broken,
}

impl From<Skip> for Replaced {
    fn from(skip: Skip) -> Self {
        match skip {
            Skip::TooLarge => Replaced::TooLarge,
            Skip::Unsupported => Replaced::Unsupported,
        }
    }
}

/// 기록할 때 쓰는 방 상태 사본.
pub struct Snapshot {
    pub state: Vec<u8>,
    pub edit_seq: i64,
    pub recorded_seq: i64,
    pub editors: Vec<(i64, i64)>,
    pub last_editor_id: Option<i64>,
    pub last_edit_at: Option<f64>,
}

pub struct DirtyInfo {
    pub edit_seq: i64,
    pub recorded_seq: i64,
    pub last_edit_at: Option<f64>,
}

pub(crate) struct SaveSnap {
    pub(crate) generation: String,
    pub(crate) state: Vec<u8>,
    pub(crate) sv: Vec<u8>,
    pub(crate) edit_seq: i64,
    pub(crate) recorded_seq: i64,
    pub(crate) editors: String,
    pub(crate) last_editor_id: Option<i64>,
    pub(crate) last_edit_at: Option<f64>,
}

pub(crate) enum Next {
    Wait(Option<Instant>),
    Save,
    Unload,
    Exit,
}

pub(crate) struct Unloaded {
    pub clean: bool,
    pub generation: String,
}

pub struct Room {
    pub project_id: String,
    pub doc_id: String,
    inner: Mutex<RoomState>,
    pub(crate) wake: Notify,
    /// 저장은 1번에 1개(옛 스냅숏이 새 저장을 덮지 않게).
    pub(crate) save_lock: tokio::sync::Mutex<()>,
    budget: Arc<Budget>,
    /// 이 방이 예산에 올린 상태 크기(마지막 전체 encode + 그 뒤 받은 update 길이의 합, 위쪽 추정).
    state_len: AtomicUsize,
    holds_slot: AtomicBool,
}

struct RoomState {
    doc: Doc,
    generation: String,
    location: Location,
    edit_seq: i64,
    recorded_seq: i64,
    /// 사용자 → 그 사용자의 마지막 편집 seq.
    editors: HashMap<i64, i64>,
    last_editor_id: Option<i64>,
    last_edit_at: Option<f64>,
    saved_sv: Vec<u8>,
    unsaved_since: Option<Instant>,
    /// 저장이 실패했으면 이때까지 다시 저장하지 않는다.
    retry_at: Option<Instant>,
    last_update: Instant,
    members: HashMap<ConnId, Member>,
    empty_since: Option<Instant>,
    deleted: bool,
    closed: bool,
}

fn editors_json(editors: &HashMap<i64, i64>, recorded: i64) -> String {
    let list: Vec<[i64; 2]> = editors
        .iter()
        .filter(|(_, seq)| **seq > recorded)
        .map(|(u, s)| [*u, *s])
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
}

impl Room {
    /// `reserved`는 방 1칸과 `loaded.state` 길이만큼 잡은 예산이다. 방이 그 예산을 넘겨받는다.
    pub fn new(
        project_id: &str,
        doc_id: &str,
        loaded: Loaded,
        location: Location,
        mut reserved: Reservation,
    ) -> Result<Room, String> {
        let doc = ydoc::doc_from_update(&loaded.state).map_err(|e| e.to_string())?;
        let saved_sv = doc.transact().state_vector().encode_v1();
        let now = Instant::now();
        let charged = std::mem::take(&mut reserved.bytes);
        let slot = std::mem::replace(&mut reserved.room, false);
        let budget = reserved.budget.clone();
        Ok(Room {
            project_id: project_id.to_string(),
            doc_id: doc_id.to_string(),
            inner: Mutex::new(RoomState {
                doc,
                generation: loaded.generation,
                location,
                edit_seq: loaded.edit_seq,
                recorded_seq: loaded.recorded_seq,
                editors: loaded.editors.into_iter().collect(),
                last_editor_id: loaded.last_editor_id,
                last_edit_at: loaded.last_edit_at,
                saved_sv,
                unsaved_since: None,
                retry_at: None,
                last_update: now,
                members: HashMap::new(),
                empty_since: Some(now),
                deleted: false,
                closed: false,
            }),
            wake: Notify::new(),
            save_lock: tokio::sync::Mutex::new(()),
            budget,
            state_len: AtomicUsize::new(charged),
            holds_slot: AtomicBool::new(slot),
        })
    }

    fn lock(&self) -> MutexGuard<'_, RoomState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state_len(&self) -> usize {
        self.state_len.load(Ordering::Acquire)
    }

    /// 닫힌 방의 예산을 돌려준다(여러 번 불러도 1번만).
    fn release_budget(&self) {
        let n = self.state_len.swap(0, Ordering::AcqRel);
        self.budget.sub(n);
        if self.holds_slot.swap(false, Ordering::AcqRel) {
            self.budget.release_room();
        }
    }

    pub fn location(&self) -> Location {
        self.lock().location.clone()
    }

    pub fn set_location(&self, location: Location) {
        self.lock().location = location;
    }

    /// 들어가기(blocking: 차이 update를 encode한다). 이미 닫힌 방이면 None(호출자가 방을 다시 연다).
    pub fn join(&self, conn: ConnId, member: Member, client_sv: &[u8]) -> Option<JoinedInfo> {
        let mut s = self.lock();
        if s.closed || member.out.is_closed() {
            return None;
        }
        // Why: 깨진 sv는 decode에서 panic할 수 있다. 읽지 못하면 빈 sv(전체 상태)로 답한다.
        let sv = std::panic::catch_unwind(|| StateVector::decode_v1(client_sv))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        s.members.insert(conn, member);
        s.empty_since = None;
        let (diff, server_sv) = {
            let txn = s.doc.transact();
            (
                txn.encode_state_as_update_v1(&sv),
                txn.state_vector().encode_v1(),
            )
        };
        let info = JoinedInfo {
            generation: s.generation.clone(),
            location: s.location.clone(),
            diff,
            sv: server_sv,
            saved_sv: s.saved_sv.clone(),
        };
        self.send_presence(&s);
        Some(info)
    }

    pub fn member_count(&self) -> usize {
        self.lock().members.len()
    }

    pub fn leave(&self, conn: ConnId) {
        let mut s = self.lock();
        if s.members.remove(&conn).is_none() {
            return;
        }
        if s.members.is_empty() {
            s.empty_since = Some(Instant::now());
        }
        self.send_presence(&s);
        drop(s);
        self.wake.notify_one();
    }

    fn send_presence(&self, s: &RoomState) {
        let visible: Vec<&Member> = s.members.values().filter(|m| !m.background).collect();
        for me in &visible {
            let mut seen = HashSet::new();
            let mut users: Vec<(String, String)> = visible
                .iter()
                .filter(|o| o.user_id != me.user_id && seen.insert(o.user_id))
                .map(|o| (o.name.clone(), o.presence_id.clone()))
                .collect();
            users.sort();
            let list: Vec<_> = users
                .into_iter()
                .map(|(name, id)| json!({ "id": id, "name": name }))
                .collect();
            let frame =
                Frame::new(FrameKind::Presence, &self.doc_id).with_json(&json!({ "users": list }));
            me.send(Cmd::Frame(frame_bytes(&frame)));
        }
    }

    /// 다른 사람 update 적용. 적용 전에 문서·hub 전체 크기 상한을 본다. 바뀐 것이 있으면 다른 참여자에게 보낸다.
    pub fn apply(&self, conn: ConnId, user_id: i64, update: &[u8], max_state: usize) -> Applied {
        let mut s = self.lock();
        if s.deleted || s.closed {
            return Applied::Gone;
        }
        let len = update.len();
        if self.state_len().saturating_add(len) > max_state || !self.budget.try_add(len) {
            return Applied::TooLarge;
        }
        // Why: 깨진 update는 decode에서도 panic할 수 있다. decode는 문서를 건드리지 않으므로 읽을 수 없는 update로 본다.
        let decoded = match std::panic::catch_unwind(|| Update::decode_v1(update)) {
            Ok(Ok(u)) => u,
            _ => {
                self.budget.sub(len);
                return Applied::Invalid;
            }
        };
        let doc = &s.doc;
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let mut txn = doc.transact_mut();
            txn.apply_update(decoded)
                .map(|()| !txn.insert_set().is_empty() || !txn.delete_set().is_empty())
        }));
        let changed = match result {
            Err(_) => {
                self.budget.sub(len);
                s.closed = true;
                self.release_budget();
                return Applied::Broken;
            }
            Ok(Err(_)) => {
                self.budget.sub(len);
                return Applied::Invalid;
            }
            Ok(Ok(changed)) => changed,
        };
        self.state_len.fetch_add(len, Ordering::AcqRel);
        if !changed {
            return Applied::Ok;
        }
        let now = Instant::now();
        s.edit_seq += 1;
        let seq = s.edit_seq;
        s.editors.insert(user_id, seq);
        s.last_editor_id = Some(user_id);
        s.last_edit_at = Some(now_epoch());
        s.last_update = now;
        s.unsaved_since.get_or_insert(now);
        let frame = Frame::new(FrameKind::Update, &self.doc_id).with_bin(update.to_vec());
        let bytes = frame_bytes(&frame);
        for (id, m) in &s.members {
            if *id != conn {
                m.send(Cmd::Frame(bytes.clone()));
            }
        }
        drop(s);
        self.wake.notify_one();
        Applied::Ok
    }

    // Why: hash 확인부터 적용까지 방 잠금 1번 안에서 해야, 확인한 내용과 덮는 내용 사이에 사람 편집이 끼지 않는다.
    pub fn replace_doc(&self, r: &Replacement) -> Replaced {
        let mut s = self.lock();
        if s.deleted || s.closed {
            return Replaced::Gone;
        }
        let current = if s.edit_seq > s.recorded_seq {
            match render_ydoc(r.head, &s.doc, r.doc_max, &self.doc_id) {
                Ok(bytes) => bytes,
                Err(skip) => return skip.into(),
            }
        } else {
            r.head.to_vec()
        };
        let current_hash = sha256_hex(&current);
        if current_hash != r.base_hash {
            return Replaced::Conflict;
        }
        let Ok(parsed) = frontmatter::parse(r.head) else {
            return Replaced::Unsupported;
        };
        let fallback = EditableMeta::from(&parsed.meta);
        let next = match frontmatter::render_doc(r.head, r.meta, &markdown::serialize(r.body)) {
            Ok(bytes) => bytes,
            Err(_) => return Replaced::Unsupported,
        };
        let meta_len = meta_bytes(r.meta);
        let grown = self.state_len() + r.body_len + meta_len;
        if next.len() as u64 > r.doc_max || grown > r.max_state {
            return Replaced::TooLarge;
        }
        let before = s.doc.transact().state_vector();
        let doc = &s.doc;
        let changed = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let body = ydoc::replace_body(doc, r.body);
            let meta = write_changed_meta(doc, r.meta, &fallback);
            body || meta
        }));
        match changed {
            Err(_) => {
                s.closed = true;
                self.release_budget();
                return Replaced::Broken;
            }
            Ok(false) => {
                return Replaced::Done {
                    written: false,
                    hash: current_hash,
                };
            }
            Ok(true) => {}
        }
        let diff = s.doc.transact().encode_state_as_update_v1(&before);
        self.state_len.fetch_add(diff.len(), Ordering::AcqRel);
        self.budget.force_add(diff.len());
        let now = Instant::now();
        s.edit_seq += 1;
        let seq = s.edit_seq;
        s.editors.insert(r.user_id, seq);
        s.last_editor_id = Some(r.user_id);
        s.last_edit_at = Some(now_epoch());
        s.last_update = now;
        s.unsaved_since.get_or_insert(now);
        let hash = render_ydoc(r.head, &s.doc, r.doc_max, &self.doc_id)
            .map_or_else(|_| sha256_hex(&next), |b| sha256_hex(&b));
        let frame = Frame::new(FrameKind::Update, &self.doc_id).with_bin(diff);
        let bytes = frame_bytes(&frame);
        for m in s.members.values() {
            m.send(Cmd::Frame(bytes.clone()));
        }
        drop(s);
        self.wake.notify_one();
        Replaced::Done {
            written: true,
            hash,
        }
    }

    /// 기록용 사본(blocking: 상태 전체를 encode한다). 지워졌거나 닫힌 방이면 None.
    pub fn snapshot(&self) -> Option<Snapshot> {
        let s = self.lock();
        if s.deleted || s.closed {
            return None;
        }
        let recorded = s.recorded_seq;
        Some(Snapshot {
            state: ydoc::encode_state(&s.doc),
            edit_seq: s.edit_seq,
            recorded_seq: recorded,
            editors: s
                .editors
                .iter()
                .filter(|(_, seq)| **seq > recorded)
                .map(|(u, q)| (*u, *q))
                .collect(),
            last_editor_id: s.last_editor_id,
            last_edit_at: s.last_edit_at,
        })
    }

    /// 삭제·저장 불가·panic으로 닫혔는지(유휴로 내린 방은 아님).
    pub fn is_deleted(&self) -> bool {
        self.lock().deleted
    }

    pub fn dirty_info(&self) -> DirtyInfo {
        let s = self.lock();
        DirtyInfo {
            edit_seq: s.edit_seq,
            recorded_seq: s.recorded_seq,
            last_edit_at: s.last_edit_at,
        }
    }

    /// 기록이 끝났다: `recorded_seq = max(기존, snap)`, `last_seq ≤ snap`인 편집자 제거.
    pub fn mark_recorded(&self, snap_seq: i64) {
        let mut s = self.lock();
        s.recorded_seq = s.recorded_seq.max(snap_seq);
        let recorded = s.recorded_seq;
        s.editors.retain(|_, seq| *seq > recorded);
    }

    /// 방을 닫는다(삭제·panic·저장 불가): 저장을 멈추고 예산을 돌려주고 참여자를 돌려준다.
    /// 호출자가 `gone` 또는 닫기 코드를 보낸다.
    pub fn close(&self) -> Vec<Member> {
        let mut s = self.lock();
        s.deleted = true;
        s.closed = true;
        let members = s.members.drain().map(|(_, m)| m).collect();
        drop(s);
        self.release_budget();
        self.wake.notify_one();
        members
    }

    pub(crate) fn next_action(&self, idle: Duration) -> Next {
        let s = self.lock();
        if s.deleted || s.closed {
            return Next::Exit;
        }
        let now = Instant::now();
        if let Some(first) = s.unsaved_since {
            // Why: 마지막 연결이 나가면 더 올 입력이 없으므로 디바운스를 기다리지 않고 바로 저장한다.
            let due = if s.members.is_empty() {
                now
            } else {
                (s.last_update + SAVE_DEBOUNCE).min(first + SAVE_MAX_WAIT)
            };
            let due = s.retry_at.map_or(due, |r| due.max(r));
            return if now >= due {
                Next::Save
            } else {
                Next::Wait(Some(due))
            };
        }
        match s.empty_since {
            Some(since) if s.members.is_empty() => {
                let due = since + idle;
                if now >= due {
                    Next::Unload
                } else {
                    Next::Wait(Some(due))
                }
            }
            _ => Next::Wait(None),
        }
    }

    /// 저장할 사본(blocking: 상태 전체를 encode한다). 예산의 상태 크기도 실제 encode 길이로 바꾼다.
    pub(crate) fn take_save(&self) -> Option<SaveSnap> {
        let mut s = self.lock();
        if s.deleted || s.closed || s.unsaved_since.is_none() {
            return None;
        }
        let state = ydoc::encode_state(&s.doc);
        let sv = s.doc.transact().state_vector().encode_v1();
        s.unsaved_since = None;
        let old = self.state_len.swap(state.len(), Ordering::AcqRel);
        if state.len() >= old {
            self.budget.force_add(state.len() - old);
        } else {
            self.budget.sub(old - state.len());
        }
        Some(SaveSnap {
            generation: s.generation.clone(),
            sv,
            state,
            edit_seq: s.edit_seq,
            recorded_seq: s.recorded_seq,
            editors: editors_json(&s.editors, s.recorded_seq),
            last_editor_id: s.last_editor_id,
            last_edit_at: s.last_edit_at,
        })
    }

    pub(crate) fn saved(&self, sv: Vec<u8>) {
        let mut s = self.lock();
        if s.deleted {
            return;
        }
        s.saved_sv = sv.clone();
        s.retry_at = None;
        let frame = Frame::new(FrameKind::Saved, &self.doc_id).with_sv(sv);
        let bytes = frame_bytes(&frame);
        for m in s.members.values() {
            m.send(Cmd::Frame(bytes.clone()));
        }
    }

    pub(crate) fn save_failed(&self) {
        let mut s = self.lock();
        let now = Instant::now();
        s.unsaved_since.get_or_insert(now);
        s.retry_at = Some(now + SAVE_DEBOUNCE);
    }

    /// 연결이 없고 오래 쉰 방을 닫는다(저장할 것이 남았으면 닫지 않음). 짧게 끝난다(encode 없음).
    pub(crate) fn try_close_idle(&self, idle: Duration) -> Option<Unloaded> {
        let mut s = self.lock();
        let idle_done = s
            .empty_since
            .is_some_and(|since| Instant::now() >= since + idle);
        if s.closed || !s.members.is_empty() || s.unsaved_since.is_some() || !idle_done {
            return None;
        }
        s.closed = true;
        self.release_budget();
        Some(Unloaded {
            clean: s.edit_seq <= s.recorded_seq,
            generation: s.generation.clone(),
        })
    }

    /// 상태 전체 encode 길이(blocking).
    pub(crate) fn encoded_len(&self) -> usize {
        ydoc::encode_state(&self.lock().doc).len()
    }
}

fn meta_bytes(meta: &EditableMeta) -> usize {
    let list = |items: &[String]| items.iter().map(String::len).sum::<usize>();
    meta.version.len() + list(&meta.features) + list(&meta.related) + list(&meta.qa)
}

// Why: 바뀐 항목만 쓴다. 같은 값을 다시 쓰면 다른 사람이 동시에 바꾼 그 항목을 덮는다.
fn write_changed_meta(doc: &Doc, meta: &EditableMeta, fallback: &EditableMeta) -> bool {
    let now = ydoc::read_meta(doc, fallback);
    let differs = |key: &str, same: bool| !same || now.invalid.contains(&key);
    let text = |s: &str| Any::String(Arc::from(s));
    let list = |items: &[String]| {
        Any::Array(
            items
                .iter()
                .map(|s| Any::String(Arc::from(s.as_str())))
                .collect::<Vec<_>>()
                .into(),
        )
    };
    let writes = [
        (
            ydoc::META_STATUS,
            now.meta.status == meta.status,
            text(meta.status.as_str()),
        ),
        (
            ydoc::META_VERSION,
            now.meta.version == meta.version,
            text(&meta.version),
        ),
        (
            ydoc::META_FEATURES,
            now.meta.features == meta.features,
            list(&meta.features),
        ),
        (
            ydoc::META_RELATED,
            now.meta.related == meta.related,
            list(&meta.related),
        ),
        (ydoc::META_QA, now.meta.qa == meta.qa, list(&meta.qa)),
    ];
    let map = doc.get_or_insert_map(ydoc::META);
    let mut txn = doc.transact_mut();
    let mut changed = false;
    for (key, same, value) in writes {
        if differs(key, same) {
            map.insert(&mut txn, key, value);
            changed = true;
        }
    }
    changed
}

impl Drop for Room {
    fn drop(&mut self) {
        self.release_budget();
    }
}

/// 저장 1번의 DB 쓰기. `WHERE gen`이라 지워진 행을 되살리지 않고, `edit_seq <= 새 값`이라 더 새 상태를 덮지 않으며,
/// `recorded_seq`는 줄이지 않는다. 반환: 행을 바꿨는지.
pub(crate) async fn write_snapshot(
    pool: &PgPool,
    room: &Room,
    snap: &SaveSnap,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE doc_states SET state = $3, edit_seq = $4, \
           recorded_seq = GREATEST(recorded_seq, $5), \
           editors = COALESCE((SELECT jsonb_agg(e) FROM jsonb_array_elements($6::jsonb) e \
                               WHERE (e->>1)::bigint > GREATEST(doc_states.recorded_seq, $5)), '[]'::jsonb), \
           last_editor_id = $7, last_edit_at = to_timestamp($8), updated_at = now() \
         WHERE project_id = $1 AND doc_id = $2 AND gen = $9::uuid AND edit_seq <= $4",
    )
    .bind(&room.project_id)
    .bind(&room.doc_id)
    .bind(&snap.state)
    .bind(snap.edit_seq)
    .bind(snap.recorded_seq)
    .bind(&snap.editors)
    .bind(snap.last_editor_id)
    .bind(snap.last_edit_at)
    .bind(&snap.generation)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec_core::collab;
    use yrs::{XmlElementPrelim, XmlFragment, XmlTextPrelim};

    fn outbox(
        max_bytes: usize,
        capacity: usize,
    ) -> (Outbox, mpsc::Receiver<Cmd>, CancellationToken) {
        let (tx, rx) = mpsc::channel(capacity);
        let kill = CancellationToken::new();
        (Outbox::new(tx, max_bytes, kill.clone()), rx, kill)
    }

    fn frame_of(len: usize) -> Cmd {
        Cmd::Frame(Bytes::from(vec![0u8; len]))
    }

    #[test]
    fn hmac_matches_rfc4231_case2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn presence_id_depends_on_server_secret() {
        let a = opaque_user_id(&[1u8; 32], "proj", 7);
        let b = opaque_user_id(&[2u8; 32], "proj", 7);
        assert_ne!(a, b, "비밀값이 다르면 다른 id");
        assert_eq!(
            a,
            opaque_user_id(&[1u8; 32], "proj", 7),
            "같은 비밀값이면 같은 id"
        );
        assert_ne!(a, opaque_user_id(&[1u8; 32], "proj", 8));
        let plain = Sha256::digest(b"proj:7");
        let plain_hex: String = plain.iter().take(8).map(|b| format!("{b:02x}")).collect();
        assert_ne!(a, format!("u_{plain_hex}"), "비밀값 없는 해시가 아님");
        assert!(a.starts_with("u_") && a.len() == 18, "{a}");
    }

    #[test]
    fn outbox_kills_connection_when_queued_bytes_exceed_limit() {
        let (out, mut rx, kill) = outbox(1000, 64);
        out.send(frame_of(600));
        assert!(!kill.is_cancelled());
        assert_eq!(out.queued_bytes(), 600);
        out.send(frame_of(600));
        assert!(kill.is_cancelled(), "바이트 상한을 넘으면 연결을 끊음");
        assert_eq!(out.queued_bytes(), 600, "넘친 명령은 넣지 않음");

        let cmd = rx.try_recv().expect("첫 명령");
        out.taken(&cmd);
        assert_eq!(out.queued_bytes(), 0, "꺼내면 바이트를 돌려줌");
        assert!(rx.try_recv().is_err(), "두 번째 명령은 없음");
    }

    #[test]
    fn outbox_kills_connection_when_count_is_full() {
        let (out, _rx, kill) = outbox(usize::MAX, 2);
        out.send(Cmd::Recheck);
        out.send(Cmd::Recheck);
        assert!(!kill.is_cancelled());
        out.send(Cmd::Recheck);
        assert!(kill.is_cancelled());
    }

    #[test]
    fn reservation_is_returned_on_drop_and_room_limit_is_atomic() {
        let budget = Arc::new(Budget::new(1, 100));
        let mut r = Reservation::room(&budget).expect("1칸");
        assert!(Reservation::room(&budget).is_none(), "방 수 상한");
        assert!(r.bytes(80));
        assert!(!r.bytes(30), "바이트 상한");
        assert_eq!((budget.rooms(), budget.used_bytes()), (1, 80));
        drop(r);
        assert_eq!((budget.rooms(), budget.used_bytes()), (0, 0));
    }

    fn test_room(budget: &Arc<Budget>) -> Room {
        let state = collab::initial_state("본문\n", None, None).expect("초기 상태");
        let mut r = Reservation::room(budget).expect("방 칸");
        assert!(r.bytes(state.len()));
        let loaded = Loaded {
            generation: "g".into(),
            state,
            edit_seq: 0,
            recorded_seq: 0,
            editors: Vec::new(),
            last_editor_id: None,
            last_edit_at: None,
        };
        let loc = Location {
            path: "docs/a.md".into(),
            rel: "a.md".into(),
            title: "a".into(),
        };
        Room::new("p", "A-1", loaded, loc, r).expect("방")
    }

    #[test]
    fn closed_room_has_no_snapshot() {
        let budget = Arc::new(Budget::new(10, 4096));
        let room = test_room(&budget);
        assert!(room.snapshot().is_some());
        room.lock().closed = true;
        assert!(room.snapshot().is_none(), "닫힌 방의 사본은 쓰지 않음");
    }

    fn paragraph_update(doc: &Doc, text: &str) -> Vec<u8> {
        let before = doc.transact().state_vector();
        let body = doc.get_or_insert_xml_fragment(ydoc::BODY);
        {
            let mut txn = doc.transact_mut();
            let at = body.len(&txn);
            let p = body.insert(&mut txn, at, XmlElementPrelim::empty("paragraph"));
            p.push_back(&mut txn, XmlTextPrelim::new(text));
        }
        doc.transact().encode_state_as_update_v1(&before)
    }

    #[test]
    fn apply_checks_hub_budget_before_applying() {
        let budget = Arc::new(Budget::new(10, 4096));
        let room = test_room(&budget);
        let base = budget.used_bytes();
        let client = ydoc::new_doc(None);
        ydoc::apply_update(&client, &ydoc::encode_state(&room.lock().doc)).unwrap();
        let big = paragraph_update(&client, &"x".repeat(5000));

        assert!(matches!(
            room.apply(1, 1, &big, usize::MAX),
            Applied::TooLarge
        ));
        assert_eq!(
            budget.used_bytes(),
            base,
            "적용하지 않은 update는 예산에 없음"
        );
        assert_eq!(room.dirty_info().edit_seq, 0, "적용하지 않음");

        let client = ydoc::new_doc(None);
        ydoc::apply_update(&client, &ydoc::encode_state(&room.lock().doc)).unwrap();
        let small = paragraph_update(&client, "짧은 문단");
        assert!(matches!(room.apply(1, 1, &small, usize::MAX), Applied::Ok));
        assert_eq!(budget.used_bytes(), base + small.len());

        let members = room.close();
        assert!(members.is_empty());
        assert_eq!(
            (budget.rooms(), budget.used_bytes()),
            (0, 0),
            "닫으면 예산을 돌려줌"
        );
        drop(room);
        assert_eq!(
            (budget.rooms(), budget.used_bytes()),
            (0, 0),
            "두 번 돌려주지 않음"
        );
    }

    #[test]
    fn garbage_updates_never_panic_out_of_apply() {
        let budget = Arc::new(Budget::new(10, usize::MAX));
        let room = test_room(&budget);
        let client = ydoc::new_doc(None);
        ydoc::apply_update(&client, &ydoc::encode_state(&room.lock().doc)).unwrap();
        let good = paragraph_update(&client, "문단");
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut inputs: Vec<Vec<u8>> = (1..good.len()).map(|n| good[..n].to_vec()).collect();
        for _ in 0..120 {
            let len = (next() % 64) as usize + 1;
            inputs.push((0..len).map(|_| next() as u8).collect());
        }
        for (i, input) in inputs.iter().enumerate() {
            let applied =
                std::panic::catch_unwind(AssertUnwindSafe(|| room.apply(1, 1, input, usize::MAX)));
            assert!(applied.is_ok(), "입력 {i}: apply 밖으로 panic이 나옴");
        }
    }

    // Why: yrs는 53비트를 넘는 client id에서 debug_assert로 panic한다(debug 빌드). 그 panic을 재현할 수 있다.
    #[cfg(debug_assertions)]
    #[test]
    fn decode_panic_is_invalid_and_room_keeps_working() {
        let budget = Arc::new(Budget::new(10, usize::MAX));
        let room = test_room(&budget);
        let mut bad = vec![1u8, 1u8];
        let mut client: u64 = 1 << 60;
        while client >= 0x80 {
            bad.push((client as u8) | 0x80);
            client >>= 7;
        }
        bad.push(client as u8);
        bad.extend([0u8, 0u8]);
        assert!(
            std::panic::catch_unwind(|| Update::decode_v1(&bad)).is_err(),
            "전제: decode가 panic함"
        );

        assert!(matches!(
            room.apply(1, 1, &bad, usize::MAX),
            Applied::Invalid
        ));

        let client = ydoc::new_doc(None);
        ydoc::apply_update(&client, &ydoc::encode_state(&room.lock().doc)).unwrap();
        let ok = paragraph_update(&client, "그 뒤 변경");
        assert!(
            matches!(room.apply(1, 1, &ok, usize::MAX), Applied::Ok),
            "decode panic은 방을 깨지 않음"
        );
    }

    #[test]
    fn take_save_reprices_budget_to_encoded_length() {
        let budget = Arc::new(Budget::new(10, usize::MAX));
        let room = test_room(&budget);
        let client = ydoc::new_doc(None);
        ydoc::apply_update(&client, &ydoc::encode_state(&room.lock().doc)).unwrap();
        for i in 0..5 {
            let u = paragraph_update(&client, &format!("문단 {i}"));
            assert!(matches!(room.apply(1, 1, &u, usize::MAX), Applied::Ok));
        }
        let snap = room.take_save().expect("저장할 것");
        assert_eq!(room.state_len(), snap.state.len());
        assert_eq!(budget.used_bytes(), snap.state.len());
        assert!(room.take_save().is_none(), "저장할 것이 없으면 None");
    }
}
