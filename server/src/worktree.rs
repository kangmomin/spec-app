//! 서버 쓰기 작업 폴더(`{DATA_DIR}/work/{id}`)와 쓰기 순서(트리 조작·기록 공통).
//!
//! 순서: 프로젝트 잠금(메모리 + `{id}.git/spec.lock`) → 표시 파일 복구 검사 → 작업 폴더 깨끗함 →
//! 표시 파일 `{id}.git/spec-op.json{old_head, op_id}` → DB BEGIN → (호출자의 DB·git 작업) →
//! 크기 검사 → `tree_op_log` + `projects.size_bytes` → COMMIT → 표시 파일 삭제 → 행 삭제.
//! 실패하면 ROLLBACK → `main`을 `old_head`로 → 표시 파일 삭제.
//! 중간에 멈추면 표시 파일이 남고, 다음 잠금·서버 시작 때 같은 규칙 1개로 복구한다.

use std::collections::HashMap;
use std::ffi::c_int;
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};

use git2::{Oid, Repository, ResetType, Status, StatusOptions, WorktreeAddOptions};
use serde::{Deserialize, Serialize};
use spec_core::project::{ProjectCtx, open_project};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

use crate::AppState;
use crate::error::{ApiError, ErrorCode, internal};
use crate::projects::{is_project_id, repo_dir};
use crate::store;

/// 서버 쓰기 순서 중간의 실패를 흉내 내는 지점(통합 테스트 전용, `Config::fault_point`).
/// "멈춘 것처럼"은 정리(ROLLBACK 뒤 되돌림, 표시 파일 삭제)를 하지 않고 요청을 실패로 끝낸다는 뜻이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    /// git commit 직후 멈춘 것처럼 끝낸다.
    AfterGitCommit,
    /// 크기 계산이 `Err`를 돌려준다(일반 실패 경로를 탄다).
    SizeCheckError,
    /// DB COMMIT 직전에 멈춘 것처럼 끝낸다.
    BeforeDbCommit,
    /// QUOTA 되돌림 중(ROLLBACK 뒤, main 되돌리기 전)에 멈춘 것처럼 끝낸다.
    DuringQuotaRollback,
    /// DB COMMIT 뒤, 표시 파일 삭제 전에 멈춘 것처럼 끝낸다.
    AfterDbCommit,
}

pub const MARKER_FILE: &str = "spec-op.json";
pub const LOCK_FILE: &str = "spec.lock";
const WORKTREE_NAME: &str = "work";
const MAIN_REF: &str = "refs/heads/main";

#[derive(Serialize, Deserialize)]
struct Marker {
    old_head: String,
    op_id: String,
}

pub fn work_dir(data_dir: &Path, project_id: &str) -> PathBuf {
    data_dir.join("work").join(project_id)
}

// Why: 전원이 꺼져도 commit한 ref가 사라지지 않게 libgit2가 ref·객체를 쓸 때 fsync하게 한다.
fn enable_git_fsync() {
    static FSYNC: Once = Once::new();
    FSYNC.call_once(|| {
        libgit2_sys::init();
        // SAFETY: 정수 인자 1개를 받는 전역 옵션이다. 다른 git 호출보다 먼저 1번만 부른다.
        let rc = unsafe {
            libgit2_sys::git_libgit2_opts(
                libgit2_sys::GIT_OPT_ENABLE_FSYNC_GITDIR as c_int,
                1 as c_int,
            )
        };
        if rc < 0 {
            eprintln!("git fsync 옵션을 켜지 못했습니다({rc})");
        }
    });
}

/// 동시 쓰기 상한 기본값(pool 크기를 모를 때).
const DEFAULT_WRITE_PERMITS: usize = 4;

