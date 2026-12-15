//! 협업 편집에서 서버·앱이 같이 쓰는 오류 코드 글자와 docId 형식.

pub const BAD_REQUEST: &str = "BAD_REQUEST";
pub const INVALID_INPUT: &str = "INVALID_INPUT";
pub const FORBIDDEN: &str = "FORBIDDEN";
pub const NOT_FOUND: &str = "NOT_FOUND";
pub const INTERNAL: &str = "INTERNAL";
pub const NAME_INVALID: &str = "NAME_INVALID";
pub const PATH_EXISTS: &str = "PATH_EXISTS";
pub const PATH_NOT_EMPTY: &str = "PATH_NOT_EMPTY";
pub const PREFIX_INVALID: &str = "PREFIX_INVALID";
pub const PREFIX_DUPLICATE: &str = "PREFIX_DUPLICATE";
pub const NO_CHANGES: &str = "NO_CHANGES";
pub const REASON_EMPTY: &str = "REASON_EMPTY";
pub const UNSUPPORTED: &str = "UNSUPPORTED";
pub const SYNC_REQUIRED: &str = "SYNC_REQUIRED";
pub const TOO_LARGE: &str = "TOO_LARGE";
pub const RATE_LIMITED: &str = "RATE_LIMITED";
pub const UNAVAILABLE: &str = "UNAVAILABLE";
pub const QUOTA: &str = "QUOTA";

pub const ALL: [&str; 18] = [
    BAD_REQUEST, INVALID_INPUT, FORBIDDEN, NOT_FOUND, INTERNAL, NAME_INVALID, PATH_EXISTS, PATH_NOT_EMPTY, PREFIX_INVALID,
    PREFIX_DUPLICATE, NO_CHANGES, REASON_EMPTY, UNSUPPORTED, SYNC_REQUIRED, TOO_LARGE, RATE_LIMITED, UNAVAILABLE, QUOTA,
];

/// WebSocket 닫기 코드.
pub const CLOSE_UNAUTHENTICATED: u16 = 4401;
pub const CLOSE_NO_ACCESS: u16 = 4404;
pub const CLOSE_RATE_LIMITED: u16 = 4429;
pub const CLOSE_RESTART: u16 = 1012;

pub const DOC_ID_MAX_LEN: usize = 64;

/// `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`. Why: docId는 파일 이름(해시 전 키)과 프레임에 들어가므로 글자를 좁힌다.
pub fn is_valid_doc_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= DOC_ID_MAX_LEN
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct01_doc_id_accepts_only_contract_format() {
        for ok in ["a", "ENR-001", "doc_1", "A1-b_2", &"x".repeat(64)] {
            assert!(is_valid_doc_id(ok), "{ok}");
        }
        for bad in ["", "-a", "_a", "a b", "a/b", "a.b", "가나", &"x".repeat(65), "a\n"] {
            assert!(!is_valid_doc_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn ct01_codes_are_unique_screaming_snake_case() {
        let mut seen = std::collections::HashSet::new();
        for code in ALL {
            assert!(seen.insert(code), "{code}");
            assert!(code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'), "{code}");
        }
    }
}
