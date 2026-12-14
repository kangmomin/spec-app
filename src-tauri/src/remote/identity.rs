use std::sync::{Arc, Mutex};

use iroh::SecretKey;

pub const SERVICE: &str = "spec-app";
pub const ACCOUNT: &str = "remote-identity";

#[derive(Debug)]
pub struct IdentityError;

// Why: 신원 키(iroh 비밀 키)는 파일에 쓰지 않는다. 저장소를 바꿔 끼울 수 있어야 테스트·격리 실행이 실제 자격 증명을 건드리지 않는다.
pub trait IdentityStore: Send + Sync {
    fn load(&self) -> Result<Option<[u8; 32]>, IdentityError>;
    fn save(&self, secret: &[u8; 32]) -> Result<(), IdentityError>;
}

pub struct KeyringStore {
    account: String,
}

impl KeyringStore {
    pub fn new(account: impl Into<String>) -> Self {
        Self { account: account.into() }
    }
}

// Why: 저장된 값이 32바이트가 아니면 오류로 둔다. 새 키로 덮으면 앱의 신원이 바뀌어 모든 연결 문자열이 조용히 무효가 된다.
impl IdentityStore for KeyringStore {
    fn load(&self) -> Result<Option<[u8; 32]>, IdentityError> {
        let entry = keyring::Entry::new(SERVICE, &self.account).map_err(|_| IdentityError)?;
        match entry.get_secret() {
            Ok(bytes) => bytes.try_into().map(Some).map_err(|_| IdentityError),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(IdentityError),
        }
    }

    fn save(&self, secret: &[u8; 32]) -> Result<(), IdentityError> {
        let entry = keyring::Entry::new(SERVICE, &self.account).map_err(|_| IdentityError)?;
        entry.set_secret(secret).map_err(|_| IdentityError)
    }
}

#[derive(Default)]
pub struct MemoryStore(Mutex<Option<[u8; 32]>>);

impl IdentityStore for MemoryStore {
    fn load(&self) -> Result<Option<[u8; 32]>, IdentityError> {
        Ok(*self.0.lock().map_err(|_| IdentityError)?)
    }

    fn save(&self, secret: &[u8; 32]) -> Result<(), IdentityError> {
        *self.0.lock().map_err(|_| IdentityError)? = Some(*secret);
        Ok(())
    }
}

pub fn load_or_create(store: &dyn IdentityStore) -> Result<SecretKey, IdentityError> {
    if let Some(bytes) = store.load()? {
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let secret = SecretKey::generate();
    store.save(&secret.to_bytes())?;
    Ok(secret)
}

// Why: 격리 실행(SPEC_APP_CONFIG_DIR)에서는 사용자의 실제 신원 키를 읽지도 바꾸지도 않게 메모리에만 둔다. 앱을 다시 켜면 새 신원이 된다.
pub fn default_store(isolated: bool) -> Arc<dyn IdentityStore> {
    if isolated { Arc::new(MemoryStore::default()) } else { Arc::new(KeyringStore::new(ACCOUNT)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_created_once_then_reused() {
        let store = MemoryStore::default();

        let first = load_or_create(&store).unwrap();
        let again = load_or_create(&store).unwrap();

        assert_eq!(first.public(), again.public());
        assert_eq!(store.load().ok().flatten(), Some(first.to_bytes()));
    }

    #[test]
    fn identity_store_failure_is_an_error_not_a_new_key() {
        struct Broken;
        impl IdentityStore for Broken {
            fn load(&self) -> Result<Option<[u8; 32]>, IdentityError> {
                Err(IdentityError)
            }
            fn save(&self, _: &[u8; 32]) -> Result<(), IdentityError> {
                panic!("읽기에 실패하면 새 키를 저장하면 안 된다")
            }
        }

        assert!(load_or_create(&Broken).is_err());
    }

    #[test]
    fn identity_types_do_not_implement_debug() {
        assert!(!spec_remote_proto::implements_debug!(MemoryStore));
        assert!(!spec_remote_proto::implements_debug!(KeyringStore));
    }

    // Why: 실제 Windows 자격 증명 관리자를 쓴다. 테스트용 계정 이름으로 만들고 끝에서 지운다. 수동으로만 실행한다.
    #[test]
    #[ignore = "Windows 자격 증명 관리자에 테스트용 항목을 만들었다가 지운다"]
    fn keyring_store_round_trips_with_a_test_account() {
        let suffix: String = spec_remote_proto::random_bytes::<6>().iter().map(|b| format!("{b:02x}")).collect();
        let account = format!("remote-identity-test-{suffix}");
        let store = KeyringStore::new(account.clone());

        let empty = store.load().ok().flatten();
        let created = load_or_create(&store).unwrap();
        let loaded = store.load().ok().flatten();
        let deleted = keyring::Entry::new(SERVICE, &account).unwrap().delete_credential();

        assert_eq!(empty, None);
        assert_eq!(loaded, Some(created.to_bytes()));
        assert!(deleted.is_ok());
        assert_eq!(store.load().ok().flatten(), None);
    }
}
