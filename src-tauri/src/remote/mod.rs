pub mod identity;
pub mod keys;
mod limit;
mod server;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, VarInt};
use iroh::{EndpointId, RelayUrl, SecretKey};
use serde::Serialize;
use spec_core::{AppError, ErrorCode};
use spec_remote_proto::{AccessKey, ConnectionInfo, KeyHash, Network, Scope, close};
use tauri::async_runtime::{self, Mutex};

use crate::commands::blocking;
use crate::mcp::ToolDeps;
use identity::IdentityStore;
use keys::{MAX_KEYS, RemoteConfig, StoredKey};
use limit::Limiter;
use server::{MAX_CONNECTIONS, MAX_CONNECTIONS_PER_KEY, ServerHandle, Timeouts};

const IDENTITY_FAILED: &str = "원격 연결의 신원 키를 Windows 자격 증명 관리자에서 읽거나 저장할 수 없습니다";
const START_FAILED: &str = "원격 연결을 시작할 수 없습니다. 네트워크 연결을 확인하세요";
const RELAY_INVALID: &str = "remote.json의 중계 서버 주소(relayUrl)가 올바르지 않습니다";
// Why: 마지막 사용 시각은 메모리에서 매번 바꾸고, 파일에는 1분에 1번까지만 쓴다.
const USAGE_SAVE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct RemoteOptions {
    pub network: Network,
    pub auth_timeout: Duration,
    pub idle_timeout: Duration,
    pub write_timeout: Duration,
}