/// pool 크기에 맞춘 동시 쓰기 상한. 쓰기 1개는 트랜잭션 연결 1개와 잠깐 쓰는 연결 1개(방 저장·사용자 조회)까지 쓰므로
/// `(pool - 2) / 2`(최소 1)로 두어 다른 요청이 쓸 연결 2개를 남긴다.
pub fn write_permits(pool_max: u32) -> usize {
    usize::try_from(pool_max.saturating_sub(2) / 2)
        .unwrap_or(1)
        .max(1)
}

/// 프로젝트별 쓰기 잠금(메모리). 파일 잠금은 같은 `DATA_DIR`을 쓰는 다른 서버 상태와 나눈다.
pub struct Writes {
    slots: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Slot>>>>,
    /// DB 트랜잭션을 잡고 있는 쓰기 수 상한(DB pool 고갈 방지).
    permits: Arc<Semaphore>,
}

#[derive(Default)]
pub(crate) struct Slot {
    /// 이 서버 상태에서 작업 폴더를 새로 만든 뒤 쓰기가 실패 없이 끝났다.
    ready: bool,
}

impl Default for Writes {
    fn default() -> Self {
        Self::with_permits(DEFAULT_WRITE_PERMITS)
    }
}

impl Writes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_permits(permits: usize) -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            permits: Arc::new(Semaphore::new(permits.max(1))),
        }
    }

    pub fn for_pool(pool: &PgPool) -> Self {
        Self::with_permits(write_permits(pool.options().get_max_connections()))
    }

    // Why: 쓰기 세션 밖에서도(MCP 문서 고치기) 같은 차례를 잡아 기록·트리 조작과 겹치지 않게 한다.
    pub(crate) fn slot(&self, project_id: &str) -> Arc<tokio::sync::Mutex<Slot>> {
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(project_id.to_string())
            .or_default()
            .clone()
    }
}

async fn blocking<T, F>(context: &'static str, f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| internal(context, e))?
        .map_err(|e| internal(context, e))
}

fn lock_file(repo_dir: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(repo_dir.join(LOCK_FILE))
        .map_err(|e| format!("잠금 파일을 열지 못했습니다: {e}"))?;
    file.lock()
        .map_err(|e| format!("잠금 파일을 잠그지 못했습니다: {e}"))?;
    Ok(file)
}

fn sync_dir(_dir: &Path) {
    // Why: rename·삭제를 디스크에 남기려면 폴더도 fsync해야 한다. Windows는 폴더를 열 수 없어 건너뛴다.
    #[cfg(unix)]
    if let Ok(d) = File::open(_dir) {
        let _ = d.sync_all();
    }
}

fn write_marker(repo_dir: &Path, marker: &Marker) -> Result<(), String> {
    let path = repo_dir.join(MARKER_FILE);
    let tmp = repo_dir.join(format!("{MARKER_FILE}.tmp"));
    let bytes = serde_json::to_vec(marker).map_err(|e| e.to_string())?;
    let mut f = File::create(&tmp).map_err(|e| format!("표시 파일 쓰기 실패: {e}"))?;
    f.write_all(&bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("표시 파일 쓰기 실패: {e}"))?;
    drop(f);
    std::fs::rename(&tmp, &path).map_err(|e| format!("표시 파일 쓰기 실패: {e}"))?;
    sync_dir(repo_dir);
    Ok(())
}

fn remove_marker(repo_dir: &Path) -> Result<(), String> {
    let _ = std::fs::remove_file(repo_dir.join(format!("{MARKER_FILE}.tmp")));
    match std::fs::remove_file(repo_dir.join(MARKER_FILE)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("표시 파일 삭제 실패: {e}")),
    }
    sync_dir(repo_dir);
    Ok(())
}

enum MarkerRead {
    None,
    Corrupt,
    Found(Oid, uuid::Uuid),
}

