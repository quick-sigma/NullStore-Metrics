//! Arnes compartido de la suite de metricas (fase roja TDD).
//!
//! Seguridad: la suite corre contra UNA base de test efimera en :4004
//! (ver scripts/test.sh). El arnes se niega a limpiar cualquier otra cosa:
//! si RQLITE_TEST_URL falta o RQLITE_URL no apunta a :4004, panica ANTES de
//! tocar datos. Los casos comparten base y se limpian entre si, por eso
//! scripts/test.sh corre con --test-threads=1.
//!
//! Contrato que estos tests fijan (ver docs/testing.md):
//! - Ingesta: POST /v1/collect (+ /beacon) con X-Site-Key y CORS por origen.
//! - Rollup/retencion manuales: POST /v1/admin/rollup y /v1/admin/retention
//!   con Bearer de admin (tambien los dispara el job interno).
//! - Identify interno: POST /v1/identify solo con token de servicio/admin;
//!   el user_id lo aporta el servidor (el backend valido la sesion), nunca
//!   el navegador.
//! - Consultas: GET /v1/overview, /v1/products/top,
//!   /v1/products/{id}/metrics, /v1/funnel, /v1/sources y /v1/realtime
//!   con Bearer de admin.

// Cada binario de test incluye este módulo completo pero usa un subconjunto.
#![allow(dead_code)]

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use nullstore_metrics::{
    clock,
    db::{Db, Statement},
};

pub const SITE_KEY: &str = "test-site-key";
pub const ADMIN_TOKEN: &str = "test-admin-token";
pub const ORIGIN: &str = "https://tienda.test";

/// URL de la base de test (nunca la real).
pub fn test_db_url() -> String {
    std::env::var("RQLITE_TEST_URL").unwrap_or_else(|_| "http://127.0.0.1:4004".to_owned())
}

pub fn test_db() -> Db {
    Db::connect(
        &test_db_url(),
        Some(&std::env::var("RQLITE_TEST_USER").unwrap_or_else(|_| "SQlite".to_owned())),
        Some(&std::env::var("RQLITE_TEST_PASSWORD").unwrap_or_else(|_| "test".to_owned())),
    )
    .expect("configuracion de la base de test")
}

/// Guarda de seguridad: jamas limpiar la base real (:4003) ni la del catalogo.
fn assert_test_env() {
    let test_url = std::env::var("RQLITE_TEST_URL").unwrap_or_default();
    let url = std::env::var("RQLITE_URL").unwrap_or_default();
    assert!(
        test_url.contains(":4004") && (url.is_empty() || url.contains(":4004")),
        "la suite exige la base de test en :4004 (corre ./scripts/test.sh); RQLITE_TEST_URL={test_url:?} RQLITE_URL={url:?}"
    );
}

/// Vacia todas las tablas de metricas y siembra sitio + productos.
pub async fn reset() {
    assert_test_env();
    let db = test_db();
    let mut statements = Vec::new();
    for table in [
        "metric_event",
        "metric_session",
        "metric_identity",
        "metric_daily_product",
        "metric_daily_overview",
        "metric_daily_source",
        "metric_funnel_daily",
        "metric_product_total",
        "metric_product_dim",
        "metric_site",
        "metric_rollup_state",
        "metric_rollup_lease",
    ] {
        statements.push(Statement::new(format!("DELETE FROM {table}"), vec![]));
    }
    statements.push(Statement::new(
        "INSERT INTO metric_rollup_lease (id, owner, expires_at) VALUES (1, '', '')",
        vec![],
    ));
    statements.push(Statement::new(
        "INSERT INTO metric_rollup_state (name, last_event_id, updated_at) VALUES ('day', 0, ''), ('session', 0, '')",
        vec![],
    ));
    let now = clock::now_rfc3339();
    statements.push(Statement::new(
        "INSERT INTO metric_site (name, public_key, allowed_origins, active, created_at) VALUES (?, ?, ?, 1, ?)",
        vec![
            Value::from("Tienda test"),
            Value::from(SITE_KEY),
            Value::from("[\"https://tienda.test\"]"),
            Value::from(now.as_str()),
        ],
    ));
    for (id, sku, name) in [
        (1_i64, "NS-000001", "Polera"),
        (2, "NS-000002", "Taza"),
        (3, "NS-000003", "Libro"),
    ] {
        statements.push(Statement::new(
            "INSERT INTO metric_product_dim (product_id, sku, name, category_id, status, synced_at) VALUES (?, ?, ?, 10, 'active', ?)",
            vec![
                Value::from(id),
                Value::from(sku),
                Value::from(name),
                Value::from(now.as_str()),
            ],
        ));
    }
    db.batch(statements)
        .await
        .expect("limpieza de la base de test");
}

