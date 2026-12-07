//! Operaciones admin (Bearer): rollup, retención y borrado de identidad.
//! Son los mismos jobs que corren solos en background; estos endpoints
//! existen para operación manual y para que los tests no esperen al cron.

use std::collections::BTreeSet;

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    clock,
    db::{Db, Statement},
    domain::rollup,
    error::{AppError, AppResult, FieldError},
    state::AppState,
};

/// Respuesta de retención.
#[derive(Debug, Serialize, ToSchema)]
pub struct RetentionResponse {
    pub purged_events: i64,
    pub purged_sessions: i64,
    pub retention_days: i64,
}

/// Cuerpo de delete-identity: alcanza con uno de los dos campos.
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct DeleteIdentityRequest {
    pub anonymous_id: Option<String>,
    pub user_id: Option<i64>,
}

/// Exige el Bearer de admin configurado (401 si falta o no calza).
pub fn require_admin(state: &AppState, headers: &HeaderMap) -> AppResult<()> {
    let expected = state.admin_token.as_deref();
    let provided = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    match (expected, provided) {
        (Some(expected), Some(provided)) if !expected.is_empty() && expected == provided => Ok(()),
        _ => Err(AppError::unauthorized()),
    }
}

fn parse_body(body: Bytes) -> AppResult<Value> {
    serde_json::from_slice(&body).map_err(|_| AppError::bad_request())
}

/// Fuerza un rollup completo (procesa todo lo pendiente).
#[utoipa::path(
    post,
    path = "/v1/admin/rollup",
    tag = "queries",
    summary = "Procesar los eventos pendientes (rollup)",
    responses(
        (status = 202, description = "rollup ejecutado o saltado por lease", body = rollup::RollupReport),
        (status = 401, description = "token de admin inválido")
    )
)]
pub async fn rollup(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(error) = require_admin(&state, &headers) {
        return error.into_response();
    }
    let db = state.db.clone();
    match state
        .write(async move { rollup::run_rollup(&db).await })
        .await
    {
        Ok(report) => (StatusCode::ACCEPTED, Json(report)).into_response(),
        Err(error) => error.into_response(),
    }
}

/// Rollo primero (nada se pierde sin procesar) y luego purga el crudo >30 días.
#[utoipa::path(
    post,
    path = "/v1/admin/retention",
    tag = "queries",
    summary = "Rolar y purgar el crudo mayor a 30 días",
    responses(
        (status = 202, description = "retención ejecutada", body = RetentionResponse),
        (status = 401, description = "token de admin inválido")
    )
)]
pub async fn retention(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(error) = require_admin(&state, &headers) {
        return error.into_response();
    }
    let db = state.db.clone();
    let outcome = state
        .write(async move {
            rollup::run_rollup(&db).await?;
            rollup::purge_retention(&db).await
        })
        .await;
    match outcome {
        Ok((purged_events, purged_sessions)) => (
            StatusCode::ACCEPTED,
            Json(RetentionResponse {
                purged_events,
                purged_sessions,
                retention_days: rollup::RETENTION_DAYS,
            }),
        )
            .into_response(),
        Err(error) => error.into_response(),
    }
}

async fn delete_identity_core(
    db: &Db,
    anonymous_id: Option<&str>,
    user_id: Option<i64>,
) -> AppResult<()> {
    // Condición de eventos de la identidad (por anónimo o por usuario).
    let (condition, params): (String, Vec<Value>) = if let Some(anon) = anonymous_id {
        ("anonymous_id = ?1".to_owned(), vec![Value::from(anon)])
    } else {
        let user = user_id.expect("user_id validado por el handler");
        (
            "user_id = ?1 OR anonymous_id IN (SELECT anonymous_id FROM metric_identity WHERE user_id = ?2)".to_owned(),
            vec![Value::from(user), Value::from(user)],
        )
    };

    // Días y productos afectados ANTES de borrar (para limpiar agregados).
    let affected = db
        .query(
            &format!("SELECT occurred_at, product_id FROM metric_event WHERE {condition}"),
            params.clone(),
        )
        .await?;
    let mut days: BTreeSet<String> = BTreeSet::new();
    let mut products: BTreeSet<i64> = BTreeSet::new();
    for row in affected.rows() {
        if let Ok(occurred_at) = row.string(0)
            && let Some(epoch) = clock::parse_rfc3339(&occurred_at)
        {
            days.insert(rollup::local_day(epoch));
        }
        if let Ok(Some(product_id)) = row.opt_i64(1) {
            products.insert(product_id);
        }
    }

    db.execute(
        &format!("DELETE FROM metric_event WHERE {condition}"),
        params.clone(),
    )
    .await?;
    if let Some(anon) = anonymous_id {
        db.execute(
            "DELETE FROM metric_identity WHERE anonymous_id = ?1",
            vec![Value::from(anon)],
        )
        .await?;
        db.execute(
            "DELETE FROM metric_session WHERE anonymous_id = ?1",
            vec![Value::from(anon)],
        )
        .await?;
    } else if let Some(user) = user_id {
        db.execute(
            "DELETE FROM metric_identity WHERE user_id = ?1",
            vec![Value::from(user)],
        )
        .await?;
        db.execute(
            "DELETE FROM metric_session WHERE user_id = ?1",
            vec![Value::from(user)],
        )
        .await?;
    }

    // Agregados de los días tocados: se borran y el próximo rollup los
    // reconstruye desde el crudo restante (cursores a 0).
    let mut statements: Vec<Statement> = Vec::new();
    for day in &days {
        for table in [
            "metric_daily_overview",
            "metric_daily_product",
            "metric_daily_source",
            "metric_funnel_daily",
        ] {
            statements.push(Statement::new(
                format!("DELETE FROM {table} WHERE day = ?1"),
                vec![Value::from(day.as_str())],
            ));
        }
    }
    for product_id in &products {
        statements.push(Statement::new(
            "DELETE FROM metric_product_total WHERE product_id = ?1",
            vec![Value::from(*product_id)],
        ));
    }
    if !statements.is_empty() {
        db.batch(statements).await?;
    }
    rollup::reset_cursors(db).await?;
    Ok(())
}

