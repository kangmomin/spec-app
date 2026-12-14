use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use spec_core::{AppError, ErrorCode, fsio};
use spec_remote_proto::{KeyHash, Scope, random_bytes};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const REMOTE_FILE: &str = "remote.json";
pub const MAX_KEYS: usize = 10;
pub const MAX_NAME_CHARS: usize = 40;

// Why: 파일에는 key의 SHA-256 해시만 둔다. 원문은 만든 직후 연결 문자열로 1번만 보여 준다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredKey {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    pub hash: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

impl StoredKey {
    pub fn matches(&self, hash: &KeyHash) -> bool {
        KeyHash::from_hex(&self.hash).is_some_and(|stored| stored.matches(hash))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RemoteConfig {
    pub enabled: bool,
    pub keys: Vec<StoredKey>,
    // Why: 자체 중계 서버를 쓸 때를 위한 자리이다. 화면에서는 바꾸지 않고, 비어 있으면 n0의 중계 서버를 쓴다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
}

// Why: 모든 key를 끝까지 비교한다. 몇 번째 key와 맞았는지가 응답 시간에 드러나지 않게 한다.
pub fn find<'a>(keys: &'a [StoredKey], hash: &KeyHash) -> Option<&'a StoredKey> {
    let mut found = None;
    for key in keys {
        if key.matches(hash) {
            found = Some(key);
        }
    }
    found
}

// Why: 설정을 읽지 못해도 앱 시작을 막지 않는다. 깨진 설정으로 원격 연결을 켜지 않도록 기본값(꺼짐, key 없음)을 쓴다.
pub fn load(config_dir: &Path) -> RemoteConfig {
    fs::read(config_dir.join(REMOTE_FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save(config_dir: &Path, config: &RemoteConfig) -> Result<(), AppError> {
    fs::create_dir_all(config_dir)?;
    let json = serde_json::to_vec_pretty(config).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    fsio::write_atomic(&config_dir.join(REMOTE_FILE), &json)?;
    Ok(())
}

pub fn check_name(name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(AppError::new(ErrorCode::NameInvalid, format!("이름은 1~{MAX_NAME_CHARS}자로 쓰세요. 줄바꿈·탭은 쓸 수 없습니다")));
    }
    Ok(name.to_string())
}

pub fn new_id(existing: &[StoredKey]) -> String {
    loop {
        let id: String = random_bytes::<6>().iter().map(|b| format!("{b:02x}")).collect();
        if !existing.iter().any(|k| k.id == id) {
            return id;
        }
    }
}

pub fn now() -> String {
    OffsetDateTime::now_utc().truncate_to_second().format(&Rfc3339).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use spec_remote_proto::AccessKey;

    use super::*;

    fn key(id: &str, secret: &AccessKey) -> StoredKey {
        StoredKey {
            id: id.into(),
            name: format!("{id} 이름"),
            scope: Scope::Read,
            hash: secret.hash().to_hex(),
            created_at: "2026-12-14T00:00:00Z".into(),
            last_used_at: None,
        }
    }

    #[test]
    fn remote_config_missing_or_broken_file_is_off_without_keys() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join("없는 폴더")), RemoteConfig::default());
        for text in ["{ broken", "[]", r#"{"enabled":"yes"}"#, r#"{"enabled":true,"keys":[{"id":"a"}]}"#] {
            fs::write(dir.path().join(REMOTE_FILE), text).unwrap();
            assert_eq!(load(dir.path()), RemoteConfig::default(), "{text}");
        }
    }

    #[test]
    fn remote_config_saves_hash_only_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("app-config");
        let secret = AccessKey::generate();
        let config = RemoteConfig { enabled: true, keys: vec![key("k1", &secret)], relay_url: None };

        save(&config_dir, &config).unwrap();

        assert_eq!(load(&config_dir), config);
        let text = fs::read_to_string(config_dir.join(REMOTE_FILE)).unwrap();
        assert!(text.contains(&secret.hash().to_hex()), "{text}");
        assert!(!text.contains(&secret.to_text()), "key 원문이 파일에 있으면 안 된다");
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "enabled": true, "keys": [{
                "id": "k1", "name": "k1 이름", "scope": "read", "hash": secret.hash().to_hex(),
                "createdAt": "2026-12-14T00:00:00Z", "lastUsedAt": null
            }] })
        );
    }

    #[test]
    fn remote_config_keeps_relay_url_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(REMOTE_FILE), r#"{"enabled":false,"relayUrl":"https://relay.example.com"}"#).unwrap();

        assert_eq!(load(dir.path()).relay_url.as_deref(), Some("https://relay.example.com"));
    }

    #[test]
    fn find_matches_by_hash_only() {
        let (a, b) = (AccessKey::generate(), AccessKey::generate());
        let keys = vec![key("k1", &a), key("k2", &b), StoredKey { hash: "깨진 해시".into(), ..key("k3", &a) }];

        assert_eq!(find(&keys, &a.hash()).map(|k| k.id.as_str()), Some("k1"));
        assert_eq!(find(&keys, &b.hash()).map(|k| k.id.as_str()), Some("k2"));
        assert_eq!(find(&keys, &AccessKey::generate().hash()), None);
    }

    #[test]
    fn key_names_are_trimmed_and_limited_to_forty_chars() {
        assert_eq!(check_name("  노트북  ").unwrap(), "노트북");
        assert_eq!(check_name(&"가".repeat(40)).unwrap(), "가".repeat(40));
        for bad in ["", "   ", "\t\n", &"가".repeat(41), "줄\n바꿈", "탭\t이름"] {
            let err = check_name(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::NameInvalid, "{bad:?}");
        }
    }

    #[test]
    fn new_ids_are_short_random_and_unique() {
        let existing = vec![key("k1", &AccessKey::generate())];
        let a = new_id(&existing);
        let b = new_id(&existing);

        assert_ne!(a, b);
        assert_eq!(a.len(), 12);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()), "{a}");
    }

    #[test]
    fn now_is_rfc3339_utc_seconds() {
        let text = now();

        assert_eq!(text.len(), "2026-12-14T03:04:05Z".len(), "{text}");
        assert!(text.ends_with('Z') && text.as_bytes()[10] == b'T', "{text}");
    }
}
