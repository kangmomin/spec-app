pub mod login;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use spec_core::AppError;

pub use login::Opener;

pub const SERVICE: &str = crate::remote::identity::SERVICE;
pub const ACCOUNT: &str = "server-session";
pub const ACCOUNT_FILE: &str = "account.json";
// Why: 배포한 서버 주소가 정해지면 이 값을 바꾼다. 사용자는 설정에서 다른 주소를 쓸 수 있다.
pub const DEFAULT_SERVER_URL: &str = "https://spec-app-server.up.railway.app";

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
}

impl TokenStore for KeyringStore {
    fn load(&self) -> Result<Option<StoredToken>, TokenStoreError> {
        let _ = &self.account;
        todo!()
    }

    fn save(&self, _token: &StoredToken) -> Result<(), TokenStoreError> {
        todo!()
    }

    fn delete(&self) -> Result<(), TokenStoreError> {
        todo!()
    }
}

#[derive(Default)]
pub struct MemoryStore(Mutex<Option<StoredToken>>);

impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<StoredToken>, TokenStoreError> {
        let _ = &self.0;
        todo!()
    }

    fn save(&self, _token: &StoredToken) -> Result<(), TokenStoreError> {
        todo!()
    }

    fn delete(&self) -> Result<(), TokenStoreError> {
        todo!()
    }
}

pub fn default_store(isolated: bool) -> Arc<dyn TokenStore> {
    if isolated { Arc::new(MemoryStore::default()) } else { Arc::new(KeyringStore::new(ACCOUNT)) }
}

pub fn normalize_server_url(_input: &str) -> Result<String, AppError> {
    todo!()
}

// Why: provider가 없으면 release의 panic="abort"로 앱이 끝난다. 클라이언트를 만드는 곳에서 항상 ring provider를 설치한다.
pub fn http_client() -> Result<reqwest::Client, AppError> {
    todo!()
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

// Why: 로그인 시작·취소·주소 변경·로그아웃이 세대를 올린다. 세대가 바뀐 뒤 끝난 작업의 결과를 버린다.
#[derive(Default)]
struct Session {
    generation: u64,
}

#[allow(dead_code)]
struct Inner {
    config_dir: PathBuf,
    store: Arc<dyn TokenStore>,
    opener: Arc<dyn Opener>,
    options: AccountOptions,
    session: Mutex<Session>,
}

// Why: Debug를 구현하지 않는다. 토큰 저장소를 가지고 있다.
#[derive(Clone)]
pub struct AccountState(Arc<Inner>);

impl AccountState {
    pub fn new(config_dir: PathBuf, store: Arc<dyn TokenStore>, opener: Arc<dyn Opener>, options: AccountOptions) -> Self {
        Self(Arc::new(Inner { config_dir, store, opener, options, session: Mutex::new(Session::default()) }))
    }

    pub async fn status(&self) -> Result<AccountStatus, AppError> {
        let _ = self.0.session.lock().map(|s| s.generation);
        todo!()
    }

    pub async fn set_server_url(&self, _url: &str) -> Result<AccountStatus, AppError> {
        todo!()
    }

    pub async fn login(&self) -> Result<AccountStatus, AppError> {
        todo!()
    }

    pub async fn cancel_login(&self) -> Result<AccountStatus, AppError> {
        todo!()
    }

    pub async fn logout(&self) -> Result<AccountStatus, AppError> {
        todo!()
    }
}
