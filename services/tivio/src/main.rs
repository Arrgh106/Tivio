use anyhow::{Context, bail};
use tivio::config::Config;
use tivio::session::root;
use tivio::{AppState, db};
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => serve(),
        Some("healthcheck") => healthcheck(),
        Some("root-password") => root_password(std::env::args().skip(2).collect()),
        Some("--version" | "version") => {
            println!("tivio {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => anyhow::bail!(
            "unbekannter Befehl {other:?} (ohne Argument: Dienst starten; healthcheck; root-password [--generate]; --version)"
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

/// `tivio root-password [--generate]`: sets a new Root password and signs
/// Root out everywhere. The password comes from the first line of stdin
/// (never from the command line); with `--generate` a random one is created
/// and printed once on stdout. Needs `DATABASE_URL`; fails while no Root
/// exists.
#[tokio::main(flavor = "current_thread")]
async fn root_password(args: Vec<String>) -> anyhow::Result<()> {
    let generate = match args.as_slice() {
        [] => false,
        [flag] if flag == "--generate" => true,
        _ => bail!(
            "Aufruf: tivio root-password [--generate] (ohne --generate: neues Passwort als erste Zeile auf stdin)"
        ),
    };
    let url = std::env::var("DATABASE_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .context("DATABASE_URL ist nicht gesetzt")?;
    let pool = db::connect(&url)
        .await
        .context("Datenbankverbindung fehlgeschlagen")?;
    if !root::exists(&pool).await? {
        bail!(
            "Es gibt noch kein Root-Konto: zuerst die Einrichtung unter /manage/einrichtung abschließen"
        );
    }
    let password = if generate {
        root::generate_code()
    } else {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("Passwort konnte nicht von stdin gelesen werden")?;
        line.trim_end_matches(['\r', '\n']).to_owned()
    };
    if !root::valid_password(&password) {
        bail!(
            "Das Passwort muss {} bis {} Zeichen lang sein",
            root::PASSWORD_MIN,
            root::PASSWORD_MAX
        );
    }
    let hash = root::hash_password_async(&password).await;
    if !root::reset_password(&pool, &hash).await? {
        bail!(
            "Es gibt noch kein Root-Konto: zuerst die Einrichtung unter /manage/einrichtung abschließen"
        );
    }
    if generate {
        println!("{password}");
    }
    eprintln!(
        "Root-Passwort geändert; alle Root-Sitzungen sind abgemeldet, die Anmeldebremse für Root ist zurückgesetzt."
    );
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

    let listen = config.listen;
    let state = AppState::new(config, pool);
    // Own public IPs (home network): resolved now and every 5 minutes.
    match tivio::home::public_host(&state.config.public_url) {
        Some(host) => state
            .home
            .clone()
            .spawn_refresh(host, std::time::Duration::from_secs(300)),
        None => tracing::warn!(
            "TIVIO_PUBLIC_URL hat keinen Host; die eigene öffentliche Adresse zählt nicht als Heimnetz"
        ),
    }
    // Without Root: setup code into the log and the code file. Not fatal:
    // the database may not be migrated yet (the AIO migrates before the
    // start, but an older schema must not keep the service down); the
    // first request checks again.
    if let Err(e) = root::prepare_setup(&state.root, &state.db).await {
        tracing::warn!(
            error = %e,
            "Root-Konto konnte beim Start nicht geprüft werden; erneute Prüfung bei der ersten Anfrage"
        );
    }
    // A stored Radarr/Sonarr key that no longer opens (changed secret key)
    // marks its service incomplete before the first request. Not fatal,
    // like the Root check above.
    if let Err(e) = db::requests::check_request_keys(
        &state.db,
        &state.config.secret_key,
        &state.config.public_url,
    )
    .await
    {
        // Only the error class, like the other request logs.
        tracing::warn!(
            error = tivio::requests::web::error_class(&e),
            "Anfrage-Dienste konnten beim Start nicht geprüft werden"
        );
    }
    tokio::task::spawn_blocking(root::warm_up).await?;
    // Library indexes of all assigned sources, so the first stream request
    // after the start does not wait for them.
    state.spawn_index_warm_up();
    // Film list of the Mediathek source: only fetched (and kept) while a
    // source of that type exists.
    tokio::spawn(tivio::mediathek::index::run_refresh_loop(
        state.mediathek_index.clone(),
        tivio::mediathek::index::http_client(),
        state.config.mediathek_list_url.clone(),
        {
            let db = state.db.clone();
            let index = state.mediathek_index.clone();
            move || {
                let db = db.clone();
                let index = index.clone();
                Box::pin(async move {
                    match tivio::db::mediathek_source_exists(&db).await {
                        Ok(exists) => exists,
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "Mediathek: Quelle konnte nicht geprüft werden"
                            );
                            // Unknown: a loaded index stays (a "no" would
                            // drop it), none is fetched.
                            index.current().is_some()
                        }
                    }
                })
            }
        },
    ));
    // Root's integration standards for every profile, now and every minute.
    state.spawn_integrations();
    // Catalogs served: their first pages in the background (paced), so the
    // first home screen after the start does not wait for TMDB.
    tokio::spawn(tivio::catalog::warm_up_at_start(state.clone()));
    let requests = state.requests.clone();
    let stopping = state.clone();
    let app = tivio::app(state, tivio::web::routes());
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("bind {listen}"))?;
    tracing::info!(%listen, "tivio läuft");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown().await;
        // Open live status connections would hold the shutdown for minutes.
        requests.live.shutdown();
        stopping.stop_integrations();
    })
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
