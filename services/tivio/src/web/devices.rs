//! `/manage/geraete` (Nuvio dashboard section "Devices"): the browsers and
//! Nuvio apps signed in to the account, one sign-out per device and "sign out
//! all other devices".
//!
//! The same interfaces the dashboard uses, with the user's own access token
//! (ruling R28): `list_my_sessions` (the official Nuvio clients, as the
//! dashboard filters them, and Tivio's own, migration 23),
//! `revoke_my_session {p_session_id}` and GoTrue's
//! `POST /logout?scope=others`. `list_my_sessions` marks the session of the
//! calling token (`session_id` claim) as `is_current`. Tivio's own browser
//! session registers itself as "Tivio Web" at login
//! ([`super::browser_device`], one row per browser through its
//! `tivio_device` cookie); a session from before that update (or whose
//! registration failed) is registered here once per page view, then the list
//! is loaded again. `revoke_my_session` refuses the caller's own session:
//! signing that one out is a local GoTrue logout and ends the Tivio session.

use std::collections::HashMap;

use askama::Template;
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::json;

use super::sync::{self, SyncRequest, UserApi};
use super::{Account, layout};
use crate::AppState;
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session;
use crate::sync_api::SyncError;

const PATH: &str = "/manage/geraete";
/// The clients the dashboard shows (`eE` in its bundle), plus Tivio's own
/// browser sessions and the Tivio tvOS app (migration 23).
const APP_CLIENTS: &[&str] = &[
    "Nuvio Web",
    "Nuvio Mobile",
    "Nuvio TV",
    "Nuvio Desktop",
    super::browser_device::CLIENT_NAME,
    "Tivio TV",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page))
        .route("/manage/geraete/abmelden", post(sign_out))
        .route("/manage/geraete/andere-abmelden", post(sign_out_others))
}

/// A row of `list_my_sessions`.
#[derive(Debug, Deserialize)]
struct SessionRow {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    last_active_at: Option<String>,
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    client_version: Option<String>,
    #[serde(default)]
    platform: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    is_current: Option<bool>,
}

fn text(value: &Option<String>) -> &str {
    value.as_deref().map(str::trim).unwrap_or("")
}

struct DeviceView {
    id: String,
    title: String,
    /// App · version · system; may be empty.
    detail: String,
    /// Icon: `tv`, `mobile` or `screen`.
    kind: &'static str,
    last_active: String,
    signed_in: String,
    /// `datetime` of the sign-in (RFC 3339 as stored), empty when unknown.
    signed_in_iso: String,
    current: bool,
    sign_out_label: String,
    sign_out_heading: String,
}

/// Icon of a client (the dashboard's `eS`).
fn kind(client: &str) -> &'static str {
    let client = client.to_lowercase();
    if client.contains("mobile") {
        "mobile"
    } else if client.contains("tv") {
        "tv"
    } else {
        "screen"
    }
}

/// "gerade eben", "vor 5 Minuten" … up to a week, then the date and time
/// in the configured zone (like the dashboard, R40).
fn relative_time(tz: &jiff::tz::TimeZone, lang: Lang, ms: i64, now_ms: i64) -> String {
    let t = lang.texts();
    let ago = (now_ms - ms).max(0) / 1000;
    let n = |one: &str, many: &str, n: i64| {
        if n == 1 {
            one.to_owned()
        } else {
            many.replace("{n}", &n.to_string())
        }
    };
    match ago {
        0..60 => t.time_just_now.to_owned(),
        60..3_600 => n(t.time_minute_ago, t.time_minutes_ago, ago / 60),
        3_600..86_400 => n(t.time_hour_ago, t.time_hours_ago, ago / 3_600),
        86_400..604_800 => n(t.time_day_ago, t.time_days_ago, ago / 86_400),
        _ => crate::time::format_minutes(tz, lang, ms),
    }
}

fn now_ms() -> i64 {
    session::unix_now() * 1000
}

