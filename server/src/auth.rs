use serde::{Deserialize, Serialize};

use crate::config::Config;

pub const OAUTH_TX_MAX_AGE_SECS: i64 = 600;
pub const SESSION_MAX_AGE_SECS: i64 = 2_592_000;
pub const APP_CODE_TTL_SECS: i64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientKind {
    Web,
    App,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTx {
    pub state: String,
    pub client: ClientKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_state: Option<String>,
}

impl OAuthTx {
    pub fn encode(&self) -> String {
        todo!()
    }

    // Why: 쿠키는 브라우저가 돌려주는 값이라 start와 같은 형식 검사를 다시 한다.
    pub fn decode(value: &str) -> Option<Self> {
        let _ = value;
        todo!()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginFailure {
    State,
    Cancelled,
    Email,
    Google,
    Rate,
}

impl LoginFailure {
    pub fn as_str(self) -> &'static str {
        todo!()
    }
}

pub fn is_valid_verifier(verifier: &str) -> bool {
    let _ = verifier;
    todo!()
}

pub fn is_valid_challenge(challenge: &str) -> bool {
    let _ = challenge;
    todo!()
}

pub fn is_valid_app_state(state: &str) -> bool {
    let _ = state;
    todo!()
}

pub fn parse_port(raw: &str) -> Option<u16> {
    let _ = raw;
    todo!()
}

pub fn s256_challenge(verifier: &str) -> String {
    let _ = verifier;
    todo!()
}

pub fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    let _ = (verifier, challenge);
    todo!()
}

pub fn session_cookie_name(config: &Config) -> &'static str {
    let _ = config;
    todo!()
}

pub fn oauth_tx_cookie_name(config: &Config) -> &'static str {
    let _ = config;
    todo!()
}

pub fn session_cookie(config: &Config, token: &str) -> String {
    let _ = (config, token);
    todo!()
}

pub fn session_cookie_removal(config: &Config) -> String {
    let _ = config;
    todo!()
}

pub fn oauth_tx_cookie(config: &Config, tx: &OAuthTx) -> String {
    let _ = (config, tx);
    todo!()
}

