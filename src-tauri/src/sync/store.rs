//! 로컬 sync 저장: `.spec/sync.json`, `.spec/sync/{serverProjectId}/state·base·manifest.json`, `.spec/sync/backup/`.

use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use serde::{Deserialize, Serialize};
use spec_core::collab::ydoc;
use spec_core::docs::sha256_hex;
use spec_core::project::SPEC_DIR;
use spec_core::{AppError, ErrorCode, fsio};
use yrs::updates::decoder::Decode;
use yrs::{ClientID, StateVector, Update};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSettings {
    pub enabled: bool,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestKind {
    Doc,
    File,
    Dir,
}

/// `GET /api/projects/{id}/manifest` 항목. `path`는 저장소 기준 경로.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestEntry {
    pub path: String,
    pub kind: ManifestKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<String>,
    pub oid: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syncable: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub head: String,
    pub config: serde_json::Value,
    pub entries: Vec<ManifestEntry>,
}

/// 문서 1개의 로컬 Y.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDoc {
    pub generation: String,
    /// 이 PC가 이 문서에 쓰는 고정 client id.
    pub client_id: u64,
    /// Y 전체 상태(v1 update).
    pub state: Vec<u8>,
    /// 서버가 `saved`로 알린 sv.
    pub acked_sv: Vec<u8>,
    /// 마지막으로 `.md`에 쓴 sv.
    pub md_sv: Vec<u8>,
}

impl LocalDoc {
    /// 내 client id의 clock이 `acked_sv`의 같은 clock보다 크면 서버에 저장되지 않은 변경이 있다.
    // Why: 앱은 `.meta.json`의 client id 목록 전부로 판정한다(`DocEntry::unsaved`). 테스트가 저장 형식을 확인할 때 쓴다.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_pending(&self) -> bool {
        let Ok(update) = Update::decode_v1(&self.state) else { return false };
        is_ahead(&update.state_vector(), &decode_sv(&self.acked_sv), &[self.client_id])
    }
}

/// `.meta.json`에 Y 상태와 함께 두는 표시.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocFlags {
    /// 보냈지만 `saved`로 확인하지 못한 편집이 있다.
    pub unconfirmed: bool,
    /// 이 PC 편집기가 이 문서에 쓴 client id 전부(pending 판정).
    pub mine: Vec<u64>,
}

/// 회수 정리의 근거: 마지막으로 알던 역할과 정리 완료 표시.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessRecord {
    #[serde(default)]
    pub role: Option<spec_core::access::Role>,
    #[serde(default)]
    pub revoke_cleaned: bool,
}

pub(crate) fn decode_sv(bytes: &[u8]) -> StateVector {
    if bytes.is_empty() {
        return StateVector::default();
    }
    StateVector::decode_v1(bytes).unwrap_or_default()
}

/// `clients` 중 하나라도 `state`의 clock이 `acked`보다 크면 true.
pub(crate) fn is_ahead(state: &StateVector, acked: &StateVector, clients: &[u64]) -> bool {
    clients.iter().any(|&c| {
        let id = ClientID::new(c & ((1u64 << 53) - 1));
        state.get(&id) > acked.get(&id)
    })
}

/// `.meta.json`. docId를 함께 두어야 시작 때 디스크의 로컬 Y를 다시 찾는다(파일 이름은 해시).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetaFile {
    doc_id: String,
    #[serde(rename = "gen")]
    generation: String,
    client_id: u64,
    acked_sv: String,
    md_sv: String,
    /// 보냈지만 `saved`로 확인하지 못한 편집이 있다(지우기만 한 편집은 clock이 늘지 않는다).
    #[serde(default)]
    unconfirmed: bool,
    // Why: 편집기를 다시 열면 client id가 바뀐다. 마지막 id만 두면 재시작 뒤 앞선 id의 보내지 않은 편집을 놓친다.
    #[serde(default)]
    mine: Vec<u64>,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(text).unwrap_or_default()
}

fn io_error(e: io::Error) -> AppError {
    AppError::from(e)
}

fn json_error(e: serde_json::Error) -> AppError {
    AppError::new(ErrorCode::Io, e.to_string())
}

