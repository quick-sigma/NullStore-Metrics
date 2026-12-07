//! Pipeline de agregados (F2): sesionización, rollup diario y retención.
//!
//! Diseño incremental por día afectado:
//! - El rollup toma los eventos nuevos (id > cursor), determina los días
//!   locales America/Santiago y productos afectados, y RECONSTRUYE solo
//!   esos días desde el crudo (borrar + insertar). Reprocesar es
//!   idempotente y un evento tardío corrige su propio día.
//! - Las sesiones se reconstruyen por affected session_id desde todos sus
//!   eventos (no por incrementos), así un re-rollup tras un identify
//!   re-atribuye bien.
//! - metric_product_total se reconstruye por producto afectado.
//! - Los días sin eventos nuevos NO se tocan: sus agregados sobreviven a
//!   la purga del crudo (retención de 30 días).
//! - Un lease en metric_rollup_lease garantiza que solo una réplica role
//!   a la vez; el semáforo del AppState serializa dentro del proceso.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    clock,
    db::{Db, Statement},
    error::AppResult,
};

/// Resultado de una corrida de rollup (también la respuesta HTTP 202).
/// Resultado de una corrida de rollup (también la respuesta HTTP 202).
#[derive(Debug, Serialize, ToSchema)]
pub struct RollupReport {
    pub processed_events: i64,
    pub days_rebuilt: i64,
    pub skipped: bool,
}

/// Días de retención del crudo.
pub const RETENTION_DAYS: i64 = 30;

/// Offset UTC de Chile para un instante (aprox. DST: -3h sep-abr, -4h resto).
/// Los días de transición (23/25 h) quedan aproximados a 24 h; es suficiente
/// para los agregados diarios y no afecta a los fixtures de verano.
pub fn santiago_offset(epoch: i64) -> i64 {
    let approx = clock::format_epoch(epoch - 3 * 3_600);
    let month: i64 = approx.get(5..7).and_then(|s| s.parse().ok()).unwrap_or(1);
    if (9..=12).contains(&month) || (1..=3).contains(&month) {
        -3 * 3_600
    } else {
        -4 * 3_600
    }
}

/// Día local (YYYY-MM-DD) de un instante epoch, en America/Santiago.
pub fn local_day(epoch: i64) -> String {
    clock::format_epoch(epoch + santiago_offset(epoch))[..10].to_owned()
}

