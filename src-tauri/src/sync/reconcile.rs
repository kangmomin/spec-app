//! manifest 비교: 문서는 docId로, 그 밖의 파일은 경로로 짝짓는다(이동·내용 변경·삭제·첫 sync).
//! 회수 정리, 트리 조작·기록·서버 상태 요청도 여기서 한다.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use spec_core::access::Role;
use spec_core::collab::codes;
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::docs::{CreatedDoc, EntryKind, TreeNode, frontmatter};
use spec_core::project::{CONFIG_FILE, SPEC_DIR};
use spec_core::vcs::record::StatusInfo;
use spec_core::{AppError, ErrorCode, fsio};

use super::docs::{self as md, normalized_oid};
use super::session::{BackupItem, DocEntry};
use super::store::{AccessRecord, LogOp, Manifest, ManifestKind};
use super::{
    DocMove, DocsChanged, Inner, NoticeKind, NoticeReason, RecordSkipped, SyncEvent, SyncRecordInfo, SyncState, TreeOp, TreeOpOutput,
    lock, offline_error, random_id, to_docs_rel,
};

/// `files/batch` 한 번에 묻는 경로 수(서버 상한 200).
const BATCH_PATHS: usize = 200;
/// `files/batch` 한 번의 응답 크기 목표(서버 상한 16 MiB보다 작게, base64·JSON 포함).
pub(crate) const BATCH_BYTES: u64 = 12 * 1024 * 1024;
const RECORD_POLL: Duration = Duration::from_millis(50);
const CONFIG_REPO_PATH: &str = ".spec/config.json";
/// reconcile 중에 받을 파일이 늘었을 때 다시 받는 횟수.
const FETCH_ROUNDS: usize = 3;
const MOVE_TMP_PREFIX: &str = ".spec-move-";