/// `.ylog` 레코드 머리: `[u32 len][u32 crc32]`(big-endian).
const RECORD_HEAD: usize = 8;

pub struct SyncStore {
    root: PathBuf,
    server_project_id: String,
    // Why: `.ylog` 덧붙이기와 `.ydoc` 합치기가 같은 파일을 동시에 고치지 않게 한다.
    log_lock: Mutex<()>,
}

impl SyncStore {
    pub fn new(root: &Path, server_project_id: &str) -> Self {
        Self { root: root.to_path_buf(), server_project_id: server_project_id.to_string(), log_lock: Mutex::new(()) }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join(SPEC_DIR).join("sync.json")
    }

    pub fn project_dir(&self) -> PathBuf {
        self.root.join(SPEC_DIR).join("sync").join(&self.server_project_id)
    }

    pub fn backup_root(&self) -> PathBuf {
        self.root.join(SPEC_DIR).join("sync").join("backup")
    }

    /// docId를 파일 이름으로 쓸 때의 이름(sha256 hex).
    pub fn doc_key(doc_id: &str) -> String {
        sha256_hex(doc_id.as_bytes())
    }

    fn state_dir(&self) -> PathBuf {
        self.project_dir().join("state")
    }

    fn doc_path(&self, doc_id: &str) -> PathBuf {
        self.state_dir().join(format!("{}.ydoc", Self::doc_key(doc_id)))
    }

    fn meta_path(&self, doc_id: &str) -> PathBuf {
        self.state_dir().join(format!("{}.meta.json", Self::doc_key(doc_id)))
    }

    pub fn log_path(&self, doc_id: &str) -> PathBuf {
        self.state_dir().join(format!("{}.ylog", Self::doc_key(doc_id)))
    }

    fn base_path(&self, doc_id: &str) -> PathBuf {
        self.project_dir().join("base").join(Self::doc_key(doc_id))
    }

    fn manifest_path(&self) -> PathBuf {
        self.project_dir().join("manifest.json")
    }

    // Why: 회수 정리는 로컬 Y·manifest(`project_dir`)를 지운다. 정리 완료 표시는 그 밖에 두어야 남는다.
    fn access_path(&self) -> PathBuf {
        self.root.join(SPEC_DIR).join("sync").join(format!("access-{}.json", self.server_project_id))
    }

