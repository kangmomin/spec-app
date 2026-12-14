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

// Why: 길이를 먼저 보고 상한을 넘으면 본문을 읽지 않는다. 상한 안이어도 버퍼는 받은 만큼만 키워서, 길이만 크게 적고 본문을 보내지 않는 상대가 메모리를 잡지 못한다.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R, max: usize) -> Result<Vec<u8>, FrameError> {
    let mut prefix = [0u8; 4];
    reader.read_exact(&mut prefix).await?;
    let declared = u32::from_be_bytes(prefix);
    let len = usize::try_from(declared).map_err(|_| FrameError::TooLarge)?;
    if len > max {
        return Err(FrameError::TooLarge);
    }
    let mut body = Vec::new();
    (&mut *reader).take(u64::from(declared)).read_to_end(&mut body).await?;
    if body.len() < len {
        return Err(FrameError::Io(io::ErrorKind::UnexpectedEof.into()));
    }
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
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::{ReadBuf, duplex};

    use super::*;

    // Why: 읽기에 내준 버퍼의 최대 크기를 기록한다. 길이 머리만 보고 버퍼를 미리 잡는지 확인한다.
    struct Probe {
        data: Vec<u8>,
        pos: usize,
        largest_buffer: usize,
    }

    impl AsyncRead for Probe {
        fn poll_read(mut self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            self.largest_buffer = self.largest_buffer.max(buf.remaining());
            let n = buf.remaining().min(self.data.len() - self.pos);
            let start = self.pos;
            buf.put_slice(&self.data[start..start + n]);
            self.pos += n;
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn frame_buffer_grows_with_received_bytes_not_the_declared_length() {
        let mut data = (1024u32 * 1024).to_be_bytes().to_vec();
        data.extend_from_slice(b"abc");
        let mut probe = Probe { data, pos: 0, largest_buffer: 0 };

        let result = read_frame(&mut probe, 4 * 1024 * 1024).await;

        assert!(matches!(result, Err(FrameError::Io(_))), "{result:?}");
        assert!(probe.largest_buffer < 64 * 1024, "{}", probe.largest_buffer);
    }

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
