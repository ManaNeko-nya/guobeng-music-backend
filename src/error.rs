//! 统一错误与响应封装：所有接口（含错误）都返回 `{code, message, data}`。

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub message: String,
    /// 机器可读的稳定错误码（见 docs/api/16-错误码字典.md），不随文案变化。
    pub error: &'static str,
    pub data: Option<Value>,
    /// 需要客户端等待的秒数，写入 `Retry-After` 响应头。
    pub retry_after: Option<u64>,
}

/// 未显式指定错误码时按 HTTP 状态码给出默认值。
pub fn default_error_code(status: StatusCode) -> &'static str {
    match status.as_u16() {
        400 => "bad_request",
        401 => "unauthorized",
        403 => "forbidden",
        404 => "not_found",
        405 => "method_not_allowed",
        406 => "not_acceptable",
        409 => "conflict",
        416 => "range_not_satisfiable",
        422 => "validation_error",
        429 => "rate_limited",
        500 => "internal_error",
        503 => "service_unavailable",
        504 => "request_timeout",
        507 => "insufficient_storage",
        _ => "error",
    }
}

impl AppError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            error: default_error_code(status),
            data: None,
            retry_after: None,
        }
    }

    pub fn with_retry_after(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    /// 覆盖默认错误码，用于同一 HTTP 状态码下需要细分场景的错误。
    pub fn with_error_code(mut self, code: &'static str) -> Self {
        self.error = code;
        self
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, message)
    }

    /// 数据库繁忙 / 连接池耗尽：可重试，不是服务端 bug。
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message)
    }

    /// 请求结构校验失败（对应 FastAPI 的 422），细节放进 data.errors。
    pub fn validation(field: &str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: "参数校验失败".to_string(),
            error: "validation_error",
            data: Some(json!({
                "errors": [{ "field": field, "message": message.into() }]
            })),
            retry_after: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)
    }
}

impl std::error::Error for AppError {}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: u16,
    error: &'a str,
    message: &'a str,
    data: &'a Option<Value>,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status;
        let body = ErrorBody {
            code: status.as_u16(),
            error: self.error,
            message: &self.message,
            data: &self.data,
        };
        let mut response = (status, Json(body)).into_response();
        if let Some(seconds) = self.retry_after {
            if let Ok(value) = axum::http::HeaderValue::from_str(&seconds.to_string()) {
                response
                    .headers_mut()
                    .insert(axum::http::header::RETRY_AFTER, value);
            }
        }
        response
    }
}

/// SQLite 的 busy / locked 错误码；并发写时会出现，属于可重试。
pub fn is_busy(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db
            .code()
            .as_deref()
            .map(|code| code == "5" || code == "6")
            .unwrap_or(false)
            || db.message().contains("database is locked"),
        _ => false,
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        match &err {
            sqlx::Error::PoolTimedOut => {
                tracing::error!("数据库连接池耗尽：{err}");
                Self::unavailable("数据库繁忙，请稍后重试")
                    .with_retry_after(5)
                    .with_error_code("db_pool_timeout")
            }
            sqlx::Error::Database(db) => {
                let code = db.code().unwrap_or_default().to_string();
                if is_busy(&err) {
                    tracing::warn!("数据库写锁冲突：{err}");
                    Self::unavailable("数据库繁忙，请稍后重试")
                        .with_retry_after(2)
                        .with_error_code("db_busy")
                } else if code == "2067"
                    || code == "1555"
                    || db.message().contains("UNIQUE constraint")
                {
                    tracing::warn!("唯一约束冲突：{err}");
                    Self::conflict("数据已存在或状态冲突")
                } else {
                    tracing::error!("数据库错误：{err}");
                    Self::internal("服务器内部错误")
                }
            }
            _ => {
                tracing::error!("数据库错误：{err}");
                Self::internal("服务器内部错误")
            }
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        tracing::error!("IO 错误：{err}");
        Self::internal("服务器内部错误")
    }
}

pub type ApiResult<T> = Result<T, AppError>;

/// 成功响应包装：`ApiOk(value)` 序列化为 `{code:0, message:"ok", data:value}`。
pub struct ApiOk<T>(pub T);

#[derive(Serialize)]
struct OkBody<'a, T: Serialize> {
    code: u16,
    message: &'static str,
    data: &'a T,
}

impl<T: Serialize> IntoResponse for ApiOk<T> {
    fn into_response(self) -> Response {
        (
            StatusCode::OK,
            Json(OkBody { code: 0, message: "ok", data: &self.0 }),
        )
            .into_response()
    }
}

pub fn ok<T>(value: T) -> ApiOk<T> {
    ApiOk(value)
}
