pub mod auth;
pub mod autorecord;
pub mod cleanup;
pub mod config;
pub mod error;
pub mod google;
pub mod invites;
pub mod keys;
pub mod limit;
pub mod links;
pub mod live;
pub mod manifest;
pub mod mcp;
pub mod members;
pub mod projects;
pub mod records;
pub mod session;
pub mod store;
pub mod tree_ops;
pub mod web;
pub mod worktree;

use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router, middleware};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

pub use config::{Config, LiveLimits};
pub use error::{ApiError, ErrorCode};
pub use google::{
    Audience, BoxFuture, ClaimsError, ExchangeError, GoogleProvider, IdTokenClaims,
    IdentityProvider, VerifiedIdentity, verify_claims,
};
pub use limit::RateLimiter;

// Why: 이전 바이너리로 되돌렸을 때 DB에 모르는 마이그레이션이 있어도 시작하게 한다(롤백 대비).
pub static MIGRATOR: sqlx::migrate::Migrator = {
    let mut m = sqlx::migrate!();
    m.ignore_missing = true;
    m
};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pool: PgPool,
    pub google: Arc<dyn IdentityProvider>,
    pub auth_limiter: Arc<RateLimiter>,
    pub api_limiter: Arc<RateLimiter>,
    pub link_limiter: Arc<RateLimiter>,
    pub key_fail_limiter: Arc<RateLimiter>,
    pub mcp_limiter: Arc<RateLimiter<i64>>,
    pub mcp_ip_limiter: Arc<RateLimiter>,
    pub key_create_limiter: Arc<RateLimiter<i64>>,
    pub transfers: Arc<projects::Transfers>,
    /// 실시간 연결·문서 방.
    pub hub: Arc<live::Hub>,
    /// 프로젝트별 서버 쓰기 잠금.
    pub writes: Arc<worktree::Writes>,
    /// 프로젝트별 HEAD 색인.
    pub heads: Arc<manifest::HeadCache>,
}

impl AppState {
    pub fn new(config: Config, pool: PgPool, google: Arc<dyn IdentityProvider>) -> Self {
        Self::with_live_limits(config, pool, google, LiveLimits::default())
    }

    pub fn with_live_limits(
        config: Config,
        pool: PgPool,
        google: Arc<dyn IdentityProvider>,
        limits: LiveLimits,
    ) -> Self {
        let config = Arc::new(config);
        let heads = Arc::new(manifest::HeadCache::new());
        let hub = Arc::new(live::Hub::new(
            pool.clone(),
            config.clone(),
            heads.clone(),
            limits,
        ));
        let writes = Arc::new(worktree::Writes::for_pool(&pool));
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
        let link_limiter = Arc::new(RateLimiter::new(
            config.link_fail_limit,
            limit::WINDOW,
            limit::MAX_ENTRIES,
        ));
        let key_fail_limiter = Arc::new(RateLimiter::new(
            config.key_fail_limit,
            limit::WINDOW,
            limit::MAX_ENTRIES,
        ));
        let mcp_limiter = Arc::new(RateLimiter::new(
            config.mcp_rate_limit,
            limit::WINDOW,
            limit::MAX_ENTRIES,
        ));
        let mcp_ip_limiter = Arc::new(RateLimiter::new(
            config.mcp_ip_rate_limit,
            limit::WINDOW,
            limit::MAX_ENTRIES,
        ));
        let key_create_limiter = Arc::new(RateLimiter::new(
            config.key_create_daily_limit,
            limit::DAY,
            limit::MAX_ENTRIES,
        ));
        Self {
            config,
            pool,
            google,
            auth_limiter,
            api_limiter,
            link_limiter,
            key_fail_limiter,
            mcp_limiter,
            mcp_ip_limiter,
            key_create_limiter,
            transfers: Arc::new(projects::Transfers::new()),
            hub,
            writes,
            heads,
        }
    }
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/me", get(me))
        .merge(projects::routes())
        .merge(members::routes())
        .merge(manifest::routes())
        .merge(tree_ops::routes())
        .merge(records::routes())
        .merge(links::routes())
        .merge(keys::routes())
        .merge(live::socket::routes())
        .fallback(error::not_found)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            limit::api_limit,
        ));

    Router::new()
        .route("/healthz", get(healthz))
        .nest("/api", api)
        .nest("/auth", auth::routes())
        .merge(mcp::routes())
        .fallback_service(web::spa(&state.config.web_dir))
        .layer(middleware::from_fn(web::oauth_discovery_not_found))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            session::require_same_origin,
        ))
        .layer(middleware::from_fn(web::security_headers))
        .layer(middleware::from_fn(web::log_request))
        .with_state(state)
}

