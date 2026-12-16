use std::path::PathBuf;

use crate::store::{DEFAULT_PACK_MAX_OBJECTS, DEFAULT_TREE_MAX_ENTRIES};
use crate::worktree::FaultPoint;

const MIB: u64 = 1024 * 1024;
// "100 MB"는 10^8 바이트로 둔다(문구의 "100 MB"와 같은 값).
const DEFAULT_PROJECT_MAX_BYTES: u64 = 100_000_000;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub google_client_id: String,
    pub google_client_secret: String,
    pub public_url: String,
    pub port: u16,
    pub web_dir: PathBuf,
    pub ip_header: Option<String>,
    pub trust_proxy_hops: usize,
    pub auth_rate_limit: u32,
    pub api_rate_limit: u32,
    /// 프로젝트 저장소(`projects/`), 임시 파일(`tmp/`), 고아 저장소(`orphans/`)의 상위 폴더.
    pub data_dir: PathBuf,
    /// 사용자 1명이 owner인 프로젝트 수 상한.
    pub project_limit: u32,
    /// 올리기 본문(pack) 크기 상한.
    pub project_max_bytes: u64,
    /// 문서 blob 1개 크기 상한.
    pub doc_max_bytes: u64,
    /// pack 안 객체·delta 결과 1개 크기 상한.
    pub object_max_bytes: u64,
    /// 트리를 걸을 때 방문하는 항목(파일+폴더) 수 상한.
    pub tree_max_entries: u64,
    /// pack 1개의 객체 수 상한.
    pub pack_max_objects: u64,
    /// false면 실시간 편집·기록·트리 조작 끝점이 503 `UNAVAILABLE`.
    pub live_enabled: bool,
    /// 마지막 편집 뒤 자동 기록까지 기다리는 초.
    pub auto_record_idle_secs: u64,
    /// 자동 기록 대상을 찾는 주기(초).
    pub auto_record_scan_secs: u64,
    /// 연결이 없는 문서 방을 메모리에서 내리기까지의 초.
    pub live_room_idle_secs: u64,
    pub link_max_per_project: u32,
    pub link_fail_limit: u32,
    pub key_max_per_project: u32,
    pub key_fail_limit: u32,
    pub mcp_rate_limit: u32,
    /// `/mcp` 요청의 IP별 1분 상한(key 확인 전에 센다). 기본값은 `api_rate_limit`.
    pub mcp_ip_rate_limit: u32,
    /// 소유자 1명이 하루에 만들 수 있는 access key 수.
    pub key_create_daily_limit: u32,
    /// 테스트 전용 실패 주입 지점. 환경 변수로는 켤 수 없다.
    pub fault_point: Option<FaultPoint>,
}

impl Config {
    pub fn from_env() -> Result<Self, Vec<&'static str>> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    // Why: 환경 변수를 직접 바꾸지 않고 테스트할 수 있게 조회 함수를 받는다.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, Vec<&'static str>>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let mut bad: Vec<&'static str> = Vec::new();

