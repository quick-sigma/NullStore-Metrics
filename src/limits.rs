//! Límite de peticiones simultáneas por réplica.
//!
//! Protege la memoria del proceso y la base: por encima de `MAX_IN_FLIGHT`
//! se responde `503 overloaded` sin encolar, y HAProxy reintenta en otra
//! réplica. `/health` no pasa por el límite para que el healthcheck siempre
//! pueda responder.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use tokio::sync::Semaphore;

use crate::error::AppError;

/// Semáforo compartido por todas las peticiones de la réplica.
#[derive(Clone)]
pub struct InFlight {
    slots: Arc<Semaphore>,
}

impl InFlight {
    pub fn new(limit: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(limit.max(1))),
        }
    }
}

/// Middleware: admite hasta N peticiones simultáneas; el resto recibe 503.
pub async fn guard(State(inflight): State<InFlight>, request: Request, next: Next) -> Response {
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }

    let permit = match Arc::clone(&inflight.slots).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => return AppError::overloaded().into_response(),
    };

    let response = next.run(request).await;
    drop(permit);
    response
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
        routing::get,
    };
    use tower::ServiceExt;

    use super::{InFlight, guard};

    async fn slow() -> &'static str {
        tokio::time::sleep(Duration::from_millis(150)).await;
        "ok"
    }

    fn app(limit: usize) -> Router {
        Router::new()
            .route("/slow", get(slow))
            .route("/health", get(slow))
            .layer(axum::middleware::from_fn_with_state(
                InFlight::new(limit),
                guard,
            ))
    }

    #[tokio::test]
    async fn rechaza_por_encima_del_limite_y_deja_pasar_health() {
        let app = app(1);

        let first = tokio::spawn({
            let app = app.clone();
            async move {
                app.oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;

        let overloaded = app
            .clone()
            .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status();
        assert_eq!(overloaded, StatusCode::SERVICE_UNAVAILABLE);

        let health = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status();
        assert_eq!(health, StatusCode::OK);

        assert_eq!(first.await.unwrap(), StatusCode::OK);
    }
}
