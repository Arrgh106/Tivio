//! Shared parts of the sync-data pages (Nuvio dashboard sections): calls to
//! Gateway on the user's behalf ([`UserApi`]), the profile to show
//! (`?profil=N`, profiles 1–6 of the signed-in account) and the framed error
//! pages, plus the scaffolding every sync page shares ([`SyncRequest`],
//! [`SyncPage`]). Everything here acts on the signed-in account only, with
//! its own access token (spec 7.9).

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{FromRequestParts, Query};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::avatar::Avatar;
use super::nav_count::AddonBadge;
use super::{Account, layout};
use crate::AppState;
use crate::db::MAX_PROFILES;
use crate::i18n::{Lang, Texts};
use crate::session::{self, RefreshError, SessionData};
use crate::sync_api::SyncError;

/// The `profil` query parameter. Without it a page shows the active profile
/// (the account menu's choice, see [`super::active_profile`]); with it, that
/// profile (links and form actions name it explicitly).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileParam {
    Absent,
    /// 1..=6.
    Given(i16),
    /// Not a profile index: the page answers `400` with its frame
    /// (see [`error_page`]).
    Invalid,
}

impl ProfileParam {
    /// The profile to show: the given one, otherwise `active`; `None` for an
    /// invalid parameter.
    pub fn or_active(self, active: i16) -> Option<i16> {
        match self {
            ProfileParam::Absent => Some(active),
            ProfileParam::Given(index) => Some(index),
            ProfileParam::Invalid => None,
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ProfileParam {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Infallible> {
        let Ok(Query(params)) =
            Query::<HashMap<String, String>>::from_request_parts(parts, state).await
        else {
            return Ok(ProfileParam::Invalid);
        };
        Ok(match params.get("profil") {
            None => ProfileParam::Absent,
            Some(value) => value
                .parse::<i16>()
                .ok()
                .filter(|i| (1..=MAX_PROFILES).contains(i))
                .map_or(ProfileParam::Invalid, ProfileParam::Given),
        })
    }
}

/// Gateway calls with the session's access token. A `401` is answered once per
/// request by renewing the session through GoTrue and repeating the call;
/// [`UserApi::finish`] then hands the renewed session to the browser. Only
/// when GoTrue refuses the refresh does the call fail with
/// [`SyncError::Unauthorized`] (→ [`session_rejected`]).
pub struct UserApi<'a> {
    state: &'a AppState,
    session: Mutex<SessionData>,
    refreshed: AtomicBool,
    /// GoTrue refused the refresh: the session is over.
    ended: AtomicBool,
}

impl<'a> UserApi<'a> {
    pub fn new(state: &'a AppState, session: SessionData) -> UserApi<'a> {
        UserApi {
            state,
            session: Mutex::new(session),
            refreshed: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        }
    }

    /// Whether GoTrue refused to renew the session during this request. Only
    /// then is a [`SyncError::Unauthorized`] a reason to log out; a gateway
    /// `401` after a successful renewal is gateway's problem, not the session's.
    pub fn session_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// The current access token (after a renewal here, the new one): for
    /// GoTrue calls on the user's behalf. Never log it.
    pub fn access_token(&self) -> String {
        self.token()
    }

    fn token(&self) -> String {
        self.session
            .lock()
            .expect("session lock")
            .tokens
            .access_token
            .clone()
    }

    async fn call<T, F, Fut>(&self, f: F) -> Result<T, SyncError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, SyncError>>,
    {
        match f(self.token()).await {
            Err(SyncError::Unauthorized) if !self.refreshed.load(Ordering::SeqCst) => {}
            other => return other,
        }
        let current = self.session.lock().expect("session lock").clone();
        match session::refresh_session(self.state, &current).await {
            Ok(renewed) => {
                let token = renewed.tokens.access_token.clone();
                *self.session.lock().expect("session lock") = renewed;
                self.refreshed.store(true, Ordering::SeqCst);
                f(token).await
            }
            Err(RefreshError::Rejected) => {
                self.ended.store(true, Ordering::SeqCst);
                Err(SyncError::Unauthorized)
            }
            Err(RefreshError::Unavailable) => Err(SyncError::Unavailable),
        }
    }

    /// See [`crate::sync_api::SyncClient::rpc`].
    pub async fn rpc<T: DeserializeOwned>(
        &self,
        name: &str,
        args: serde_json::Value,
    ) -> Result<T, SyncError> {
        self.call(|token| {
            let args = args.clone();
            async move { self.state.sync_api.rpc(&token, name, args).await }
        })
        .await
    }

    /// See [`crate::sync_api::SyncClient::select`].
    pub async fn select<T: DeserializeOwned>(
        &self,
        table: &str,
        query: &str,
    ) -> Result<Vec<T>, SyncError> {
        self.call(|token| async move { self.state.sync_api.select(&token, table, query).await })
            .await
    }

    /// See [`crate::sync_api::SyncClient::function`].
    pub async fn function<T: DeserializeOwned>(
        &self,
        name: &str,
        body: serde_json::Value,
    ) -> Result<T, SyncError> {
        self.call(|token| {
            let body = body.clone();
            async move { self.state.sync_api.function(&token, name, body).await }
        })
        .await
    }

    /// See [`crate::sync_api::SyncClient::count`].
    pub async fn count(&self, table: &str, query: &str) -> Result<Option<u64>, SyncError> {
        self.call(|token| async move { self.state.sync_api.count(&token, table, query).await })
            .await
    }

    /// Adds the renewed session cookie to `response` when the session was
    /// refreshed here, unless the response sets the cookie itself (logout).
    pub fn finish(&self, mut response: Response) -> Response {
        if !self.refreshed.load(Ordering::SeqCst) {
            return response;
        }
        let prefix = format!("{}=", session::COOKIE_NAME);
        let sets_own = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|v| v.as_bytes().starts_with(prefix.as_bytes()));
        if !sets_own {
            let data = self.session.lock().expect("session lock").clone();
            let cookie = session::session_cookie(&self.state.config.secret_key, &data);
            let value = HeaderValue::from_str(&cookie).expect("cookie is ASCII");
            response.headers_mut().append(header::SET_COOKIE, value);
        }
        response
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
    #[serde(default)]
    avatar_id: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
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
    pub avatar: super::avatar::Avatar,
}

/// The account's profiles through `sync_pull_profiles` (as the Nuvio
/// dashboard loads them), ordered; profile 1 is always there, even without
/// a stored row. The avatar catalog is only asked for when a profile uses
/// a catalog figure.
pub async fn load_profiles(api: &UserApi<'_>, t: &Texts) -> Result<Vec<SyncProfile>, SyncError> {
    let pulled: Vec<PulledProfile> = api.rpc("sync_pull_profiles", serde_json::json!({})).await?;
    let catalog = if pulled.iter().any(|p| {
        p.avatar_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
    }) {
        crate::avatars::catalog(api.state).await
    } else {
        std::sync::Arc::default()
    };
    let mut profiles: Vec<SyncProfile> = pulled
        .into_iter()
        .filter(|p| (1..=MAX_PROFILES).contains(&p.profile_index))
        .map(|p| {
            let name = p
                .name
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("{} {}", t.profile_fallback, p.profile_index));
            let color = p
                .avatar_color_hex
                .as_deref()
                .and_then(super::profiles::parse_color)
                .unwrap_or_else(|| crate::db::DEFAULT_AVATAR_COLOR.to_owned());
            SyncProfile {
                index: p.profile_index,
                avatar: Avatar::new(
                    &name,
                    &color,
                    p.avatar_id.as_deref(),
                    p.avatar_url.as_deref(),
                    &catalog,
                ),
                name,
                color,
                // Profile 1 is the primary one; the switch means nothing there.
                uses_primary_addons: p.profile_index > 1 && p.uses_primary_addons == Some(true),
                uses_primary_plugins: p.profile_index > 1 && p.uses_primary_plugins == Some(true),
            }
        })
        .collect();
    profiles.sort_by_key(|p| p.index);
    profiles.dedup_by_key(|p| p.index);
    if profiles.first().is_none_or(|p| p.index != 1) {
        let name = format!("{} 1", t.profile_fallback);
        profiles.insert(
            0,
            SyncProfile {
                index: 1,
                avatar: Avatar::new(&name, "", None, None, &catalog),
                name,
                color: crate::db::DEFAULT_AVATAR_COLOR.to_owned(),
                uses_primary_addons: false,
                uses_primary_plugins: false,
            },
        );
    }
    Ok(profiles)
}

/// `303` to the login page that also removes the session cookie: the
/// session can no longer be renewed, so it is useless.
pub fn session_rejected() -> Response {
    let mut response = Redirect::to(session::LOGIN_PATH).into_response();
    let cookie = HeaderValue::from_str(&session::clear_cookie()).expect("cookie is ASCII");
    response.headers_mut().append(header::SET_COOKIE, cookie);
    let cookie =
        HeaderValue::from_str(&super::active_profile::clear_cookie()).expect("cookie is ASCII");
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

/// Status and message for a failed gateway call (never the upstream text).
pub fn failure_parts(t: &'static Texts, error: SyncError) -> (StatusCode, &'static str) {
    match error {
        SyncError::Forbidden => (StatusCode::FORBIDDEN, t.error_sync_forbidden),
        SyncError::Rejected(_) => (StatusCode::UNPROCESSABLE_ENTITY, t.error_sync_rejected),
        SyncError::Unauthorized | SyncError::Unavailable | SyncError::Decode => {
            (StatusCode::BAD_GATEWAY, t.error_sync_unavailable)
        }
    }
}

/// The page frame with a heading and a friendly message.
pub fn error_page(
    lang: Lang,
    account: &Account,
    nav: layout::Nav,
    title: &str,
    status: StatusCode,
    message: &str,
) -> Response {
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

/// The answer when a sync page cannot be shown at all: login when the
/// session is over (GoTrue refused the refresh, see
/// [`UserApi::session_ended`]), otherwise the framed page with a friendly
/// message. A gateway `401` after a successful renewal keeps the session (R38).
pub fn failure(
    lang: Lang,
    account: &Account,
    nav: layout::Nav,
    title: &str,
    api: &UserApi<'_>,
    error: SyncError,
) -> Response {
    if error == SyncError::Unauthorized && api.session_ended() {
        return session_rejected();
    }
    let (status, message) = failure_parts(lang.texts(), error);
    error_page(lang, account, nav, title, status, message)
}

/// What every sync page request extracts: the account, its session for
/// Gateway and the profile to show (`?profil=N`, otherwise the active one).
pub struct SyncRequest {
    pub state: AppState,
    pub lang: Lang,
    pub account: Account,
    pub session: SessionData,
    /// `None` for an invalid `?profil=`.
    pub profil: Option<i16>,
    /// The profile came from `?profil=N`, not from the account menu.
    pub explicit: bool,
}

impl FromRequestParts<AppState> for SyncRequest {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Ok(lang) = Lang::from_request_parts(parts, state).await;
        let account = Account::from_request_parts(parts, state).await?;
        let session::UserSession(session) =
            session::UserSession::from_request_parts(parts, state).await?;
        let Ok(param) = ProfileParam::from_request_parts(parts, state).await;
        Ok(SyncRequest {
            state: state.clone(),
            lang,
            profil: param.or_active(account.menu.active),
            explicit: param != ProfileParam::Absent,
            account,
            session,
        })
    }
}

impl SyncRequest {
    /// Gateway access for the user; hand the response to [`UserApi::finish`].
    pub fn api(&self) -> UserApi<'_> {
        UserApi::new(&self.state, self.session.clone())
    }
}

/// A sync page of one profile: the frame and the account's profiles.
pub struct SyncPage<'a> {
    pub lang: Lang,
    pub account: &'a Account,
    pub api: &'a UserApi<'a>,
    pub nav: layout::Nav,
    pub title: &'static str,
    pub profil: i16,
    pub profiles: Vec<SyncProfile>,
    /// For remembering the shown profile as the active one.
    key: &'a [u8; 32],
}

impl<'a> SyncPage<'a> {
    /// Checks `?profil=N` (`400`), loads the profiles and requires the chosen
    /// one (`404`). The active profile from the menu falls back to the main
    /// profile when the apps deleted it meanwhile.
    pub async fn load(
        req: &'a SyncRequest,
        api: &'a UserApi<'a>,
        nav: layout::Nav,
        title: &'static str,
    ) -> Result<SyncPage<'a>, Box<Response>> {
        let (lang, account) = (req.lang, &req.account);
        let t = lang.texts();
        let Some(mut profil) = req.profil else {
            return Err(Box::new(error_page(
                lang,
                account,
                nav,
                title,
                StatusCode::BAD_REQUEST,
                t.error_sync_profile,
            )));
        };
        let profiles = load_profiles(api, t)
            .await
            .map_err(|e| Box::new(failure(lang, account, nav, title, api, e)))?;
        if !profiles.iter().any(|p| p.index == profil) {
            if req.explicit {
                return Err(Box::new(error_page(
                    lang,
                    account,
                    nav,
                    title,
                    StatusCode::NOT_FOUND,
                    t.error_sync_profile_missing,
                )));
            }
            profil = 1;
        }
        Ok(SyncPage {
            lang,
            account,
            api,
            nav,
            title,
            profil,
            profiles,
            key: &req.state.config.secret_key,
        })
    }

