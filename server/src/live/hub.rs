//! 연결·문서 방 레지스트리. 방 열기(출처 1개: `INSERT … ON CONFLICT DO NOTHING` → 다시 읽기),
//! 메모리 예산, 저장 순서, 재판정 알림, 트리 변경 반영, 종료(`CancellationToken` → 1012 → flush).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use git2::Oid;
use serde_json::json;
use spec_core::collab;
use spec_core::collab::codes::{CLOSE_RESTART, CLOSE_UNAUTHENTICATED};
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::docs::{EditableMeta, frontmatter};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::room::{
    Budget, Cmd, ConnId, Loaded, Location, Member, Next, Outbox, Reservation, Room, Unloaded,
    frame_bytes, opaque_user_id, write_snapshot,
};
use crate::config::{Config, LiveLimits};
use crate::manifest::{DocEntry, DocLookup, HeadCache, HeadIndex};
use crate::projects::repo_dir;
use crate::store;

/// 사용자 1명의 동시 연결 상한.
pub const MAX_CONNS_PER_USER: usize = 10;
/// 종료 때 저장이 실패하면 다시 해 보는 횟수와 간격.
const FLUSH_TRIES: u32 = 4;
const FLUSH_RETRY: Duration = Duration::from_millis(500);
/// 방 등록 직전 HEAD 재확인을 트리 변경 때문에 다시 하는 횟수 상한.
const REGISTER_TRIES: u32 = 5;

type RoomKey = (String, String);

struct ConnEntry {
    project_id: String,
    user_id: i64,
    token_hash: [u8; 32],
    out: Outbox,
}

#[derive(Debug)]
pub enum OpenError {
    /// 메모리 상한(방 수·바이트)에 걸림.
    Busy,
    /// HEAD 본문을 편집기 문서로 바꿀 수 없음.
    Unsupported,
    /// 방을 여는 사이 문서가 HEAD에서 없어짐.
    Deleted,
    Failed,
}

/// 저장 1번의 결과.
#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    Done,
    Nothing,
    Failed,
    /// 행이 없거나 더 새 상태가 있어 방을 닫았다.
    Lost,
}

/// 등록된 연결 1개. 버리면 등록이 풀린다(업그레이드가 안 된 경우 포함).
pub struct Registration {
    hub: Arc<Hub>,
    pub id: ConnId,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.hub.unregister(self.id);
    }
}

