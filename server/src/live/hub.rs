//! 연결·문서 방 레지스트리. 방 열기(출처 1개: `INSERT … ON CONFLICT DO NOTHING` → 다시 읽기),
//! 재판정 알림, 트리 변경 반영, 종료(`CancellationToken` → 1012 → flush).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use git2::Oid;
use serde_json::json;
use spec_core::collab;
use spec_core::collab::codes::CLOSE_UNAUTHENTICATED;
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::docs::{EditableMeta, frontmatter};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::room::{Cmd, ConnId, Loaded, Location, Member, Next, Room, Unloaded, frame_bytes, save};
use crate::config::{Config, LiveLimits};
use crate::manifest::{DocEntry, DocLookup, HeadIndex};
use crate::projects::repo_dir;
use crate::store;

/// 사용자 1명의 동시 연결 상한.
pub const MAX_CONNS_PER_USER: usize = 10;

type RoomKey = (String, String);

struct ConnEntry {
    project_id: String,
    user_id: i64,
    token_hash: [u8; 32],
    tx: mpsc::Sender<Cmd>,
    kill: CancellationToken,
}

impl ConnEntry {
    fn send(&self, cmd: Cmd) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(cmd) {
            self.kill.cancel();
        }
    }
}

#[derive(Debug)]
pub enum OpenError {
    /// 메모리 상한(방 수·바이트)에 걸림.
    Busy,
    /// HEAD 본문을 편집기 문서로 바꿀 수 없음.
    Unsupported,
    Failed,
}

