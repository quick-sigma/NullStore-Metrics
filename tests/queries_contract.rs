//! Contrato de la API de consulta admin (F3) y del rollup que la alimenta.
//! Fase roja: las rutas /v1/* aún no existen (404), todo debe fallar.

mod common;

use axum::http::StatusCode;
use serde_json::{Value, json};

use common::{ev_offset, reset, run_rollup, with};

/// Siembra un recorrido completo y dispara el rollup. Devuelve "now" y "from".
async fn seed_and_rollup() -> (String, String) {
    reset().await;
    let from = common::resolve_templates(&json!("{{now-2h}}"))
        .as_str()
        .unwrap()
        .to_owned();
    let landing = with(
        ev_offset("q-land", "page_view", "s1", "a1", -3600),
        "page_type",
        json!("landing"),
    );
    let view = with(
        ev_offset("q-view", "view_item", "s1", "a1", -1800),
        "product_id",
        json!(1),
    );
    let purchase = with(
        ev_offset("q-pur", "purchase", "s1", "a1", -900),
        "props",
        json!({"order_id": "O-q", "revenue_clp": 19990}),
    );
    let (status, body) = common::collect(json!([landing, view, purchase])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "seed collect: {body}");
    let (status, body) = run_rollup().await;
    assert_eq!(status, StatusCode::ACCEPTED, "seed rollup: {body}");
    (common::now(), from)
}

fn range(from: &str, to: &str) -> String {
    format!("from={from}&to={to}")
}

#[tokio::test]
async fn overview_requires_admin_auth() {
    reset().await;
    let (status, _) = common::get_no_auth("/v1/overview").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = common::get_wrong_auth("/v1/overview").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn overview_returns_seeded_kpis() {
    let (to, from) = seed_and_rollup().await;
    let (status, body) = common::admin_get(&format!("/v1/overview?{}", range(&from, &to))).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    common::assert_subset(
        &json!({
            "sessions": 1,
            "visitors": 1,
            "landing_views": 1,
            "product_views": 1,
            "purchases": 1,
            "revenue_clp": 19990
        }),
        &body,
        "overview",
    );
}

#[tokio::test]
async fn top_products_ordering_and_tie_break() {
    reset().await;
    // p1: 2 vistas, p2 y p3: 1 vista cada uno (empate -> orden por id).
    let mut events = Vec::new();
    for (i, product) in [1, 1, 2, 3].into_iter().enumerate() {
        events.push(with(
            ev_offset(
                &format!("t-{i}"),
                "view_item",
                "s1",
                "a1",
                -600 + i as i64 * 60,
            ),
            "product_id",
            json!(product),
        ));
    }
    let (status, _) = common::collect(Value::Array(events)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let (status, body) = common::admin_get(&format!(
        "/v1/products/top?metric=views&{}&limit=10",
        range(from.as_str().unwrap(), &common::now())
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let items = body["items"].as_array().expect("items");
    let ids: Vec<i64> = items
        .iter()
        .map(|item| item["product_id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![1, 2, 3],
        "orden esperado con desempate por id: {items:?}"
    );
    assert_eq!(items[0]["name"], "Polera");
    assert_eq!(items[0]["views"], 2);
}

#[tokio::test]
async fn product_metrics_series_and_unknown_product() {
    let (to, from) = seed_and_rollup().await;
    let (status, body) =
        common::admin_get(&format!("/v1/products/1/metrics?{}", range(&from, &to))).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let days = body["days"].as_array().expect("serie diaria");
    assert!(!days.is_empty(), "la serie no debe venir vacía: {body}");
    assert_eq!(
        days.iter()
            .map(|d| d["product_views"].as_i64().unwrap_or(0))
            .sum::<i64>(),
        1
    );

    let (status, body) = common::admin_get("/v1/products/9999/metrics").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body={body}");
    assert_eq!(body["code"], "not_found");
}

#[tokio::test]
async fn funnel_steps_order_and_counts() {
    let (to, from) = seed_and_rollup().await;
    let (status, body) = common::admin_get(&format!("/v1/funnel?{}", range(&from, &to))).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let steps = body["steps"].as_array().expect("steps");
    let names: Vec<&str> = steps
        .iter()
        .map(|step| step["step"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        names,
        vec![
            "landing",
            "list_view",
            "product_view",
            "add_to_cart",
            "checkout",
            "purchase"
        ]
    );
    let sessions: Vec<i64> = steps
        .iter()
        .map(|step| step["sessions"].as_i64().unwrap_or(-1))
        .collect();
    assert_eq!(sessions, vec![1, 0, 1, 0, 0, 1], "steps={steps:?}");
}

#[tokio::test]
async fn sources_grouping_by_utm() {
    reset().await;
    let mut landing = with(
        ev_offset("src-1", "page_view", "s1", "a1", -3600),
        "page_type",
        json!("landing"),
    );
    landing = with(landing, "utm_source", json!("google"));
    landing = with(landing, "utm_medium", json!("cpc"));
    landing = with(landing, "utm_campaign", json!("summer"));
    let purchase = with(
        ev_offset("src-2", "purchase", "s1", "a1", -1800),
        "props",
        json!({"order_id": "O-src", "revenue_clp": 5000}),
    );
    assert_eq!(
        common::collect(json!([landing, purchase])).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let (status, body) = common::admin_get(&format!(
        "/v1/sources?{}",
        range(from.as_str().unwrap(), &common::now())
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let items = body["items"].as_array().expect("sources");
    assert!(
        items.iter().any(|item| item["source"] == "google"
            && item["campaign"] == "summer"
            && item["purchases"] == 1
            && item["revenue_clp"] == 5000),
        "fuente google/summer no encontrada: {items:?}"
    );
}

#[tokio::test]
async fn realtime_only_counts_last_30_minutes() {
    reset().await;
    let recent = ev_offset("rt-recent", "page_view", "s1", "a1", -120);
    let old = ev_offset("rt-old", "page_view", "s2", "a2", -2 * 3600);
    assert_eq!(
        common::collect(json!([recent, old])).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let (status, body) = common::admin_get("/v1/realtime").await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(
        body["visitors"], 1,
        "solo el visitante de hace 2 min: {body}"
    );
}

#[tokio::test]
async fn invalid_range_is_422() {
    reset().await;
    let (status, body) =
        common::admin_get("/v1/overview?from=2026-12-08T00:00:00Z&to=2026-12-07T00:00:00Z").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "body={body}");
    assert!(body["errors"].is_array());
}

#[tokio::test]
async fn top_with_unknown_metric_is_422() {
    reset().await;
    let (status, _body) = common::admin_get("/v1/products/top?metric=banana").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
