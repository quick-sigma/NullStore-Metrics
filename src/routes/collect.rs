//! Ingesta de eventos (F1): POST /v1/collect y /v1/collect/beacon.
//!
//! Contrato fijado por tests/collect_contract.rs:
//! - 202 {accepted, duplicates, rejected}; la invalidación es por evento.
//! - >100 eventos o body >256 KiB -> 413. JSON malformado -> 400 con sobre.
//! - X-Site-Key ausente -> 401; desconocida o inactiva -> 403.
//! - Bots (UA) se rechazan enteros; rate-limit por IP/minuto -> 429.
//! - Dedup por event_id y por purchase order_id vía INSERT OR IGNORE.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::{
    clock,
    db::Statement,
    domain::events::{ParsedEvent, validate_event},
    error::AppError,
    state::AppState,
};

/// Máximo de eventos por lote.
const MAX_EVENTS: usize = 100;
/// Máximo de bytes del cuerpo (256 KiB).
const MAX_BODY_BYTES: usize = 256 * 1024;
/// Peticiones de ingesta por minuto e IP (ventana fija). Def. 6000
/// (100 lotes/s por IP); METRICS_RATE_LIMIT_PER_MINUTE lo ajusta.
const DEFAULT_RATE_LIMIT_PER_MINUTE: i64 = 6000;

fn rate_limit_per_minute() -> i64 {
    std::env::var("METRICS_RATE_LIMIT_PER_MINUTE")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(DEFAULT_RATE_LIMIT_PER_MINUTE)
        .clamp(60, 600_000)
}

/// Resumen de aceptación de un lote.
#[derive(Debug, Serialize, ToSchema)]
pub struct CollectResponse {
    /// Eventos nuevos almacenados.
    pub accepted: i64,
    /// Eventos duplicados (mismo event_id u order ya visto).
    pub duplicates: i64,
    /// Eventos rechazados (validación, consentimiento, ventana temporal...).
    pub rejected: i64,
}

/// Esquema del cuerpo de ingesta (documentación OpenAPI).
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct CollectRequest {
    /// Eventos del lote (máx. 100).
    pub events: Vec<Value>,
}

struct Site {
    id: i64,
    // Los orígenes permitidos los resuelve el middleware CORS; acá solo
    // importan la existencia y el estado activo del sitio.
}