pub fn app() -> Router {
    nullstore_metrics::app()
}

/// Arma un evento valido por defecto; cada test ajusta lo suyo con "with".
pub fn ev(
    event_id: &str,
    name: &str,
    session_id: &str,
    anonymous_id: &str,
    occurred_at: &str,
) -> Value {
    json!({
        "event_id": event_id,
        "name": name,
        "occurred_at": occurred_at,
        "session_id": session_id,
        "anonymous_id": anonymous_id,
        "consent": "granted",
        "source": "web",
        "props": {}
    })
}

/// Evento con occurred_at relativo al reloj actual (offset en segundos).
pub fn ev_offset(
    event_id: &str,
    name: &str,
    session_id: &str,
    anonymous_id: &str,
    offset_secs: i64,
) -> Value {
    let at = clock::format_epoch(clock::now_epoch() + offset_secs);
    ev(event_id, name, session_id, anonymous_id, &at)
}

/// Inserta o reemplaza un campo del evento.
pub fn with(mut event: Value, key: &str, value: Value) -> Value {
    event
        .as_object_mut()
        .expect("el evento es un objeto")
        .insert(key.to_owned(), value);
    event
}

/// Ejecuta una peticion contra la app y devuelve (status, JSON del cuerpo).
pub async fn request(
    app: Router,
    method: Method,
    uri: &str,
    headers: HeaderMap,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (key, value) in headers {
        builder = builder.header(key.unwrap(), value);
    }
    let response = app
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (key, value) in pairs {
        map.insert(
            HeaderName::from_static(key),
            HeaderValue::from_str(value).expect("header valido"),
        );
    }
    map
}

/// POST /v1/collect estandar (site key + origen permitido).
pub async fn collect(events: Value) -> (StatusCode, Value) {
    collect_with_headers(
        events,
        headers(&[
            ("content-type", "application/json"),
            ("x-site-key", SITE_KEY),
            ("origin", ORIGIN),
        ]),
    )
    .await
}

pub async fn collect_with_headers(events: Value, hdrs: HeaderMap) -> (StatusCode, Value) {
    request(
        app(),
        Method::POST,
        "/v1/collect",
        hdrs,
        serde_json::to_vec(&events).unwrap(),
    )
    .await
}

/// POST con el lote ya serializado (para cuerpos malformados o gigantes).
pub async fn collect_raw(body: Vec<u8>, content_type: &str) -> (StatusCode, Value) {
    request(
        app(),
        Method::POST,
        "/v1/collect",
        headers(&[
            ("content-type", content_type),
            ("x-site-key", SITE_KEY),
            ("origin", ORIGIN),
        ]),
        body,
    )
    .await
}

/// POST /v1/collect/beacon con texto plano.
pub async fn collect_beacon(body: &str) -> (StatusCode, Value) {
    request(
        app(),
        Method::POST,
        "/v1/collect/beacon",
        headers(&[
            ("content-type", "text/plain;charset=UTF-8"),
            ("x-site-key", SITE_KEY),
            ("origin", ORIGIN),
        ]),
        body.as_bytes().to_vec(),
    )
    .await
}

pub async fn admin_post(path: &str, body: Value) -> (StatusCode, Value) {
    let token = format!("Bearer {ADMIN_TOKEN}");
    request(
        app(),
        Method::POST,
        path,
        headers(&[
            ("content-type", "application/json"),
            ("authorization", &token),
        ]),
        serde_json::to_vec(&body).unwrap(),
    )
    .await
}

