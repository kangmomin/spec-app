//! `/api/projects*` 끝점(목록, 사전 검사, 올리기, 권한, pack, files)과 시작 때 데이터 폴더 정리.

use std::collections::HashSet;
use std::io::{BufWriter, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use git2::Oid;
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use spec_core::access::{Grant, ObjectType, Relation, Role};
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::io::ReaderStream;

use crate::AppState;
use crate::config::Config;
use crate::error::{ApiError, ErrorCode, JsonBody};
use crate::invites::apply_invites;
use crate::session::CurrentUser;
use crate::store::{self, PackLimits, StoreError};

const UPLOAD_SLOTS: usize = 2;
const DOWNLOAD_SLOTS: usize = 2;
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(600);
const SPEC_HEAD: &str = "x-spec-head";
const IDEMPOTENCY_KEY: &str = "idempotency-key";

pub fn routes() -> Router<AppState> {
    Router::new()
        // Why: 올리기 본문은 이 핸들러가 직접 상한(PROJECT_MAX_BYTES)을 세며 임시 파일로 받는다.
        .route(
            "/projects",
            get(list).post(create).layer(DefaultBodyLimit::disable()),
        )
        .route("/projects/check", post(check))
        .route("/projects/{id}/access", get(access))
        .route("/projects/{id}/pack", get(pack))
        .route("/projects/{id}/files", get(files))
}

/// 올리기·받기 동시 처리 자리. 올리기는 사용자별 1개 + 전체 2개, pack·files는 따로 2개.
pub struct Transfers {
    upload: Arc<Semaphore>,
    download: Arc<Semaphore>,
    uploading: Mutex<HashSet<i64>>,
}

impl Default for Transfers {
    fn default() -> Self {
        Self::new()
    }
}

impl Transfers {
    pub fn new() -> Self {
        Self {
            upload: Arc::new(Semaphore::new(UPLOAD_SLOTS)),
            download: Arc::new(Semaphore::new(DOWNLOAD_SLOTS)),
            uploading: Mutex::new(HashSet::new()),
        }
    }

    fn try_upload(self: &Arc<Self>, user_id: i64) -> Option<UploadSlot> {
        let mut users = self.uploading.lock().unwrap_or_else(|e| e.into_inner());
        if users.contains(&user_id) {
            return None;
        }
        let permit = self.upload.clone().try_acquire_owned().ok()?;
        users.insert(user_id);
        Some(UploadSlot {
            transfers: self.clone(),
            user_id,
            _permit: permit,
        })
    }

    fn try_download(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        self.download
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())
    }
}

struct UploadSlot {
    transfers: Arc<Transfers>,
    user_id: i64,
    _permit: OwnedSemaphorePermit,
}

impl Drop for UploadSlot {
    fn drop(&mut self) {
        self.transfers
            .uploading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.user_id);
    }
}

fn busy() -> ApiError {
    ApiError::with_message(
        ErrorCode::Unavailable,
        "다른 전송이 진행 중입니다. 잠시 뒤 다시 시도하십시오",
    )
}

fn bad_request(message: &str) -> ApiError {
    ApiError::with_message(ErrorCode::BadRequest, message)
}

fn size_quota(config: &Config) -> ApiError {
    ApiError::with_message(
        ErrorCode::Quota,
        format!(
            "프로젝트 크기 상한({} MB)을 넘었습니다",
            config.project_max_bytes / 1_000_000
        ),
    )
}

fn count_quota(config: &Config) -> ApiError {
    ApiError::with_message(
        ErrorCode::Quota,
        format!("프로젝트는 {}개까지 올릴 수 있습니다", config.project_limit),
    )
}

fn store_error(err: StoreError) -> ApiError {
    match err {
        StoreError::Quota(m) => ApiError::with_message(ErrorCode::Quota, m),
        StoreError::TooLarge(m) => ApiError::with_message(ErrorCode::TooLarge, m),
        StoreError::Invalid(m) => ApiError::with_message(ErrorCode::InvalidProject, m),
        StoreError::Io(m) => {
            eprintln!("저장소 처리 실패: {m}");
            ApiError::new(ErrorCode::Unavailable)
        }
    }
}

fn io_failure(err: impl std::fmt::Display) -> ApiError {
    eprintln!("파일 처리 실패: {err}");
    ApiError::new(ErrorCode::Unavailable)
}

async fn blocking<T, F>(f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, StoreError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io_failure)?
        .map_err(store_error)
}

pub fn is_project_id(id: &str) -> bool {
    id.len() == 22
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn new_project_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS 난수");
    URL_SAFE_NO_PAD.encode(bytes)
}