        let mut required = |name: &'static str| {
            get(name).unwrap_or_else(|| {
                bad.push(name);
                String::new()
            })
        };
        let database_url = required("DATABASE_URL");
        let google_client_id = required("GOOGLE_CLIENT_ID");
        let google_client_secret = required("GOOGLE_CLIENT_SECRET");
        let public_url = normalize_origin(required("PUBLIC_URL").trim_end_matches('/'));
        if !public_url.is_empty() && !is_origin_url(&public_url) {
            bad.push("PUBLIC_URL");
        }

        let port = parse_or(&get, "PORT", 8080u16, &mut bad, |p| *p > 0);
        let trust_proxy_hops = parse_or(&get, "TRUST_PROXY_HOPS", 0usize, &mut bad, |_| true);
        let auth_rate_limit = parse_or(&get, "AUTH_RATE_LIMIT", 30u32, &mut bad, |n| *n > 0);
        let api_rate_limit = parse_or(&get, "API_RATE_LIMIT", 300u32, &mut bad, |n| *n > 0);
        let web_dir = PathBuf::from(get("WEB_DIR").unwrap_or_else(|| "dist-web".into()));
        let ip_header = get("IP_HEADER");
        let data_dir = PathBuf::from(get("DATA_DIR").unwrap_or_else(|| {
            bad.push("DATA_DIR");
            String::new()
        }));
        let project_limit = parse_or(&get, "PROJECT_LIMIT", 5u32, &mut bad, |n| *n > 0);
        let project_max_bytes = parse_or(
            &get,
            "PROJECT_MAX_BYTES",
            DEFAULT_PROJECT_MAX_BYTES,
            &mut bad,
            |n| *n > 0,
        );
        let doc_max_bytes = parse_or(&get, "DOC_MAX_BYTES", 4 * MIB, &mut bad, |n| *n > 0);
        let object_max_bytes = parse_or(&get, "OBJECT_MAX_BYTES", 16 * MIB, &mut bad, |n| *n > 0);
        let tree_max_entries = parse_or(
            &get,
            "TREE_MAX_ENTRIES",
            DEFAULT_TREE_MAX_ENTRIES,
            &mut bad,
            |n| *n > 0,
        );
        let pack_max_objects = parse_or(
            &get,
            "PACK_MAX_OBJECTS",
            DEFAULT_PACK_MAX_OBJECTS,
            &mut bad,
            |n| *n > 0,
        );
        let live_enabled = parse_or(&get, "LIVE_ENABLED", true, &mut bad, |_| true);
        let auto_record_idle_secs =
            parse_or(&get, "AUTO_RECORD_IDLE_SECS", 300u64, &mut bad, |n| *n > 0);
        let auto_record_scan_secs =
            parse_or(&get, "AUTO_RECORD_SCAN_SECS", 30u64, &mut bad, |n| *n > 0);
        let live_room_idle_secs =
            parse_or(&get, "LIVE_ROOM_IDLE_SECS", 60u64, &mut bad, |n| *n > 0);
        let link_max_per_project =
            parse_or(&get, "LINK_MAX_PER_PROJECT", 100u32, &mut bad, |n| *n > 0);
        let link_fail_limit = parse_or(&get, "LINK_FAIL_LIMIT", 30u32, &mut bad, |n| *n > 0);
        let key_max_per_project =
            parse_or(&get, "KEY_MAX_PER_PROJECT", 20u32, &mut bad, |n| *n > 0);
        let key_fail_limit = parse_or(&get, "KEY_FAIL_LIMIT", 30u32, &mut bad, |n| *n > 0);
        let mcp_rate_limit = parse_or(&get, "MCP_RATE_LIMIT", 120u32, &mut bad, |n| *n > 0);
        let mcp_ip_rate_limit =
            parse_or(&get, "MCP_IP_RATE_LIMIT", api_rate_limit, &mut bad, |n| {
                *n > 0
            });
        let key_create_daily_limit =
            parse_or(&get, "KEY_CREATE_DAILY_LIMIT", 50u32, &mut bad, |n| *n > 0);

        if !bad.is_empty() {
            return Err(bad);
        }
        Ok(Self {
            database_url,
            google_client_id,
            google_client_secret,
            public_url,
            port,
            web_dir,
            ip_header,
            trust_proxy_hops,
            auth_rate_limit,
            api_rate_limit,
            data_dir,
            project_limit,
            project_max_bytes,
            doc_max_bytes,
            object_max_bytes,
            tree_max_entries,
            pack_max_objects,
            live_enabled,
            auto_record_idle_secs,
            auto_record_scan_secs,
            live_room_idle_secs,
            link_max_per_project,
            link_fail_limit,
            key_max_per_project,
            key_fail_limit,
            mcp_rate_limit,
            mcp_ip_rate_limit,
            key_create_daily_limit,
            fault_point: None,
        })
    }

    // Why: volume 권한이 틀리면 첫 올리기에서야 실패하므로, 시작 때 실제로 써 보고 실패하면 서버를 띄우지 않는다.
    pub fn check_data_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        let probe = self.data_dir.join(".write-test");
        std::fs::write(&probe, b"ok")?;
        std::fs::remove_file(&probe)
    }

    // Why: http 주소는 로컬 확인용이라 `__Host-` 접두사와 Secure를 쓸 수 없다.
    pub fn secure_cookies(&self) -> bool {
        self.public_url.starts_with("https://")
    }

    pub fn public_origin(&self) -> &str {
        let rest_start = self.public_url.find("://").map_or(0, |i| i + 3);
        match self.public_url[rest_start..].find('/') {
            Some(i) => &self.public_url[..rest_start + i],
            None => &self.public_url,
        }
    }
}