    pub fn read_access(&self) -> Result<Option<AccessRecord>, AppError> {
        match fs::read(self.access_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn write_access(&self, record: &AccessRecord) -> Result<(), AppError> {
        let path = self.access_path();
        fs::create_dir_all(path.parent().expect("access parent")).map_err(io_error)?;
        let json = serde_json::to_vec(record).map_err(json_error)?;
        fsio::write_atomic(&path, &json).map_err(io_error)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.log_lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn read_settings(&self) -> Result<SyncSettings, AppError> {
        match fs::read(self.settings_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(SyncSettings::default()),
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn write_settings(&self, settings: &SyncSettings) -> Result<(), AppError> {
        let path = self.settings_path();
        fs::create_dir_all(path.parent().expect("settings parent")).map_err(io_error)?;
        let mut json = serde_json::to_vec_pretty(settings).map_err(json_error)?;
        json.push(b'\n');
        fsio::write_atomic(&path, &json).map_err(io_error)
    }

    // Why: 문서 1개 단위 API. 앱은 대기열(LogWriter)로 쓰고, 테스트가 저장 형식을 직접 확인할 때 쓴다.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn load_doc(&self, doc_id: &str) -> Result<Option<LocalDoc>, AppError> {
        Ok(self.load_doc_full(doc_id)?.map(|(doc, _)| doc))
    }

    /// 로컬 Y와 표시(확인 안 된 편집, 내 client id 목록).
    pub fn load_doc_full(&self, doc_id: &str) -> Result<Option<(LocalDoc, DocFlags)>, AppError> {
        let _guard = self.lock();
        let meta: MetaFile = match fs::read(self.meta_path(doc_id)) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(meta) => meta,
                // Why: 손상된 meta는 로컬 Y가 없는 것으로 본다. 서버 상태를 다시 받는다.
                Err(_) => return Ok(None),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(e)),
        };
        let doc = ydoc::new_doc(None);
        match fs::read(self.doc_path(doc_id)) {
            Ok(bytes) if !bytes.is_empty() => {
                ydoc::apply_update(&doc, &bytes).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(e)),
        }
        self.replay_log(doc_id, &doc)?;
        let mut mine = meta.mine.clone();
        if meta.client_id != 0 && !mine.contains(&meta.client_id) {
            mine.push(meta.client_id);
        }
        let local = LocalDoc {
            generation: meta.generation,
            client_id: meta.client_id,
            state: ydoc::encode_state(&doc),
            acked_sv: unb64(&meta.acked_sv),
            md_sv: unb64(&meta.md_sv),
        };
        Ok(Some((local, DocFlags { unconfirmed: meta.unconfirmed, mine })))
    }

    /// 읽을 수 없는 로컬 Y 파일을 지우지 않고 백업 폴더(`sync-state/`)로 옮긴다. 돌려주는 값 = 옮긴 백업 폴더.
    pub fn quarantine_doc(&self, doc_id: &str) -> Result<Option<PathBuf>, AppError> {
        let _guard = self.lock();
        let files: Vec<PathBuf> = [self.meta_path(doc_id), self.doc_path(doc_id), self.log_path(doc_id)]
            .into_iter()
            .filter(|p| p.exists())
            .collect();
        if files.is_empty() {
            return Ok(None);
        }
        let tmp = self.begin_backup()?;
        let dest = tmp.join("sync-state");
        let moved = fs::create_dir_all(&dest).map_err(io_error).and_then(|()| {
            for file in &files {
                let name = file.file_name().expect("state file name");
                fs::copy(file, dest.join(name)).map_err(io_error)?;
            }
            Ok(())
        });
        if let Err(e) = moved {
            self.abort_backup(&tmp);
            return Err(e);
        }
        let dir = self.finish_backup(&tmp)?;
        for file in &files {
            let _ = fs::remove_file(file);
        }
        Ok(Some(dir))
    }

    /// 온전한 레코드를 모두 적용하고 끝의 불완전·손상 레코드는 잘라 낸다.
    fn replay_log(&self, doc_id: &str, doc: &yrs::Doc) -> Result<(), AppError> {
        let path = self.log_path(doc_id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io_error(e)),
        };
        let mut at = 0;
        while bytes.len() - at >= RECORD_HEAD {
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
            let crc = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().expect("4 bytes"));
            let start = at + RECORD_HEAD;
            if bytes.len() - start < len {
                break;
            }
            let update = &bytes[start..start + len];
            if crc32fast::hash(update) != crc || ydoc::apply_update(doc, update).is_err() {
                break;
            }
            at = start + len;
        }
        if at < bytes.len() {
            let file = OpenOptions::new().write(true).open(&path).map_err(io_error)?;
            file.set_len(at as u64).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
        }
        Ok(())
    }

