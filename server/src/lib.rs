pub mod auth;
pub mod cleanup;
pub mod config;
pub mod error;
pub mod google;
pub mod limit;
pub mod session;
pub mod web;

use std::process::ExitCode;
use std::sync::Arc;

use axum::Router;
use sqlx::PgPool;

pub use config::Config;
pub use error::{ApiError, ErrorCode};
pub use google::{
    Audience, BoxFuture, ClaimsError, ExchangeError, IdTokenClaims, IdentityProvider,
    VerifiedIdentity, verify_claims,
};
pub use limit::RateLimiter;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pool: PgPool,
    pub google: Arc<dyn IdentityProvider>,
    pub auth_limiter: Arc<RateLimiter>,
    pub api_limiter: Arc<RateLimiter>,
}

impl AppState {
    pub fn new(config: Config, pool: PgPool, google: Arc<dyn IdentityProvider>) -> Self {
        let auth_limiter = Arc::new(RateLimiter::new(
            config.auth_rate_limit,
            limit::WINDOW,
            limit::MAX_ENTRIES,
        ));
        let api_limiter = Arc::new(RateLimiter::new(
            config.api_rate_limit,
            limit::WINDOW,
            limit::MAX_ENTRIES,
        ));
        Self {
            config: Arc::new(config),
            pool,
            google,
            auth_limiter,
            api_limiter,
        }
    }
}

pub fn router(state: AppState) -> Router {
    // Why: 스텁 단계라 경로를 등록하지 않는다(모든 요청이 빈 404).
    let _ = state;
    Router::new()
}

pub async fn run() -> ExitCode {
    todo!()
}