/// 실시간 편집 메모리 상한. `Config`와 따로 두어 기존 설정 생성 코드를 바꾸지 않는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveLimits {
    /// 메모리에 둘 문서 방 수 상한(`LIVE_MAX_ROOMS`).
    pub max_rooms: usize,
    /// 모든 방 상태 바이트 합 상한(`LIVE_MAX_BYTES`).
    pub max_bytes: usize,
}

impl Default for LiveLimits {
    fn default() -> Self {
        Self {
            max_rooms: 500,
            max_bytes: 512 * MIB as usize,
        }
    }
}

impl LiveLimits {
    pub fn from_env() -> Result<Self, Vec<&'static str>> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> Result<Self, Vec<&'static str>>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let mut bad = Vec::new();
        let d = Self::default();
        let limits = Self {
            max_rooms: parse_or(&get, "LIVE_MAX_ROOMS", d.max_rooms, &mut bad, |n| *n > 0),
            max_bytes: parse_or(&get, "LIVE_MAX_BYTES", d.max_bytes, &mut bad, |n| *n > 0),
        };
        if bad.is_empty() { Ok(limits) } else { Err(bad) }
    }
}

fn parse_or<T, G, V>(
    get: &G,
    name: &'static str,
    default: T,
    bad: &mut Vec<&'static str>,
    valid: V,
) -> T
where
    T: std::str::FromStr + Copy,
    G: Fn(&str) -> Option<String>,
    V: Fn(&T) -> bool,
{
    match get(name) {
        None => default,
        Some(raw) => match raw.parse::<T>() {
            Ok(v) if valid(&v) => v,
            _ => {
                bad.push(name);
                default
            }
        },
    }
}

// Why: 브라우저는 Origin을 소문자·기본 포트 생략으로 보낸다. 설정 값도 같은 모양으로 맞춰야 문자열 비교가 맞는다.
fn normalize_origin(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    lower
        .strip_suffix(":443")
        .filter(|_| lower.starts_with("https://"))
        .or_else(|| {
            lower
                .strip_suffix(":80")
                .filter(|_| lower.starts_with("http://"))
        })
        .unwrap_or(&lower)
        .to_string()
}

