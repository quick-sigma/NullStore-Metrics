//! Error de la API con el sobre JSON común.
//!
//! Todo fallo sale como `{ "code": ..., "errors": [...] }`; `errors` siempre
//! es un array (vacío cuando el error no es de campo).

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

/// Error asociado a un campo del payload o de la petición.
#[derive(Debug, Clone, Serialize)]
pub struct FieldError {
    pub field: String,
    pub code: String,
    pub message: String,
}

impl FieldError {
    pub fn new(
        field: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            field: field.into(),
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Cuerpo del sobre de error.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorBody {
    pub code: String,
    pub errors: Vec<FieldError>,
}

/// Error de aplicación listo para responder.
#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub body: ErrorBody,
}

impl AppError {
    pub fn new(status: StatusCode, code: &str) -> Self {
        Self {
            status,
            body: ErrorBody {
                code: code.to_owned(),
                errors: Vec::new(),
            },
        }
    }

    pub fn with_fields(status: StatusCode, code: &str, errors: Vec<FieldError>) -> Self {
        Self {
            status,
            body: ErrorBody {
                code: code.to_owned(),
                errors,
            },
        }
    }

    pub fn validation(errors: Vec<FieldError>) -> Self {
        Self::with_fields(StatusCode::UNPROCESSABLE_ENTITY, "validation_error", errors)
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found")
    }

    pub fn bad_request() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request")
    }

    pub fn malformed_json() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "malformed_json")
    }

    pub fn conflict(field: &str, code: &str, message: &str) -> Self {
        Self::with_fields(
            StatusCode::CONFLICT,
            "conflict",
            vec![FieldError::new(field, code, message)],
        )
    }

    pub fn payload_too_large() -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    }

    pub fn unsupported_media_type() -> Self {
        Self::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
    }

    pub fn method_not_allowed() -> Self {
        Self::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized")
    }

    pub fn not_implemented() -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, "not_implemented")
    }

    pub fn overloaded() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "overloaded")
    }

    pub fn internal(message: &str) -> Self {
        tracing::error!("{message}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error")
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

/// Resultado de un servicio o handler de la API.
pub type AppResult<T> = Result<T, AppError>;
