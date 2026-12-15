use std::path::PathBuf;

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
        let _ = lookup;
        todo!()
    }

    pub fn secure_cookies(&self) -> bool {
        todo!()
    }

    pub fn public_origin(&self) -> &str {
        todo!()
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
    ];

    #[test]
    fn rate_limits_default_to_30_auth_and_300_api() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).ok().expect("필수 값이 모두 있음");
        assert_eq!(cfg.auth_rate_limit, 30);
        assert_eq!(cfg.api_rate_limit, 300);
    }

    #[test]
    fn missing_variables_are_reported_by_name_only() {
        let missing = Config::from_lookup(|_| None).err().expect("값이 없으면 실패");
        for name in [
            "DATABASE_URL",
            "GOOGLE_CLIENT_ID",
            "GOOGLE_CLIENT_SECRET",
            "PUBLIC_URL",
        ] {
            assert!(missing.contains(&name), "{name} 누락 보고 없음: {missing:?}");
        }

        let partial: Vec<(&str, &str)> = REQUIRED
            .iter()
            .copied()
            .filter(|(k, _)| *k != "GOOGLE_CLIENT_SECRET")
            .collect();
        let missing = Config::from_lookup(lookup_from(&partial)).err().expect("비밀값 누락");
        assert_eq!(missing, vec!["GOOGLE_CLIENT_SECRET"]);
    }
}
