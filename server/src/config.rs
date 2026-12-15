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
        })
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
        .or_else(|| lower.strip_suffix(":80").filter(|_| lower.starts_with("http://")))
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
    ];

    #[test]
    fn rate_limits_default_to_30_auth_and_300_api() {
        let cfg = Config::from_lookup(lookup_from(REQUIRED)).expect("필수 값이 모두 있음");
        assert_eq!(cfg.auth_rate_limit, 30);
        assert_eq!(cfg.api_rate_limit, 300);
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
