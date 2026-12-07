//! API de consulta admin (F3): lee SOLO las tablas de agregados diarios
//! (y metric_event para realtime), nunca el catálogo. Bearer requerido;
//! sin token configurado o sin coincidencia -> 401.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{
    clock,
    domain::rollup,
    error::{AppError, AppResult, FieldError},
    routes::admin::require_admin,
    state::AppState,
};

type Params = HashMap<String, String>;

/// KPIs del periodo (suma de días).
#[derive(Debug, Serialize, ToSchema)]
pub struct OverviewResponse {
    pub sessions: i64,
    pub visitors: i64,
    pub identified_visitors: i64,
    pub page_views: i64,
    pub landing_views: i64,
    pub list_views: i64,
    pub product_views: i64,
    pub add_to_cart: i64,
    pub checkouts: i64,
    pub purchases: i64,
    pub revenue_clp: i64,
}

/// Fila del ranking de productos.
#[derive(Debug, Serialize, ToSchema)]
pub struct TopProduct {
    pub product_id: i64,
    pub name: Option<String>,
    pub sku: Option<String>,
    pub category_id: Option<i64>,
    pub list_impressions: i64,
    pub clicks: i64,
    pub views: i64,
    pub add_to_cart: i64,
    pub purchases: i64,
    pub revenue_clp: i64,
}

/// Respuesta paginada del ranking.
#[derive(Debug, Serialize, ToSchema)]
pub struct TopResponse {
    pub items: Vec<TopProduct>,
    pub total: i64,
}

/// Un día de la serie de un producto.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProductDay {
    pub day: String,
    pub list_impressions: i64,
    pub clicks: i64,
    pub views: i64,
    /// Alias de views (la ficha vista): el contrato pide product_views.
    pub product_views: i64,
    pub add_to_cart: i64,
    pub purchases: i64,
    pub revenue_clp: i64,
}

/// Serie diaria de un producto.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProductMetricsResponse {
    pub product_id: i64,
    pub name: Option<String>,
    pub sku: Option<String>,
    pub days: Vec<ProductDay>,
}

/// Paso del funnel con conversión desde el anterior.
#[derive(Debug, Serialize, ToSchema)]
pub struct FunnelStep {
    pub step: String,
    pub sessions: i64,
    pub events: i64,
    pub conversion_from_prev: Option<f64>,
}

/// Funnel completo del periodo.
#[derive(Debug, Serialize, ToSchema)]
pub struct FunnelResponse {
    pub steps: Vec<FunnelStep>,
}

/// Una fuente UTM agregada.
#[derive(Debug, Serialize, ToSchema)]
pub struct SourceRow {
    pub source: String,
    pub medium: String,
    pub campaign: String,
    pub sessions: i64,
    pub purchases: i64,
    pub revenue_clp: i64,
}

/// Fuentes del periodo.
#[derive(Debug, Serialize, ToSchema)]
pub struct SourcesResponse {
    pub items: Vec<SourceRow>,
}

/// Foto de los últimos 30 minutos (desde el crudo).
#[derive(Debug, Serialize, ToSchema)]
pub struct RealtimeResponse {
    pub visitors: i64,
    pub sessions: i64,
    pub page_views: i64,
    pub product_views: i64,
    pub purchases: i64,
    pub window_minutes: i64,
    pub as_of: String,
}

fn parse_range(params: &Params) -> AppResult<(String, String)> {
    let now = clock::now_epoch();
    let from_epoch = match params.get("from") {
        Some(text) => clock::parse_rfc3339(text).ok_or_else(|| {
            AppError::validation(vec![FieldError::new(
                "from",
                "invalid_timestamp",
                "from debe ser RFC 3339",
            )])
        })?,
        None => now - 30 * 86_400,
    };
    let to_epoch = match params.get("to") {
        Some(text) => clock::parse_rfc3339(text).ok_or_else(|| {
            AppError::validation(vec![FieldError::new(
                "to",
                "invalid_timestamp",
                "to debe ser RFC 3339",
            )])
        })?,
        None => now,
    };
    if from_epoch > to_epoch {
        return Err(AppError::validation(vec![FieldError::new(
            "from",
            "invalid_range",
            "from debe ser menor o igual que to",
        )]));
    }
    // Intervalo semiabierto [from, to): un "to" exactamente en medianoche
    // local pertenece al día que termina, no al que empieza. Sin esto, un
    // rango que corta en medianoche incluiría el día siguiente entero.
    let last_instant = if to_epoch > from_epoch {
        to_epoch - 1
    } else {
        to_epoch
    };
    Ok((
        rollup::local_day(from_epoch),
        rollup::local_day(last_instant),
    ))
}

