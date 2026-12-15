//! 올리기(PackBuilder), 받기(full·partial), 받은 경로 재검증, 실패 때 만든 항목만 정리.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Seek, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use serde::Deserialize;
use spec_core::author::Author;
use spec_core::project::{self, CONFIG_FILE, Config, GITKEEP, ProjectCtx, ProjectInfo, SPEC_DIR, validate_prefix};
use spec_core::relpath::RelPath;
use spec_core::tree_rules::{EntryKind, check_entry, check_file_path, check_siblings};
use spec_core::vcs::{record, repo};
use spec_core::{AppError, ErrorCode, fsio};

use super::{
    AccessBody, LinkState, ServerClient, ServerLink, ServerProject, Session, UPLOAD_KEY_FILE, bad_response,
    ensure_excluded, is_project_id, read_json, write_link,
};
use crate::account::{Me, base64url, login};
use crate::commands::{ProjectState, blocking};
use crate::recent;
use crate::remote::keys::now;

const ALREADY_UPLOADED_MESSAGE: &str = "이미 서버에 올린 프로젝트입니다";
const UNRECORDED_MESSAGE: &str = "기록하지 않은 변경이 있습니다. 먼저 변경을 기록하십시오";
const NO_PROJECT_MESSAGE: &str = "열린 프로젝트가 없습니다";
const PERMISSION_CHANGED_MESSAGE: &str = "권한이 바뀌었습니다. 목록을 다시 여십시오";
const NOT_EMPTY_MESSAGE: &str = "빈 폴더를 선택하십시오";
const ABSOLUTE_MESSAGE: &str = "폴더 경로는 절대 경로여야 합니다";
const HEAD_INVALID_MESSAGE: &str = "서버가 보낸 프로젝트 기록이 올바르지 않습니다";
const FILES_INVALID_MESSAGE: &str = "서버가 보낸 파일이 올바르지 않습니다";
const DOWNLOAD_COMMIT_MESSAGE: &str = "서버에서 받기";
const PROJECT_NAME_MAX: usize = 100;

// ---------- 올리기 ----------

struct Prepared {
    root: PathBuf,
    key: String,
    head: String,
    pack: Vec<u8>,
}

/// 잠금 안에서 상태 검사·pack 생성, 잠금 밖에서 `check` → 전송.
pub async fn upload_project(client: &ServerClient, project: &ProjectState) -> Result<ServerLink, AppError> {
    let session = client.account_session()?;
    let guard = project.0.lock().await;
    let ctx = guard.clone().ok_or_else(|| AppError::new(ErrorCode::NotAProject, NO_PROJECT_MESSAGE))?;
    let Some(_claim) = client.claim_upload(ctx.root()) else {
        return Err(AppError::new(ErrorCode::AlreadyUploaded, ALREADY_UPLOADED_MESSAGE));
    };
    let prepared = blocking(move || prepare_upload(&ctx)).await;
    drop(guard);
    let prepared = prepared?;

    let check = client
        .http()?
        .post(format!("{}/api/projects/check", session.origin))
        .header("Idempotency-Key", &prepared.key)
        .json(&serde_json::json!({ "sizeBytes": prepared.pack.len() }))
        .timeout(client.options().request_timeout);
    let checked = client.send(&session, check).await?;
    // Why: 200 = 같은 키로 이미 올린 프로젝트가 있다(응답을 잃은 재시도). 본문을 다시 보내지 않고 연결만 한다.
    let created: ServerProject = if checked.status() == reqwest::StatusCode::OK {
        read_json(checked).await?
    } else {
        let post = client
            .transfer_http()?
            .post(format!("{}/api/projects", session.origin))
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header("X-Spec-Head", &prepared.head)
            .header("Idempotency-Key", &prepared.key)
            .body(prepared.pack)
            .timeout(client.options().transfer_timeout);
        read_json(client.send(&session, post).await?).await?
    };
    if !is_project_id(&created.id) {
        return Err(bad_response());
    }
    let link = ServerLink {
        server_url: session.origin.clone(),
        project_id: created.id,
        role: created.role,
        grants: Vec::new(),
        state: LinkState::Fresh,
    };
    let root = prepared.root;
    let saved = link.clone();
    blocking(move || write_link(&root, &saved)).await?;
    Ok(link)
}

