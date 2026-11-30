//! The account's own settings: `/manage/erweitert` (Nuvio dashboard section
//! "Advanced": delete the account) and `/manage/konto/passwort` (change the
//! password; not in the Nuvio dashboard).
//!
//! Deleting goes through the `delete-account` edge function as the user,
//! like the dashboard (ruling R28); the function deletes the GoTrue user,
//! whose cascade removes the Nuvio and Tivio rows. The last usable admin
//! cannot delete itself (the rule of the admin pages, checked under the same
//! locks). The audit entry is written before the function is called, in a
//! transaction that is committed either way: as is when the account is
//! gone, marked `"failed": true` when it is not.
//!
//! Changing the password checks the current one with a GoTrue password login
//! (rate limited like the login form, per client and e-mail), ends the
//! session that login created and sets the new password with the session's
//! own access token, so the Tivio session stays valid.

use std::collections::HashMap;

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
const PASSWORD_PATH: &str = "/manage/konto/passwort";
/// Longest current password sent to GoTrue for the check.
const CURRENT_PASSWORD_MAX_BYTES: usize = 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(ADVANCED_PATH, get(advanced))
        .route("/manage/erweitert/konto-loeschen", post(delete))
        .route(PASSWORD_PATH, get(password_form).post(change_password))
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
// Advanced: delete the account
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "advanced.html")]
struct AdvancedTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    email: &'a str,
    error: Option<&'a str>,
}

fn advanced_page(
    lang: Lang,
    account: &Account,
    status: StatusCode,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let body = layout::render(&AdvancedTemplate {
        t,
        csrf: &account.csrf,
        email: &account.email,
        error,
    });
    (
        status,
        layout::page(
            lang,
            t.nav_advanced,
            Some(account.viewer(layout::Nav::Advanced)),
            body,
        ),
    )
        .into_response()
}

pub async fn advanced(lang: Lang, account: Account) -> Response {
    advanced_page(lang, &account, StatusCode::OK, None)
}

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
    let refuse = |status, message| advanced_page(lang, account, status, Some(message));
    if !origin::is_same_origin(headers, &state.config.public_url) {
        tracing::info!("Konto löschen von fremder Seite abgewiesen");
        return refuse(StatusCode::FORBIDDEN, t.request_rejected);
    }
    // The account's address; surrounding blanks and ASCII case aside.
    if account.email.is_empty() || !form.email.trim().eq_ignore_ascii_case(&account.email) {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, t.error_delete_email);
    }
    let user = account.actor.user_id;
    let _guard = admin::ADMIN_CHANGES.lock().await;
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    // No row locks in this transaction (only the advisory lock): GoTrue's
    // delete cascades into the tivio tables and would wait for them.
    if let Err(e) = db::lock_admin_changes(&mut tx).await {
        return internal(lang, e);
    }
    match db::ensure_other_admin(&mut tx, user).await {
        Ok(()) => {}
        Err(db::Error::LastAdmin) => {
            drop(tx);
            return refuse(StatusCode::CONFLICT, t.error_delete_last_admin);
        }
        Err(e) => return internal(lang, e),
    }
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

// ---------------------------------------------------------------------------
// Password
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "password.html")]
struct PasswordTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    email: &'a str,
    notice: Option<&'a str>,
    error: Option<&'a str>,
}

fn password_page(
    lang: Lang,
    account: &Account,
    status: StatusCode,
    notice: Option<&str>,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let body = layout::render(&PasswordTemplate {
        t,
        csrf: &account.csrf,
        email: &account.email,
        notice,
        error,
    });
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        layout::page(
            lang,
            t.nav_password,
            Some(account.viewer(layout::Nav::Password)),
            body,
        ),
    )
        .into_response()
}

pub async fn password_form(
    lang: Lang,
    account: Account,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let notice = query
        .contains_key("geaendert")
        .then_some(lang.texts().password_changed);
    password_page(lang, &account, StatusCode::OK, notice, None)
}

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
    let fail = |status, message| password_page(lang, account, status, None, Some(message));
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Passwortänderung von fremder Seite abgewiesen");
        return fail(StatusCode::FORBIDDEN, t.request_rejected);
    }
    // Empty or absurdly long: no GoTrue call, no limiter slot.
    if form.current_password.is_empty() || form.current_password.len() > CURRENT_PASSWORD_MAX_BYTES
    {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_current);
    }
    if let Err(message) = invite::check_password(t, &form.password, &form.password_confirm) {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, message);
    }
    if form.password == form.current_password {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_same);
    }
    if account.email.is_empty() {
        return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_current);
    }
    // Reserve before asking GoTrue, so parallel guesses cannot pass the limit.
    let Some(attempt) = state.login_limiter.try_begin(ip, &account.email) else {
        return fail(StatusCode::TOO_MANY_REQUESTS, t.login_rate_limited);
    };
    match state
        .gotrue
        .password_login(&account.email, &form.current_password)
        .await
    {
        Ok(check) => {
            attempt.succeeded();
            // The check opened a session of its own; it is not needed.
            if let Err(e) = state.gotrue.logout(&check.access_token).await {
                tracing::info!(error = %e, "Passwortprüfung: Sitzung nicht beendet");
            }
        }
        Err(GoTrueError::Rejected(status)) => {
            // Dropping the reservation counts it as a failed attempt.
            drop(attempt);
            tracing::info!(%ip, %status, "Passwortänderung: aktuelles Passwort abgelehnt");
            return fail(StatusCode::UNPROCESSABLE_ENTITY, t.error_password_current);
        }
        Err(e) => {
            attempt.succeeded();
            tracing::warn!(error = %e, "Passwortänderung: GoTrue nicht verfügbar");
            return fail(StatusCode::SERVICE_UNAVAILABLE, t.login_unavailable);
        }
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
        &db::account_audit_target(account.actor.user_id),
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
    Redirect::to("/manage/konto/passwort?geaendert=1").into_response()
}