fn auth(state: &AppState, headers: &HeaderMap) -> AppResult<()> {
    require_admin(state, headers)
}

/// KPIs totales del periodo (días locales incluidos).
#[utoipa::path(
    get,
    path = "/v1/overview",
    tag = "queries",
    summary = "KPIs del periodo",
    params(
        ("from" = Option<String>, Query, description = "desde (RFC 3339)"),
        ("to" = Option<String>, Query, description = "hasta (RFC 3339)")
    ),
    responses(
        (status = 200, description = "KPIs", body = OverviewResponse),
        (status = 401, description = "token de admin inválido"),
        (status = 422, description = "rango inválido")
    )
)]
pub async fn overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Params>,
) -> Response {
    match overview_inner(&state, &headers, &params).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn overview_inner(
    state: &AppState,
    headers: &HeaderMap,
    params: &Params,
) -> AppResult<OverviewResponse> {
    auth(state, headers)?;
    let (from_day, to_day) = parse_range(params)?;
    let row = state
        .db
        .query(
            "SELECT COALESCE(SUM(sessions),0), COALESCE(SUM(visitors),0), COALESCE(SUM(identified_visitors),0), COALESCE(SUM(page_views),0), COALESCE(SUM(landing_views),0), COALESCE(SUM(list_views),0), COALESCE(SUM(product_views),0), COALESCE(SUM(add_to_cart),0), COALESCE(SUM(checkouts),0), COALESCE(SUM(purchases),0), COALESCE(SUM(revenue_clp),0) FROM metric_daily_overview WHERE day >= ?1 AND day <= ?2",
            vec![
                serde_json::Value::from(from_day.as_str()),
                serde_json::Value::from(to_day.as_str()),
            ],
        )
        .await?
        .one();
    let get = |index: usize| row.as_ref().and_then(|r| r.i64(index).ok()).unwrap_or(0);
    Ok(OverviewResponse {
        sessions: get(0),
        visitors: get(1),
        identified_visitors: get(2),
        page_views: get(3),
        landing_views: get(4),
        list_views: get(5),
        product_views: get(6),
        add_to_cart: get(7),
        checkouts: get(8),
        purchases: get(9),
        revenue_clp: get(10),
    })
}

/// Ranking de productos por la métrica pedida (desempate por product_id).
#[utoipa::path(
    get,
    path = "/v1/products/top",
    tag = "queries",
    summary = "Top de productos del periodo",
    params(
        ("metric" = Option<String>, Query, description = "views|clicks|add_to_cart|purchases"),
        ("from" = Option<String>, Query, description = "desde (RFC 3339)"),
        ("to" = Option<String>, Query, description = "hasta (RFC 3339)"),
        ("limit" = Option<i64>, Query, description = "máx. de filas (def. 10)")
    ),
    responses(
        (status = 200, description = "ranking", body = TopResponse),
        (status = 401, description = "token de admin inválido"),
        (status = 422, description = "métrica o rango inválido")
    )
)]
pub async fn top_products(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Params>,
) -> Response {
    match top_inner(&state, &headers, &params).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn top_inner(
    state: &AppState,
    headers: &HeaderMap,
    params: &Params,
) -> AppResult<TopResponse> {
    auth(state, headers)?;
    let metric = params.get("metric").map(String::as_str).unwrap_or("views");
    let column = match metric {
        "views" => "views",
        "clicks" => "clicks",
        "add_to_cart" => "add_to_cart",
        "purchases" => "purchases",
        _ => {
            return Err(AppError::validation(vec![FieldError::new(
                "metric",
                "invalid_metric",
                "metric debe ser views, clicks, add_to_cart o purchases",
            )]));
        }
    };
    let (from_day, to_day) = parse_range(params)?;
    let limit: i64 = match params.get("limit") {
        Some(text) => text.parse().ok().filter(|v: &i64| *v > 0).ok_or_else(|| {
            AppError::validation(vec![FieldError::new(
                "limit",
                "invalid",
                "limit debe ser un entero positivo",
            )])
        })?,
        None => 10,
    }
    .min(100);
    let sql = format!(
        "SELECT p.product_id, d.name, d.sku, d.category_id, COALESCE(SUM(p.list_impressions),0), COALESCE(SUM(p.clicks),0), COALESCE(SUM(p.views),0), COALESCE(SUM(p.add_to_cart),0), COALESCE(SUM(p.purchases),0), COALESCE(SUM(p.revenue_clp),0) FROM metric_daily_product p LEFT JOIN metric_product_dim d ON d.product_id = p.product_id WHERE p.day >= ?1 AND p.day <= ?2 GROUP BY p.product_id ORDER BY {column} DESC, p.product_id ASC LIMIT ?3"
    );
    let rows = state
        .db
        .query(
            &sql,
            vec![
                serde_json::Value::from(from_day.as_str()),
                serde_json::Value::from(to_day.as_str()),
                serde_json::Value::from(limit),
            ],
        )
        .await?
        .into_rows();
    let total = state
        .db
        .query(
            "SELECT COUNT(DISTINCT product_id) FROM metric_daily_product WHERE day >= ?1 AND day <= ?2",
            vec![
                serde_json::Value::from(from_day.as_str()),
                serde_json::Value::from(to_day.as_str()),
            ],
        )
        .await?
        .one()
        .and_then(|row| row.i64(0).ok())
        .unwrap_or(0);
    let items = rows
        .iter()
        .map(|row| TopProduct {
            product_id: row.i64(0).unwrap_or(0),
            name: row.opt_string(1).ok().flatten(),
            sku: row.opt_string(2).ok().flatten(),
            category_id: row.opt_i64(3).ok().flatten(),
            list_impressions: row.i64(4).unwrap_or(0),
            clicks: row.i64(5).unwrap_or(0),
            views: row.i64(6).unwrap_or(0),
            add_to_cart: row.i64(7).unwrap_or(0),
            purchases: row.i64(8).unwrap_or(0),
            revenue_clp: row.i64(9).unwrap_or(0),
        })
        .collect();
    Ok(TopResponse { items, total })
}

/// Serie diaria de un producto (404 si la dimensión no lo conoce).
#[utoipa::path(
    get,
    path = "/v1/products/{id}/metrics",
    tag = "queries",
    summary = "Serie diaria de un producto",
    params(
        ("id" = i64, Path, description = "product_id"),
        ("from" = Option<String>, Query, description = "desde (RFC 3339)"),
        ("to" = Option<String>, Query, description = "hasta (RFC 3339)")
    ),
    responses(
        (status = 200, description = "serie diaria", body = ProductMetricsResponse),
        (status = 401, description = "token de admin inválido"),
        (status = 404, description = "producto desconocido")
    )
)]
pub async fn product_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Path(product_id): axum::extract::Path<i64>,
    Query(params): Query<Params>,
) -> Response {
    match product_inner(&state, &headers, product_id, &params).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn product_inner(
    state: &AppState,
    headers: &HeaderMap,
    product_id: i64,
    params: &Params,
) -> AppResult<ProductMetricsResponse> {
    auth(state, headers)?;
    let dim = state
        .db
        .query(
            "SELECT name, sku FROM metric_product_dim WHERE product_id = ?1",
            vec![serde_json::Value::from(product_id)],
        )
        .await?
        .one()
        .ok_or_else(AppError::not_found)?;
    let name = dim.opt_string(0).ok().flatten();
    let sku = dim.opt_string(1).ok().flatten();
    let (from_day, to_day) = parse_range(params)?;
    let rows = state
        .db
        .query(
            "SELECT day, list_impressions, clicks, views, add_to_cart, purchases, revenue_clp FROM metric_daily_product WHERE product_id = ?1 AND day >= ?2 AND day <= ?3 ORDER BY day ASC",
            vec![
                serde_json::Value::from(product_id),
                serde_json::Value::from(from_day.as_str()),
                serde_json::Value::from(to_day.as_str()),
            ],
        )
        .await?
        .into_rows();
    let mut by_day: HashMap<String, ProductDay> = HashMap::new();
    for row in &rows {
        let day = row.string(0).unwrap_or_default();
        let views = row.i64(3).unwrap_or(0);
        by_day.insert(
            day.clone(),
            ProductDay {
                day,
                list_impressions: row.i64(1).unwrap_or(0),
                clicks: row.i64(2).unwrap_or(0),
                views,
                product_views: views,
                add_to_cart: row.i64(4).unwrap_or(0),
                purchases: row.i64(5).unwrap_or(0),
                revenue_clp: row.i64(6).unwrap_or(0),
            },
        );
    }
    // Serie continua día a día (rellena con ceros los días sin actividad).
    let mut days = Vec::new();
    if let (Some((from_epoch, _)), Some((to_epoch, _))) =
        (rollup::day_bounds(&from_day), rollup::day_bounds(&to_day))
    {
        let mut day_epoch = from_epoch;
        while day_epoch <= to_epoch {
            let day = rollup::local_day(day_epoch);
            if let Some(entry) = by_day.remove(&day) {
                days.push(entry);
            } else {
                days.push(ProductDay {
                    day,
                    list_impressions: 0,
                    clicks: 0,
                    views: 0,
                    product_views: 0,
                    add_to_cart: 0,
                    purchases: 0,
                    revenue_clp: 0,
                });
            }
            day_epoch += 86_400;
        }
    }
    Ok(ProductMetricsResponse {
        product_id,
        name,
        sku,
        days,
    })
}

/// Funnel por sesión del periodo, con conversión entre pasos.
#[utoipa::path(
    get,
    path = "/v1/funnel",
    tag = "queries",
    summary = "Funnel landing → compra",
    params(
        ("from" = Option<String>, Query, description = "desde (RFC 3339)"),
        ("to" = Option<String>, Query, description = "hasta (RFC 3339)")
    ),
    responses(
        (status = 200, description = "funnel", body = FunnelResponse),
        (status = 401, description = "token de admin inválido"),
        (status = 422, description = "rango inválido")
    )
)]
pub async fn funnel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Params>,
) -> Response {
    match funnel_inner(&state, &headers, &params).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn funnel_inner(
    state: &AppState,
    headers: &HeaderMap,
    params: &Params,
) -> AppResult<FunnelResponse> {
    auth(state, headers)?;
    let (from_day, to_day) = parse_range(params)?;
    let rows = state
        .db
        .query(
            "SELECT step, COALESCE(SUM(sessions),0), COALESCE(SUM(events),0) FROM metric_funnel_daily WHERE day >= ?1 AND day <= ?2 GROUP BY step",
            vec![
                serde_json::Value::from(from_day.as_str()),
                serde_json::Value::from(to_day.as_str()),
            ],
        )
        .await?
        .into_rows();
    let mut by_step: HashMap<String, (i64, i64)> = HashMap::new();
    for row in &rows {
        if let Ok(step) = row.string(0) {
            by_step.insert(step, (row.i64(1).unwrap_or(0), row.i64(2).unwrap_or(0)));
        }
    }
    let mut steps = Vec::new();
    let mut previous: Option<i64> = None;
    for (step, _) in rollup::FUNNEL_STEPS {
        let (sessions, events) = by_step.get(*step).copied().unwrap_or((0, 0));
        let conversion = previous.and_then(|prev| {
            if prev > 0 {
                Some(sessions as f64 / prev as f64)
            } else {
                None
            }
        });
        previous = Some(sessions);
        steps.push(FunnelStep {
            step: (*step).to_owned(),
            sessions,
            events,
            conversion_from_prev: conversion,
        });
    }
    Ok(FunnelResponse { steps })
}

/// Fuentes UTM del periodo (sesiones de la sesión, compras atribuidas).
#[utoipa::path(
    get,
    path = "/v1/sources",
    tag = "queries",
    summary = "Tráfico y compras por fuente UTM",
    params(
        ("from" = Option<String>, Query, description = "desde (RFC 3339)"),
        ("to" = Option<String>, Query, description = "hasta (RFC 3339)")
    ),
    responses(
        (status = 200, description = "fuentes", body = SourcesResponse),
        (status = 401, description = "token de admin inválido"),
        (status = 422, description = "rango inválido")
    )
)]
pub async fn sources(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Params>,
) -> Response {
    match sources_inner(&state, &headers, &params).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn sources_inner(
    state: &AppState,
    headers: &HeaderMap,
    params: &Params,
) -> AppResult<SourcesResponse> {
    auth(state, headers)?;
    let (from_day, to_day) = parse_range(params)?;
    let rows = state
        .db
        .query(
            "SELECT source, medium, campaign, COALESCE(SUM(sessions),0), COALESCE(SUM(purchases),0), COALESCE(SUM(revenue_clp),0) FROM metric_daily_source WHERE day >= ?1 AND day <= ?2 GROUP BY source, medium, campaign ORDER BY SUM(sessions) DESC, source ASC",
            vec![
                serde_json::Value::from(from_day.as_str()),
                serde_json::Value::from(to_day.as_str()),
            ],
        )
        .await?
        .into_rows();
    let items = rows
        .iter()
        .map(|row| SourceRow {
            source: row.string(0).unwrap_or_default(),
            medium: row.string(1).unwrap_or_default(),
            campaign: row.string(2).unwrap_or_default(),
            sessions: row.i64(3).unwrap_or(0),
            purchases: row.i64(4).unwrap_or(0),
            revenue_clp: row.i64(5).unwrap_or(0),
        })
        .collect();
    Ok(SourcesResponse { items })
}

/// Últimos 30 minutos desde el crudo (no espera al rollup diario).
#[utoipa::path(
    get,
    path = "/v1/realtime",
    tag = "queries",
    summary = "Actividad de los últimos 30 minutos",
    responses(
        (status = 200, description = "actividad reciente", body = RealtimeResponse),
        (status = 401, description = "token de admin inválido")
    )
)]
pub async fn realtime(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match realtime_inner(&state, &headers).await {
        Ok(response) => Json(response).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn realtime_inner(state: &AppState, headers: &HeaderMap) -> AppResult<RealtimeResponse> {
    auth(state, headers)?;
    let cutoff = clock::now_epoch() - 1_800;
    let row = state
        .db
        .query(
            "SELECT COUNT(DISTINCT CASE WHEN mi.user_id IS NOT NULL THEN 'u:' || mi.user_id ELSE 'a:' || e.anonymous_id END), COUNT(DISTINCT e.session_id), COALESCE(SUM(e.name = 'page_view'), 0), COALESCE(SUM(e.name = 'view_item'), 0), COALESCE(SUM(e.name = 'purchase'), 0) FROM metric_event e LEFT JOIN metric_identity mi ON mi.anonymous_id = e.anonymous_id WHERE CAST(strftime('%s', e.occurred_at) AS INTEGER) >= ?1",
            vec![serde_json::Value::from(cutoff)],
        )
        .await?
        .one();
    let get = |index: usize| row.as_ref().and_then(|r| r.i64(index).ok()).unwrap_or(0);
    Ok(RealtimeResponse {
        visitors: get(0),
        sessions: get(1),
        page_views: get(2),
        product_views: get(3),
        purchases: get(4),
        window_minutes: 30,
        as_of: clock::now_rfc3339(),
    })
}
