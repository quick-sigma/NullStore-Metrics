//! Estado compartido: el cliente rqlite y el turno de escritura.
//!
//! El cliente `Db` es el mismo contrato que el del backend del catálogo
//! (HTTP sobre rqlite, Basic Auth, lotes `?transaction`), pero apunta a la
//! instancia PROPIA de métricas (`nullstore-rqlite-metrics`, puerto 4003),
//! nunca a la del catálogo (4001).
//!
//! El semáforo de un permiso serializa las operaciones leer-decidir-escribir
//! del proceso (reserva del lease de rollup, retención en lotes). La
//! unicidad entre réplicas la garantiza la base (`event_id UNIQUE` y el
//! lease con expiración), no el proceso.

use std::{future::Future, sync::Arc};

use tokio::sync::Semaphore;

use crate::{
    db::Db,
    error::{AppError, AppResult},
};

/// Estado que comparten todos los handlers.
#[derive(Clone)]
pub struct AppState {
    /// Cliente HTTP de la base rqlite de métricas.
    pub db: Db,
    /// Peticiones simultáneas admitidas por réplica (resto: 503).
    pub max_in_flight: usize,
    /// Token Bearer de la API de consulta (admin). `None` deshabilita las consultas.
    pub admin_token: Option<String>,
    write_slots: Arc<Semaphore>,
}

impl AppState {
    pub fn new(db: Db, max_in_flight: usize, admin_token: Option<String>) -> Self {
        Self {
            db,
            max_in_flight: max_in_flight.max(1),
            admin_token: admin_token.filter(|token| !token.is_empty()),
            write_slots: Arc::new(Semaphore::new(1)),
        }
    }

    /// Lee `RQLITE_*`, `MAX_IN_FLIGHT` y `METRICS_ADMIN_TOKEN` desde el entorno.
    pub fn try_new() -> Result<Self, String> {
        let max_in_flight = std::env::var("MAX_IN_FLIGHT")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(2000);
        let admin_token = std::env::var("METRICS_ADMIN_TOKEN_FILE")
            .ok()
            .and_then(|path| std::fs::read_to_string(&path).ok())
            .map(|text| text.trim_end_matches(['\n', '\r']).to_owned())
            .or_else(|| std::env::var("METRICS_ADMIN_TOKEN").ok());
        Ok(Self::new(Db::from_env()?, max_in_flight, admin_token))
    }

    /// Ejecuta una operación de escritura en la sección crítica del proceso.
    pub async fn write<T>(&self, work: impl Future<Output = AppResult<T>>) -> AppResult<T> {
        let _permit = self
            .write_slots
            .acquire()
            .await
            .map_err(|_| AppError::internal("el escritor está cerrado"))?;
        work.await
    }
}
