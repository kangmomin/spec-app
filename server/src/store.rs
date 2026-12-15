//! 프로젝트 저장소(bare Git) 검사와 받기 데이터. 모두 blocking 함수라 부르는 쪽이 `spawn_blocking`으로 부른다.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use git2::{ObjectType, Oid, Repository, RepositoryInitOptions};
use sha1::{Digest, Sha1};
use spec_core::access::{Access, Grant, Role, access};
use spec_core::project::{CONFIG_FILE, CONFIG_VERSION, Config, GITKEEP, SPEC_DIR, validate_prefix};
use spec_core::relpath::RelPath;
use spec_core::tree_rules::{EntryKind, check_entry, check_siblings};

/// 검사 실패. HTTP 응답 코드와 1:1로 대응한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// 409 `QUOTA` (크기·객체 상한)
    Quota(String),
    /// 413 `TOO_LARGE` (문서 1개 상한, message에 경로)
    TooLarge(String),
    /// 400 `INVALID_PROJECT` (빠진 객체, 트리 이름·mode, config, message에 경로)
    Invalid(String),
    /// 서버 쪽 입출력 실패
    Io(String),
}

impl From<std::io::Error> for StoreError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackLimits {
    /// 객체 1개·delta 결과 1개의 상한 (`OBJECT_MAX_BYTES`)
    pub object_max_bytes: u64,
    /// 풀어 낸 크기 합계 상한 (2 × `PROJECT_MAX_BYTES`)
    pub total_max_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackStats {
    /// 실제로 센 객체 수(헤더 값이 아님)
    pub objects: u64,
    /// 풀어 낸 크기 합계(delta는 결과 크기)
    pub inflated_bytes: u64,
}

/// 트리 1개를 걸을 때 방문하는 항목(파일+폴더) 수 기본 상한 (`TREE_MAX_ENTRIES`).
pub const DEFAULT_TREE_MAX_ENTRIES: u64 = 100_000;
/// pack 1개의 객체 수 기본 상한 (`PACK_MAX_OBJECTS`).
pub const DEFAULT_PACK_MAX_OBJECTS: u64 = 1_000_000;
/// 저장소 기준 경로 1개의 길이 상한(UTF-8 bytes).
pub const MAX_PATH_BYTES: usize = 4096;

const MAIN_REF: &str = "refs/heads/main";
const MAX_TREE_DEPTH: usize = 64;
const OBJ_OFS_DELTA: u8 = 6;
const OBJ_REF_DELTA: u8 = 7;

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::Invalid(message.into())
}

fn broken_pack() -> StoreError {
    invalid("pack 형식이 올바르지 않습니다")
}

fn object_quota(limit: u64) -> StoreError {
    StoreError::Quota(format!(
        "파일 1개의 크기 상한({} MiB)을 넘었습니다",
        limit / (1024 * 1024)
    ))
}

// Why: 읽은 바이트를 그대로 SHA-1에 넣어 끝의 checksum을 따로 다시 읽지 않고 확인한다.
struct HashingReader<R> {
    inner: BufReader<R>,
    hasher: Sha1,
}

impl<R: Read> HashingReader<R> {
    fn byte(&mut self) -> Result<u8, StoreError> {
        let mut b = [0u8; 1];
        self.read_exact(&mut b).map_err(|_| broken_pack())?;
        Ok(b[0])
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read> BufRead for HashingReader<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        if let Ok(buf) = self.inner.fill_buf() {
            self.hasher.update(&buf[..amt.min(buf.len())]);
        }
        self.inner.consume(amt);
    }
}

fn read_delta_size(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let b = *bytes.get(*pos)?;
        *pos += 1;
        if shift > 63 {
            return None;
        }
        value |= u64::from(b & 0x7f) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            return Some(value);
        }
    }
}