pub struct Hub {
    pool: PgPool,
    config: Arc<Config>,
    limits: LiveLimits,
    rooms: Mutex<HashMap<RoomKey, Arc<Room>>>,
    opening: Mutex<HashMap<RoomKey, Arc<tokio::sync::Mutex<()>>>>,
    conns: Mutex<HashMap<ConnId, ConnEntry>>,
    next_conn: AtomicU64,
    cancel: CancellationToken,
    tracker: TaskTracker,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Row = (String, Vec<u8>, i64, i64, String, Option<i64>, Option<f64>);

impl Hub {
    pub fn new(pool: PgPool, config: Arc<Config>, limits: LiveLimits) -> Self {
        Self {
            pool,
            config,
            limits,
            rooms: Mutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            cancel: CancellationToken::new(),
            tracker: TaskTracker::new(),
        }
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// 종료 신호: 모든 연결을 1012로 닫고 방 작업이 마지막 저장을 하게 한다.
    pub fn shutdown(&self) {
        self.cancel.cancel();
    }

    /// 모든 방 작업이 마지막 저장을 끝낼 때까지 기다린다(호출자가 시간 상한을 둔다).
    pub async fn flush_all(&self) {
        self.cancel.cancel();
        self.tracker.close();
        self.tracker.wait().await;
    }

    // ===== 연결 =====

    pub fn user_conn_count(&self, user_id: i64) -> usize {
        lock(&self.conns)
            .values()
            .filter(|c| c.user_id == user_id)
            .count()
    }

    pub fn register(
        &self,
        project_id: &str,
        user_id: i64,
        token_hash: [u8; 32],
        tx: mpsc::Sender<Cmd>,
        kill: CancellationToken,
    ) -> ConnId {
        let id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        lock(&self.conns).insert(
            id,
            ConnEntry {
                project_id: project_id.to_string(),
                user_id,
                token_hash,
                tx,
                kill,
            },
        );
        id
    }

    pub fn unregister(&self, id: ConnId) {
        lock(&self.conns).remove(&id);
    }

    fn each_conn(&self, pick: impl Fn(&ConnEntry) -> bool, cmd: impl Fn() -> Cmd) {
        for c in lock(&self.conns).values().filter(|c| pick(c)) {
            c.send(cmd());
        }
    }

    /// 멤버·트리 변경 뒤: 이 프로젝트의 모든 연결이 멤버십·문서 권한을 다시 본다.
    pub fn recheck_project(&self, project_id: &str) {
        self.each_conn(|c| c.project_id == project_id, || Cmd::Recheck);
    }

    /// 로그아웃: 그 세션의 연결을 바로 닫는다.
    pub fn close_session(&self, token_hash: &[u8; 32]) {
        self.each_conn(
            |c| &c.token_hash == token_hash,
            || Cmd::Close(CLOSE_UNAUTHENTICATED),
        );
    }

    /// commit이 생겼다: 이 프로젝트의 모든 연결에 `tree{head}`.
    pub fn notify_tree(&self, project_id: &str, head: Oid) {
        let frame = Frame::new(FrameKind::Tree, "").with_json(&json!({ "head": head.to_string() }));
        let bytes = frame_bytes(&frame);
        self.each_conn(|c| c.project_id == project_id, || Cmd::Frame(bytes.clone()));
    }

    // ===== 방 =====

    pub fn loaded_room(&self, project_id: &str, doc_id: &str) -> Option<Arc<Room>> {
        lock(&self.rooms)
            .get(&(project_id.to_string(), doc_id.to_string()))
            .cloned()
    }

    pub fn all_rooms(&self) -> Vec<Arc<Room>> {
        lock(&self.rooms).values().cloned().collect()
    }

    pub fn project_rooms(&self, project_id: &str) -> Vec<Arc<Room>> {
        lock(&self.rooms)
            .iter()
            .filter(|((p, _), _)| p == project_id)
            .map(|(_, r)| r.clone())
            .collect()
    }

    fn remove_room(&self, room: &Arc<Room>) {
        let key = (room.project_id.clone(), room.doc_id.clone());
        let mut rooms = lock(&self.rooms);
        if rooms.get(&key).is_some_and(|r| Arc::ptr_eq(r, room)) {
            rooms.remove(&key);
        }
    }

    /// 방 작업이 panic했다: 방을 내리고 참여 연결을 1012로 닫는다(다시 붙으면 DB에서 다시 읽음).
    pub fn room_broken(&self, room: &Arc<Room>) {
        eprintln!(
            "문서 방 작업 실패, 방을 내립니다: {}/{}",
            room.project_id, room.doc_id
        );
        self.remove_room(room);
        for m in room.close_broken() {
            m.send(Cmd::Close(spec_core::collab::codes::CLOSE_RESTART));
        }
    }

    /// 트리 조작·기록 뒤: 방의 경로를 새 HEAD로 바꾸고, 없어진 문서의 방은 `deleted`로 닫는다.
    pub fn after_tree_change(&self, project_id: &str, index: &HeadIndex) {
        for room in self.project_rooms(project_id) {
            let reason = match index.doc(&room.doc_id) {
                DocLookup::Found(d) => {
                    room.set_location(location_of(d));
                    continue;
                }
                DocLookup::Missing => {
                    let members = room.mark_deleted();
                    self.remove_room(&room);
                    (members, "deleted")
                }
                DocLookup::Duplicate(_) => {
                    let members = room.close_broken();
                    self.remove_room(&room);
                    (members, "unsupported")
                }
            };
            let (members, why) = reason;
            for m in members {
                m.send(Cmd::Gone {
                    doc_id: room.doc_id.clone(),
                    reason: why,
                });
            }
        }
    }

    /// 방을 연다(메모리에 있으면 그 방). 같은 문서를 동시에 열면 1번만 DB를 읽는다.
    pub async fn open_room(
        self: &Arc<Self>,
        project_id: &str,
        doc: &DocEntry,
    ) -> Result<Arc<Room>, OpenError> {
        let key = (project_id.to_string(), doc.doc_id.clone());
        if let Some(r) = lock(&self.rooms).get(&key) {
            return Ok(r.clone());
        }
        let gate = lock(&self.opening).entry(key.clone()).or_default().clone();
        let _guard = gate.lock().await;
        let result = self.open_locked(&key, doc).await;
        drop(_guard);
        let mut opening = lock(&self.opening);
        if Arc::strong_count(&gate) <= 2 {
            opening.remove(&key);
        }
        result
    }

    async fn open_locked(
        self: &Arc<Self>,
        key: &RoomKey,
        doc: &DocEntry,
    ) -> Result<Arc<Room>, OpenError> {
        if let Some(r) = lock(&self.rooms).get(key) {
            return Ok(r.clone());
        }
        if self.cancel.is_cancelled() {
            return Err(OpenError::Busy);
        }
        self.check_budget(0)?;
        let (project_id, doc_id) = (key.0.as_str(), key.1.as_str());
        let row = match self.load_row(project_id, doc_id).await? {
            Some(row) => row,
            None => {
                let state = self.initial_state(project_id, doc.oid).await?;
                let generation = uuid::Uuid::new_v4().to_string();
                sqlx::query(
                    "INSERT INTO doc_states (project_id, doc_id, gen, state) \
                     VALUES ($1, $2, $3::uuid, $4) ON CONFLICT (project_id, doc_id) DO NOTHING",
                )
                .bind(project_id)
                .bind(doc_id)
                .bind(&generation)
                .bind(&state)
                .execute(&self.pool)
                .await
                .map_err(|e| {
                    eprintln!("문서 상태 행 만들기 실패: {e}");
                    OpenError::Failed
                })?;
                // Why: 다른 서버가 먼저 넣었으면 그 행이 출처다.
                self.load_row(project_id, doc_id)
                    .await?
                    .ok_or(OpenError::Failed)?
            }
        };
        let (generation, state, edit_seq, recorded_seq, editors, last_editor_id, last_edit_at) =
            row;
        self.check_budget(state.len())?;
        let editors: Vec<[i64; 2]> = serde_json::from_str(&editors).unwrap_or_default();
        let loaded = Loaded {
            generation,
            state,
            edit_seq,
            recorded_seq,
            editors: editors.into_iter().map(|[u, s]| (u, s)).collect(),
            last_editor_id,
            last_edit_at,
        };
        let (p, d, loc) = (project_id.to_string(), doc_id.to_string(), location_of(doc));
        let room = tokio::task::spawn_blocking(move || Room::new(&p, &d, loaded, loc))
            .await
            .map_err(|e| {
                eprintln!("문서 방 만들기 실패: {e}");
                OpenError::Failed
            })?
            .map_err(|e| {
                eprintln!("문서 상태를 읽지 못했습니다: {e}");
                OpenError::Failed
            })?;
        let room = Arc::new(room);
        lock(&self.rooms).insert(key.clone(), room.clone());
        let hub = self.clone();
        let task_room = room.clone();
        self.tracker
            .spawn(async move { hub.run_room(task_room).await });
        Ok(room)
    }

    fn check_budget(&self, extra: usize) -> Result<(), OpenError> {
        let rooms = lock(&self.rooms);
        if rooms.len() >= self.limits.max_rooms {
            return Err(OpenError::Busy);
        }
        let bytes: usize = rooms.values().map(|r| r.state_len()).sum();
        if bytes.saturating_add(extra) > self.limits.max_bytes {
            return Err(OpenError::Busy);
        }
        Ok(())
    }

    async fn load_row(&self, project_id: &str, doc_id: &str) -> Result<Option<Row>, OpenError> {
        sqlx::query_as(
            "SELECT gen::text, state, edit_seq, recorded_seq, editors::text, last_editor_id, \
                    extract(epoch FROM last_edit_at)::float8 \
             FROM doc_states WHERE project_id = $1 AND doc_id = $2",
        )
        .bind(project_id)
        .bind(doc_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            eprintln!("문서 상태 읽기 실패: {e}");
            OpenError::Failed
        })
    }

