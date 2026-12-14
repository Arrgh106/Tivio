//! Tivio service: admin web UI under `/manage`, Stremio add-on under `/addon`.

pub mod addon;
pub mod addon_limit;
pub mod addon_rows;
pub mod authz;
pub mod avatars;
pub mod catalog;
pub(crate) mod catalog_list;
pub mod central_collections;
pub mod certifications;
pub mod collections_model;
pub mod config;
pub mod crypto;
pub mod db;
pub(crate) mod flight;
pub mod geo;
pub mod gotrue;
pub mod healthcheck;
pub mod home;
pub mod home_source;
pub mod i18n;
pub mod integrations;
pub mod key_check;
pub mod lists;
pub mod locale;
pub mod mdblist;
pub mod mediathek;
pub mod movie_meta;
pub mod net;
pub mod network_logos;
pub mod providers;
pub mod redact;
pub mod requests;
pub mod series_meta;
pub mod series_meta_tmdb;
pub mod series_order;
pub mod session;
pub mod settings_schema;
pub mod subtitles;
pub mod sync_api;
pub mod tile_image;
pub mod time;
pub mod title_facts;
pub mod tivio_keys;
pub mod tivio_settings;
pub mod tmdb;
pub mod tmdb_discover;
pub mod tmdb_episode_map;
pub mod tvdb;
pub mod tvdb_match;
pub mod web;

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Redirect;
use axum::routing::get;
use axum::{Router, middleware};
use sqlx::PgPool;

use crate::config::Config;
pub use crate::db::UserId;
use crate::gotrue::GoTrue;
use crate::mdblist::Mdblist;
use crate::providers::jellyfin::JellyfinIndexCache;
use crate::providers::plex::PlexIndexCache;
use crate::providers::xtream::XtreamIndexCache;
use crate::session::LoginLimiter;
use crate::session::root::RootState;
use crate::sync_api::SyncClient;
use crate::tmdb::Tmdb;
use crate::tvdb::Tvdb;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub gotrue: GoTrue,
    /// Nuvio sync data through the gateway, with the user's own token.
    pub sync_api: SyncClient,
    pub login_limiter: Arc<LoginLimiter>,
    /// Root account: setup mode, setup code and its brake.
    pub root: Arc<RootState>,
    /// Library indexes and the TMDB client, shared by all add-on requests.
    pub jellyfin_index: Arc<JellyfinIndexCache>,
    pub plex_index: Arc<PlexIndexCache>,
    pub xtream_index: Arc<XtreamIndexCache>,
    /// The film list index of the Mediathek source.
    pub mediathek_index: Arc<mediathek::index::MediathekIndexCache>,
    pub tmdb: Arc<Tmdb>,
    /// Tivio's own TVDB connection (token and episode lists).
    pub tvdb: Arc<Tvdb>,
    /// MDBList, only for the connection test of Root's standard key.
    pub mdblist: Arc<Mdblist>,
    /// Lists kept at MDBList, Trakt and TMDB ([`lists`]).
    pub lists: Arc<lists::Lists>,
    /// Wikidata's SPARQL endpoint, for age ratings ([`title_facts`]).
    pub wikidata: Arc<title_facts::Wikidata>,
    /// The upstream add-on of the subtitles (and its cache).
    pub subtitles: Arc<subtitles::Upstream>,
    /// The avatar catalog (`get_avatar_catalog`), cached.
    pub avatar_catalog: Arc<avatars::CatalogCache>,
    /// Home network detection (private, own public IPs, `TIVIO_HOME_NETWORKS`).
    pub home: Arc<home::HomeNet>,
    /// Country of an address, offline (`TIVIO_GEO_DB`), for geo restrictions.
    pub geo: Arc<geo::CountryLookup>,
    /// Wakes the index warm-up task (see [`AppState::request_index_warm_up`]).
    pub index_warm_up: Arc<tokio::sync::Notify>,
    /// Protection of the request links (autoplay, lock, rate limit).
    pub requests: Arc<requests::Requests>,
    /// TMDB's network list and network details, for the tile logos.
    pub network_logos: Arc<network_logos::NetworkLogos>,
    /// The tile pictures Tivio makes (logo loading, disk cache).
    pub tiles: Arc<tile_image::Tiles>,
    /// Set on shutdown: ends the integrations task
    /// ([`AppState::spawn_integrations`]).
    pub integrations_stop: Arc<tokio::sync::watch::Sender<bool>>,
}

