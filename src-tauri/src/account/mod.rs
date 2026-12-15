pub mod login;

#[cfg(test)]
mod tests;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use spec_core::{AppError, ErrorCode, fsio};
use tokio_util::sync::CancellationToken;

pub use login::Opener;

pub const SERVICE: &str = crate::remote::identity::SERVICE;
pub const ACCOUNT: &str = "server-session";
pub const ACCOUNT_FILE: &str = "account.json";
// Why: 배포한 서버 주소가 정해지면 이 값을 바꾼다. 사용자는 설정에서 다른 주소를 쓸 수 있다.
pub const DEFAULT_SERVER_URL: &str = "https://spec.up.railway.app";

const URL_INVALID_MESSAGE: &str = "서버 주소는 https://로 시작하는 주소만 쓸 수 있습니다";
const STORE_FAILED_MESSAGE: &str = "Windows 자격 증명 관리자에서 서버 로그인 정보를 읽거나 저장할 수 없습니다";
const IN_PROGRESS_MESSAGE: &str = "이미 브라우저에서 로그인하는 중입니다";
const CLIENT_FAILED_MESSAGE: &str = "서버 연결을 준비할 수 없습니다";

// Why: 화면 `src/lib/ipc.ts`의 AccountStatus와 필드 이름이 같아야 한다. 토큰은 화면에 보내지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub server_url: String,
    pub signed_in: bool,
    pub email: Option<String>,
    pub name: Option<String>,
    pub login_pending: bool,
    pub reachable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Me {
    pub email: String,
    pub name: String,
}

#[derive(Debug)]
pub struct TokenStoreError;

// Why: Debug를 구현하지 않는다. 세션 토큰 원문을 가지고 있다.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredToken {
    pub origin: String,
    pub token: String,
}

// Why: 세션 토큰은 파일에 쓰지 않는다. 저장소를 바꿔 끼울 수 있어야 테스트·격리 실행이 실제 자격 증명을 건드리지 않는다.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Result<Option<StoredToken>, TokenStoreError>;
    fn save(&self, token: &StoredToken) -> Result<(), TokenStoreError>;
    fn delete(&self) -> Result<(), TokenStoreError>;
}

pub struct KeyringStore {
    account: String,
}

impl KeyringStore {
    pub fn new(account: impl Into<String>) -> Self {
        Self { account: account.into() }
    }

    fn entry(&self) -> Result<keyring::Entry, TokenStoreError> {
        keyring::Entry::new(SERVICE, &self.account).map_err(|_| TokenStoreError)
    }
}

// Why: 읽을 수 없는 값은 없는 것으로 본다. 세션은 다시 로그인하면 새로 받을 수 있다.
impl TokenStore for KeyringStore {
    fn load(&self) -> Result<Option<StoredToken>, TokenStoreError> {
        match self.entry()?.get_password() {
            Ok(text) => Ok(serde_json::from_str(&text).ok()),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(TokenStoreError),
        }
    }

    fn save(&self, token: &StoredToken) -> Result<(), TokenStoreError> {
        let text = serde_json::to_string(token).map_err(|_| TokenStoreError)?;
        self.entry()?.set_password(&text).map_err(|_| TokenStoreError)
    }

    fn delete(&self) -> Result<(), TokenStoreError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(TokenStoreError),
        }
    }
}

#[derive(Default)]
pub struct MemoryStore(Mutex<Option<StoredToken>>);

impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<StoredToken>, TokenStoreError> {
        Ok(self.0.lock().map_err(|_| TokenStoreError)?.clone())
    }

    fn save(&self, token: &StoredToken) -> Result<(), TokenStoreError> {
        *self.0.lock().map_err(|_| TokenStoreError)? = Some(token.clone());
        Ok(())
    }

    fn delete(&self) -> Result<(), TokenStoreError> {
        *self.0.lock().map_err(|_| TokenStoreError)? = None;
        Ok(())
    }
}

// Why: 격리 실행(SPEC_APP_CONFIG_DIR)에서는 실제 자격 증명을 읽지도 바꾸지도 않는다. 토큰이 없으니 네트워크 호출도 없다.
pub fn default_store(isolated: bool) -> Arc<dyn TokenStore> {
    if isolated { Arc::new(MemoryStore::default()) } else { Arc::new(KeyringStore::new(ACCOUNT)) }
}

fn store_failed(_: TokenStoreError) -> AppError {
    AppError::new(ErrorCode::Io, STORE_FAILED_MESSAGE)
}

pub(crate) fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

