use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const EXP_LEEWAY_SECS: i64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Clone, Debug, Deserialize)]
pub struct IdTokenClaims {
    pub iss: String,
    pub aud: Audience,
    #[serde(default)]
    pub azp: Option<String>,
    pub exp: i64,
    #[serde(default)]
    pub sub: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub email_verified: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedIdentity {
    pub sub: String,
    pub email: String,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimsError {
    Issuer,
    Audience,
    Expired,
    EmailNotVerified,
    MissingSub,
    MissingEmail,
}

#[derive(Clone, Debug)]
pub struct ExchangeError(pub String);

// Why: Google 호출을 trait 뒤에 두어 통합 테스트가 가짜 Google을 쓸 수 있게 한다.
pub trait IdentityProvider: Send + Sync + 'static {
    fn authorize_url(&self, state: &str, redirect_uri: &str) -> String;

    fn exchange<'a>(
        &'a self,
        code: &'a str,
        redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<IdTokenClaims, ExchangeError>>;
}

// Why: 서명 검증을 생략하는 대신(TLS로 직접 받은 토큰) 클레임 확인은 trait 밖에서 항상 같은 규칙으로 한다.
pub fn verify_claims(
    claims: &IdTokenClaims,
    client_id: &str,
    now_unix: i64,
) -> Result<VerifiedIdentity, ClaimsError> {
    if !GOOGLE_ISSUERS.contains(&claims.iss.as_str()) {
        return Err(ClaimsError::Issuer);
    }
    let audience_ok = match &claims.aud {
        Audience::One(aud) => aud == client_id,
        Audience::Many(auds) => {
            auds.iter().any(|a| a == client_id) && claims.azp.as_deref() == Some(client_id)
        }
    };
    if !audience_ok {
        return Err(ClaimsError::Audience);
    }
    if claims.exp.saturating_add(EXP_LEEWAY_SECS) < now_unix {
        return Err(ClaimsError::Expired);
    }
    let sub = non_empty(&claims.sub).ok_or(ClaimsError::MissingSub)?;
    let email = non_empty(&claims.email).ok_or(ClaimsError::MissingEmail)?;
    if claims.email_verified != Some(true) {
        return Err(ClaimsError::EmailNotVerified);
    }
    Ok(VerifiedIdentity {
        sub: sub.to_string(),
        email: email.to_string(),
        name: claims.name.clone(),
    })
}

fn non_empty(v: &Option<String>) -> Option<&str> {
    v.as_deref().filter(|s| !s.is_empty())
}

const GOOGLE_ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];
const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const TOKEN_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TOKEN_RESPONSE: usize = 64 * 1024;

pub fn http_client() -> reqwest::Client {
    // Why: reqwest가 provider 없이 빌드되므로 직접 설치한다(이미 설치되면 실패해도 결과는 같다).
    // ring 경고는 양자 내성 키 교환이 없다는 뜻이고, aws-lc를 들이지 않으려고 ring을 쓴다.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(TOKEN_TIMEOUT)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP 클라이언트 생성")
}

pub struct GoogleProvider {
    pub client_id: String,
    client_secret: String,
    http: reqwest::Client,
}

impl GoogleProvider {
    pub fn new(client_id: String, client_secret: String) -> Self {
        Self {
            client_id,
            client_secret,
            http: http_client(),
        }
    }