fn prepare_upload(ctx: &ProjectCtx) -> Result<Prepared, AppError> {
    let root = ctx.root().to_path_buf();
    if root.join(SPEC_DIR).join(super::LINK_FILE).exists() {
        return Err(AppError::new(ErrorCode::AlreadyUploaded, ALREADY_UPLOADED_MESSAGE));
    }
    if record::get_status(ctx)?.has_changes {
        return Err(AppError::new(ErrorCode::UnrecordedChanges, UNRECORDED_MESSAGE));
    }
    // Why: 키 파일을 만들기 전에 제외 목록에 넣어야 키 파일이 기록 안 한 변경으로 보이지 않는다.
    ensure_excluded(&root)?;
    let key = upload_key(&root)?;
    let repo = repo::open_repo(&root)?;
    let head = repo::head_commit(&repo)?.ok_or_else(|| AppError::new(ErrorCode::NoChanges, "기록한 변경이 없습니다"))?.id();
    let mut walk = repo.revwalk()?;
    walk.push(head)?;
    let mut builder = repo.packbuilder()?;
    builder.set_threads(1);
    builder.insert_walk(&mut walk)?;
    let mut buf = git2::Buf::new();
    builder.write_buf(&mut buf)?;
    Ok(Prepared { root, key, head: head.to_string(), pack: buf.to_vec() })
}

