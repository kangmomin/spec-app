//! HEAD 기준 `manifest`·`tree`·`files/batch` 끝점과 head별 색인 캐시(경로·blob oid·docId).
//! 색인은 사용자와 무관하게 head마다 1번 만들고, 사용자별로는 거르기만 한다.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use git2::{ObjectType, Oid, Repository};
use serde::{Deserialize, Serialize};
use spec_core::access::{Access, Grant, Role, access};
use spec_core::collab;
use spec_core::collab::codes::is_valid_doc_id;
use spec_core::docs::{DocStatus, frontmatter, is_doc_file_name};
use spec_core::project::{Config as ProjectConfig, SPEC_DIR};
use spec_core::relpath::RelPath;

use crate::AppState;
use crate::config::Config;
use crate::error::{ApiError, ErrorCode, JsonBody, internal};
use crate::projects::{member_or_404, repo_dir};
use crate::session::CurrentUser;
use crate::store::{self, StoreError};

/// `files/batch` 요청 1번의 경로 수 상한.
pub const BATCH_MAX_PATHS: usize = 200;
/// `files/batch` 응답 본문 상한(base64 포함).
pub const BATCH_MAX_BYTES: u64 = 16 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/manifest", get(manifest))
        .route("/projects/{id}/tree", get(tree))
        .route("/projects/{id}/files/batch", post(files_batch))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Doc,
    File,
    Dir,
}