    pub fn t(&self) -> &'static Texts {
        self.lang.texts()
    }

    /// The chosen profile.
    pub fn profile(&self) -> &SyncProfile {
        self.profiles
            .iter()
            .find(|p| p.index == self.profil)
            .expect("checked in load")
    }

    /// The sidebar's add-on count follows the selected profile (its add-on
    /// list: profile 1's when it uses the primary add-ons).
    fn with_addon_badge(&self, mut response: Response) -> Response {
        let profile = self.profile();
        let source = if profile.uses_primary_addons {
            1
        } else {
            profile.index
        };
        response
            .extensions_mut()
            .insert(AddonBadge::Profile(source));
        response
    }

    /// `body` in the page frame; the menu names the shown profile, and a
    /// full page makes it the active one (see [`Account::remember_profile`]).
    pub fn frame(&self, status: StatusCode, body: String) -> Response {
        let response = (
            status,
            layout::page(
                self.lang,
                self.title,
                Some(self.account.viewer_for(self.nav, self.profil)),
                body,
            ),
        )
            .into_response();
        self.with_addon_badge(
            self.account
                .remember_profile(self.key, response, self.profil),
        )
    }

    /// The frame with only a message.
    pub fn error_page(&self, status: StatusCode, message: &str) -> Response {
        self.with_addon_badge(error_page(
            self.lang,
            self.account,
            self.nav,
            self.title,
            status,
            message,
        ))
    }

    /// The page cannot be shown at all (see [`failure`]).
    pub fn fail(&self, error: SyncError) -> Response {
        self.with_addon_badge(failure(
            self.lang,
            self.account,
            self.nav,
            self.title,
            self.api,
            error,
        ))
    }
}

/// HTML escaping for the texts of [`error_page`].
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
