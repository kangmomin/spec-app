use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use git2::Oid;
use serde::{Deserialize, Serialize};
use spec_core::access::Role;
use spec_core::collab::codes::is_valid_doc_id;
use spec_core::docs::frontmatter;
use spec_core::relpath::RelPath;
use sqlx::PgPool;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::AppState;
use crate::error::{ApiError, ErrorCode, JsonBody, internal};
use crate::limit::ClientKey;
use crate::manifest::{DocEntry, EntryKind, HeadIndex};
use crate::projects::{membership, repo_dir};
use crate::session::{CurrentUser, hash_token, new_token};
use crate::store::{self, StoreError};

const TOKEN_LEN: usize = 43;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/links", get(list).post(create))
        .route("/projects/{id}/links/{link_id}", delete(revoke))
        .route("/s/{token}", get(share))
        .route("/s/{token}/docs/{doc_id}", get(share_doc))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    Folder,
    Doc,
}

impl LinkKind {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "folder" => Some(Self::Folder),
            "doc" => Some(Self::Doc),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Doc => "doc",
        }
    }
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound)
}

#[derive(Serialize)]
struct Target {
    #[serde(rename = "type")]
    object_type: String,
    path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    id: String,
    target: Target,
    created_at: String,
    expires_at: Option<String>,
    expired: bool,
}

#[derive(Serialize)]
struct Created {
    link: Link,
    url: String,
}

type LinkRow = (i64, String, String, String, Option<String>, bool);

fn link_of((id, object_type, path, created_at, expires_at, expired): LinkRow) -> Link {
    Link {
        id: id.to_string(),
        target: Target { object_type, path },
        created_at,
        expires_at,
        expired,
    }
}

async fn links_of(pool: &PgPool, project_id: &str) -> Result<Vec<Link>, ApiError> {
    let rows: Vec<LinkRow> = sqlx::query_as(
        "SELECT id, object_type, object_path, \
                to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
                to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
                COALESCE(expires_at <= now(), false) \
         FROM links WHERE project_id = $1 ORDER BY id",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(link_of).collect())
}

async fn require_owner(pool: &PgPool, project_id: &str, user_id: i64) -> Result<(), ApiError> {
    match membership(pool, project_id, user_id).await? {
        None => Err(not_found()),
        Some(m) if m.role == Some(Role::Owner) => Ok(()),
        Some(_) => Err(ApiError::new(ErrorCode::Forbidden)),
    }
}

async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Vec<Link>>, ApiError> {
    require_owner(&state.pool, &id, user.user_id).await?;
    Ok(Json(links_of(&state.pool, &id).await?))
}

#[derive(Deserialize)]
struct TargetIn {
    #[serde(rename = "type")]
    object_type: String,
    path: String,
}

#[derive(Deserialize)]
struct CreateBody {
    target: TargetIn,
    expires: String,
}

fn expiry_days(s: &str) -> Option<Option<i32>> {
    match s {
        "7d" => Some(Some(7)),
        "30d" => Some(Some(30)),
        "never" => Some(None),
        _ => None,
    }
}

async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
    body: Result<JsonBody<CreateBody>, ApiError>,
) -> Result<Response, ApiError> {
    require_owner(&state.pool, &id, user.user_id).await?;
    let JsonBody(body) = body?;
    let bad = || ApiError::new(ErrorCode::BadRequest);
    let kind = LinkKind::parse(&body.target.object_type).ok_or_else(bad)?;
    let path = body.target.path;
    RelPath::parse_non_empty(&path).map_err(|_| bad())?;
    let days = expiry_days(&body.expires).ok_or_else(bad)?;

    let index = state.heads.get(&state.config, &id).await?;
    if scope(&index, kind, &path).is_none() {
        return Err(not_found());
    }

    let token = new_token();
    let mut tx = state.pool.begin().await?;
    // Why: 같은 프로젝트의 동시 만들기가 count와 INSERT 사이에 끼어들어 상한을 넘지 않게 한다.
    let locked: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM projects WHERE id = $1 FOR UPDATE")
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Err(not_found());
    }
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM links WHERE project_id = $1")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
    let max = state.config.link_max_per_project;
    if count >= i64::from(max) {
        return Err(ApiError::with_message(
            ErrorCode::Quota,
            format!("공유 링크는 프로젝트마다 {max}개까지 만들 수 있습니다"),
        ));
    }
    let row: LinkRow = sqlx::query_as(
        "INSERT INTO links (project_id, token_hash, object_type, object_path, created_by, expires_at) \
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(days => $6::int)) \
         RETURNING id, object_type, object_path, \
                to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
                to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
                COALESCE(expires_at <= now(), false)",
    )
    .bind(&id)
    .bind(hash_token(&token).as_slice())
    .bind(kind.as_str())
    .bind(&path)
    .bind(user.user_id)
    .bind(days)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let created = Created {
        link: link_of(row),
        url: format!("{}/s/{token}", state.config.public_url),
    };
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn revoke(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath((id, link_id)): UrlPath<(String, String)>,
) -> Result<Json<Vec<Link>>, ApiError> {
    require_owner(&state.pool, &id, user.user_id).await?;
    let link_id: i64 = link_id.parse().map_err(|_| not_found())?;
    let done = sqlx::query("DELETE FROM links WHERE id = $1 AND project_id = $2")
        .bind(link_id)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if done.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(Json(links_of(&state.pool, &id).await?))
}