    async fn exchange_inner(
        &self,
        code: &str,
        redirect_uri: &str,
    ) -> Result<IdTokenClaims, ExchangeError> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.client_secret.as_str()),
            ("redirect_uri", redirect_uri),
        ];
        let mut resp = self
            .http
            .post(TOKEN_URL)
            .form(&form)
            .send()
            .await
            .map_err(|e| ExchangeError(format!("토큰 요청 실패: {e}")))?;
        let status = resp.status();
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_TOKEN_RESPONSE as u64)
        {
            return Err(ExchangeError("토큰 응답이 너무 큼".into()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ExchangeError(format!("토큰 응답 읽기 실패: {e}")))?
        {
            if body.len() + chunk.len() > MAX_TOKEN_RESPONSE {
                return Err(ExchangeError("토큰 응답이 너무 큼".into()));
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            return Err(ExchangeError(format!("토큰 응답 상태 {status}")));
        }

        #[derive(Deserialize)]
        struct TokenResponse {
            id_token: String,
        }
        let token: TokenResponse = serde_json::from_slice(&body)
            .map_err(|_| ExchangeError("토큰 응답에 id_token 없음".into()))?;
        decode_id_token_payload(&token.id_token)
    }
}

// Why: id_token은 Google 토큰 끝점에서 TLS로 직접 받은 값이라 서명 대신 클레임만 확인한다(OIDC Core 3.1.3.7).
fn decode_id_token_payload(id_token: &str) -> Result<IdTokenClaims, ExchangeError> {
    let payload = id_token
        .split('.')
        .nth(1)
        .ok_or_else(|| ExchangeError("id_token 형식 오류".into()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| ExchangeError("id_token 디코딩 실패".into()))?;
    serde_json::from_slice(&bytes).map_err(|_| ExchangeError("id_token 클레임 형식 오류".into()))
}

impl IdentityProvider for GoogleProvider {
    fn authorize_url(&self, state: &str, redirect_uri: &str) -> String {
        reqwest::Url::parse_with_params(
            AUTHORIZE_URL,
            [
                ("client_id", self.client_id.as_str()),
                ("redirect_uri", redirect_uri),
                ("response_type", "code"),
                ("scope", "openid email profile"),
                ("state", state),
            ],
        )
        .expect("고정 주소")
        .into()
    }

    fn exchange<'a>(
        &'a self,
        code: &'a str,
        redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<IdTokenClaims, ExchangeError>> {
        Box::pin(self.exchange_inner(code, redirect_uri))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = "client-1.apps.googleusercontent.com";
    const NOW: i64 = 1_800_000_000;

    fn good() -> IdTokenClaims {
        IdTokenClaims {
            iss: "https://accounts.google.com".into(),
            aud: Audience::One(CLIENT.into()),
            azp: None,
            exp: NOW + 3600,
            sub: Some("google-sub-1".into()),
            email: Some("user@example.com".into()),
            email_verified: Some(true),
            name: Some("User".into()),
        }
    }

    #[test]
    fn accepts_valid_claims() {
        let id = verify_claims(&good(), CLIENT, NOW).expect("유효한 클레임");
        assert_eq!(id.sub, "google-sub-1");
        assert_eq!(id.email, "user@example.com");
        assert_eq!(id.name.as_deref(), Some("User"));
    }

    #[test]
    fn accepts_both_google_issuers() {
        for iss in ["https://accounts.google.com", "accounts.google.com"] {
            let c = IdTokenClaims {
                iss: iss.into(),
                ..good()
            };
            assert!(verify_claims(&c, CLIENT, NOW).is_ok(), "{iss} 거부됨");
        }
    }

    #[test]
    fn rejects_other_issuer() {
        for iss in ["https://evil.example.com", "http://accounts.google.com", ""] {
            let c = IdTokenClaims {
                iss: iss.into(),
                ..good()
            };
            assert_eq!(
                verify_claims(&c, CLIENT, NOW),
                Err(ClaimsError::Issuer),
                "{iss}"
            );
        }
    }

    #[test]
    fn rejects_other_audience() {
        let c = IdTokenClaims {
            aud: Audience::One("other-client".into()),
            ..good()
        };
        assert_eq!(verify_claims(&c, CLIENT, NOW), Err(ClaimsError::Audience));
    }

    #[test]
    fn multiple_audiences_require_matching_azp() {
        let many = Audience::Many(vec![CLIENT.into(), "other-client".into()]);

        let ok = IdTokenClaims {
            aud: many.clone(),
            azp: Some(CLIENT.into()),
            ..good()
        };
        assert!(verify_claims(&ok, CLIENT, NOW).is_ok());

        let no_azp = IdTokenClaims {
            aud: many.clone(),
            azp: None,
            ..good()
        };
        assert_eq!(
            verify_claims(&no_azp, CLIENT, NOW),
            Err(ClaimsError::Audience)
        );

        let wrong_azp = IdTokenClaims {
            aud: many,
            azp: Some("other-client".into()),
            ..good()
        };
        assert_eq!(
            verify_claims(&wrong_azp, CLIENT, NOW),
            Err(ClaimsError::Audience)
        );

        let missing = IdTokenClaims {
            aud: Audience::Many(vec!["a".into(), "b".into()]),
            azp: Some(CLIENT.into()),
            ..good()
        };
        assert_eq!(
            verify_claims(&missing, CLIENT, NOW),
            Err(ClaimsError::Audience)
        );
    }

    #[test]
    fn exp_allows_60_second_skew_only() {
        let within = IdTokenClaims {
            exp: NOW - 59,
            ..good()
        };
        assert!(verify_claims(&within, CLIENT, NOW).is_ok());

        let past = IdTokenClaims {
            exp: NOW - 61,
            ..good()
        };
        assert_eq!(verify_claims(&past, CLIENT, NOW), Err(ClaimsError::Expired));
    }

    #[test]
    fn requires_email_verified_true() {
        for v in [Some(false), None] {
            let c = IdTokenClaims {
                email_verified: v,
                ..good()
            };
            assert_eq!(
                verify_claims(&c, CLIENT, NOW),
                Err(ClaimsError::EmailNotVerified),
                "{v:?}"
            );
        }
    }

    #[test]
    fn rejects_missing_sub() {
        for sub in [None, Some(String::new())] {
            let c = IdTokenClaims { sub, ..good() };
            assert_eq!(verify_claims(&c, CLIENT, NOW), Err(ClaimsError::MissingSub));
        }
    }

    #[test]
    fn rejects_missing_email() {
        for email in [None, Some(String::new())] {
            let c = IdTokenClaims { email, ..good() };
            assert_eq!(
                verify_claims(&c, CLIENT, NOW),
                Err(ClaimsError::MissingEmail)
            );
        }
    }

    #[test]
    fn claims_deserialize_from_google_payload() {
        let single: IdTokenClaims = serde_json::from_str(
            r#"{"iss":"accounts.google.com","aud":"c","exp":1,"sub":"s","email":"e@x.com","email_verified":true}"#,
        )
        .expect("aud 문자열");
        assert_eq!(single.aud, Audience::One("c".into()));

        let many: IdTokenClaims = serde_json::from_str(
            r#"{"iss":"accounts.google.com","aud":["c","d"],"azp":"c","exp":1}"#,
        )
        .expect("aud 배열, sub·email 없음");
        assert_eq!(many.aud, Audience::Many(vec!["c".into(), "d".into()]));
        assert_eq!(many.sub, None);
        assert_eq!(many.email, None);
    }
}