fn is_idempotency_key(key: &str) -> bool {
    (22..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn repo_dir(config: &Config, id: &str) -> PathBuf {
    config.data_dir.join("projects").join(format!("{id}.git"))
}

fn tmp_dir(config: &Config) -> PathBuf {
    config.data_dir.join("tmp")
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn idempotency_key(headers: &HeaderMap) -> Result<String, ApiError> {
    header_str(headers, IDEMPOTENCY_KEY)
        .filter(|k| is_idempotency_key(k))
        .map(str::to_string)
        .ok_or_else(|| bad_request("Idempotency-Key가 올바르지 않습니다"))
}

// ===== 권한 =====

/// 요청자 1명의 이 프로젝트 tuple(판정은 요청마다 DB에서 읽는다).
pub(crate) struct Membership {
    pub role: Option<Role>,
    pub grants: Vec<Grant>,
}

fn parse_relation(s: &str) -> Option<Relation> {
    match s {
        "viewer" => Some(Relation::Viewer),
        "editor" => Some(Relation::Editor),
        _ => None,
    }
}

pub(crate) async fn membership(
    pool: &PgPool,
    project_id: &str,
    user_id: i64,
) -> Result<Option<Membership>, ApiError> {
    if !is_project_id(project_id) {
        return Ok(None);
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT object_type, object_path, relation FROM tuples \
         WHERE project_id = $1 AND subject_user_id = $2 ORDER BY id",
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut m = Membership {
        role: None,
        grants: Vec::new(),
    };
    for (object_type, path, relation) in rows {
        let object_type = match object_type.as_str() {
            "project" => {
                m.role = Role::parse(&relation).max(m.role);
                continue;
            }
            "folder" => ObjectType::Folder,
            _ => ObjectType::Doc,
        };
        if let Some(relation) = parse_relation(&relation) {
            m.grants.push(Grant {
                object_type,
                path,
                relation,
            });
        }
    }
    Ok(Some(m))
}

pub(crate) async fn member_or_404(
    state: &AppState,
    id: &str,
    user_id: i64,
) -> Result<Membership, ApiError> {
    membership(&state.pool, id, user_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound))
}

// ===== 목록 =====

#[derive(Serialize)]
struct ProjectItem {
    id: String,
    name: String,
    role: Option<Role>,
    access: &'static str,
}

impl ProjectItem {
    fn new(id: String, name: String, role: Option<Role>) -> Self {
        Self {
            id,
            name,
            role,
            access: if role.is_some() { "full" } else { "partial" },
        }
    }
}

/// GET /api/projects → 200 `[{id,name,role,access}]`. 처리 시작에서 초대를 적용한다.
async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Vec<ProjectItem>>, ApiError> {
    let mut conn = state.pool.acquire().await?;
    apply_invites(&mut conn, user.user_id, &user.email).await?;
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT p.id, p.name, t.object_type, t.relation FROM tuples t \
         JOIN projects p ON p.id = t.project_id \
         WHERE t.subject_user_id = $1 ORDER BY p.created_at, p.id, t.id",
    )
    .bind(user.user_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut items: Vec<ProjectItem> = Vec::new();
    for (id, name, object_type, relation) in rows {
        let role = (object_type == "project")
            .then(|| Role::parse(&relation))
            .flatten();
        match items.last_mut() {
            Some(last) if last.id == id => {
                if role > last.role {
                    *last = ProjectItem::new(id, name, role);
                }
            }
            _ => items.push(ProjectItem::new(id, name, role)),
        }
    }
    Ok(Json(items))
}

// ===== 사전 검사·올리기 =====

#[derive(Serialize)]
struct ExistingProject {
    #[serde(flatten)]
    item: ProjectItem,
    head: String,
}

async fn owner_count(pool: &PgPool, user_id: i64) -> Result<i64, sqlx::Error> {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM tuples WHERE subject_user_id = $1 AND relation = 'owner'",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(n)
}

/// 같은 사용자·같은 키로 이미 만든 프로젝트.
async fn existing_project(
    pool: &PgPool,
    user_id: i64,
    key: &str,
) -> Result<Option<ProjectItem>, ApiError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT id, name FROM projects WHERE created_by = $1 AND idempotency_key = $2",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(pool)
    .await?;
    let Some((id, name)) = row else {
        return Ok(None);
    };
    let Some(m) = membership(pool, &id, user_id).await? else {
        return Ok(None);
    };
    Ok(Some(ProjectItem::new(id, name, m.role)))
}

#[derive(Deserialize)]
struct CheckBody {
    #[serde(rename = "sizeBytes")]
    size_bytes: u64,
}

/// POST /api/projects/check `{sizeBytes}` + `Idempotency-Key` → 204 / 200(같은 키) / 409 `QUOTA` / 400.
async fn check(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    JsonBody(body): JsonBody<CheckBody>,
) -> Result<Response, ApiError> {
    let key = idempotency_key(&headers)?;
    if let Some(item) = existing_project(&state.pool, user.user_id, &key).await? {
        let dir = repo_dir(&state.config, &item.id);
        let head = blocking(move || store::head_of(&store::open_bare(&dir)?)).await?;
        let body = ExistingProject {
            item,
            head: head.to_string(),
        };
        return Ok((StatusCode::OK, Json(body)).into_response());
    }
    let config = &state.config;
    if owner_count(&state.pool, user.user_id).await? >= i64::from(config.project_limit) {
        return Err(count_quota(config));
    }
    if body.size_bytes > config.project_max_bytes {
        return Err(size_quota(config));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

struct UploadHeaders {
    head: Oid,
    key: String,
}

fn upload_headers(headers: &HeaderMap) -> Result<UploadHeaders, ApiError> {
    let octet = header_str(headers, header::CONTENT_TYPE.as_str())
        .and_then(|v| v.split(';').next())
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/octet-stream"));
    if !octet {
        return Err(bad_request(
            "Content-Type은 application/octet-stream이어야 합니다",
        ));
    }
    let head = header_str(headers, SPEC_HEAD)
        .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|h| Oid::from_str(h).ok())
        .ok_or_else(|| bad_request("X-Spec-Head가 올바르지 않습니다"))?;
    let key = idempotency_key(headers)?;
    Ok(UploadHeaders { head, key })
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    header_str(headers, header::CONTENT_LENGTH.as_str()).and_then(|v| v.trim().parse().ok())
}

fn created(item: ProjectItem) -> Response {
    (StatusCode::CREATED, Json(item)).into_response()
}

/// 본문을 `{tmp}/*.pack`에 받는다. 상한을 넘으면 그 자리에서 멈춘다.
async fn receive_body(
    body: Body,
    tmp: &Path,
    config: &Config,
) -> Result<(tempfile::NamedTempFile, u64), ApiError> {
    tokio::fs::create_dir_all(tmp).await.map_err(io_failure)?;
    let pack = tempfile::Builder::new()
        .suffix(".pack")
        .tempfile_in(tmp)
        .map_err(io_failure)?;
    let mut file = tokio::fs::File::from_std(pack.reopen().map_err(io_failure)?);
    let read = async {
        let mut body = body;
        let mut total = 0u64;
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| bad_request("본문을 끝까지 받지 못했습니다"))?;
            if let Ok(data) = frame.into_data() {
                total += data.len() as u64;
                if total > config.project_max_bytes {
                    return Err(size_quota(config));
                }
                file.write_all(&data).await.map_err(io_failure)?;
            }
        }
        file.flush().await.map_err(io_failure)?;
        Ok(total)
    };
    let total = tokio::time::timeout(BODY_READ_TIMEOUT, read)
        .await
        .map_err(|_| bad_request("본문을 10분 안에 다 받지 못했습니다"))??;
    drop(file);
    Ok((pack, total))
}

enum Inserted {
    Done(sqlx::Transaction<'static, sqlx::Postgres>),
    Quota,
    Existing(ProjectItem),
}

async fn insert_project(
    pool: &PgPool,
    config: &Config,
    user_id: i64,
    id: &str,
    name: &str,
    key: &str,
    size: u64,
) -> Result<Inserted, ApiError> {
    let mut tx = pool.begin().await?;
    // Why: 같은 사용자의 올리기를 차례로 세워 동시 요청에도 owner 프로젝트 수가 상한을 넘지 않게 한다.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    let (owned,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM tuples WHERE subject_user_id = $1 AND relation = 'owner'",
    )
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    if owned >= i64::from(config.project_limit) {
        return Ok(Inserted::Quota);
    }
    let same_key: Option<(String, String)> = sqlx::query_as(
        "SELECT id, name FROM projects WHERE created_by = $1 AND idempotency_key = $2",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((existing_id, existing_name)) = same_key {
        return Ok(Inserted::Existing(ProjectItem::new(
            existing_id,
            existing_name,
            Some(Role::Owner),
        )));
    }
    sqlx::query(
        "INSERT INTO projects (id, name, created_by, idempotency_key, size_bytes) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(name)
    .bind(user_id)
    .bind(key)
    .bind(i64::try_from(size).unwrap_or(i64::MAX))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO tuples (project_id, object_type, object_path, relation, subject_user_id) \
         VALUES ($1, 'project', '', 'owner', $2)",
    )
    .bind(id)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    Ok(Inserted::Done(tx))
}

async fn remove_repo(dir: &Path) {
    if let Err(err) = tokio::fs::remove_dir_all(dir).await {
        eprintln!("저장소 폴더를 지우지 못했습니다({}): {err}", dir.display());
    }
}

/// POST /api/projects (본문 = pack) → 201 / 400 / 409 / 413 / 503.
async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let config = state.config.clone();
    let UploadHeaders { head, key } = upload_headers(&headers)?;
    // Why: 응답을 잃은 뒤 재시도하면 같은 프로젝트를 돌려준다(본문은 읽지 않음).
    if let Some(item) = existing_project(&state.pool, user.user_id, &key).await? {
        return Ok(created(item));
    }
    if owner_count(&state.pool, user.user_id).await? >= i64::from(config.project_limit) {
        return Err(count_quota(&config));
    }
    let Some(_slot) = state.transfers.try_upload(user.user_id) else {
        return Err(busy());
    };
    if content_length(&headers).is_some_and(|n| n > config.project_max_bytes) {
        return Err(size_quota(&config));
    }

    let tmp = tmp_dir(&config);
    let (pack, size) = receive_body(body, &tmp, &config).await?;
    let limits = PackLimits {
        object_max_bytes: config.object_max_bytes,
        total_max_bytes: config.project_max_bytes.saturating_mul(2),
    };
    let doc_max = config.doc_max_bytes;
    let tree_max = config.tree_max_entries;
    let max_objects = config.pack_max_objects;
    let (repo, project_config) = blocking(move || {
        store::precheck_pack_with(std::fs::File::open(pack.path())?, limits, max_objects)?;
        let prepared = store::prepare_repo(&tmp, pack.path(), head, doc_max, tree_max)?;
        drop(pack);
        Ok(prepared)
    })
    .await?;

    let id = new_project_id();
    let final_dir = repo_dir(&config, &id);
    let staged = repo.keep();
    let moved = async {
        tokio::fs::create_dir_all(config.data_dir.join("projects")).await?;
        tokio::fs::rename(&staged, &final_dir).await
    };
    if let Err(err) = moved.await {
        remove_repo(&staged).await;
        return Err(io_failure(err));
    }

    let inserted = insert_project(
        &state.pool,
        &config,
        user.user_id,
        &id,
        &project_config.name,
        &key,
        size,
    )
    .await;
    match inserted {
        Ok(Inserted::Done(tx)) => match tx.commit().await {
            Ok(()) => Ok(created(ProjectItem::new(
                id,
                project_config.name,
                Some(Role::Owner),
            ))),
            Err(err) => {
                // Why: COMMIT 결과를 알 수 없으므로 저장소를 지우지 않는다. 행이 없으면 시작 때 orphans로 옮긴다.
                eprintln!("프로젝트 {id} COMMIT 결과 불명: {err}");
                Err(ApiError::new(ErrorCode::Unavailable))
            }
        },
        Ok(Inserted::Quota) => {
            remove_repo(&final_dir).await;
            Err(count_quota(&config))
        }
        Ok(Inserted::Existing(item)) => {
            remove_repo(&final_dir).await;
            Ok(created(item))
        }
        Err(err) => {
            remove_repo(&final_dir).await;
            Err(err)
        }
    }
}

// ===== 권한·받기 =====

#[derive(Serialize)]
struct AccessBody {
    role: Option<Role>,
    grants: Vec<Grant>,
}

/// GET /api/projects/{id}/access → 200 `{role, grants}` (내 것만) / 404.
async fn access(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<AccessBody>, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    Ok(Json(AccessBody {
        role: m.role,
        grants: m.grants,
    }))
}

fn file_response(
    file: std::fs::File,
    content_type: &'static str,
    head: Option<Oid>,
) -> Result<Response, ApiError> {
    let len = file.metadata().map_err(io_failure)?.len();
    let stream = ReaderStream::new(tokio::fs::File::from_std(file));
    let mut resp = Response::new(Body::from_stream(stream));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    if let Some(head) = head
        && let Ok(v) = HeaderValue::from_str(&head.to_string())
    {
        headers.insert(SPEC_HEAD, v);
    }
    Ok(resp)
}

/// GET /api/projects/{id}/pack → 200 octet-stream + `X-Spec-Head` / 403 / 404 / 503.
async fn pack(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Response, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    if m.role.is_none() {
        return Err(ApiError::with_message(
            ErrorCode::Forbidden,
            "프로젝트 전체 권한이 있어야 이력을 받을 수 있습니다",
        ));
    }
    let _permit = state.transfers.try_download()?;
    let dir = repo_dir(&state.config, &id);
    let tmp = tmp_dir(&state.config);
    let (head, file) = blocking(move || {
        let (head, path) = store::cached_pack(&dir, &tmp)?;
        Ok((head, std::fs::File::open(path)?))
    })
    .await?;
    file_response(file, "application/octet-stream", Some(head))
}

/// GET /api/projects/{id}/files → 200 `{head, config, files}` / 404 / 503.
async fn files(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Response, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    let _permit = state.transfers.try_download()?;
    let dir = repo_dir(&state.config, &id);
    let tmp = tmp_dir(&state.config);
    let tree_max = state.config.tree_max_entries;
    let file = blocking(move || {
        std::fs::create_dir_all(&tmp)?;
        // Why: 응답 전체를 메모리에 두지 않으려고 이름 없는 임시 파일에 쓴 뒤 흘려보낸다(닫으면 사라짐).
        let mut file = tempfile::tempfile_in(&tmp)?;
        {
            let mut out = BufWriter::new(&mut file);
            store::write_files_json(&dir, m.role, &m.grants, tree_max, &mut out)?;
        }
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    })
    .await?;
    file_response(file, "application/json", None)
}

// ===== 시작 때 정리 =====

fn clear_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn repo_ids_on_disk(projects: &Path) -> std::io::Result<Vec<String>> {
    let mut ids = Vec::new();
    let entries = match std::fs::read_dir(projects) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ids),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.strip_suffix(".git")
            && is_project_id(id)
        {
            ids.push(id.to_string());
        }
    }
    Ok(ids)
}