    /// `.ydoc`·`.meta.json`을 쓰고 `.ylog`를 비운다.
    // Why: 문서 1개 단위 API. 앱은 대기열(LogWriter)로 쓰고, 테스트가 저장 형식을 직접 확인할 때 쓴다.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn save_doc(&self, doc_id: &str, doc: &LocalDoc) -> Result<(), AppError> {
        self.save_doc_full(doc_id, doc, &DocFlags::default())
    }

    /// 같은 계보의 합치기: `.ydoc`·`.meta.json`을 쓴 뒤 `.ylog`를 비운다(`.ylog` 내용은 `state`에 들어 있다).
    pub fn save_doc_full(&self, doc_id: &str, doc: &LocalDoc, flags: &DocFlags) -> Result<(), AppError> {
        let _guard = self.lock();
        fs::create_dir_all(self.state_dir()).map_err(io_error)?;
        fsio::write_atomic(&self.doc_path(doc_id), &doc.state).map_err(io_error)?;
        self.write_meta_locked(doc_id, doc, flags)?;
        remove_if_exists(&self.log_path(doc_id))
    }

    /// 새 계보(서버 상태로 다시 만듦): `.ylog`를 먼저 지운다. 중간에 꺼져도 옛 계보의 update가 새 상태에 섞이지 않는다.
    pub fn replace_doc(&self, doc_id: &str, doc: &LocalDoc, flags: &DocFlags) -> Result<(), AppError> {
        let _guard = self.lock();
        fs::create_dir_all(self.state_dir()).map_err(io_error)?;
        remove_if_exists(&self.log_path(doc_id))?;
        fsio::write_atomic(&self.doc_path(doc_id), &doc.state).map_err(io_error)?;
        self.write_meta_locked(doc_id, doc, flags)
    }

    /// `.meta.json`만 고친다(`state`는 쓰지 않음).
    pub fn save_meta(&self, doc_id: &str, doc: &LocalDoc, flags: &DocFlags) -> Result<(), AppError> {
        let _guard = self.lock();
        fs::create_dir_all(self.state_dir()).map_err(io_error)?;
        self.write_meta_locked(doc_id, doc, flags)
    }

    fn write_meta_locked(&self, doc_id: &str, doc: &LocalDoc, flags: &DocFlags) -> Result<(), AppError> {
        let meta = MetaFile {
            doc_id: doc_id.to_string(),
            generation: doc.generation.clone(),
            client_id: doc.client_id,
            acked_sv: b64(&doc.acked_sv),
            md_sv: b64(&doc.md_sv),
            unconfirmed: flags.unconfirmed,
            mine: flags.mine.clone(),
        };
        let json = serde_json::to_vec(&meta).map_err(json_error)?;
        fsio::write_atomic(&self.meta_path(doc_id), &json).map_err(io_error)
    }

    /// `.ylog`에 `[u32 len][crc32][update]` 레코드를 덧붙이고 fsync한다.
    // Why: 문서 1개 단위 API. 앱은 대기열(LogWriter)로 쓰고, 테스트가 저장 형식을 직접 확인할 때 쓴다.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn append_update(&self, doc_id: &str, update: &[u8]) -> Result<(), AppError> {
        self.append_updates(doc_id, &[update]).map(|_| ())
    }

    /// 레코드 여러 개를 덧붙이고 fsync는 1번만 한다. 돌려주는 값 = 덧붙인 뒤 `.ylog` 크기.
    pub fn append_updates(&self, doc_id: &str, updates: &[&[u8]]) -> Result<u64, AppError> {
        let _guard = self.lock();
        fs::create_dir_all(self.state_dir()).map_err(io_error)?;
        let mut buf = Vec::new();
        for update in updates {
            let len = u32::try_from(update.len()).map_err(|_| AppError::new(ErrorCode::TooLarge, "변경이 너무 큽니다"))?;
            buf.extend_from_slice(&len.to_be_bytes());
            buf.extend_from_slice(&crc32fast::hash(update).to_be_bytes());
            buf.extend_from_slice(update);
        }
        // Why: Windows에서 append 전용 핸들은 길이를 되돌릴(set_len) 권한이 없다. 쓰기로 열고 끝으로 옮긴다.
        let mut file = OpenOptions::new().create(true).write(true).truncate(false).open(self.log_path(doc_id)).map_err(io_error)?;
        let before = file.seek(SeekFrom::End(0)).map_err(io_error)?;
        write_records(&mut file, before, &buf).map_err(io_error)
    }

    pub fn delete_doc(&self, doc_id: &str) -> Result<(), AppError> {
        let _guard = self.lock();
        for path in [self.meta_path(doc_id), self.doc_path(doc_id), self.log_path(doc_id)] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_error(e)),
            }
        }
        Ok(())
    }

    /// 디스크에 로컬 Y가 있는 문서의 docId.
    pub fn local_doc_ids(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.state_dir()) else { return Vec::new() };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".meta.json"))
            .filter_map(|e| fs::read(e.path()).ok())
            .filter_map(|bytes| serde_json::from_slice::<MetaFile>(&bytes).ok())
            .map(|m| m.doc_id)
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn save_base(&self, doc_id: &str, bytes: &[u8]) -> Result<(), AppError> {
        let path = self.base_path(doc_id);
        fs::create_dir_all(path.parent().expect("base parent")).map_err(io_error)?;
        fsio::write_atomic(&path, bytes).map_err(io_error)
    }

    pub fn load_base(&self, doc_id: &str) -> Result<Option<Vec<u8>>, AppError> {
        match fs::read(self.base_path(doc_id)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn delete_base(&self, doc_id: &str) -> Result<(), AppError> {
        match fs::remove_file(self.base_path(doc_id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn read_manifest(&self) -> Result<Option<Manifest>, AppError> {
        match fs::read(self.manifest_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn write_manifest(&self, manifest: &Manifest) -> Result<(), AppError> {
        let path = self.manifest_path();
        fs::create_dir_all(path.parent().expect("manifest parent")).map_err(io_error)?;
        let json = serde_json::to_vec(manifest).map_err(json_error)?;
        fsio::write_atomic(&path, &json).map_err(io_error)
    }

    /// 이 서버 프로젝트의 로컬 Y·base·manifest를 모두 지운다(백업 폴더는 남김).
    pub fn delete_all(&self) -> Result<(), AppError> {
        let _guard = self.lock();
        match fs::remove_dir_all(self.project_dir()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(e)),
        }
    }

    /// 백업을 모을 임시 폴더. 다 쓴 뒤 `finish_backup`으로 백업 폴더 아래로 옮긴다(반쯤 쓴 백업이 보이지 않게).
    pub fn begin_backup(&self) -> Result<PathBuf, AppError> {
        let dir = self.root.join(SPEC_DIR).join("sync").join(format!(".backup-{}", crate::sync::random_id()));
        fs::create_dir_all(&dir).map_err(io_error)?;
        Ok(dir)
    }

    /// 끝내지 못한 백업 임시 폴더를 지운다.
    pub fn abort_backup(&self, tmp: &Path) {
        let _ = fs::remove_dir_all(tmp);
    }

    /// 임시 폴더를 `backup/{시각}`으로 옮긴다. 같은 초에 이미 있으면 뒤에 번호를 붙인다.
    pub fn finish_backup(&self, tmp: &Path) -> Result<PathBuf, AppError> {
        let format = time::macros::format_description!("[year][month][day]T[hour][minute][second]");
        let stamp = time::OffsetDateTime::now_utc().format(&format).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
        let root = self.backup_root();
        fs::create_dir_all(&root).map_err(io_error)?;
        for n in 0..1000 {
            let name = if n == 0 { stamp.clone() } else { format!("{stamp}-{n}") };
            let dir = root.join(name);
            if dir.exists() {
                continue;
            }
            fs::rename(tmp, &dir).map_err(io_error)?;
            return Ok(dir);
        }
        Err(AppError::new(ErrorCode::Io, "백업 폴더를 만들 수 없습니다"))
    }

    /// 백업 폴더의 프로젝트 기준 표시 경로(`/` 구분).
    pub fn display_path(&self, dir: &Path) -> String {
        let rel = dir.strip_prefix(&self.root).unwrap_or(dir);
        rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
    }
}

fn remove_if_exists(path: &Path) -> Result<(), AppError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error(e)),
    }
}

/// `.ylog` 파일 동작(덧붙이기·fsync·길이 되돌리기). 테스트가 쓰기 실패를 흉내 낼 수 있게 나눈다.
pub(crate) trait LogFile: Write {
    fn sync(&mut self) -> io::Result<()>;
    fn truncate(&mut self, len: u64) -> io::Result<()>;
}

impl LogFile for fs::File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_data()
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.set_len(len)
    }
}