#[derive(Clone, Debug)]
pub struct IndexEntry {
    /// 저장소 기준 경로(`docs/…`).
    pub path: String,
    pub kind: EntryKind,
    pub doc_id: Option<String>,
    pub oid: Oid,
    pub size: u64,
    pub syncable: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct DocEntry {
    pub doc_id: String,
    /// 저장소 기준 경로.
    pub path: String,
    /// 문서 폴더 기준 경로(권한 판정·트리 조작 경로).
    pub rel: String,
    pub oid: Oid,
    pub title: String,
    pub status: DocStatus,
    pub syncable: bool,
}

/// blob 1개를 문서로 읽은 결과. 같은 oid는 다음 head에서 다시 읽지 않는다.
#[derive(Clone, Debug)]
struct DocInfo {
    doc_id: String,
    title: String,
    status: DocStatus,
    body_supported: bool,
}

pub enum DocLookup<'a> {
    Found(&'a DocEntry),
    /// 같은 id 문서가 2개 이상. 값: 그 문서들의 문서 폴더 기준 경로.
    Duplicate(&'a [String]),
    Missing,
}

pub struct HeadIndex {
    pub head: Oid,
    pub commit_seconds: i64,
    pub config: ProjectConfig,
    pub entries: Vec<IndexEntry>,
    /// HEAD 트리 blob 크기 합.
    pub size: u64,
    by_path: HashMap<String, usize>,
    docs: HashMap<String, DocEntry>,
    duplicates: HashMap<String, Vec<String>>,
    parsed: HashMap<Oid, Option<DocInfo>>,
}

impl HeadIndex {
    pub fn doc(&self, doc_id: &str) -> DocLookup<'_> {
        if let Some(rels) = self.duplicates.get(doc_id) {
            return DocLookup::Duplicate(rels);
        }
        match self.docs.get(doc_id) {
            Some(d) => DocLookup::Found(d),
            None => DocLookup::Missing,
        }
    }

    pub fn find_doc(&self, doc_id: &str) -> Option<&DocEntry> {
        match self.doc(doc_id) {
            DocLookup::Found(d) => Some(d),
            _ => None,
        }
    }

    pub fn docs(&self) -> impl Iterator<Item = &DocEntry> {
        self.docs.values()
    }

    // Why: 겹친 id·front matter 오류는 색인에서 이미 빠지므로, 이름으로 열 수 없는 형식의 id만 더 뺀다.
    pub fn listed_docs(&self) -> impl Iterator<Item = &DocEntry> {
        self.docs().filter(|d| is_valid_doc_id(&d.doc_id))
    }

    pub fn doc_title(&self, oid: Oid) -> Option<&str> {
        self.parsed.get(&oid)?.as_ref().map(|i| i.title.as_str())
    }

    pub fn entry(&self, path: &str) -> Option<&IndexEntry> {
        self.by_path.get(path).map(|i| &self.entries[*i])
    }

    /// 문서 폴더 기준 경로 → 저장소 기준 경로.
    pub fn repo_path(&self, rel: &str) -> String {
        match (self.config.docs_root.as_str(), rel) {
            (".", _) => rel.to_string(),
            (root, "") => root.to_string(),
            (root, rel) => format!("{root}/{rel}"),
        }
    }
}

fn read_doc_info(repo: &Repository, oid: Oid) -> Option<DocInfo> {
    let blob = repo.find_blob(oid).ok()?;
    let parsed = frontmatter::parse(blob.content()).ok()?;
    Some(DocInfo {
        body_supported: collab::check(parsed.body).is_ok(),
        doc_id: parsed.meta.id,
        title: parsed.meta.title,
        status: parsed.meta.status,
    })
}

/// head의 트리를 걸어 색인을 만든다. `prev`에서 같은 blob의 문서 판정을 다시 쓴다.
pub fn build_index(
    repo: &Repository,
    head: Oid,
    max_entries: u64,
    prev: Option<&HeadIndex>,
) -> Result<HeadIndex, StoreError> {
    let commit = repo.find_commit(head).map_err(store::io_error)?;
    let commit_seconds = commit.time().seconds();
    let tree = commit.tree().map_err(store::io_error)?;
    let config = store::read_config_at(repo, &tree)?;
    let odb = repo.odb().map_err(store::io_error)?;
    let mut entries = Vec::new();
    let mut parsed: HashMap<Oid, Option<DocInfo>> = HashMap::new();
    let mut size = 0u64;
    let mut seen = 0u64;
    let mut stack: Vec<(String, Oid)> = vec![(String::new(), tree.id())];
    while let Some((dir, id)) = stack.pop() {
        let tree = repo.find_tree(id).map_err(store::io_error)?;
        seen += tree.len() as u64;
        if seen > max_entries {
            return Err(StoreError::Quota(format!(
                "프로젝트의 파일·폴더 수가 상한({max_entries}개)을 넘었습니다"
            )));
        }
        for entry in tree.iter() {
            let Ok(name) = std::str::from_utf8(entry.name_bytes()) else {
                continue;
            };
            let path = if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            };
            match entry.kind() {
                Some(ObjectType::Tree) => {
                    stack.push((path.clone(), entry.id()));
                    entries.push(IndexEntry {
                        path,
                        kind: EntryKind::Dir,
                        doc_id: None,
                        oid: entry.id(),
                        size: 0,
                        syncable: None,
                    });
                }
                Some(ObjectType::Blob) => {
                    let (blob_size, _) = odb.read_header(entry.id()).map_err(store::io_error)?;
                    let blob_size = blob_size as u64;
                    size += blob_size;
                    let is_doc =
                        store::docs_relative(&path, &config.docs_root).is_some_and(|rel| {
                            is_doc_file_name(name) && RelPath::parse_non_empty(rel).is_ok()
                        });
                    let info = if is_doc {
                        let oid = entry.id();
                        let reused = prev.and_then(|p| p.parsed.get(&oid)).cloned();
                        let info = reused.unwrap_or_else(|| read_doc_info(repo, oid));
                        parsed.insert(oid, info.clone());
                        info
                    } else {
                        None
                    };
                    entries.push(IndexEntry {
                        path,
                        kind: if info.is_some() {
                            EntryKind::Doc
                        } else {
                            EntryKind::File
                        },
                        doc_id: info.as_ref().map(|i| i.doc_id.clone()),
                        oid: entry.id(),
                        size: blob_size,
                        syncable: info.map(|i| i.body_supported),
                    });
                }
                _ => {}
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for e in &entries {
        if let Some(id) = &e.doc_id {
            *counts.entry(id.as_str()).or_default() += 1;
        }
    }
    let duplicated: HashSet<String> = counts
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(id, _)| id.to_string())
        .collect();
    let mut duplicates: HashMap<String, Vec<String>> = HashMap::new();
    let mut docs = HashMap::new();
    for e in &mut entries {
        let Some(id) = e.doc_id.clone() else { continue };
        let rel = store::docs_relative(&e.path, &config.docs_root)
            .unwrap_or_default()
            .to_string();
        // Why: id가 겹치면 어느 방이 어느 파일인지 정할 수 없으므로 둘 다 sync하지 않는다.
        let syncable =
            e.syncable.unwrap_or(false) && is_valid_doc_id(&id) && !duplicated.contains(&id);
        e.syncable = Some(syncable);
        if duplicated.contains(&id) {
            duplicates.entry(id).or_default().push(rel);
            continue;
        }
        let info = parsed.get(&e.oid).and_then(Option::as_ref);
        let title = info.map(|i| i.title.clone()).unwrap_or_default();
        let status = info.map_or(DocStatus::Draft, |i| i.status);
        docs.insert(
            id.clone(),
            DocEntry {
                doc_id: id,
                path: e.path.clone(),
                rel,
                oid: e.oid,
                title,
                status,
                syncable,
            },
        );
    }
    let by_path = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.path.clone(), i))
        .collect();
    Ok(HeadIndex {
        head,
        commit_seconds,
        config,
        entries,
        size,
        by_path,
        docs,
        duplicates,
        parsed,
    })
}

