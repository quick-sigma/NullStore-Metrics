pub mod clock;
pub mod db;
pub mod error;
pub mod limits;
pub mod routes;
pub mod state;

use axum::Router;
use utoipa::{Modify, OpenApi};

/// Construye el router con todas las rutas de la API.
///
/// La base se resuelve desde `RQLITE_URL`, `RQLITE_USER` y
/// `RQLITE_PASSWORD` al construir el router. Entra en pánico si la
/// configuración es inválida; usa [`try_app`] para manejarlo.
///
/// Estado actual (fase inicial): solo `GET /health` y Swagger UI.
/// La ingesta (`/v1/collect`) y la API de consulta llegan en F1–F3
/// (ver issues del repositorio y `docs/adr/0001-*.md`).
pub fn app() -> Router {
    try_app().unwrap_or_else(|error| panic!("{error}"))
}

/// Igual que [`app`], pero propaga el error de configuración de la base.
pub fn try_app() -> Result<Router, String> {
    Ok(routes::router(state::AppState::try_new()?))
}

/// Elimina la licencia vacía que utoipa agrega por defecto.
struct RemoveEmptyLicense;

impl Modify for RemoveEmptyLicense {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if openapi
            .info
            .license
            .as_ref()
            .is_some_and(|license| license.name.is_empty())
        {
            openapi.info.license = None;
        }
    }
}

/// Documento OpenAPI que alimenta Swagger UI.
#[derive(OpenApi)]
#[openapi(
    modifiers(&RemoveEmptyLicense),
    info(
        title = "NullStore Metrics API",
        version = "0.1.0",
        description = "API de métricas de la tienda: ingesta de eventos (landing, listas, clics, fichas, carrito, compras), agregados permanentes y consulta para el dashboard."
    ),
    tags(
        (name = "health", description = "Estado del servicio"),
        (name = "collect", description = "Ingesta de eventos (F1)"),
        (name = "queries", description = "Consulta de agregados para el dashboard (F3)")
    ),
    paths(routes::health::health),
    components(schemas(routes::health::HealthResponse))
)]
pub struct ApiDoc;
