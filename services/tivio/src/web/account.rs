//! The account's own settings on `/manage/erweitert` (Nuvio dashboard
//! section "Advanced"): the sign-in e-mail address, the password and the
//! danger zone (delete the account). The cards for the address and the
//! password unfold their forms (`<details>`, also without script;
//! `?aendern=email|passwort` opens one). The former password page
//! `/manage/konto/passwort` redirects there; its form still posts to it.
//!
//! Changing the address or the password first checks the current password
//! with a GoTrue password login (rate limited like the login form, per
//! client and e-mail) and ends the session that login created.
//!
//! - The address is set through GoTrue's admin API (`PUT
//!   /admin/users/{id}` with `email_confirm: true`): Tivio sends no mail,
//!   so the change applies at once, for the web and the apps. Sessions stay
//!   valid (also this one: the shown address is read from `auth.users` on
//!   every request). An address of another account is refused before
//!   GoTrue is asked; GoTrue's own refusal (422/400) is reported the same
//!   way.
//! - The password is set with the session's own access token, so the Tivio
//!   session stays valid.
//!
//! Deleting goes through the `delete-account` edge function as the user,
//! like the dashboard (ruling R28); the function deletes the GoTrue user,
//! whose cascade removes the Nuvio and Tivio rows. The audit entry is
//! written before the function is called, in a transaction that is committed
//! either way: as is when the account is gone, marked `"failed": true` when
//! it is not.
//!
//! Every change is audited (`account.email_changed`,
//! `account.password_changed`, `account.self_delete`); the entry is
//! committed only once GoTrue made the change.

use std::net::IpAddr;

use askama::Template;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::json;

use super::sync::{self, SyncRequest};
use super::{Account, admin, invite, layout, origin};
use crate::AppState;
use crate::db;
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session::{self, ClientIp};
use crate::sync_api::SyncError;

const ADVANCED_PATH: &str = "/manage/erweitert";
const EMAIL_PATH: &str = "/manage/erweitert/email";
/// The former password page; its form still posts here.
const PASSWORD_PATH: &str = "/manage/konto/passwort";
/// Longest current password sent to GoTrue for the check.
const CURRENT_PASSWORD_MAX_BYTES: usize = 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(ADVANCED_PATH, get(advanced))
        .route(EMAIL_PATH, post(change_email))
        .route("/manage/erweitert/konto-loeschen", post(delete))
        .route(PASSWORD_PATH, get(password_moved).post(change_password))
}

fn internal(lang: Lang, e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Konto: Fehler");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        lang.texts().error_internal,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/// What the page shows besides the account: an open form, its messages,
/// a notice after a change.
#[derive(Default)]
struct PageState<'a> {
    notice: Option<&'a str>,
    /// The e-mail form is unfolded.
    email_open: bool,
    /// The address typed in (shown again after an error).
    new_email: &'a str,
    /// Below „Neue E-Mail“.
    email_error: Option<&'a str>,
    /// Below „Aktuelles Passwort“ of the e-mail form.
    email_password_error: Option<&'a str>,
    /// Neither field's (refused request, rate limit, GoTrue unavailable).
    email_alert: Option<&'a str>,
    /// The password form is unfolded.
    password_open: bool,
    password_error: Option<&'a str>,
    /// Deleting the account failed.
    delete_error: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "advanced.html")]
struct AdvancedTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    email: &'a str,
    email_path: &'static str,
    password_path: &'static str,
    static_prefix: &'static str,
    asset_version: &'static str,
    s: &'a PageState<'a>,
}

fn advanced_page(lang: Lang, account: &Account, status: StatusCode, s: &PageState<'_>) -> Response {
    let t = lang.texts();
    let body = layout::render(&AdvancedTemplate {
        t,
        csrf: &account.csrf,
        email: &account.email,
        email_path: EMAIL_PATH,
        password_path: PASSWORD_PATH,
        static_prefix: super::STATIC_PREFIX,
        asset_version: super::asset_version(),
        s,
    });
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        layout::page(
            lang,
            t.nav_advanced,
            Some(account.viewer(layout::Nav::Advanced)),
            body,
        ),
    )
        .into_response()
}

/// `?aendern=email|passwort` unfolds a form, `?geaendert=email|passwort`
/// reports a change.
#[derive(Deserialize, Default)]
pub struct AdvancedQuery {
    #[serde(default)]
    aendern: Option<String>,
    #[serde(default)]
    geaendert: Option<String>,
}