/// 색인을 둘 프로젝트 수 상한(오래 쓰지 않은 것부터 버린다).
pub const HEAD_CACHE_PROJECTS: usize = 64;

struct LruItem<V> {
    value: V,
    /// 이 값의 head를 읽은 차례.
    read: u64,
    used: u64,
}

/// 키마다 값 1개를 두는 작은 LRU. 더 늦게 읽은 값만 덮어쓴다.
struct Lru<V> {
    cap: usize,
    tick: u64,
    items: HashMap<String, LruItem<V>>,
}

impl<V: Clone> Lru<V> {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            tick: 0,
            items: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        self.items.get_mut(key).map(|item| {
            item.used = tick;
            item.value.clone()
        })
    }

    fn put(&mut self, key: &str, value: V, read: u64) {
        self.tick += 1;
        let tick = self.tick;
        if let Some(item) = self.items.get_mut(key) {
            item.used = tick;
            // Why: 먼저 읽은 head의 색인이 늦게 끝나도 더 새 색인을 덮지 않는다.
            if item.read < read {
                item.value = value;
                item.read = read;
            }
            return;
        }
        if self.items.len() >= self.cap
            && let Some(oldest) = self
                .items
                .iter()
                .min_by_key(|(_, item)| item.used)
                .map(|(k, _)| k.clone())
        {
            self.items.remove(&oldest);
        }
        self.items.insert(
            key.to_string(),
            LruItem {
                value,
                read,
                used: tick,
            },
        );
    }

    fn len(&self) -> usize {
        self.items.len()
    }
}

/// 프로젝트마다 마지막 head의 색인 1개(프로젝트 수 상한 LRU).
pub struct HeadCache {
    map: Mutex<Lru<Arc<HeadIndex>>>,
    /// head를 읽은 차례. 이 잠금 아래에서 읽어 차례와 읽은 순서가 같다.
    reads: Arc<Mutex<u64>>,
}

impl Default for HeadCache {
    fn default() -> Self {
        Self::with_capacity(HEAD_CACHE_PROJECTS)
    }
}

impl HeadCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(projects: usize) -> Self {
        Self {
            map: Mutex::new(Lru::new(projects)),
            reads: Arc::new(Mutex::new(0)),
        }
    }

    /// 캐시에 있는 프로젝트 수.
    pub fn len(&self) -> usize {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 지금 `main`의 색인. head가 바뀌었으면 새로 만든다.
    pub async fn get(&self, config: &Config, project_id: &str) -> Result<Arc<HeadIndex>, ApiError> {
        // Why: 다른 끝점은 색인 실패를 계속 500으로 두고, 상한 초과를 구분하는 쪽은 `get_classified`만 쓴다.
        self.get_classified(config, project_id)
            .await
            .map_err(|e| match e.code {
                ErrorCode::Quota => internal("HEAD 색인을 만들지 못했습니다", "상한 초과"),
                _ => e,
            })
    }

    /// `get`과 같지만 상한 초과(`StoreError::Quota`)를 `QUOTA` 응답으로 그대로 돌려준다.
    pub async fn get_classified(
        &self,
        config: &Config,
        project_id: &str,
    ) -> Result<Arc<HeadIndex>, ApiError> {
        let dir = repo_dir(config, project_id);
        let prev = self.cached(project_id);
        let max = config.tree_max_entries;
        let reads = self.reads.clone();
        let built =
            tokio::task::spawn_blocking(move || -> Result<(Arc<HeadIndex>, u64), StoreError> {
                let repo = store::open_bare(&dir)?;
                let (head, read) = {
                    let mut n = reads.lock().unwrap_or_else(|e| e.into_inner());
                    let head = store::head_of(&repo)?;
                    *n += 1;
                    (head, *n)
                };
                if let Some(p) = &prev
                    && p.head == head
                {
                    return Ok((p.clone(), read));
                }
                build_index(&repo, head, max, prev.as_deref()).map(|i| (Arc::new(i), read))
            })
            .await
            .map_err(|e| internal("색인 작업 실패", e))?
            .map_err(|e| match e {
                StoreError::Quota(m) => ApiError::with_message(ErrorCode::Quota, m),
                e => internal("HEAD 색인을 만들지 못했습니다", format!("{e:?}")),
            })?;
        let (index, read) = built;
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(project_id, index.clone(), read);
        Ok(index)
    }

    fn cached(&self, project_id: &str) -> Option<Arc<HeadIndex>> {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(project_id)
    }
}