fn shareable(index: &HeadIndex) -> impl Iterator<Item = &DocEntry> {
    index.docs().filter(|d| is_valid_doc_id(&d.doc_id))
}

fn scope<'a>(index: &'a HeadIndex, kind: LinkKind, path: &str) -> Option<Vec<&'a DocEntry>> {
    match kind {
        LinkKind::Doc => shareable(index).find(|d| d.rel == path).map(|d| vec![d]),
        LinkKind::Folder => {
            let dir = index.entry(&index.repo_path(path))?;
            if dir.kind != EntryKind::Dir {
                return None;
            }
            let prefix = format!("{path}/");
            let mut docs: Vec<&DocEntry> = shareable(index)
                .filter(|d| d.rel.starts_with(&prefix))
                .collect();
            docs.sort_by(|a, b| a.rel.cmp(&b.rel));
            Some(docs)
        }
    }
}

fn relative<'a>(kind: LinkKind, target: &str, rel: &'a str) -> &'a str {
    match kind {
        LinkKind::Doc => last_name(rel),
        LinkKind::Folder => rel
            .strip_prefix(target)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(rel),
    }
}

fn last_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_token(token: &str) -> bool {
    token.len() == TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

struct Resolved {
    project_id: String,
    project_name: String,
    kind: LinkKind,
    path: String,
    index: Arc<HeadIndex>,
}

async fn resolve(state: &AppState, key: IpAddr, token: &str) -> Result<Resolved, ApiError> {
    if state.link_limiter.blocked(key, Instant::now()) {
        return Err(ApiError::new(ErrorCode::RateLimited));
    }
    let row: Option<(String, String, String, String)> = if is_token(token) {
        sqlx::query_as(
            "SELECT l.project_id, l.object_type, l.object_path, p.name \
             FROM links l JOIN projects p ON p.id = l.project_id \
             WHERE l.token_hash = $1 AND (l.expires_at IS NULL OR l.expires_at > now())",
        )
        .bind(hash_token(token).as_slice())
        .fetch_optional(&state.pool)
        .await?
    } else {
        None
    };
    let Some((project_id, object_type, path, project_name)) = row else {
        state.link_limiter.record(key, Instant::now());
        return Err(not_found());
    };
    let kind = LinkKind::parse(&object_type).ok_or_else(not_found)?;
    let index = state.heads.get(&state.config, &project_id).await?;
    Ok(Resolved {
        project_id,
        project_name,
        kind,
        path,
        index,
    })
}

async fn read_head(
    state: &AppState,
    link: &Resolved,
    blob: Option<Oid>,
) -> Result<(String, Option<Vec<u8>>), ApiError> {
    let dir: PathBuf = repo_dir(&state.config, &link.project_id);
    let head = link.index.head;
    let read = tokio::task::spawn_blocking(move || -> Result<_, StoreError> {
        let repo = store::open_bare(&dir)?;
        let seconds = repo
            .find_commit(head)
            .map_err(store::io_error)?
            .time()
            .seconds();
        let content = match blob {
            Some(oid) => Some(
                repo.find_blob(oid)
                    .map_err(store::io_error)?
                    .content()
                    .to_vec(),
            ),
            None => None,
        };
        Ok((seconds, content))
    })
    .await
    .map_err(|e| internal("링크 읽기 작업 실패", e))?
    .map_err(|e| internal("링크 읽기 실패", format!("{e:?}")))?;
    let (seconds, content) = read;
    let recorded_at = OffsetDateTime::from_unix_timestamp(seconds)
        .map_err(|e| internal("commit 시각 변환 실패", e))?
        .format(&Rfc3339)
        .map_err(|e| internal("commit 시각 변환 실패", e))?;
    Ok((recorded_at, content))
}

#[derive(Serialize)]
struct ShareTarget {
    #[serde(rename = "type")]
    object_type: &'static str,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareDoc {
    doc_id: String,
    path: String,
    title: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareBody {
    project_name: String,
    target: ShareTarget,
    recorded_at: String,
    docs: Vec<ShareDoc>,
}

async fn share(
    State(state): State<AppState>,
    ClientKey(key): ClientKey,
    UrlPath(token): UrlPath<String>,
) -> Result<Json<ShareBody>, ApiError> {
    let link = resolve(&state, key, &token).await?;
    let docs = scope(&link.index, link.kind, &link.path)
        .ok_or_else(not_found)?
        .into_iter()
        .map(|d| ShareDoc {
            doc_id: d.doc_id.clone(),
            path: relative(link.kind, &link.path, &d.rel).to_string(),
            title: d.title.clone(),
        })
        .collect();
    let (recorded_at, _) = read_head(&state, &link, None).await?;
    Ok(Json(ShareBody {
        project_name: link.project_name.clone(),
        target: ShareTarget {
            object_type: link.kind.as_str(),
            name: last_name(&link.path).to_string(),
        },
        recorded_at,
        docs,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareDocBody {
    doc_id: String,
    path: String,
    title: String,
    status: &'static str,
    version: Option<String>,
    body: String,
    recorded_at: String,
}

async fn share_doc(
    State(state): State<AppState>,
    ClientKey(key): ClientKey,
    UrlPath((token, doc_id)): UrlPath<(String, String)>,
) -> Result<Json<ShareDocBody>, ApiError> {
    let link = resolve(&state, key, &token).await?;
    let docs = scope(&link.index, link.kind, &link.path).ok_or_else(not_found)?;
    let doc = docs
        .into_iter()
        .find(|d| d.doc_id == doc_id)
        .ok_or_else(not_found)?;
    let path = relative(link.kind, &link.path, &doc.rel).to_string();
    let (recorded_at, content) = read_head(&state, &link, Some(doc.oid)).await?;
    let content = content.unwrap_or_default();
    let parsed = frontmatter::parse(&content).map_err(|_| not_found())?;
    let version = Some(parsed.meta.version).filter(|v| !v.is_empty());
    Ok(Json(ShareDocBody {
        doc_id: doc.doc_id.clone(),
        path,
        title: parsed.meta.title,
        status: parsed.meta.status.as_str(),
        version,
        body: parsed.body.to_string(),
        recorded_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_format_is_43_base64url_chars() {
        assert!(is_token(&new_token()));
        assert!(is_token(&"A".repeat(43)));
        assert!(!is_token(&"A".repeat(42)));
        assert!(!is_token(&"A".repeat(44)));
        assert!(!is_token(&format!("{}+", "A".repeat(42))));
        assert!(!is_token(&format!("{}=", "A".repeat(42))));
    }

    #[test]
    fn expiry_values_are_fixed() {
        assert_eq!(expiry_days("7d"), Some(Some(7)));
        assert_eq!(expiry_days("30d"), Some(Some(30)));
        assert_eq!(expiry_days("never"), Some(None));
        for bad in ["", "1d", "7D", "Never", "7"] {
            assert_eq!(expiry_days(bad), None, "{bad}");
        }
    }

    #[test]
    fn relative_path_hides_folders_above_target() {
        assert_eq!(
            relative(LinkKind::Doc, "결제/환불.md", "결제/환불.md"),
            "환불.md"
        );
        assert_eq!(
            relative(LinkKind::Folder, "결제", "결제/세부/부분.md"),
            "세부/부분.md"
        );
        assert_eq!(relative(LinkKind::Folder, "a/b", "a/b/c.md"), "c.md");
    }
}
