//! `GET/POST /manage/anmelden` and `POST /manage/abmelden`.
//!
//! One login form for both kinds of accounts: an entry with `@` is an
//! e-mail address and goes to GoTrue, one without is the Root user name and
//! is checked against the Root account (`session::root`). Both answer a
//! failure with the same message and share the login brake.
//!
//! `?weiter=` (a hidden field of the form) leads an account back to the
//! confirmation page of a sign-in by code after the login
//! ([`super::device_link::return_target`]; nothing else is accepted).

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::{OVERVIEW_PATH, ROOT_HOME, layout, origin};
use crate::AppState;
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session::{self, ClientIp, CurrentUser, RootSession, SessionData, SessionTokens, root};

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate<'a> {
    t: &'static Texts,
    /// Kept in the field after a failed attempt; the password never is.
    email: &'a str,
    error: Option<&'a str>,
    /// Where a successful login leads (a valid `weiter`), else empty.
    weiter: &'a str,
}

/// Where the login leads back to: a valid `weiter`, else empty.
fn return_to(weiter: &str) -> String {
    super::device_link::return_target(weiter).unwrap_or_default()
}

fn login_page(
    lang: Lang,
    status: StatusCode,
    email: &str,
    error: Option<&str>,
    weiter: &str,
) -> Response {
    let t = lang.texts();
    let body = layout::render(&LoginTemplate {
        t,
        email,
        error,
        weiter,
    });
    (status, layout::page(lang, t.login_title, None, body)).into_response()
}

#[derive(Deserialize)]
pub struct LoginQuery {
    #[serde(default)]
    weiter: String,
}

/// The login form; signed-in accounts go straight to their start page (or
/// back to the page of `weiter`; for Root that page explains that it cannot
/// sign in devices).
pub async fn form(
    lang: Lang,
    root: Option<RootSession>,
    user: Option<CurrentUser>,
    query: Result<Query<LoginQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let weiter = return_to(&query.map(|Query(q)| q.weiter).unwrap_or_default());
    if root.is_some() {
        let target = if weiter.is_empty() {
            ROOT_HOME
        } else {
            &weiter
        };
        return Redirect::to(target).into_response();
    }
    if user.is_some() {
        let target = if weiter.is_empty() {
            OVERVIEW_PATH
        } else {
            &weiter
        };
        return Redirect::to(target).into_response();
    }
    login_page(lang, StatusCode::OK, "", None, &weiter)
}

#[derive(Deserialize)]
pub struct LoginForm {
    /// E-mail address of a user account, or the Root user name.
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    /// See the module text.
    #[serde(default)]
    weiter: String,
}

pub async fn submit(
    State(state): State<AppState>,
    lang: Lang,
    ClientIp(ip): ClientIp,
    SessionTokens(user_tokens): SessionTokens,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let t = lang.texts();
    let weiter = return_to(&form.weiter);
    let weiter = weiter.as_str();
    // Login CSRF: a foreign page must not log the browser into another account.
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Anmeldung von fremder Seite abgewiesen");
        return login_page(
            lang,
            StatusCode::FORBIDDEN,
            "",
            Some(t.request_rejected),
            weiter,
        );
    }
    let email = form.email.trim();
    if email.is_empty() || form.password.is_empty() {
        return login_page(lang, StatusCode::OK, email, Some(t.login_failed), weiter);
    }
    if !email.contains('@') {
        let login = RootLogin {
            name: email,
            password: &form.password,
            user_tokens,
            headers: &headers,
            weiter,
        };
        return root_login(&state, lang, ip, login).await;
    }
    // Reserve before checking, so parallel guesses cannot pass the limit.
    let Some(attempt) = state.login_limiter.try_begin(ip, email) else {
        return login_page(
            lang,
            StatusCode::TOO_MANY_REQUESTS,
            email,
            Some(t.login_rate_limited),
            weiter,
        );
    };
    match state.gotrue.password_login(email, &form.password).await {
        Ok(tokens) => {
            attempt.succeeded();
            // The new session appears as this browser on the devices page.
            let device =
                super::browser_device::register_login(&state, &tokens.access_token, &headers).await;
            // A user session replaces a Root session in this browser.
            root::end_browser_session(&state.db, &headers).await;
            let cookie =
                session::session_cookie(&state.config.secret_key, &SessionData::new(tokens));
            let mut response = (
                AppendHeaders([
                    (header::SET_COOKIE, cookie),
                    (header::SET_COOKIE, root::clear_cookie()),
                ]),
                Redirect::to(if weiter.is_empty() {
                    OVERVIEW_PATH
                } else {
                    weiter
                }),
            )
                .into_response();
            super::browser_device::append_cookie(&mut response, device);
            response
        }
        Err(GoTrueError::Rejected(status)) => {
            // Dropping the reservation counts it as a failed attempt.
            drop(attempt);
            tracing::info!(%ip, %status, "Anmeldung abgelehnt");
            login_page(lang, StatusCode::OK, email, Some(t.login_failed), weiter)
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
                weiter,
            )
        }
    }
}