#[cfg(test)]
mod lru_tests {
    use super::Lru;

    #[test]
    fn evicts_least_recently_used_project() {
        let mut lru = Lru::new(2);
        lru.put("a", 1, 1);
        lru.put("b", 2, 2);
        assert_eq!(lru.get("a"), Some(1));
        lru.put("c", 3, 3);
        assert_eq!(lru.len(), 2, "상한 2개");
        assert_eq!(lru.get("b"), None, "가장 오래 안 쓴 것을 버림");
        assert_eq!(lru.get("a"), Some(1));
        assert_eq!(lru.get("c"), Some(3));
    }

    #[test]
    fn earlier_read_does_not_overwrite_newer_value() {
        let mut lru = Lru::new(4);
        lru.put("p", "새 head", 5);
        lru.put("p", "옛 head", 4);
        assert_eq!(lru.get("p"), Some("새 head"));
        lru.put("p", "더 새 head", 6);
        assert_eq!(lru.get("p"), Some("더 새 head"));
    }
}

// ===== 사용자별 거르기 =====

fn dir_visible(path: &str, docs_root: &str, role: Option<Role>, grants: &[Grant]) -> bool {
    if path == SPEC_DIR || path.starts_with(&format!("{SPEC_DIR}/")) {
        return false;
    }
    match store::docs_relative(path, docs_root) {
        Some(rel) => access(role, grants, rel) >= Access::View,
        None => role.is_some(),
    }
}

/// 이 사용자가 볼 수 있는 항목. 볼 수 있는 항목의 상위 폴더도 넣는다(경로에 이미 이름이 보인다).
pub fn visible_entries<'a>(
    index: &'a HeadIndex,
    role: Option<Role>,
    grants: &[Grant],
) -> Vec<&'a IndexEntry> {
    let docs_root = index.config.docs_root.as_str();
    let mut shown: BTreeSet<&str> = BTreeSet::new();
    for e in &index.entries {
        let visible = match e.kind {
            EntryKind::Dir => dir_visible(&e.path, docs_root, role, grants),
            _ => store::file_visible(&e.path, docs_root, role, grants),
        };
        if visible {
            shown.insert(&e.path);
            let mut p = e.path.as_str();
            while let Some((parent, _)) = p.rsplit_once('/') {
                shown.insert(parent);
                p = parent;
            }
        }
    }
    index
        .entries
        .iter()
        .filter(|e| shown.contains(e.path.as_str()))
        .collect()
}

// ===== 끝점 =====

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryBody<'a> {
    path: &'a str,
    kind: EntryKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_id: Option<&'a str>,
    oid: String,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    syncable: Option<bool>,
}

#[derive(Serialize)]
struct ManifestBody<'a> {
    head: String,
    config: ProjectConfig,
    entries: Vec<EntryBody<'a>>,
}

