use axum::Json;
use serde::Serialize;
use utoipa::ToSchema;

/// Respuesta del endpoint de salud.
#[derive(Debug, Serialize, ToSchema)]
pub struct HealthResponse {
    /// Estado del servicio.
    pub status: &'static str,
    /// Nombre del servicio.
    pub service: &'static str,
    /// Versión del paquete.
    pub version: &'static str,
}

/// Comprueba que el servicio esté en funcionamiento.
#[utoipa::path(
    get,
    path = "/health",
    tag = "health",
    summary = "Comprobar el estado del servicio",
    responses(
        (status = 200, description = "El servicio está en funcionamiento", body = HealthResponse)
    )
)]
pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_returns_ok() {
        let response = crate::app()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let body = response.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(json["status"], "ok");
        assert_eq!(json["service"], "nullstore-metrics");
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    }
}
