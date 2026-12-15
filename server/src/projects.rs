//! `/api/projects*` 끝점(목록, 사전 검사, 올리기, 권한, pack, files)과 시작 때 데이터 폴더 정리.
//!
//! Phase 6.1(Red) 스텁: 라우트와 시그니처만 있다. 핸들러는 501을 돌려준다. 구현은 Phase 6.2.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::Path as UrlPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use sqlx::PgPool;

use crate::AppState;
use crate::session::CurrentUser;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects", get(list).post(create))
        .route("/projects/check", post(check))
        .route("/projects/{id}/access", get(access))
        .route("/projects/{id}/pack", get(pack))
        .route("/projects/{id}/files", get(files))
}

fn not_implemented() -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
}

/// GET /api/projects → 200 `[{id,name,role,access}]`. 처리 시작에서 초대를 적용한다.
async fn list(_user: CurrentUser) -> Response {
    not_implemented()
}

/// POST /api/projects/check `{sizeBytes}` + `Idempotency-Key` → 204 / 200(같은 키) / 409 `QUOTA` / 400.
async fn check(_user: CurrentUser, _body: Body) -> Response {
    not_implemented()
}

/// POST /api/projects (본문 = pack) → 201 / 400 / 409 / 413 / 503.
async fn create(_user: CurrentUser, _body: Body) -> Response {
    not_implemented()
}

/// GET /api/projects/{id}/access → 200 `{role, grants}` (내 것만) / 404.
async fn access(_user: CurrentUser, UrlPath(_id): UrlPath<String>) -> Response {
    not_implemented()
}

/// GET /api/projects/{id}/pack → 200 octet-stream + `X-Spec-Head` / 403 / 404 / 503.
async fn pack(_user: CurrentUser, UrlPath(_id): UrlPath<String>) -> Response {
    not_implemented()
}

/// GET /api/projects/{id}/files → 200 `{head, config, files}` / 404 / 503.
async fn files(_user: CurrentUser, UrlPath(_id): UrlPath<String>) -> Response {
    not_implemented()
}

/// 서버 시작 때: `{data_dir}/tmp`를 비우고, DB 행이 없는 `projects/*.git`을 `orphans/{id}-{시각}`으로 옮긴다.
/// 고아 수가 DB 행 수보다 많으면(행 0개 포함) 옮기지 않고 로그만 남긴다.
pub async fn sweep_data_dir(_pool: &PgPool, _data_dir: &Path) -> std::io::Result<()> {
    todo!("Phase 6.2: 시작 때 데이터 폴더 정리")
}
