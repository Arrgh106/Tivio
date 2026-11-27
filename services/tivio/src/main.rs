use anyhow::Context;
use axum::Router;
use tivio::config::Config;
use tivio::{AppState, db};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;
    let pool = db::connect(&config.database_url)
        .await
        .context("Datenbankverbindung fehlgeschlagen")?;

    if let Some(email) = &config.bootstrap_admin_email {
        if db::bootstrap_admin(&pool, email)
            .await
            .context("Bootstrap-Admin")?
        {
            tracing::info!("Bootstrap-Admin ist eingetragen");
        } else {
            tracing::warn!("TIVIO_BOOTSTRAP_ADMIN_EMAIL: kein Konto mit dieser Adresse");
        }
    }

    let listen = config.listen;
    let app = tivio::app(AppState::new(config, pool), Router::new());
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("bind {listen}"))?;
    tracing::info!(%listen, "tivio läuft");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