// Why: 개발용 로컬 서버만 http를 허용한다. 경로·쿼리가 있으면 사용자가 다른 주소를 붙여 넣은 것으로 보고 거부한다.
pub fn normalize_server_url(input: &str) -> Result<String, AppError> {
    let invalid = || AppError::new(ErrorCode::ServerUrlInvalid, URL_INVALID_MESSAGE);
    let url = reqwest::Url::parse(input.trim()).map_err(|_| invalid())?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && local);
    let origin_only = url.path() == "/" && url.query().is_none() && url.fragment().is_none();
    let no_userinfo = url.username().is_empty() && url.password().is_none();
    if !scheme_ok || url.host_str().is_none() || !origin_only || !no_userinfo {
        return Err(invalid());
    }
    Ok(url.origin().ascii_serialization())
}

// Why: provider가 없으면 release의 panic="abort"로 앱이 끝난다. 클라이언트를 만드는 곳에서 항상 ring provider를 설치한다.
fn client_builder() -> reqwest::ClientBuilder {
    // Why: aws-lc를 빌드에 넣지 않으려고 updater 플러그인과 같은 ring을 쓴다. rustls가 ring을 deprecated로 표시했다.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .tls_backend_rustls()
        // Why: 이동을 따라가지 않는다. 세션 토큰을 다른 곳으로 보내지 않는다.
        .redirect(reqwest::redirect::Policy::none())
}

pub fn http_client() -> Result<reqwest::Client, AppError> {
    client_builder().build().map_err(|_| AppError::new(ErrorCode::Io, CLIENT_FAILED_MESSAGE))
}

/// 올리기·받기용: 전체 상한은 요청마다 주고, 연결 상한만 클라이언트에 둔다.
pub fn transfer_client(connect_timeout: Duration) -> Result<reqwest::Client, AppError> {
    client_builder()
        .connect_timeout(connect_timeout)
        .build()
        .map_err(|_| AppError::new(ErrorCode::Io, CLIENT_FAILED_MESSAGE))
}

#[derive(Clone)]
pub struct AccountOptions {
    pub default_server_url: String,
    pub login_timeout: Duration,
    pub request_timeout: Duration,
    pub logout_timeout: Duration,
}

impl AccountOptions {
    pub fn production() -> Self {
        Self {
            default_server_url: DEFAULT_SERVER_URL.to_string(),
            login_timeout: Duration::from_secs(10 * 60),
            request_timeout: Duration::from_secs(5),
            logout_timeout: Duration::from_secs(3),
        }
    }
}

// Why: 기본 서버 주소는 파일에 쓰지 않는다. 기본 주소를 바꾼 새 버전이 옛 값을 계속 쓰지 않게 한다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AccountFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    server_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

// Why: 로그인 시작·취소·주소 변경·로그아웃이 세대를 올린다. 세대가 바뀐 뒤 끝난 작업의 결과를 버린다.
#[derive(Default)]
struct Session {
    generation: u64,
    // Why: 시작 때 읽지 않고 첫 명령 때 읽는다. setup이 화면 스레드를 막지 않게 한다.
    file: Option<AccountFile>,
    login: Option<CancellationToken>,
    unreachable: bool,
}

enum MeResult {
    Found(Me),
    Unauthorized,
    Unreachable,
}

// Why: 오류에 토큰이 있으면 저장하지 않는 토큰이다. 서버에 남은 세션을 로그아웃한 뒤 오류를 돌려준다.
type LoginEnd = Result<AccountStatus, (Option<StoredToken>, AppError)>;

struct Inner {
    config_dir: PathBuf,
    store: Arc<dyn TokenStore>,
    opener: Arc<dyn Opener>,
    options: AccountOptions,
    session: Mutex<Session>,
    client: OnceLock<reqwest::Client>,
}

// Why: Debug를 구현하지 않는다. 토큰 저장소를 가지고 있다.
#[derive(Clone)]
pub struct AccountState(Arc<Inner>);

impl AccountState {
    pub fn new(config_dir: PathBuf, store: Arc<dyn TokenStore>, opener: Arc<dyn Opener>, options: AccountOptions) -> Self {
        Self(Arc::new(Inner { config_dir, store, opener, options, session: Mutex::new(Session::default()), client: OnceLock::new() }))
    }

