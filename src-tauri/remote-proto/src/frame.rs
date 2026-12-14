use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::Scope;

// Why: Debug를 구현하지 않는다. key 원문이 들어 있다.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthRequest {
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Scope>,
}

#[derive(Debug)]
pub enum FrameError {
    TooLarge,
    Io(io::Error),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "메시지가 너무 큽니다"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

// Why: 길이를 먼저 보고 상한을 넘으면 본문을 읽지 않는다. 큰 길이를 보내 메모리를 잡는 공격을 막는다.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R, max: usize) -> Result<Vec<u8>, FrameError> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len).await?;
    let len = usize::try_from(u32::from_be_bytes(len)).map_err(|_| FrameError::TooLarge)?;
    if len > max {
        return Err(FrameError::TooLarge);
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    Ok(body)
}

// Why: 스트림 1개에는 메시지 1개만 보낸다. 쓰고 나서 스트림을 닫아 상대가 끝을 알게 한다.
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(body.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "메시지가 너무 큽니다"))?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(body).await?;
    writer.shutdown().await
}

#[cfg(test)]
mod tests {
    use tokio::io::duplex;

    use super::*;

    #[tokio::test]
    async fn frame_round_trips_and_closes_the_stream() {
        let (mut a, mut b) = duplex(64);
        let writer = tokio::spawn(async move {
            write_frame(&mut a, b"{\"x\":1}").await.unwrap();
        });

        let body = read_frame(&mut b, 100).await.unwrap();
        let mut rest = Vec::new();
        b.read_to_end(&mut rest).await.unwrap();

        writer.await.unwrap();
        assert_eq!(body, b"{\"x\":1}");
        assert!(rest.is_empty());
    }

    #[tokio::test]
    async fn frame_empty_body_is_allowed() {
        let (mut a, mut b) = duplex(64);
        write_frame(&mut a, b"").await.unwrap();

        assert_eq!(read_frame(&mut b, 0).await.unwrap(), b"");
    }

    #[tokio::test]
    async fn frame_over_limit_fails_without_reading_the_body() {
        let (mut a, mut b) = duplex(64);
        // Why: 본문을 보내지 않는다. 읽기가 본문을 기다리면 이 테스트는 끝나지 않는다.
        a.write_all(&(101u32).to_be_bytes()).await.unwrap();

        let err = read_frame(&mut b, 100).await.unwrap_err();

        assert!(matches!(err, FrameError::TooLarge), "{err:?}");
        drop(a);
    }

    #[tokio::test]
    async fn frame_cut_short_is_an_io_error() {
        let (mut a, mut b) = duplex(64);
        a.write_all(&(10u32).to_be_bytes()).await.unwrap();
        a.write_all(b"abc").await.unwrap();
        drop(a);

        assert!(matches!(read_frame(&mut b, 100).await, Err(FrameError::Io(_))));
    }

    #[test]
    fn auth_messages_have_fixed_shape() {
        let ok = AuthResponse { ok: true, scope: Some(Scope::Read) };

        assert_eq!(serde_json::to_value(ok).unwrap(), serde_json::json!({ "ok": true, "scope": "read" }));
        assert_eq!(serde_json::to_value(AuthResponse { ok: false, scope: None }).unwrap(), serde_json::json!({ "ok": false }));
        assert!(serde_json::from_str::<AuthRequest>(r#"{"key":"a"}"#).is_ok());
        for text in [r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, r#"{"key":"a","x":1}"#, r#"{}"#, "[]"] {
            assert!(serde_json::from_str::<AuthRequest>(text).is_err(), "{text}");
        }
    }
}