fn read_marker(repo_dir: &Path) -> Result<MarkerRead, String> {
    let bytes = match std::fs::read(repo_dir.join(MARKER_FILE)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(MarkerRead::None),
        Err(e) => return Err(format!("표시 파일 읽기 실패: {e}")),
    };
    let parsed = serde_json::from_slice::<Marker>(&bytes).ok().and_then(|m| {
        Some((
            Oid::from_str(&m.old_head).ok()?,
            uuid::Uuid::parse_str(&m.op_id).ok()?,
        ))
    });
    Ok(match parsed {
        Some((head, op)) => MarkerRead::Found(head, op),
        None => MarkerRead::Corrupt,
    })
}

/// 표시 파일 복구 규칙: 행이 있으면 유지, 행이 없고 `main` ≠ `old_head`면 되돌림.
/// 지우는 순서는 표시 파일 → 행(표시 파일을 못 지우면 행을 남긴다). 반환: `main`을 되돌렸는지.
async fn recover(pool: &PgPool, repo_dir: &Path) -> Result<bool, String> {
    let dir = repo_dir.to_path_buf();
    let read = tokio::task::spawn_blocking(move || read_marker(&dir))
        .await
        .map_err(|e| e.to_string())??;
    let (old_head, op_id) = match read {
        MarkerRead::None => return Ok(false),
        // Why: 표시 파일은 rename으로 한 번에 쓰므로 깨진 것은 git 작업 전의 흔적이다.
        MarkerRead::Corrupt => {
            let dir = repo_dir.to_path_buf();
            tokio::task::spawn_blocking(move || remove_marker(&dir))
                .await
                .map_err(|e| e.to_string())??;
            return Ok(false);
        }
        MarkerRead::Found(head, op) => (head, op),
    };
    let committed: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM tree_op_log WHERE op_id = $1::uuid")
            .bind(op_id.to_string())
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("tree_op_log 조회 실패: {e}"))?;
    let dir = repo_dir.to_path_buf();
    let keep = committed.is_some();
    let reverted = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        let mut reverted = false;
        if !keep {
            let repo = store::open_bare(&dir).map_err(|e| format!("{e:?}"))?;
            let head = store::head_of(&repo).map_err(|e| format!("{e:?}"))?;
            if head != old_head {
                store::set_main(&dir, old_head).map_err(|e| format!("{e:?}"))?;
                reverted = true;
            }
        }
        remove_marker(&dir)?;
        Ok(reverted)
    })
    .await
    .map_err(|e| e.to_string())??;
    if keep {
        sqlx::query("DELETE FROM tree_op_log WHERE op_id = $1::uuid")
            .bind(op_id.to_string())
            .execute(pool)
            .await
            .map_err(|e| format!("tree_op_log 행 삭제 실패: {e}"))?;
    }
    if reverted {
        println!(
            "중단된 쓰기를 되돌렸습니다: {} → {old_head}",
            repo_dir.display()
        );
    }
    Ok(reverted)
}

/// 서버 시작 때 `projects/*.git/spec-op.json` 표시 파일을 모두 복구 검사한다.
/// 한 프로젝트가 실패해도 나머지를 계속 보고, 끝에 첫 오류를 돌려준다.
pub async fn recover_markers(pool: &PgPool, data_dir: &Path) -> std::io::Result<()> {
    enable_git_fsync();
    let projects = data_dir.join("projects");
    let entries = match std::fs::read_dir(&projects) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_repo = name.strip_suffix(".git").is_some_and(is_project_id);
        if is_repo && entry.path().join(MARKER_FILE).exists() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    let mut first_error = None;
    for dir in dirs {
        let d = dir.clone();
        let result = async {
            let lock = tokio::task::spawn_blocking(move || lock_file(&d))
                .await
                .map_err(|e| e.to_string())??;
            let result = recover(pool, &dir).await;
            drop(lock);
            result
        }
        .await;
        if let Err(e) = result {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            eprintln!("중단된 쓰기 복구 실패({name}): {e}");
            first_error.get_or_insert(e);
        }
    }
    match first_error {
        Some(e) => Err(std::io::Error::other(e)),
        None => Ok(()),
    }
}

