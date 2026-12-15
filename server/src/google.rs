use std::future::Future;
use std::pin::Pin;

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
    let _ = (claims, client_id, now_unix);
    todo!()
}

pub fn http_client() -> reqwest::Client {
    todo!()
}

pub struct GoogleProvider {
    pub client_id: String,
    client_secret: String,
    http: reqwest::Client,
}

impl GoogleProvider {
    pub fn new(client_id: String, client_secret: String) -> Self {
        let _ = (client_id, client_secret);
        todo!()
    }
}

impl IdentityProvider for GoogleProvider {
    fn authorize_url(&self, state: &str, redirect_uri: &str) -> String {
        let _ = (state, redirect_uri, &self.client_secret, &self.http);
        todo!()
    }

    fn exchange<'a>(
        &'a self,
        code: &'a str,
        redirect_uri: &'a str,
    ) -> BoxFuture<'a, Result<IdTokenClaims, ExchangeError>> {
        let _ = (code, redirect_uri);
        todo!()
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
            let c = IdTokenClaims { iss: iss.into(), ..good() };
            assert!(verify_claims(&c, CLIENT, NOW).is_ok(), "{iss} 거부됨");
        }
    }

    #[test]
    fn rejects_other_issuer() {
        for iss in ["https://evil.example.com", "http://accounts.google.com", ""] {
            let c = IdTokenClaims { iss: iss.into(), ..good() };
            assert_eq!(verify_claims(&c, CLIENT, NOW), Err(ClaimsError::Issuer), "{iss}");
        }
    }

    #[test]
    fn rejects_other_audience() {
        let c = IdTokenClaims { aud: Audience::One("other-client".into()), ..good() };
        assert_eq!(verify_claims(&c, CLIENT, NOW), Err(ClaimsError::Audience));
    }

    #[test]
    fn multiple_audiences_require_matching_azp() {
        let many = Audience::Many(vec![CLIENT.into(), "other-client".into()]);

        let ok = IdTokenClaims { aud: many.clone(), azp: Some(CLIENT.into()), ..good() };
        assert!(verify_claims(&ok, CLIENT, NOW).is_ok());

        let no_azp = IdTokenClaims { aud: many.clone(), azp: None, ..good() };
        assert_eq!(verify_claims(&no_azp, CLIENT, NOW), Err(ClaimsError::Audience));

        let wrong_azp = IdTokenClaims { aud: many, azp: Some("other-client".into()), ..good() };
        assert_eq!(verify_claims(&wrong_azp, CLIENT, NOW), Err(ClaimsError::Audience));

        let missing = IdTokenClaims {
            aud: Audience::Many(vec!["a".into(), "b".into()]),
            azp: Some(CLIENT.into()),
            ..good()
        };
        assert_eq!(verify_claims(&missing, CLIENT, NOW), Err(ClaimsError::Audience));
    }

    #[test]
    fn exp_allows_60_second_skew_only() {
        let within = IdTokenClaims { exp: NOW - 59, ..good() };
        assert!(verify_claims(&within, CLIENT, NOW).is_ok());

        let past = IdTokenClaims { exp: NOW - 61, ..good() };
        assert_eq!(verify_claims(&past, CLIENT, NOW), Err(ClaimsError::Expired));
    }

    #[test]
    fn requires_email_verified_true() {
        for v in [Some(false), None] {
            let c = IdTokenClaims { email_verified: v, ..good() };
            assert_eq!(verify_claims(&c, CLIENT, NOW), Err(ClaimsError::EmailNotVerified), "{v:?}");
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
            assert_eq!(verify_claims(&c, CLIENT, NOW), Err(ClaimsError::MissingEmail));
        }
    }

    #[test]
    fn claims_deserialize_from_google_payload() {
        let single: IdTokenClaims = serde_json::from_str(
            r#"{"iss":"accounts.google.com","aud":"c","exp":1,"sub":"s","email":"e@x.com","email_verified":true}"#,
        )
        .expect("aud 문자열");
        assert_eq!(single.aud, Audience::One("c".into()));

        let many: IdTokenClaims =
            serde_json::from_str(r#"{"iss":"accounts.google.com","aud":["c","d"],"azp":"c","exp":1}"#)
                .expect("aud 배열, sub·email 없음");
        assert_eq!(many.aud, Audience::Many(vec!["c".into(), "d".into()]));
        assert_eq!(many.sub, None);
        assert_eq!(many.email, None);
    }
}
