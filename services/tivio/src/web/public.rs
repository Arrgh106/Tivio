//! Public addresses the apps link on the public origin (`<backend_url>`,
//! outside `/manage`, no session): `/terms` and `/privacy` lead to the
//! operator's pages (`TIVIO_TERMS_URL`, `TIVIO_PRIVACY_URL`; by default the
//! templates on the documentation site), `/link` and `/tv-login` to the
//! confirmation pages of the sign-in by code ([`super::device_link`]), which
//! live under `/manage` because the session cookie is limited to that path.

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use serde::Deserialize;

use super::device_link::Kind;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/terms", get(terms))
        .route("/privacy", get(privacy))
        .route("/link", get(device_code))
        .route("/tv-login", get(tv_code))
}

/// `302` to `url`, never cached for long (the operator may change it).
fn found(url: &str) -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, url), (header::CACHE_CONTROL, "no-store")],
    )
        .into_response()
}

async fn terms(State(state): State<AppState>) -> Response {
    found(&state.config.terms_url)
}

async fn privacy(State(state): State<AppState>) -> Response {
    found(&state.config.privacy_url)
}

#[derive(Deserialize)]
struct CodeQuery {
    #[serde(default)]
    code: Option<String>,
}

/// `303` to the confirmation page of `kind` under `/manage`, with the code
/// if it has the code's form (anything else is dropped: the page then asks
/// for it).
fn code_page(kind: Kind, query: &CodeQuery) -> Response {
    let code = query.code.as_deref().and_then(|c| kind.normalize(c));
    Redirect::to(&kind.page(code.as_deref())).into_response()
}

/// `/link?code=…`: the mobile app (`start_device_login_session`).
async fn device_code(Query(query): Query<CodeQuery>) -> Response {
    code_page(Kind::Device, &query)
}

/// `/tv-login?code=…`: the TV app (`start_tv_login_session`).
async fn tv_code(Query(query): Query<CodeQuery>) -> Response {
    code_page(Kind::Tv, &query)
}
