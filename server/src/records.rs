//! 서버 기록: `POST /records`(수동), `GET /status`, 그리고 자동 기록과 같이 쓰는 스냅숏·변환·기록 상태 갱신.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use spec_core::access::{Access, access};
use spec_core::author::Author;
use spec_core::collab::{self, codes, ydoc};
use spec_core::docs::{EditableMeta, frontmatter};
use spec_core::vcs::record::record_changes;
use spec_core::{AppError, ErrorCode as CoreCode};
use sqlx::{Postgres, Transaction};

use crate::AppState;
use crate::error::{ApiError, ErrorCode, JsonBody, core_error, internal};
use crate::manifest::DocEntry;
use crate::projects::{Membership, member_or_404};
use crate::session::CurrentUser;
use crate::store;
use crate::worktree::{WriteSession, after_commit, detached};

/// 기록 사유 글자 수 상한.
pub const REASON_MAX_CHARS: usize = 1000;
/// 서버가 받은 Y meta 글자 값 1개의 글자 수 상한.
pub const META_TEXT_MAX_CHARS: usize = 1000;
/// 서버가 받은 Y meta 목록 1개의 항목 수 상한.
pub const META_LIST_MAX_ITEMS: usize = 100;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/records", post(record))
        .route("/projects/{id}/status", get(status))
}

/// commit 작성자: 이름에서 `<`, `>`, 줄바꿈을 빼고, 비면 이메일 앞부분.
pub(crate) fn author_of(name: &str, email: &str) -> Result<Author, ApiError> {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | '\r' | '\n'))
        .collect();
    let cleaned = cleaned.trim();
    let name = if cleaned.is_empty() {
        email.split('@').next().unwrap_or_default()
    } else {
        cleaned
    };
    Author::normalized(name, email)
        .map_err(|e| internal("작성자 정보가 올바르지 않습니다", e.message))
}

/// 사유에서 `Co-authored-by:` 줄을 빼고 앞뒤 공백을 지운다.
pub(crate) fn clean_reason(raw: &str) -> Result<String, ApiError> {
    let kept: Vec<&str> = raw
        .lines()
        .filter(|line| {
            !line
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("co-authored-by:")
        })
        .collect();
    let reason = kept.join("\n").trim().to_string();
    if reason.is_empty() {
        return Err(ApiError::new(ErrorCode::ReasonEmpty));
    }
    if reason.chars().count() > REASON_MAX_CHARS {
        return Err(ApiError::with_message(
            ErrorCode::InvalidInput,
            format!("변경 사유는 {REASON_MAX_CHARS}자까지 쓸 수 있습니다"),
        ));
    }
    Ok(reason)
}

// ===== 스냅숏·변환 =====

/// 기록 대상 문서 1개의 상태 사본(방이 메모리에 있으면 방 잠금 아래, 없으면 DB).
pub(crate) struct Snap {
    pub state: Vec<u8>,
    pub edit_seq: i64,
    pub recorded_seq: i64,
    pub editors: Vec<(i64, i64)>,
    pub last_editor_id: Option<i64>,
    pub last_edit_at: Option<f64>,
}

impl Snap {
    pub fn dirty(&self) -> bool {
        self.edit_seq > self.recorded_seq
    }
}

type SnapRow = (Vec<u8>, i64, i64, String, Option<i64>, Option<f64>);