/// Días desde 1970-01-01 para una fecha civil (algoritmo de Hinnant).
pub fn days_from_civil(mut year: i64, month: i64, day: i64) -> i64 {
    if month <= 2 {
        year -= 1;
    }
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Rango [inicio, fin) en epoch UTC de un día local YYYY-MM-DD.
pub fn day_bounds(day: &str) -> Option<(i64, i64)> {
    let mut parts = day.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let date: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let offset: i64 = if (9..=12).contains(&month) || (1..=3).contains(&month) {
        -3 * 3_600
    } else {
        -4 * 3_600
    };
    let start = days_from_civil(year, month, date) * 86_400 - offset;
    Some((start, start + 86_400))
}

const EPOCH_OF: &str = "CAST(strftime('%s', occurred_at) AS INTEGER)";

async fn get_cursor(db: &Db, name: &str) -> AppResult<i64> {
    let result = db
        .query(
            "SELECT last_event_id FROM metric_rollup_state WHERE name = ?1",
            vec![Value::from(name)],
        )
        .await?;
    Ok(result.one().and_then(|row| row.i64(0).ok()).unwrap_or(0))
}

async fn set_cursor(db: &Db, name: &str, value: i64) -> AppResult<()> {
    db.execute(
        "INSERT INTO metric_rollup_state (name, last_event_id, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET last_event_id = excluded.last_event_id, updated_at = excluded.updated_at",
        vec![
            Value::from(name),
            Value::from(value),
            Value::from(clock::now_rfc3339().as_str()),
        ],
    )
    .await?;
    Ok(())
}

/// Reinicia los cursores: el próximo rollup reprocesa todo el crudo
/// (lo disparan identify y delete-identity, que cambian la atribución).
pub async fn reset_cursors(db: &Db) -> AppResult<()> {
    set_cursor(db, "day", 0).await?;
    set_cursor(db, "session", 0).await?;
    Ok(())
}

async fn acquire_lease(db: &Db, owner: &str) -> AppResult<bool> {
    let now = clock::now_rfc3339();
    let expires = clock::format_epoch(clock::now_epoch() + 120);
    let result = db
        .execute(
            "UPDATE metric_rollup_lease SET owner = ?1, expires_at = ?2 WHERE id = 1 AND (owner = '' OR expires_at = '' OR expires_at < ?3)",
            vec![
                Value::from(owner),
                Value::from(expires.as_str()),
                Value::from(now.as_str()),
            ],
        )
        .await?;
    Ok(result.rows_affected == 1)
}

async fn release_lease(db: &Db, owner: &str) -> AppResult<()> {
    db.execute(
        "UPDATE metric_rollup_lease SET owner = '', expires_at = '' WHERE id = 1 AND owner = ?1",
        vec![Value::from(owner)],
    )
    .await?;
    Ok(())
}

fn opt_value(value: Option<i64>) -> Value {
    value.map_or(Value::Null, Value::from)
}

fn text_value(value: Option<String>) -> Value {
    value.map_or(Value::Null, |s| Value::from(s.as_str()))
}

/// Reconstruye metric_session para una sesión desde TODOS sus eventos.
async fn rebuild_session(db: &Db, session_id: &str) -> AppResult<()> {
    let result = db
        .query(
            "SELECT occurred_at, anonymous_id, page_type, path, device, browser, os, referrer_host, utm_source, utm_medium, utm_campaign FROM metric_event WHERE session_id = ?1 ORDER BY occurred_at ASC, id ASC",
            vec![Value::from(session_id)],
        )
        .await?;
    let rows = result.into_rows();
    if rows.is_empty() {
        db.execute(
            "DELETE FROM metric_session WHERE session_id = ?1",
            vec![Value::from(session_id)],
        )
        .await?;
        return Ok(());
    }
    let first = &rows[0];
    let last = &rows[rows.len() - 1];
    let started_at = first.string(0).unwrap_or_default();
    let last_seen_at = last.string(0).unwrap_or_default();
    let anonymous_id = first.string(1).unwrap_or_default();
    let text_or_none = |index: usize| -> Option<String> {
        first
            .opt_string(index)
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
    };
    let landing_path = text_or_none(3).or_else(|| text_or_none(2));
    let user_id: Option<i64> = db
        .query(
            "SELECT user_id FROM metric_identity WHERE anonymous_id = ?1",
            vec![Value::from(anonymous_id.as_str())],
        )
        .await?
        .one()
        .and_then(|row| row.opt_i64(0).ok())
        .flatten();
    let site_id: i64 = db
        .query(
            "SELECT site_id FROM metric_event WHERE session_id = ?1 LIMIT 1",
            vec![Value::from(session_id)],
        )
        .await?
        .one()
        .and_then(|row| row.i64(0).ok())
        .unwrap_or(0);
    db.batch(vec![
        Statement::new(
            "DELETE FROM metric_session WHERE session_id = ?1",
            vec![Value::from(session_id)],
        ),
        Statement::new(
            "INSERT INTO metric_session (session_id, site_id, anonymous_id, user_id, started_at, last_seen_at, landing_path, referrer_host, utm_source, utm_medium, utm_campaign, device, browser, os, event_count) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            vec![
                Value::from(session_id),
                Value::from(site_id),
                Value::from(anonymous_id.as_str()),
                opt_value(user_id),
                Value::from(started_at.as_str()),
                Value::from(last_seen_at.as_str()),
                text_value(landing_path),
                text_value(text_or_none(7)),
                text_value(text_or_none(8)),
                text_value(text_or_none(9)),
                text_value(text_or_none(10)),
                text_value(text_or_none(4)),
                text_value(text_or_none(5)),
                text_value(text_or_none(6)),
                Value::from(rows.len() as i64),
            ],
        ),
    ])
    .await?;
    Ok(())
}