pub async fn advanced(
    lang: Lang,
    account: Account,
    Query(query): Query<AdvancedQuery>,
) -> Response {
    let t = lang.texts();
    let state = PageState {
        notice: match query.geaendert.as_deref() {
            Some("email") => Some(t.email_changed),
            Some("passwort") => Some(t.password_changed),
            _ => None,
        },
        email_open: query.aendern.as_deref() == Some("email"),
        password_open: query.aendern.as_deref() == Some("passwort"),
        ..PageState::default()
    };
    advanced_page(lang, &account, StatusCode::OK, &state)
}

/// The former password page: its place is the password card now (for
/// signed-in accounts; Root gets `404` as before).
pub async fn password_moved(_account: Account, Query(query): Query<AdvancedQuery>) -> Redirect {
    if query.geaendert.is_some() {
        return Redirect::to("/manage/erweitert?geaendert=passwort#passwort");
    }
    Redirect::to("/manage/erweitert?aendern=passwort#passwort")
}

// ---------------------------------------------------------------------------
// Checking the current password
// ---------------------------------------------------------------------------

/// Why the current password was not confirmed.
enum CheckFailed {
    /// Empty, too long or not accepted by GoTrue.
    Wrong,
    /// Too many attempts.
    Limited,
    /// GoTrue did not answer.
    Unavailable,
}

impl CheckFailed {
    fn response(&self, t: &'static Texts) -> (StatusCode, &'static str) {
        match self {
            CheckFailed::Wrong => (StatusCode::UNPROCESSABLE_ENTITY, t.error_password_current),
            CheckFailed::Limited => (StatusCode::TOO_MANY_REQUESTS, t.login_rate_limited),
            CheckFailed::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, t.login_unavailable),
        }
    }
}

/// Whether the cheap checks would refuse `password` without asking GoTrue
/// (no limiter slot taken).
fn plausible_password(password: &str) -> bool {
    !password.is_empty() && password.len() <= CURRENT_PASSWORD_MAX_BYTES
}

/// Confirms `password` as the current one of `email` with a GoTrue login
/// (rate limited like the login form) and ends the session it opened.
async fn check_current_password(
    state: &AppState,
    ip: IpAddr,
    email: &str,
    password: &str,
) -> Result<(), CheckFailed> {
    if email.is_empty() || !plausible_password(password) {
        return Err(CheckFailed::Wrong);
    }
    // Reserve before asking GoTrue, so parallel guesses cannot pass the limit.
    let Some(attempt) = state.login_limiter.try_begin(ip, email) else {
        return Err(CheckFailed::Limited);
    };
    match state.gotrue.password_login(email, password).await {
        Ok(check) => {
            attempt.succeeded();
            // The check opened a session of its own; it is not needed.
            if let Err(e) = state.gotrue.logout(&check.access_token).await {
                tracing::info!(error = %e, "Passwortprüfung: Sitzung nicht beendet");
            }
            Ok(())
        }
        Err(GoTrueError::Rejected(status)) => {
            // Dropping the reservation counts it as a failed attempt.
            drop(attempt);
            tracing::info!(%ip, %status, "Passwortprüfung: aktuelles Passwort abgelehnt");
            Err(CheckFailed::Wrong)
        }
        Err(e) => {
            attempt.succeeded();
            tracing::warn!(error = %e, "Passwortprüfung: GoTrue nicht verfügbar");
            Err(CheckFailed::Unavailable)
        }
    }
}

// ---------------------------------------------------------------------------
// Sign-in e-mail address
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct EmailForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    current_password: String,
}

/// Whether another account already signs in with `email` (case ignored).
async fn email_taken(state: &AppState, user: db::UserId, email: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM auth.users WHERE lower(email) = lower($1) AND id <> $2)",
    )
    .bind(email)
    .bind(user)
    .fetch_one(&state.db)
    .await
}