    async fn initial_state(&self, project_id: &str, oid: Oid) -> Result<Vec<u8>, OpenError> {
        let dir = repo_dir(&self.config, project_id);
        tokio::task::spawn_blocking(move || {
            let repo = store::open_bare(&dir).map_err(|e| {
                eprintln!("저장소 열기 실패: {e:?}");
                OpenError::Failed
            })?;
            let blob = repo.find_blob(oid).map_err(|e| {
                eprintln!("문서 blob 읽기 실패: {e}");
                OpenError::Failed
            })?;
            let parsed = frontmatter::parse(blob.content()).map_err(|_| OpenError::Unsupported)?;
            let meta = EditableMeta::from(&parsed.meta);
            collab::initial_state(parsed.body, Some(&meta), None)
                .map_err(|_| OpenError::Unsupported)
        })
        .await
        .map_err(|e| {
            eprintln!("문서 상태 만들기 실패: {e}");
            OpenError::Failed
        })?
    }

    /// 방 1개의 주기 작업: 디바운스 저장, 연결 없는 방 내리기, 종료 때 마지막 저장.
    async fn run_room(self: Arc<Self>, room: Arc<Room>) {
        let idle = Duration::from_secs(self.config.live_room_idle_secs);
        loop {
            match room.next_action(idle) {
                Next::Exit => break,
                Next::Save => save(&self.pool, &room).await,
                Next::Unload => {
                    let unloaded = {
                        let mut rooms = lock(&self.rooms);
                        let closed = room.try_close_idle(idle);
                        if closed.is_some() {
                            let key = (room.project_id.clone(), room.doc_id.clone());
                            if rooms.get(&key).is_some_and(|r| Arc::ptr_eq(r, &room)) {
                                rooms.remove(&key);
                            }
                        }
                        closed
                    };
                    if let Some(u) = unloaded {
                        self.after_unload(&room, u).await;
                        break;
                    }
                }
                Next::Wait(due) => {
                    let notified = room.wake.notified();
                    let sleep = async {
                        match due {
                            Some(at) => tokio::time::sleep_until(at.into()).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        _ = self.cancel.cancelled() => {
                            save(&self.pool, &room).await;
                            break;
                        }
                        _ = notified => {}
                        _ = sleep => {}
                    }
                }
            }
        }
    }

    // Why: 기록할 것이 없는데 상태가 문서 상한보다 크면 지운 글자의 흔적이 쌓인 것이다. 행을 지워 다음에 HEAD로 다시 만든다.
    async fn after_unload(&self, room: &Room, u: Unloaded) {
        if !u.clean || (u.state_len as u64) <= self.config.doc_max_bytes {
            return;
        }
        if let Err(e) = sqlx::query(
            "DELETE FROM doc_states WHERE project_id = $1 AND doc_id = $2 \
             AND gen = $3::uuid AND edit_seq <= recorded_seq",
        )
        .bind(&room.project_id)
        .bind(&room.doc_id)
        .bind(&u.generation)
        .execute(&self.pool)
        .await
        {
            eprintln!("큰 문서 상태 행 정리 실패: {e}");
        }
    }
}

pub fn location_of(doc: &DocEntry) -> Location {
    Location {
        path: doc.path.clone(),
        rel: doc.rel.clone(),
        title: doc.title.clone(),
    }
}

/// 방 참여자 정보.
pub fn member(
    user_id: i64,
    name: &str,
    background: bool,
    tx: &mpsc::Sender<Cmd>,
    kill: &CancellationToken,
) -> Member {
    Member {
        user_id,
        name: name.to_string(),
        background,
        tx: tx.clone(),
        kill: kill.clone(),
    }
}