impl RemoteOptions {
    pub fn n0() -> Self {
        Self {
            network: Network::N0 { relay: None },
            auth_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(10 * 60),
            write_timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessKeyInfo {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

impl From<&StoredKey> for AccessKeyInfo {
    fn from(k: &StoredKey) -> Self {
        Self { id: k.id.clone(), name: k.name.clone(), scope: k.scope, created_at: k.created_at.clone(), last_used_at: k.last_used_at.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub enabled: bool,
    pub running: bool,
    pub endpoint_id: Option<String>,
    pub error: Option<String>,
    pub keys: Vec<AccessKeyInfo>,
    pub connections: usize,
}

// Why: Debug를 구현하지 않는다. 연결 문자열에 access key가 들어 있다.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedAccessKey {
    pub key: AccessKeyInfo,
    pub connection_string: String,
}

struct LiveConn {
    key_id: String,
    conn: Connection,
}

struct Table {
    config: RemoteConfig,
    conns: HashMap<u64, LiveConn>,
    next_conn: u64,
    usage_saved_at: Option<Instant>,
}

// Why: 원격 연결 작업(연결마다 1개)과 화면 명령이 같이 쓰는 상태이다. key 확인·연결 등록과 key 삭제·연결 끊기가 같은 잠금 안에서 일어나 삭제된 key의 연결이 남지 않는다.
pub(crate) struct Shared {
    config_dir: PathBuf,
    save_lock: Mutex<()>,
    table: StdMutex<Table>,
    limiter: StdMutex<Limiter<EndpointId>>,
}

pub(crate) struct Authed {
    scope: Scope,
    save_usage: bool,
    _registration: Registration,
}

pub(crate) enum Denied {
    UnknownKey,
    Busy,
}

// Why: 연결 작업이 어떻게 끝나든(끊김, 중지, 작업 취소) 연결 목록에서 빠지게 한다.
struct Registration {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.shared.table().conns.remove(&self.id);
    }
}

impl Shared {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn limiter(&self) -> MutexGuard<'_, Limiter<EndpointId>> {
        self.limiter.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_full(&self) -> bool {
        self.table().conns.len() >= MAX_CONNECTIONS
    }

    // Why: key 1개가 인증 후 자리를 모두 차지하지 못하게 key마다 연결 수를 제한한다. 자리가 없으면 마지막 사용 시각도 바꾸지 않는다.
    fn authenticate(self: &Arc<Self>, hash: &KeyHash, conn: &Connection) -> Result<Authed, Denied> {
        let mut table = self.table();
        let (key_id, scope) = keys::find(&table.config.keys, hash).map(|k| (k.id.clone(), k.scope)).ok_or(Denied::UnknownKey)?;
        let same_key = table.conns.values().filter(|c| c.key_id == key_id).count();
        if table.conns.len() >= MAX_CONNECTIONS || same_key >= MAX_CONNECTIONS_PER_KEY {
            return Err(Denied::Busy);
        }
        if let Some(key) = table.config.keys.iter_mut().find(|k| k.id == key_id) {
            key.last_used_at = Some(keys::now());
        }
        let now = Instant::now();
        let save_usage = table.usage_saved_at.is_none_or(|t| now.duration_since(t) >= USAGE_SAVE_INTERVAL);
        if save_usage {
            table.usage_saved_at = Some(now);
        }
        let id = table.next_conn;
        table.next_conn += 1;
        table.conns.insert(id, LiveConn { key_id, conn: conn.clone() });
        Ok(Authed { scope, save_usage, _registration: Registration { shared: self.clone(), id } })
    }

    // Why: 저장을 1개씩 하고, 저장 직전의 메모리 상태를 쓴다. 늦게 끝난 저장이 새 상태를 옛 상태로 덮지 않는다.
    async fn persist(&self) -> Result<(), AppError> {
        let _guard = self.save_lock.lock().await;
        let snapshot = self.table().config.clone();
        let dir = self.config_dir.clone();
        blocking(move || keys::save(&dir, &snapshot)).await
    }
}

#[derive(Default)]
struct Slot {
    handle: Option<ServerHandle>,
    error: Option<String>,
}

struct Inner {
    shared: Arc<Shared>,
    deps: ToolDeps,
    identity: Arc<dyn IdentityStore>,
    options: RemoteOptions,
    secret: Mutex<Option<SecretKey>>,
    server: Mutex<Slot>,
}

// Why: Debug를 구현하지 않는다. 신원 키를 가지고 있다.
#[derive(Clone)]
pub struct RemoteState(Arc<Inner>);

impl RemoteState {
    pub fn new(deps: ToolDeps, config_dir: PathBuf, identity: Arc<dyn IdentityStore>, options: RemoteOptions) -> Self {
        let table = Table { config: keys::load(&config_dir), conns: HashMap::new(), next_conn: 0, usage_saved_at: None };
        let shared =
            Arc::new(Shared { config_dir, save_lock: Mutex::new(()), table: StdMutex::new(table), limiter: StdMutex::new(Limiter::default()) });
        Self(Arc::new(Inner { shared, deps, identity, options, secret: Mutex::new(None), server: Mutex::new(Slot::default()) }))
    }

    // Why: 앱 setup(동기)에서 부른다. 지난 실행에서 켜 둔 설정이면 화면을 막지 않고 뒤에서 시작한다.
    pub fn init(deps: ToolDeps, config_dir: PathBuf, identity: Arc<dyn IdentityStore>, options: RemoteOptions) -> Self {
        let state = Self::new(deps, config_dir, identity, options);
        if state.0.shared.table().config.enabled {
            let resumed = state.clone();
            async_runtime::spawn(async move {
                let mut slot = resumed.0.server.lock().await;
                if slot.handle.is_none() && resumed.0.shared.table().config.enabled {
                    resumed.start_into(&mut slot).await;
                }
            });
        }
        state
    }

    pub async fn status(&self) -> RemoteStatus {
        let slot = self.0.server.lock().await;
        self.status_from(&slot)
    }

    #[cfg(test)]
    pub fn connection_count(&self) -> usize {
        self.0.shared.table().conns.len()
    }

    // Why: 끄기는 MCP와 같은 규칙이다. 설정을 저장하지 못해도 먼저 멈춘다. 켜기는 시작에 실패해도 설정을 저장하고 오류를 보여 준다.
    pub async fn set_enabled(&self, enabled: bool) -> Result<RemoteStatus, AppError> {
        let mut slot = self.0.server.lock().await;
        if !enabled {
            if let Some(handle) = slot.handle.take() {
                handle.stop().await;
            }
            slot.error = None;
        }
        {
            let shared = &self.0.shared;
            let _guard = shared.save_lock.lock().await;
            let mut next = shared.table().config.clone();
            next.enabled = enabled;
            let dir = shared.config_dir.clone();
            blocking(move || keys::save(&dir, &next)).await?;
            shared.table().config.enabled = enabled;
        }
        if enabled && !slot.handle.as_ref().is_some_and(ServerHandle::is_running) {
            if let Some(handle) = slot.handle.take() {
                handle.stop().await;
            }
            slot.error = None;
            self.start_into(&mut slot).await;
        }
        Ok(self.status_from(&slot))
    }

    // Why: 원격 연결이 꺼져 있어도 만들 수 있다. 연결 문자열은 신원 키의 공개 키와 새 key로 만들고, 파일에는 key의 해시만 쓴다.
    pub async fn create_access_key(&self, name: String, scope: Scope) -> Result<CreatedAccessKey, AppError> {
        let name = keys::check_name(&name)?;
        let secret = self.secret().await?;
        let shared = &self.0.shared;
        let _guard = shared.save_lock.lock().await;
        let access_key = AccessKey::generate();
        let (next, stored) = {
            let table = shared.table();
            if table.config.keys.len() >= MAX_KEYS {
                return Err(AppError::new(
                    ErrorCode::NameInvalid,
                    format!("access key는 {MAX_KEYS}개까지 만들 수 있습니다. 쓰지 않는 key를 삭제하세요"),
                ));
            }
            let stored = StoredKey {
                id: keys::new_id(&table.config.keys),
                name,
                scope,
                hash: access_key.hash().to_hex(),
                created_at: keys::now(),
                last_used_at: None,
            };
            let mut next = table.config.clone();
            next.keys.push(stored.clone());
            (next, stored)
        };
        let dir = shared.config_dir.clone();
        blocking(move || keys::save(&dir, &next)).await?;
        shared.table().config.keys.push(stored.clone());
        let connection_string = ConnectionInfo { endpoint_id: secret.public(), access_key }.encode();
        Ok(CreatedAccessKey { key: AccessKeyInfo::from(&stored), connection_string })
    }

    // Why: 저장보다 먼저 메모리에서 지우고 열린 연결을 끊는다. 저장에 실패해도 이번 실행에서는 그 key로 연결할 수 없다.
    pub async fn delete_access_key(&self, id: &str) -> Result<RemoteStatus, AppError> {
        {
            let shared = &self.0.shared;
            let _guard = shared.save_lock.lock().await;
            let next = {
                let mut table = shared.table();
                let Some(pos) = table.config.keys.iter().position(|k| k.id == id) else {
                    return Err(AppError::new(ErrorCode::NotFound, "access key가 없습니다"));
                };
                table.config.keys.remove(pos);
                for live in table.conns.values().filter(|c| c.key_id == id) {
                    live.conn.close(VarInt::from_u32(close::KEY_REVOKED), b"");
                }
                table.config.clone()
            };
            let dir = shared.config_dir.clone();
            blocking(move || keys::save(&dir, &next)).await?;
        }
        Ok(self.status().await)
    }

    #[cfg(test)]
    pub async fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.0.server.lock().await.handle.as_ref().and_then(ServerHandle::local_addr)
    }

    async fn secret(&self) -> Result<SecretKey, AppError> {
        let mut cached = self.0.secret.lock().await;
        if let Some(secret) = cached.as_ref() {
            return Ok(secret.clone());
        }
        let store = self.0.identity.clone();
        let secret =
            blocking(move || identity::load_or_create(store.as_ref()).map_err(|_| AppError::new(ErrorCode::Io, IDENTITY_FAILED))).await?;
        *cached = Some(secret.clone());
        Ok(secret)
    }

    async fn start_into(&self, slot: &mut Slot) {
        let secret = match self.secret().await {
            Ok(secret) => secret,
            Err(e) => {
                slot.error = Some(e.message);
                return;
            }
        };
        let relay = self.0.shared.table().config.relay_url.clone();
        let network = match (&self.0.options.network, relay) {
            (Network::N0 { .. }, Some(url)) => match url.parse::<RelayUrl>() {
                Ok(url) => Network::N0 { relay: Some(url) },
                Err(_) => {
                    slot.error = Some(RELAY_INVALID.into());
                    return;
                }
            },
            (network, _) => network.clone(),
        };
        let options = &self.0.options;
        let timeouts = Timeouts { auth: options.auth_timeout, idle: options.idle_timeout, write: options.write_timeout };
        match server::start(self.0.shared.clone(), self.0.deps.clone(), secret, &network, timeouts).await {
            Ok(handle) => slot.handle = Some(handle),
            Err(_) => slot.error = Some(START_FAILED.into()),
        }
    }

    fn status_from(&self, slot: &Slot) -> RemoteStatus {
        let table = self.0.shared.table();
        let running = slot.handle.as_ref().is_some_and(ServerHandle::is_running);
        RemoteStatus {
            enabled: table.config.enabled,
            running,
            endpoint_id: slot.handle.as_ref().filter(|_| running).map(|h| h.endpoint_id().to_string()),
            error: slot.error.clone(),
            keys: table.config.keys.iter().map(AccessKeyInfo::from).collect(),
            connections: table.conns.len(),
        }
    }
}
