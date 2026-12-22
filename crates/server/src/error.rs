use axum::{
    Json,
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
};
use ripcord_protocol::{ErrorBody, ErrorCode};

/// An error a client sees, over HTTP or as a WebSocket response.
#[derive(Debug)]
pub struct ApiError(pub ErrorBody);

pub type ApiResult<T> = Result<T, ApiError>;

// Never format the error or its chain: they can contain paths, values and SQL.
pub fn report(operation: &'static str, error: impl Into<anyhow::Error>) -> &'static str {
    let error = error.into();
    let setting = error.downcast_ref::<crate::config::Setting>().map(|s| s.0);
    let database = error.downcast_ref::<sqlx::Error>();
    let sqlite_code = database
        .and_then(sqlx::Error::as_database_error)
        .and_then(|e| e.code()?.parse::<i32>().ok());
    let code = match (error.downcast_ref::<std::io::Error>(), database) {
        (Some(e), _) | (_, Some(sqlx::Error::Io(e))) => format!("{:?}", e.kind()),
        (_, Some(sqlx::Error::PoolTimedOut)) => "pool_timeout".into(),
        (_, Some(sqlx::Error::RowNotFound)) => "row_not_found".into(),
        (_, Some(_)) => "database_error".into(),
        _ if setting.is_some() => "invalid_config".into(),
        _ => "internal".into(),
    };
    tracing::error!(operation, setting, code, sqlite_code, "operation failed");
    operation
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ApiError(ErrorBody::new(code, message))
    }

    pub fn field(code: ErrorCode, field: &str, message: impl Into<String>) -> Self {
        ApiError(ErrorBody::new(code, message).with_field(field))
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn rate_limited(message: impl Into<String>, retry_after_ms: u64) -> Self {
        let mut body = ErrorBody::new(ErrorCode::RateLimited, message);
        body.retry_after_ms = Some(retry_after_ms);
        ApiError(body)
    }

    pub fn internal(operation: &'static str) -> Self {
        tracing::error!(operation, "internal error");
        Self::new(ErrorCode::Internal, "Internal server error")
    }

    pub fn io(operation: &'static str, error: std::io::Error) -> Self {
        report(operation, error);
        Self::new(ErrorCode::Internal, "Internal server error")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::from(anyhow::Error::from(error))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        report("processing request", error);
        Self::new(ErrorCode::Internal, "Internal server error")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0.code {
            ErrorCode::BadRequest => StatusCode::BAD_REQUEST,
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::NotFound | ErrorCode::UnknownMethod => StatusCode::NOT_FOUND,
            ErrorCode::Conflict => StatusCode::CONFLICT,
            ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::Internal | ErrorCode::Unknown => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let retry_after = self.0.retry_after_ms.map(|ms| ms.div_ceil(1000).max(1));
        let mut response = (status, Json(self.0)).into_response();
        if let Some(secs) = retry_after {
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(secs));
        }
        response
    }
}
