//! Router de la API.
//!
//! Fase inicial: solo `GET /health`. La ingesta (`POST /v1/collect`, F1) y
//! la API de consulta (F3) se montan aquí cuando lleguen sus issues.

pub mod health;

use axum::{Router, routing::get};

use crate::{error::AppError, limits::InFlight, state::AppState};

/// Construye el router con todas las rutas de la API.
pub fn router(state: AppState) -> Router {
    let inflight = InFlight::new(state.max_in_flight);
    Router::new()
        .route("/health", get(health::health))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            inflight,
            crate::limits::guard,
        ))
        .with_state(state)
}

async fn method_not_allowed() -> AppError {
    AppError::method_not_allowed()
}

async fn not_found() -> AppError {
    AppError::not_found()
}
