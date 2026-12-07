use nullstore_metrics::{ApiDoc, try_app};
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

    let router = try_app()?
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

/// Cierra el servidor con SIGTERM/SIGINT.
///
/// Como PID 1 dentro del contenedor, el proceso ignora SIGTERM si no instala
/// un manejador: sin esto, `podman stop` espera 10 s y termina con SIGKILL.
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

/// Comprueba `GET /health` en el propio proceso y sale con 0 o 1.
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