// list_impressions, clicks, views, add_to_cart, purchases, revenue_clp
type ProductDay = [i64; 6];

/// Pasos canónicos del funnel (nombre expuesto, condición SQL sobre el evento).
pub const FUNNEL_STEPS: &[(&str, &str)] = &[
    ("landing", "name = 'page_view' AND page_type = 'landing'"),
    ("list_view", "name = 'view_item_list'"),
    ("product_view", "name = 'view_item'"),
    ("add_to_cart", "name = 'add_to_cart'"),
    ("checkout", "name = 'begin_checkout'"),
    ("purchase", "name = 'purchase'"),
];

/// Reconstruye TODOS los agregados de un día local desde el crudo.
pub async fn rebuild_day(db: &Db, day: &str) -> AppResult<()> {
    let Some((start, end)) = day_bounds(day) else {
        return Ok(());
    };
    let in_day = format!("{EPOCH_OF} >= ? AND {EPOCH_OF} < ?");
    let mut statements: Vec<Statement> = Vec::new();
    for table in [
        "metric_daily_overview",
        "metric_daily_product",
        "metric_daily_source",
        "metric_funnel_daily",
    ] {
        statements.push(Statement::new(
            format!("DELETE FROM {table} WHERE day = ?1"),
            vec![Value::from(day)],
        ));
    }

    // Overview: índices 0 sessions, 1 visitors, 2 identified, 3 page_views,
    // 4 landing, 5 list, 6 product, 7 add_to_cart, 8 checkouts,
    // 9 purchases, 10 revenue.
    let overview_sql = format!(
        "SELECT COUNT(DISTINCT e.session_id), COUNT(DISTINCT CASE WHEN mi.user_id IS NOT NULL THEN 'u:' || mi.user_id ELSE 'a:' || e.anonymous_id END), COUNT(DISTINCT mi.user_id), COALESCE(SUM(e.name = 'page_view'), 0), COALESCE(SUM(e.name = 'page_view' AND e.page_type = 'landing'), 0), COALESCE(SUM(e.name = 'view_item_list'), 0), COALESCE(SUM(e.name = 'view_item'), 0), COALESCE(SUM(e.name = 'add_to_cart'), 0), COALESCE(SUM(e.name = 'begin_checkout'), 0), COALESCE(SUM(e.name = 'purchase'), 0), COALESCE(SUM(CASE WHEN e.name = 'purchase' THEN CAST(json_extract(e.props, '$.revenue_clp') AS INTEGER) ELSE 0 END), 0) FROM metric_event e LEFT JOIN metric_identity mi ON mi.anonymous_id = e.anonymous_id WHERE {}",
        in_day.replace("occurred_at", "e.occurred_at")
    );
    let overview = db
        .query(&overview_sql, vec![Value::from(start), Value::from(end)])
        .await?
        .one();
    let total_events: i64 = overview
        .as_ref()
        .map(|row| (3..10).map(|i| row.i64(i).unwrap_or(0)).sum())
        .unwrap_or(0);
    if total_events > 0 {
        let row = overview.expect("fila de overview");
        statements.push(Statement::new(
            "INSERT INTO metric_daily_overview (day, sessions, visitors, page_views, landing_views, list_views, product_views, add_to_cart, checkouts, purchases, revenue_clp, identified_visitors) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            vec![
                Value::from(day),
                Value::from(row.i64(0).unwrap_or(0)),
                Value::from(row.i64(1).unwrap_or(0)),
                Value::from(row.i64(3).unwrap_or(0)),
                Value::from(row.i64(4).unwrap_or(0)),
                Value::from(row.i64(5).unwrap_or(0)),
                Value::from(row.i64(6).unwrap_or(0)),
                Value::from(row.i64(7).unwrap_or(0)),
                Value::from(row.i64(8).unwrap_or(0)),
                Value::from(row.i64(9).unwrap_or(0)),
                Value::from(row.i64(10).unwrap_or(0)),
                Value::from(row.i64(2).unwrap_or(0)),
            ],
        ));
    }

    // Funnel por sesión y evento.
    for (step, condition) in FUNNEL_STEPS {
        let sql = format!(
            "SELECT COUNT(DISTINCT session_id), COUNT(*) FROM metric_event WHERE {in_day} AND ({condition})"
        );
        let row = db
            .query(&sql, vec![Value::from(start), Value::from(end)])
            .await?
            .one();
        let (sessions, events) = row
            .map(|row| (row.i64(0).unwrap_or(0), row.i64(1).unwrap_or(0)))
            .unwrap_or((0, 0));
        statements.push(Statement::new(
            "INSERT INTO metric_funnel_daily (day, step, sessions, events) VALUES (?1,?2,?3,?4)",
            vec![
                Value::from(day),
                Value::from(*step),
                Value::from(sessions),
                Value::from(events),
            ],
        ));
    }

    // Producto/día: eventos directos + impresiones de lista (json_each).
    let mut products: BTreeMap<i64, ProductDay> = BTreeMap::new();
    let direct_sql = format!(
        "SELECT product_id, COALESCE(SUM(name = 'select_item'), 0), COALESCE(SUM(name = 'view_item'), 0), COALESCE(SUM(name = 'add_to_cart'), 0), COALESCE(SUM(name = 'purchase'), 0), COALESCE(SUM(CASE WHEN name = 'purchase' THEN CAST(json_extract(props, '$.revenue_clp') AS INTEGER) ELSE 0 END), 0) FROM metric_event WHERE product_id IS NOT NULL AND {in_day} GROUP BY product_id"
    );
    for row in db
        .query(&direct_sql, vec![Value::from(start), Value::from(end)])
        .await?
        .into_rows()
    {
        if let Ok(product_id) = row.i64(0) {
            let entry = products.entry(product_id).or_default();
            entry[1] = row.i64(1).unwrap_or(0);
            entry[2] = row.i64(2).unwrap_or(0);
            entry[3] = row.i64(3).unwrap_or(0);
            entry[4] = row.i64(4).unwrap_or(0);
            entry[5] = row.i64(5).unwrap_or(0);
        }
    }
    let list_sql = format!(
        "SELECT CAST(je.value AS INTEGER), COUNT(*) FROM metric_event e, json_each(e.props, '$.product_ids') je WHERE e.name = 'view_item_list' AND {} GROUP BY 1",
        in_day.replace("occurred_at", "e.occurred_at")
    );
    for row in db
        .query(&list_sql, vec![Value::from(start), Value::from(end)])
        .await?
        .into_rows()
    {
        if let Ok(product_id) = row.i64(0) {
            products.entry(product_id).or_default()[0] = row.i64(1).unwrap_or(0);
        }
    }
    for (product_id, values) in &products {
        statements.push(Statement::new(
            "INSERT INTO metric_daily_product (day, product_id, list_impressions, clicks, views, add_to_cart, purchases, revenue_clp) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            vec![
                Value::from(day),
                Value::from(*product_id),
                Value::from(values[0]),
                Value::from(values[1]),
                Value::from(values[2]),
                Value::from(values[3]),
                Value::from(values[4]),
                Value::from(values[5]),
            ],
        ));
    }

    // Fuentes UTM: sesiones iniciadas ese día + compras atribuidas por sesión.
    let mut sources: BTreeMap<(String, String, String), [i64; 3]> = BTreeMap::new();
    let session_sql = "SELECT COALESCE(utm_source, ''), COALESCE(utm_medium, ''), COALESCE(utm_campaign, ''), COUNT(*) FROM metric_session WHERE CAST(strftime('%s', started_at) AS INTEGER) >= ? AND CAST(strftime('%s', started_at) AS INTEGER) < ? GROUP BY 1, 2, 3".to_string();
    for row in db
        .query(&session_sql, vec![Value::from(start), Value::from(end)])
        .await?
        .into_rows()
    {
        let key = (
            row.string(0).unwrap_or_default(),
            row.string(1).unwrap_or_default(),
            row.string(2).unwrap_or_default(),
        );
        sources.entry(key).or_default()[0] = row.i64(3).unwrap_or(0);
    }
    let purchase_sql = format!(
        "SELECT COALESCE(s.utm_source, ''), COALESCE(s.utm_medium, ''), COALESCE(s.utm_campaign, ''), COUNT(*), COALESCE(SUM(CAST(json_extract(e.props, '$.revenue_clp') AS INTEGER)), 0) FROM metric_event e JOIN metric_session s ON s.session_id = e.session_id WHERE e.name = 'purchase' AND {} GROUP BY 1, 2, 3",
        in_day.replace("occurred_at", "e.occurred_at")
    );
    for row in db
        .query(&purchase_sql, vec![Value::from(start), Value::from(end)])
        .await?
        .into_rows()
    {
        let key = (
            row.string(0).unwrap_or_default(),
            row.string(1).unwrap_or_default(),
            row.string(2).unwrap_or_default(),
        );
        let entry = sources.entry(key).or_default();
        entry[1] = row.i64(3).unwrap_or(0);
        entry[2] = row.i64(4).unwrap_or(0);
    }
    for ((source, medium, campaign), values) in &sources {
        statements.push(Statement::new(
            "INSERT INTO metric_daily_source (day, source, medium, campaign, sessions, purchases, revenue_clp) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            vec![
                Value::from(day),
                Value::from(source.as_str()),
                Value::from(medium.as_str()),
                Value::from(campaign.as_str()),
                Value::from(values[0]),
                Value::from(values[1]),
                Value::from(values[2]),
            ],
        ));
    }

    if !statements.is_empty() {
        db.batch(statements).await?;
    }
    Ok(())
}