pub(crate) async fn snapshot(
    state: &AppState,
    project_id: &str,
    doc_id: &str,
) -> Result<Option<Snap>, ApiError> {
    if let Some(r) = state.hub.loaded_room(project_id, doc_id) {
        // Why: 기록 결과보다 DB 상태가 뒤처지지 않게 기록 전에 저장을 먼저 한다.
        state.hub.save_room(&r).await;
        let snap = tokio::task::spawn_blocking(move || r.snapshot())
            .await
            .map_err(|e| internal("기록용 상태 사본 실패", e))?;
        return Ok(snap.map(|s| Snap {
            state: s.state,
            edit_seq: s.edit_seq,
            recorded_seq: s.recorded_seq,
            editors: s.editors,
            last_editor_id: s.last_editor_id,
            last_edit_at: s.last_edit_at,
        }));
    }
    let row: Option<SnapRow> = sqlx::query_as(
        "SELECT state, edit_seq, recorded_seq, editors::text, last_editor_id, \
                extract(epoch FROM last_edit_at)::float8 \
         FROM doc_states WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(project_id)
    .bind(doc_id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(row.map(
        |(state, edit_seq, recorded_seq, editors, last_editor_id, last_edit_at)| {
            let editors: Vec<[i64; 2]> = serde_json::from_str(&editors).unwrap_or_default();
            Snap {
                state,
                edit_seq,
                recorded_seq,
                editors: editors.into_iter().map(|[u, s]| (u, s)).collect(),
                last_editor_id,
                last_edit_at,
            }
        },
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Skip {
    TooLarge,
    Unsupported,
}

impl Skip {
    pub fn code(self) -> &'static str {
        match self {
            Skip::TooLarge => codes::TOO_LARGE,
            Skip::Unsupported => codes::UNSUPPORTED,
        }
    }
}

pub(crate) fn text_ok(s: &str) -> bool {
    s.chars().count() <= META_TEXT_MAX_CHARS
}

pub(crate) fn list_ok(items: &[String]) -> bool {
    items.len() <= META_LIST_MAX_ITEMS && items.iter().all(|s| text_ok(s))
}

/// 받은 meta 값의 길이를 본다. 틀린 항목은 HEAD 값을 쓰고 로그를 남긴다.
fn bounded_meta(
    meta: EditableMeta,
    head: &EditableMeta,
    invalid: &[&str],
    doc: &str,
) -> EditableMeta {
    let mut bad: Vec<&str> = invalid.to_vec();
    let mut out = meta;
    if !text_ok(&out.version) {
        out.version = head.version.clone();
        bad.push(ydoc::META_VERSION);
    }
    for (key, value, fallback) in [
        (ydoc::META_FEATURES, &mut out.features, &head.features),
        (ydoc::META_RELATED, &mut out.related, &head.related),
        (ydoc::META_QA, &mut out.qa, &head.qa),
    ] {
        if !list_ok(value) {
            *value = fallback.clone();
            bad.push(key);
        }
    }
    if !bad.is_empty() {
        eprintln!("문서 {doc}: 형식이 틀린 속성 값은 기록 전 값을 씁니다: {bad:?}");
    }
    out
}

/// Y 상태 → 파일 바이트(HEAD 파일의 front matter 원문을 되도록 보존).
pub(crate) fn render(head: &[u8], state: &[u8], doc_max: u64, doc: &str) -> Result<Vec<u8>, Skip> {
    let ydoc = ydoc::doc_from_update(state).map_err(|e| {
        eprintln!("문서 {doc}: 상태를 읽지 못했습니다: {e}");
        Skip::Unsupported
    })?;
    render_ydoc(head, &ydoc, doc_max, doc)
}

pub(crate) fn render_ydoc(
    head: &[u8],
    ydoc: &yrs::Doc,
    doc_max: u64,
    doc: &str,
) -> Result<Vec<u8>, Skip> {
    let parsed = frontmatter::parse(head).map_err(|e| {
        eprintln!("문서 {doc}: 기록 전 파일의 속성을 읽지 못했습니다: {e}");
        Skip::Unsupported
    })?;
    let fallback = EditableMeta::from(&parsed.meta);
    let read = ydoc::read_meta(ydoc, &fallback);
    let meta = bounded_meta(read.meta, &fallback, &read.invalid, doc);
    let body = collab::to_markdown(ydoc);
    let bytes = frontmatter::render_doc(head, &meta, &body).map_err(|e| {
        eprintln!("문서 {doc}: 파일을 만들지 못했습니다: {}", e.message);
        Skip::Unsupported
    })?;
    if bytes.len() as u64 > doc_max {
        return Err(Skip::TooLarge);
    }
    Ok(bytes)
}

pub(crate) struct Rendered {
    pub doc_id: String,
    /// 저장소 기준 경로.
    pub path: String,
    pub bytes: Vec<u8>,
    pub snap_seq: i64,
}

/// HEAD 파일을 읽어 변환한다(blocking). 반환: (변환한 것, 뺀 것(경로, 이유)).
pub(crate) async fn render_all(
    state: &AppState,
    project_id: &str,
    jobs: Vec<(DocEntry, Snap)>,
) -> Result<(Vec<Rendered>, Vec<(String, Skip)>), ApiError> {
    let dir = crate::projects::repo_dir(&state.config, project_id);
    let doc_max = state.config.doc_max_bytes;
    tokio::task::spawn_blocking(move || {
        let repo = store::open_bare(&dir).map_err(|e| format!("{e:?}"))?;
        let mut done = Vec::new();
        let mut skipped = Vec::new();
        for (doc, snap) in jobs {
            let blob = repo.find_blob(doc.oid).map_err(|e| e.to_string())?;
            match render(blob.content(), &snap.state, doc_max, &doc.doc_id) {
                Ok(bytes) => done.push(Rendered {
                    doc_id: doc.doc_id,
                    path: doc.path,
                    bytes,
                    snap_seq: snap.edit_seq,
                }),
                Err(skip) => skipped.push((doc.path, skip)),
            }
        }
        Ok::<_, String>((done, skipped))
    })
    .await
    .map_err(|e| internal("기록 변환 작업 실패", e))?
    .map_err(|e| internal("기록 변환 실패", e))
}

pub(crate) enum Outcome {
    Committed(usize),
    NoChanges,
}

/// 작업 폴더에 파일을 쓰고 commit한다.
pub(crate) async fn commit_files(
    session: &WriteSession,
    files: Vec<(String, Vec<u8>)>,
    message: String,
    author: Author,
) -> Result<Outcome, ApiError> {
    let work: PathBuf = session.work_dir().to_path_buf();
    session
        .git(move |ctx| {
            for (path, bytes) in &files {
                std::fs::write(work.join(path), bytes)
                    .map_err(|e| internal("기록 파일 쓰기 실패", e))?;
            }
            match record_changes(ctx, &message, Some(&author)) {
                Ok(info) => Ok(Outcome::Committed(info.file_count)),
                Err(AppError {
                    code: CoreCode::NoChanges,
                    ..
                }) => Ok(Outcome::NoChanges),
                Err(e) => Err(core_error(e)),
            }
        })
        .await
}

/// 기록이 끝났다(DB): `recorded_seq = GREATEST(기존, snap)`, `last_seq ≤ snap`인 편집자 제거, 실패 표시 지움.
pub(crate) async fn mark_recorded_db(
    tx: &mut Transaction<'static, Postgres>,
    project_id: &str,
    doc_id: &str,
    snap_seq: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE doc_states SET recorded_seq = GREATEST(recorded_seq, $3), \
           editors = COALESCE((SELECT jsonb_agg(e) FROM jsonb_array_elements(doc_states.editors) e \
                               WHERE (e->>1)::bigint > GREATEST(doc_states.recorded_seq, $3)), '[]'::jsonb), \
           record_error_at = NULL \
         WHERE project_id = $1 AND doc_id = $2",
    )
    .bind(project_id)
    .bind(doc_id)
    .bind(snap_seq)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// 기록이 끝났다(메모리 방).
pub(crate) fn mark_recorded_mem(state: &AppState, project_id: &str, doc_id: &str, snap_seq: i64) {
    if let Some(r) = state.hub.loaded_room(project_id, doc_id) {
        r.mark_recorded(snap_seq);
    }
}

/// 저장 안 된 변경이 있는 docId(메모리 방이 DB보다 먼저).
pub(crate) async fn dirty_ids(
    state: &AppState,
    project_id: &str,
) -> Result<HashSet<String>, ApiError> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT doc_id FROM doc_states WHERE project_id = $1 AND edit_seq > recorded_seq",
    )
    .bind(project_id)
    .fetch_all(&state.pool)
    .await?;
    let mut ids: HashSet<String> = rows.into_iter().map(|(id,)| id).collect();
    for r in state.hub.project_rooms(project_id) {
        let info = r.dirty_info();
        if info.edit_seq > info.recorded_seq {
            ids.insert(r.doc_id.clone());
        } else {
            ids.remove(&r.doc_id);
        }
    }
    Ok(ids)
}

// ===== 끝점 =====

#[derive(Serialize)]
struct ChangedDoc {
    path: String,
    title: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusBody {
    has_changes: bool,
    changed_docs: Vec<ChangedDoc>,
}

/// GET → 200 `{hasChanges, changedDocs:[{path, title}]}` — 내가 Edit할 수 있는 저장 안 된 문서.
async fn status(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<StatusBody>, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    let index = state.heads.get(&state.config, &id).await?;
    let dirty = dirty_ids(&state, &id).await?;
    let mut changed: Vec<ChangedDoc> = dirty
        .iter()
        .filter_map(|doc_id| index.find_doc(doc_id))
        .filter(|d| access(m.role, &m.grants, &d.rel) >= Access::Edit)
        .map(|d| ChangedDoc {
            path: d.path.clone(),
            title: d.title.clone(),
        })
        .collect();
    changed.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Json(StatusBody {
        has_changes: !changed.is_empty(),
        changed_docs: changed,
    }))
}

#[derive(Deserialize)]
struct RecordBody {
    reason: String,
}

#[derive(Serialize)]
pub(crate) struct SkippedDoc {
    path: String,
    code: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordResponse {
    commit_id: String,
    file_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped: Vec<SkippedDoc>,
}

/// POST `{reason}` → 201 `{commitId, fileCount, skipped?}` / 400 / 403 / 404 / 409 / 413 / 503.
async fn record(
    State(state): State<AppState>,
    user: Result<CurrentUser, ApiError>,
    UrlPath(id): UrlPath<String>,
    body: Result<JsonBody<RecordBody>, ApiError>,
) -> Result<Response, ApiError> {
    if !state.config.live_enabled {
        return Err(ApiError::new(ErrorCode::Unavailable));
    }
    let user = user?;
    let m = member_or_404(&state, &id, user.user_id).await?;
    let editable = editable_ids(&state, &id, &m).await?;
    let JsonBody(body) = body?;
    let reason = clean_reason(&body.reason)?;
    let targets = dirty_targets(&state, &id, &editable).await?;
    let author = author_of(&user.name, &user.email)?;

    let body = detached(record_write(state, id, m, targets, reason, author)).await?;
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

pub(crate) async fn editable_ids(
    state: &AppState,
    id: &str,
    m: &Membership,
) -> Result<HashSet<String>, ApiError> {
    let index = state.heads.get(&state.config, id).await?;
    let editable: HashSet<String> = index
        .docs()
        .filter(|d| access(m.role, &m.grants, &d.rel) >= Access::Edit)
        .map(|d| d.doc_id.clone())
        .collect();
    if editable.is_empty() {
        return Err(ApiError::new(ErrorCode::Forbidden));
    }
    Ok(editable)
}

pub(crate) async fn dirty_targets(
    state: &AppState,
    id: &str,
    editable: &HashSet<String>,
) -> Result<BTreeSet<String>, ApiError> {
    let targets: BTreeSet<String> = dirty_ids(state, id)
        .await?
        .into_iter()
        .filter(|d| editable.contains(d))
        .collect();
    if targets.is_empty() {
        return Err(ApiError::new(ErrorCode::NoChanges));
    }
    Ok(targets)
}

/// 쓰기 잠금 아래의 수동 기록(요청과 떼어 실행된다).
pub(crate) async fn record_write(
    state: AppState,
    id: String,
    m: Membership,
    targets: BTreeSet<String>,
    reason: String,
    author: Author,
) -> Result<RecordResponse, ApiError> {
    let mut session = WriteSession::begin(&state, &id).await?;
    let result = record_locked(&state, &mut session, &id, &m, targets, reason, author).await;
    match result {
        Ok(Locked::Empty(err)) => {
            session.finish_without_commit().await?;
            Err(err)
        }
        Ok(Locked::NoChanges(marks)) => {
            session.finish_without_commit().await?;
            for (doc_id, seq) in marks {
                mark_recorded_mem(&state, &id, &doc_id, seq);
            }
            Err(ApiError::new(ErrorCode::NoChanges))
        }
        Ok(Locked::Committed {
            marks,
            file_count,
            skipped,
        }) => {
            let head = session.finish(true).await?;
            for (doc_id, seq) in marks {
                mark_recorded_mem(&state, &id, &doc_id, seq);
            }
            after_commit(&state, &id, head).await;
            Ok(RecordResponse {
                commit_id: head.to_string(),
                file_count,
                skipped,
            })
        }
        Err(e) => {
            session.abort().await;
            Err(e)
        }
    }
}

enum Locked {
    /// 기록할 것이 없음(git·DB 변경 없음).
    Empty(ApiError),
    NoChanges(Vec<(String, i64)>),
    Committed {
        marks: Vec<(String, i64)>,
        file_count: usize,
        skipped: Vec<SkippedDoc>,
    },
}

async fn record_locked(
    state: &AppState,
    session: &mut WriteSession,
    id: &str,
    m: &Membership,
    targets: BTreeSet<String>,
    reason: String,
    author: Author,
) -> Result<Locked, ApiError> {
    let index = state.heads.get(&state.config, id).await?;
    let mut jobs = Vec::new();
    for doc_id in targets {
        let Some(doc) = index.find_doc(&doc_id) else {
            continue;
        };
        if access(m.role, &m.grants, &doc.rel) < Access::Edit {
            continue;
        }
        if let Some(snap) = snapshot(state, id, &doc_id).await?
            && snap.dirty()
        {
            jobs.push((doc.clone(), snap));
        }
    }
    if jobs.is_empty() {
        return Ok(Locked::Empty(ApiError::new(ErrorCode::NoChanges)));
    }
    let (rendered, skipped) = render_all(state, id, jobs).await?;
    let skipped: Vec<SkippedDoc> = skipped
        .into_iter()
        .map(|(path, skip)| SkippedDoc {
            path,
            code: skip.code(),
        })
        .collect();
    if rendered.is_empty() {
        return Ok(Locked::Empty(ApiError::with_message(
            ErrorCode::TooLarge,
            "기록할 문서가 모두 크기 상한을 넘거나 변환할 수 없습니다",
        )));
    }
    let marks: Vec<(String, i64)> = rendered
        .iter()
        .map(|r| (r.doc_id.clone(), r.snap_seq))
        .collect();
    let files = rendered.into_iter().map(|r| (r.path, r.bytes)).collect();
    let outcome = commit_files(session, files, reason, author).await?;
    for (doc_id, seq) in &marks {
        mark_recorded_db(session.tx(), id, doc_id, *seq)
            .await
            .map_err(|e| internal("기록 상태 갱신 실패", e))?;
    }
    Ok(match outcome {
        Outcome::NoChanges => Locked::NoChanges(marks),
        Outcome::Committed(file_count) => Locked::Committed {
            marks,
            file_count,
            skipped,
        },
    })
}

/// 자동 기록용: 사용자 id → (이름, 이메일).
pub(crate) async fn users_by_id(
    state: &AppState,
    ids: &[i64],
) -> Result<HashMap<i64, (String, String)>, ApiError> {
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, name, email FROM users WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(&state.pool)
            .await?;
    Ok(rows.into_iter().map(|(id, n, e)| (id, (n, e))).collect())
}