/// zlib 스트림 1개를 끝까지 풀며 선언 크기와 같은지 확인한다. 앞 32바이트(delta 머리)를 돌려준다.
fn inflate_object<R: Read>(
    reader: &mut HashingReader<R>,
    declared: u64,
) -> Result<Vec<u8>, StoreError> {
    let decoder = flate2::bufread::ZlibDecoder::new(&mut *reader);
    // Why: 선언 크기보다 1바이트만 더 읽게 해서 거짓 크기를 바로 알아챈다(끝까지 풀지 않음).
    let mut limited = decoder.take(declared + 1);
    let mut head = Vec::with_capacity(32);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut produced = 0u64;
    loop {
        let n = limited.read(&mut chunk).map_err(|_| broken_pack())?;
        if n == 0 {
            break;
        }
        if head.len() < 32 {
            let take = (32 - head.len()).min(n);
            head.extend_from_slice(&chunk[..take]);
        }
        produced += n as u64;
    }
    if produced != declared {
        return Err(broken_pack());
    }
    Ok(head)
}

/// 올리기 처리 순서 5: pack을 끝까지 차례로 풀며 크기 상한을 검사하고 끝 SHA-1을 확인한다.
/// 객체 수 상한은 `DEFAULT_PACK_MAX_OBJECTS`.
pub fn precheck_pack<R: Read>(reader: R, limits: PackLimits) -> Result<PackStats, StoreError> {
    precheck_pack_with(reader, limits, DEFAULT_PACK_MAX_OBJECTS)
}

/// `precheck_pack`과 같고, pack 헤더의 객체 수가 `max_objects`를 넘으면 풀기 전에 `Quota`.
pub fn precheck_pack_with<R: Read>(
    reader: R,
    limits: PackLimits,
    max_objects: u64,
) -> Result<PackStats, StoreError> {
    let mut r = HashingReader {
        inner: BufReader::with_capacity(64 * 1024, reader),
        hasher: Sha1::new(),
    };
    let mut header = [0u8; 12];
    r.read_exact(&mut header).map_err(|_| broken_pack())?;
    let version = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    if &header[..4] != b"PACK" || !(version == 2 || version == 3) {
        return Err(broken_pack());
    }
    let declared_count = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    // Why: 아래 반복은 헤더 수만큼만 읽으므로 헤더 값이 거짓이면 형식·checksum 검사에서 실패한다.
    if u64::from(declared_count) > max_objects {
        return Err(StoreError::Quota(format!(
            "pack 객체 수가 상한({max_objects}개)을 넘었습니다"
        )));
    }

    let mut stats = PackStats {
        objects: 0,
        inflated_bytes: 0,
    };
    for _ in 0..declared_count {
        let mut b = r.byte()?;
        let kind = (b >> 4) & 0x07;
        let mut size = u64::from(b & 0x0f);
        let mut shift = 4u32;
        while b & 0x80 != 0 {
            b = r.byte()?;
            if shift > 57 {
                return Err(broken_pack());
            }
            size |= u64::from(b & 0x7f) << shift;
            shift += 7;
        }
        match kind {
            1..=4 => {}
            OBJ_OFS_DELTA => {
                let mut c = r.byte()?;
                let mut steps = 0;
                while c & 0x80 != 0 {
                    steps += 1;
                    if steps > 9 {
                        return Err(broken_pack());
                    }
                    c = r.byte()?;
                }
            }
            OBJ_REF_DELTA => {
                let mut base = [0u8; 20];
                r.read_exact(&mut base).map_err(|_| broken_pack())?;
            }
            _ => return Err(broken_pack()),
        }
        if size > limits.object_max_bytes {
            return Err(object_quota(limits.object_max_bytes));
        }
        let head = inflate_object(&mut r, size)?;
        let result_size = if kind == OBJ_OFS_DELTA || kind == OBJ_REF_DELTA {
            let mut pos = 0;
            read_delta_size(&head, &mut pos).ok_or_else(broken_pack)?;
            read_delta_size(&head, &mut pos).ok_or_else(broken_pack)?
        } else {
            size
        };
        if result_size > limits.object_max_bytes {
            return Err(object_quota(limits.object_max_bytes));
        }
        stats.objects += 1;
        stats.inflated_bytes += result_size;
        if stats.inflated_bytes > limits.total_max_bytes {
            return Err(StoreError::Quota(
                "프로젝트를 풀어 낸 크기가 상한을 넘었습니다".into(),
            ));
        }
    }

    let expected = std::mem::take(&mut r.hasher).finalize();
    let mut trailer = [0u8; 20];
    r.inner
        .read_exact(&mut trailer)
        .map_err(|_| broken_pack())?;
    if expected.as_slice() != trailer {
        return Err(invalid("pack checksum이 맞지 않습니다"));
    }
    if !r.inner.fill_buf()?.is_empty() {
        return Err(broken_pack());
    }
    Ok(stats)
}