/// Reconstruye metric_product_total para un producto desde todo su histórico.
pub async fn rebuild_product_total(db: &Db, product_id: i64) -> AppResult<()> {
    let row = db
        .query(
            "SELECT COALESCE(SUM(name = 'view_item'), 0), COALESCE(SUM(name = 'add_to_cart'), 0), COALESCE(SUM(name = 'purchase'), 0) FROM metric_event WHERE product_id = ?1",
            vec![Value::from(product_id)],
        )
        .await?
        .one();
    let (views, add_to_cart, purchases) = row
        .map(|row| {
            (
                row.i64(0).unwrap_or(0),
                row.i64(1).unwrap_or(0),
                row.i64(2).unwrap_or(0),
            )
        })
        .unwrap_or((0, 0, 0));
    db.batch(vec![
        Statement::new(
            "DELETE FROM metric_product_total WHERE product_id = ?1",
            vec![Value::from(product_id)],
        ),
        Statement::new(
            "INSERT INTO metric_product_total (product_id, views, add_to_cart, purchases, rating_avg, rating_count, updated_at) VALUES (?1,?2,?3,?4,0,0,?5)",
            vec![
                Value::from(product_id),
                Value::from(views),
                Value::from(add_to_cart),
                Value::from(purchases),
                Value::from(clock::now_rfc3339().as_str()),
            ],
        ),
    ])
    .await?;
    Ok(())
}