#[derive(Deserialize)]
struct BatchResponse {
    files: Vec<BatchFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchFile {
    path: String,
    content_base64: String,
}

#[derive(Deserialize)]
struct TreeOpResponse {
    head: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusResponse {
    has_changes: bool,
    #[serde(default)]
    changed_docs: Vec<ChangedDoc>,
}

#[derive(Deserialize)]
struct ChangedDoc {
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordResponse {
    commit_id: String,
    file_count: usize,
    #[serde(default)]
    skipped: Vec<SkippedBody>,
}

#[derive(Deserialize)]
struct SkippedBody {
    path: String,
    code: String,
}

/// manifest를 문서·파일·폴더로 나눈 것(문서 폴더 기준 경로).
#[derive(Default)]
struct Classified {
    /// docId → (경로, oid)
    docs: HashMap<String, (String, String)>,
    /// 경로 → oid. docId가 없거나 겹치는 문서(metaError 등)도 여기서 경로로 비교한다.
    files: HashMap<String, String>,
    dirs: Vec<String>,
    config_oid: Option<String>,
}

impl Classified {
    fn oid_at(&self, path: &str) -> Option<&String> {
        self.files.get(path).or_else(|| self.docs.values().find(|(p, _)| p == path).map(|(_, oid)| oid))
    }
}

fn classify(prefix: &str, manifest: &Manifest) -> Classified {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for e in &manifest.entries {
        if let (ManifestKind::Doc, Some(id)) = (e.kind, e.doc_id.as_deref()) {
            *counts.entry(id).or_default() += 1;
        }
    }
    let mut out = Classified::default();
    for e in &manifest.entries {
        if e.path == CONFIG_REPO_PATH {
            out.config_oid = Some(e.oid.clone());
            continue;
        }
        let Some(rel) = to_docs_rel(prefix, &e.path) else { continue };
        match (e.kind, e.doc_id.as_deref()) {
            (ManifestKind::Dir, _) => out.dirs.push(rel),
            (ManifestKind::Doc, Some(id)) if counts.get(id) == Some(&1) && codes::is_valid_doc_id(id) => {
                out.docs.insert(id.to_string(), (rel, e.oid.clone()));
            }
            _ => {
                out.files.insert(rel, e.oid.clone());
            }
        }
    }
    out
}

/// 저장한 manifest의 docId → 문서 폴더 기준 경로.
pub(crate) fn doc_paths(prefix: &str, manifest: &Manifest) -> HashMap<String, String> {
    classify(prefix, manifest).docs.into_iter().map(|(id, (path, _))| (id, path)).collect()
}

/// 받을 경로를 응답 상한 아래로 묶는다. 크기는 manifest 값(base64로 4/3배)으로 어림한다.
pub(crate) fn batches(paths: &[String], sizes: &HashMap<String, u64>) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut bytes = 0u64;
    for path in paths {
        let cost = sizes.get(path).copied().unwrap_or(0).div_ceil(3) * 4 + path.len() as u64 + 64;
        if !current.is_empty() && (current.len() >= BATCH_PATHS || bytes + cost > BATCH_BYTES) {
            out.push(std::mem::take(&mut current));
            bytes = 0;
        }
        current.push(path.clone());
        bytes += cost;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn parent_dirs(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = path;
    while let Some((parent, _)) = rest.rsplit_once('/') {
        out.push(parent.to_string());
        rest = parent;
    }
    out
}

/// 경로를 모르는 문서의 백업 파일 이름.
fn fallback_name(doc_id: &str) -> String {
    let name = format!("{doc_id}{}", spec_core::docs::DOC_EXT);
    if md::is_safe_rel(&name) { name } else { format!("{}{}", super::store::SyncStore::doc_key(doc_id), spec_core::docs::DOC_EXT) }
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fsio::write_atomic(path, bytes)?;
    Ok(())
}

/// 첫 sync: 서버에 없는 문서가 로컬 HEAD와 다른지(기록하지 않은 변경·untracked).
fn modified_vs_head(repo: Option<&git2::Repository>, repo_path: &str, bytes: &[u8]) -> bool {
    let Some(repo) = repo else { return true };
    let Ok(tree) = repo.head().and_then(|h| h.peel_to_tree()) else { return true };
    match tree.get_path(Path::new(repo_path)) {
        Ok(entry) => entry.id().to_string() != normalized_oid(bytes),
        Err(_) => true,
    }
}

/// 한 번의 reconcile에서 할 일(로컬 파일을 읽어 정함). 쓰기는 `apply`에서 한다.
struct Plan {
    first: bool,
    same_head: bool,
    new: Classified,
    /// (이전 경로, 새 경로). 이전 경로에 파일이 있는 문서만.
    moves: Vec<(String, String)>,
    /// 새 manifest에 docId가 없는 문서: (docId, 이전 경로).
    removed: Vec<(String, String)>,
    remove_paths: Vec<String>,
    /// 내용을 받아야 하는 문서: (docId, 새 경로).
    changed_docs: Vec<(String, String)>,
    changed_files: Vec<String>,
    /// 첫 sync에서 덮어쓸 로컬 문서: (docId, 로컬 경로, 바이트). 로컬 Y가 없는 문서만 백업한다.
    first_sync_docs: Vec<(String, String, Vec<u8>)>,
    /// 지우거나 덮어쓰기 전에 그대로 남길 파일.
    raw_backups: Vec<(String, Vec<u8>)>,
    /// 이동 대상 자리에 이미 있던 다른 로컬 파일(고친 것만).
    move_conflicts: Vec<(String, Vec<u8>)>,
    fetch_config: bool,
    keep_dirs: HashSet<String>,
}

impl Plan {
    fn fetch_paths(&self, prefix: &str) -> Vec<String> {
        let mut out: Vec<String> =
            self.changed_docs.iter().map(|(_, p)| p).chain(self.changed_files.iter()).map(|p| format!("{prefix}{p}")).collect();
        if self.fetch_config {
            out.push(CONFIG_REPO_PATH.to_string());
        }
        out
    }
}

impl Inner {
    fn docs_dir(&self) -> &Path {
        self.ctx.docs_dir()
    }

    /// `files/batch`. 413(응답이 너무 큼)이면 반으로 나눠 다시 묻는다.
    async fn fetch_files(
        &self,
        link: &crate::server::ServerLink,
        paths: &[String],
        sizes: &HashMap<String, u64>,
    ) -> Result<HashMap<String, Vec<u8>>, AppError> {
        let mut queue: VecDeque<Vec<String>> = batches(paths, sizes).into();
        let mut out = HashMap::new();
        let timeout = self.client.options().transfer_timeout;
        while let Some(chunk) = queue.pop_front() {
            let body = json!({ "paths": chunk });
            match self.client.project_request::<BatchResponse>(link, Method::POST, "files/batch", Some(&body), timeout).await {
                Ok(response) => {
                    for file in response.files {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(file.content_base64.as_bytes())
                            .map_err(|_| crate::server::bad_response())?;
                        out.insert(file.path, bytes);
                    }
                }
                Err(e) if e.code == ErrorCode::TooLarge && chunk.len() > 1 => {
                    let (a, b) = chunk.split_at(chunk.len() / 2);
                    queue.push_front(b.to_vec());
                    queue.push_front(a.to_vec());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// 첫 sync의 비교 기준: 로컬 문서 파일(docId → 경로·oid).
    fn scan_local(&self) -> Classified {
        let mut out = Classified::default();
        for path in md::scan_docs(self.docs_dir()) {
            let Ok(bytes) = fs::read(md::fs_path(self.docs_dir(), &path)) else { continue };
            if let Some(id) = md::doc_id_of(&bytes) {
                out.docs.entry(id).or_insert((path, normalized_oid(&bytes)));
            }
        }
        out
    }

    fn read_rel(&self, rel: &str) -> Option<Vec<u8>> {
        fs::read(md::fs_path(self.docs_dir(), rel)).ok()
    }

    fn plan(&self, manifest: &Manifest) -> Result<Plan, AppError> {
        let previous = self.store.read_manifest()?;
        let first = previous.is_none();
        let prefix = self.ctx.docs_repo_prefix();
        let new = classify(&prefix, manifest);
        let old = match &previous {
            Some(m) => classify(&prefix, m),
            None => self.scan_local(),
        };
        let same_head = previous.as_ref().is_some_and(|m| m.head == manifest.head);
        let repo = if first { git2::Repository::open(self.ctx.root()).ok() } else { None };

        let mut keep_dirs: HashSet<String> = new.dirs.iter().cloned().collect();
        let mut new_paths: HashSet<String> = HashSet::new();
        for path in new.docs.values().map(|(p, _)| p).chain(new.files.keys()) {
            new_paths.insert(path.clone());
            keep_dirs.extend(parent_dirs(path));
        }

        let mut moves: Vec<(String, String)> = new
            .docs
            .iter()
            .filter_map(|(id, (to, _))| old.docs.get(id).filter(|(from, _)| from != to).map(|(from, _)| (from.clone(), to.clone())))
            .filter(|(from, _)| md::fs_path(self.docs_dir(), from).is_file())
            .collect();
        moves.sort();
        let source_of: HashMap<&str, &str> = moves.iter().map(|(from, to)| (to.as_str(), from.as_str())).collect();

        let mut raw_backups = Vec::new();
        let mut removed = Vec::new();
        let mut remove_paths = Vec::new();
        for (id, (path, _)) in &old.docs {
            if new.docs.contains_key(id) {
                continue;
            }
            if first
                && let Some(bytes) = self.read_rel(path)
                && modified_vs_head(repo.as_ref(), &format!("{prefix}{path}"), &bytes)
            {
                raw_backups.push((path.clone(), bytes));
            }
            if !new_paths.contains(path) {
                remove_paths.push(path.clone());
            }
            removed.push((id.clone(), path.clone()));
        }

        let mut changed_docs = Vec::new();
        let mut first_sync_docs = Vec::new();
        for (id, (path, oid)) in &new.docs {
            // Why: 옮길 문서는 아직 이전 경로에 있다. 그 파일로 내용 변경을 판정한다.
            let local_rel = source_of.get(path.as_str()).copied().unwrap_or(path.as_str());
            let local = self.read_rel(local_rel);
            let need = if first {
                local.as_deref().map(normalized_oid).as_ref() != Some(oid)
            } else {
                old.docs.get(id).map(|(_, o)| o) != Some(oid) || local.is_none()
            };
            if !need {
                continue;
            }
            if first && let Some(bytes) = local {
                first_sync_docs.push((id.clone(), local_rel.to_string(), bytes));
            }
            changed_docs.push((id.clone(), path.clone()));
        }

        let mut changed_files = Vec::new();
        for (path, oid) in &new.files {
            let local = self.read_rel(path);
            let need = if first {
                local.as_deref().map(normalized_oid).as_ref() != Some(oid)
            } else {
                old.files.get(path) != Some(oid) || local.is_none()
            };
            if need {
                if first && let Some(bytes) = local {
                    raw_backups.push((path.clone(), bytes));
                }
                changed_files.push(path.clone());
            }
        }
        if !first {
            for path in old.files.keys() {
                if !new.files.contains_key(path) && !new_paths.contains(path) {
                    remove_paths.push(path.clone());
                }
            }
        }

        // Why: 이동 대상 자리에 이동과 상관없는 다른 로컬 파일이 있으면 덮어쓴다. 고친 파일이면 먼저 백업한다.
        let sources: HashSet<&str> = moves.iter().map(|(from, _)| from.as_str()).collect();
        let mut move_conflicts = Vec::new();
        for (_, to) in &moves {
            if sources.contains(to.as_str()) {
                continue;
            }
            let Some(bytes) = self.read_rel(to) else { continue };
            let modified = if first {
                modified_vs_head(repo.as_ref(), &format!("{prefix}{to}"), &bytes)
            } else {
                old.oid_at(to) != Some(&normalized_oid(&bytes))
            };
            if modified {
                move_conflicts.push((to.clone(), bytes));
            }
        }

        let config_path = self.ctx.root().join(SPEC_DIR).join(CONFIG_FILE);
        let fetch_config =
            new.config_oid.as_ref().is_some_and(|oid| fs::read(&config_path).ok().map(|b| normalized_oid(&b)).as_ref() != Some(oid));
        Ok(Plan {
            first,
            same_head,
            new,
            moves,
            removed,
            remove_paths,
            changed_docs,
            changed_files,
            first_sync_docs,
            raw_backups,
            move_conflicts,
            fetch_config,
            keep_dirs,
        })
    }

    /// 두 단계(모두 임시 이름 → 최종 경로)로 옮겨 교환·연쇄 이동에도 덮어쓰지 않는다. 옮긴 것만 돌려준다.
    fn apply_moves(&self, moves: &[(String, String)]) -> Vec<(String, String)> {
        let docs = self.docs_dir();
        let mut staged = Vec::new();
        for (i, (from, to)) in moves.iter().enumerate() {
            let (Some(src), Some(_)) = (md::checked_path(docs, from), md::checked_path(docs, to)) else { continue };
            let tmp = docs.join(format!("{MOVE_TMP_PREFIX}{i}-{}", random_id()));
            if fs::rename(&src, &tmp).is_ok() {
                staged.push((tmp, from.clone(), to.clone()));
            }
        }
        let mut done = Vec::new();
        let mut stranded = Vec::new();
        for (tmp, from, to) in staged {
            let dest = md::fs_path(docs, &to);
            if let Some(parent) = dest.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::rename(&tmp, &dest).is_ok() {
                done.push((from, to));
                continue;
            }
            // Why: 교환·연쇄 이동이면 원래 자리에 다른 문서가 이미 들어왔을 수 있다. 비어 있을 때만 되돌린다.
            let src = md::fs_path(docs, &from);
            if !src.exists() && fs::rename(&tmp, &src).is_ok() {
                continue;
            }
            stranded.push((tmp, from));
        }
        self.backup_stranded(stranded);
        done
    }

    /// 제자리로 돌리지 못한 이동 임시 파일을 백업 폴더로 옮긴다. 백업하지 못하면 남겨 두고 다음 시작 때 다시 맞춘다.
    fn backup_stranded(&self, stranded: Vec<(PathBuf, String)>) {
        if stranded.is_empty() {
            return;
        }
        let raw: Vec<(String, Vec<u8>)> = stranded.iter().filter_map(|(tmp, name)| fs::read(tmp).ok().map(|b| (name.clone(), b))).collect();
        if let Ok(Some(dir)) = self.backup_items(&[], &raw) {
            for (tmp, _) in &stranded {
                let _ = fs::remove_file(tmp);
            }
            self.notice(NoticeKind::BackedUp, None, raw.len(), Some(dir));
        }
    }

    /// 시작: 이동 중에 꺼져 남은 임시 파일을 그 문서의 manifest 경로(비어 있을 때)로 되돌리고, 아니면 백업 폴더로 옮긴다.
    pub(crate) async fn recover_moves(self: &Arc<Self>) {
        let _fs = self.fs_lock.lock().await;
        let Ok(entries) = fs::read_dir(self.docs_dir()) else { return };
        let tmps: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(MOVE_TMP_PREFIX))
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        if tmps.is_empty() {
            return;
        }
        let paths = lock(&self.core).paths.clone();
        let mut stranded = Vec::new();
        for tmp in tmps {
            let target = fs::read(&tmp).ok().and_then(|b| md::doc_id_of(&b)).and_then(|id| paths.get(&id).cloned());
            if let Some(dest) = target.as_deref().and_then(|rel| md::checked_path(self.docs_dir(), rel))
                && !dest.exists()
            {
                if let Some(parent) = dest.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::rename(&tmp, &dest).is_ok() {
                    continue;
                }
            }
            let name = target.unwrap_or_else(|| tmp.file_name().map(|n| n.to_string_lossy().trim_start_matches('.').to_string()).unwrap_or_default());
            stranded.push((tmp, name));
        }
        self.backup_stranded(stranded);
    }

    /// 파일을 지우거나 옮긴 뒤 빈 폴더를 지운다(manifest에 있는 폴더는 남김).
    fn cleanup_dirs(&self, touched: &[String], keep: &HashSet<String>) {
        let mut dirs: BTreeSet<(usize, String)> = BTreeSet::new();
        for path in touched {
            for dir in parent_dirs(path) {
                dirs.insert((dir.matches('/').count(), dir));
            }
        }
        for (_, dir) in dirs.into_iter().rev() {
            if keep.contains(&dir) {
                continue;
            }
            let Some(full) = md::checked_path(self.docs_dir(), &dir) else { continue };
            if fs::read_dir(&full).is_ok_and(|mut d| d.next().is_none()) {
                let _ = fs::remove_dir(&full);
            }
        }
    }

    /// manifest를 받아 로컬 파일을 맞춘다. 돌려주는 값 = 맞춘 manifest의 head.
    // Why: 네트워크(manifest·files/batch)를 기다리는 동안 fs_lock을 쥐지 않는다. 편집기의 `.md` 쓰기·닫기를 막지 않는다.
    pub(crate) async fn reconcile_now(self: &Arc<Self>) -> Result<String, AppError> {
        let _turn = self.reconcile_lock.lock().await;
        let link = self.link()?;
        let timeout = self.client.options().request_timeout;
        let manifest: Manifest = self.client.project_request(&link, Method::GET, "manifest", None, timeout).await?;
        let prefix = self.ctx.docs_repo_prefix();
        let sizes: HashMap<String, u64> = manifest.entries.iter().map(|e| (e.path.clone(), e.size)).collect();
        let mut contents: HashMap<String, Vec<u8>> = HashMap::new();
        let mut asked: HashSet<String> = HashSet::new();
        for _ in 0..FETCH_ROUNDS {
            let need: Vec<String> = {
                let _fs = self.fs_lock.lock().await;
                self.plan(&manifest)?.fetch_paths(&prefix).into_iter().filter(|p| !asked.contains(p)).collect()
            };
            if need.is_empty() {
                break;
            }
            // Why: 받지 못하면 아무것도 지우지 않고 끝낸다(manifest를 저장하지 않으니 다음에 다시 맞춘다).
            contents.extend(self.fetch_files(&link, &need, &sizes).await?);
            asked.extend(need);
        }
        let _fs = self.fs_lock.lock().await;
        if self.state() == SyncState::Revoked {
            return Err(AppError::new(ErrorCode::Forbidden, "이 프로젝트의 권한이 없습니다"));
        }
        let plan = self.plan(&manifest)?;
        self.apply(plan, &manifest, &contents).await?;
        Ok(manifest.head)
    }

    /// 계획대로 로컬 파일을 맞춘다. `fs_lock`을 쥔 채 부른다. 백업하지 못하면 아무것도 옮기거나 지우지 않고 실패한다.
    async fn apply(self: &Arc<Self>, plan: Plan, manifest: &Manifest, contents: &HashMap<String, Vec<u8>>) -> Result<(), AppError> {
        let prefix = self.ctx.docs_repo_prefix();
        let (y_docs, own_deletes) = {
            let core = lock(&self.core);
            let y: HashSet<String> = core.docs.iter().filter(|(_, e)| e.has_state).map(|(id, _)| id.clone()).collect();
            (y, core.own_deletes.clone())
        };

        // 1. 지우거나 덮어쓰기 전에 백업할 것.
        let mut y_backups: Vec<BackupItem> = Vec::new();
        let mut quarantine = Vec::new();
        if !plan.first {
            let on_disk: HashSet<String> = self.store.local_doc_ids().into_iter().collect();
            for (id, path) in &plan.removed {
                if y_docs.contains(id) {
                    let core = lock(&self.core);
                    if let Some(entry) = core.docs.get(id).filter(|e| e.unsaved()) {
                        y_backups.push((path.clone(), id.clone(), entry.state()));
                    }
                } else if on_disk.contains(id) {
                    match self.store.load_doc_full(id) {
                        Ok(Some((local, flags))) => match DocEntry::from_local(&local, &flags, Some(path.clone())) {
                            Some(entry) if entry.unsaved() => y_backups.push((path.clone(), id.clone(), entry.state())),
                            Some(_) => {}
                            None => quarantine.push(id.clone()),
                        },
                        Ok(None) | Err(_) => quarantine.push(id.clone()),
                    }
                }
            }
        }
        let y_paths: HashSet<String> = y_backups.iter().map(|(p, _, _)| p.clone()).collect();
        let mut raw: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (path, bytes) in plan.raw_backups.iter().chain(plan.move_conflicts.iter()) {
            raw.entry(path.clone()).or_insert_with(|| bytes.clone());
        }
        for (id, path, bytes) in &plan.first_sync_docs {
            if !y_docs.contains(id) {
                raw.entry(path.clone()).or_insert_with(|| bytes.clone());
            }
        }
        raw.retain(|path, _| !y_paths.contains(path));
        let raw: Vec<(String, Vec<u8>)> = raw.into_iter().collect();
        let backup_count = y_backups.len() + raw.len();
        if let Some(dir) = self.backup_items(&y_backups, &raw)? {
            self.notice(NoticeKind::BackedUp, None, backup_count, Some(dir));
        }
        let mut kept = HashSet::new();
        for id in quarantine {
            match self.store.quarantine_doc(&id) {
                Ok(Some(dir)) => self.notice(NoticeKind::BackedUp, None, 1, Some(self.store.display_path(&dir))),
                Ok(None) => {}
                Err(_) => {
                    kept.insert(id);
                }
            }
        }

        let mut changed: Vec<String> = Vec::new();
        let mut touched: Vec<String> = Vec::new();

        // 2. 이동. 화면이 경로를 바로 바꾸도록 옮긴 직후 알린다.
        let moved = self.apply_moves(&plan.moves);
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            core.paths = plan.new.docs.iter().map(|(id, (path, _))| (id.clone(), path.clone())).collect();
            for (id, entry) in core.docs.iter_mut() {
                if let Some(path) = core.paths.get(id) {
                    entry.path = Some(path.clone());
                }
            }
        }
        if !moved.is_empty() {
            let paths = moved.iter().flat_map(|(from, to)| [from.clone(), to.clone()]).collect();
            let moves = moved.iter().map(|(from, to)| DocMove { from: from.clone(), to: to.clone() }).collect();
            self.emit(SyncEvent::DocsChanged(DocsChanged { paths, moves }));
            touched.extend(moved.iter().map(|(from, _)| from.clone()));
        }

        // 3. 지운 문서: 로컬 Y와 세션을 정리하고 알린 뒤 파일을 지운다.
        let removed_count = plan.removed.iter().filter(|(id, _)| !own_deletes.contains(id)).count();
        let mut deletes = Vec::new();
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let reason = if plan.same_head || plan.first { "hidden" } else { "deleted" };
            for (id, _) in &plan.removed {
                if let Some(entry) = core.docs.remove(id) {
                    let gone = Frame::new(FrameKind::Gone, id).with_json(&json!({ "reason": reason }));
                    let bytes = gone.encode().ok();
                    for session in &entry.sessions {
                        let Some(info) = core.sessions.remove(session) else { continue };
                        // Why: 내가 지운 문서는 알리지 않고 세션만 닫는다. 화면은 삭제 대화 상자에서 이미 닫았다.
                        if !own_deletes.contains(id)
                            && let Some(bytes) = &bytes
                        {
                            (info.sink)(bytes.clone());
                        }
                    }
                    if entry.join != super::session::Join::None
                        && let Some(out) = &core.out
                    {
                        let _ = out.send(super::session::Out::Frame(Frame::new(FrameKind::Leave, id)));
                    }
                }
                if !kept.contains(id) {
                    deletes.push(self.log.send(LogOp::Delete(id.clone())));
                }
            }
            core.schedule_background();
        }
        for done in deletes {
            let _ = done.await;
        }
        if removed_count > 0 {
            let reason = if plan.first || plan.same_head { NoticeReason::Hidden } else { NoticeReason::Deleted };
            self.notice(NoticeKind::Removed, Some(reason), removed_count, None);
        }
        for path in &plan.remove_paths {
            if let Some(file) = md::checked_path(self.docs_dir(), path) {
                let _ = fs::remove_file(file);
            }
            changed.push(path.clone());
            touched.push(path.clone());
        }

        // 4. 받은 내용 쓰기. 로컬 Y가 있는 문서는 base만 받고 Y에서 `.md`를 쓴다(출처는 Y).
        let y_now: HashSet<String> = lock(&self.core).docs.iter().filter(|(_, e)| e.has_state).map(|(id, _)| id.clone()).collect();
        for (id, path) in &plan.changed_docs {
            let Some(bytes) = contents.get(&format!("{prefix}{path}")) else { continue };
            if y_now.contains(id) {
                self.store.save_base(id, bytes)?;
                let _ = self.write_md_locked(id, true);
            } else if let Some(file) = md::checked_path(self.docs_dir(), path) {
                write_file(&file, bytes)?;
            } else {
                continue;
            }
            changed.push(path.clone());
        }
        for path in &plan.changed_files {
            if let (Some(bytes), Some(file)) = (contents.get(&format!("{prefix}{path}")), md::checked_path(self.docs_dir(), path)) {
                write_file(&file, bytes)?;
                changed.push(path.clone());
            }
        }
        if let Some(bytes) = contents.get(CONFIG_REPO_PATH) {
            write_file(&self.ctx.root().join(SPEC_DIR).join(CONFIG_FILE), bytes)?;
        }
        for dir in &plan.new.dirs {
            if let Some(full) = md::checked_path(self.docs_dir(), dir) {
                let _ = fs::create_dir_all(full);
            }
        }
        self.cleanup_dirs(&touched, &plan.keep_dirs);

        changed.sort();
        changed.dedup();
        if !changed.is_empty() {
            self.emit(SyncEvent::DocsChanged(DocsChanged { paths: changed, moves: Vec::new() }));
        }
        self.store.write_manifest(manifest)
    }

    /// 회수: 링크를 `revoked`로 두고, 파일을 지우는 경우 manifest의 문서 폴더 파일과 로컬 Y를 지운다(보내지 않은 변경은 백업).
    /// 정리를 끝내면 정리 완료를 따로 저장한다. 백업하지 못하면 아무것도 지우지 않고 다음 시작·링크 확인 때 다시 한다.
    pub(crate) async fn revoke(self: &Arc<Self>, keep_files: bool, role: Option<Role>) {
        let _turn = self.reconcile_lock.lock().await;
        let fs_guard = self.fs_lock.lock().await;
        self.set_state(SyncState::Revoked);
        if let Some(token) = lock(&self.conn).take() {
            token.cancel();
        }
        if self.store.read_access().ok().flatten().is_some_and(|r| r.revoke_cleaned) {
            return;
        }
        if !keep_files && !self.clean_revoked_files().await {
            return;
        }
        let _ = self.store.write_access(&AccessRecord { role, revoke_cleaned: true });
        drop(fs_guard);
        self.emit(SyncEvent::ServerLinkChanged);
    }

    /// 회수 정리 본체. 성공하면 true.
    async fn clean_revoked_files(self: &Arc<Self>) -> bool {
        let prefix = self.ctx.docs_repo_prefix();
        let manifest = self.store.read_manifest().ok().flatten();
        let (mut items, in_memory, paths) = {
            let core = lock(&self.core);
            let items: Vec<BackupItem> = core
                .docs
                .iter()
                .filter(|(_, e)| e.unsaved())
                .map(|(id, e)| {
                    let path = core.paths.get(id).cloned().or_else(|| e.path.clone()).unwrap_or_else(|| fallback_name(id));
                    (path, id.clone(), e.state())
                })
                .collect();
            let ids: HashSet<String> = core.docs.keys().cloned().collect();
            (items, ids, core.paths.clone())
        };
        // Why: 메모리에 없는 디스크의 로컬 Y(앱이 꺼진 사이 회수)도 보내지 않은 변경이면 지우기 전에 남긴다.
        let mut scanned: Option<HashMap<String, String>> = None;
        for id in self.store.local_doc_ids() {
            if in_memory.contains(&id) {
                continue;
            }
            let loaded = self.store.load_doc_full(&id).ok().flatten().and_then(|(local, flags)| DocEntry::from_local(&local, &flags, None));
            let path = paths.get(&id).cloned().or_else(|| scanned.get_or_insert_with(|| self.scan_doc_ids_for_revoke()).get(&id).cloned());
            match loaded {
                Some(entry) if !entry.unsaved() => {}
                Some(entry) => items.push((path.unwrap_or_else(|| fallback_name(&id)), id.clone(), entry.state())),
                None => {
                    if self.store.quarantine_doc(&id).is_err() {
                        return false;
                    }
                }
            }
        }
        let backup_count = items.len();
        let backup_dir = match self.backup_items(&items, &[]) {
            Ok(dir) => dir,
            Err(_) => return false,
        };
        let files: Vec<String> = manifest
            .as_ref()
            .map(|m| m.entries.iter().filter_map(|e| to_docs_rel(&prefix, &e.path)).collect())
            .unwrap_or_default();
        let doc_count = manifest.as_ref().map(|m| doc_paths(&prefix, m).len()).unwrap_or(paths.len());
        if doc_count > 0 {
            self.notice(NoticeKind::Removed, Some(NoticeReason::Revoked), doc_count, None);
        }
        if let Some(dir) = backup_dir {
            self.notice(NoticeKind::BackedUp, None, backup_count, Some(dir));
        }
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let ids: Vec<String> = core.docs.keys().cloned().collect();
            for id in ids {
                core.send_sessions(&id, &Frame::new(FrameKind::Gone, &id).with_json(&json!({ "reason": "hidden" })));
            }
            core.docs.clear();
            core.sessions.clear();
            core.retired.clear();
            core.paths.clear();
        }
        let _ = self.log.send(LogOp::Barrier).await;
        for path in &files {
            if let Some(file) = md::checked_path(self.docs_dir(), path) {
                let _ = fs::remove_file(file);
            }
        }
        self.cleanup_dirs(&files, &HashSet::new());
        if self.store.delete_all().is_err() {
            return false;
        }
        self.emit(SyncEvent::DocsChanged(DocsChanged { paths: Vec::new(), moves: Vec::new() }));
        true
    }

    fn scan_doc_ids_for_revoke(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for path in md::scan_docs(self.docs_dir()) {
            if let Some(id) = self.read_rel(&path).and_then(|b| md::doc_id_of(&b)) {
                out.entry(id).or_insert(path);
            }
        }
        out
    }

    // ---------- 트리 조작·기록·상태 ----------

    pub(crate) async fn tree_op(self: &Arc<Self>, op: TreeOp) -> Result<TreeOpOutput, AppError> {
        self.require_online()?;
        let link = self.link()?;
        let body: Value = match &op {
            TreeOp::CreateFolder { parent_path, name, prefix } => {
                json!({ "op": "createFolder", "parentPath": parent_path, "name": name, "prefix": prefix })
            }
            TreeOp::CreateDoc { folder_path, title } => json!({ "op": "createDoc", "folderPath": folder_path, "title": title }),
            TreeOp::Rename { path, new_name } => json!({ "op": "rename", "path": path, "newName": new_name }),
            TreeOp::Move { path, target_folder_path } => json!({ "op": "move", "path": path, "targetFolderPath": target_folder_path }),
            TreeOp::Delete { path } => json!({ "op": "delete", "path": path }),
        };
        let own: Vec<String> = match &op {
            TreeOp::Delete { path } => {
                let core = lock(&self.core);
                let under = format!("{path}/");
                core.paths.iter().filter(|(_, p)| *p == path || p.starts_with(&under)).map(|(id, _)| id.clone()).collect()
            }
            _ => Vec::new(),
        };
        lock(&self.core).own_deletes.extend(own.iter().cloned());
        let result = self.tree_op_inner(&link, &body).await;
        {
            let mut core = lock(&self.core);
            for id in &own {
                core.own_deletes.remove(id);
            }
        }
        let response = result?;
        self.spawn_link_refresh();
        Ok(match op {
            TreeOp::CreateFolder { name, prefix, .. } => TreeOpOutput::Folder(TreeNode {
                kind: EntryKind::Folder,
                name,
                path: response.path,
                prefix: Some(prefix),
                id: None,
                title: None,
                meta_error: false,
                children: Some(Vec::new()),
            }),
            TreeOp::CreateDoc { .. } => {
                let bytes = fs::read(md::fs_path(self.docs_dir(), &response.path))?;
                let parsed = frontmatter::parse(&bytes).map_err(|reason| AppError::new(ErrorCode::FrontmatterInvalid, reason))?;
                TreeOpOutput::Doc(CreatedDoc { path: response.path, meta: parsed.meta })
            }
            TreeOp::Rename { .. } | TreeOp::Move { .. } => TreeOpOutput::Path(response.path),
            TreeOp::Delete { .. } => TreeOpOutput::Deleted,
        })
    }

    async fn tree_op_inner(self: &Arc<Self>, link: &crate::server::ServerLink, body: &Value) -> Result<TreeOpResponse, AppError> {
        let before = self.store.read_manifest().ok().flatten().map(|m| m.head);
        let timeout = self.client.options().request_timeout;
        let response: TreeOpResponse = self.client.project_request(link, Method::POST, "tree/ops", Some(body), timeout).await?;
        // Why: 반환 head까지 맞춘 뒤 돌아와야 화면이 바로 새 경로를 열 수 있다. 다른 사람의 commit이 이어져 더 새 head로 맞춘 것도 성공이다.
        for _ in 0..10 {
            let head = self.reconcile_now().await?;
            if head == response.head || before.as_ref().is_some_and(|b| *b != head) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(response)
    }

    pub(crate) async fn server_status(&self) -> Result<StatusInfo, AppError> {
        self.require_online()?;
        let link = self.link()?;
        let timeout = self.client.options().request_timeout;
        let response: StatusResponse = self.client.project_request(&link, Method::GET, "status", None, timeout).await?;
        let prefix = self.ctx.docs_repo_prefix();
        let changed_docs = response
            .changed_docs
            .into_iter()
            .map(|d| d.path.strip_prefix(prefix.as_str()).map(str::to_string).unwrap_or(d.path))
            .collect();
        Ok(StatusInfo { changed_docs, has_changes: response.has_changes })
    }

    pub(crate) async fn record(&self, reason: &str) -> Result<SyncRecordInfo, AppError> {
        self.require_online()?;
        let link = self.link()?;
        let deadline = Instant::now() + self.options.record_wait;
        loop {
            let waiting = {
                let mut core = lock(&self.core);
                core.schedule_background();
                core.docs.values().any(|e| e.awaiting_save())
            };
            if !waiting {
                break;
            }
            if Instant::now() >= deadline {
                return Err(AppError::new(ErrorCode::ServerUnreachable, "서버에 저장되지 않은 변경이 있습니다. 잠시 뒤 다시 기록하십시오"));
            }
            tokio::time::sleep(RECORD_POLL).await;
        }
        self.require_online().map_err(|_| offline_error())?;
        let timeout = self.client.options().transfer_timeout;
        let body = json!({ "reason": reason });
        let response: RecordResponse = self.client.project_request(&link, Method::POST, "records", Some(&body), timeout).await?;
        let prefix = self.ctx.docs_repo_prefix();
        let skipped = response
            .skipped
            .into_iter()
            .map(|s| RecordSkipped {
                path: s.path.strip_prefix(prefix.as_str()).map(str::to_string).unwrap_or(s.path),
                code: ErrorCode::from_code(&s.code).unwrap_or(ErrorCode::TooLarge),
            })
            .collect();
        self.emit(SyncEvent::RecordsChanged);
        Ok(SyncRecordInfo { commit_id: response.commit_id, file_count: response.file_count, skipped })
    }
}

#[cfg(test)]
mod contract_http {
    use super::*;

    // Why: 서버가 실제로 돌려준 응답 사례를 앱 타입이 그대로 읽는지 확인한다(계약 이탈 감지).
    #[test]
    fn reads_server_response_examples() {
        let m: Manifest = serde_json::from_str(include_str!("../../../contract/http/manifest.json")).unwrap();
        assert!(m.entries.iter().any(|e| e.doc_id.as_deref() == Some("PAY-1")));
        let b: BatchResponse = serde_json::from_str(include_str!("../../../contract/http/files_batch.json")).unwrap();
        assert_eq!(b.files[0].path, "docs/결제/환불.md");
        assert!(!b.files[0].content_base64.is_empty());
        let t: TreeOpResponse = serde_json::from_str(include_str!("../../../contract/http/tree_op.json")).unwrap();
        assert_eq!((t.path.as_str(), t.head.len()), ("결제/새 문서.md", 40));
        let s: StatusResponse = serde_json::from_str(include_str!("../../../contract/http/status.json")).unwrap();
        assert!(s.has_changes);
        assert_eq!(s.changed_docs[0].path, "docs/결제/환불.md");
        let r: RecordResponse = serde_json::from_str(include_str!("../../../contract/http/record_created.json")).unwrap();
        assert_eq!((r.file_count, r.skipped.len(), r.commit_id.len()), (1, 0, 40));
        let r: RecordResponse = serde_json::from_str(include_str!("../../../contract/http/record_skipped.json")).unwrap();
        assert_eq!((r.skipped[0].path.as_str(), r.skipped[0].code.as_str()), ("docs/결제/큰 문서.md", "TOO_LARGE"));
    }
}