/// 올리기 처리 순서 6: bare 저장소 `repo_dir`에 `pack_file`을 `git2::Indexer`(verify=true)로 넣는다.
/// 빠진 객체가 있으면 `Invalid`.
pub fn index_pack(repo_dir: &Path, pack_file: &Path) -> Result<(), StoreError> {
    let repo = open_bare(repo_dir)?;
    let odb = repo.odb().map_err(io_error)?;
    let pack_dir = repo_dir.join("objects").join("pack");
    std::fs::create_dir_all(&pack_dir)?;
    // Why: 기본 mode(0444)는 Windows에서 읽기 전용이 되어 실패한 임시 저장소를 지우지 못한다.
    let mut indexer = git2::Indexer::new(Some(&odb), &pack_dir, 0o644, true).map_err(io_error)?;
    let mut file = File::open(pack_file)?;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        indexer
            .write_all(&chunk[..n])
            .map_err(|e| invalid(format!("pack을 읽지 못했습니다: {e}")))?;
    }
    indexer
        .commit()
        .map_err(|e| invalid(format!("이력에 빠진 객체가 있습니다: {}", e.message())))?;
    Ok(())
}

pub(crate) fn io_error(err: git2::Error) -> StoreError {
    StoreError::Io(err.message().to_string())
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn path_quota(path: &str) -> StoreError {
    let shown: String = path.chars().take(80).collect();
    StoreError::Quota(format!(
        "경로 길이가 상한({MAX_PATH_BYTES} bytes)을 넘었습니다: {shown}…"
    ))
}

/// 트리를 검사하며 파일(blob) 경로를 모은다.
// Why: 같은 하위 트리를 여러 이름으로 가리키면 작은 pack으로도 방문 경로가 2^깊이로 늘어나므로 방문 항목 수를 센다.
struct TreeWalk<'r> {
    repo: &'r Repository,
    max_entries: u64,
    entries: u64,
    files: Vec<(String, Oid)>,
}

impl<'r> TreeWalk<'r> {
    fn new(repo: &'r Repository, max_entries: u64) -> Self {
        Self {
            repo,
            max_entries,
            entries: 0,
            files: Vec::new(),
        }
    }

    fn walk(&mut self, tree: Oid, dir: &str, depth: usize) -> Result<(), StoreError> {
        if depth > MAX_TREE_DEPTH {
            return Err(invalid(format!("폴더가 너무 깊습니다: {dir}")));
        }
        let tree = self
            .repo
            .find_tree(tree)
            .map_err(|_| invalid(format!("트리를 읽지 못했습니다: {dir}")))?;
        self.entries += tree.len() as u64;
        if self.entries > self.max_entries {
            return Err(StoreError::Quota(format!(
                "프로젝트의 파일·폴더 수가 상한({}개)을 넘었습니다. 같은 폴더를 여러 이름으로 가리키는 경우도 따로 셉니다",
                self.max_entries
            )));
        }
        let mut names = Vec::with_capacity(tree.len());
        for entry in tree.iter() {
            let name = std::str::from_utf8(entry.name_bytes())
                .map_err(|_| invalid(format!("UTF-8이 아닌 이름이 있습니다: {dir}")))?
                .to_string();
            names.push(name);
        }
        check_siblings(dir, names.iter().map(String::as_str)).map_err(|e| invalid(e.message))?;
        for (entry, name) in tree.iter().zip(&names) {
            let path = join(dir, name);
            if path.len() > MAX_PATH_BYTES {
                return Err(path_quota(&path));
            }
            let kind = match entry.filemode() {
                0o100644 | 0o100755 => EntryKind::File,
                0o040000 => EntryKind::Dir,
                _ => return Err(invalid(format!("허용되지 않는 항목입니다: {path}"))),
            };
            check_entry(dir, name, kind).map_err(|e| invalid(e.message))?;
            match kind {
                EntryKind::File => self.files.push((path, entry.id())),
                EntryKind::Dir => self.walk(entry.id(), &path, depth + 1)?,
            }
        }
        Ok(())
    }
}

