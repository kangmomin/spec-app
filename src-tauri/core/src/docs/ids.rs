use std::collections::BTreeSet;

use crate::error::{AppError, ErrorCode, Result};
use crate::project::{Config, validate_prefix};
use crate::relpath::RelPath;

// Why: 삭제한 폴더의 접두어(lastNumbers에 남음)도 막아야 ID 번호를 다시 쓰지 않는다.
pub fn used_prefixes(config: &Config) -> BTreeSet<String> {
    std::iter::once(config.prefix.clone())
        .chain(config.last_numbers.keys().cloned())
        .chain(config.folder_prefixes.values().cloned())
        .collect()
}

pub fn check_new_prefix(config: &Config, prefix: &str) -> Result<()> {
    validate_prefix(prefix)?;
    if used_prefixes(config).contains(prefix) {
        return Err(AppError::new(ErrorCode::PrefixDuplicate, "이미 사용 중인 접두어입니다"));
    }
    Ok(())
}

// Why: 앱 밖에서 만든 폴더는 접두어가 없다. 가장 가까운 상위 폴더, 없으면 프로젝트 접두어를 쓴다.
pub fn folder_prefix(config: &Config, folder: &RelPath) -> String {
    let mut current = folder.clone();
    while !current.is_root() {
        if let Some(p) = config.folder_prefixes.get(current.as_str()) {
            return p.clone();
        }
        current = current.parent();
    }
    config.prefix.clone()
}

// Why: 복원·가져오기로 config가 과거 값이 되어도 트리에 있는 가장 큰 번호보다 작은 번호를 주지 않는다.
pub fn next_number<'a>(config: &Config, prefix: &str, existing_ids: impl IntoIterator<Item = &'a str>) -> u32 {
    let last = config.last_numbers.get(prefix).copied().unwrap_or(0);
    let in_tree = existing_ids.into_iter().filter_map(|id| id_number(id, prefix)).max().unwrap_or(0);
    last.max(in_tree) + 1
}

fn id_number(id: &str, prefix: &str) -> Option<u32> {
    let digits = id.strip_prefix(prefix)?.strip_prefix('-')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub fn format_id(prefix: &str, number: u32) -> String {
    format!("{prefix}-{number:03}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use std::collections::BTreeMap;

    fn config() -> Config {
        Config {
            version: 1,
            name: "n".into(),
            prefix: "NSI".into(),
            docs_root: "docs".into(),
            folder_prefixes: BTreeMap::from([("수강".to_string(), "ENR".to_string()), ("수강/유예".to_string(), "GRC".to_string())]),
            last_numbers: BTreeMap::from([("ENR".to_string(), 2), ("GRC".to_string(), 0), ("NSI".to_string(), 0), ("OLD".to_string(), 4)]),
            remote_url: None,
        }
    }

    #[test]
    fn ac04_format_id_pads_to_three_digits() {
        assert_eq!(format_id("ENR", 1), "ENR-001");
        assert_eq!(format_id("ENR", 42), "ENR-042");
        assert_eq!(format_id("ENR", 1000), "ENR-1000");
    }

    #[test]
    fn ec16_next_number_uses_max_of_config_and_tree() {
        let c = config();
        assert_eq!(next_number(&c, "ENR", []), 3);
        assert_eq!(next_number(&c, "ENR", ["ENR-001", "ENR-007", "GRC-020", "ENR-x", "ENRX-050"]), 8);
        assert_eq!(next_number(&c, "GRC", ["GRC-020"]), 21);
        assert_eq!(next_number(&c, "NEW", []), 1);
    }

    #[test]
    fn ac04_folder_prefix_uses_own_then_ancestor_then_project() {
        let c = config();
        let p = |s: &str| folder_prefix(&c, &RelPath::parse(s).unwrap());
        assert_eq!(p("수강"), "ENR");
        assert_eq!(p("수강/유예"), "GRC");
        assert_eq!(p("수강/유예/깊은 폴더"), "GRC");
        assert_eq!(p("수강/밖에서 만든 폴더"), "ENR");
        assert_eq!(p("결제"), "NSI");
        assert_eq!(p(""), "NSI");
    }

    #[test]
    fn ec15_used_prefixes_include_project_last_numbers_and_folders() {
        let mut c = config();
        c.folder_prefixes.insert("손으로 고침".into(), "HND".into());
        let used = used_prefixes(&c);
        for p in ["NSI", "ENR", "GRC", "OLD", "HND"] {
            assert!(used.contains(p), "{p}");
        }
    }

    #[test]
    fn ec15_check_new_prefix_rejects_format_and_duplicates() {
        let c = config();
        for p in ["", "enr", "E", "ABCDEF", "E1", "ÉNR"] {
            assert_eq!(check_new_prefix(&c, p).unwrap_err().code, ErrorCode::PrefixInvalid, "{p}");
        }
        for p in ["NSI", "ENR", "OLD"] {
            assert_eq!(check_new_prefix(&c, p).unwrap_err().code, ErrorCode::PrefixDuplicate, "{p}");
        }
        assert!(check_new_prefix(&c, "PAY").is_ok());
    }
}