// Why: redirect_uri와 Origin 비교가 이 값에 기대므로 경로·쿼리가 붙은 주소는 받지 않는다.
fn is_origin_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    match rest {
        Some(host) => !host.is_empty() && !host.contains(['/', '?', '#', '@', ' ']),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    const REQUIRED: &[(&str, &str)] = &[
        ("DATABASE_URL", "postgres://u:p@localhost/db"),
        ("GOOGLE_CLIENT_ID", "client.apps.googleusercontent.com"),
        ("GOOGLE_CLIENT_SECRET", "secret-value"),
        ("PUBLIC_URL", "https://spec.example.test"),
        ("PORT", "8080"),
        ("WEB_DIR", "/app/dist-web"),
        ("DATA_DIR", "/data"),
    ];

    #[test]
    fn rate_limits_default_to_30_auth_and_300_api() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.auth_rate_limit, 30);
        assert_eq!(cfg.api_rate_limit, 300);
    }

    // 근거: Plan "올리기 처리 순서" 2·5·9 (PROJECT_LIMIT 5, OBJECT_MAX_BYTES 16 MiB, DOC_MAX_BYTES 4 MiB)
    #[test]
    fn ct02_upload_limits_default_to_plan_values() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.data_dir, PathBuf::from("/data"));
        assert_eq!(cfg.project_limit, 5);
        assert_eq!(cfg.doc_max_bytes, 4 * 1024 * 1024);
        assert_eq!(cfg.object_max_bytes, 16 * 1024 * 1024);
    }

    #[test]
    fn tree_and_pack_object_limits_default_and_reject_zero() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.tree_max_entries, 100_000);
        assert_eq!(cfg.pack_max_objects, 1_000_000);

        let mut pairs = REQUIRED.to_vec();
        pairs.push(("TREE_MAX_ENTRIES", "0"));
        pairs.push(("PACK_MAX_OBJECTS", "x"));
        let bad = Config::from_lookup(lookup_from(&pairs))
            .err()
            .expect("0·숫자 아님은 실패");
        assert_eq!(bad, vec!["TREE_MAX_ENTRIES", "PACK_MAX_OBJECTS"]);
    }

    #[test]
    fn link_limits_default_and_reject_zero() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.link_max_per_project, 100);
        assert_eq!(cfg.link_fail_limit, 30);

        let mut pairs = REQUIRED.to_vec();
        pairs.push(("LINK_MAX_PER_PROJECT", "0"));
        pairs.push(("LINK_FAIL_LIMIT", "x"));
        let bad = Config::from_lookup(lookup_from(&pairs))
            .err()
            .expect("0·숫자 아님은 실패");
        assert_eq!(bad, vec!["LINK_MAX_PER_PROJECT", "LINK_FAIL_LIMIT"]);
    }

    #[test]
    fn key_limits_default_and_reject_zero() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.key_max_per_project, 20);
        assert_eq!(cfg.key_fail_limit, 30);
        assert_eq!(cfg.mcp_rate_limit, 120);

        let mut pairs = REQUIRED.to_vec();
        pairs.push(("KEY_MAX_PER_PROJECT", "0"));
        pairs.push(("KEY_FAIL_LIMIT", "x"));
        pairs.push(("MCP_RATE_LIMIT", "-1"));
        let bad = Config::from_lookup(lookup_from(&pairs))
            .err()
            .expect("0·숫자 아님은 실패");
        assert_eq!(
            bad,
            vec!["KEY_MAX_PER_PROJECT", "KEY_FAIL_LIMIT", "MCP_RATE_LIMIT"]
        );
    }

    #[test]
    fn mcp_ip_limit_follows_api_limit_and_daily_key_limit_defaults() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.mcp_ip_rate_limit, cfg.api_rate_limit);
        assert_eq!(cfg.key_create_daily_limit, 50);

        let mut pairs = REQUIRED.to_vec();
        pairs.push(("API_RATE_LIMIT", "77"));
        let cfg = Config::from_lookup(lookup_from(&pairs)).expect("API 상한");
        assert_eq!(cfg.mcp_ip_rate_limit, 77);
        pairs.push(("MCP_IP_RATE_LIMIT", "9"));
        pairs.push(("KEY_CREATE_DAILY_LIMIT", "3"));
        let cfg = Config::from_lookup(lookup_from(&pairs)).expect("따로 준 값");
        assert_eq!((cfg.mcp_ip_rate_limit, cfg.key_create_daily_limit), (9, 3));

        let mut pairs = REQUIRED.to_vec();
        pairs.push(("MCP_IP_RATE_LIMIT", "0"));
        pairs.push(("KEY_CREATE_DAILY_LIMIT", "x"));
        let bad = Config::from_lookup(lookup_from(&pairs))
            .err()
            .expect("0·숫자 아님은 실패");
        assert_eq!(bad, vec!["MCP_IP_RATE_LIMIT", "KEY_CREATE_DAILY_LIMIT"]);
    }

    #[test]
    fn missing_variables_are_reported_by_name_only() {
        let missing = Config::from_lookup(|_| None)
            .err()
            .expect("값이 없으면 실패");
        for name in [
            "DATABASE_URL",
            "GOOGLE_CLIENT_ID",
            "GOOGLE_CLIENT_SECRET",
            "PUBLIC_URL",
        ] {
            assert!(
                missing.contains(&name),
                "{name} 누락 보고 없음: {missing:?}"
            );
        }

        let partial: Vec<(&str, &str)> = REQUIRED
            .iter()
            .copied()
            .filter(|(k, _)| *k != "GOOGLE_CLIENT_SECRET")
            .collect();
        let missing = Config::from_lookup(lookup_from(&partial))
            .err()
            .expect("비밀값 누락");
        assert_eq!(missing, vec!["GOOGLE_CLIENT_SECRET"]);
    }
}
