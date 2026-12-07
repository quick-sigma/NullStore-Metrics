//! Contrato HTTP de la fase inicial: `GET /health` y 404 con el sobre común.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use tower::ServiceExt;

#[tokio::test]
async fn health_ok() {
    let response = nullstore_metrics::app()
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
}

#[tokio::test]
async fn unknown_route_is_404_with_common_envelope() {
    let response = nullstore_metrics::app()
        .oneshot(
            Request::builder()
                .uri("/ruta-que-no-existe")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "not_found");
    assert!(json["errors"].is_array());
}

#[tokio::test]
async fn known_route_with_wrong_method_is_405() {
    // /v1/collect existe (POST): un GET debe responder 405, no 404.
    let response = nullstore_metrics::app()
        .oneshot(
            Request::builder()
                .uri("/v1/collect")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "method_not_allowed");
    assert!(json["errors"].is_array());
}
