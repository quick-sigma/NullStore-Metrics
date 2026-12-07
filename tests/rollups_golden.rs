//! Golden sets de agregados (F2): lotes de eventos -> overview, funnel,
//! fuentes y totales por producto. Cada fixture vive en tests/golden/*.json
//! con marcas de tiempo relativas ({{now-2h}}, {{santiago-midnight}}...) que
//! el arnés resuelve al correr, así los fixtures no caducan con el tiempo.
//! Fase roja: sin ingesta ni rollup implementados, todo debe fallar.

mod common;

use axum::http::StatusCode;
use serde_json::{Value, json};

use common::{ev_offset, reset, run_rollup, with};

async fn overview(from: &str, to: &str) -> Value {
    let (status, body) = common::admin_get(&format!("/v1/overview?from={from}&to={to}")).await;
    assert_eq!(status, StatusCode::OK, "overview: {body}");
    body
}

async fn run_golden(file: &str) {
    reset().await;
    let path = format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("leer golden {file}: {error}"));
    let fixture: Value = serde_json::from_str(&raw).expect("golden JSON válido");
    let fixture = common::resolve_templates(&fixture);

    let events = fixture["events"].clone();
    let (status, body) = common::collect(events).await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "golden {file} collect: {body}"
    );

    if let Some(identities) = fixture.get("identify").and_then(Value::as_array) {
        for identity in identities {
            let (status, body) = common::identify(identity.clone(), true).await;
            assert_eq!(status, StatusCode::OK, "golden {file} identify: {body}");
        }
    }

    let (status, body) = run_rollup().await;
    assert_eq!(status, StatusCode::ACCEPTED, "golden {file} rollup: {body}");

    let from = fixture["from"].as_str().expect("from");
    let to = fixture["to"].as_str().expect("to");

    if let Some(expected) = fixture.get("expected_overview") {
        let got = overview(from, to).await;
        common::assert_subset(expected, &got, &format!("golden {file} overview"));
    }

    if let Some(expected_funnel) = fixture.get("expected_funnel") {
        let (status, body) = common::admin_get(&format!("/v1/funnel?from={from}&to={to}")).await;
        assert_eq!(status, StatusCode::OK, "golden {file} funnel: {body}");
        let steps = body["steps"].as_array().expect("steps");
        for (step, want) in expected_funnel.as_object().expect("funnel esperado") {
            let got = steps
                .iter()
                .find(|item| item["step"] == *step)
                .unwrap_or_else(|| panic!("paso {step} ausente en {steps:?}"));
            assert_eq!(
                got["sessions"], *want,
                "golden {file} funnel paso {step}: {got}"
            );
        }
    }

    if let Some(expected_sources) = fixture.get("expected_sources") {
        let (status, body) = common::admin_get(&format!("/v1/sources?from={from}&to={to}")).await;
        assert_eq!(status, StatusCode::OK, "golden {file} sources: {body}");
        let items = body["items"].as_array().expect("items");
        for want in expected_sources.as_array().expect("sources esperadas") {
            let found = items.iter().any(|item| {
                want.as_object()
                    .unwrap()
                    .iter()
                    .all(|(key, value)| item.get(key) == Some(value))
            });
            assert!(found, "golden {file}: fuente {want} no está en {items:?}");
        }
    }

    if let Some(expected_products) = fixture.get("expected_products") {
        let (status, body) = common::admin_get(&format!(
            "/v1/products/top?metric=views&from={from}&to={to}&limit=100"
        ))
        .await;
        assert_eq!(status, StatusCode::OK, "golden {file} top: {body}");
        let items = body["items"].as_array().expect("items");
        for (product_id, want) in expected_products.as_object().expect("productos") {
            let got = items
                .iter()
                .find(|item| item["product_id"].as_i64() == product_id.parse::<i64>().ok())
                .unwrap_or_else(|| panic!("producto {product_id} ausente en {items:?}"));
            common::assert_subset(want, got, &format!("golden {file} producto {product_id}"));
        }
    }

    if let Some(day_checks) = fixture.get("day_checks").and_then(Value::as_array) {
        for check in day_checks {
            let check_from = check["from"].as_str().expect("day_check.from");
            let check_to = check["to"].as_str().expect("day_check.to");
            let got = overview(check_from, check_to).await;
            common::assert_subset(
                &check["expected"],
                &got,
                &format!("golden {file} day_check {check_from}..{check_to}"),
            );
        }
    }
}