async fn me(user: session::CurrentUser) -> Json<auth::UserBody> {
    Json(auth::UserBody {
        email: user.email,
        name: user.name,
    })
}

const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const LIVE_FLUSH_DEADLINE: Duration = Duration::from_secs(5);

async fn healthz(State(state): State<AppState>) -> Response {
    let check = sqlx::query("SELECT 1").execute(&state.pool);
    match tokio::time::timeout(HEALTH_TIMEOUT, check).await {
        Ok(Ok(_)) => (StatusCode::OK, "ok").into_response(),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "unavailable").into_response(),
    }
}

const DB_CONNECT_DEADLINE: Duration = Duration::from_secs(30);
const DB_RETRY_DELAY: Duration = Duration::from_secs(2);

// Why: 배포 직후에는 DB가 아직 준비되지 않았을 수 있어 정해진 시간 동안만 다시 시도한다.
async fn connect_db(url: &str) -> Option<PgPool> {
    let deadline = tokio::time::Instant::now() + DB_CONNECT_DEADLINE;
    loop {
        let attempt = PgPoolOptions::new()
            .max_connections(10)
            .acquire_timeout(Duration::from_secs(5))
            .connect(url)
            .await;
        match attempt {
            Ok(pool) => return Some(pool),
            Err(err) => {
                eprintln!("DB 연결 실패: {err}");
                if tokio::time::Instant::now() + DB_RETRY_DELAY >= deadline {
                    return None;
                }
                tokio::time::sleep(DB_RETRY_DELAY).await;
            }
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

pub async fn run() -> ExitCode {
    let config = match Config::from_env() {
        Ok(c) => c,
        Err(names) => {
            eprintln!(
                "환경 변수가 없거나 값이 올바르지 않습니다: {}",
                names.join(", ")
            );
            return ExitCode::FAILURE;
        }
    };
    let live_limits = match LiveLimits::from_env() {
        Ok(l) => l,
        Err(names) => {
            eprintln!("환경 변수 값이 올바르지 않습니다: {}", names.join(", "));
            return ExitCode::FAILURE;
        }
    };

    // Why: 시작하지 못할 배포가 DB를 먼저 마이그레이션하면 이전 바이너리로 되돌릴 때 SQL 정리가 필요해진다.
    if let Err(err) = config.check_data_dir() {
        eprintln!("DATA_DIR에 쓸 수 없습니다: {err}");
        return ExitCode::FAILURE;
    }
    println!("DATA_DIR 쓰기 시험 통과");
    let Some(pool) = connect_db(&config.database_url).await else {
        eprintln!("DB에 연결하지 못해 종료합니다");
        return ExitCode::FAILURE;
    };
    if let Err(err) = MIGRATOR.run(&pool).await {
        eprintln!("마이그레이션 실패: {err}");
        return ExitCode::FAILURE;
    }
    // Why: 중간에 멈춘 쓰기를 요청을 받기 전에 되돌린다. 실패해도 다음 쓰기 잠금 때 같은 규칙으로 다시 본다.
    if let Err(err) = worktree::recover_markers(&pool, &config.data_dir).await {
        eprintln!("중단된 쓰기 복구 실패: {err}");
    }
    if let Err(err) = projects::sweep_data_dir(&pool, &config.data_dir).await {
        eprintln!("데이터 폴더 정리 실패: {err}");
    }

    let port = config.port;
    let google = Arc::new(GoogleProvider::new(
        config.google_client_id.clone(),
        config.google_client_secret.clone(),
    ));
    cleanup::spawn(pool.clone());
    let state = AppState::with_live_limits(config, pool, google, live_limits);
    let hub = state.hub.clone();
    autorecord::spawn(state.clone());
    let app = router(state);

    let listener = match tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("포트 {port}에 연결하지 못했습니다: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("0.0.0.0:{port}에서 요청을 받습니다");
    let served = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown({
        let hub = hub.clone();
        async move {
            shutdown_signal().await;
            // Why: 업그레이드된 WebSocket은 graceful shutdown이 기다리지 않으므로 직접 1012로 닫는다.
            hub.shutdown();
        }
    })
    .await;
    if tokio::time::timeout(LIVE_FLUSH_DEADLINE, hub.flush_all())
        .await
        .is_err()
    {
        eprintln!("문서 상태 저장을 시간 안에 끝내지 못했습니다");
    }
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("서버 오류: {err}");
            ExitCode::FAILURE
        }
    }
}
