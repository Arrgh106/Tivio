//! Shared parts of the sync-data pages (Nuvio dashboard sections): the
//! profile selector (`?profil=N`, profiles 1–6 of the signed-in account) and
//! the answers for failed Kong calls. Everything here acts on the signed-in
//! account only, with its own access token (spec 7.9).

use std::collections::HashMap;

use axum::extract::{FromRequestParts, Query};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::{Account, layout};
use crate::db::MAX_PROFILES;
use crate::i18n::{Lang, Texts};
use crate::nuvio::{NuvioClient, NuvioError};
use crate::session;

/// The `profil` query parameter: 1 when absent, `400` unless it is 1..=6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileParam(pub i16);

impl<S: Send + Sync> FromRequestParts<S> for ProfileParam {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let bad = || (StatusCode::BAD_REQUEST, "Ungültiges Profil.").into_response();
        let Query(params) = Query::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| bad())?;
        match params.get("profil") {
            None => Ok(ProfileParam(1)),
            Some(value) => value
                .parse::<i16>()
                .ok()
                .filter(|i| (1..=MAX_PROFILES).contains(i))
                .map(ProfileParam)
                .ok_or_else(bad),
        }
    }
}

/// A profile as `sync_pull_profiles` returns it (the fields used here).
#[derive(Debug, Clone, Deserialize)]
struct PulledProfile {
    profile_index: i16,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    avatar_color_hex: Option<String>,
    #[serde(default)]
    uses_primary_addons: Option<bool>,
    #[serde(default)]
    uses_primary_plugins: Option<bool>,
}

/// A profile of the signed-in account.
#[derive(Debug, Clone)]
pub struct SyncProfile {
    pub index: i16,
    /// Display name: the stored one, or "Profil n".
    pub name: String,
    pub color: String,
    pub uses_primary_addons: bool,
    pub uses_primary_plugins: bool,
}

/// The account's profiles through `sync_pull_profiles` (as the Nuvio
/// dashboard loads them), ordered; profile 1 is always there, even without
/// a stored row.
pub async fn load_profiles(
    nuvio: &NuvioClient,
    access_token: &str,
    t: &Texts,
) -> Result<Vec<SyncProfile>, NuvioError> {
    let pulled: Vec<PulledProfile> = nuvio
        .rpc(access_token, "sync_pull_profiles", serde_json::json!({}))
        .await?;
    let mut profiles: Vec<SyncProfile> = pulled
        .into_iter()
        .filter(|p| (1..=MAX_PROFILES).contains(&p.profile_index))
        .map(|p| SyncProfile {
            index: p.profile_index,
            name: p
                .name
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("{} {}", t.profile_fallback, p.profile_index)),
            color: p
                .avatar_color_hex
                .as_deref()
                .and_then(super::profiles::parse_color)
                .unwrap_or_else(|| crate::db::DEFAULT_AVATAR_COLOR.to_owned()),
            // Profile 1 is the primary one; the switch means nothing there.
            uses_primary_addons: p.profile_index > 1 && p.uses_primary_addons == Some(true),
            uses_primary_plugins: p.profile_index > 1 && p.uses_primary_plugins == Some(true),
        })
        .collect();
    profiles.sort_by_key(|p| p.index);
    profiles.dedup_by_key(|p| p.index);
    if profiles.first().is_none_or(|p| p.index != 1) {
        profiles.insert(
            0,
            SyncProfile {
                index: 1,
                name: format!("{} 1", t.profile_fallback),
                color: crate::db::DEFAULT_AVATAR_COLOR.to_owned(),
                uses_primary_addons: false,
                uses_primary_plugins: false,
            },
        );
    }
    Ok(profiles)
}

/// One entry of the profile selector.
pub struct ProfileTab {
    pub href: String,
    pub name: String,
    pub initial: String,
    pub color: String,
    pub active: bool,
}

/// The selector for a page at `base` (e.g. `/manage/addons`).
pub fn tabs(base: &str, profiles: &[SyncProfile], active: i16) -> Vec<ProfileTab> {
    profiles
        .iter()
        .map(|p| ProfileTab {
            href: format!("{base}?profil={}", p.index),
            initial: p
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_default(),
            name: p.name.clone(),
            color: p.color.clone(),
            active: p.index == active,
        })
        .collect()
}

/// `303` to the login page that also removes the session cookie: Kong
/// refused the session's access token, so the session is useless.
pub fn session_rejected() -> Response {
    let mut response = Redirect::to(session::LOGIN_PATH).into_response();
    let cookie = HeaderValue::from_str(&session::clear_cookie()).expect("cookie is ASCII");
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

/// Status and message for a failed Kong call (never the upstream text).
pub fn failure_parts(t: &'static Texts, error: NuvioError) -> (StatusCode, &'static str) {
    match error {
        NuvioError::Forbidden => (StatusCode::FORBIDDEN, t.error_sync_forbidden),
        NuvioError::Rejected(_) => (StatusCode::UNPROCESSABLE_ENTITY, t.error_sync_rejected),
        NuvioError::Unauthorized | NuvioError::Unavailable | NuvioError::Decode => {
            (StatusCode::BAD_GATEWAY, t.error_sync_unavailable)
        }
    }
}

/// The answer when a sync page cannot be shown at all: login on `401`,
/// otherwise the page frame with a friendly message.
pub fn failure(
    lang: Lang,
    account: &Account,
    nav: layout::Nav,
    title: &str,
    error: NuvioError,
) -> Response {
    if error == NuvioError::Unauthorized {
        return session_rejected();
    }
    let t = lang.texts();
    let (status, message) = failure_parts(t, error);
    let body = format!(
        r#"<h1 class="page-title">{}</h1><p role="alert" class="alert-danger mt-6">{}</p>"#,
        escape_html(title),
        escape_html(message)
    );
    (
        status,
        layout::page(lang, title, Some(account.viewer(nav)), body),
    )
        .into_response()
}

/// Minimal HTML escaping for the two texts above (both are ours, but stay safe).
fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
