//! 서버에 올린 Git 트리와 서버에서 받은 파일 경로의 이름 규칙. 서버와 앱이 같은 함수를 쓴다.

use std::collections::HashSet;

use crate::error::{AppError, ErrorCode, Result};
use crate::project::{CONFIG_FILE, GITKEEP, SPEC_DIR};
use crate::relpath::is_valid_segment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

// Why: Windows는 `CON.md`처럼 확장자가 붙어도 장치 이름으로 열어서 받는 PC에서 파일을 만들 수 없다.
fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return true;
    }
    let bytes = stem.as_bytes();
    bytes.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && (b'1'..=b'9').contains(&bytes[3])
}

fn invalid(path: &str) -> AppError {
    AppError::new(ErrorCode::NameInvalid, format!("사용할 수 없는 이름입니다: {path}"))
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

/// `dir`(저장소 기준, 루트 = `""`) 안의 항목 1개를 검사한다.
pub fn check_entry(dir: &str, name: &str, kind: EntryKind) -> Result<()> {
    let path = join(dir, name);
    if dir == SPEC_DIR {
        return if name == CONFIG_FILE && kind == EntryKind::File { Ok(()) } else { Err(invalid(&path)) };
    }
    let allowed_dot = match (dir.is_empty(), name, kind) {
        (true, SPEC_DIR, EntryKind::Dir) => true,
        (true, ".gitignore" | ".gitattributes", EntryKind::File) => true,
        (_, GITKEEP, EntryKind::File) => !dir.split('/').any(|s| s == SPEC_DIR),
        _ => false,
    };
    if allowed_dot {
        return Ok(());
    }
    // Why: Git 트리 항목 이름은 `/`를 포함할 수 있어 segment 규칙만으로는 막히지 않는다. `<>"|?*`는 Windows에서 만들 수 없다.
    let forbidden = name.chars().any(|c| matches!(c, '/' | '<' | '>' | '"' | '|' | '?' | '*'));
    if forbidden || !is_valid_segment(name) || is_windows_reserved(name) || name.ends_with('.') || name.ends_with(' ') {
        return Err(invalid(&path));
    }
    Ok(())
}

/// 같은 폴더 안에서 대소문자만 다른 이름을 거부한다(Windows에서 한 파일로 합쳐짐).
pub fn check_siblings<'a>(dir: &str, names: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid(&join(dir, name)));
        }
    }
    Ok(())
}

/// 받은 파일 경로(저장소 기준) 전체를 검사한다. 중간 요소는 폴더, 마지막은 파일로 본다.
pub fn check_file_path(path: &str) -> Result<()> {
    if path.is_empty() {
        return Err(invalid(path));
    }
    let segments: Vec<&str> = path.split('/').collect();
    let mut dir = String::new();
    for (i, seg) in segments.iter().enumerate() {
        let kind = if i + 1 == segments.len() { EntryKind::File } else { EntryKind::Dir };
        check_entry(&dir, seg, kind)?;
        dir = join(&dir, seg);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_security_tree_rules_allow_project_files() {
        for p in [".spec/config.json", ".gitignore", ".gitattributes", "docs/.gitkeep", "docs/결제/.gitkeep", "docs/결제/환불 정책.md", "README.md"] {
            assert!(check_file_path(p).is_ok(), "{p}");
        }
        assert!(check_entry("", ".spec", EntryKind::Dir).is_ok());
    }

    #[test]
    fn path_security_tree_rules_reject_dangerous_names() {
        for p in [
            "../x.md", "docs/../x.md", ".git/config", "docs/.git/x", ".spec/server.json", ".spec/sub/config.json",
            "docs/.spec/config.json", "docs/.gitignore", ".vscode/settings.json", "docs/CON.md", "docs/con",
            "docs/LPT1.txt", "docs/com9.md", "docs/a.", "docs/a ", "a:b.md", "a\\b.md", "", "a//b.md",
            ".spec/.gitkeep",
        ] {
            let err = check_file_path(p).unwrap_err();
            assert_eq!(err.code, ErrorCode::NameInvalid, "{p}");
        }
        for name in ["a/b.md", "../x", "a<b.md", "a>b", "a\"b", "a|b", "a?b", "a*b"] {
            assert!(check_entry("docs", name, EntryKind::File).is_err(), "{name}");
        }
        assert!(check_entry("", ".spec", EntryKind::File).is_err());
        assert!(check_entry("", ".gitignore", EntryKind::Dir).is_err());
        assert!(check_entry(".spec", "config.json", EntryKind::Dir).is_err());
    }

    #[test]
    fn path_security_tree_rules_allow_names_that_only_look_reserved() {
        for p in ["docs/CONSOLE.md", "docs/COM10.md", "docs/LPT.md", "docs/nullable.md"] {
            assert!(check_file_path(p).is_ok(), "{p}");
        }
    }

    #[test]
    fn path_security_tree_rules_reject_case_only_duplicates() {
        assert!(check_siblings("docs", ["a.md", "b.md"]).is_ok());
        let err = check_siblings("docs", ["Readme.md", "README.md"]).unwrap_err();
        assert!(err.message.contains("docs/README.md"));
    }

    #[test]
    fn path_security_tree_rules_error_message_includes_path() {
        let err = check_file_path("docs/결제/.hidden.md").unwrap_err();
        assert!(err.message.contains("docs/결제/.hidden.md"), "{}", err.message);
    }
}
