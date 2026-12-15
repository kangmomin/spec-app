//! manifest 비교: 문서는 docId로, 그 밖의 파일은 경로로 짝짓는다(이동·내용 변경·삭제·첫 sync).
//! 회수 정리, 트리 조작·기록·서버 상태 요청도 여기서 한다.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use spec_core::collab::codes;
use spec_core::collab::frame::{Frame, FrameKind};
use spec_core::docs::{CreatedDoc, EntryKind, TreeNode, frontmatter};
use spec_core::project::{CONFIG_FILE, SPEC_DIR};
use spec_core::vcs::record::StatusInfo;
use spec_core::{AppError, ErrorCode, fsio};

use super::docs::{self as md, normalized_oid};
use super::store::{LogOp, Manifest, ManifestKind};
use super::{
    DocMove, DocsChanged, Inner, NoticeKind, NoticeReason, RecordSkipped, SyncEvent, SyncRecordInfo, TreeOp, TreeOpOutput, lock,
    offline_error, random_id, to_docs_rel,
};

/// `files/batch` 한 번에 묻는 경로 수(서버 상한 200).
const BATCH_PATHS: usize = 200;
const RECORD_POLL: Duration = Duration::from_millis(50);
const CONFIG_REPO_PATH: &str = ".spec/config.json";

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

fn parent_dirs(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = path;
    while let Some((parent, _)) = rest.rsplit_once('/') {
        out.push(parent.to_string());
        rest = parent;
    }
    out
}