pub async fn admin_get(path: &str) -> (StatusCode, Value) {
    let token = format!("Bearer {ADMIN_TOKEN}");
    request(
        app(),
        Method::GET,
        path,
        headers(&[("authorization", &token)]),
        vec![],
    )
    .await
}

pub async fn get_no_auth(path: &str) -> (StatusCode, Value) {
    request(app(), Method::GET, path, HeaderMap::new(), vec![]).await
}

pub async fn get_wrong_auth(path: &str) -> (StatusCode, Value) {
    request(
        app(),
        Method::GET,
        path,
        headers(&[("authorization", "Bearer incorrecto")]),
        vec![],
    )
    .await
}

/// POST /v1/identify. Con token de servicio (admin) o solo site key (falso).
pub async fn identify(body: Value, with_service_token: bool) -> (StatusCode, Value) {
    let mut map = headers(&[
        ("content-type", "application/json"),
        ("x-site-key", SITE_KEY),
    ]);
    if with_service_token {
        map.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {ADMIN_TOKEN}")).unwrap(),
        );
    }
    request(
        app(),
        Method::POST,
        "/v1/identify",
        map,
        serde_json::to_vec(&body).unwrap(),
    )
    .await
}

/// Dispara el rollup completo (lo que el job interno hace cada 1-5 min).
pub async fn run_rollup() -> (StatusCode, Value) {
    admin_post("/v1/admin/rollup", json!({})).await
}

/// Dispara la retencion (lo que el job horario hace cada hora).
pub async fn run_retention() -> (StatusCode, Value) {
    admin_post("/v1/admin/retention", json!({})).await
}

/// Cuenta eventos crudos, opcionalmente filtrando por nombre.
pub async fn count_events(name: Option<&str>) -> i64 {
    let db = test_db();
    let (sql, params) = match name {
        Some(name) => (
            "SELECT count(*) FROM metric_event WHERE name = ?1",
            vec![Value::from(name)],
        ),
        None => ("SELECT count(*) FROM metric_event", vec![]),
    };
    db.query(sql, params)
        .await
        .expect("conteo de eventos")
        .one()
        .map(|row| row.i64(0).expect("count entero"))
        .unwrap_or(0)
}

/// Una fila de metric_event por event_id: (name, product_id, user_id, props).
pub async fn event_row(event_id: &str) -> Option<(String, Option<i64>, Option<i64>, String)> {
    let db = test_db();
    let result = db
        .query(
            "SELECT name, product_id, user_id, props FROM metric_event WHERE event_id = ?1",
            vec![Value::from(event_id)],
        )
        .await
        .expect("lectura de evento");
    result.one().map(|row| {
        (
            row.string(0).unwrap_or_default(),
            row.opt_i64(1).unwrap_or(None),
            row.opt_i64(2).unwrap_or(None),
            row.string(3).unwrap_or_default(),
        )
    })
}

/// Inserta un evento directo en la base (para simular datos envejecidos por
/// el rollup/retencion sin pasar por la ventana de aceptacion de la ingesta).
pub async fn insert_event_direct(event: &Value, occurred_at: &str) {
    let db = test_db();
    let site: i64 = db
        .query(
            "SELECT id FROM metric_site WHERE public_key = ?1",
            vec![Value::from(SITE_KEY)],
        )
        .await
        .expect("site")
        .one()
        .expect("site sembrado")
        .i64(0)
        .unwrap();
    let get = |key: &str| {
        event
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let get_i64 = |key: &str| event.get(key).and_then(Value::as_i64);
    db.execute(
        "INSERT INTO metric_event (event_id, site_id, name, occurred_at, received_at, session_id, anonymous_id, user_id, page_type, path, product_id, variant_id, list_id, position, source, consent, props) VALUES (?1,?2,?3,?4,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        vec![
            Value::from(get("event_id")),
            Value::from(site),
            Value::from(get("name")),
            Value::from(occurred_at),
            Value::from(get("session_id")),
            Value::from(get("anonymous_id")),
            get_i64("user_id").map_or(Value::Null, Value::from),
            Value::from(get("page_type")),
            Value::from(get("path")),
            get_i64("product_id").map_or(Value::Null, Value::from),
            get_i64("variant_id").map_or(Value::Null, Value::from),
            Value::from(get("list_id")),
            get_i64("position").map_or(Value::Null, Value::from),
            Value::from(event.get("source").and_then(Value::as_str).unwrap_or("web")),
            Value::from(event.get("consent").and_then(Value::as_str).unwrap_or("granted")),
            Value::from(event.get("props").map(Value::to_string).unwrap_or_else(|| "{}".to_owned())),
        ],
    )
    .await
    .expect("insert directo");
}