/// 레코드를 덧붙이고 fsync한다. 돌려주는 값 = 덧붙인 뒤 길이.
pub(crate) fn write_records(file: &mut impl LogFile, before: u64, buf: &[u8]) -> io::Result<u64> {
    if let Err(e) = file.write_all(buf).and_then(|()| file.sync()) {
        // Why: 반쯤 쓴 레코드 뒤에 다음 레코드가 붙으면 불러올 때 그 뒤가 모두 잘린다. 원래 길이로 되돌린다.
        let _ = file.truncate(before);
        let _ = file.sync();
        return Err(e);
    }
    Ok(before + buf.len() as u64)
}

/// 백업 폴더 아래 `rel`(문서 폴더 기준 경로) 위치에 쓴다.
pub fn write_backup(dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), AppError> {
    if !crate::sync::docs::is_safe_rel(rel) {
        return Err(AppError::new(ErrorCode::InvalidInput, "백업할 경로가 올바르지 않습니다"));
    }
    let path = rel.split('/').fold(dir.to_path_buf(), |p, seg| p.join(seg));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io_error)?;
    }
    fsio::write_atomic(&path, bytes).map_err(io_error)
}

/// 로컬 Y 파일 쓰기 1줄 대기열. 덧붙이기는 `interval` 동안 모아 문서마다 fsync 1번으로 끝낸다(group commit).
pub(crate) enum LogOp {
    Append(String, Vec<u8>),
    Save(String, LocalDoc, DocFlags),
    /// 새 계보로 바꿈(`.ylog` 먼저 삭제).
    Replace(String, LocalDoc, DocFlags),
    Meta(String, LocalDoc, DocFlags),
    Delete(String),
    Barrier,
}