    pub async fn status(&self) -> Result<AccountStatus, AppError> {
        let (generation, status, token) = {
            let mut s = self.0.lock();
            let (status, token) = self.0.snapshot(&mut s)?;
            (s.generation, status, token)
        };
        let Some(token) = token else { return Ok(status) };

        let client = self.0.client()?;
        let response = client
            .get(format!("{}/api/me", status.server_url))
            .bearer_auth(&token.token)
            .timeout(self.0.options.request_timeout)
            .send()
            .await;
        let result = match response {
            Ok(r) if r.status() == reqwest::StatusCode::OK => r.json::<Me>().await.map_or(MeResult::Unreachable, MeResult::Found),
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => MeResult::Unauthorized,
            _ => MeResult::Unreachable,
        };

        let mut s = self.0.lock();
        // Why: 기다리는 동안 로그아웃·주소 변경이 있었으면 늦은 응답으로 새 상태를 덮지 않는다.
        if s.generation != generation {
            return self.0.local_status(&mut s);
        }
        match result {
            MeResult::Found(me) => {
                s.unreachable = false;
                self.0.cache(&mut s, Some(me));
            }
            MeResult::Unauthorized => {
                if self.0.store.load().map_err(store_failed)?.as_ref() == Some(&token) {
                    self.0.store.delete().map_err(store_failed)?;
                }
                s.unreachable = false;
                self.0.cache(&mut s, None);
            }
            MeResult::Unreachable => s.unreachable = true,
        }
        self.0.local_status(&mut s)
    }

    pub async fn set_server_url(&self, url: &str) -> Result<AccountStatus, AppError> {
        let url = normalize_server_url(url)?;
        let (old, saved) = {
            let mut s = self.0.lock();
            if self.0.server_url(&mut s) == url {
                return self.0.local_status(&mut s);
            }
            s.generation += 1;
            if let Some(login) = s.login.take() {
                login.cancel();
            }
            let old = self.0.store.load().map_err(store_failed)?;
            if old.is_some() {
                self.0.store.delete().map_err(store_failed)?;
            }
            s.unreachable = false;
            let server_url = (url != self.0.options.default_server_url).then(|| url.clone());
            // Why: 파일 저장이 실패해도 토큰은 이미 지웠다. 옛 서버 세션이 남지 않게 로그아웃을 먼저 시도한 뒤 오류를 돌려준다.
            let saved = self.0.save_file(&mut s, AccountFile { server_url, email: None, name: None });
            (old, saved)
        };
        if let Some(token) = old {
            self.0.remote_logout(&token).await;
        }
        saved?;
        let mut s = self.0.lock();
        self.0.local_status(&mut s)
    }

    pub async fn login(&self) -> Result<AccountStatus, AppError> {
        let client = self.0.client()?;
        let (generation, server_url, cancel) = {
            let mut s = self.0.lock();
            if s.login.is_some() {
                return Err(AppError::new(ErrorCode::LoginInProgress, IN_PROGRESS_MESSAGE));
            }
            let (status, _) = self.0.snapshot(&mut s)?;
            if status.signed_in {
                return Ok(status);
            }
            s.generation += 1;
            let cancel = CancellationToken::new();
            s.login = Some(cancel.clone());
            (s.generation, status.server_url, cancel)
        };

        let timeouts = (self.0.options.login_timeout, self.0.options.request_timeout);
        // Why: 기다리는 동안 잠금을 쥐지 않는다. 취소·로그아웃·주소 변경이 막히지 않아야 한다.
        let end = login::run_login(&client, &server_url, self.0.opener.as_ref(), timeouts, cancel, |response| {
            self.finish_login(generation, &server_url, response)
        })
        .await;

        match end {
            Ok(Ok(status)) => Ok(status),
            Ok(Err((token, error))) => {
                if let Some(token) = token {
                    self.0.remote_logout(&token).await;
                }
                Err(error)
            }
            Err(error) => {
                let mut s = self.0.lock();
                if s.generation == generation {
                    s.login = None;
                }
                Err(error)
            }
        }
    }

    fn finish_login(&self, generation: u64, server_url: &str, response: login::TokenResponse) -> LoginEnd {
        let token = StoredToken { origin: server_url.to_string(), token: response.token };
        let mut s = self.0.lock();
        if s.generation != generation {
            return Err((Some(token), login::cancelled()));
        }
        s.login = None;
        if let Err(e) = self.0.store.save(&token) {
            return Err((Some(token), store_failed(e)));
        }
        s.unreachable = false;
        self.0.cache(&mut s, Some(response.user));
        self.0.local_status(&mut s).map_err(|e| (None, e))
    }

    pub async fn cancel_login(&self) -> Result<AccountStatus, AppError> {
        let mut s = self.0.lock();
        if let Some(login) = s.login.take() {
            s.generation += 1;
            login.cancel();
        }
        self.0.local_status(&mut s)
    }

