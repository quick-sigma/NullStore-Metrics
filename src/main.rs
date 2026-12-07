use std::time::Duration;

use nullstore_metrics::{ApiDoc, clock, db::Db, domain::rollup, routes, state::AppState};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Modo healthcheck del contenedor: sin shell ni binarios extra.
    if std::env::args().any(|argument| argument == "--healthcheck") {
        return healthcheck().await;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "nullstore_metrics=info".into()),
        )
        .init();

    let state = AppState::try_new()?;
    // Job en background: rollup cada METRICS_ROLLUP_INTERVAL_SECS (def. 60s)
    // y retención cada hora. El lease en la base evita duplicar entre réplicas.
    tokio::spawn(background_rollup(state.db.clone()));

    let router = routes::router(state)
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()));

    let port = std::env::var("PORT").unwrap_or_else(|_| "3200".to_owned());
    let bind = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0".to_owned());
    let addr = format!("{bind}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;

    tracing::info!("escuchando en http://{addr}");
    tracing::info!("Swagger UI disponible en http://{addr}/swagger-ui");

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

/// Rollup periódico + retención horaria (con lease entre réplicas).
async fn background_rollup(db: Db) {
    let interval_secs: u64 = std::env::var("METRICS_ROLLUP_INTERVAL_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(5, 3_600);
    let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
    let mut last_retention: i64 = 0;
    loop {
        ticker.tick().await;
        match rollup::run_rollup(&db).await {
            Ok(report) if report.processed_events > 0 => {
                tracing::info!(
                    processed_events = report.processed_events,
                    days_rebuilt = report.days_rebuilt,
                    "rollup ejecutado"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(error = ?error, "el rollup en background falló"),
        }
        let now = clock::now_epoch();
        if now - last_retention >= 3_600 {
            last_retention = now;
            match rollup::purge_retention(&db).await {
                Ok((events, sessions)) if events > 0 || sessions > 0 => {
                    tracing::info!(
                        purged_events = events,
                        purged_sessions = sessions,
                        "retención ejecutada"
                    );
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(error = ?error, "la retención en background falló"),
            }
        }
    }
}

/// Cierra el servidor con SIGTERM/SIGINT.
///
/// Como PID 1 dentro del contenedor, el proceso ignora SIGTERM si no instala
/// un manejador: sin esto, podman stop espera 10 s y termina con SIGKILL.
async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = interrupt => {}
        _ = terminate => {}
    }
    tracing::info!("cerrando el servidor");
}

/// Comprueba GET /health en el propio proceso y sale con 0 o 1.
async fn healthcheck() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::env::var("PORT").unwrap_or_else(|_| "3200".to_owned());
    let url = format!("http://127.0.0.1:{port}/health");
    let response = reqwest::get(&url).await?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("healthcheck {url}: HTTP {}", response.status()).into())
    }
}
