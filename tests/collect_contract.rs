//! Contrato de ingesta (F1): POST /v1/collect y /v1/collect/beacon.
//! Fase roja: hoy todas las rutas /v1/* devuelven 404, así que cada caso
//! falla por aserción hasta que se implemente la ingesta.

mod common;

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use serde_json::{Value, json};

use common::{SITE_KEY, ev, ev_offset, reset, with};

fn landing(id: &str) -> Value {
    with(
        ev_offset(id, "page_view", "s1", "a1", -600),
        "page_type",
        json!("landing"),
    )
}

#[tokio::test]
async fn valid_batch_accepted_and_stored() {
    reset().await;
    let view = with(
        ev_offset("e-view", "view_item", "s1", "a1", -300),
        "product_id",
        json!(1),
    );
    let (status, body) = common::collect(json!([landing("e-land"), view])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 2);
    assert_eq!(body["duplicates"], 0);
    assert_eq!(body["rejected"], 0);
    assert_eq!(common::count_events(None).await, 2);
    let row = common::event_row("e-view").await.expect("fila guardada");
    assert_eq!(row.0, "view_item");
    assert_eq!(row.1, Some(1));
}

#[tokio::test]
async fn beacon_text_plain_accepted() {
    reset().await;
    let body = json!([landing("e-beacon")]).to_string();
    let (status, response) = common::collect_beacon(&body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={response}");
    assert_eq!(response["accepted"], 1);
    assert_eq!(common::count_events(None).await, 1);
}

#[tokio::test]
async fn duplicate_event_id_same_batch_counted_once() {
    reset().await;
    let event = landing("e-dup");
    let (status, body) = common::collect(json!([event.clone(), event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
    assert_eq!(body["duplicates"], 1);
    assert_eq!(common::count_events(None).await, 1);
}

#[tokio::test]
async fn duplicate_event_id_later_batch_counted_once() {
    reset().await;
    let event = landing("e-dup2");
    let (first, _) = common::collect(json!([event.clone()])).await;
    assert_eq!(first, StatusCode::ACCEPTED);
    let (second, body) = common::collect(json!([event])).await;
    assert_eq!(second, StatusCode::ACCEPTED);
    assert_eq!(body["accepted"], 0);
    assert_eq!(body["duplicates"], 1);
    assert_eq!(common::count_events(None).await, 1);
}

#[tokio::test]
async fn duplicate_purchase_order_id_with_different_event_id() {
    reset().await;
    // Mismo pedido reportado dos veces (reintento / doble emisión): el
    // índice único parcial de 002_purchase_dedup debe frenar el segundo.
    let purchase = |id: &str| {
        with(
            ev_offset(id, "purchase", "s1", "a1", -60),
            "props",
            json!({"order_id": "O-1", "revenue_clp": 10000}),
        )
    };
    let (status, body) = common::collect(json!([purchase("p-a"), purchase("p-b")])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
    assert_eq!(body["duplicates"], 1);
    assert_eq!(common::count_events(Some("purchase")).await, 1);
}

#[tokio::test]
async fn consent_denied_is_not_stored() {
    reset().await;
    let event = with(landing("e-noconsent"), "consent", json!("denied"));
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 0);
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn consent_missing_is_not_stored() {
    reset().await;
    let mut event = landing("e-consent-missing");
    event.as_object_mut().unwrap().remove("consent");
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn unknown_event_name_rejected_individually() {
    reset().await;
    let bad = ev_offset("e-bad", "hackz", "s1", "a1", -60);
    let (status, body) = common::collect(json!([landing("e-ok"), bad])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 1);
}

#[tokio::test]
async fn future_event_beyond_clock_skew_rejected() {
    reset().await;
    let event = ev_offset("e-future", "page_view", "s1", "a1", 2 * 3600);
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn future_event_within_clock_skew_accepted() {
    reset().await;
    // 5 min en el futuro: tolerancia de skew entre el reloj del cliente
    // y el servidor (un beacon con la hora corrida no debe perderse).
    let event = ev_offset("e-skew", "page_view", "s1", "a1", 5 * 60);
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
}

#[tokio::test]
async fn late_event_within_retention_accepted() {
    reset().await;
    // Llegó tarde (48 h), pero su día aún no caduca: se agrega en su día.
    let event = ev_offset("e-late", "page_view", "s1", "a1", -48 * 3600);
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
    assert_eq!(common::count_events(None).await, 1);
}

#[tokio::test]
async fn too_old_event_rejected() {
    reset().await;
    // 40 días: ya estaría purgado por la retención de 30 días.
    let event = ev_offset("e-old", "page_view", "s1", "a1", -40 * 86_400);
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn batch_over_100_events_is_413() {
    reset().await;
    let events: Vec<Value> = (0..101)
        .map(|i| ev_offset(&format!("e-{i}"), "page_view", "s1", "a1", -60))
        .collect();
    let (status, _body) = common::collect(Value::Array(events)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn body_over_256_kib_is_413() {
    reset().await;
    let big = "x".repeat(300_000);
    let event = with(landing("e-big"), "props", json!({"blob": big}));
    let (status, _body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn props_with_too_many_keys_rejected() {
    reset().await;
    let mut props = serde_json::Map::new();
    for i in 0..33 {
        props.insert(format!("k{i}"), json!(i));
    }
    let event = with(landing("e-props"), "props", Value::Object(props));
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn props_with_pii_key_rejected() {
    reset().await;
    let event = with(
        landing("e-pii"),
        "props",
        json!({"email": "persona@example.cl"}),
    );
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn missing_site_key_is_401() {
    reset().await;
    let mut hdrs = HeaderMap::new();
    hdrs.insert("content-type", HeaderValue::from_static("application/json"));
    hdrs.insert("origin", HeaderValue::from_static(common::ORIGIN));
    let (status, _body) = common::collect_with_headers(json!([landing("e-nosite")]), hdrs).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn unknown_site_key_is_403() {
    reset().await;
    let mut hdrs = HeaderMap::new();
    hdrs.insert("content-type", HeaderValue::from_static("application/json"));
    hdrs.insert(
        "x-site-key",
        HeaderValue::from_static("clave-que-no-existe"),
    );
    hdrs.insert("origin", HeaderValue::from_static(common::ORIGIN));
    let (status, _body) = common::collect_with_headers(json!([landing("e-badsite")]), hdrs).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn cors_allowed_origin_preflight_and_post() {
    reset().await;
    // Preflight desde el origen permitido del sitio sembrado.
    let mut hdrs = HeaderMap::new();
    hdrs.insert("origin", HeaderValue::from_static(common::ORIGIN));
    hdrs.insert(
        "access-control-request-method",
        HeaderValue::from_static("POST"),
    );
    let (status, resp_headers, _body) =
        common::request_full(common::app(), Method::OPTIONS, "/v1/collect", hdrs, vec![]).await;
    assert_eq!(status, StatusCode::OK, "preflight");
    assert_eq!(
        resp_headers
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some(common::ORIGIN)
    );

    // El POST real también lleva la cabecera CORS.
    let mut hdrs = HeaderMap::new();
    hdrs.insert("content-type", HeaderValue::from_static("application/json"));
    hdrs.insert("x-site-key", HeaderValue::from_static(SITE_KEY));
    hdrs.insert("origin", HeaderValue::from_static(common::ORIGIN));
    let (status, resp_headers, _body) = common::request_full(
        common::app(),
        Method::POST,
        "/v1/collect",
        hdrs,
        serde_json::to_vec(&json!([landing("e-cors")])).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        resp_headers
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some(common::ORIGIN)
    );
}

#[tokio::test]
async fn cors_disallowed_origin_gets_no_allow_header() {
    reset().await;
    let mut hdrs = HeaderMap::new();
    hdrs.insert("origin", HeaderValue::from_static("https://malicio.so"));
    hdrs.insert(
        "access-control-request-method",
        HeaderValue::from_static("POST"),
    );
    let (status, resp_headers, _body) =
        common::request_full(common::app(), Method::OPTIONS, "/v1/collect", hdrs, vec![]).await;
    assert!(
        status == StatusCode::OK || status == StatusCode::NO_CONTENT,
        "el preflight existe (200/204) aunque el origen no esté permitido, fue {status}"
    );
    assert!(
        resp_headers.get("access-control-allow-origin").is_none(),
        "un origen fuera de la allowlist no debe recibir CORS"
    );
}

#[tokio::test]
async fn bot_user_agent_is_rejected() {
    reset().await;
    let mut hdrs = HeaderMap::new();
    hdrs.insert("content-type", HeaderValue::from_static("application/json"));
    hdrs.insert("x-site-key", HeaderValue::from_static(SITE_KEY));
    hdrs.insert("origin", HeaderValue::from_static(common::ORIGIN));
    hdrs.insert(
        "user-agent",
        HeaderValue::from_static("Mozilla/5.0 (compatible; Googlebot/2.1)"),
    );
    let (status, body) = common::collect_with_headers(json!([landing("e-bot")]), hdrs).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 0);
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn missing_session_or_anonymous_rejected() {
    reset().await;
    let mut no_session = landing("e-nosession");
    no_session.as_object_mut().unwrap().remove("session_id");
    let mut no_anon = landing("e-noanon");
    no_anon.as_object_mut().unwrap().remove("anonymous_id");
    let (status, body) = common::collect(json!([no_session, no_anon])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 0);
    assert_eq!(body["rejected"], 2);
}

#[tokio::test]
async fn invalid_product_fields_rejected() {
    reset().await;
    let negative = with(
        ev_offset("e-negprod", "view_item", "s1", "a1", -60),
        "product_id",
        json!(-1),
    );
    let text = with(
        ev_offset("e-textprod", "view_item", "s1", "a1", -30),
        "product_id",
        json!("abc"),
    );
    let (status, body) = common::collect(json!([negative, text])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 2);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn add_to_cart_qty_must_be_positive() {
    reset().await;
    let zero = with(
        with(
            ev_offset("e-q0", "add_to_cart", "s1", "a1", -60),
            "product_id",
            json!(1),
        ),
        "props",
        json!({"qty": 0}),
    );
    let negative = with(
        with(
            ev_offset("e-qneg", "add_to_cart", "s1", "a1", -30),
            "product_id",
            json!(1),
        ),
        "props",
        json!({"qty": -2}),
    );
    let (status, body) = common::collect(json!([zero, negative])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 2);
}

#[tokio::test]
async fn purchase_requires_order_and_nonnegative_revenue() {
    reset().await;
    let no_order = with(
        ev_offset("e-pno", "purchase", "s1", "a1", -60),
        "props",
        json!({"revenue_clp": 1000}),
    );
    let negative = with(
        ev_offset("e-pneg", "purchase", "s1", "a1", -30),
        "props",
        json!({"order_id": "O-x", "revenue_clp": -5}),
    );
    let (status, body) = common::collect(json!([no_order, negative])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 2);
}

#[tokio::test]
async fn select_item_requires_product_list_and_position() {
    reset().await;
    let no_list = ev_offset("e-sel1", "select_item", "s1", "a1", -60);
    let no_list = with(no_list, "product_id", json!(1));
    let mut no_pos = with(
        ev_offset("e-sel2", "select_item", "s1", "a1", -30),
        "product_id",
        json!(1),
    );
    no_pos = with(no_pos, "list_id", json!("home"));
    let (status, body) = common::collect(json!([no_list, no_pos])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 2);
}

#[tokio::test]
async fn malformed_json_is_400_with_common_envelope() {
    reset().await;
    let (status, body) =
        common::collect_raw(b"{esto no es json".to_vec(), "application/json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={body}");
    assert_eq!(body["code"], "bad_request");
    assert!(body["errors"].is_array());
}

#[tokio::test]
async fn invalid_occurred_at_format_rejected() {
    reset().await;
    let event = ev("e-badtime", "page_view", "s1", "a1", "ayer-a-medianoche");
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["rejected"], 1);
    assert_eq!(common::count_events(None).await, 0);
}

#[tokio::test]
async fn user_id_in_payload_is_ignored() {
    reset().await;
    // El cliente nunca decreta su user_id: solo /v1/identify (server-side)
    // vincula. Un user_id colado en el evento no debe persistirse.
    let event = with(landing("e-forgeuser"), "user_id", json!(999));
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
    let row = common::event_row("e-forgeuser").await.expect("fila");
    assert_eq!(row.2, None, "user_id del cliente fue persistido: {row:?}");
}

#[tokio::test]
async fn unknown_top_level_fields_are_tolerated() {
    reset().await;
    // Compatibilidad hacia adelante: campos nuevos no rompen la ingesta.
    let event = with(landing("e-future-field"), "debug_flag", json!(true));
    let (status, body) = common::collect(json!([event])).await;
    assert_eq!(status, StatusCode::ACCEPTED, "body={body}");
    assert_eq!(body["accepted"], 1);
}
