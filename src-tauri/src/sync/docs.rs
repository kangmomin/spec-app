//! 로컬 Y → `.md`: 서버 기록과 같은 함수(`render_doc`)와 같은 입력을 쓴다.

use std::fs;
use std::path::{Path, PathBuf};

use spec_core::collab::{self, ydoc};
use spec_core::docs::{EditableMeta, frontmatter};
use spec_core::{AppError, ErrorCode};

/// `render_doc(base, Y meta, to_markdown(Y body))`.
pub fn render_from_state(base: &[u8], state: &[u8]) -> Result<Vec<u8>, AppError> {
    let doc = ydoc::doc_from_update(state).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    render_from_doc(base, &doc)
}

pub(crate) fn render_from_doc(base: &[u8], doc: &yrs::Doc) -> Result<Vec<u8>, AppError> {
    let parsed = frontmatter::parse(base).map_err(|reason| AppError::new(ErrorCode::FrontmatterInvalid, reason))?;
    let fallback = EditableMeta::from(&parsed.meta);
    let meta = ydoc::read_meta(doc, &fallback).meta;
    frontmatter::render_doc(base, &meta, &collab::to_markdown(doc))
}

/// 문서 폴더 기준 경로(`/` 구분) → 파일 경로.
pub(crate) fn fs_path(docs_dir: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|s| !s.is_empty()).fold(docs_dir.to_path_buf(), |p, seg| p.join(seg))
}

/// 파일 바이트의 front matter id. 읽을 수 없으면 None.
pub(crate) fn doc_id_of(bytes: &[u8]) -> Option<String> {
    frontmatter::parse(bytes).ok().map(|p| p.meta.id)
}

/// 문서 폴더 아래의 `.md` 파일(문서 폴더 기준 경로). `.`으로 시작하는 항목과 링크는 건너뛴다.
pub(crate) fn scan_docs(docs_dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if kind.is_dir() {
                walk(&entry.path(), &path, out);
            } else if spec_core::docs::is_doc_file_name(&name) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(docs_dir, "", &mut out);
    out.sort();
    out
}

/// git blob oid(줄바꿈 CRLF → LF로 맞춘 뒤). 서버 manifest의 oid와 비교한다.
pub(crate) fn normalized_oid(bytes: &[u8]) -> String {
    let normalized = normalize_eol(bytes);
    git2::Oid::hash_object(git2::ObjectType::Blob, &normalized).map(|o| o.to_string()).unwrap_or_default()
}

// Why: `.gitattributes`가 `* text=auto eol=lf`라 기록된 내용은 LF다. 이진 파일(NUL 포함)은 그대로 둔다.
pub(crate) fn normalize_eol(bytes: &[u8]) -> Vec<u8> {
    if bytes.contains(&0) || !bytes.windows(2).any(|w| w == b"\r\n") {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}