/// A login with a Root user name.
struct RootLogin<'a> {
    name: &'a str,
    password: &'a str,
    /// The user session of the browser, if any: it ends with the Root login.
    user_tokens: Option<session::Tokens>,
    /// The request's headers: a Root session it carries is replaced.
    headers: &'a HeaderMap,
    /// A valid `weiter` (kept in the form after a failure), else empty.
    weiter: &'a str,
}

/// Login with the Root user name. A wrong name and a wrong password get the
/// same answer as a failed user login, after the same work (see
/// [`root::check_login`]).
///
/// Root has its own brake (`RootState::login_limiter`): per client and per
/// (client, name), but no counter over all clients, so strangers cannot keep
/// the one Root locked out; a password reset clears it. Attempts also count
/// against the client's budget of the user login brake (never refused by
/// the shared overflow of a full table). Against guessing from many clients
/// at once, `RootState::soft_brake` queues the checks (at most 5 s wait)
/// instead of refusing them.
async fn root_login(
    state: &AppState,
    lang: Lang,
    ip: std::net::IpAddr,
    login: RootLogin<'_>,
) -> Response {
    let t = lang.texts();
    let unavailable = || {
        login_page(
            lang,
            StatusCode::SERVICE_UNAVAILABLE,
            login.name,
            Some(t.login_unavailable),
            login.weiter,
        )
    };
    if let Err(e) = state.root.sync_login_brake(&state.db).await {
        tracing::error!(error = %e, "Root-Anmeldung: Datenbank nicht verfügbar");
        return unavailable();
    }
    let limited = || {
        login_page(
            lang,
            StatusCode::TOO_MANY_REQUESTS,
            login.name,
            Some(t.login_rate_limited),
            login.weiter,
        )
    };
    // Reserve before checking, so parallel guesses cannot pass the limit.
    // The client's budget of the user login brake counts too, so Root
    // logins do not give a client a second one.
    let Some(client) = state.login_limiter.try_begin_client(ip) else {
        return limited();
    };
    let Some(attempt) = state.root.login_limiter.try_begin(ip, login.name) else {
        client.succeeded();
        return limited();
    };
    // Many failures from all clients together queue the Root password
    // checks (never refused, at most 5 s, so the operator always gets in).
    // The wait happens before the hashing permit is taken.
    let delay = state.root.soft_brake.reserve();
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let failed = || {
        login_page(
            lang,
            StatusCode::OK,
            login.name,
            Some(t.login_failed),
            login.weiter,
        )
    };
    let marker = match root::check_login(&state.db, login.name, login.password).await {
        Ok(Some(marker)) => {
            attempt.succeeded();
            client.succeeded();
            marker
        }
        Ok(None) => {
            drop(attempt);
            drop(client);
            state.root.soft_brake.failure();
            tracing::info!(%ip, "Anmeldung abgelehnt");
            return failed();
        }
        Err(e) => {
            attempt.succeeded();
            client.succeeded();
            tracing::error!(error = %e, "Root-Anmeldung: Datenbank nicht verfügbar");
            return unavailable();
        }
    };
    let token = match root::create_session_if_unchanged(&state.db, &marker).await {
        Ok(Some(token)) => token,
        // The password was reset while this login was being checked.
        Ok(None) => {
            tracing::info!(%ip, "Root-Anmeldung: Passwort inzwischen geändert");
            return failed();
        }
        Err(e) => {
            tracing::error!(error = %e, "Root-Sitzung konnte nicht angelegt werden");
            return unavailable();
        }
    };
    root::end_browser_session(&state.db, login.headers).await;
    tracing::info!(%ip, "Root angemeldet");
    sign_in_root(state, &token, login.user_tokens).await
}

