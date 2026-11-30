//! `GET/POST /manage/anmelden` and `POST /manage/abmelden`.

use askama::Template;
use axum::Form;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::{OVERVIEW_PATH, layout, origin};
use crate::AppState;
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session::{self, ClientIp, CurrentUser, SessionData, SessionTokens};

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate<'a> {
    t: &'static Texts,
    /// Kept in the field after a failed attempt; the password never is.
    email: &'a str,
    error: Option<&'a str>,
}

fn login_page(lang: Lang, status: StatusCode, email: &str, error: Option<&str>) -> Response {
    let t = lang.texts();
    let body = layout::render(&LoginTemplate { t, email, error });
    (status, layout::page(lang, t.login_title, None, body)).into_response()
}

/// The login form; signed-in accounts go straight to the overview.
pub async fn form(lang: Lang, user: Option<CurrentUser>) -> Response {
    if user.is_some() {
        return Redirect::to(OVERVIEW_PATH).into_response();
    }
    login_page(lang, StatusCode::OK, "", None)
}

#[derive(Deserialize)]
pub struct LoginForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
}

pub async fn submit(
    State(state): State<AppState>,
    lang: Lang,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let t = lang.texts();
    // Login CSRF: a foreign page must not log the browser into another account.
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Anmeldung von fremder Seite abgewiesen");
        return login_page(lang, StatusCode::FORBIDDEN, "", Some(t.request_rejected));
    }
    let email = form.email.trim();
    if email.is_empty() || form.password.is_empty() {
        return login_page(lang, StatusCode::OK, email, Some(t.login_failed));
    }
    // Reserve before asking GoTrue, so parallel guesses cannot pass the limit.
    let Some(attempt) = state.login_limiter.try_begin(ip, email) else {
        return login_page(
            lang,
            StatusCode::TOO_MANY_REQUESTS,
            email,
            Some(t.login_rate_limited),
        );
    };
    match state.gotrue.password_login(email, &form.password).await {
        Ok(tokens) => {
            attempt.succeeded();
            let cookie =
                session::session_cookie(&state.config.secret_key, &SessionData::new(tokens));
            ([(header::SET_COOKIE, cookie)], Redirect::to(OVERVIEW_PATH)).into_response()
        }
        Err(GoTrueError::Rejected(status)) => {
            // Dropping the reservation counts it as a failed attempt.
            drop(attempt);
            tracing::info!(%ip, %status, "Anmeldung abgelehnt");
            login_page(lang, StatusCode::OK, email, Some(t.login_failed))
        }
        Err(e) => {
            // Not the user's fault: give the attempt back.
            attempt.succeeded();
            tracing::warn!(error = %e, "Anmeldung: GoTrue nicht verfügbar");
            login_page(
                lang,
                StatusCode::SERVICE_UNAVAILABLE,
                email,
                Some(t.login_unavailable),
            )
        }
    }
}

/// Ends the session in GoTrue (best effort) and removes the cookie.
pub async fn logout(
    State(state): State<AppState>,
    SessionTokens(tokens): SessionTokens,
) -> Response {
    if let Some(tokens) = tokens
        && let Err(e) = state.gotrue.logout(&tokens.access_token).await
    {
        tracing::info!(error = %e, "Abmeldung bei GoTrue fehlgeschlagen, Cookie wird trotzdem entfernt");
    }
    (
        axum::response::AppendHeaders([
            (header::SET_COOKIE, session::clear_cookie()),
            (header::SET_COOKIE, super::active_profile::clear_cookie()),
        ]),
        Redirect::to(session::LOGIN_PATH),
    )
        .into_response()
}
