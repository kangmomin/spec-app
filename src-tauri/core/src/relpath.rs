use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};

// Why: 화면과 주고받는 경로를 검증된 1가지 형식(`/` 구분, 루트 = `""`)으로 고정한다.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelPath(String);

impl RelPath {
    pub fn root() -> Self {
        RelPath(String::new())
    }

    pub fn parse(s: &str) -> Result<Self> {
        if s.is_empty() {
            return Ok(Self::root());
        }
        if s.split('/').all(is_valid_segment) {
            Ok(RelPath(s.to_string()))
        } else {
            Err(AppError::outside())
        }
    }

    pub fn parse_non_empty(s: &str) -> Result<Self> {
        if s.is_empty() {
            return Err(AppError::outside());
        }
        Self::parse(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    pub fn parent(&self) -> RelPath {
        match self.0.rfind('/') {
            Some(i) => RelPath(self.0[..i].to_string()),
            None => Self::root(),
        }
    }

    pub fn join(&self, name: &str) -> RelPath {
        debug_assert!(is_valid_segment(name), "{name}");
        if self.is_root() {
            RelPath(name.to_string())
        } else {
            RelPath(format!("{}/{name}", self.0))
        }
    }

    pub fn is_same_or_under(&self, other: &RelPath) -> bool {
        other.is_root()
            || self.0 == other.0
            || (self.0.starts_with(&other.0) && self.0.as_bytes().get(other.0.len()) == Some(&b'/'))
    }

    pub fn to_fs_path(&self, base: &Path) -> PathBuf {
        let mut p = base.to_path_buf();
        if !self.is_root() {
            p.extend(self.0.split('/'));
        }
        p
    }
}

// Why: `.` 시작 요소를 막으면 `..`와 `.git`이 함께 막히고, `\`·`:` 금지로 절대 경로·드라이브 표기가 막힌다.
pub(crate) fn is_valid_segment(seg: &str) -> bool {
    !seg.is_empty() && !seg.starts_with('.') && !seg.chars().any(|c| c == '\\' || c == ':' || c.is_control())
}

pub fn resolve_existing(base: &Path, base_canon: &Path, rel: &RelPath) -> Result<PathBuf> {
    let path = rel.to_fs_path(base);
    let canon = std::fs::canonicalize(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => AppError::not_found(),
        _ => AppError::from(e),
    })?;
    // Why: 정션·심볼릭 링크를 따라가면 문서 위치 밖을 가리킬 수 있다.
    let Ok(inside) = canon.strip_prefix(base_canon) else {
        return Err(AppError::outside());
    };
    // Why: Windows는 대소문자나 끝의 `.`·공백이 다른 경로도 같은 파일로 연다. 입력 경로를 접두어 설정 키와 변경 알림에 그대로 쓰므로 디스크의 이름과 글자까지 같아야 한다.
    let segments = rel.as_str().split('/').filter(|s| !s.is_empty()).map(OsStr::new);
    if !inside.iter().eq(segments) {
        return Err(AppError::not_found());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn rejected(s: &str) -> bool {
        matches!(RelPath::parse(s), Err(e) if e.code == ErrorCode::PathOutsideProject)
    }

    #[test]
    fn path_security_relpath_rejects_traversal_and_absolute_paths() {
        for s in ["..", "../x.md", "a/../b.md", "a/..", "C:\\x.md", "C:/x.md", "C:x.md", "/x.md", "\\\\server\\share\\x.md"] {
            assert!(rejected(s), "{s} 를 거부해야 한다");
        }
    }

    #[test]
    fn path_security_relpath_rejects_hidden_segments_anywhere() {
        for s in [".git", ".git/config", "sub/.git", "sub/.git/config", ".spec/config.json", "a/.hidden/b.md", ".", "a/./b.md"] {
            assert!(rejected(s), "{s} 를 거부해야 한다");
        }
    }

    #[test]
    fn path_security_relpath_rejects_backslash_colon_control_and_empty_segments() {
        for s in ["a\\b.md", "a:b.md", "doc.md:stream", "a\u{0}b.md", "a\nb.md", "a\u{7f}.md", "a//b.md", "a/", "/"] {
            assert!(rejected(s), "{s:?} 를 거부해야 한다");
        }
    }

    #[test]
    fn path_security_relpath_accepts_nested_korean_path_and_root() {
        let p = RelPath::parse("수강/유예 기간/수강권 정책.md").unwrap();
        assert_eq!(p.as_str(), "수강/유예 기간/수강권 정책.md");
        assert_eq!(p.name(), "수강권 정책.md");
        assert_eq!(p.parent().as_str(), "수강/유예 기간");
        assert_eq!(p.parent().parent().parent(), RelPath::root());
        assert!(RelPath::parse("").unwrap().is_root());
        assert_eq!(RelPath::root().join("결제").as_str(), "결제");
        assert_eq!(RelPath::parse("수강").unwrap().join("a.md").as_str(), "수강/a.md");
    }

    #[test]
    fn path_security_relpath_non_empty_rejects_root() {
        let err = RelPath::parse_non_empty("").unwrap_err();
        assert_eq!(err.code, ErrorCode::PathOutsideProject);
        assert!(RelPath::parse_non_empty("a.md").is_ok());
    }

    #[test]
    fn path_security_is_same_or_under_compares_whole_segments() {
        let a = RelPath::parse("수강").unwrap();
        assert!(RelPath::parse("수강").unwrap().is_same_or_under(&a));
        assert!(RelPath::parse("수강/a.md").unwrap().is_same_or_under(&a));
        assert!(!RelPath::parse("수강권/a.md").unwrap().is_same_or_under(&a));
        assert!(RelPath::parse("x").unwrap().is_same_or_under(&RelPath::root()));
    }

    #[test]
    fn path_security_resolve_missing_path_returns_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let canon = std::fs::canonicalize(dir.path()).unwrap();
        let err = resolve_existing(dir.path(), &canon, &RelPath::parse("없음.md").unwrap()).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn path_security_resolve_accepts_path_inside_base() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("수강")).unwrap();
        std::fs::write(dir.path().join("수강").join("a.md"), "x").unwrap();
        let canon = std::fs::canonicalize(dir.path()).unwrap();
        let p = resolve_existing(dir.path(), &canon, &RelPath::parse("수강/a.md").unwrap()).unwrap();
        assert_eq!(p, dir.path().join("수강").join("a.md"));
        assert!(resolve_existing(dir.path(), &canon, &RelPath::root()).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn path_security_resolve_rejects_junction_to_outside() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("docs");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("x.md"), "x").unwrap();
        crate::testutil::make_junction(&base.join("link"), &outside);
        let canon = std::fs::canonicalize(&base).unwrap();
        for s in ["link", "link/x.md"] {
            let err = resolve_existing(&base, &canon, &RelPath::parse(s).unwrap()).unwrap_err();
            assert_eq!(err.code, ErrorCode::PathOutsideProject, "{s}");
        }
    }
}
