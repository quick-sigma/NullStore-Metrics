pub mod clock;
pub mod db;
pub mod domain;
pub mod error;
pub mod limits;
pub mod routes;
pub mod state;

use axum::Router;
use utoipa::{Modify, OpenApi};

/// Construye el router con todas las rutas de la API.
///
/// La base es la instancia rqlite PROPIA de métricas (:4003 por defecto):
/// RQLITE_URL, RQLITE_USER y RQLITE_PASSWORD. Entra en pánico si la
/// configuración es inválida; usa try_app para manejarlo.
pub fn app() -> Router {
    try_app().unwrap_or_else(|error| panic!("{error}"))
}

/// Igual que app, pero propaga el error de configuración de la base.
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
            .is_none_or(|license| license.name.is_empty())
            && openapi.info.license.is_some()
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
        (name = "collect", description = "Ingesta de eventos e identify"),
        (name = "queries", description = "Consulta de agregados y operaciones admin")
    ),
    paths(
        routes::health::health,
        routes::collect::collect,
        routes::collect::beacon,
        routes::identify::identify,
        routes::admin::rollup,
        routes::admin::retention,
        routes::admin::delete_identity,
        routes::admin::sync_products,
        routes::queries::overview,
        routes::queries::top_products,
        routes::queries::product_metrics,
        routes::queries::funnel,
        routes::queries::sources,
        routes::queries::realtime
    ),
    components(schemas(
        routes::health::HealthResponse,
        routes::collect::CollectResponse,
        routes::collect::CollectRequest,
        routes::identify::IdentifyRequest,
        routes::identify::IdentifyResponse,
        routes::admin::RetentionResponse,
        routes::admin::DeleteIdentityRequest,
        routes::admin::SyncProductsRequest,
        routes::admin::SyncProductsResponse,
        domain::rollup::RollupReport,
        routes::queries::OverviewResponse,
        routes::queries::TopResponse,
        routes::queries::TopProduct,
        routes::queries::ProductMetricsResponse,
        routes::queries::ProductDay,
        routes::queries::FunnelResponse,
        routes::queries::FunnelStep,
        routes::queries::SourcesResponse,
        routes::queries::SourceRow,
        routes::queries::RealtimeResponse
    ))
)]
pub struct ApiDoc;
