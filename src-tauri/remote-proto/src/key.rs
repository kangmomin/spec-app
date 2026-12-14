use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub const KEY_BYTES: usize = 32;

// Why: 운영체제 난수를 쓰지 못하면 안전한 key를 만들 수 없으므로 계속하지 않는다.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("운영체제 난수를 읽을 수 없습니다");
    bytes
}

// Why: Debug를 구현하지 않는다. key 원문이 로그·오류 문구에 실수로 들어가지 않게 한다.
#[derive(Clone)]
pub struct AccessKey([u8; KEY_BYTES]);

impl AccessKey {
    pub fn generate() -> Self {
        Self(random_bytes())
    }

    pub fn from_bytes(bytes: [u8; KEY_BYTES]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_BYTES] {
        &self.0
    }

    pub fn hash(&self) -> KeyHash {
        KeyHash(Sha256::digest(self.0).into())
    }

    pub fn to_text(&self) -> String {
        BASE64URL_NOPAD.encode(&self.0)
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let bytes = BASE64URL_NOPAD.decode(text.as_bytes()).ok()?;
        Some(Self(bytes.try_into().ok()?))
    }
}

#[derive(Clone, Copy)]
pub struct KeyHash([u8; 32]);

impl KeyHash {
    pub fn to_hex(&self) -> String {
        HEXLOWER.encode(&self.0)
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let bytes = HEXLOWER.decode(text.as_bytes()).ok()?;
        Some(Self(bytes.try_into().ok()?))
    }

    // Why: 비교 시간으로 저장된 해시를 추측하지 못하게 일정 시간 비교를 쓴다.
    pub fn matches(&self, other: &KeyHash) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_key_text_round_trips_and_hash_is_sha256() {
        let key = AccessKey::from_bytes([7; 32]);

        let back = AccessKey::from_text(&key.to_text()).unwrap();

        assert_eq!(back.as_bytes(), key.as_bytes());
        assert_eq!(key.hash().to_hex(), HEXLOWER.encode(&Sha256::digest([7u8; 32])));
        assert!(KeyHash::from_hex(&key.hash().to_hex()).unwrap().matches(&key.hash()));
    }

    #[test]
    fn access_key_rejects_wrong_length_or_encoding() {
        for text in ["", "abc", "!!!!", &BASE64URL_NOPAD.encode(&[1; 31]), &BASE64URL_NOPAD.encode(&[1; 33])] {
            assert!(AccessKey::from_text(text).is_none(), "{text}");
        }
        for text in ["", "zz", &"a".repeat(63), &"a".repeat(66), &"A".repeat(64)] {
            assert!(KeyHash::from_hex(text).is_none(), "{text}");
        }
    }

    #[test]
    fn generated_keys_differ_and_hashes_compare_by_value() {
        let a = AccessKey::generate();
        let b = AccessKey::generate();

        assert_ne!(a.as_bytes(), b.as_bytes());
        assert!(!a.hash().matches(&b.hash()));
        assert!(a.hash().matches(&a.clone().hash()));
    }
}