pub struct Hub {
    pool: PgPool,
    config: Arc<Config>,
    heads: Arc<HeadCache>,
    budget: Arc<Budget>,
    rooms: Mutex<HashMap<RoomKey, Arc<Room>>>,
    opening: Mutex<HashMap<RoomKey, Arc<tokio::sync::Mutex<()>>>>,
    conns: Mutex<HashMap<ConnId, ConnEntry>>,
    next_conn: AtomicU64,
    /// 트리 변경을 방에 반영할 때마다 는다(`rooms` 잠금 아래). 방 등록이 그 사이에 끼었는지 본다.
    tree_epoch: AtomicU64,
    presence_key: [u8; 32],
    cancel: CancellationToken,
    tracker: TaskTracker,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Row = (String, Vec<u8>, i64, i64, String, Option<i64>, Option<f64>);

impl Hub {
    pub fn new(
        pool: PgPool,
        config: Arc<Config>,
        heads: Arc<HeadCache>,
        limits: LiveLimits,
    ) -> Self {
        // Why: 세션 비밀값이 따로 없으므로 시작 때 만든 값으로 presence id를 만든다(재시작하면 id가 바뀌어도 된다).
        let mut presence_key = [0u8; 32];
        getrandom::fill(&mut presence_key).expect("OS 난수");
        Self {
            pool,
            config,
            heads,
            budget: Arc::new(Budget::new(limits.max_rooms, limits.max_bytes)),
            rooms: Mutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            tree_epoch: AtomicU64::new(0),
            presence_key,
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

    /// 메모리 방 상태 바이트 합(예산에 올린 값).
    pub fn live_bytes(&self) -> usize {
        self.budget.used_bytes()
    }

    /// 예산에 잡힌 방 수(여는 중인 방 포함).
    pub fn room_count(&self) -> usize {
        self.budget.rooms()
    }

    // ===== 연결 =====

    pub fn user_conn_count(&self, user_id: i64) -> usize {
        lock(&self.conns)
            .values()
            .filter(|c| c.user_id == user_id)
            .count()
    }

    /// 사용자 연결 상한 안이면 등록한다(세기와 넣기를 한 잠금 안에서). 상한이면 None.
    pub fn try_register(
        self: &Arc<Self>,
        project_id: &str,
        user_id: i64,
        token_hash: [u8; 32],
        out: Outbox,
    ) -> Option<Registration> {
        let mut conns = lock(&self.conns);
        if conns.values().filter(|c| c.user_id == user_id).count() >= MAX_CONNS_PER_USER {
            return None;
        }
        let id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        conns.insert(
            id,
            ConnEntry {
                project_id: project_id.to_string(),
                user_id,
                token_hash,
                out,
            },
        );
        Some(Registration {
            hub: self.clone(),
            id,
        })
    }

    fn unregister(&self, id: ConnId) {
        lock(&self.conns).remove(&id);
    }

    fn each_conn(&self, pick: impl Fn(&ConnEntry) -> bool, cmd: impl Fn() -> Cmd) {
        for c in lock(&self.conns).values().filter(|c| pick(c)) {
            c.out.send(cmd());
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

    /// 방 참여자 정보(presence id는 서버 비밀값 HMAC).
    pub fn member(
        &self,
        project_id: &str,
        user_id: i64,
        name: &str,
        background: bool,
        out: &Outbox,
    ) -> Member {
        Member {
            user_id,
            name: name.to_string(),
            presence_id: opaque_user_id(&self.presence_key, project_id, user_id),
            background,
            out: out.clone(),
        }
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

    /// 방을 닫고 내린다. `gone`이 있으면 참여자에게 `gone{reason}`, 없으면 1012(다시 붙으면 DB에서 다시 읽음).
    fn close_room(&self, room: &Arc<Room>, gone: Option<&'static str>) {
        let members = room.close();
        self.remove_room(room);
        for m in members {
            match gone {
                Some(reason) => m.send(Cmd::Gone {
                    doc_id: room.doc_id.clone(),
                    reason,
                }),
                None => m.send(Cmd::Close(CLOSE_RESTART)),
            }
        }
    }

    /// 방 작업이 panic했다: 방을 내리고 참여 연결을 1012로 닫는다(다시 붙으면 DB에서 다시 읽음).
    pub fn room_broken(&self, room: &Arc<Room>) {
        eprintln!(
            "문서 방 작업 실패, 방을 내립니다: {}/{}",
            room.project_id, room.doc_id
        );
        self.close_room(room, None);
    }

    /// 트리 조작·기록 뒤: 방의 경로를 새 HEAD로 바꾸고, 없어진 문서의 방은 `deleted`로 닫는다.
    pub fn after_tree_change(&self, project_id: &str, index: &HeadIndex) {
        let rooms: Vec<Arc<Room>> = {
            let rooms = lock(&self.rooms);
            self.tree_epoch.fetch_add(1, Ordering::AcqRel);
            rooms
                .iter()
                .filter(|((p, _), _)| p == project_id)
                .map(|(_, r)| r.clone())
                .collect()
        };
        for room in rooms {
            match index.doc(&room.doc_id) {
                DocLookup::Found(d) => room.set_location(location_of(d)),
                DocLookup::Missing => self.close_room(&room, Some("deleted")),
                DocLookup::Duplicate(_) => self.close_room(&room, Some("unsupported")),
            }
        }
    }

    /// 자동 기록이 HEAD에 없는 문서의 상태 행을 지웠다: 그 방이 있으면 `deleted`로 닫는다.
    pub fn doc_deleted(&self, project_id: &str, doc_id: &str) {
        let room = {
            let rooms = lock(&self.rooms);
            self.tree_epoch.fetch_add(1, Ordering::AcqRel);
            rooms
                .get(&(project_id.to_string(), doc_id.to_string()))
                .cloned()
        };
        if let Some(room) = room {
            self.close_room(&room, Some("deleted"));
        }
    }

    /// 같은 문서의 방 열기·행 정리를 1개씩 한다.
    async fn with_gate<T>(&self, key: &RoomKey, work: impl Future<Output = T>) -> T {
        let gate = lock(&self.opening).entry(key.clone()).or_default().clone();
        let guard = gate.lock().await;
        let out = work.await;
        drop(guard);
        let mut opening = lock(&self.opening);
        // Why: 맵과 이 함수 말고 gate를 쥔 쪽이 없으면 항목을 지워 맵이 커지지 않게 한다.
        if Arc::strong_count(&gate) <= 2 {
            opening.remove(key);
        }
        out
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
        self.with_gate(&key, self.open_locked(&key, doc)).await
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
        // Why: 방 수·바이트를 먼저 잡아 동시에 여는 방들이 함께 상한을 넘지 않게 한다.
        let mut reserved = Reservation::room(&self.budget).ok_or(OpenError::Busy)?;
        let (project_id, doc_id) = (key.0.as_str(), key.1.as_str());
        let mut created = None;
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
                created = Some(generation);
                // Why: 다른 서버가 먼저 넣었으면 그 행이 출처다.
                self.load_row(project_id, doc_id)
                    .await?
                    .ok_or(OpenError::Failed)?
            }
        };
        let (generation, state, edit_seq, recorded_seq, editors, last_editor_id, last_edit_at) =
            row;
        let created = created.filter(|g| *g == generation);
        if !reserved.bytes(state.len()) {
            return Err(OpenError::Busy);
        }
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
        let room = tokio::task::spawn_blocking(move || Room::new(&p, &d, loaded, loc, reserved))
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
        self.register(key, &room, created.as_deref()).await?;
        let hub = self.clone();
        let task_room = room.clone();
        self.tracker
            .spawn(async move { hub.run_room(task_room).await });
        Ok(room)
    }

    /// 방을 등록하기 직전에 최신 HEAD에 문서가 아직 있는지 본다. 그 사이 트리 변경이 방에 반영됐으면 다시 본다.
    async fn register(
        &self,
        key: &RoomKey,
        room: &Arc<Room>,
        created: Option<&str>,
    ) -> Result<(), OpenError> {
        for _ in 0..REGISTER_TRIES {
            let epoch = self.tree_epoch.load(Ordering::Acquire);
            let index = self.heads.get(&self.config, &key.0).await.map_err(|e| {
                eprintln!("방 열기 HEAD 확인 실패: {}", e.message);
                OpenError::Failed
            })?;
            match index.doc(&key.1) {
                DocLookup::Found(d) if d.syncable => room.set_location(location_of(d)),
                DocLookup::Found(_) | DocLookup::Duplicate(_) => {
                    return Err(OpenError::Unsupported);
                }
                DocLookup::Missing => {
                    if let Some(generation) = created {
                        self.forget_created_row(key, generation).await;
                    }
                    return Err(OpenError::Deleted);
                }
            }
            let mut rooms = lock(&self.rooms);
            if self.tree_epoch.load(Ordering::Acquire) == epoch {
                rooms.insert(key.clone(), room.clone());
                return Ok(());
            }
        }
        Err(OpenError::Busy)
    }

    // Why: 방을 여는 사이 지워진 문서에 방금 만든 행은 HEAD 내용뿐이라 지워도 잃는 편집이 없다.
    async fn forget_created_row(&self, key: &RoomKey, generation: &str) {
        if let Err(e) = sqlx::query(
            "DELETE FROM doc_states WHERE project_id = $1 AND doc_id = $2 \
             AND gen = $3::uuid AND edit_seq = 0",
        )
        .bind(&key.0)
        .bind(&key.1)
        .bind(generation)
        .execute(&self.pool)
        .await
        {
            eprintln!("지워진 문서의 새 상태 행 정리 실패: {e}");
        }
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

    // ===== 저장 =====

    /// 방 상태를 `doc_states`에 저장하고 참여자에게 `saved{sv}`를 보낸다.
    /// 방마다 1개씩 차례로 하고, DB에 더 새 상태가 있으면 덮지 않는다(saved sv가 거꾸로 가지 않음).
    pub async fn save_room(&self, room: &Arc<Room>) -> Saved {
        let _turn = room.save_lock.lock().await;
        let r = room.clone();
        let snap = match tokio::task::spawn_blocking(move || r.take_save()).await {
            Ok(Some(snap)) => snap,
            Ok(None) => return Saved::Nothing,
            Err(e) => {
                eprintln!("문서 상태 encode 실패: {e}");
                self.room_broken(room);
                return Saved::Lost;
            }
        };
        match write_snapshot(&self.pool, room, &snap).await {
            Ok(true) => {
                room.saved(snap.sv);
                Saved::Done
            }
            Ok(false) => {
                self.room_lost(room).await;
                Saved::Lost
            }
            Err(e) => {
                eprintln!("문서 상태 저장 실패: {e}");
                room.save_failed();
                Saved::Failed
            }
        }
    }

    /// 저장할 행이 없거나 더 새 상태가 있다: 문서가 HEAD에서 없어졌으면 `gone deleted`,
    /// 아니면 방을 깨진 것으로 닫아 연결이 다시 붙게 한다(다시 붙으면 DB에서 다시 읽는다).
    async fn room_lost(&self, room: &Arc<Room>) {
        let missing = match self.heads.get(&self.config, &room.project_id).await {
            Ok(index) => matches!(index.doc(&room.doc_id), DocLookup::Missing),
            Err(e) => {
                eprintln!("HEAD 색인 실패: {}", e.message);
                false
            }
        };
        if missing {
            self.close_room(room, Some("deleted"));
        } else {
            eprintln!(
                "문서 상태 행이 없거나 더 새 상태가 있어 방을 닫습니다: {}/{}",
                room.project_id, room.doc_id
            );
            self.close_room(room, None);
        }
    }

    async fn flush_room(&self, room: &Arc<Room>) {
        for _ in 0..FLUSH_TRIES {
            if self.save_room(room).await != Saved::Failed {
                return;
            }
            tokio::time::sleep(FLUSH_RETRY).await;
        }
        eprintln!(
            "종료 전에 문서 상태를 저장하지 못했습니다: {}/{}",
            room.project_id, room.doc_id
        );
    }

    /// 방 1개의 주기 작업: 디바운스 저장, 연결 없는 방 내리기, 종료 때 마지막 저장.
    async fn run_room(self: Arc<Self>, room: Arc<Room>) {
        let idle = Duration::from_secs(self.config.live_room_idle_secs);
        loop {
            match room.next_action(idle) {
                Next::Exit => break,
                Next::Save => {
                    self.save_room(&room).await;
                }
                Next::Unload => {
                    if let Some(u) = self.close_idle(&room, idle) {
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
                            self.flush_room(&room).await;
                            break;
                        }
                        _ = notified => {}
                        _ = sleep => {}
                    }
                }
            }
        }
    }

    // Why: 닫기와 맵에서 빼기를 한 잠금 안에서 해야 열기가 닫힌 방을 받지 않는다.
    fn close_idle(&self, room: &Arc<Room>, idle: Duration) -> Option<Unloaded> {
        let mut rooms = lock(&self.rooms);
        let closed = room.try_close_idle(idle);
        if closed.is_some() {
            let key = (room.project_id.clone(), room.doc_id.clone());
            if rooms.get(&key).is_some_and(|r| Arc::ptr_eq(r, room)) {
                rooms.remove(&key);
            }
        }
        closed
    }

    // Why: 연결 없이 MCP만 연 방이 사람이 쓸 방 예산(LIVE_MAX_ROOMS)을 유휴 시간 동안 쥐지 않게 저장 뒤 바로 내린다.
    pub async fn unload_now(&self, room: &Arc<Room>) {
        if let Some(u) = self.close_idle(room, Duration::ZERO) {
            room.wake.notify_one();
            self.after_unload(room, u).await;
        }
    }

    // Why: 기록할 것이 없는데 상태가 문서 상한보다 크면 지운 글자의 흔적이 쌓인 것이다. 행을 지워 다음에 HEAD로 다시 만든다.
    async fn after_unload(&self, room: &Arc<Room>, u: Unloaded) {
        if !u.clean {
            return;
        }
        let r = room.clone();
        let len = tokio::task::spawn_blocking(move || r.encoded_len())
            .await
            .unwrap_or(0);
        if (len as u64) <= self.config.doc_max_bytes {
            return;
        }
        let key = (room.project_id.clone(), room.doc_id.clone());
        // Why: 같은 문서를 새로 여는 쪽이 이 행을 읽은 뒤 지우면 새 방의 저장이 갈 곳을 잃는다.
        // 열기와 같은 gate 아래에서, 새 방이 없을 때만 지운다.
        self.with_gate(&key, async {
            if lock(&self.rooms).contains_key(&key) {
                return;
            }
            if let Err(e) = sqlx::query(
                "DELETE FROM doc_states WHERE project_id = $1 AND doc_id = $2 \
                 AND gen = $3::uuid AND edit_seq <= recorded_seq",
            )
            .bind(&key.0)
            .bind(&key.1)
            .bind(&u.generation)
            .execute(&self.pool)
            .await
            {
                eprintln!("큰 문서 상태 행 정리 실패: {e}");
            }
        })
        .await;
    }
}

pub fn location_of(doc: &DocEntry) -> Location {
    Location {
        path: doc.path.clone(),
        rel: doc.rel.clone(),
        title: doc.title.clone(),
    }
}