fn rate_limiter() -> &'static Mutex<HashMap<String, (i64, i64)>> {
    static LIMITER: OnceLock<Mutex<HashMap<String, (i64, i64)>>> = OnceLock::new();
    LIMITER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn client_key(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(',').next().unwrap_or("").trim().to_owned())
        .filter(|ip| !ip.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn rate_ok(key: &str, now_epoch: i64) -> bool {
    let window = now_epoch.div_euclid(60);
    let mut map = rate_limiter().lock().expect("rate limiter");
    let entry = map.entry(key.to_owned()).or_insert((window, 0));
    if entry.0 != window {
        *entry = (window, 0);
    }
    entry.1 += 1;
    entry.1 <= rate_limit_per_minute()
}

fn is_bot(headers: &HeaderMap) -> bool {
    let ua = headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    [
        "bot",
        "crawler",
        "spider",
        "slurp",
        "bingpreview",
        "facebookexternalhit",
    ]
    .iter()
    .any(|needle| ua.contains(needle))
}

fn ip_hash(headers: &HeaderMap) -> String {
    let salt = std::env::var("METRICS_IP_SALT").unwrap_or_else(|_| "nullstore-metrics".to_owned());
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(b"|");
    hasher.update(client_key(headers).as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn opt_value(value: &Option<String>) -> Value {
    value.clone().map_or(Value::Null, Value::from)
}

fn opt_i64_value(value: Option<i64>) -> Value {
    value.map_or(Value::Null, Value::from)
}

fn insert_statement(
    site_id: i64,
    event: &ParsedEvent,
    received_at: &str,
    ip_hash: &str,
) -> Statement {
    Statement::new(
        "INSERT OR IGNORE INTO metric_event (event_id, site_id, name, occurred_at, received_at, session_id, anonymous_id, user_id, page_type, path, product_id, variant_id, list_id, position, source, consent, props, device, browser, os, referrer_host, utm_source, utm_medium, utm_campaign, ip_hash) VALUES (?1,?2,?3,?4,?5,?6,?7,NULL,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24)",
        vec![
            Value::from(event.event_id.as_str()),
            Value::from(site_id),
            Value::from(event.name.as_str()),
            Value::from(event.occurred_at.as_str()),
            Value::from(received_at),
            Value::from(event.session_id.as_str()),
            Value::from(event.anonymous_id.as_str()),
            opt_value(&event.page_type),
            opt_value(&event.path),
            opt_i64_value(event.product_id),
            opt_i64_value(event.variant_id),
            opt_value(&event.list_id),
            opt_i64_value(event.position),
            Value::from(event.source.as_str()),
            Value::from("granted"),
            Value::from(event.props.to_string().as_str()),
            opt_value(&event.device),
            opt_value(&event.browser),
            opt_value(&event.os),
            opt_value(&event.referrer_host),
            opt_value(&event.utm_source),
            opt_value(&event.utm_medium),
            opt_value(&event.utm_campaign),
            Value::from(ip_hash),
        ],
    )
}

async fn process(state: &AppState, headers: &HeaderMap, body: Bytes) -> Result<Response, AppError> {
    let site_key = headers
        .get("x-site-key")
        .and_then(|value| value.to_str().ok())
        .filter(|key| !key.is_empty())
        .ok_or_else(AppError::unauthorized)?;

    let site_row = state
        .db
        .query(
            "SELECT id, active FROM metric_site WHERE public_key = ?1",
            vec![Value::from(site_key)],
        )
        .await?
        .one();
    let site = match site_row {
        Some(row) if row.i64(1).unwrap_or(0) == 1 => Site {
            id: row.i64(0).unwrap_or(0),
        },
        _ => return Err(AppError::new(StatusCode::FORBIDDEN, "forbidden_site")),
    };

    if body.len() > MAX_BODY_BYTES {
        return Err(AppError::payload_too_large());
    }
    if !rate_ok(&client_key(headers), clock::now_epoch()) {
        return Err(AppError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited"));
    }

    let parsed: Value = serde_json::from_slice(&body).map_err(|_| AppError::bad_request())?;
    let events = parsed.as_array().ok_or_else(AppError::bad_request)?.clone();
    if events.len() > MAX_EVENTS {
        return Err(AppError::payload_too_large());
    }

    if is_bot(headers) {
        let response = CollectResponse {
            accepted: 0,
            duplicates: 0,
            rejected: events.len() as i64,
        };
        return Ok((StatusCode::ACCEPTED, Json(response)).into_response());
    }

    let now_epoch = clock::now_epoch();
    let received_at = clock::format_epoch(now_epoch);
    let ip_hash = ip_hash(headers);
    let mut statements: Vec<Statement> = Vec::new();
    let mut rejected: i64 = 0;
    for raw in &events {
        match validate_event(raw, now_epoch) {
            Ok(event) => statements.push(insert_statement(site.id, &event, &received_at, &ip_hash)),
            Err(_) => rejected += 1,
        }
    }

    let mut accepted: i64 = 0;
    let mut duplicates: i64 = 0;
    if !statements.is_empty() {
        for result in state.db.batch(statements).await? {
            if result.rows_affected > 0 {
                accepted += result.rows_affected;
            } else {
                duplicates += 1;
            }
        }
    }

    Ok((
        StatusCode::ACCEPTED,
        Json(CollectResponse {
            accepted,
            duplicates,
            rejected,
        }),
    )
        .into_response())
}

/// Recibe un lote de eventos en JSON. Ver docs/testing.md para el contrato.
#[utoipa::path(
    post,
    path = "/v1/collect",
    tag = "collect",
    summary = "Ingerir un lote de eventos (máx. 100, 256 KiB)",
    request_body = CollectRequest,
    responses(
        (status = 202, description = "_ingesta aceptada por evento (ver accepted/duplicates/rejected)", body = CollectResponse),
        (status = 400, description = "JSON malformado"),
        (status = 401, description = "falta X-Site-Key"),
        (status = 403, description = "sitio desconocido o inactivo"),
        (status = 413, description = "lote o cuerpo demasiado grande"),
        (status = 429, description = "rate limit por IP")
    )
)]
pub async fn collect(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    match process(&state, &headers, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

/// Igual que /v1/collect pero con text/plain para navigator.sendBeacon.
#[utoipa::path(
    post,
    path = "/v1/collect/beacon",
    tag = "collect",
    summary = "Ingerir un lote vía sendBeacon (text/plain)",
    request_body = CollectRequest,
    responses(
        (status = 202, description = "ingesta aceptada por evento", body = CollectResponse),
        (status = 400, description = "JSON malformado"),
        (status = 401, description = "falta X-Site-Key"),
        (status = 403, description = "sitio desconocido o inactivo"),
        (status = 413, description = "lote o cuerpo demasiado grande"),
        (status = 429, description = "rate limit por IP")
    )
)]
pub async fn beacon(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    match process(&state, &headers, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}
