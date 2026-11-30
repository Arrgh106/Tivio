//! `GET/POST /manage/einrichtung`: creating the Root account with the setup
//! code (see `session::root`).
//!
//! The page exists only while no Root exists; until then the session
//! middleware sends every other page here. The form is reachable without a
//! session, so it checks the request's origin instead of a CSRF token (like
//! login and invitation). Wrong codes are braked per client (a counter over
//! all clients would buy nothing against 160 bits and let strangers lock the
//! operator out); the database lets exactly one of several concurrent setups
//! win. A user session of the browser ends with the setup (also in GoTrue).

use askama::Template;
use axum::Form;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::{layout, login, origin};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::session::{ClientIp, SessionTokens, root};

#[derive(Template)]
#[template(path = "setup.html")]
struct SetupTemplate<'a> {
    t: &'static Texts,
    /// `false`: Root exists already, only the message and a link to the
    /// login page.
    form: bool,
    /// Kept in the field after a failed attempt; code and passwords never are.
    username: &'a str,
    username_min: usize,
    username_max: usize,
    password_min: usize,
    password_max: usize,
    error: Option<&'a str>,
}

fn setup_page(
    lang: Lang,
    status: StatusCode,
    form: bool,
    username: &str,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let body = layout::render(&SetupTemplate {
        t,
        form,
        username,
        username_min: root::USERNAME_MIN,
        username_max: root::USERNAME_MAX,
        password_min: root::PASSWORD_MIN,
        password_max: root::PASSWORD_MAX,
        error,
    });
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        layout::setup_page(lang, t.setup_title, body),
    )
        .into_response()
}

fn already_set_up(lang: Lang) -> Response {
    setup_page(
        lang,
        StatusCode::CONFLICT,
        false,
        "",
        Some(lang.texts().setup_already),
    )
}

fn unavailable(lang: Lang, e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Einrichtung: Datenbank nicht verfügbar");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        lang.texts().login_unavailable,
    )
        .into_response()
}

/// The setup form; `404` once Root exists.
pub async fn form(State(state): State<AppState>, lang: Lang) -> Response {
    match state.root.is_set_up(&state.db).await {
        Ok(false) => setup_page(lang, StatusCode::OK, true, root::DEFAULT_USERNAME, None),
        Ok(true) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => unavailable(lang, e),
    }
}

#[derive(Deserialize)]
pub struct SetupForm {
    #[serde(default)]
    code: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_confirm: String,
}

pub async fn submit(
    State(state): State<AppState>,
    lang: Lang,
    ClientIp(ip): ClientIp,
    SessionTokens(user_tokens): SessionTokens,
    headers: HeaderMap,
    Form(form): Form<SetupForm>,
) -> Response {
    let t = lang.texts();
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Einrichtung von fremder Seite abgewiesen");
        return setup_page(
            lang,
            StatusCode::FORBIDDEN,
            true,
            root::DEFAULT_USERNAME,
            Some(t.request_rejected),
        );
    }
    match state.root.is_set_up(&state.db).await {
        Ok(false) => {}
        Ok(true) => return already_set_up(lang),
        Err(e) => return unavailable(lang, e),
    }
    let username = root::normalize_username(&form.username);
    let invalid = |message| {
        setup_page(
            lang,
            StatusCode::UNPROCESSABLE_ENTITY,
            true,
            &username,
            Some(message),
        )
    };
    if !root::valid_username(&username) {
        return invalid(t.setup_username_invalid);
    }
    if !root::valid_password(&form.password) {
        return invalid(t.setup_password_invalid);
    }
    if form.password != form.password_confirm {
        return invalid(t.error_password_mismatch);
    }
    // Reserve before checking, so parallel guesses cannot pass the brake.
    let Some(attempt) = state
        .root
        .setup_limiter
        .try_begin(ip, root::SETUP_LIMIT_KEY)
    else {
        tracing::info!(%ip, "Einrichtung gebremst");
        return setup_page(
            lang,
            StatusCode::TOO_MANY_REQUESTS,
            true,
            &username,
            Some(t.login_rate_limited),
        );
    };
    if !state.root.check_code(&form.code) {
        // Dropping the reservation counts it as a failed attempt.
        drop(attempt);
        tracing::info!(%ip, "Einrichtung: falscher Einrichtungscode");
        return setup_page(
            lang,
            StatusCode::FORBIDDEN,
            true,
            &username,
            Some(t.setup_code_wrong),
        );
    }
    attempt.succeeded();
    let hash = root::hash_password_async(&form.password).await;
    match root::create(&state.db, &username, &hash).await {
        Ok(true) => {}
        // Another setup won the race.
        Ok(false) => {
            state.root.finish_setup();
            return already_set_up(lang);
        }
        Err(e) => return unavailable(lang, e),
    }
    state.root.finish_setup();
    tracing::info!(%ip, username = %username, "Root-Konto eingerichtet");
    match root::create_session(&state.db).await {
        Ok(token) => login::sign_in_root(&state, &token, user_tokens).await,
        Err(e) => {
            tracing::error!(error = %e, "Root-Sitzung konnte nicht angelegt werden");
            axum::response::Redirect::to(crate::session::LOGIN_PATH).into_response()
        }
    }
}
