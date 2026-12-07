//! Vinculación de identidad (F4): el backend (ya autenticado contra
//! Usuarios) le dice a métricas qué anonymous_id pertenece a qué user_id.
//! El navegador jamás puede llamar esto: exige el token de servicio/admin.
//! Nunca acepta user_id desde el payload de ingesta.

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    clock,
    domain::rollup,
    error::{AppError, AppResult, FieldError},
    routes::admin::require_admin,
    state::AppState,
};

/// Cuerpo de /v1/identify (server-to-server).
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct IdentifyRequest {
    pub anonymous_id: String,
    pub user_id: i64,
}

/// Resultado de la vinculación.
#[derive(Debug, Serialize, ToSchema)]
pub struct IdentifyResponse {
    pub anonymous_id: String,
    pub user_id: i64,
    pub linked: bool,
}

/// Vincula un anonymous_id con un user_id ya validado por el backend.
#[utoipa::path(
    post,
    path = "/v1/identify",
    tag = "collect",
    summary = "Vincular visitante anónimo con usuario (solo backend)",
    request_body = IdentifyRequest,
    responses(
        (status = 200, description = "identidad vinculada", body = IdentifyResponse),
        (status = 401, description = "token de servicio inválido"),
        (status = 409, description = "el anónimo ya está vinculado a otro usuario"),
        (status = 422, description = "cuerpo inválido")
    )
)]
pub async fn identify(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    match identify_inner(&state, &headers, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn identify_inner(state: &AppState, headers: &HeaderMap, body: Bytes) -> AppResult<Response> {
    require_admin(state, headers)?;
    let parsed: Value = serde_json::from_slice(&body).map_err(|_| AppError::bad_request())?;
    let anonymous_id = parsed
        .get("anonymous_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::validation(vec![FieldError::new(
                "anonymous_id",
                "required",
                "anonymous_id es requerido",
            )])
        })?
        .to_owned();
    let user_id = parsed
        .get("user_id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| {
            AppError::validation(vec![FieldError::new(
                "user_id",
                "invalid",
                "user_id debe ser un entero positivo",
            )])
        })?;

    let existing = state
        .db
        .query(
            "SELECT user_id FROM metric_identity WHERE anonymous_id = ?1",
            vec![Value::from(anonymous_id.as_str())],
        )
        .await?
        .one()
        .and_then(|row| row.i64(0).ok());
    if let Some(existing_user) = existing {
        if existing_user == user_id {
            return Ok(Json(IdentifyResponse {
                anonymous_id,
                user_id,
                linked: true,
            })
            .into_response());
        }
        return Err(AppError::conflict(
            "anonymous_id",
            "already_linked",
            "el visitante ya está vinculado a otro usuario",
        ));
    }

    let inserted = state
        .db
        .execute(
            "INSERT INTO metric_identity (anonymous_id, user_id, linked_at) VALUES (?1, ?2, ?3)",
            vec![
                Value::from(anonymous_id.as_str()),
                Value::from(user_id),
                Value::from(clock::now_rfc3339().as_str()),
            ],
        )
        .await;
    match inserted {
        Ok(_) => {}
        Err(error) if error.is_unique() => {
            return Err(AppError::conflict(
                "anonymous_id",
                "already_linked",
                "el visitante ya está vinculado a otro usuario",
            ));
        }
        Err(error) => return Err(error.into()),
    }
    // La atribución de lo ya procesado cambia: reprocesar desde cero.
    rollup::reset_cursors(&state.db).await?;

    Ok(Json(IdentifyResponse {
        anonymous_id,
        user_id,
        linked: true,
    })
    .into_response())
}