fn remove_file(path: &Path) {
    let _ = fs::remove_file(path);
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

impl Inner {
    fn docs_dir(&self) -> &Path {
        self.ctx.docs_dir()
    }

    async fn fetch_files(&self, link: &crate::server::ServerLink, paths: &[String]) -> Result<HashMap<String, Vec<u8>>, AppError> {
        let mut out = HashMap::new();
        for chunk in paths.chunks(BATCH_PATHS) {
            let body = json!({ "paths": chunk });
            let timeout = self.client.options().transfer_timeout;
            let response: BatchResponse = self.client.project_request(link, Method::POST, "files/batch", Some(&body), timeout).await?;
            for file in response.files {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(file.content_base64.as_bytes())
                    .map_err(|_| crate::server::bad_response())?;
                out.insert(file.path, bytes);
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

    /// 두 단계(모두 임시 이름 → 최종 경로)로 옮겨 교환·연쇄 이동에도 덮어쓰지 않는다. 옮긴 것만 돌려준다.
    fn apply_moves(&self, moves: &[(String, String)]) -> Vec<(String, String)> {
        let mut staged = Vec::new();
        for (i, (from, to)) in moves.iter().enumerate() {
            let tmp = self.docs_dir().join(format!(".spec-move-{i}-{}", random_id()));
            if fs::rename(md::fs_path(self.docs_dir(), from), &tmp).is_ok() {
                staged.push((tmp, from.clone(), to.clone()));
            }
        }
        let mut done = Vec::new();
        for (tmp, from, to) in staged {
            let dest = md::fs_path(self.docs_dir(), &to);
            if let Some(parent) = dest.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::rename(&tmp, &dest).is_ok() {
                done.push((from, to));
            } else {
                let _ = fs::rename(&tmp, md::fs_path(self.docs_dir(), &from));
            }
        }
        done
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
            let full = md::fs_path(self.docs_dir(), &dir);
            if fs::read_dir(&full).is_ok_and(|mut d| d.next().is_none()) {
                let _ = fs::remove_dir(&full);
            }
        }
    }

    /// manifest를 받아 로컬 파일을 맞춘다. 돌려주는 값 = 맞춘 manifest의 head.
    pub(crate) async fn reconcile_now(self: &Arc<Self>) -> Result<String, AppError> {
        let fs_guard = self.fs_lock.lock().await;
        let link = self.link()?;
        let timeout = self.client.options().request_timeout;
        let manifest: Manifest = self.client.project_request(&link, Method::GET, "manifest", None, timeout).await?;
        let previous = self.store.read_manifest()?;
        let first = previous.is_none();
        let prefix = self.ctx.docs_repo_prefix();
        let new = classify(&prefix, &manifest);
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

        let mut changed: Vec<String> = Vec::new();
        let mut touched: Vec<String> = Vec::new();

        // 1. 이동(docId가 같고 경로가 다름). 화면이 경로를 바로 바꾸도록 옮긴 직후 알린다.
        let wanted: Vec<(String, String)> = new
            .docs
            .iter()
            .filter_map(|(id, (to, _))| old.docs.get(id).filter(|(from, _)| from != to).map(|(from, _)| (from.clone(), to.clone())))
            .filter(|(from, _)| md::fs_path(self.docs_dir(), from).is_file())
            .collect();
        let moved = self.apply_moves(&wanted);
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            core.paths = new.docs.iter().map(|(id, (path, _))| (id.clone(), path.clone())).collect();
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

        let (y_docs, own_deletes) = {
            let core = lock(&self.core);
            let y: HashSet<String> = core.docs.iter().filter(|(_, e)| e.has_state).map(|(id, _)| id.clone()).collect();
            (y, core.own_deletes.clone())
        };

        // 2. 새 manifest에 docId가 없는 문서(지울 것과 백업할 것).
        let mut y_backups = Vec::new();
        let mut raw_backups: Vec<(String, Vec<u8>)> = Vec::new();
        let mut removed_ids = Vec::new();
        let mut remove_paths: Vec<String> = Vec::new();
        let mut removed_count = 0;
        for (id, (path, _)) in &old.docs {
            if new.docs.contains_key(id) {
                continue;
            }
            let file = md::fs_path(self.docs_dir(), path);
            if first {
                if let Ok(bytes) = fs::read(&file)
                    && modified_vs_head(repo.as_ref(), &format!("{prefix}{path}"), &bytes)
                {
                    raw_backups.push((path.clone(), bytes));
                }
            } else if y_docs.contains(id) {
                let core = lock(&self.core);
                if core.docs.get(id).is_some_and(|e| e.unsaved()) {
                    y_backups.extend(Self::backup_item_at(&core, id, path));
                }
            }
            if !new_paths.contains(path) {
                remove_paths.push(path.clone());
            }
            removed_ids.push(id.clone());
            if !own_deletes.contains(id) {
                removed_count += 1;
            }
        }

        // 3. 새로 생기거나 바뀐 문서.
        let mut fetch_files: Vec<String> = Vec::new();
        let mut fetch_bases: Vec<(String, String)> = Vec::new();
        for (id, (path, oid)) in &new.docs {
            let local = fs::read(md::fs_path(self.docs_dir(), path)).ok();
            let need = if first {
                local.as_deref().map(normalized_oid).as_ref() != Some(oid)
            } else {
                old.docs.get(id).map(|(_, o)| o) != Some(oid) || local.is_none()
            };
            if !need {
                continue;
            }
            if y_docs.contains(id) {
                // Why: join된 문서·pending 문서의 출처는 Y다. title 등 front matter만 새 base로 받는다.
                fetch_bases.push((id.clone(), path.clone()));
            } else {
                if first && let Some(bytes) = local {
                    raw_backups.push((path.clone(), bytes));
                }
                fetch_files.push(path.clone());
            }
        }

        // 4. 문서가 아닌 파일(경로로 비교).
        for (path, oid) in &new.files {
            let local = fs::read(md::fs_path(self.docs_dir(), path)).ok();
            let need = if first {
                local.as_deref().map(normalized_oid).as_ref() != Some(oid)
            } else {
                old.files.get(path) != Some(oid) || local.is_none()
            };
            if need {
                if first && let Some(bytes) = local {
                    raw_backups.push((path.clone(), bytes));
                }
                fetch_files.push(path.clone());
            }
        }
        if !first {
            for path in old.files.keys() {
                if !new.files.contains_key(path) && !new_paths.contains(path) {
                    remove_paths.push(path.clone());
                }
            }
        }
        let config_path = self.ctx.root().join(SPEC_DIR).join(CONFIG_FILE);
        let fetch_config =
            new.config_oid.as_ref().is_some_and(|oid| fs::read(&config_path).ok().map(|b| normalized_oid(&b)).as_ref() != Some(oid));

        // 5. 내용을 먼저 받는다. 받지 못하면 아무것도 지우지 않고 끝낸다(manifest를 저장하지 않으니 다음에 다시 맞춘다).
        let mut repo_paths: Vec<String> =
            fetch_files.iter().chain(fetch_bases.iter().map(|(_, p)| p)).map(|p| format!("{prefix}{p}")).collect();
        if fetch_config {
            repo_paths.push(CONFIG_REPO_PATH.to_string());
        }
        let contents = if repo_paths.is_empty() { HashMap::new() } else { self.fetch_files(&link, &repo_paths).await? };

        // 6. 지우거나 덮어쓰기 전에 백업.
        let backup_count = y_backups.len() + raw_backups.len();
        if let Some(dir) = self.backup_items(&y_backups, &raw_backups) {
            self.notice(NoticeKind::BackedUp, None, backup_count, Some(dir));
        }

        // 7. 지운 문서: 로컬 Y와 세션을 정리하고 알린 뒤 파일을 지운다.
        let mut deletes = Vec::new();
        {
            let mut guard = lock(&self.core);
            let core = &mut *guard;
            let reason = if same_head || first { "hidden" } else { "deleted" };
            for id in &removed_ids {
                if let Some(entry) = core.docs.remove(id) {
                    let gone = Frame::new(FrameKind::Gone, id).with_json(&json!({ "reason": reason }));
                    if let Ok(bytes) = gone.encode() {
                        for session in &entry.sessions {
                            if let Some(info) = core.sessions.remove(session) {
                                (info.sink)(bytes.clone());
                            }
                        }
                    }
                    if entry.join != super::session::Join::None
                        && let Some(out) = &core.out
                    {
                        let _ = out.send(super::session::Out::Frame(Frame::new(FrameKind::Leave, id)));
                    }
                }
                deletes.push(self.log.send(LogOp::Delete(id.clone())));
            }
            core.schedule_background();
        }
        for done in deletes {
            let _ = done.await;
        }
        if removed_count > 0 {
            let reason = if first || same_head { NoticeReason::Hidden } else { NoticeReason::Deleted };
            self.notice(NoticeKind::Removed, Some(reason), removed_count, None);
        }
        for path in &remove_paths {
            remove_file(&md::fs_path(self.docs_dir(), path));
            changed.push(path.clone());
            touched.push(path.clone());
        }

        // 8. 받은 내용 쓰기.
        for path in &fetch_files {
            if let Some(bytes) = contents.get(&format!("{prefix}{path}")) {
                write_file(&md::fs_path(self.docs_dir(), path), bytes)?;
                changed.push(path.clone());
            }
        }
        if let Some(bytes) = contents.get(CONFIG_REPO_PATH) {
            write_file(&config_path, bytes)?;
        }
        for (id, path) in &fetch_bases {
            if let Some(bytes) = contents.get(&format!("{prefix}{path}")) {
                self.store.save_base(id, bytes)?;
                let _ = self.write_md_locked(id, true);
                changed.push(path.clone());
            }
        }
        for dir in &new.dirs {
            let _ = fs::create_dir_all(md::fs_path(self.docs_dir(), dir));
        }
        self.cleanup_dirs(&touched, &keep_dirs);

        changed.sort();
        changed.dedup();
        if !changed.is_empty() {
            self.emit(SyncEvent::DocsChanged(DocsChanged { paths: changed, moves: Vec::new() }));
        }
        self.store.write_manifest(&manifest)?;
        drop(fs_guard);
        Ok(manifest.head)
    }

    fn backup_item_at(core: &super::Core, doc_id: &str, path: &str) -> Option<super::session::BackupItem> {
        core.docs.get(doc_id).map(|e| (path.to_string(), doc_id.to_string(), e.state()))
    }

    /// 회수: 링크를 `revoked`로 두고, 파일을 지우는 경우 manifest의 문서 폴더 파일과 로컬 Y를 지운다(보내지 않은 변경은 백업).
    pub(crate) async fn revoke(self: &Arc<Self>, keep_files: bool) {
        let fs_guard = self.fs_lock.lock().await;
        self.set_state(super::SyncState::Revoked);
        if !keep_files {
            let prefix = self.ctx.docs_repo_prefix();
            let manifest = self.store.read_manifest().ok().flatten();
            let (items, paths) = {
                let core = lock(&self.core);
                let items: Vec<_> = core
                    .docs
                    .iter()
                    .filter(|(_, e)| e.unsaved())
                    .filter_map(|(id, e)| {
                        let path = core.paths.get(id).cloned().or_else(|| e.path.clone())?;
                        Some((path, id.clone(), e.state()))
                    })
                    .collect();
                (items, core.paths.clone())
            };
            let backup_count = items.len();
            let backup_dir = self.backup_items(&items, &[]);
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
                core.paths.clear();
            }
            let _ = self.log.send(LogOp::Barrier).await;
            for path in &files {
                remove_file(&md::fs_path(self.docs_dir(), path));
            }
            self.cleanup_dirs(&files, &HashSet::new());
            let _ = self.store.delete_all();
            self.emit(SyncEvent::DocsChanged(DocsChanged { paths: Vec::new(), moves: Vec::new() }));
        }
        drop(fs_guard);
        self.emit(SyncEvent::ServerLinkChanged);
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
        let timeout = self.client.options().request_timeout;
        let response: TreeOpResponse = self.client.project_request(link, Method::POST, "tree/ops", Some(body), timeout).await?;
        // Why: 반환 head까지 맞춘 뒤 돌아와야 화면이 바로 새 경로를 열 수 있다.
        for _ in 0..10 {
            if self.reconcile_now().await? == response.head {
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
                core.docs.values().any(|e| e.unsaved())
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