fn walk_tree(
    repo: &Repository,
    tree: Oid,
    max_entries: u64,
) -> Result<Vec<(String, Oid)>, StoreError> {
    let mut walk = TreeWalk::new(repo, max_entries);
    walk.walk(tree, "", 0)?;
    Ok(walk.files)
}

/// 올리기 처리 순서 7: 트리 전체의 이름(`tree_rules`)과 mode(100644·100755·040000)를 검사한다.
/// 항목 수 상한은 `DEFAULT_TREE_MAX_ENTRIES`.
pub fn check_tree(repo: &Repository, tree: Oid) -> Result<(), StoreError> {
    check_tree_with(repo, tree, DEFAULT_TREE_MAX_ENTRIES)
}

/// `check_tree`와 같고, 방문 항목(파일+폴더) 수가 `max_entries`를 넘거나 경로가
/// `MAX_PATH_BYTES`를 넘으면 `Quota`.
pub fn check_tree_with(repo: &Repository, tree: Oid, max_entries: u64) -> Result<(), StoreError> {
    walk_tree(repo, tree, max_entries).map(|_| ())
}

/// 올리기 처리 순서 8: `.spec/config.json` 내용을 파싱·검사한다.
pub fn parse_config(bytes: &[u8]) -> Result<Config, StoreError> {
    let config: Config = serde_json::from_slice(bytes)
        .map_err(|e| invalid(format!(".spec/config.json 형식이 올바르지 않습니다: {e}")))?;
    if config.version == 0 || config.version > CONFIG_VERSION {
        return Err(invalid(format!(
            "지원하지 않는 config version입니다: {}",
            config.version
        )));
    }
    validate_prefix(&config.prefix).map_err(|e| invalid(e.message))?;
    let name_len = config.name.chars().count();
    if config.name.trim().is_empty() || name_len > 100 {
        return Err(invalid("프로젝트 이름은 1~100자입니다"));
    }
    if config.docs_root != "." && RelPath::parse_non_empty(&config.docs_root).is_err() {
        return Err(invalid(format!(
            "문서 폴더 경로가 올바르지 않습니다: {}",
            config.docs_root
        )));
    }
    Ok(config)
}

fn config_path() -> String {
    format!("{SPEC_DIR}/{CONFIG_FILE}")
}

pub(crate) fn read_config_at(
    repo: &Repository,
    tree: &git2::Tree<'_>,
) -> Result<Config, StoreError> {
    let entry = tree
        .get_path(Path::new(&config_path()))
        .map_err(|_| invalid(".spec/config.json이 없습니다"))?;
    let blob = repo
        .find_blob(entry.id())
        .map_err(|_| invalid(".spec/config.json이 파일이 아닙니다"))?;
    parse_config(blob.content())
}

/// 올리기 처리 순서 7~9: head가 commit인지, 트리, config, 문서 blob 크기(≤ `doc_max_bytes`)를 차례로 검사한다.
/// 트리 항목 수 상한은 `DEFAULT_TREE_MAX_ENTRIES`.
pub fn validate_head(
    repo: &Repository,
    head: Oid,
    doc_max_bytes: u64,
) -> Result<Config, StoreError> {
    validate_head_with(repo, head, doc_max_bytes, DEFAULT_TREE_MAX_ENTRIES)
}

