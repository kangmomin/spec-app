use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    BadRequest,
    Unauthenticated,
    Forbidden,
    InvalidCode,
    RateLimited,
    NotFound,
    Unavailable,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "BAD_REQUEST",
            Self::Unauthenticated => "UNAUTHENTICATED",
            Self::Forbidden => "FORBIDDEN",
            Self::InvalidCode => "INVALID_CODE",
            Self::RateLimited => "RATE_LIMITED",
            Self::NotFound => "NOT_FOUND",
            Self::Unavailable => "UNAVAILABLE",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            Self::BadRequest | Self::InvalidCode => StatusCode::BAD_REQUEST,
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn default_message(self) -> &'static str {
        match self {
            Self::BadRequest => "요청 형식이 올바르지 않습니다",
            Self::Unauthenticated => "로그인이 필요합니다",
            Self::Forbidden => "허용되지 않은 요청입니다",
            Self::InvalidCode => "로그인 코드가 맞지 않거나 만료되었습니다",
            Self::RateLimited => "잠시 뒤 다시 시도하십시오",
            Self::NotFound => "찾을 수 없습니다",
            Self::Unavailable => "서버를 잠시 쓸 수 없습니다",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

impl ApiError {
    pub fn new(code: ErrorCode) -> Self {
        Self {
            code,
            message: code.default_message().to_string(),
        }
    }

    pub fn body(&self) -> ErrorBody {
        ErrorBody {
            code: self.code.as_str(),
            message: self.message.clone(),
        }
    }
}

pub async fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound)
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        eprintln!("DB 오류: {err}");
        Self::new(ErrorCode::Unavailable)
    }
}

impl From<ErrorCode> for ApiError {
    fn from(code: ErrorCode) -> Self {
        Self::new(code)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.code.status(), axum::Json(self.body())).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn keys(v: &Value) -> Vec<String> {
        let mut k: Vec<String> = v.as_object().expect("객체").keys().cloned().collect();
        k.sort();
        k
    }

    fn assert_matches_contract(code: ErrorCode, example: &str) {
        let contract: Value = serde_json::from_str(example).expect("계약 예시 JSON");
        let actual = serde_json::to_value(ApiError::new(code).body()).expect("직렬화");
        assert_eq!(keys(&actual), keys(&contract));
        assert_eq!(actual["code"], contract["code"]);
        assert!(actual["message"].is_string());
    }

    #[test]
    fn error_body_matches_contract_examples() {
        assert_matches_contract(
            ErrorCode::InvalidCode,
            include_str!("../../contract/http/error_invalid_code.json"),
        );
        assert_matches_contract(
            ErrorCode::Unauthenticated,
            include_str!("../../contract/http/error_unauthenticated.json"),
        );
        assert_matches_contract(
            ErrorCode::RateLimited,
            include_str!("../../contract/http/error_rate_limited.json"),
        );
    }

    #[test]
    fn error_codes_use_contract_names() {
        let expected = [
            (ErrorCode::BadRequest, "BAD_REQUEST"),
            (ErrorCode::Unauthenticated, "UNAUTHENTICATED"),
            (ErrorCode::Forbidden, "FORBIDDEN"),
            (ErrorCode::InvalidCode, "INVALID_CODE"),
            (ErrorCode::RateLimited, "RATE_LIMITED"),
            (ErrorCode::NotFound, "NOT_FOUND"),
            (ErrorCode::Unavailable, "UNAVAILABLE"),
        ];
        for (code, name) in expected {
            assert_eq!(code.as_str(), name);
        }
    }

    #[test]
    fn error_codes_map_to_endpoint_table_statuses() {
        assert_eq!(ErrorCode::InvalidCode.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            ErrorCode::Unauthenticated.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(ErrorCode::Forbidden.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            ErrorCode::RateLimited.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(ErrorCode::NotFound.status(), StatusCode::NOT_FOUND);
    }
}
