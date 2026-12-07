//! Retención de 30 días (F2): se purga el crudo, jamás los agregados.
//! Fase roja: /v1/admin/retention aún no existe.

mod common;

use axum::http::StatusCode;
use serde_json::{Value, json};

use common::{ev, reset, run_retention, run_rollup, with};
use nullstore_metrics::clock;

fn days_ago(days: i64) -> String {
    clock::format_epoch(clock::now_epoch() - days * 86_400)
}

#[tokio::test]
async fn old_raw_event_purged_but_aggregate_remains() {
    reset().await;
    let occurred = days_ago(40);
    let event = with(
        ev("ret-old", "page_view", "s-old", "a-old", &occurred),
        "page_type",
        json!("landing"),
    );
    common::insert_event_direct(&event, &occurred).await;
    // Un agregado permanente de ese día (simula lo ya rolado).
    let db = common::test_db();
    db.execute(
        "INSERT INTO metric_daily_overview (day, sessions, visitors, page_views, landing_views) VALUES ('2026-01-01', 5, 4, 9, 5)",
        vec![],
    )
    .await
    .expect("agregado sembrado");

    let (status, body) = run_retention().await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(
        common::count_events(None).await,
        0,
        "el crudo viejo debió purgarse"
    );
    let remaining = db
        .query(
            "SELECT count(*) FROM metric_daily_overview WHERE day = '2026-01-01'",
            vec![],
        )
        .await
        .expect("consulta")
        .one()
        .map(|row| row.i64(0).unwrap_or(0))
        .unwrap_or(0);
    assert_eq!(remaining, 1, "los agregados nunca caducan");
}

#[tokio::test]
async fn recent_raw_event_survives_retention() {
    reset().await;
    let occurred = clock::now_rfc3339();
    let event = ev("ret-recent", "page_view", "s-new", "a-new", &occurred);
    common::insert_event_direct(&event, &occurred).await;
    assert_eq!(run_retention().await.0, StatusCode::ACCEPTED);
    assert_eq!(common::count_events(None).await, 1);
}

#[tokio::test]
async fn unprocessed_old_event_is_not_lost() {
    reset().await;
    // Evento viejo que NUNCA pasó por el rollup (cursor en 0). La retención
    // no debe borrarlo en silencio: tras retención + rollup, su día debe
    // reflejar la actividad (procesar antes de purgar, o saltarlo).
    let occurred = days_ago(40);
    let event = with(
        ev("ret-unprocessed", "view_item", "s-u", "a-u", &occurred),
        "product_id",
        json!(1),
    );
    common::insert_event_direct(&event, &occurred).await;
    assert_eq!(run_retention().await.0, StatusCode::ACCEPTED);
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let (status, body) = common::admin_get(&format!(
        "/v1/overview?from={}&to={}",
        days_ago(41),
        common::now()
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(
        body["product_views"], 1,
        "el evento viejo sin procesar se perdió: {body}"
    );
}

#[tokio::test]
async fn retention_is_idempotent() {
    reset().await;
    let occurred = days_ago(40);
    let event = ev("ret-idem", "page_view", "s-i", "a-i", &occurred);
    common::insert_event_direct(&event, &occurred).await;
    assert_eq!(run_retention().await.0, StatusCode::ACCEPTED);
    assert_eq!(run_retention().await.0, StatusCode::ACCEPTED);
    assert_eq!(common::count_events(None).await, 0);
}
