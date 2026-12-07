//! Router de la API: salud, ingesta, identidad, admin y consultas.
//!
//! CORS de primera parte: las respuestas llevan Access-Control-Allow-Origin
//! solo si el origen está en allowed_origins de algún sitio activo. El
//! preflight (OPTIONS) siempre responde 200; sin origen permitido el
//! navegador bloquea la lectura, que es el comportamiento buscado.

pub mod admin;
pub mod collect;
pub mod health;
pub mod identify;
pub mod queries;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    middleware::Next,
    response::Response,
    routing::{get, post},
};
use serde_json::Value;

use crate::{error::AppError, limits::InFlight, state::AppState};

/// Construye el router con todas las rutas de la API.
pub fn router(state: AppState) -> Router {
    let inflight = InFlight::new(state.max_in_flight);
    Router::new()
        .route("/health", get(health::health))
        .route("/v1/collect", post(collect::collect).options(preflight))
        .route(
            "/v1/collect/beacon",
            post(collect::beacon).options(preflight),
        )
        .route("/v1/identify", post(identify::identify))
        .route("/v1/admin/rollup", post(admin::rollup))
        .route("/v1/admin/retention", post(admin::retention))
        .route("/v1/admin/delete-identity", post(admin::delete_identity))
        .route("/v1/admin/sync-products", post(admin::sync_products))
        .route("/v1/overview", get(queries::overview))
        .route("/v1/products/top", get(queries::top_products))
        .route("/v1/products/{id}/metrics", get(queries::product_metrics))
        .route("/v1/funnel", get(queries::funnel))
        .route("/v1/sources", get(queries::sources))
        .route("/v1/realtime", get(queries::realtime))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            cors_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            inflight,
            crate::limits::guard,
        ))
        .with_state(state)
}

async fn preflight() -> StatusCode {
    StatusCode::OK
}

/// Sin origen permitido la respuesta sale sin cabecera CORS (el navegador
/// bloquea); con origen permitido se refleja el origen exacto.
async fn cors_middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let origin = request
        .headers()
        .get("origin")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut response = next.run(request).await;
    if let Some(origin) = origin
        && response
            .headers()
            .get("access-control-allow-origin")
            .is_none()
        && allowed_origins(&state).await.contains(&origin)
    {
        let headers = response.headers_mut();
        headers.insert(
            "access-control-allow-origin",
            HeaderValue::from_str(&origin).unwrap_or_else(|_| HeaderValue::from_static("*")),
        );
        headers.insert(
            "access-control-allow-methods",
            HeaderValue::from_static("POST, GET, OPTIONS"),
        );
        headers.insert(
            "access-control-allow-headers",
            HeaderValue::from_static("content-type, x-site-key, authorization"),
        );
        headers.insert("access-control-max-age", HeaderValue::from_static("600"));
    }
    response
}

async fn allowed_origins(state: &AppState) -> Vec<String> {
    let Ok(result) = state
        .db
        .query(
            "SELECT allowed_origins FROM metric_site WHERE active = 1",
            vec![],
        )
        .await
    else {
        return Vec::new();
    };
    let mut origins = Vec::new();
    for row in result.rows() {
        if let Ok(text) = row.string(0)
            && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text)
        {
            for item in items {
                if let Some(origin) = item.as_str() {
                    origins.push(origin.to_owned());
                }
            }
        }
    }
    origins
}

async fn method_not_allowed() -> AppError {
    AppError::method_not_allowed()
}

async fn not_found() -> AppError {
    AppError::not_found()
}