/// `validate_head`와 같고, 트리 항목 수 상한으로 `tree_max_entries`를 쓴다.
pub fn validate_head_with(
    repo: &Repository,
    head: Oid,
    doc_max_bytes: u64,
    tree_max_entries: u64,
) -> Result<Config, StoreError> {
    let commit = repo
        .find_commit(head)
        .map_err(|_| invalid(format!("head가 commit이 아닙니다: {head}")))?;
    let tree = commit
        .tree()
        .map_err(|_| invalid("head의 트리를 읽지 못했습니다"))?;
    let files = walk_tree(repo, tree.id(), tree_max_entries)?;
    let config = read_config_at(repo, &tree)?;
    let odb = repo.odb().map_err(io_error)?;
    // 문서뿐 아니라 트리의 모든 파일에 같은 크기 상한을 둔다(.gitignore 등도 작아야 정상).
    for (path, oid) in &files {
        let (size, _) = odb
            .read_header(*oid)
            .map_err(|_| invalid(format!("파일을 읽지 못했습니다: {path}")))?;
        if size as u64 > doc_max_bytes {
            return Err(StoreError::TooLarge(format!(
                "문서 크기 상한({} MiB)을 넘었습니다: {path}",
                doc_max_bytes / (1024 * 1024)
            )));
        }
    }
    Ok(config)
}

fn is_visible(access_level: Access) -> bool {
    access_level >= Access::View
}