async fn run_rollup_locked(db: &Db) -> AppResult<RollupReport> {
    // 1) Sesiones afectadas por eventos nuevos.
    let mut session_cursor = get_cursor(db, "session").await?;
    let session_max_start = session_cursor;
    let mut affected_sessions: BTreeSet<String> = BTreeSet::new();
    loop {
        let rows = db
            .query(
                "SELECT id, session_id FROM metric_event WHERE id > ?1 ORDER BY id ASC LIMIT 1000",
                vec![Value::from(session_cursor)],
            )
            .await?
            .into_rows();
        if rows.is_empty() {
            break;
        }
        let mut last_id = session_cursor;
        for row in &rows {
            if let (Ok(id), Ok(session_id)) = (row.i64(0), row.string(1)) {
                affected_sessions.insert(session_id);
                last_id = id;
            }
        }
        session_cursor = last_id;
        if rows.len() < 1000 {
            break;
        }
    }
    for session_id in &affected_sessions {
        rebuild_session(db, session_id).await?;
    }
    if session_cursor != session_max_start {
        set_cursor(db, "session", session_cursor).await?;
    }

    // 2) Días y productos afectados por eventos nuevos.
    let mut day_cursor = get_cursor(db, "day").await?;
    let day_max_start = day_cursor;
    let mut affected_days: BTreeSet<String> = BTreeSet::new();
    let mut affected_products: BTreeSet<i64> = BTreeSet::new();
    let mut processed: i64 = 0;
    loop {
        let rows = db
            .query(
                "SELECT id, occurred_at, product_id FROM metric_event WHERE id > ?1 ORDER BY id ASC LIMIT 1000",
                vec![Value::from(day_cursor)],
            )
            .await?
            .into_rows();
        if rows.is_empty() {
            break;
        }
        let mut last_id = day_cursor;
        for row in &rows {
            if let Ok(id) = row.i64(0) {
                last_id = id;
            }
            if let Ok(occurred_at) = row.string(1)
                && let Some(epoch) = clock::parse_rfc3339(&occurred_at)
            {
                affected_days.insert(local_day(epoch));
            }
            if let Ok(Some(product_id)) = row.opt_i64(2) {
                affected_products.insert(product_id);
            }
            processed += 1;
        }
        day_cursor = last_id;
        if rows.len() < 1000 {
            break;
        }
    }
    for day in &affected_days {
        rebuild_day(db, day).await?;
    }
    for product_id in &affected_products {
        rebuild_product_total(db, *product_id).await?;
    }
    if day_cursor != day_max_start {
        set_cursor(db, "day", day_cursor).await?;
    }

    Ok(RollupReport {
        processed_events: processed,
        days_rebuilt: affected_days.len() as i64,
        skipped: false,
    })
}