impl AppState {
    pub fn new(config: Config, db: PgPool) -> AppState {
        let gotrue = GoTrue::new(
            &config.gotrue_url,
            &config.anon_key,
            &config.service_role_key,
        );
        let tmdb = Arc::new(Tmdb::new(config.tmdb_api_key.clone()));
        let tvdb = Arc::new(Tvdb::new(
            tvdb::API_BASE.parse().expect("static TVDB URL"),
            net::NetPolicy::Public,
        ));
        let mdblist = Arc::new(Mdblist::new(
            mdblist::API_BASE.parse().expect("static MDBList URL"),
            net::NetPolicy::Public,
        ));
        let sync_api = SyncClient::new(&config.gateway_url, &config.anon_key);
        let root = Arc::new(RootState::new(config.setup_code_file.clone()));
        let home = Arc::new(home::HomeNet::new(config.home_networks.clone()));
        let geo = Arc::new(geo::CountryLookup::open(&config.geo_db));
        let tiles = Arc::new(tile_image::Tiles::standard(
            config
                .tile_cache_dir
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("tivio-tiles")),
        ));
        AppState {
            config: Arc::new(config),
            db,
            gotrue,
            sync_api,
            login_limiter: Arc::new(LoginLimiter::new()),
            root,
            jellyfin_index: Arc::default(),
            plex_index: Arc::default(),
            xtream_index: Arc::default(),
            mediathek_index: Arc::default(),
            tmdb,
            tvdb,
            mdblist,
            lists: Arc::new(lists::Lists::standard()),
            wikidata: Arc::new(title_facts::Wikidata::standard()),
            subtitles: Arc::new(subtitles::Upstream::standard()),
            avatar_catalog: Arc::default(),
            home,
            geo,
            index_warm_up: Arc::default(),
            requests: Arc::default(),
            network_logos: Arc::new(network_logos::NetworkLogos::standard()),
            tiles,
            integrations_stop: Arc::new(tokio::sync::watch::channel(false).0),
        }
    }

    /// Starts the index warm-up task: builds the library indexes of all
    /// assigned sources now and again after every
    /// [`AppState::request_index_warm_up`]. When the assignments cannot be
    /// read (database not ready yet) it tries again after 30 s; a round that
    /// fails in any other way does not end the task.
    pub fn spawn_index_warm_up(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            loop {
                let round = state.clone();
                match tokio::spawn(async move { addon::warm_indexes(&round).await }).await {
                    Ok(Ok(_started)) => state.index_warm_up.notified().await,
                    Ok(Err(e)) => {
                        tracing::warn!(
                            error = %e,
                            "Add-on: Indizes konnten nicht vorab aufgebaut werden; neuer Versuch in 30 s"
                        );
                        tokio::select! {
                            () = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                            () = state.index_warm_up.notified() => {}
                        }
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "Add-on: Vorab-Aufbau der Indizes abgebrochen");
                        state.index_warm_up.notified().await;
                    }
                }
            }
        });
    }

    /// Starts the integrations task: delivers Root's changes now and every
    /// [`integrations::reconcile::INTEGRATIONS_EVERY`]
    /// ([`integrations::reconcile::run_once_at`], with the seasonal
    /// collections active today), so new profiles and device states get
    /// them shortly after the app's first sync. While Tivio's add-on is the
    /// only one, the round also gives every profile without it its row
    /// ([`crate::addon_rows::ensure_all_rows`]). A failed round
    /// is logged (counts and error class only) and the next one tries
    /// again. Ends with [`AppState::stop_integrations`], also in the middle
    /// of a round (what was written and not yet remembered as delivered is
    /// delivered again next time; an equal value is not written twice).
    pub fn spawn_integrations(&self) {
        let state = self.clone();
        let mut stop = self.integrations_stop.subscribe();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(integrations::reconcile::INTEGRATIONS_EVERY);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = ticks.tick() => {}
                    _ = stop.wait_for(|stopped| *stopped) => break,
                }
                let round = integrations::reconcile::run_once_at(
                    &state.db,
                    &state.config.secret_key,
                    central_collections::today(&state),
                    &state.config.public_url,
                );
                let result = tokio::select! {
                    result = round => result,
                    _ = stop.wait_for(|stopped| *stopped) => break,
                };
                // While Tivio's add-on is the only one, every profile has
                // it, also one an app created since the last round.
                match crate::addon_rows::ensure_all_rows(&state.db, &state.config.public_url).await
                {
                    Ok(0) => {}
                    Ok(added) => tracing::info!(added, "Tivio-Add-on für weitere Profile angelegt"),
                    Err(_) => tracing::warn!(
                        error = "database",
                        "Tivio-Add-on: Profile nicht abgleichbar; neuer Versuch in 60 s"
                    ),
                }
                match result {
                    Ok(report) if report == integrations::reconcile::Report::default() => {}
                    Ok(report) => tracing::info!(
                        written = report.written,
                        conflicts = report.conflicts,
                        keys_put = report.keys_put,
                        keys_deleted = report.keys_deleted,
                        collections = report.collections,
                        "Integrationen: Standards verteilt"
                    ),
                    Err(e) => tracing::warn!(
                        error = integrations::reconcile::error_class(&e),
                        "Integrationen: Abgleich fehlgeschlagen; neuer Versuch in 60 s"
                    ),
                }
            }
        });
    }

    /// Ends the integrations task (graceful shutdown).
    pub fn stop_integrations(&self) {
        self.integrations_stop.send_replace(true);
    }

    /// Asks the warm-up task for another round, after a change to
    /// assignments, sources or accesses. Requests during a round add up to
    /// one more round; without the task (tests) nothing happens.
    pub fn request_index_warm_up(&self) {
        self.index_warm_up.notify_one();
    }
}

/// The HTTP application: `/manage/healthz` plus the given `/manage` routes,
/// all behind the session and CSRF middleware, the static UI assets (public,
/// outside the middleware) and the Stremio add-on under `/addon`, which is
/// not behind it either (it is authenticated by the key in its path).
pub fn app(state: AppState, manage: Router<AppState>) -> Router {
    Router::new()
        .route(session::HEALTH_PATH, get(healthz))
        .merge(manage)
        // Inside the session middleware: it needs the authenticated session.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            web::nav_count::middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            session::middleware,
        ))
        .merge(web::static_routes())
        .merge(web::storage_routes())
        .merge(addon::routes())
        .merge(web::public::routes())
        .merge(tile_image::routes())
        // The domain root belongs to Tivio (spec 7.9); Caddy redirects it
        // too, this covers the local mode without Caddy.
        .route("/", get(|| async { Redirect::to(web::OVERVIEW_PATH) }))
        .with_state(state)
}

async fn healthz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match db::ping(&state.db).await {
        Ok(()) => (StatusCode::OK, "ok"),
        Err(e) => {
            tracing::warn!(error = %e, "Datenbank nicht erreichbar");
            (StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
        }
    }
}