fn is_upload_key(key: &str) -> bool {
    (22..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// Why: 키는 프로젝트마다 1번 만들고 재시도에 다시 쓴다. 응답을 잃어도 서버가 같은 프로젝트로 알아본다.
fn upload_key(root: &Path) -> Result<String, AppError> {
    let path = root.join(SPEC_DIR).join(UPLOAD_KEY_FILE);
    if let Ok(text) = fs::read_to_string(&path)
        && is_upload_key(text.trim())
    {
        return Ok(text.trim().to_string());
    }
    let key = base64url(&spec_remote_proto::random_bytes::<24>());
    fsio::write_atomic(&path, format!("{key}\n").as_bytes())?;
    Ok(key)
}

// ---------- 받기 ----------

#[derive(Deserialize)]
struct FilesBody {
    config: Config,
    files: Vec<FileEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileEntry {
    path: String,
    content_base64: String,
}

enum Received {
    Full { head: git2::Oid, pack: File },
    Partial { files: File, author: Author },
}

/// 이 명령이 만든 항목. 실패하면 역순으로 지운다.
enum Created {
    File(PathBuf),
    Dir(PathBuf),
    Tree(PathBuf),
}

/// 잠금 없이 받기·쓰기, 마지막 열기에서만 `ProjectState` 잠금 + 최근 목록.
pub async fn download_project(
    client: &ServerClient,
    project: &ProjectState,
    config_dir: &Path,
    project_id: &str,
    path: &str,
) -> Result<ProjectInfo, AppError> {
    let target = PathBuf::from(path);
    if path.trim().is_empty() || !target.is_absolute() {
        return Err(AppError::new(ErrorCode::NameInvalid, ABSOLUTE_MESSAGE));
    }
    let checked = target.clone();
    blocking(move || check_empty_dir(&checked)).await?;
    if !is_project_id(project_id) {
        return Err(AppError::not_found());
    }
    let session = client.account_session()?;
    let base = format!("{}/api/projects/{project_id}", session.origin);
    let access: AccessBody = {
        let request = client.http()?.get(format!("{base}/access")).timeout(client.options().request_timeout);
        read_json(client.send(&session, request).await?).await?
    };

    // Why: 프로젝트 관계가 있으면 이력 전체(pack), 폴더·문서 권한만 있으면 볼 수 있는 파일만 받는다.
    let received = if access.role.is_some() {
        let request = client.transfer_http()?.get(format!("{base}/pack")).timeout(client.options().transfer_timeout);
        let response = client.send(&session, request).await.map_err(|e| {
            if e.code == ErrorCode::Forbidden { AppError::new(ErrorCode::Forbidden, PERMISSION_CHANGED_MESSAGE) } else { e }
        })?;
        let head = response
            .headers()
            .get("x-spec-head")
            .and_then(|v| v.to_str().ok())
            .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|h| git2::Oid::from_str(h).ok())
            .ok_or_else(|| AppError::new(ErrorCode::Io, HEAD_INVALID_MESSAGE))?;
        Received::Full { head, pack: to_temp_file(response).await? }
    } else {
        let author = account_author(client, &session).await?;
        let request = client.transfer_http()?.get(format!("{base}/files")).timeout(client.options().transfer_timeout);
        let response = client.send(&session, request).await?;
        Received::Partial { files: to_temp_file(response).await?, author }
    };

    let link = ServerLink {
        server_url: session.origin.clone(),
        project_id: project_id.to_string(),
        role: access.role,
        grants: access.grants,
        state: LinkState::Fresh,
    };
    let root = target.clone();
    let created = blocking(move || {
        // Why: 받는 동안 다른 프로그램이 폴더에 무언가를 넣었을 수 있다. 쓰기 직전에 다시 확인한다.
        check_empty_dir(&root)?;
        let mut created = Vec::new();
        match write_received(&root, received, &link, &mut created) {
            Ok(()) => Ok(created),
            Err(e) => {
                undo_created(&created);
                Err(e)
            }
        }
    })
    .await?;

    let mut guard = project.0.lock().await;
    let (config_dir, path) = (config_dir.to_path_buf(), path.to_string());
    let opened = blocking(move || match project::open_project(&path) {
        Ok(ctx) => {
            let _ = recent::touch(&config_dir, &ctx, now());
            Ok(ctx)
        }
        Err(e) => {
            undo_created(&created);
            Err(e)
        }
    })
    .await?;
    let info = opened.info().clone();
    *guard = Some(opened);
    Ok(info)
}

fn check_empty_dir(target: &Path) -> Result<(), AppError> {
    if !target.is_dir() {
        return Err(AppError::not_found());
    }
    if fs::read_dir(target)?.next().is_some() {
        return Err(AppError::new(ErrorCode::PathNotEmpty, NOT_EMPTY_MESSAGE));
    }
    Ok(())
}

// Why: 일부 문서만 받으면 서버 이력이 없으므로 새 commit 1개를 계정 이름·이메일로 만든다.
async fn account_author(client: &ServerClient, session: &Session) -> Result<Author, AppError> {
    let request = client.http()?.get(format!("{}/api/me", session.origin)).timeout(client.options().request_timeout);
    let me: Me = read_json(client.send(session, request).await?).await?;
    Ok(Author { name: me.name, email: me.email })
}

// Why: 받은 본문을 메모리에 다 두지 않는다. 이름 없는 임시 파일은 닫으면 사라진다.
async fn to_temp_file(mut response: reqwest::Response) -> Result<File, AppError> {
    let mut file = tempfile::tempfile()?;
    while let Some(chunk) = response.chunk().await.map_err(|_| login::unreachable())? {
        file.write_all(&chunk)?;
    }
    file.rewind()?;
    Ok(file)
}

fn write_received(root: &Path, received: Received, link: &ServerLink, created: &mut Vec<Created>) -> Result<(), AppError> {
    match received {
        Received::Full { head, pack } => write_full(root, head, pack, created)?,
        Received::Partial { files, author } => write_partial(root, files, &author, created)?,
    }
    // Why: commit을 만든 뒤에 쓴다. 링크 파일은 제외 목록에 있어 기록되지 않는다.
    created.push(Created::File(root.join(SPEC_DIR).join(super::LINK_FILE)));
    write_link(root, link)
}

fn write_full(root: &Path, head: git2::Oid, pack: File, created: &mut Vec<Created>) -> Result<(), AppError> {
    created.push(Created::Tree(root.join(".git")));
    let repo = repo::init_repo(root)?;
    {
        let odb = repo.odb()?;
        let pack_dir = repo.path().join("objects").join("pack");
        // Why: verify=true는 빠진 객체가 있는 pack을 거부한다(이력 보존 보장).
        let mut indexer = git2::Indexer::new(Some(&odb), &pack_dir, 0, true)?;
        io::copy(&mut BufReader::new(pack), &mut indexer)?;
        indexer.commit()?;
        odb.refresh()?;
    }
    let commit = repo.find_commit(head).map_err(|_| AppError::new(ErrorCode::Io, HEAD_INVALID_MESSAGE))?;
    let tree = commit.tree()?;
    let mut paths = Vec::new();
    check_tree(&repo, &tree, "", &mut paths)?;
    for entry in tree.iter() {
        let name = entry.name().map_err(|_| AppError::new(ErrorCode::NameInvalid, FILES_INVALID_MESSAGE))?;
        let path = root.join(name);
        created.push(if entry.kind() == Some(git2::ObjectType::Tree) { Created::Tree(path) } else { Created::File(path) });
    }
    repo.reference(&format!("refs/heads/{}", repo::DEFAULT_BRANCH), head, true, DOWNLOAD_COMMIT_MESSAGE)?;
    // Why: checkout은 force로 덮어쓴다. 이 명령이 만든 `.git` 말고 다른 항목이 생겼으면 쓰지 않는다.
    check_only_git(root)?;
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))?;
    // Why: 이름 검사를 통과해도 실제 위치가 받는 폴더 밖이면(링크 등) 실패로 보고 만든 항목을 지운다.
    let root_canon = fs::canonicalize(root)?;
    for path in &paths {
        if !fs::canonicalize(root.join(path))?.starts_with(&root_canon) {
            return Err(AppError::outside());
        }
    }
    Ok(())
}