pub fn oauth_tx_cookie_removal(config: &Config) -> String {
    let _ = config;
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // Why: 표준 예시 값(RFC 7636 부록 B)으로 S256 계산 결과를 고정한다.
    const RFC_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const RFC_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const SERVER_STATE: &str = "c2VydmVyLXN0YXRlLWV4YW1wbGUtMzItYnl0ZXMtYWJj";

    fn config(public_url: &str) -> Config {
        Config {
            database_url: "postgres://unused".into(),
            google_client_id: "client".into(),
            google_client_secret: "secret".into(),
            public_url: public_url.into(),
            port: 8080,
            web_dir: PathBuf::from("dist-web"),
            ip_header: None,
            trust_proxy_hops: 0,
            auth_rate_limit: 30,
            api_rate_limit: 300,
        }
    }

    fn attrs(cookie: &str) -> Vec<String> {
        cookie
            .split(';')
            .skip(1)
            .map(|a| a.trim().to_ascii_lowercase())
            .collect()
    }

    fn has_attr(cookie: &str, attr: &str) -> bool {
        attrs(cookie).iter().any(|a| a == &attr.to_ascii_lowercase())
    }

    fn app_tx() -> OAuthTx {
        OAuthTx {
            state: SERVER_STATE.into(),
            client: ClientKind::App,
            port: Some(53123),
            challenge: Some(RFC_CHALLENGE.into()),
            app_state: Some("YXBwLXN0YXRlLTE2Ynl0ZXM".into()),
        }
    }

    fn web_tx() -> OAuthTx {
        OAuthTx {
            state: SERVER_STATE.into(),
            client: ClientKind::Web,
            port: None,
            challenge: None,
            app_state: None,
        }
    }

    #[test]
    fn verifier_length_must_be_43_to_128() {
        assert!(is_valid_verifier(&"a".repeat(43)));
        assert!(is_valid_verifier(&"a".repeat(128)));
        assert!(!is_valid_verifier(&"a".repeat(42)));
        assert!(!is_valid_verifier(&"a".repeat(129)));
        assert!(!is_valid_verifier(""));
    }

    #[test]
    fn verifier_allows_only_unreserved_characters() {
        assert!(is_valid_verifier(RFC_VERIFIER));
        assert!(is_valid_verifier(&format!("{}-._~", "A1".repeat(20))));
        for bad in ['+', '/', '=', ' ', '%', 'é'] {
            let v = format!("{}{bad}", "a".repeat(43));
            assert!(!is_valid_verifier(&v), "{bad:?} 허용됨");
        }
    }

    #[test]
    fn challenge_must_be_s256_base64url() {
        assert!(is_valid_challenge(RFC_CHALLENGE));
        assert!(!is_valid_challenge(&RFC_CHALLENGE[..42]));
        assert!(!is_valid_challenge(&format!("{RFC_CHALLENGE}A")));
        assert!(!is_valid_challenge(&format!("{}+", &RFC_CHALLENGE[..42])));
        assert!(!is_valid_challenge(&format!("{}=", &RFC_CHALLENGE[..42])));
    }

    #[test]
    fn app_state_must_be_16_to_128_base64url() {
        assert!(is_valid_app_state(&"A".repeat(16)));
        assert!(is_valid_app_state(&"A".repeat(128)));
        assert!(is_valid_app_state("abcDEF0123-_xyz9"));
        assert!(!is_valid_app_state(&"A".repeat(15)));
        assert!(!is_valid_app_state(&"A".repeat(129)));
        for bad in ['.', '~', '+', '/', '=', ' '] {
            let s = format!("{}{bad}", "A".repeat(16));
            assert!(!is_valid_app_state(&s), "{bad:?} 허용됨");
        }
    }

    #[test]
    fn port_must_be_1024_to_65535() {
        assert_eq!(parse_port("1024"), Some(1024));
        assert_eq!(parse_port("53123"), Some(53123));
        assert_eq!(parse_port("65535"), Some(65535));
        for bad in ["1023", "80", "0", "65536", "70000", "-1", "abc", ""] {
            assert_eq!(parse_port(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn s256_matches_rfc7636_vector() {
        assert_eq!(s256_challenge(RFC_VERIFIER), RFC_CHALLENGE);
    }

    #[test]
    fn verify_pkce_accepts_only_matching_verifier() {
        assert!(verify_pkce(RFC_VERIFIER, RFC_CHALLENGE));
        assert!(!verify_pkce(&"a".repeat(43), RFC_CHALLENGE));
        assert!(!verify_pkce(RFC_VERIFIER, &"A".repeat(43)));
    }

    #[test]
    fn oauth_tx_roundtrips_and_is_cookie_safe() {
        for tx in [web_tx(), app_tx()] {
            let encoded = tx.encode();
            assert!(
                encoded
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "base64url 아님: {encoded}"
            );
            assert_eq!(OAuthTx::decode(&encoded), Some(tx));
        }
    }

    #[test]
    fn oauth_tx_decode_rechecks_formats() {
        assert_eq!(OAuthTx::decode("not base64 !!"), None);

        let bad_port = OAuthTx { port: Some(80), ..app_tx() };
        assert_eq!(OAuthTx::decode(&bad_port.encode()), None);

        let no_port = OAuthTx { port: None, ..app_tx() };
        assert_eq!(OAuthTx::decode(&no_port.encode()), None);

        let bad_challenge = OAuthTx { challenge: Some("short".into()), ..app_tx() };
        assert_eq!(OAuthTx::decode(&bad_challenge.encode()), None);

        let bad_app_state = OAuthTx { app_state: Some("bad state!".into()), ..app_tx() };
        assert_eq!(OAuthTx::decode(&bad_app_state.encode()), None);
    }

    #[test]
    fn session_cookie_has_required_attributes() {
        let cfg = config("https://spec.example.test");
        let c = session_cookie(&cfg, "tok123");
        assert!(c.starts_with("__Host-sid=tok123;"), "{c}");
        for a in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/", "Max-Age=2592000"] {
            assert!(has_attr(&c, a), "{a} 없음: {c}");
        }
        assert!(!attrs(&c).iter().any(|a| a.starts_with("domain")), "{c}");
        assert_eq!(session_cookie_name(&cfg), "__Host-sid");
    }

    #[test]
    fn oauth_tx_cookie_has_required_attributes() {
        let cfg = config("https://spec.example.test");
        let tx = web_tx();
        let c = oauth_tx_cookie(&cfg, &tx);
        assert!(c.starts_with(&format!("__Host-oauth_tx={};", tx.encode())), "{c}");
        for a in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/", "Max-Age=600"] {
            assert!(has_attr(&c, a), "{a} 없음: {c}");
        }
        assert_eq!(oauth_tx_cookie_name(&cfg), "__Host-oauth_tx");
    }

    #[test]
    fn removal_cookies_keep_secure_and_path() {
        let cfg = config("https://spec.example.test");
        for (c, name) in [
            (session_cookie_removal(&cfg), "__Host-sid"),
            (oauth_tx_cookie_removal(&cfg), "__Host-oauth_tx"),
        ] {
            assert!(c.starts_with(&format!("{name}=;")), "{c}");
            for a in ["Secure", "Path=/", "Max-Age=0"] {
                assert!(has_attr(&c, a), "{a} 없음: {c}");
            }
        }
    }

    #[test]
    fn http_public_url_drops_host_prefix_and_secure() {
        let cfg = config("http://localhost:8080");
        assert_eq!(session_cookie_name(&cfg), "sid");
        assert_eq!(oauth_tx_cookie_name(&cfg), "oauth_tx");

        let cookies = [
            session_cookie(&cfg, "tok123"),
            oauth_tx_cookie(&cfg, &web_tx()),
            session_cookie_removal(&cfg),
            oauth_tx_cookie_removal(&cfg),
        ];
        for c in cookies {
            assert!(!c.starts_with("__Host-"), "{c}");
            assert!(!has_attr(&c, "Secure"), "{c}");
            assert!(has_attr(&c, "Path=/"), "{c}");
        }
        let s = session_cookie(&cfg, "tok123");
        assert!(s.starts_with("sid=tok123;"), "{s}");
        assert!(has_attr(&s, "HttpOnly") && has_attr(&s, "SameSite=Lax"), "{s}");
    }

    #[test]
    fn login_failure_values_match_redirect_table() {
        assert_eq!(LoginFailure::State.as_str(), "state");
        assert_eq!(LoginFailure::Cancelled.as_str(), "cancelled");
        assert_eq!(LoginFailure::Email.as_str(), "email");
        assert_eq!(LoginFailure::Google.as_str(), "google");
        assert_eq!(LoginFailure::Rate.as_str(), "rate");
    }
}
