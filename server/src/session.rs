use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::AppState;
use crate::error::ApiError;

pub const SESSION_TTL_DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Web,
    App,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        todo!()
    }
}

pub fn new_token() -> String {
    todo!()
}

pub fn hash_token(token: &str) -> [u8; 32] {
    let _ = token;
    todo!()
}

#[derive(Clone, Debug)]
pub struct CurrentUser {
    pub user_id: i64,
    pub email: String,
    pub name: String,
    pub kind: SessionKind,
    pub token_hash: [u8; 32],
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let _ = (parts, state);
        todo!()
    }
}