fn check_only_git(root: &Path) -> Result<(), AppError> {
    for entry in fs::read_dir(root)? {
        if entry?.file_name() != ".git" {
            return Err(AppError::new(ErrorCode::PathNotEmpty, NOT_EMPTY_MESSAGE));
        }
    }
    Ok(())
}

// Why: 받은 트리도 올리기와 같은 이름 규칙으로 검사한다. 일반 파일·폴더만 받는다(symlink·submodule 거부).
fn check_tree(repo: &git2::Repository, tree: &git2::Tree<'_>, dir: &str, paths: &mut Vec<String>) -> Result<(), AppError> {
    let mut names = Vec::new();
    for entry in tree.iter() {
        let name = entry.name().map_err(|_| AppError::new(ErrorCode::NameInvalid, FILES_INVALID_MESSAGE))?.to_string();
        let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
        match entry.filemode() {
            0o100644 | 0o100755 => check_entry(dir, &name, EntryKind::File)?,
            0o040000 => {
                check_entry(dir, &name, EntryKind::Dir)?;
                check_tree(repo, &repo.find_tree(entry.id())?, &path, paths)?;
            }
            _ => return Err(AppError::new(ErrorCode::NameInvalid, format!("사용할 수 없는 항목입니다: {path}"))),
        }
        names.push(name);
        paths.push(path);
    }
    check_siblings(dir, names.iter().map(String::as_str))
}

fn write_partial(root: &Path, files: File, author: &Author, created: &mut Vec<Created>) -> Result<(), AppError> {
    let body: FilesBody = serde_json::from_reader(BufReader::new(files)).map_err(|_| bad_response())?;
    let docs_root = check_config(&body.config)?;
    let decoded = check_files(&body.files)?;
    let root_canon = fs::canonicalize(root)?;

    for (path, bytes) in &decoded {
        write_new_file(root, &root_canon, path, bytes, created)?;
    }
    let mut config = serde_json::to_vec_pretty(&body.config).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    config.push(b'\n');
    write_new_file(root, &root_canon, &format!("{SPEC_DIR}/{CONFIG_FILE}"), &config, created)?;
    // Why: 볼 수 있는 문서가 없어도 문서 위치가 있어야 프로젝트로 열린다.
    let gitkeep = if docs_root.is_empty() { GITKEEP.to_string() } else { format!("{docs_root}/{GITKEEP}") };
    if !root.join(&gitkeep).exists() {
        write_new_file(root, &root_canon, &gitkeep, b"", created)?;
    }

    created.push(Created::Tree(root.join(".git")));
    let repo = repo::init_repo(root)?;
    let (mut index, tree_id) = repo::stage_all(&repo)?;
    repo::commit_index(&repo, &mut index, tree_id, None, author, DOWNLOAD_COMMIT_MESSAGE)?;
    Ok(())
}

