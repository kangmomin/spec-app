use std::time::Duration;

use serde::Deserialize;
use spec_core::AppError;
use tokio_util::sync::CancellationToken;

use super::Me;

// Why: 실제 구현은 tauri-plugin-opener를 쓴다. 테스트는 열린 주소를 받아 loopback에 직접 요청하는 가짜를 쓴다.
pub trait Opener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), String>;
}

// Why: Debug를 구현하지 않는다. 세션 토큰 원문을 가지고 있다.
#[derive(Deserialize)]
pub struct TokenResponse {
    pub token: String,
    pub user: Me,
}

pub async fn run_login(
    _client: &reqwest::Client,
    _server_url: &str,
    _opener: &dyn Opener,
    _timeout: Duration,
    _cancel: CancellationToken,
) -> Result<TokenResponse, AppError> {
    todo!()
}