/// 받기 데이터: `remoteUrl=null`, `folderPrefixes`는 볼 수 있는 폴더만, `lastNumbers`는 그 접두어 + 프로젝트 접두어만.
pub fn filter_config(config: &Config, role: Option<Role>, grants: &[Grant]) -> Config {
    let folder_prefixes: std::collections::BTreeMap<String, String> = config
        .folder_prefixes
        .iter()
        .filter(|(folder, _)| is_visible(access(role, grants, folder)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let last_numbers = config
        .last_numbers
        .iter()
        .filter(|(prefix, _)| {
            **prefix == config.prefix || folder_prefixes.values().any(|p| p == *prefix)
        })
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    Config {
        version: config.version,
        name: config.name.clone(),
        prefix: config.prefix.clone(),
        docs_root: config.docs_root.clone(),
        folder_prefixes,
        last_numbers,
        remote_url: None,
    }
}

// ===== 저장소 열기·만들기 =====

pub fn open_bare(repo_dir: &Path) -> Result<Repository, StoreError> {
    Repository::open_bare(repo_dir).map_err(io_error)
}

/// `main`이 가리키는 commit.
pub fn head_of(repo: &Repository) -> Result<Oid, StoreError> {
    repo.refname_to_id(MAIN_REF).map_err(io_error)
}

/// 올리기 6~9를 차례로 한다: `tmp_dir` 안에 bare 저장소를 만들고 pack을 넣은 뒤 head를 검사한다.
/// 성공하면 `main`·HEAD를 head로 맞춘 저장소 폴더(아직 `tmp_dir` 안)와 config를 돌려준다.
pub fn prepare_repo(
    tmp_dir: &Path,
    pack_file: &Path,
    head: Oid,
    doc_max_bytes: u64,
    tree_max_entries: u64,
) -> Result<(tempfile::TempDir, Config), StoreError> {
    let dir = tempfile::Builder::new()
        .suffix(".git")
        .tempdir_in(tmp_dir)?;
    {
        let mut opts = RepositoryInitOptions::new();
        opts.bare(true).initial_head("main");
        Repository::init_opts(dir.path(), &opts).map_err(io_error)?;
    }
    index_pack(dir.path(), pack_file)?;
    // Why: Indexer가 만든 pack은 새로 연 저장소에서만 보인다. rename 전에 핸들을 모두 닫는다.
    let config = {
        let repo = open_bare(dir.path())?;
        let config = validate_head_with(&repo, head, doc_max_bytes, tree_max_entries)?;
        repo.reference(MAIN_REF, head, true, "upload")
            .map_err(io_error)?;
        repo.set_head(MAIN_REF).map_err(io_error)?;
        config
    };
    Ok((dir, config))
}

/// 받기 pack: `{repo}/cache/{head}.pack`에 1번 만들고(`tmp_dir`의 임시 파일 → rename) 그 경로를 돌려준다.
/// `tmp_dir`은 `repo_dir`과 같은 파일 시스템이어야 한다.
pub fn cached_pack(repo_dir: &Path, tmp_dir: &Path) -> Result<(Oid, PathBuf), StoreError> {
    let repo = open_bare(repo_dir)?;
    let head = head_of(&repo)?;
    let cache = repo_dir.join("cache");
    let path = cache.join(format!("{head}.pack"));
    if path.is_file() {
        return Ok((head, path));
    }
    std::fs::create_dir_all(&cache)?;
    std::fs::create_dir_all(tmp_dir)?;
    // Why: 만들다 서버가 멈추면 남는 임시 파일을 시작 때 `tmp/` 정리로 지우기 위해 `tmp/`에 만든다.
    let mut tmp = tempfile::NamedTempFile::new_in(tmp_dir)?;
    {
        let mut pb = repo.packbuilder().map_err(io_error)?;
        pb.set_threads(1);
        let mut walk = repo.revwalk().map_err(io_error)?;
        walk.push(head).map_err(io_error)?;
        pb.insert_walk(&mut walk).map_err(io_error)?;
        let mut write_err = None;
        let file = tmp.as_file_mut();
        pb.foreach(|chunk| match file.write_all(chunk) {
            Ok(()) => true,
            Err(e) => {
                write_err = Some(e);
                false
            }
        })
        .map_err(io_error)?;
        if let Some(e) = write_err {
            return Err(e.into());
        }
    }
    tmp.as_file().sync_all()?;
    // Why: 같은 head를 동시에 만들면 먼저 끝난 쪽이 이긴다. 내용이 같으므로 덮어써도 된다.
    if let Err(e) = tmp.persist(&path)
        && !path.is_file()
    {
        return Err(e.error.into());
    }
    Ok((head, path))
}

/// 받기 files: 볼 수 있는 문서, 볼 수 있는 폴더의 `.gitkeep`, `.gitignore`, `.gitattributes`를
/// `{head, config, files:[{path, contentBase64}]}` JSON으로 `out`에 차례로 쓴다.
/// 트리 항목 수 상한은 `tree_max_entries`(올리기와 같은 값).
pub fn write_files_json<W: Write>(
    repo_dir: &Path,
    role: Option<Role>,
    grants: &[Grant],
    tree_max_entries: u64,
    out: &mut W,
) -> Result<(), StoreError> {
    let repo = open_bare(repo_dir)?;
    let head = head_of(&repo)?;
    let tree = repo
        .find_commit(head)
        .and_then(|c| c.tree())
        .map_err(io_error)?;
    let config = read_config_at(&repo, &tree).map_err(|e| StoreError::Io(format!("{e:?}")))?;
    let files = walk_tree(&repo, tree.id(), tree_max_entries)
        .map_err(|e| StoreError::Io(format!("{e:?}")))?;

    let filtered = filter_config(&config, role, grants);
    let config_json =
        serde_json::to_string(&filtered).map_err(|e| StoreError::Io(e.to_string()))?;
    write!(
        out,
        "{{\"head\":\"{head}\",\"config\":{config_json},\"files\":["
    )?;
    let mut first = true;
    for (path, oid) in files {
        if !file_visible(&path, &config.docs_root, role, grants) {
            continue;
        }
        let blob = repo.find_blob(oid).map_err(io_error)?;
        let path_json = serde_json::to_string(&path).map_err(|e| StoreError::Io(e.to_string()))?;
        if !first {
            out.write_all(b",")?;
        }
        first = false;
        write!(
            out,
            "{{\"path\":{path_json},\"contentBase64\":\"{}\"}}",
            STANDARD.encode(blob.content())
        )?;
    }
    out.write_all(b"]}")?;
    out.flush()?;
    Ok(())
}

pub(crate) fn docs_relative<'a>(path: &'a str, docs_root: &str) -> Option<&'a str> {
    if docs_root == "." {
        return Some(path);
    }
    path.strip_prefix(docs_root)?.strip_prefix('/')
}