/// The dashboard's device card (`eO`): the device name as title and
/// "app · version · system" below; without a name the app is the title.
fn view(
    state: &AppState,
    lang: Lang,
    row: &SessionRow,
    id: String,
    current: bool,
    now: i64,
) -> DeviceView {
    let t = lang.texts();
    let (client, version, platform, name) = (
        text(&row.client_name),
        text(&row.client_version),
        text(&row.platform),
        text(&row.device_name),
    );
    let version = (!version.is_empty()).then(|| format!("Version {version}"));
    let join = |parts: &[Option<&str>]| -> String {
        parts
            .iter()
            .flatten()
            .filter(|p| !p.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let (title, detail) = if name.is_empty() {
        (
            client.to_owned(),
            join(&[version.as_deref(), Some(platform)]),
        )
    } else {
        (
            name.to_owned(),
            join(&[Some(client), version.as_deref(), Some(platform)]),
        )
    };
    let created = row
        .created_at
        .as_deref()
        .and_then(crate::time::parse_timestamp);
    let active = row
        .last_active_at
        .as_deref()
        .and_then(crate::time::parse_timestamp)
        .or(created);
    let when =
        |ms: Option<i64>, f: &dyn Fn(i64) -> String| ms.map_or(t.devices_unknown.to_owned(), f);
    DeviceView {
        sign_out_label: t.devices_sign_out_label.replace("{name}", &title),
        sign_out_heading: t.devices_sign_out_heading.replace("{name}", &title),
        last_active: t.devices_last_active.replace(
            "{when}",
            &when(active, &|ms| {
                relative_time(&state.config.timezone, lang, ms, now)
            }),
        ),
        signed_in: t.devices_signed_in.replace(
            "{when}",
            &when(created, &|ms| {
                crate::time::format_minutes(&state.config.timezone, lang, ms)
            }),
        ),
        signed_in_iso: if created.is_some() {
            text(&row.created_at).to_owned()
        } else {
            String::new()
        },
        kind: kind(client),
        id,
        title,
        detail,
        current,
    }
}

#[derive(Template)]
#[template(path = "devices.html")]
struct DevicesTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    count: String,
    notice: Option<&'static str>,
    has_current: bool,
    devices: Vec<DeviceView>,
}

/// The session of the request's own access token.
fn own_session(state: &AppState, api: &UserApi<'_>) -> Option<uuid::Uuid> {
    session::access_session_id(&state.config.jwt_secret, &api.access_token())
}

/// The page cannot be shown: login when the session is over (a refused
/// refresh), otherwise the framed message. A gateway `401` after a successful
/// renewal is not a reason to log out (R38).
fn failure(lang: Lang, account: &Account, api: &UserApi<'_>, error: SyncError) -> Response {
    sync::failure(
        lang,
        account,
        layout::Nav::Devices,
        lang.texts().nav_devices,
        api,
        error,
    )
}

pub async fn page(
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    req: SyncRequest,
) -> Response {
    let api = req.api();
    let response = render(&req, &api, &query, &headers).await;
    api.finish(response)
}

async fn list_sessions(api: &UserApi<'_>) -> Result<Vec<SessionRow>, SyncError> {
    Ok(api
        .rpc::<Option<Vec<SessionRow>>>("list_my_sessions", json!({}))
        .await?
        .unwrap_or_default())
}

/// Whether the list shows the session `id` (as one of [`APP_CLIENTS`]).
fn listed(rows: &[SessionRow], id: uuid::Uuid) -> bool {
    rows.iter().any(|row| {
        APP_CLIENTS.contains(&text(&row.client_name))
            && uuid::Uuid::parse_str(text(&row.session_id)).ok() == Some(id)
    })
}

async fn render(
    req: &SyncRequest,
    api: &UserApi<'_>,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Response {
    let (state, lang, account) = (&req.state, req.lang, &req.account);
    let t = lang.texts();
    let mut rows = match list_sessions(api).await {
        Ok(rows) => rows,
        Err(e) => return failure(lang, account, api, e),
    };
    let own = own_session(state, api);
    // A session from before the login registration (or whose registration
    // failed): register it now, once, and load the list again. A new browser
    // id goes to the browser with the page.
    let mut device_cookie = None;
    if let Some(id) = own
        && !listed(&rows, id)
    {
        let browser = super::browser_device::BrowserId::from_headers(headers);
        device_cookie = browser.set_cookie();
        let args =
            super::browser_device::args(&browser, super::browser_device::user_agent(headers));
        if super::browser_device::register(api.rpc(super::browser_device::RPC, args)).await {
            match list_sessions(api).await {
                Ok(again) => rows = again,
                Err(e) => {
                    tracing::warn!(error = %e, "Geräteliste nach dem Nachmelden nicht geladen");
                }
            }
        }
    }
    let now = now_ms();
    let mut devices: Vec<DeviceView> = rows
        .iter()
        .filter(|row| APP_CLIENTS.contains(&text(&row.client_name)))
        .filter_map(|row| {
            let id = uuid::Uuid::parse_str(text(&row.session_id)).ok()?;
            let current = row.is_current == Some(true) || own == Some(id);
            Some(view(state, lang, row, id.to_string(), current, now))
        })
        .collect();
    // The current device first, the rest in the order of the RPC.
    devices.sort_by_key(|d| !d.current);
    let count = if devices.len() == 1 {
        t.devices_count_one.to_owned()
    } else {
        t.devices_count_many
            .replace("{n}", &devices.len().to_string())
    };
    let notice = if query.contains_key("abgemeldet") {
        Some(t.devices_signed_out)
    } else if query.contains_key("schon-abgemeldet") {
        Some(t.devices_already_signed_out)
    } else if query.contains_key("andere-abgemeldet") {
        Some(t.devices_others_signed_out)
    } else {
        None
    };
    let body = layout::render(&DevicesTemplate {
        t,
        csrf: &account.csrf,
        count,
        notice,
        has_current: devices.iter().any(|d| d.current),
        devices,
    });
    let mut response = layout::page(
        lang,
        t.nav_devices,
        Some(account.viewer(layout::Nav::Devices)),
        body,
    )
    .into_response();
    super::browser_device::append_cookie(&mut response, device_cookie);
    response
}

#[derive(Deserialize)]
pub struct SignOutForm {
    #[serde(default)]
    session_id: String,
}

fn error_page(req: &SyncRequest, status: StatusCode, message: &str) -> Response {
    sync::error_page(
        req.lang,
        &req.account,
        layout::Nav::Devices,
        req.lang.texts().nav_devices,
        status,
        message,
    )
}

/// Ends the Tivio session: GoTrue's local logout (best effort, like
/// "Abmelden"), the cookie removed, on to the login page.
async fn end_own_session(state: &AppState, access_token: &str) -> Response {
    if let Err(e) = state.gotrue.logout(access_token).await {
        tracing::info!(error = %e, "Abmeldung bei GoTrue fehlgeschlagen, Cookie wird trotzdem entfernt");
    }
    sync::session_rejected()
}

pub async fn sign_out(req: SyncRequest, Form(form): Form<SignOutForm>) -> Response {
    let api = req.api();
    let response = revoke(&req, &api, &form.session_id).await;
    api.finish(response)
}

async fn revoke(req: &SyncRequest, api: &UserApi<'_>, raw: &str) -> Response {
    let t = req.lang.texts();
    let Ok(id) = uuid::Uuid::parse_str(raw.trim()) else {
        return error_page(req, StatusCode::BAD_REQUEST, t.error_devices_session);
    };
    if own_session(&req.state, api) == Some(id) {
        return end_own_session(&req.state, &api.access_token()).await;
    }
    match api
        .rpc::<Option<bool>>(
            "revoke_my_session",
            json!({ "p_session_id": id.to_string() }),
        )
        .await
    {
        Ok(Some(true)) => Redirect::to("/manage/geraete?abgemeldet=1").into_response(),
        Ok(_) => Redirect::to("/manage/geraete?schon-abgemeldet=1").into_response(),
        Err(SyncError::Unauthorized) if api.session_ended() => sync::session_rejected(),
        Err(e) => {
            let (status, message) = sync::failure_parts(t, e);
            error_page(req, status, message)
        }
    }
}

pub async fn sign_out_others(req: SyncRequest) -> Response {
    let t = req.lang.texts();
    let token = req.session.tokens.access_token.clone();
    match req.state.gotrue.logout_others(&token).await {
        Ok(()) => Redirect::to("/manage/geraete?andere-abgemeldet=1").into_response(),
        // GoTrue no longer knows the session (signed out elsewhere).
        Err(GoTrueError::Rejected(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)) => {
            sync::session_rejected()
        }
        Err(e) => {
            tracing::warn!(error = %e, "Andere Geräte abmelden fehlgeschlagen");
            error_page(&req, StatusCode::BAD_GATEWAY, t.error_devices_sign_out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_activity_is_relative_for_a_week() {
        let tz = crate::time::zone("Europe/Berlin").unwrap();
        let now = 1_795_000_000_000;
        let ago = |secs: i64, lang| relative_time(&tz, lang, now - secs * 1000, now);
        assert_eq!(ago(0, Lang::De), "gerade eben");
        assert_eq!(ago(59, Lang::De), "gerade eben");
        assert_eq!(ago(60, Lang::De), "vor 1 Minute");
        assert_eq!(ago(150, Lang::De), "vor 2 Minuten");
        assert_eq!(ago(3_600, Lang::De), "vor 1 Stunde");
        assert_eq!(ago(5 * 3_600, Lang::En), "5 hours ago");
        assert_eq!(ago(86_400, Lang::De), "vor 1 Tag");
        assert_eq!(ago(6 * 86_400, Lang::De), "vor 6 Tagen");
        // From a week on: date and time in the zone.
        assert_eq!(
            ago(7 * 86_400, Lang::De),
            crate::time::format_minutes(&tz, Lang::De, now - 7 * 86_400_000)
        );
        // Clocks running ahead: not in the future.
        assert_eq!(
            relative_time(&tz, Lang::De, now + 5_000, now),
            "gerade eben"
        );
    }

    #[test]
    fn icons_follow_the_client() {
        assert_eq!(kind("Nuvio TV"), "tv");
        assert_eq!(kind("Nuvio Mobile"), "mobile");
        assert_eq!(kind("Nuvio Web"), "screen");
        assert_eq!(kind("Nuvio Desktop"), "screen");
        assert_eq!(kind("Tivio Web"), "screen");
        assert_eq!(kind("Tivio TV"), "tv");
    }
}
