//! Concurrencia: duplicados en paralelo y empate de lease/identidad.
//! Fase roja: sin ingesta implementada, estos casos fallan por 404.

mod common;

use axum::http::StatusCode;
use serde_json::{Value, json};

use common::{ev_offset, reset, with};

#[tokio::test]
async fn parallel_same_event_id_stores_exactly_one() {
    reset().await;
    let event = ev_offset("e-par-dup", "page_view", "s1", "a1", -60);
    let mut handles = Vec::new();
    for _ in 0..20 {
        let clone = event.clone();
        handles.push(tokio::spawn(async move {
            common::collect(json!([clone])).await
        }));
    }
    let mut accepted_total = 0_i64;
    for handle in handles {
        let (status, body) = handle.await.expect("tarea");
        if status == StatusCode::ACCEPTED {
            accepted_total += body["accepted"].as_i64().unwrap_or(0);
        }
    }
    assert_eq!(common::count_events(None).await, 1);
    assert_eq!(accepted_total, 1, "solo una copia debió aceptarse");
}

#[tokio::test]
async fn parallel_distinct_events_all_stored() {
    reset().await;
    let mut handles = Vec::new();
    for i in 0..50 {
        let event = ev_offset(&format!("e-par-{i}"), "page_view", "s1", "a1", -60);
        handles.push(tokio::spawn(async move {
            common::collect(json!([event])).await
        }));
    }
    for handle in handles {
        let (status, _body) = handle.await.expect("tarea");
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    assert_eq!(common::count_events(None).await, 50);
}

#[tokio::test]
async fn parallel_identify_has_exactly_one_winner() {
    reset().await;
    let landing = with(
        ev_offset("e-id-race", "page_view", "s1", "a-race", -60),
        "page_type",
        json!("landing"),
    );
    assert_eq!(
        common::collect(json!([landing])).await.0,
        StatusCode::ACCEPTED
    );
    let a = tokio::spawn(async move {
        common::identify(json!({"anonymous_id": "a-race", "user_id": 7}), true).await
    });
    let b = tokio::spawn(async move {
        common::identify(json!({"anonymous_id": "a-race", "user_id": 8}), true).await
    });
    let mut statuses = vec![a.await.unwrap().0, b.await.unwrap().0];
    statuses.sort();
    assert_eq!(
        statuses,
        vec![StatusCode::OK, StatusCode::CONFLICT],
        "un solo ganador debe vincular la identidad"
    );
}