/// GET /api/projects/{id}/manifest → 200 `{head, config, entries}` / 404.
async fn manifest(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    let index = state.heads.get(&state.config, &id).await?;
    let entries = visible_entries(&index, m.role, &m.grants)
        .into_iter()
        .map(|e| EntryBody {
            path: &e.path,
            kind: e.kind,
            doc_id: e.doc_id.as_deref(),
            oid: e.oid.to_string(),
            size: e.size,
            syncable: e.syncable,
        })
        .collect();
    let body = ManifestBody {
        head: index.head.to_string(),
        config: store::filter_config(&index.config, m.role, &m.grants),
        entries,
    };
    serde_json::to_value(&body)
        .map(Json)
        .map_err(|e| internal("manifest 직렬화 실패", e))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TreeDoc<'a> {
    doc_id: &'a str,
    path: &'a str,
    title: &'a str,
    status: &'static str,
}

#[derive(Serialize)]
struct TreeBody<'a> {
    head: String,
    docs: Vec<TreeDoc<'a>>,
}

async fn tree(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<impl IntoResponse, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    let index = state
        .heads
        .get_classified(&state.config, &id)
        .await
        // Why: 입출력 실패는 다시 시도할 수 있는 503, 상한 초과(QUOTA)는 영구 오류라 그대로 둔다.
        .map_err(|e| match e.code {
            ErrorCode::Internal => ApiError::new(ErrorCode::Unavailable),
            _ => e,
        })?;
    // Why: live join과 같은 판정이어야 트리에 보이는 문서를 열 때 hidden이 나오지 않는다.
    let mut docs: Vec<&DocEntry> = index
        .listed_docs()
        .filter(|d| access(m.role, &m.grants, &d.rel) >= Access::View)
        .collect();
    docs.sort_by(|a, b| a.rel.cmp(&b.rel));
    let body = TreeBody {
        head: index.head.to_string(),
        docs: docs
            .into_iter()
            .map(|d| TreeDoc {
                doc_id: &d.doc_id,
                path: &d.rel,
                title: &d.title,
                status: d.status.as_str(),
            })
            .collect(),
    };
    // Why: 빌려 온 문서 목록을 Value로 한 번 더 복사하지 않고 바이트로 바로 직렬화한다.
    let bytes = serde_json::to_vec(&body).map_err(|e| internal("tree 직렬화 실패", e))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], bytes))
}

#[derive(Deserialize)]
struct BatchBody {
    paths: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchFile {
    path: String,
    content_base64: String,
}

#[derive(Serialize)]
struct BatchResponse {
    files: Vec<BatchFile>,
}

/// POST /api/projects/{id}/files/batch `{paths}` → 200 `{files}` / 400 / 404 / 413.
async fn files_batch(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
    body: Result<JsonBody<BatchBody>, ApiError>,
) -> Result<Json<BatchResponse>, ApiError> {
    let m = member_or_404(&state, &id, user.user_id).await?;
    let JsonBody(body) = body?;
    if body.paths.len() > BATCH_MAX_PATHS {
        return Err(ApiError::with_message(
            ErrorCode::BadRequest,
            format!("경로는 한 번에 {BATCH_MAX_PATHS}개까지 받을 수 있습니다"),
        ));
    }
    let index = state.heads.get(&state.config, &id).await?;
    let docs_root = index.config.docs_root.as_str();
    let mut seen = HashSet::new();
    let mut wanted: Vec<(String, Oid)> = Vec::new();
    let mut total = 0u64;
    for path in body.paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let Some(entry) = index.entry(&path) else {
            continue;
        };
        if entry.kind == EntryKind::Dir || !store::file_visible(&path, docs_root, m.role, &m.grants)
        {
            continue;
        }
        total += entry.size.div_ceil(3) * 4;
        wanted.push((path, entry.oid));
    }
    if total > BATCH_MAX_BYTES {
        return Err(ApiError::with_message(
            ErrorCode::TooLarge,
            "응답이 너무 큽니다. 경로를 나누어 요청하십시오",
        ));
    }
    let dir: PathBuf = repo_dir(&state.config, &id);
    let files = tokio::task::spawn_blocking(move || -> Result<Vec<BatchFile>, StoreError> {
        let repo = store::open_bare(&dir)?;
        wanted
            .into_iter()
            .map(|(path, oid)| {
                let blob = repo.find_blob(oid).map_err(store::io_error)?;
                Ok(BatchFile {
                    path,
                    content_base64: STANDARD.encode(blob.content()),
                })
            })
            .collect()
    })
    .await
    .map_err(|e| internal("files/batch 작업 실패", e))?
    .map_err(|e| internal("files/batch 읽기 실패", format!("{e:?}")))?;
    Ok(Json(BatchResponse { files }))
}