    pub async fn logout(&self) -> Result<AccountStatus, AppError> {
        let token = {
            let mut s = self.0.lock();
            s.generation += 1;
            if let Some(login) = s.login.take() {
                login.cancel();
            }
            let token = self.0.store.load().map_err(store_failed)?;
            if token.is_some() {
                self.0.store.delete().map_err(store_failed)?;
            }
            s.unreachable = false;
            self.0.cache(&mut s, None);
            token
        };
        if let Some(token) = token {
            self.0.remote_logout(&token).await;
        }
        let mut s = self.0.lock();
        self.0.local_status(&mut s)
    }

    // ---------- 서버 프로젝트 요청용 접근자 ----------

    /// 지금 계정의 서버 주소.
    pub(crate) fn server_url(&self) -> String {
        let mut s = self.0.lock();
        self.0.server_url(&mut s)
    }

    /// 저장한 토큰. origin이 지금 주소와 다를 수 있으므로 쓰는 쪽이 origin을 확인한다.
    pub(crate) fn stored_token(&self) -> Result<Option<StoredToken>, AppError> {
        self.0.store.load().map_err(store_failed)
    }

    pub(crate) fn http(&self) -> Result<reqwest::Client, AppError> {
        self.0.client()
    }

    /// 서버가 401을 돌려준 토큰을 지운다. 요청하는 동안 바뀐 토큰(다시 로그인)은 지우지 않는다. 지웠으면 true.
    pub(crate) fn forget_token(&self, token: &StoredToken) -> Result<bool, AppError> {
        let mut s = self.0.lock();
        if self.0.store.load().map_err(store_failed)?.as_ref() != Some(token) {
            return Ok(false);
        }
        self.0.store.delete().map_err(store_failed)?;
        s.unreachable = false;
        self.0.cache(&mut s, None);
        Ok(true)
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn client(&self) -> Result<reqwest::Client, AppError> {
        if let Some(client) = self.client.get() {
            return Ok(client.clone());
        }
        let client = http_client()?;
        Ok(self.client.get_or_init(|| client).clone())
    }

    // Why: 파일을 읽지 못해도 명령을 막지 않는다. 기본 주소로 동작하고 사용자가 다시 설정할 수 있다.
    fn file<'a>(&self, s: &'a mut Session) -> &'a mut AccountFile {
        s.file.get_or_insert_with(|| {
            fs::read(self.config_dir.join(ACCOUNT_FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
        })
    }

    fn server_url(&self, s: &mut Session) -> String {
        self.file(s).server_url.clone().unwrap_or_else(|| self.options.default_server_url.clone())
    }

    fn save_file(&self, s: &mut Session, next: AccountFile) -> Result<(), AppError> {
        if *self.file(s) == next {
            return Ok(());
        }
        fs::create_dir_all(&self.config_dir)?;
        let json = serde_json::to_vec_pretty(&next).map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
        fsio::write_atomic(&self.config_dir.join(ACCOUNT_FILE), &json)?;
        s.file = Some(next);
        Ok(())
    }

    // Why: 이메일·이름 캐시는 서버에 닿지 못할 때 보여 주는 값일 뿐이다. 쓰기에 실패해도 명령을 실패로 만들지 않는다.
    fn cache(&self, s: &mut Session, me: Option<Me>) {
        let (email, name) = me.map_or((None, None), |m| (Some(m.email), Some(m.name)));
        let next = AccountFile { email, name, ..self.file(s).clone() };
        let _ = self.save_file(s, next);
    }

    // Why: Bearer는 저장한 origin이 지금 주소와 같을 때만 보낸다. 다른 서버의 토큰은 로그아웃 상태로 본다.
    fn snapshot(&self, s: &mut Session) -> Result<(AccountStatus, Option<StoredToken>), AppError> {
        let server_url = self.server_url(s);
        let token = self.store.load().map_err(store_failed)?.filter(|t| t.origin == server_url);
        let signed_in = token.is_some();
        let file = self.file(s).clone();
        let status = AccountStatus {
            server_url,
            signed_in,
            email: file.email.filter(|_| signed_in),
            name: file.name.filter(|_| signed_in),
            login_pending: s.login.is_some(),
            reachable: !(signed_in && s.unreachable),
        };
        Ok((status, token))
    }

    fn local_status(&self, s: &mut Session) -> Result<AccountStatus, AppError> {
        self.snapshot(s).map(|(status, _)| status)
    }

    async fn remote_logout(&self, token: &StoredToken) {
        let Ok(client) = self.client() else { return };
        let _ = client
            .post(format!("{}/auth/logout", token.origin))
            .bearer_auth(&token.token)
            .timeout(self.options.logout_timeout)
            .send()
            .await;
    }
}
