use std::borrow::Cow;

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

#[derive(Debug)]
pub enum AppError {
    Status(StatusCode, Cow<'static, str>),
    Unauthorized {
        realm: Option<String>,
        msg: &'static str,
    },
    Internal(anyhow::Error),
}

pub type ApiResult<T = Response> = Result<T, AppError>;

impl AppError {
    pub fn status(code: StatusCode, msg: impl Into<Cow<'static, str>>) -> Self {
        Self::Status(code, msg.into())
    }
    pub fn bad_request(msg: impl Into<Cow<'static, str>>) -> Self {
        Self::status(StatusCode::BAD_REQUEST, msg)
    }
    pub fn not_found(msg: impl Into<Cow<'static, str>>) -> Self {
        Self::status(StatusCode::NOT_FOUND, msg)
    }
    pub fn conflict(msg: impl Into<Cow<'static, str>>) -> Self {
        Self::status(StatusCode::CONFLICT, msg)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            Self::Status(code, msg) => (code, msg).into_response(),
            Self::Unauthorized { realm, msg } => {
                let mut r = (StatusCode::UNAUTHORIZED, msg).into_response();
                if let Some(v) =
                    realm.and_then(|r| HeaderValue::try_from(format!("Basic realm={r}")).ok())
                {
                    r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
                }
                r
            }
            Self::Internal(e) => {
                tracing::error!(error = ?e, "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
            }
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        Self::Internal(e.into())
    }
}
