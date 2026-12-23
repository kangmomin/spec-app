pub mod frontmatter;
pub mod ids;
pub mod ops;
pub mod planning;
pub mod search;
pub mod tree;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{AppError, Result};

pub use ops::{create_doc, create_folder, delete_entry, move_doc, read_doc, rename_entry, write_doc};
pub use search::{SearchHit, SearchMatch, search};
pub use tree::get_tree;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocStatus {
    Draft,
    Review,
    Approved,
    Undecided,
}

impl DocStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DocStatus::Draft => "draft",
            DocStatus::Review => "review",
            DocStatus::Approved => "approved",
            DocStatus::Undecided => "undecided",
        }
    }

    pub fn parse(s: &str) -> Option<DocStatus> {
        [DocStatus::Draft, DocStatus::Review, DocStatus::Approved, DocStatus::Undecided]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMeta {
    pub id: String,
    pub title: String,
    pub status: DocStatus,
    pub version: String,
    pub features: Vec<String>,
    pub related: Vec<String>,
    pub qa: Vec<String>,
}

/// 문서 속성 중 사용자가 고치는 5개. id·title은 파일 이름·디스크 값을 따르므로 뺐다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditableMeta {
    pub status: DocStatus,
    pub version: String,
    pub features: Vec<String>,
    pub related: Vec<String>,
    pub qa: Vec<String>,
}

impl From<&DocMeta> for EditableMeta {
    fn from(meta: &DocMeta) -> Self {
        EditableMeta {
            status: meta.status,
            version: meta.version.clone(),
            features: meta.features.clone(),
            related: meta.related.clone(),
            qa: meta.qa.clone(),
        }
    }
}

impl EditableMeta {
    pub fn apply_to(&self, meta: &DocMeta) -> DocMeta {
        DocMeta {
            id: meta.id.clone(),
            title: meta.title.clone(),
            status: self.status,
            version: self.version.clone(),
            features: self.features.clone(),
            related: self.related.clone(),
            qa: self.qa.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocFile {
    pub path: String,
    pub meta: Option<DocMeta>,
    pub body: String,
    pub meta_error: Option<String>,
    pub hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Folder,
    Doc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub kind: EntryKind,
    pub name: String,
    pub path: String,
    pub prefix: Option<String>,
    pub id: Option<String>,
    pub title: Option<String>,
    pub meta_error: bool,
    pub children: Option<Vec<TreeNode>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreatedDoc {
    pub path: String,
    pub meta: DocMeta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WriteResult {
    pub hash: String,
    pub written: bool,
}

pub const DOC_EXT: &str = ".md";

// Why: Windows가 만들 수 없거나 장치로 해석하는 이름(예약 이름, 끝의 `.`·공백)을 미리 막는다.
pub fn validate_name(name: &str) -> Result<()> {
    let bad_char = |c: char| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control();
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered_device = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(stem.as_bytes()[3], b'1'..=b'9');
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered_device;
    if name.trim().is_empty() || name.starts_with('.') || name.chars().any(bad_char) || name.ends_with(['.', ' ']) || reserved {
        return Err(AppError::name_invalid());
    }
    Ok(())
}

pub fn is_doc_file_name(name: &str) -> bool {
    name.len() > DOC_EXT.len()
        && name.is_char_boundary(name.len() - DOC_EXT.len())
        && name[name.len() - DOC_EXT.len()..].eq_ignore_ascii_case(DOC_EXT)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn ac07_name_rules_reject_invalid_names() {
        let bad = [
            "", "   ", ".숨김", "..", "a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "a\tb", "a\u{1}b",
            "끝점.", "끝공백 ", "CON", "con", "PRN", "AUX", "NUL", "COM1", "com9", "LPT1", "lpt9", "CON.txt", "nul .x",
        ];
        for name in bad {
            assert_eq!(validate_name(name).unwrap_err().code, ErrorCode::NameInvalid, "{name:?}");
        }
        for name in ["수강권 정책", "a.b", "CONSOLE", "COM0", "LPT", " 앞공백", "v1.1.0 정책", "결제-환불_2"] {
            assert!(validate_name(name).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn ac07_doc_file_name_is_md_case_insensitive() {
        assert!(is_doc_file_name("수강권.md"));
        assert!(is_doc_file_name("README.MD"));
        assert!(!is_doc_file_name(".md"));
        assert!(!is_doc_file_name("note.txt"));
        assert!(!is_doc_file_name("md"));
    }

    #[test]
    fn ac05_hash_is_sha256_hex_of_bytes() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn contract_doc_types_serialize_like_ipc_ts() {
        let meta = DocMeta {
            id: "ENR-001".into(),
            title: "수강권".into(),
            status: DocStatus::Review,
            version: "v1.1.0".into(),
            features: vec!["결제".into()],
            related: vec![],
            qa: vec!["TC-021".into()],
        };
        let file = DocFile { path: "수강/수강권.md".into(), meta: None, body: "b".into(), meta_error: Some("e".into()), hash: "h".into() };
        let node = TreeNode {
            kind: EntryKind::Doc,
            name: "수강권.md".into(),
            path: "수강/수강권.md".into(),
            prefix: None,
            id: Some("ENR-001".into()),
            title: Some("수강권".into()),
            meta_error: false,
            children: None,
        };
        assert_eq!(
            serde_json::to_value(&meta).unwrap(),
            serde_json::json!({ "id": "ENR-001", "title": "수강권", "status": "review", "version": "v1.1.0", "features": ["결제"], "related": [], "qa": ["TC-021"] })
        );
        assert_eq!(
            serde_json::to_value(&file).unwrap(),
            serde_json::json!({ "path": "수강/수강권.md", "meta": null, "body": "b", "metaError": "e", "hash": "h" })
        );
        assert_eq!(
            serde_json::to_value(&node).unwrap(),
            serde_json::json!({ "kind": "doc", "name": "수강권.md", "path": "수강/수강권.md", "prefix": null, "id": "ENR-001", "title": "수강권", "metaError": false, "children": null })
        );
        assert_eq!(
            serde_json::to_value(CreatedDoc { path: "a.md".into(), meta: meta.clone() }).unwrap()["path"],
            serde_json::json!("a.md")
        );
        assert_eq!(
            serde_json::to_value(WriteResult { hash: "h".into(), written: false }).unwrap(),
            serde_json::json!({ "hash": "h", "written": false })
        );
        let back: DocMeta = serde_json::from_value(serde_json::to_value(&meta).unwrap()).unwrap();
        assert_eq!(back, meta);
    }
}