pub async fn change_email(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    lang: Lang,
    account: Account,
    Form(form): Form<EmailForm>,
) -> Response {
    let t = lang.texts();
    let new_email = form.email.trim();
    let page = |status, s: PageState<'_>| {
        let s = PageState {
            email_open: true,
            new_email,
            ..s
        };
        advanced_page(lang, &account, status, &s)
    };
    let field = |status, message| {
        page(
            status,
            PageState {
                email_error: Some(message),
                ..PageState::default()
            },
        )
    };
    let alert = |status, message| {
        page(
            status,
            PageState {
                email_alert: Some(message),
                ..PageState::default()
            },
        )
    };
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "E-Mail-Änderung von fremder Seite abgewiesen");
        return alert(StatusCode::FORBIDDEN, t.request_rejected);
    }
    if !admin::valid_email(new_email) {
        return field(StatusCode::UNPROCESSABLE_ENTITY, t.error_account_email);
    }
    if new_email.to_lowercase() == account.email.to_lowercase() {
        return field(StatusCode::UNPROCESSABLE_ENTITY, t.error_email_same);
    }
    if let Err(failed) =
        check_current_password(&state, ip, &account.email, &form.current_password).await
    {
        let (status, message) = failed.response(t);
        return match failed {
            CheckFailed::Wrong => page(
                status,
                PageState {
                    email_password_error: Some(message),
                    ..PageState::default()
                },
            ),
            _ => alert(status, message),
        };
    }
    match email_taken(&state, account.user_id, new_email).await {
        Ok(true) => return field(StatusCode::CONFLICT, t.error_email_taken),
        Ok(false) => {}
        Err(e) => return internal(lang, e),
    }
    // The entry is committed only once GoTrue changed the address.
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &mut *tx,
        &account.actor,
        "account.email_changed",
        &db::account_audit_target(account.user_id),
        json!({ "from": account.email, "to": new_email }),
    )
    .await
    {
        return internal(lang, e);
    }
    match state
        .gotrue
        .admin_set_email(account.user_id, new_email)
        .await
    {
        Ok(()) => {}
        // Taken (a race with the check above) or not accepted.
        Err(GoTrueError::Rejected(status))
            if status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST =>
        {
            tracing::info!(%status, "E-Mail-Änderung: GoTrue lehnt die Adresse ab");
            return field(StatusCode::CONFLICT, t.error_email_rejected);
        }
        Err(e) => {
            tracing::warn!(error = %e, "E-Mail-Änderung: GoTrue nicht verfügbar");
            return alert(StatusCode::SERVICE_UNAVAILABLE, t.login_unavailable);
        }
    }
    if let Err(e) = tx.commit().await {
        tracing::error!(error = %e, "E-Mail geändert, Protokolleintrag fehlgeschlagen");
        return internal(lang, e);
    }
    tracing::info!(user = %account.user_id, "Anmelde-E-Mail geändert");
    Redirect::to("/manage/erweitert?geaendert=email#email").into_response()
}

// ---------------------------------------------------------------------------
// Password
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct PasswordForm {
    #[serde(default)]
    current_password: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_confirm: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    req: SyncRequest,
    Form(form): Form<PasswordForm>,
) -> Response {
    let (lang, account) = (req.lang, &req.account);
    let t = lang.texts();
    let fail = |status, message| {
        let s = PageState {
            password_open: true,
            password_error: Some(message),
            ..PageState::default()
        };
        advanced_page(lang, account, status, &s)
    };
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Passwortänderung von fremder Seite abgewiesen");
        return fail(StatusCode::FORBIDDEN, t.request_rejected);
    }
    // Empty or absurdly long: no GoTrue call, no limiter slot.
    if !plausible_password(&form.current_password) {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_current);
    }
    if let Err(message) = invite::check_password(t, &form.password, &form.password_confirm) {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, message);
    }
    if form.password == form.current_password {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_same);
    }
    if let Err(failed) =
        check_current_password(&state, ip, &account.email, &form.current_password).await
    {
        let (status, message) = failed.response(t);
        return fail(status, message);
    }
    // The entry is committed only once GoTrue changed the password.
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &mut *tx,
        &account.actor,
        "account.password_changed",
        &db::account_audit_target(account.user_id),
        json!({}),
    )
    .await
    {
        return internal(lang, e);
    }
    let token = &req.session.tokens.access_token;
    match state.gotrue.set_password(token, &form.password).await {
        Ok(()) => {}
        Err(GoTrueError::Rejected(StatusCode::UNAUTHORIZED)) => {
            return sync::session_rejected();
        }
        Err(GoTrueError::Rejected(status)) => {
            tracing::info!(%status, "Passwortänderung: neues Passwort abgelehnt");
            return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_rejected);
        }
        Err(e) => {
            tracing::warn!(error = %e, "Passwortänderung: GoTrue nicht verfügbar");
            return fail(StatusCode::SERVICE_UNAVAILABLE, t.login_unavailable);
        }
    }
    if let Err(e) = tx.commit().await {
        tracing::error!(error = %e, "Passwort geändert, Protokolleintrag fehlgeschlagen");
        return internal(lang, e);
    }
    Redirect::to("/manage/erweitert?geaendert=passwort#passwort").into_response()
}