/// 서버 시작 때: `{data_dir}/tmp`를 비우고, DB 행이 없는 `projects/*.git`을 `orphans/{id}-{시각}`으로 옮긴다.
/// 고아 수가 DB 행 수보다 많으면(행 0개 포함) 옮기지 않고 로그만 남긴다.
pub async fn sweep_data_dir(pool: &PgPool, data_dir: &Path) -> std::io::Result<()> {
    clear_dir(&data_dir.join("tmp"))?;
    sweep_repos(pool, data_dir).await?;
    sweep_work(data_dir)
}

/// 저장소가 없는 작업 폴더(`work/{id}`)를 지운다. 작업 폴더는 다음 쓰기 때 다시 만든다.
fn sweep_work(data_dir: &Path) -> std::io::Result<()> {
    let work = data_dir.join("work");
    let entries = match std::fs::read_dir(&work) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let projects = data_dir.join("projects");
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if projects.join(format!("{name}.git")).is_dir() {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        println!("저장소가 없는 작업 폴더를 지웠습니다: {}", path.display());
    }
    Ok(())
}

async fn sweep_repos(pool: &PgPool, data_dir: &Path) -> std::io::Result<()> {
    let projects = data_dir.join("projects");
    let on_disk = repo_ids_on_disk(&projects)?;
    if on_disk.is_empty() {
        return Ok(());
    }
    let rows: Vec<(String,)> = sqlx::query_as("SELECT id FROM projects")
        .fetch_all(pool)
        .await
        .map_err(std::io::Error::other)?;
    let known: HashSet<String> = rows.into_iter().map(|(id,)| id).collect();
    let orphans: Vec<&String> = on_disk.iter().filter(|id| !known.contains(*id)).collect();
    if orphans.is_empty() {
        return Ok(());
    }
    // Why: DB를 잘못 가리키면 모든 저장소가 고아로 보인다. 그때 옮기면 복구가 번거로우므로 로그만 남긴다.
    if orphans.len() > known.len() {
        eprintln!(
            "DB 행이 없는 저장소 {}개가 DB 행 수({})보다 많아 옮기지 않습니다. DATABASE_URL을 확인하십시오",
            orphans.len(),
            known.len()
        );
        return Ok(());
    }
    let orphan_dir = data_dir.join("orphans");
    std::fs::create_dir_all(&orphan_dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for id in orphans {
        let target = orphan_dir.join(format!("{id}-{stamp}"));
        std::fs::rename(projects.join(format!("{id}.git")), &target)?;
        println!("DB 행이 없는 저장소를 옮겼습니다: {}", target.display());
    }
    Ok(())
}
