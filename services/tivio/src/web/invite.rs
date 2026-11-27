//! `GET/POST /manage/einladung?token=…`: set a password from an invitation
//! or reset link and sign in.
//!
//! Public (no session), so the POST is exempt from the session's CSRF check
//! and checks the request's origin instead. The token is a GoTrue recovery
//! `hashed_token`; it is never logged. Failed attempts are rate-limited with
//! the login limiter under one pseudo-address, which bounds guessing tokens.

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::{OVERVIEW_PATH, layout, origin};
use crate::AppState;
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session::{self, ClientIp, SessionData};

/// Key of the login limiter's e-mail counters for invitation attempts.
const LIMITER_KEY: &str = "invite";
const PASSWORD_MIN_CHARS: usize = 10;
/// GoTrue hashes with bcrypt, which only uses the first 72 bytes.
const PASSWORD_MAX_BYTES: usize = 72;
const TOKEN_MAX_LEN: usize = 256;

#[derive(Template)]
#[template(path = "invite.html")]
struct InviteTemplate<'a> {
    t: &'static Texts,
    /// `None`: the link is unusable, only the message is shown.
    token: Option<&'a str>,
    error: Option<&'a str>,
}

fn invite_page(
    lang: Lang,
    status: StatusCode,
    token: Option<&str>,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let body = layout::render(&InviteTemplate { t, token, error });
    (
        status,
        // The page carries the token: never cache it.
        [(header::CACHE_CONTROL, "no-store")],
        layout::page(lang, t.invite_title, None, body),
    )
        .into_response()
}

fn invalid_link(lang: Lang) -> Response {
    invite_page(
        lang,
        StatusCode::BAD_REQUEST,
        None,
        Some(lang.texts().invite_invalid),
    )
}

/// The token if it has a plausible shape (GoTrue decides whether it is valid).
fn plausible(token: Option<&str>) -> Option<&str> {
    token.map(str::trim).filter(|t| {
        !t.is_empty() && t.len() <= TOKEN_MAX_LEN && t.bytes().all(|b| b.is_ascii_graphic())
    })
}

#[derive(Deserialize)]
pub struct TokenQuery {
    token: Option<String>,
}

pub async fn form(lang: Lang, Query(query): Query<TokenQuery>) -> Response {
    match plausible(query.token.as_deref()) {
        Some(token) => invite_page(lang, StatusCode::OK, Some(token), None),
        None => invalid_link(lang),
    }
}

#[derive(Deserialize)]
pub struct InviteForm {
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_confirm: String,
}

fn check_password(t: &'static Texts, password: &str, confirm: &str) -> Result<(), &'static str> {
    if password.chars().count() < PASSWORD_MIN_CHARS || password.len() > PASSWORD_MAX_BYTES {
        return Err(t.error_password_length);
    }
    if password != confirm {
        return Err(t.error_password_mismatch);
    }
    Ok(())
}

pub async fn submit(
    State(state): State<AppState>,
    lang: Lang,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    Form(form): Form<InviteForm>,
) -> Response {
    let t = lang.texts();
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Einladung von fremder Seite abgewiesen");
        return invite_page(lang, StatusCode::FORBIDDEN, None, Some(t.request_rejected));
    }
    let token = form
        .token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .or(query.token.as_deref());
    let Some(token) = plausible(token) else {
        return invalid_link(lang);
    };
    if let Err(message) = check_password(t, &form.password, &form.password_confirm) {
        return invite_page(
            lang,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(token),
            Some(message),
        );
    }
    // Reserve before asking GoTrue, so parallel guesses cannot pass the limit.
    let Some(attempt) = state.login_limiter.try_begin(ip, LIMITER_KEY) else {
        return invite_page(
            lang,
            StatusCode::TOO_MANY_REQUESTS,
            Some(token),
            Some(t.login_rate_limited),
        );
    };
    let tokens = match state.gotrue.verify_recovery(token).await {
        Ok(tokens) => tokens,
        Err(GoTrueError::Rejected(status)) => {
            // Dropping the reservation counts it as a failed attempt.
            drop(attempt);
            tracing::info!(%ip, %status, "Einladungslink abgelehnt");
            return invalid_link(lang);
        }
        Err(e) => {
            attempt.succeeded();
            tracing::warn!(error = %e, "Einladung: GoTrue nicht verfügbar");
            return invite_page(
                lang,
                StatusCode::SERVICE_UNAVAILABLE,
                Some(token),
                Some(t.login_unavailable),
            );
        }
    };
    // The token was valid (and is used up now).
    attempt.succeeded();
    if let Err(e) = state
        .gotrue
        .set_password(&tokens.access_token, &form.password)
        .await
    {
        tracing::warn!(error = %e, "Einladung: Passwort nicht gesetzt");
        if let Err(e) = state.gotrue.logout(&tokens.access_token).await {
            tracing::info!(error = %e, "Einladung: Sitzung nicht beendet");
        }
        let (status, message) = match e {
            GoTrueError::Rejected(_) => (StatusCode::UNPROCESSABLE_ENTITY, t.invite_rejected),
            _ => (StatusCode::SERVICE_UNAVAILABLE, t.login_unavailable),
        };
        return invite_page(lang, status, None, Some(message));
    }
    let cookie = session::session_cookie(&state.config.secret_key, &SessionData::new(tokens));
    ([(header::SET_COOKIE, cookie)], Redirect::to(OVERVIEW_PATH)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_checked() {
        let t = Lang::De.texts();
        assert!(check_password(t, "zehn-zeich", "zehn-zeich").is_ok());
        assert_eq!(
            check_password(t, "neun-zeic", "neun-zeic"),
            Err(t.error_password_length)
        );
        let long = "x".repeat(73);
        assert_eq!(
            check_password(t, &long, &long),
            Err(t.error_password_length)
        );
        // Ten characters, more bytes: fine.
        assert!(check_password(t, "ääääääääää", "ääääääääää").is_ok());
        assert_eq!(
            check_password(t, "zehn-zeich", "zehn-zeichX"),
            Err(t.error_password_mismatch)
        );
    }

    #[test]
    fn token_shape() {
        assert_eq!(plausible(Some(" abc ")), Some("abc"));
        assert_eq!(plausible(Some("")), None);
        assert_eq!(plausible(Some("a b")), None);
        assert_eq!(plausible(Some(&"a".repeat(257))), None);
        assert_eq!(plausible(None), None);
    }
}