// ---------------------------------------------------------------------------
// Danger zone: delete the account
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "account_deleted.html")]
struct DeletedTemplate {
    t: &'static Texts,
    login_path: &'static str,
}

/// The goodbye page: no sidebar, the session cookie removed, never cached.
fn goodbye(lang: Lang) -> Response {
    let t = lang.texts();
    let body = layout::render(&DeletedTemplate {
        t,
        login_path: session::LOGIN_PATH,
    });
    let mut response = (
        [(header::CACHE_CONTROL, "no-store")],
        layout::page(lang, t.deleted_title, None, body),
    )
        .into_response();
    let cookie = HeaderValue::from_str(&session::clear_cookie()).expect("cookie is ASCII");
    response.headers_mut().append(header::SET_COOKIE, cookie);
    let cookie =
        HeaderValue::from_str(&super::active_profile::clear_cookie()).expect("cookie is ASCII");
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

#[derive(Deserialize)]
pub struct DeleteForm {
    #[serde(default)]
    email: String,
}

pub async fn delete(
    req: SyncRequest,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> Response {
    let api = req.api();
    let response = delete_account(&req, &api, &headers, &form).await;
    api.finish(response)
}

async fn delete_account(
    req: &SyncRequest,
    api: &sync::UserApi<'_>,
    headers: &HeaderMap,
    form: &DeleteForm,
) -> Response {
    let (state, lang, account) = (&req.state, req.lang, &req.account);
    let t = lang.texts();
    let refuse = |status, message| {
        let s = PageState {
            delete_error: Some(message),
            ..PageState::default()
        };
        advanced_page(lang, account, status, &s)
    };
    if !origin::is_same_origin(headers, &state.config.public_url) {
        tracing::info!("Konto löschen von fremder Seite abgewiesen");
        return refuse(StatusCode::FORBIDDEN, t.request_rejected);
    }
    // The account's address; surrounding blanks and ASCII case aside.
    if account.email.is_empty() || !form.email.trim().eq_ignore_ascii_case(&account.email) {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, t.error_delete_email);
    }
    let user = account.user_id;
    // No row locks in this transaction: GoTrue's delete cascades into the
    // tivio tables and would wait for them.
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    // Other accounts' profiles that use this account's sources (through
    // grants) lose them by cascade; their managed add-on rows must follow.
    let foreign = match db::foreign_profiles_of_owner(&mut tx, user).await {
        Ok(foreign) => foreign,
        Err(e) => return internal(lang, e),
    };
    let entry = match db::audit_returning_id(
        &mut tx,
        &account.actor,
        "account.self_delete",
        &db::account_audit_target(user),
        json!({ "email": account.email }),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => return internal(lang, e),
    };
    let result = api
        .function::<serde_json::Value>("delete-account", json!({}))
        .await;
    // A lost answer does not mean the account is still there.
    let deleted = match &result {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(error = %e, %user, "Konto löschen: Edge-Function fehlgeschlagen");
            account_gone(state, user).await
        }
    };
    if !deleted && let Err(e) = db::mark_audit_failed(&mut tx, entry).await {
        return internal(lang, e);
    }
    let committed = tx.commit().await;
    if !deleted {
        if let Err(e) = committed {
            return internal(lang, e);
        }
        return match result {
            Err(SyncError::Unauthorized) if api.session_ended() => sync::session_rejected(),
            _ => refuse(StatusCode::BAD_GATEWAY, t.error_delete_failed),
        };
    }
    if let Err(e) = db::resync_profiles(&state.db, &state.config.public_url, &foreign).await {
        let profiles: Vec<String> = foreign
            .iter()
            .map(|p| format!("{}:{}", p.user_id, p.profile_index))
            .collect();
        tracing::error!(error = %e, %user, ?profiles, "Konto gelöscht, Add-on-Zeilen anderer Konten nicht abgeglichen");
    }
    if let Err(e) = committed {
        tracing::error!(error = %e, %user, "Konto gelöscht, Protokolleintrag fehlgeschlagen");
    }
    tracing::info!(%user, "Konto vom Nutzer gelöscht");
    goodbye(lang)
}

/// Whether `auth.users` no longer has the account.
async fn account_gone(state: &AppState, user: db::UserId) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS (SELECT 1 FROM auth.users WHERE id = $1)")
        .bind(user)
        .fetch_one(&state.db)
        .await
        .unwrap_or(false)
}
