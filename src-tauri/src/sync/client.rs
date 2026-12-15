//! 프로젝트당 WebSocket 1개: 연결(Bearer), 보내기 속도 제한(token bucket). 프레임은 `spec_core::collab::frame`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, http};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub(crate) type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(crate) enum ConnectError {
    /// 업그레이드 전에 서버가 돌려준 HTTP 상태.
    Status(u16),
    Network,
}

/// `{origin}/api/projects/{id}/live`에 연결한다.
pub(crate) async fn connect(origin: &str, project_id: &str, token: &str, timeout: Duration) -> Result<Ws, ConnectError> {
    let url = live_url(origin, project_id).ok_or(ConnectError::Network)?;
    let mut request = url.into_client_request().map_err(|_| ConnectError::Network)?;
    let bearer = http::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| ConnectError::Network)?;
    request.headers_mut().insert(http::header::AUTHORIZATION, bearer);
    // Why: 계정 HTTP와 같은 ring provider를 쓴다(aws-lc를 넣지 않음). provider가 없으면 TLS 연결에서 panic한다.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    match tokio::time::timeout(timeout, tokio_tungstenite::connect_async(request)).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tungstenite::Error::Http(response))) => Err(ConnectError::Status(response.status().as_u16())),
        _ => Err(ConnectError::Network),
    }
}

fn live_url(origin: &str, project_id: &str) -> Option<String> {
    let (scheme, rest) = if let Some(rest) = origin.strip_prefix("https://") {
        ("wss://", rest)
    } else {
        ("ws://", origin.strip_prefix("http://")?)
    };
    Some(format!("{scheme}{}/api/projects/{project_id}/live", rest.trim_end_matches('/')))
}

// Why: 서버는 받은 시각으로 1초 창을 센다. 네트워크 지연으로 간격이 줄어도 넘지 않게 창을 조금 넓게 잡는다.
const WINDOW: Duration = Duration::from_millis(1100);

/// 앱 쪽 보내기 상한: 어느 창 안에서도 메시지·join 수가 상한을 넘지 않게 기다린다.
pub(crate) struct Limiter {
    joins_per_window: usize,
    messages_per_window: usize,
    joins: VecDeque<Instant>,
    messages: VecDeque<Instant>,
}

impl Limiter {
    pub(crate) fn new(joins_per_sec: u32, messages_per_sec: u32) -> Self {
        Self {
            joins_per_window: joins_per_sec.max(1) as usize,
            messages_per_window: messages_per_sec.max(1) as usize,
            joins: VecDeque::new(),
            messages: VecDeque::new(),
        }
    }

    /// 보낼 수 있을 때까지 기다린 뒤 보낸 것으로 센다.
    pub(crate) async fn acquire(&mut self, is_join: bool) {
        loop {
            let now = Instant::now();
            for q in [&mut self.joins, &mut self.messages] {
                while q.front().is_some_and(|t| now.duration_since(*t) >= WINDOW) {
                    q.pop_front();
                }
            }
            let wait_messages = (self.messages.len() >= self.messages_per_window).then(|| self.messages[0]);
            let wait_joins = (is_join && self.joins.len() >= self.joins_per_window).then(|| self.joins[0]);
            match wait_messages.into_iter().chain(wait_joins).max() {
                Some(oldest) => tokio::time::sleep_until((oldest + WINDOW).into()).await,
                None => {
                    self.messages.push_back(now);
                    if is_join {
                        self.joins.push_back(now);
                    }
                    return;
                }
            }
        }
    }
}
