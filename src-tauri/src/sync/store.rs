//! 로컬 sync 저장: `.spec/sync.json`, `.spec/sync/{serverProjectId}/state·base·manifest.json`, `.spec/sync/backup/`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use spec_core::project::SPEC_DIR;
use spec_core::{AppError, ErrorCode};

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
    pub fn is_pending(&self) -> bool {
        false
    }
}

fn not_ready() -> AppError {
    AppError::new(ErrorCode::Io, "sync 저장소가 아직 준비되지 않았습니다")
}

pub struct SyncStore {
    root: PathBuf,
    server_project_id: String,
}

impl SyncStore {
    pub fn new(root: &Path, server_project_id: &str) -> Self {
        Self { root: root.to_path_buf(), server_project_id: server_project_id.to_string() }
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
    pub fn doc_key(_doc_id: &str) -> String {
        String::new()
    }

    pub fn log_path(&self, doc_id: &str) -> PathBuf {
        self.project_dir().join("state").join(format!("{}.ylog", Self::doc_key(doc_id)))
    }

    pub fn read_settings(&self) -> Result<SyncSettings, AppError> {
        Err(not_ready())
    }

    pub fn write_settings(&self, _settings: &SyncSettings) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub fn load_doc(&self, _doc_id: &str) -> Result<Option<LocalDoc>, AppError> {
        Err(not_ready())
    }

    /// `.ydoc`·`.meta.json`을 쓰고 `.ylog`를 비운다.
    pub fn save_doc(&self, _doc_id: &str, _doc: &LocalDoc) -> Result<(), AppError> {
        Err(not_ready())
    }

    /// `.ylog`에 `[u32 len][crc32][update]` 레코드를 덧붙이고 fsync한다.
    pub fn append_update(&self, _doc_id: &str, _update: &[u8]) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub fn delete_doc(&self, _doc_id: &str) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub fn save_base(&self, _doc_id: &str, _bytes: &[u8]) -> Result<(), AppError> {
        Err(not_ready())
    }

    pub fn load_base(&self, _doc_id: &str) -> Result<Option<Vec<u8>>, AppError> {
        Err(not_ready())
    }

    pub fn read_manifest(&self) -> Result<Option<Manifest>, AppError> {
        Err(not_ready())
    }

    pub fn write_manifest(&self, _manifest: &Manifest) -> Result<(), AppError> {
        Err(not_ready())
    }
}