/// Rollup completo con lease entre réplicas (idempotente).
pub async fn run_rollup(db: &Db) -> AppResult<RollupReport> {
    let owner = format!("pid{}-{}", std::process::id(), clock::now_epoch());
    if !acquire_lease(db, &owner).await? {
        return Ok(RollupReport {
            processed_events: 0,
            days_rebuilt: 0,
            skipped: true,
        });
    }
    let result = run_rollup_locked(db).await;
    let _ = release_lease(db, &owner).await;
    result
}

/// Purga el crudo más viejo que la retención. Devuelve (eventos, sesiones).
/// Quien llama debe correr el rollup ANTES (para no perder lo no procesado);
/// los agregados diarios no se tocan nunca.
pub async fn purge_retention(db: &Db) -> AppResult<(i64, i64)> {
    let cutoff = clock::now_epoch() - RETENTION_DAYS * 86_400;
    let purged_events = db
        .execute(
            &format!("DELETE FROM metric_event WHERE {EPOCH_OF} < ?1"),
            vec![Value::from(cutoff)],
        )
        .await?
        .rows_affected;
    let purged_sessions = db
        .execute(
            "DELETE FROM metric_session WHERE CAST(strftime('%s', last_seen_at) AS INTEGER) < ?1",
            vec![Value::from(cutoff)],
        )
        .await?
        .rows_affected;
    Ok((purged_events, purged_sessions))
}
