use anyhow::Context;
use tivio::config::Config;
use tivio::db::BootstrapOutcome;
use tivio::{AppState, db};
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => serve(),
        Some("healthcheck") => healthcheck(),
        Some("--version" | "version") => {
            println!("tivio {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => anyhow::bail!(
            "unbekannter Befehl {other:?} (ohne Argument: Dienst starten; healthcheck; --version)"
        ),
    }
}

/// Container health probe (the runtime image has no shell); exit code 1 on
/// any failure.
fn healthcheck() -> anyhow::Result<()> {
    let addr = tivio::healthcheck::probe_addr(tivio::healthcheck::listen_from_env()?);
    if let Err(e) = tivio::healthcheck::check(addr, std::time::Duration::from_secs(3)) {
        eprintln!("unhealthy: {e:#}");
        std::process::exit(1);
    }
    Ok(())
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env()?;
    if config.allow_private_sources {
        tracing::warn!(
            "TIVIO_ALLOW_PRIVATE_SOURCES ist an: Quellen aller Konten dürfen private Adressen erreichen (nur für Tests)"
        );
    }
    let pool = db::connect(&config.database_url)
        .await
        .context("Datenbankverbindung fehlgeschlagen")?;

    if let Some(email) = &config.bootstrap_admin_email {
        match db::bootstrap_admin(&pool, email)
            .await
            .context("Bootstrap-Admin")?
        {
            BootstrapOutcome::Promoted => tracing::info!("Bootstrap-Admin ist eingetragen"),
            BootstrapOutcome::NotFound => {
                tracing::warn!("TIVIO_BOOTSTRAP_ADMIN_EMAIL: kein Konto mit dieser Adresse")
            }
            BootstrapOutcome::Ambiguous => tracing::warn!(
                "TIVIO_BOOTSTRAP_ADMIN_EMAIL: mehrere Konten mit dieser Adresse, niemand wird Admin"
            ),
            BootstrapOutcome::NotEligible => tracing::warn!(
                "TIVIO_BOOTSTRAP_ADMIN_EMAIL: Konto unbestätigt, gelöscht oder gesperrt, wird nicht Admin"
            ),
        }
    }

    let listen = config.listen;
    let app = tivio::app(AppState::new(config, pool), tivio::web::routes());
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("bind {listen}"))?;
    tracing::info!(%listen, "tivio läuft");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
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