/// Cuerpo opcional de sync-products.
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct SyncProductsRequest {
    /// Tope de productos a sincronizar (sin tope = todo el catálogo).
    pub max_products: Option<usize>,
}

/// Resultado de la sincronización.
#[derive(Debug, Serialize, ToSchema)]
pub struct SyncProductsResponse {
    pub synced: i64,
    pub catalog_total: Option<i64>,
}

/// Sincroniza metric_product_dim desde la API del catálogo (paginado).
/// Solo inserta/actualiza: un producto borrado en el origen queda con su
/// última dimensión conocida (los eventos históricos no se rompen).
#[utoipa::path(
    post,
    path = "/v1/admin/sync-products",
    tag = "queries",
    summary = "Sincronizar la dimensión de productos desde el catálogo",
    request_body = SyncProductsRequest,
    responses(
        (status = 200, description = "productos sincronizados", body = SyncProductsResponse),
        (status = 401, description = "token de admin inválido"),
        (status = 502, description = "catálogo no disponible")
    )
)]
pub async fn sync_products(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match sync_products_inner(&state, &headers, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

#[allow(unused_assignments)]
async fn sync_products_inner(
    state: &AppState,
    headers: &HeaderMap,
    body: Bytes,
) -> AppResult<Response> {
    require_admin(state, headers)?;
    let max_products: Option<usize> = if body.is_empty() {
        None
    } else {
        let parsed: Value = serde_json::from_slice(&body).map_err(|_| AppError::bad_request())?;
        parsed
            .get("max_products")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
    };
    let base = std::env::var("METRICS_CATALOG_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:3000".to_owned())
        .trim_end_matches('/')
        .to_owned();
    let client = reqwest::Client::new();
    let unavailable = || AppError::new(StatusCode::BAD_GATEWAY, "catalog_unavailable");
    let mut synced: i64 = 0;
    let mut catalog_total: Option<i64> = None;
    let mut offset: usize = 0;
    loop {
        let url = format!("{base}/products?limit=100&offset={offset}");
        let response = client.get(&url).send().await.map_err(|_| unavailable())?;
        if !response.status().is_success() {
            return Err(unavailable());
        }
        let payload: Value = response.json().await.map_err(|_| unavailable())?;
        catalog_total = payload.get("total").and_then(Value::as_i64);
        let items = payload
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(unavailable)?
            .clone();
        if items.is_empty() {
            break;
        }
        let take = match max_products {
            Some(max) => items.len().min(max.saturating_sub(synced as usize)),
            None => items.len(),
        };
        let now = clock::now_rfc3339();
        let mut statements: Vec<Statement> = Vec::new();
        for item in &items[..take] {
            let Some(product_id) = item.get("id").and_then(Value::as_i64) else {
                continue;
            };
            let text = |key: &str| {
                item.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            statements.push(Statement::new(
                "INSERT INTO metric_product_dim (product_id, sku, name, category_id, status, synced_at) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(product_id) DO UPDATE SET sku = excluded.sku, name = excluded.name, category_id = excluded.category_id, status = excluded.status, synced_at = excluded.synced_at",
                vec![
                    Value::from(product_id),
                    Value::from(text("sku").as_str()),
                    Value::from(text("name").as_str()),
                    Value::from(item.get("category_id").and_then(Value::as_i64).unwrap_or(0)),
                    Value::from(text("status").as_str()),
                    Value::from(now.as_str()),
                ],
            ));
        }
        if !statements.is_empty() {
            state.db.batch(statements).await?;
        }
        synced += take as i64;
        offset += items.len();
        if max_products.is_some_and(|max| synced as usize >= max) {
            break;
        }
        if let Some(total) = catalog_total
            && offset as i64 >= total
        {
            break;
        }
    }
    Ok(Json(SyncProductsResponse {
        synced,
        catalog_total,
    })
    .into_response())
}

/// Borra todo el crudo de una identidad (anónimo o usuario) y limpia los
/// agregados de sus días. Idempotente: borrar dos veces (o a quien no
/// existe) también responde 202.
#[utoipa::path(
    post,
    path = "/v1/admin/delete-identity",
    tag = "queries",
    summary = "Borrar el crudo de una identidad",
    request_body = DeleteIdentityRequest,
    responses(
        (status = 202, description = "identidad borrada (o ya no existía)"),
        (status = 401, description = "token de admin inválido"),
        (status = 422, description = "falta anonymous_id y user_id")
    )
)]
pub async fn delete_identity(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(error) = require_admin(&state, &headers) {
        return error.into_response();
    }
    let parsed = match parse_body(body) {
        Ok(value) => value,
        Err(error) => return error.into_response(),
    };
    let anonymous_id = parsed
        .get("anonymous_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let user_id = parsed.get("user_id").and_then(Value::as_i64);
    if anonymous_id.is_none() && user_id.is_none() {
        return AppError::validation(vec![FieldError::new(
            "anonymous_id",
            "required",
            "se requiere anonymous_id o user_id",
        )])
        .into_response();
    }
    let db = state.db.clone();
    let outcome = state
        .write(async move { delete_identity_core(&db, anonymous_id.as_deref(), user_id).await })
        .await;
    match outcome {
        Ok(()) => (StatusCode::ACCEPTED, Json(json!({"deleted": true}))).into_response(),
        Err(error) => error.into_response(),
    }
}