// ===== 작업 폴더 =====

fn recreate_worktree(repo_dir: &Path, work: &Path) -> Result<(), String> {
    let fail = |what: &str, e: &dyn std::fmt::Display| format!("작업 폴더 {what} 실패: {e}");
    if work.exists() {
        std::fs::remove_dir_all(work).map_err(|e| fail("삭제", &e))?;
    }
    let meta = repo_dir.join("worktrees");
    if meta.exists() {
        std::fs::remove_dir_all(&meta).map_err(|e| fail("기록 삭제", &e))?;
    }
    if let Some(parent) = work.parent() {
        std::fs::create_dir_all(parent).map_err(|e| fail("상위 폴더 만들기", &e))?;
    }
    let repo = Repository::open_bare(repo_dir).map_err(|e| fail("저장소 열기", &e))?;
    let main = repo
        .find_reference(MAIN_REF)
        .map_err(|e| fail("main 찾기", &e))?;
    let mut opts = WorktreeAddOptions::new();
    opts.reference(Some(&main));
    repo.worktree(WORKTREE_NAME, work, Some(&opts))
        .map_err(|e| fail("만들기", &e))?;
    Ok(())
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// 추적 파일 변경은 HEAD로 되돌리고 추적하지 않는 파일은 지운다. 다시 확인해 깨끗하지 않으면 `Err`.
fn clean_worktree(work: &Path) -> Result<(), String> {
    let repo = Repository::open(work).map_err(|e| e.to_string())?;
    let dirty = |repo: &Repository| -> Result<Vec<(String, Status)>, String> {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_ignored(true)
            .recurse_ignored_dirs(true);
        let statuses = repo.statuses(Some(&mut opts)).map_err(|e| e.to_string())?;
        Ok(statuses
            .iter()
            .filter(|s| !s.status().is_empty())
            .filter_map(|s| s.path().ok().map(|p| (p.to_string(), s.status())))
            .collect())
    };
    let found = dirty(&repo)?;
    if found.is_empty() {
        return Ok(());
    }
    let head = repo
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|e| e.to_string())?;
    repo.reset(head.as_object(), ResetType::Hard, None)
        .map_err(|e| e.to_string())?;
    for (path, status) in found {
        if status.intersects(Status::WT_NEW | Status::IGNORED) {
            remove_path(&work.join(&path)).map_err(|e| format!("{path}: {e}"))?;
        }
    }
    if dirty(&repo)?.is_empty() {
        Ok(())
    } else {
        Err("작업 폴더를 깨끗하게 만들지 못했습니다".into())
    }
}

/// 이 서버 상태의 첫 잠금(또는 앞선 쓰기 실패 뒤)이면 작업 폴더를 새로 만들고, 아니면 깨끗하게 만든다.
fn prepare_worktree(repo_dir: &Path, work: &Path, ready: bool) -> Result<(), String> {
    if ready && work.join(".git").exists() {
        match clean_worktree(work) {
            Ok(()) => return Ok(()),
            Err(e) => eprintln!("작업 폴더 정리 실패, 새로 만듭니다: {e}"),
        }
    }
    recreate_worktree(repo_dir, work)
}

// ===== 쓰기 세션 =====

/// 잠금을 잡고 표시 파일을 쓴 상태. `finish`·`finish_without_commit`·`abort` 중 하나로 끝낸다.
/// 그냥 버리면 표시 파일이 남아 다음 잠금 때 복구된다.
pub struct WriteSession {
    slot: OwnedMutexGuard<Slot>,
    _file: File,
    _permit: OwnedSemaphorePermit,
    tx: Option<Transaction<'static, Postgres>>,
    pool: PgPool,
    project_id: String,
    repo_dir: PathBuf,
    work_dir: PathBuf,
    old_head: Oid,
    op_id: uuid::Uuid,
    fault: Option<FaultPoint>,
    max_bytes: u64,
    max_entries: u64,
    done: bool,
}

