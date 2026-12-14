use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use iroh::EndpointId;

use crate::key::{AccessKey, KEY_BYTES};

pub const CONNECTION_PREFIX: &str = "specapp1.";

// Why: Debug를 구현하지 않는다. access key가 들어 있다.
pub struct ConnectionInfo {
    pub endpoint_id: EndpointId,
    pub access_key: AccessKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStringError {
    Prefix,
    Encoding,
    Length,
    Version,
    PublicKey,
}

// Why: 문구에 입력 값을 넣지 않는다. 연결 문자열이 오류 문구·로그로 새지 않게 한다.
impl fmt::Display for ConnectionStringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = match self {
            Self::Prefix => "specapp1.로 시작하지 않습니다",
            Self::Encoding => "글자가 깨졌습니다",
            Self::Length => "길이가 맞지 않습니다",
            Self::Version => "지원하지 않는 형식입니다. 앱과 연결 프로그램의 버전을 맞추세요",
            Self::PublicKey => "앱의 공개 키가 올바르지 않습니다",
        };
        write!(f, "연결 문자열이 올바르지 않습니다: {detail}")
    }
}

impl std::error::Error for ConnectionStringError {}

const VERSION: u8 = 1;
const PAYLOAD_BYTES: usize = 1 + 32 + KEY_BYTES;

impl ConnectionInfo {
    pub fn encode(&self) -> String {
        let mut bytes = Vec::with_capacity(PAYLOAD_BYTES);
        bytes.push(VERSION);
        bytes.extend_from_slice(self.endpoint_id.as_bytes());
        bytes.extend_from_slice(self.access_key.as_bytes());
        format!("{CONNECTION_PREFIX}{}", BASE64URL_NOPAD.encode(&bytes))
    }

    // Why: 복사해 붙일 때 생기는 앞뒤 공백·줄바꿈은 허용한다.
    pub fn decode(text: &str) -> Result<Self, ConnectionStringError> {
        let body = text.trim().strip_prefix(CONNECTION_PREFIX).ok_or(ConnectionStringError::Prefix)?;
        let bytes = BASE64URL_NOPAD.decode(body.as_bytes()).map_err(|_| ConnectionStringError::Encoding)?;
        let bytes: [u8; PAYLOAD_BYTES] = bytes.try_into().map_err(|_| ConnectionStringError::Length)?;
        if bytes[0] != VERSION {
            return Err(ConnectionStringError::Version);
        }
        let id: [u8; 32] = bytes[1..33].try_into().expect("길이를 위에서 확인했다");
        let key: [u8; KEY_BYTES] = bytes[33..].try_into().expect("길이를 위에서 확인했다");
        let endpoint_id = EndpointId::from_bytes(&id).map_err(|_| ConnectionStringError::PublicKey)?;
        Ok(Self { endpoint_id, access_key: AccessKey::from_bytes(key) })
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;

    fn sample() -> ConnectionInfo {
        ConnectionInfo { endpoint_id: SecretKey::from_bytes(&[3; 32]).public(), access_key: AccessKey::from_bytes([9; 32]) }
    }

    fn payload(version: u8, id: &[u8; 32], key: &[u8]) -> String {
        let mut bytes = vec![version];
        bytes.extend_from_slice(id);
        bytes.extend_from_slice(key);
        format!("{CONNECTION_PREFIX}{}", BASE64URL_NOPAD.encode(&bytes))
    }

    #[test]
    fn connection_string_round_trips() {
        let info = sample();

        let text = info.encode();
        let back = ConnectionInfo::decode(&text).unwrap();

        assert!(text.starts_with("specapp1."));
        assert!(text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_'), "{text}");
        assert_eq!(back.endpoint_id, info.endpoint_id);
        assert_eq!(back.access_key.as_bytes(), info.access_key.as_bytes());
        let padded = format!("  {text}\r\n");
        assert_eq!(ConnectionInfo::decode(&padded).unwrap().endpoint_id, info.endpoint_id);
    }

    #[test]
    fn connection_string_rejects_broken_text() {
        let id = *sample().endpoint_id.as_bytes();
        let good = payload(1, &id, &[9; 32]);
        let cases = [
            ("", ConnectionStringError::Prefix),
            ("specapp2.AAAA", ConnectionStringError::Prefix),
            (&good[CONNECTION_PREFIX.len()..], ConnectionStringError::Prefix),
            ("specapp1.", ConnectionStringError::Length),
            ("specapp1.!!!!", ConnectionStringError::Encoding),
            (&format!("{good}=="), ConnectionStringError::Encoding),
            (&good[..good.len() - 3], ConnectionStringError::Length),
            (&payload(1, &id, &[9; 33]), ConnectionStringError::Length),
            (&payload(2, &id, &[9; 32]), ConnectionStringError::Version),
            (&payload(0, &id, &[9; 32]), ConnectionStringError::Version),
        ];

        for (text, wanted) in cases {
            assert_eq!(ConnectionInfo::decode(text).err(), Some(wanted), "{text}");
        }
    }

    #[test]
    fn connection_string_rejects_invalid_public_key() {
        let bad = (0..=255u8).map(|b| [b; 32]).find(|bytes| EndpointId::from_bytes(bytes).is_err()).unwrap();

        assert_eq!(ConnectionInfo::decode(&payload(1, &bad, &[9; 32])).err(), Some(ConnectionStringError::PublicKey));
    }

    #[test]
    fn connection_string_errors_do_not_echo_the_input() {
        let text = sample().encode();
        let broken = format!("{}x", &text[..text.len() - 1]);

        for input in [text[1..].to_string(), broken, format!("{text}A")] {
            let Err(err) = ConnectionInfo::decode(&input) else { continue };
            let shown = format!("{err} {err:?}");
            assert!(!shown.contains(&input[CONNECTION_PREFIX.len()..]), "{shown}");
            assert!(!shown.contains(&sample().access_key.to_text()), "{shown}");
        }
    }
}