pub(crate) fn file_visible(
    path: &str,
    docs_root: &str,
    role: Option<Role>,
    grants: &[Grant],
) -> bool {
    if path == ".gitignore" || path == ".gitattributes" {
        return true;
    }
    if path.starts_with(&format!("{SPEC_DIR}/")) {
        return false;
    }
    let Some(rel) = docs_relative(path, docs_root) else {
        // Why: 문서 폴더 밖 파일은 grant 경로로 판정할 수 없으므로 project 관계가 있을 때만 준다.
        return role.is_some();
    };
    match rel.rsplit_once('/') {
        Some((folder, GITKEEP)) => is_visible(access(role, grants, folder)),
        None if rel == GITKEEP => is_visible(access(role, grants, "")),
        _ => is_visible(access(role, grants, rel)),
    }
}

/// 멤버 초대 대상(폴더·문서)이 HEAD 트리에 있는지. `path`는 docs root 기준.
pub fn target_exists(repo_dir: &Path, path: &str, want_dir: bool) -> Result<bool, StoreError> {
    let repo = open_bare(repo_dir)?;
    let head = head_of(&repo)?;
    let tree = repo
        .find_commit(head)
        .and_then(|c| c.tree())
        .map_err(io_error)?;
    let config = read_config_at(&repo, &tree).map_err(|e| StoreError::Io(format!("{e:?}")))?;
    let full = if config.docs_root == "." {
        path.to_string()
    } else {
        format!("{}/{path}", config.docs_root)
    };
    let Ok(entry) = tree.get_path(Path::new(&full)) else {
        return Ok(false);
    };
    let kind = entry.kind();
    Ok(if want_dir {
        kind == Some(ObjectType::Tree)
    } else {
        kind == Some(ObjectType::Blob)
    })
}

// ===== 서버 쓰기(트리 조작·기록) =====

/// HEAD 트리의 blob 크기 합(프로젝트 크기). 이력은 세지 않는다.
pub fn head_blob_size(repo_dir: &Path, head: Oid, max_entries: u64) -> Result<u64, StoreError> {
    let repo = open_bare(repo_dir)?;
    let tree = repo
        .find_commit(head)
        .and_then(|c| c.tree())
        .map_err(io_error)?;
    let odb = repo.odb().map_err(io_error)?;
    let mut total = 0u64;
    let mut seen = 0u64;
    let mut stack = vec![tree.id()];
    while let Some(id) = stack.pop() {
        let tree = repo.find_tree(id).map_err(io_error)?;
        seen += tree.len() as u64;
        if seen > max_entries {
            return Err(StoreError::Quota(format!(
                "프로젝트의 파일·폴더 수가 상한({max_entries}개)을 넘었습니다"
            )));
        }
        for entry in tree.iter() {
            match entry.kind() {
                Some(ObjectType::Tree) => stack.push(entry.id()),
                Some(ObjectType::Blob) => {
                    let (size, _) = odb.read_header(entry.id()).map_err(io_error)?;
                    total += size as u64;
                }
                _ => {}
            }
        }
    }
    Ok(total)
}

/// `main`을 `head`로 되돌린다(중단·실패한 쓰기 복구).
pub fn set_main(repo_dir: &Path, head: Oid) -> Result<(), StoreError> {
    let repo = open_bare(repo_dir)?;
    repo.reference(MAIN_REF, head, true, "spec: revert")
        .map_err(io_error)?;
    Ok(())
}

/// 받기 pack 캐시에서 `keep` head의 파일만 남긴다.
pub fn prune_pack_cache(repo_dir: &Path, keep: Oid) -> std::io::Result<()> {
    let cache = repo_dir.join("cache");
    let entries = match std::fs::read_dir(&cache) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let keep_name = format!("{keep}.pack");
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy() != keep_name {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
