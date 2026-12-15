//! 문서 방: yrs 문서 1개, 참여 연결, presence, 디바운스 저장(`saved`), 기록 상태(`edit_seq`·`recorded_seq`).
//! 방 잠금은 짧게만 잡고(await 없음) 연결에는 `try_send`로만 보낸다.

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use serde_json::json;
use sha2::{Digest, Sha256};
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::collab::ydoc;
use sqlx::PgPool;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Doc, ReadTxn, StateVector, Transact, Update};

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

pub fn frame_bytes(frame: &Frame) -> Bytes {
    // Why: docId는 decode·색인에서 이미 형식을 확인했으므로 encode가 실패하지 않는다.
    Bytes::from(frame.encode().unwrap_or_default())
}

pub fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// presence의 사용자 id(이메일·DB id를 드러내지 않는 값).
pub fn opaque_user_id(project_id: &str, user_id: i64) -> String {
    let digest = Sha256::digest(format!("{project_id}:{user_id}").as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("u_{hex}")
}

#[derive(Clone)]
pub struct Member {
    pub user_id: i64,
    pub name: String,
    pub background: bool,
    pub tx: mpsc::Sender<Cmd>,
    pub kill: CancellationToken,
}

impl Member {
    pub fn send(&self, cmd: Cmd) {
        // Why: 받는 쪽이 밀리면 기다리지 않고 그 연결을 끊는다(다시 연결하면 sv 차이로 따라잡는다).
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(cmd) {
            self.kill.cancel();
        }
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
    generation: String,
    state: Vec<u8>,
    sv: Vec<u8>,
    edit_seq: i64,
    recorded_seq: i64,
    editors: String,
    last_editor_id: Option<i64>,
    last_edit_at: Option<f64>,
}

pub(crate) enum Next {
    Wait(Option<Instant>),
    Save,
    Unload,
    Exit,
}

pub(crate) struct Unloaded {
    pub clean: bool,
    pub state_len: usize,
    pub generation: String,
}

pub struct Room {
    pub project_id: String,
    pub doc_id: String,
    inner: Mutex<RoomState>,
    pub(crate) wake: Notify,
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
    /// 상태 크기(마지막 전체 encode + 그 뒤 받은 update 길이의 합, 위쪽 추정).
    state_len: usize,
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
    pub fn new(
        project_id: &str,
        doc_id: &str,
        loaded: Loaded,
        location: Location,
    ) -> Result<Room, String> {
        let doc = ydoc::doc_from_update(&loaded.state).map_err(|e| e.to_string())?;
        let saved_sv = doc.transact().state_vector().encode_v1();
        let now = Instant::now();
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
                state_len: loaded.state.len(),
                members: HashMap::new(),
                empty_since: Some(now),
                deleted: false,
                closed: false,
            }),
            wake: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, RoomState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state_len(&self) -> usize {
        self.lock().state_len
    }

    pub fn location(&self) -> Location {
        self.lock().location.clone()
    }

    pub fn set_location(&self, location: Location) {
        self.lock().location = location;
    }

    /// 들어가기. 이미 닫힌 방이면 None(호출자가 방을 다시 연다).
    pub fn join(&self, conn: ConnId, member: Member, client_sv: &[u8]) -> Option<JoinedInfo> {
        let mut s = self.lock();
        if s.closed {
            return None;
        }
        s.members.insert(conn, member);
        s.empty_since = None;
        let sv = StateVector::decode_v1(client_sv).unwrap_or_default();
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
                .map(|o| (o.name.clone(), opaque_user_id(&self.project_id, o.user_id)))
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

    /// 다른 사람 update 적용. 적용 전에 크기 상한을 본다. 바뀐 것이 있으면 다른 참여자에게 보낸다.
    pub fn apply(&self, conn: ConnId, user_id: i64, update: &[u8], max_state: usize) -> Applied {
        let mut s = self.lock();
        if s.deleted || s.closed {
            return Applied::Gone;
        }
        if s.state_len.saturating_add(update.len()) > max_state {
            return Applied::TooLarge;
        }
        let Ok(decoded) = Update::decode_v1(update) else {
            return Applied::Invalid;
        };
        let doc = &s.doc;
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let mut txn = doc.transact_mut();
            txn.apply_update(decoded)
                .map(|()| !txn.insert_set().is_empty() || !txn.delete_set().is_empty())
        }));
        let changed = match result {
            Err(_) => {
                s.closed = true;
                return Applied::Broken;
            }
            Ok(Err(_)) => return Applied::Invalid,
            Ok(Ok(changed)) => changed,
        };
        s.state_len += update.len();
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

    /// 기록용 사본(방 잠금 아래). 지워진 방이면 None.
    pub fn snapshot(&self) -> Option<Snapshot> {
        let s = self.lock();
        if s.deleted {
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

    /// 트리 조작으로 지워졌다: 저장을 멈추고 참여자를 돌려준다(호출자가 `gone`을 보낸다).
    pub fn mark_deleted(&self) -> Vec<Member> {
        let mut s = self.lock();
        s.deleted = true;
        s.closed = true;
        let members = s.members.drain().map(|(_, m)| m).collect();
        drop(s);
        self.wake.notify_one();
        members
    }

    /// 방 작업이 panic했다: 닫고 참여자를 돌려준다(다시 연결하면 DB에서 다시 읽는다).
    pub fn close_broken(&self) -> Vec<Member> {
        let mut s = self.lock();
        s.closed = true;
        s.deleted = true;
        let members = s.members.drain().map(|(_, m)| m).collect();
        drop(s);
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

    pub(crate) fn take_save(&self) -> Option<SaveSnap> {
        let mut s = self.lock();
        if s.deleted || s.unsaved_since.is_none() {
            return None;
        }
        s.unsaved_since = None;
        let state = ydoc::encode_state(&s.doc);
        s.state_len = state.len();
        Some(SaveSnap {
            generation: s.generation.clone(),
            sv: s.doc.transact().state_vector().encode_v1(),
            state,
            edit_seq: s.edit_seq,
            recorded_seq: s.recorded_seq,
            editors: editors_json(&s.editors, s.recorded_seq),
            last_editor_id: s.last_editor_id,
            last_edit_at: s.last_edit_at,
        })
    }

    fn saved(&self, sv: Vec<u8>) {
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

    fn save_failed(&self) {
        let mut s = self.lock();
        let now = Instant::now();
        s.unsaved_since.get_or_insert(now);
        s.retry_at = Some(now + SAVE_DEBOUNCE);
    }

    /// 연결이 없고 오래 쉰 방을 닫는다(저장할 것이 남았으면 닫지 않음).
    pub(crate) fn try_close_idle(&self, idle: Duration) -> Option<Unloaded> {
        let mut s = self.lock();
        let idle_done = s
            .empty_since
            .is_some_and(|since| Instant::now() >= since + idle);
        if s.closed || !s.members.is_empty() || s.unsaved_since.is_some() || !idle_done {
            return None;
        }
        s.closed = true;
        Some(Unloaded {
            clean: s.edit_seq <= s.recorded_seq,
            state_len: ydoc::encode_state(&s.doc).len(),
            generation: s.generation.clone(),
        })
    }
}

/// 디바운스 저장 1번. `WHERE gen`이라 지워진 행을 되살리지 않고, `recorded_seq`는 줄이지 않는다.
pub(crate) async fn save(pool: &PgPool, room: &Room) {
    let Some(snap) = room.take_save() else {
        return;
    };
    let result = sqlx::query(
        "UPDATE doc_states SET state = $3, edit_seq = $4, \
           recorded_seq = GREATEST(recorded_seq, $5), \
           editors = COALESCE((SELECT jsonb_agg(e) FROM jsonb_array_elements($6::jsonb) e \
                               WHERE (e->>1)::bigint > GREATEST(doc_states.recorded_seq, $5)), '[]'::jsonb), \
           last_editor_id = $7, last_edit_at = to_timestamp($8), updated_at = now() \
         WHERE project_id = $1 AND doc_id = $2 AND gen = $9::uuid",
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
    .await;
    match result {
        Ok(done) if done.rows_affected() == 1 => room.saved(snap.sv),
        Ok(_) => eprintln!(
            "문서 상태 행이 없어 저장하지 않았습니다: {}/{}",
            room.project_id, room.doc_id
        ),
        Err(e) => {
            eprintln!("문서 상태 저장 실패: {e}");
            room.save_failed();
        }
    }
}