impl WriteSession {
    /// 프로젝트 잠금 → 복구 검사 → 작업 폴더 준비 → 표시 파일 → DB BEGIN.
    pub async fn begin(state: &AppState, project_id: &str) -> Result<WriteSession, ApiError> {
        enable_git_fsync();
        let config = &state.config;
        let repo_dir = repo_dir(config, project_id);
        let work_dir = std::path::absolute(work_dir(&config.data_dir, project_id))
            .map_err(|e| internal("작업 폴더 경로", e))?;
        let mut slot = state.writes.slot(project_id).lock_owned().await;
        let lock_dir = repo_dir.clone();
        let file = blocking("프로젝트 잠금", move || lock_file(&lock_dir)).await?;
        // Why: 프로젝트 잠금 뒤에 받는다. 같은 프로젝트를 기다리는 쓰기가 다른 프로젝트의 차례를 막지 않게 한다.
        let permit = state
            .writes
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| internal("쓰기 차례 대기 실패", e))?;
        let reverted = recover(&state.pool, &repo_dir)
            .await
            .map_err(|e| internal("표시 파일 복구 실패", e))?;
        if reverted {
            slot.ready = false;
        }
        let ready = slot.ready;
        slot.ready = false;
        let (rd, wd) = (repo_dir.clone(), work_dir.clone());
        let old_head = blocking("작업 폴더 준비", move || {
            prepare_worktree(&rd, &wd, ready)?;
            let repo = store::open_bare(&rd).map_err(|e| format!("{e:?}"))?;
            store::head_of(&repo).map_err(|e| format!("{e:?}"))
        })
        .await?;
        slot.ready = true;
        let op_id = uuid::Uuid::new_v4();
        let marker = Marker {
            old_head: old_head.to_string(),
            op_id: op_id.to_string(),
        };
        let rd = repo_dir.clone();
        blocking("표시 파일 쓰기", move || write_marker(&rd, &marker)).await?;
        let tx = match state.pool.begin().await {
            Ok(tx) => tx,
            Err(e) => {
                let rd = repo_dir.clone();
                let _ = blocking("표시 파일 삭제", move || remove_marker(&rd)).await;
                return Err(e.into());
            }
        };
        Ok(WriteSession {
            slot,
            _file: file,
            _permit: permit,
            tx: Some(tx),
            pool: state.pool.clone(),
            project_id: project_id.to_string(),
            repo_dir,
            work_dir,
            old_head,
            op_id,
            fault: config.fault_point,
            max_bytes: config.project_max_bytes,
            max_entries: config.tree_max_entries,
            done: false,
        })
    }

    pub fn old_head(&self) -> Oid {
        self.old_head
    }

    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    pub fn tx(&mut self) -> &mut Transaction<'static, Postgres> {
        self.tx.as_mut().expect("DB 트랜잭션은 끝내기 전까지 있다")
    }

    /// 작업 폴더를 spec_core 프로젝트로 열어 `f`를 blocking으로 실행한다.
    pub async fn git<T, F>(&self, f: F) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&ProjectCtx) -> Result<T, ApiError> + Send + 'static,
    {
        let work = self.work_dir.clone();
        tokio::task::spawn_blocking(move || {
            let path = work.to_string_lossy().into_owned();
            let ctx = open_project(&path).map_err(|e| internal("작업 폴더 열기 실패", e))?;
            f(&ctx)
        })
        .await
        .map_err(|e| internal("git 작업 실패", e))?
    }

    /// git commit 뒤: 크기 검사(`check_size`) → `tree_op_log` → COMMIT → 표시 파일 → 행.
    pub async fn finish(mut self, check_size: bool) -> Result<Oid, ApiError> {
        if self.fault == Some(FaultPoint::AfterGitCommit) {
            return Err(stopped());
        }
        let size = self.head_size().await;
        let (new_head, size) = match size {
            Ok(v) => v,
            Err(e) => {
                self.abort().await;
                return Err(e);
            }
        };
        if check_size && size > self.max_bytes {
            if let Some(tx) = self.tx.take() {
                let _ = tx.rollback().await;
            }
            if self.fault == Some(FaultPoint::DuringQuotaRollback) {
                return Err(stopped());
            }
            self.revert_and_clear().await;
            return Err(ApiError::with_message(
                ErrorCode::Quota,
                format!(
                    "프로젝트 크기 상한({} MB)을 넘었습니다",
                    self.max_bytes / 1_000_000
                ),
            ));
        }
        let (op, pid) = (self.op_id.to_string(), self.project_id.clone());
        let size_i64 = i64::try_from(size).unwrap_or(i64::MAX);
        let tx = self.tx();
        let logged = async {
            sqlx::query("INSERT INTO tree_op_log (project_id, op_id) VALUES ($1, $2::uuid)")
                .bind(&pid)
                .bind(&op)
                .execute(&mut **tx)
                .await?;
            sqlx::query("UPDATE projects SET size_bytes = $2 WHERE id = $1")
                .bind(&pid)
                .bind(size_i64)
                .execute(&mut **tx)
                .await
        }
        .await;
        if let Err(e) = logged {
            eprintln!("쓰기 기록 실패: {e}");
            self.abort().await;
            return Err(ApiError::new(ErrorCode::Unavailable));
        }
        if self.fault == Some(FaultPoint::BeforeDbCommit) {
            return Err(stopped());
        }
        let tx = self.tx.take().expect("트랜잭션");
        if let Err(e) = tx.commit().await {
            // Why: COMMIT 결과를 알 수 없으므로 정리하지 않는다. 다음 잠금이 행 유무로 판정한다.
            eprintln!("쓰기 COMMIT 결과 불명: {e}");
            return Err(ApiError::new(ErrorCode::Unavailable));
        }
        self.done = true;
        if self.fault == Some(FaultPoint::AfterDbCommit) {
            return Err(stopped());
        }
        self.clear_marker_then_row().await;
        Ok(new_head)
    }

    /// git commit이 없었던 쓰기(`NO_CHANGES` 등): DB COMMIT → 표시 파일 삭제.
    pub async fn finish_without_commit(mut self) -> Result<(), ApiError> {
        let tx = self.tx.take().expect("트랜잭션");
        tx.commit().await?;
        self.done = true;
        let rd = self.repo_dir.clone();
        if let Err(e) = blocking("표시 파일 삭제", move || remove_marker(&rd)).await {
            eprintln!("표시 파일 삭제 실패: {}", e.message);
        }
        Ok(())
    }

    /// 실패 경로: ROLLBACK → `main`을 `old_head`로 → 표시 파일 삭제.
    pub async fn abort(mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.rollback().await;
        }
        self.revert_and_clear().await;
    }

    async fn head_size(&self) -> Result<(Oid, u64), ApiError> {
        let rd = self.repo_dir.clone();
        let max = self.max_entries;
        let fault = self.fault == Some(FaultPoint::SizeCheckError);
        blocking("크기 검사", move || {
            if fault {
                return Err("크기 검사 실패(주입)".into());
            }
            let repo = store::open_bare(&rd).map_err(|e| format!("{e:?}"))?;
            let head = store::head_of(&repo).map_err(|e| format!("{e:?}"))?;
            // Why: 항목 수 상한을 넘은 트리도 용량 초과(QUOTA)로 다룬다.
            let size = match store::head_blob_size(&rd, head, max) {
                Ok(n) => n,
                Err(store::StoreError::Quota(_)) => u64::MAX,
                Err(e) => return Err(format!("{e:?}")),
            };
            Ok((head, size))
        })
        .await
    }

    async fn revert_and_clear(&mut self) {
        let rd = self.repo_dir.clone();
        let old = self.old_head;
        let result = blocking("main 되돌리기", move || {
            store::set_main(&rd, old).map_err(|e| format!("{e:?}"))?;
            remove_marker(&rd)
        })
        .await;
        if let Err(e) = result {
            // Why: 표시 파일이 남아 있으면 다음 잠금이 같은 규칙으로 다시 되돌린다.
            eprintln!("쓰기 되돌리기 실패: {}", e.message);
        }
    }

    async fn clear_marker_then_row(&self) {
        let rd = self.repo_dir.clone();
        if let Err(e) = blocking("표시 파일 삭제", move || remove_marker(&rd)).await {
            eprintln!("표시 파일 삭제 실패(행 유지): {}", e.message);
            return;
        }
        if let Err(e) = sqlx::query("DELETE FROM tree_op_log WHERE op_id = $1::uuid")
            .bind(self.op_id.to_string())
            .execute(&self.pool)
            .await
        {
            eprintln!("tree_op_log 행 삭제 실패: {e}");
        }
    }
}