type LogDone = tokio::sync::oneshot::Sender<Result<(), AppError>>;

pub(crate) struct LogWriter {
    tx: std::sync::mpsc::Sender<(LogOp, LogDone)>,
}

impl LogWriter {
    // Why: 파일 쓰기·fsync가 async 실행기를 막지 않도록 전용 스레드에서 차례로 처리한다. 보내는 쪽이 모두 없어지면 끝난다.
    pub(crate) fn spawn(store: std::sync::Arc<SyncStore>, interval: std::time::Duration) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<(LogOp, LogDone)>();
        std::thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut batch = vec![first];
                if matches!(batch[0].0, LogOp::Append(..)) {
                    let deadline = std::time::Instant::now() + interval;
                    loop {
                        let left = deadline.saturating_duration_since(std::time::Instant::now());
                        match rx.recv_timeout(left) {
                            Ok(req) => batch.push(req),
                            Err(_) => break,
                        }
                    }
                } else {
                    while let Ok(req) = rx.try_recv() {
                        batch.push(req);
                    }
                }
                process_batch(&store, batch);
            }
        });
        Self { tx }
    }

    /// 대기열에 넣고 끝을 기다리지 않는다.
    pub(crate) fn post(&self, op: LogOp) {
        drop(self.send(op));
    }

    /// 대기열에 넣는다. 돌려받은 수신기는 그 작업이 디스크에 끝나면 결과를 받는다.
    pub(crate) fn send(&self, op: LogOp) -> tokio::sync::oneshot::Receiver<Result<(), AppError>> {
        let (done, rx) = tokio::sync::oneshot::channel();
        let _ = self.tx.send((op, done));
        rx
    }
}

fn process_batch(store: &SyncStore, batch: Vec<(LogOp, LogDone)>) {
    let mut iter = batch.into_iter().peekable();
    while let Some((op, done)) = iter.next() {
        match op {
            LogOp::Append(doc_id, update) => {
                let mut updates = vec![update];
                let mut dones = vec![done];
                while let Some((LogOp::Append(next, _), _)) = iter.peek() {
                    if *next != doc_id {
                        break;
                    }
                    if let Some((LogOp::Append(_, update), done)) = iter.next() {
                        updates.push(update);
                        dones.push(done);
                    }
                }
                let refs: Vec<&[u8]> = updates.iter().map(Vec::as_slice).collect();
                let result = store.append_updates(&doc_id, &refs).map(|_| ());
                for done in dones {
                    let _ = done.send(result.clone());
                }
            }
            LogOp::Save(doc_id, doc, flags) => {
                let _ = done.send(store.save_doc_full(&doc_id, &doc, &flags));
            }
            LogOp::Replace(doc_id, doc, flags) => {
                let _ = done.send(store.replace_doc(&doc_id, &doc, &flags));
            }
            LogOp::Meta(doc_id, doc, flags) => {
                let _ = done.send(store.save_meta(&doc_id, &doc, &flags));
            }
            LogOp::Delete(doc_id) => {
                let _ = done.send(store.delete_doc(&doc_id).and_then(|()| store.delete_base(&doc_id)));
            }
            LogOp::Barrier => {
                let _ = done.send(Ok(()));
            }
        }
    }
}