/// 문서 위치(저장소 기준, `.`이면 `""`)를 돌려준다.
fn check_config(config: &Config) -> Result<String, AppError> {
    let invalid = || AppError::config_invalid("서버가 보낸 설정이 올바르지 않습니다");
    validate_prefix(&config.prefix).map_err(|_| invalid())?;
    let name = config.name.trim();
    if name.is_empty() || name.chars().count() > PROJECT_NAME_MAX {
        return Err(invalid());
    }
    if config.docs_root == "." {
        return Ok(String::new());
    }
    let docs_root = RelPath::parse_non_empty(&config.docs_root).map_err(|_| invalid())?;
    let mut dir = String::new();
    for segment in docs_root.as_str().split('/') {
        check_entry(&dir, segment, EntryKind::Dir).map_err(|_| invalid())?;
        dir = if dir.is_empty() { segment.to_string() } else { format!("{dir}/{segment}") };
    }
    Ok(dir)
}

// Why: 쓰기 전에 모든 경로를 검사한다. 하나라도 어긋나면 아무것도 만들지 않고 실패한다.
fn check_files(files: &[FileEntry]) -> Result<Vec<(String, Vec<u8>)>, AppError> {
    let config_path = format!("{SPEC_DIR}/{CONFIG_FILE}");
    let mut seen = HashSet::new();
    let mut children: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut decoded = Vec::with_capacity(files.len());
    for file in files {
        check_file_path(&file.path)?;
        if file.path == config_path || !seen.insert(file.path.as_str()) {
            return Err(AppError::new(ErrorCode::NameInvalid, format!("사용할 수 없는 이름입니다: {}", file.path)));
        }
        let mut dir = String::new();
        for segment in file.path.split('/') {
            children.entry(dir.clone()).or_default().insert(segment);
            dir = if dir.is_empty() { segment.to_string() } else { format!("{dir}/{segment}") };
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&file.content_base64)
            .map_err(|_| AppError::new(ErrorCode::Io, FILES_INVALID_MESSAGE))?;
        decoded.push((file.path.clone(), bytes));
    }
    for (dir, names) in &children {
        check_siblings(dir, names.iter().copied())?;
    }
    Ok(decoded)
}

fn write_new_file(root: &Path, root_canon: &Path, path: &str, bytes: &[u8], created: &mut Vec<Created>) -> Result<(), AppError> {
    let segments: Vec<&str> = path.split('/').collect();
    let (file_name, dirs) = segments.split_last().ok_or_else(AppError::name_invalid)?;
    let mut dir = root.to_path_buf();
    for segment in dirs {
        dir.push(segment);
        if !dir.exists() {
            fs::create_dir(&dir)?;
            created.push(Created::Dir(dir.clone()));
        }
    }
    // Why: 이름 검사를 통과해도 실제 위치가 받는 폴더 밖이면(링크 등) 쓰지 않는다.
    if !fs::canonicalize(&dir)?.starts_with(root_canon) {
        return Err(AppError::outside());
    }
    let target = dir.join(file_name);
    fsio::create_new(&target, bytes)?;
    created.push(Created::File(target));
    Ok(())
}

fn undo_created(created: &[Created]) {
    for item in created.iter().rev() {
        let _ = match item {
            Created::File(path) => fs::remove_file(path),
            Created::Dir(path) => fs::remove_dir(path),
            Created::Tree(path) if path.is_dir() => fs::remove_dir_all(path),
            Created::Tree(path) => fs::remove_file(path),
        };
    }
}