#[tokio::test]
async fn golden_01_happy_path() {
    run_golden("01-happy-path.json").await;
}

#[tokio::test]
async fn golden_02_sessions_and_identified_user() {
    run_golden("02-sessions-user.json").await;
}

#[tokio::test]
async fn golden_03_duplicates_late_and_consent() {
    run_golden("03-edge-dedup.json").await;
}

#[tokio::test]
async fn golden_04_attribution_sources() {
    run_golden("04-attribution.json").await;
}

#[tokio::test]
async fn golden_05_santiago_day_boundary() {
    run_golden("05-day-boundary.json").await;
}

#[tokio::test]
async fn funnel_counts_distinct_sessions_not_events() {
    reset().await;
    // Una sesión, tres fichas: el paso product_view cuenta 1 sesión y
    // 3 eventos; el overview cuenta 3 product_views pero 1 sesión.
    let mut events = Vec::new();
    events.push(with(
        ev_offset("r-land", "page_view", "s1", "a1", -3600),
        "page_type",
        json!("landing"),
    ));
    for i in 0..3 {
        events.push(with(
            ev_offset(
                &format!("r-view-{i}"),
                "view_item",
                "s1",
                "a1",
                -1800 + i * 60,
            ),
            "product_id",
            json!(1),
        ));
    }
    assert_eq!(
        common::collect(Value::Array(events)).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let got = overview(from.as_str().unwrap(), &common::now()).await;
    assert_eq!(got["sessions"], 1, "overview={got}");
    assert_eq!(got["product_views"], 3, "overview={got}");
    let (status, body) = common::admin_get(&format!(
        "/v1/funnel?from={}&to={}",
        from.as_str().unwrap(),
        common::now()
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    let step = body["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|item| item["step"] == "product_view")
        .expect("paso product_view");
    assert_eq!(step["sessions"], 1, "paso={step}");
    assert_eq!(step["events"], 3, "paso={step}");
}

#[tokio::test]
async fn rollup_repeated_runs_are_idempotent() {
    reset().await;
    let purchase = with(
        with(
            ev_offset("r-pur", "purchase", "s1", "a1", -600),
            "product_id",
            json!(2),
        ),
        "props",
        json!({"order_id": "O-idem", "revenue_clp": 7500}),
    );
    assert_eq!(
        common::collect(json!([purchase])).await.0,
        StatusCode::ACCEPTED
    );
    for _ in 0..3 {
        assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    }
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let got = overview(from.as_str().unwrap(), &common::now()).await;
    assert_eq!(got["purchases"], 1, "overview={got}");
    assert_eq!(got["revenue_clp"], 7500, "overview={got}");
}

#[tokio::test]
async fn list_impressions_and_clicks_attributed_per_product() {
    reset().await;
    let list = with(
        ev_offset("r-list", "view_item_list", "s1", "a1", -1800),
        "list_id",
        json!("home"),
    );
    let list = with(list, "props", json!({"product_ids": [1, 2, 3]}));
    let mut click = with(
        ev_offset("r-click", "select_item", "s1", "a1", -1700),
        "product_id",
        json!(2),
    );
    click = with(click, "list_id", json!("home"));
    click = with(click, "position", json!(1));
    assert_eq!(
        common::collect(json!([list, click])).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let (status, body) = common::admin_get(&format!(
        "/v1/products/top?metric=views&from={}&to={}&limit=100",
        from.as_str().unwrap(),
        common::now()
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let items = body["items"].as_array().expect("items");
    let product2 = items
        .iter()
        .find(|item| item["product_id"] == 2)
        .expect("producto 2 en el top");
    assert_eq!(product2["list_impressions"], 1, "item={product2}");
    assert_eq!(product2["clicks"], 1, "item={product2}");
    let product1 = items
        .iter()
        .find(|item| item["product_id"] == 1)
        .expect("producto 1 en el top");
    assert_eq!(product1["list_impressions"], 1);
    assert_eq!(product1["clicks"], 0);
}