/// Signs Root in (also after the setup): a user session of the browser ends
/// in GoTrue too (best effort), then [`root_signed_in`].
pub(super) async fn sign_in_root(
    state: &AppState,
    token: &str,
    user_tokens: Option<session::Tokens>,
) -> Response {
    if let Some(tokens) = user_tokens
        && let Err(e) = state.gotrue.logout(&tokens.access_token).await
    {
        tracing::info!(error = %e, "Abmeldung bei GoTrue fehlgeschlagen, Cookie wird trotzdem entfernt");
    }
    root_signed_in(token)
}

/// The answer that signs Root in: Root cookie, user session cookies removed,
/// on to the administration.
fn root_signed_in(token: &str) -> Response {
    (
        AppendHeaders([
            (header::SET_COOKIE, root::cookie(token)),
            (header::SET_COOKIE, session::clear_cookie()),
            (header::SET_COOKIE, super::active_profile::clear_cookie()),
        ]),
        Redirect::to(ROOT_HOME),
    )
        .into_response()
}

#[derive(Deserialize, Default)]
pub struct LogoutForm {
    /// Leads to the login with this `weiter` (Root switching to an account
    /// on the page of a sign-in by code).
    #[serde(default)]
    weiter: String,
}

/// Ends the session (Root: its row; a user: in GoTrue, best effort) and
/// removes the cookies.
pub async fn logout(
    State(state): State<AppState>,
    root: Option<RootSession>,
    SessionTokens(tokens): SessionTokens,
    form: Result<Form<LogoutForm>, axum::extract::rejection::FormRejection>,
) -> Response {
    let weiter = return_to(&form.map(|Form(f)| f.weiter).unwrap_or_default());
    if let Some(root) = root
        && let Err(e) = root.end(&state.db).await
    {
        tracing::warn!(error = %e, "Root-Sitzung konnte nicht beendet werden, Cookie wird trotzdem entfernt");
    }
    if let Some(tokens) = tokens
        && let Err(e) = state.gotrue.logout(&tokens.access_token).await
    {
        tracing::info!(error = %e, "Abmeldung bei GoTrue fehlgeschlagen, Cookie wird trotzdem entfernt");
    }
    (
        AppendHeaders([
            (header::SET_COOKIE, session::clear_cookie()),
            (header::SET_COOKIE, super::active_profile::clear_cookie()),
            (header::SET_COOKIE, root::clear_cookie()),
        ]),
        Redirect::to(&login_path(&weiter)),
    )
        .into_response()
}

/// The login page, leading back to `weiter` (already checked) if not empty.
pub(super) fn login_path(weiter: &str) -> String {
    if weiter.is_empty() {
        return session::LOGIN_PATH.to_owned();
    }
    let encoded: String = form_urlencoded::byte_serialize(weiter.as_bytes()).collect();
    format!("{}?weiter={encoded}", session::LOGIN_PATH)
}