impl Drop for WriteSession {
    fn drop(&mut self) {
        // Why: 성공하지 못한 쓰기는 작업 폴더 상태를 믿을 수 없으므로 다음 잠금 때 새로 만든다.
        if !self.done {
            self.slot.ready = false;
        }
    }
}

/// 쓰기 전체(잠금 → git·DB → COMMIT → `after_commit`)를 요청 task와 떼어 실행하고 끝을 기다린다.
pub async fn detached<T, F>(work: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ApiError>> + Send + 'static,
{
    // Why: 요청이 끊겨 handler future가 버려져도 잠금을 쥔 쓰기가 중간에서 멈추지 않고 COMMIT 뒤 단계까지 끝나게 한다.
    tokio::spawn(work)
        .await
        .map_err(|e| internal("쓰기 작업 실패", e))?
}

/// DB COMMIT 뒤 단계(실패해도 오류를 돌려주지 않고 로그만): 방 경로 갱신·삭제 표시 → 재판정 → `tree` 알림 → pack 캐시 정리.
pub async fn after_commit(state: &AppState, project_id: &str, head: Oid) {
    match state.heads.get(&state.config, project_id).await {
        Ok(index) => state.hub.after_tree_change(project_id, &index),
        Err(e) => eprintln!("새 HEAD 색인 실패: {}", e.message),
    }
    state.hub.recheck_project(project_id);
    state.hub.notify_tree(project_id, head);
    let dir = repo_dir(&state.config, project_id);
    let pruned = tokio::task::spawn_blocking(move || store::prune_pack_cache(&dir, head)).await;
    if let Ok(Err(e)) = pruned {
        eprintln!("pack 캐시 정리 실패: {e}");
    }
}

fn stopped() -> ApiError {
    eprintln!("실패 주입: 쓰기를 중간에 멈췄습니다");
    ApiError::new(ErrorCode::Internal)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{detached, write_permits};
    use crate::error::ApiError;

    #[tokio::test]
    async fn detached_write_finishes_after_caller_is_dropped() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let caller = tokio::spawn(async move {
            detached(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                let _ = done_tx.send(());
                Ok::<_, ApiError>(())
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        caller.abort();
        let finished = tokio::time::timeout(Duration::from_secs(2), done_rx).await;
        assert!(
            matches!(finished, Ok(Ok(()))),
            "요청이 끊겨도 쓰기는 끝까지"
        );
    }

    #[test]
    fn write_permits_leave_connections_for_other_requests() {
        assert_eq!(write_permits(10), 4);
        assert_eq!(write_permits(3), 1);
        assert_eq!(write_permits(0), 1, "최소 1");
        for pool in 4..64u32 {
            let n = write_permits(pool) as u32;
            assert!(
                2 * n + 2 <= pool,
                "pool {pool}: 쓰기 {n}개가 연결을 다 쓰지 않음"
            );
        }
    }
}