/// Timestamp actual en RFC 3339.
pub fn now() -> String {
    clock::now_rfc3339()
}

/// Parsea un offset tipo -2h/+30m/-40d a segundos (vacio = 0).
fn parse_offset_secs(spec: &str) -> i64 {
    if spec.is_empty() {
        return 0;
    }
    let (sign, rest) = if let Some(rest) = spec.strip_prefix('-') {
        (-1_i64, rest)
    } else if let Some(rest) = spec.strip_prefix('+') {
        (1, rest)
    } else {
        (1, spec)
    };
    let (amount, unit) = rest.split_at(rest.len() - 1);
    let amount: i64 = amount.parse().expect("offset numerico");
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        other => panic!("unidad de offset desconocida: {other}"),
    };
    sign * amount * factor
}

fn offset_from_now(spec: &str) -> String {
    clock::format_epoch(clock::now_epoch() + parse_offset_secs(spec))
}

/// Medianoche de hoy en Santiago (epoch UTC). Chile: UTC-3 en horario de
/// verano (aprox. septiembre-abril) y UTC-4 el resto; alcanza para los
/// fixtures, que se construyen relativos al momento de correr la suite.
/// days_ago resta días completos a esa medianoche (0 = hoy) para que los
/// fixtures de borde usen días ya cerrados y nunca el futuro.
fn santiago_midnight(spec: &str) -> String {
    santiago_midnight_days_ago(spec, 0)
}

fn santiago_midnight_days_ago(spec: &str, days_ago: i64) -> String {
    let formatted = clock::format_epoch(clock::now_epoch());
    let month: i64 = formatted[5..7].parse().expect("mes");
    let offset: i64 = if (9..=12).contains(&month) || (1..=3).contains(&month) {
        -3 * 3_600
    } else {
        -4 * 3_600
    };
    let local = clock::now_epoch() + offset;
    let midnight_local = local - local.rem_euclid(86_400);
    let midnight_utc = midnight_local - offset - days_ago * 86_400;
    clock::format_epoch(midnight_utc + parse_offset_secs(spec))
}

/// Resuelve plantillas {{now}}, {{now-2h}}, {{santiago-midnight}} y
/// {{santiago-midnight-1h}} en todos los strings de un JSON.
pub fn resolve_templates(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            if let Some(inner) = text.strip_prefix("{{").and_then(|t| t.strip_suffix("}}")) {
                if let Some(spec) = inner.strip_prefix("now") {
                    return Value::from(offset_from_now(spec));
                }
                if let Some(spec) = inner.strip_prefix("santiago-yesterday-midnight") {
                    return Value::from(santiago_midnight_days_ago(spec, 1));
                }
                if let Some(spec) = inner.strip_prefix("santiago-midnight") {
                    return Value::from(santiago_midnight(spec));
                }
            }
            value.clone()
        }
        Value::Array(items) => Value::Array(items.iter().map(resolve_templates).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), resolve_templates(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Como request, pero además devuelve las cabeceras de la respuesta.
pub async fn request_full(
    app: Router,
    method: Method,
    uri: &str,
    headers: HeaderMap,
    body: Vec<u8>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (key, value) in headers {
        builder = builder.header(key.unwrap(), value);
    }
    let response = app
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let response_headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, response_headers, json)
}

/// Compara un subconjunto esperado contra lo recibido (claves del esperado).
pub fn assert_subset(expected: &Value, got: &Value, contexto: &str) {
    for (key, want) in expected.as_object().expect("esperado es objeto") {
        let have = got.get(key);
        assert_eq!(
            have,
            Some(want),
            "{contexto}: campo {key} — esperado {want}, recibido {have:?} en {got}"
        );
    }
}
