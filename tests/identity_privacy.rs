//! Identidad y privacidad (F4): /v1/identify server-side, vinculación
//! anónimo -> usuario y borrado por identidad. Fase roja.

mod common;

use axum::http::StatusCode;
use serde_json::{Value, json};

use common::{ev_offset, reset, run_rollup, with};

async fn seeded_anon_session() {
    reset().await;
    let landing = with(
        ev_offset("id-land", "page_view", "s-anon", "a-anon", -1800),
        "page_type",
        json!("landing"),
    );
    assert_eq!(
        common::collect(json!([landing])).await.0,
        StatusCode::ACCEPTED
    );
}

#[tokio::test]
async fn identify_links_anonymous_to_user() {
    seeded_anon_session().await;
    let (status, body) =
        common::identify(json!({"anonymous_id": "a-anon", "user_id": 7}), true).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let (status, body) = common::admin_get(&format!(
        "/v1/overview?from={}&to={}",
        from.as_str().unwrap(),
        common::now()
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["visitors"], 1);
    assert_eq!(body["identified_visitors"], 1, "body={body}");
}

#[tokio::test]
async fn identify_without_service_token_is_forbidden() {
    seeded_anon_session().await;
    // El navegador (solo site key) jamás vincula identidades.
    let (status, _body) =
        common::identify(json!({"anonymous_id": "a-anon", "user_id": 7}), false).await;
    assert!(
        status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
        "sin token de servicio debe ser 401/403, fue {status}"
    );
}

#[tokio::test]
async fn identify_unknown_anonymous_still_links() {
    reset().await;
    // Login antes del primer evento: la identidad se crea igual y los
    // eventos posteriores del anónimo ya nacen atribuidos.
    let (status, body) =
        common::identify(json!({"anonymous_id": "a-new", "user_id": 9}), true).await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let landing = with(
        ev_offset("id-new", "page_view", "s-new", "a-new", -60),
        "page_type",
        json!("landing"),
    );
    assert_eq!(
        common::collect(json!([landing])).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let (_status, body) = common::admin_get(&format!(
        "/v1/overview?from={}&to={}",
        from.as_str().unwrap(),
        common::now()
    ))
    .await;
    assert_eq!(body["identified_visitors"], 1, "body={body}");
}

#[tokio::test]
async fn relinking_anonymous_to_another_user_conflicts() {
    seeded_anon_session().await;
    assert_eq!(
        common::identify(json!({"anonymous_id": "a-anon", "user_id": 7}), true)
            .await
            .0,
        StatusCode::OK
    );
    let (status, _body) =
        common::identify(json!({"anonymous_id": "a-anon", "user_id": 8}), true).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn delete_identity_removes_raw_and_recomputed_aggregates() {
    seeded_anon_session().await;
    assert_eq!(
        common::identify(json!({"anonymous_id": "a-anon", "user_id": 7}), true)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let (status, body) = common::admin_post(
        "/v1/admin/delete-identity",
        json!({"anonymous_id": "a-anon"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(common::count_events(None).await, 0);
    // Al reprocesar el día, la actividad borrada sale de los agregados.
    assert_eq!(run_rollup().await.0, StatusCode::ACCEPTED);
    let from = common::resolve_templates(&json!("{{now-2h}}"));
    let (_status, body) = common::admin_get(&format!(
        "/v1/overview?from={}&to={}",
        from.as_str().unwrap(),
        common::now()
    ))
    .await;
    assert_eq!(body["sessions"], 0, "body={body}");
    assert_eq!(body["visitors"], 0, "body={body}");
}

#[tokio::test]
async fn delete_identity_is_idempotent() {
    seeded_anon_session().await;
    for _ in 0..2 {
        let (status, _body) = common::admin_post(
            "/v1/admin/delete-identity",
            json!({"anonymous_id": "a-anon"}),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    // Y borrar a alguien que nunca existió también es 202.
    let (status, _body) =
        common::admin_post("/v1/admin/delete-identity", json!({"user_id": 424242})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn consent_denied_stays_gone_after_identify() {
    reset().await;
    let denied = with(
        ev_offset("id-denied", "page_view", "s-x", "a-x", -60),
        "consent",
        json!("denied"),
    );
    assert_eq!(
        common::collect(json!([denied])).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        common::identify(json!({"anonymous_id": "a-x", "user_id": 3}), true)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(common::count_events(None).await, 0);
}
