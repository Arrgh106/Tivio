//! Tivio service: admin web UI under `/manage`, Stremio add-on under `/addon`.

pub mod addon_rows;
pub mod authz;
pub mod config;
pub mod crypto;
pub mod db;
pub mod gotrue;
pub mod providers;
pub mod session;
pub mod tmdb;

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Router, middleware};
use sqlx::PgPool;

use crate::config::Config;
pub use crate::db::UserId;
use crate::gotrue::GoTrue;
use crate::session::LoginLimiter;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub gotrue: GoTrue,
    pub login_limiter: Arc<LoginLimiter>,
}

impl AppState {
    pub fn new(config: Config, db: PgPool) -> AppState {
        let gotrue = GoTrue::new(
            &config.gotrue_url,
            &config.anon_key,
            &config.service_role_key,
        );
        AppState {
            config: Arc::new(config),
            db,
            gotrue,
            login_limiter: Arc::new(LoginLimiter::new()),
        }
    }
}

/// The HTTP application: `/manage/healthz` plus the given `/manage` routes,
/// all behind the session and CSRF middleware.
pub fn app(state: AppState, manage: Router<AppState>) -> Router {
    Router::new()
        .route("/manage/healthz", get(healthz))
        .merge(manage)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            session::middleware,
        ))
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
