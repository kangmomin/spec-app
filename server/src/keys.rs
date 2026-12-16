use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::AppState;
use crate::error::{ApiError, ErrorCode, JsonBody};
use crate::links::{expiry_days, require_owner};
use crate::session::{CurrentUser, hash_token, new_token};

const SECRET_PREFIX: &str = "spk_";
const MAX_NAME_CHARS: usize = 40;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{id}/keys", get(list).post(create))
        .route("/projects/{id}/keys/{key_id}", delete(revoke))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Read,
    Full,
}

impl Scope {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Full => "full",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Key {
    id: String,
    name: String,
    scope: String,
    created_at: String,
    expires_at: Option<String>,
    expired: bool,
    last_used_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    key: Key,
    secret: String,
    mcp_url: String,
}

type KeyRow = (
    i64,
    String,
    String,
    String,
    Option<String>,
    bool,
    Option<String>,
);

macro_rules! key_columns {
    () => {
        "id, name, scope, \
         to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
         to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
         COALESCE(expires_at <= now(), false), \
         to_char(last_used_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')"
    };
}

fn key_of((id, name, scope, created_at, expires_at, expired, last_used_at): KeyRow) -> Key {
    Key {
        id: id.to_string(),
        name,
        scope,
        created_at,
        expires_at,
        expired,
        last_used_at,
    }
}

async fn keys_of(pool: &PgPool, project_id: &str) -> Result<Vec<Key>, ApiError> {
    let rows: Vec<KeyRow> = sqlx::query_as(concat!(
        "SELECT ",
        key_columns!(),
        " FROM access_keys WHERE project_id = $1 ORDER BY id"
    ))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(key_of).collect())
}

async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Vec<Key>>, ApiError> {
    require_owner(&state.pool, &id, user.user_id).await?;
    Ok(Json(keys_of(&state.pool, &id).await?))
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    scope: String,
    expires: String,
}

fn check_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let ok = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control);
    ok.then(|| name.to_string())
}

async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath(id): UrlPath<String>,
    body: Result<JsonBody<CreateBody>, ApiError>,
) -> Result<Response, ApiError> {
    require_owner(&state.pool, &id, user.user_id).await?;
    let JsonBody(body) = body?;
    let bad = || ApiError::new(ErrorCode::BadRequest);
    let name = check_name(&body.name).ok_or_else(bad)?;
    let scope = Scope::parse(&body.scope).ok_or_else(bad)?;
    let days = expiry_days(&body.expires).ok_or_else(bad)?;

    let secret = format!("{SECRET_PREFIX}{}", new_token());
    let uid = uuid::Uuid::new_v4();
    let mut tx = state.pool.begin().await?;
    // Why: 같은 프로젝트의 동시 만들기가 count와 INSERT 사이에 끼어들어 상한을 넘지 않게 한다.
    let locked: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM projects WHERE id = $1 FOR UPDATE")
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Err(ApiError::new(ErrorCode::NotFound));
    }
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM access_keys WHERE project_id = $1")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
    let max = state.config.key_max_per_project;
    if count >= i64::from(max) {
        return Err(ApiError::with_message(
            ErrorCode::Quota,
            format!("access key는 프로젝트마다 {max}개까지 만들 수 있습니다"),
        ));
    }
    let (key_user,): (i64,) = sqlx::query_as(
        "INSERT INTO users (google_sub, email, name, kind) VALUES ($1, $2, $3, 'key') RETURNING id",
    )
    .bind(format!("key:{uid}"))
    .bind(format!("key-{uid}@keys.invalid"))
    .bind(format!("{name} (AI)"))
    .fetch_one(&mut *tx)
    .await?;
    let row: KeyRow = sqlx::query_as(concat!(
        "INSERT INTO access_keys (project_id, name, token_hash, scope, user_id, created_by, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(days => $7::int)) RETURNING ",
        key_columns!()
    ))
    .bind(&id)
    .bind(&name)
    .bind(hash_token(&secret).as_slice())
    .bind(scope.as_str())
    .bind(key_user)
    .bind(user.user_id)
    .bind(days)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let created = Created {
        key: key_of(row),
        secret,
        mcp_url: format!("{}/mcp/{id}", state.config.public_url),
    };
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn revoke(
    State(state): State<AppState>,
    user: CurrentUser,
    UrlPath((id, key_id)): UrlPath<(String, String)>,
) -> Result<Json<Vec<Key>>, ApiError> {
    require_owner(&state.pool, &id, user.user_id).await?;
    let not_found = || ApiError::new(ErrorCode::NotFound);
    let key_id: i64 = key_id.parse().map_err(|_| not_found())?;
    let done = sqlx::query("DELETE FROM access_keys WHERE id = $1 AND project_id = $2")
        .bind(key_id)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if done.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(Json(keys_of(&state.pool, &id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_trimmed_and_limited() {
        assert_eq!(check_name("  봇  ").as_deref(), Some("봇"));
        assert_eq!(check_name(&"가".repeat(40)).map(|n| n.len()), Some(120));
        for bad in ["", "  ", "a\nb", "a\tb", &"가".repeat(41)] {
            assert_eq!(check_name(bad), None, "{bad:?}");
        }
    }
}
