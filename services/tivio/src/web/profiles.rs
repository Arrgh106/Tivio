//! Overview and profile management: `GET /manage`, `/manage/profile…`, and
//! the same routes for Root under `/manage/konten/{user_id}/…`.
//!
//! Every handler works on a [`Scope`]: who is signed in plus the account it
//! manages. The own routes are a user account's and always target it (Root
//! has no profiles: `404`, only `/manage` itself sends Root to the
//! administration); the admin prefix is only open to Root (every user
//! account gets `404`) and only for existing accounts.
//!
//! The edit dialog follows the Nuvio dashboard: name and colour, avatar
//! (initials, catalog figure or own image URL) and, for profiles 2–6, the
//! shared setup. The owner writes through the dashboard's RPCs as the
//! signed-in user (R28): `sync_patch_profile`, and `set_profile_pin`,
//! `clear_profile_pin`, `clear_profile_pin_with_account_password` for the
//! PIN. The super-admin edits another account's profiles in the database
//! with the same semantics and can only reset a PIN, never set one (those
//! RPCs act on `auth.uid()`).

use std::collections::HashMap;

use askama::Template;
use axum::Form;
use axum::Router;
use axum::extract::{FromRequestParts, MatchedPath, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;

use super::avatar::Avatar;
use super::nav_count::AddonBadge;
use super::profile_copy::{self, Flash};
use super::sync::{self, ProfileParam, UserApi};
use super::sync_data::{self, SyncSummary};
use super::{Account, OVERVIEW_PATH, ROOT_HOME, Root, STATIC_PREFIX, layout};
use crate::AppState;
use crate::avatars::{self, Catalog, Figure};
use crate::db::{
    self, AvatarChoice, MAX_PROFILES, Profile, ProfileChange, ProfileRef, ProfileSourceName,
    SharedSetup, SourceType, UserId,
};
use crate::i18n::{Lang, Texts};
use crate::session::{RootSession, SessionData, UserSession};
use crate::sync_api::SyncError;

/// Base of the admin variant's route patterns and URLs.
const ADMIN_BASE_PATTERN: &str = "/manage/konten/{user_id}";
const ADMIN_PREFIX: &str = "/manage/konten/";
const NAME_MAX_CHARS: usize = 40;

/// The routes, once for the own account and once with the admin prefix.
/// Setting and removing a PIN is only for the own account; resetting one
/// without knowing it only for the super-admin on other accounts.
pub fn routes() -> Router<AppState> {
    let mut router = Router::new();
    for (overview_path, base, admin) in [
        (OVERVIEW_PATH, "/manage", false),
        (ADMIN_BASE_PATTERN, ADMIN_BASE_PATTERN, true),
    ] {
        router = router
            .route(overview_path, get(overview))
            .route(&format!("{base}/profile"), get(list).post(create))
            .route(&format!("{base}/profile/{{index}}"), post(update))
            .route(&format!("{base}/profile/{{index}}/loeschen"), post(delete));
        router = if admin {
            router.route(
                &format!("{base}/profile/{{index}}/pin-zuruecksetzen"),
                post(reset_pin),
            )
        } else {
            router
                .route(&format!("{base}/profile/{{index}}/pin"), post(set_pin))
                .route(
                    &format!("{base}/profile/{{index}}/kopieren"),
                    post(super::profile_copy::copy),
                )
                .route(
                    &format!("{base}/profile/{{index}}/pin-entfernen"),
                    post(clear_pin),
                )
        };
    }
    router
}

pub(super) fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

pub(super) fn internal(lang: Lang, e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Profilverwaltung: Datenbankfehler");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        lang.texts().error_internal,
    )
        .into_response()
}

/// Who works on the profiles: the account itself, or Root on another
/// account.
enum Who {
    User(Box<Account>),
    Root(Root),
}

/// The signed-in account (or Root) and the account it manages on this
/// request.
pub struct Scope {
    who: Who,
    target: UserId,
    /// E-mail address of the target account (may be empty).
    email: String,
    /// `/manage` or `/manage/konten/{user_id}`.
    base: String,
    admin: bool,
}

impl Scope {
    pub(super) fn profiles_url(&self) -> String {
        format!("{}/profile", self.base)
    }

    /// Root working on another account.
    pub(super) fn admin(&self) -> bool {
        self.admin
    }

    fn nav(&self, own: layout::Nav) -> layout::Nav {
        if self.admin {
            layout::Nav::AdminAccounts
        } else {
            own
        }
    }

    fn actor(&self) -> &db::Actor {
        match &self.who {
            Who::User(account) => &account.actor,
            Who::Root(root) => &root.actor,
        }
    }

    fn csrf(&self) -> &str {
        match &self.who {
            Who::User(account) => &account.csrf,
            Who::Root(root) => &root.csrf,
        }
    }

    fn viewer(&self, nav: layout::Nav) -> layout::Viewer<'_> {
        match &self.who {
            Who::User(account) => account.viewer(nav),
            Who::Root(root) => root.viewer(nav),
        }
    }

    /// The signed-in user account; `None` for Root.
    pub(super) fn account(&self) -> Option<&Account> {
        match &self.who {
            Who::User(account) => Some(account),
            Who::Root(_) => None,
        }
    }
}

impl FromRequestParts<AppState> for Scope {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        // The route pattern, not the URI, decides: only routes registered
        // under the admin base carry a target account.
        let Some(pattern) = parts.extensions.get::<MatchedPath>() else {
            return Err(internal(Lang::default(), "Routenmuster fehlt"));
        };
        if !pattern.as_str().starts_with(ADMIN_BASE_PATTERN) {
            // A user account's own pages: `404` for Root.
            let account = Account::from_request_parts(parts, state).await?;
            return Ok(Scope {
                target: account.user_id,
                email: account.email.clone(),
                base: "/manage".to_owned(),
                admin: false,
                who: Who::User(Box::new(account)),
            });
        }
        // Another account's pages: Root only, `404` for every user account.
        let root = Root::from_request_parts(parts, state).await?;
        let Ok(Path(params)) =
            Path::<HashMap<String, String>>::from_request_parts(parts, state).await
        else {
            return Err(not_found());
        };
        let Some(target) = params
            .get("user_id")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
        else {
            return Err(not_found());
        };
        let email = match db::account_email(&state.db, target).await {
            Ok(Some(email)) => email,
            Ok(None) => return Err(not_found()),
            Err(e) => return Err(internal(Lang::default(), e)),
        };
        Ok(Scope {
            who: Who::Root(root),
            target,
            email,
            base: format!("{ADMIN_PREFIX}{target}"),
            admin: true,
        })
    }
}

/// The `{index}` of a profile route; `404` unless it is 1..=6.
pub struct ProfileIndex(pub i16);

impl<S: Send + Sync> FromRequestParts<S> for ProfileIndex {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        params
            .get("index")
            .and_then(|i| i.parse::<i16>().ok())
            .filter(|i| (1..=MAX_PROFILES).contains(i))
            .map(ProfileIndex)
            .ok_or_else(not_found)
    }
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

struct SourceTag {
    name: String,
    kind: &'static str,
    is_own: bool,
}

struct ProfileView {
    index: i16,
    /// Display name: the stored one, or "Profil n".
    name: String,
    /// Stored name for the edit form (empty for a profile without a name).
    raw_name: String,
    /// Always a valid `#RRGGBB`.
    color: String,
    avatar: Avatar,
    /// `initials`, `catalog` or `url`: the avatar choice in the dialog;
    /// empty when the stored avatar cannot be shown (nothing pre-checked).
    avatar_mode: &'static str,
    /// The chosen catalog id (empty unless `avatar_mode` is `catalog`).
    avatar_id: String,
    /// The stored own image URL if Tivio accepts it, for the URL field.
    avatar_url: String,
    /// The apps saved an avatar Tivio cannot show (`http` URL, unknown figure).
    avatar_unusable: bool,
    pin_enabled: bool,
    sources: Vec<SourceTag>,
    uses_primary_addons: bool,
    uses_primary_plugins: bool,
    /// Has Tivio sources but uses profile 1's add-ons in the app: its
    /// managed add-on, and so its streams, do not reach the app.
    primary_addons_warning: bool,
    /// The source preselected in "Einstellungen kopieren": profile 1, for
    /// profile 1 the first other one.
    copy_default: i16,
    /// The copy dialog's heading, overwrite switch and hint for this target.
    copy_heading: String,
    copy_overwrite: String,
    copy_hint: String,
}

/// Catalog figures of one category, for the avatar grid.
struct AvatarGroup {
    label: String,
    figures: Vec<Figure>,
}

pub(super) fn kind_label(kind: SourceType) -> &'static str {
    match kind {
        SourceType::Jellyfin => "Jellyfin",
        SourceType::Plex => "Plex",
        SourceType::Xtream => "Xtream",
        SourceType::M3u => "M3U",
    }
}

fn category_label(t: &Texts, key: &str) -> String {
    match key {
        "animation" => t.avatar_category_animation.to_owned(),
        "anime" => t.avatar_category_anime.to_owned(),
        "gaming" => t.avatar_category_gaming.to_owned(),
        "linear" => t.avatar_category_linear.to_owned(),
        "movie" => t.avatar_category_movie.to_owned(),
        "tv" => t.avatar_category_tv.to_owned(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

fn avatar_groups(t: &Texts, catalog: &Catalog) -> Vec<AvatarGroup> {
    catalog
        .groups()
        .into_iter()
        .map(|(key, figures)| AvatarGroup {
            label: category_label(t, key),
            figures: figures.into_iter().cloned().collect(),
        })
        .collect()
}

fn views(
    t: &Texts,
    profiles: Vec<Profile>,
    sources: Vec<ProfileSourceName>,
    catalog: &Catalog,
) -> Vec<ProfileView> {
    let first_other = profiles
        .iter()
        .map(|p| p.profile_index)
        .find(|i| *i != 1)
        .unwrap_or(1);
    profiles
        .into_iter()
        .map(|p| {
            let raw_name = p.name.trim().to_owned();
            let name = if raw_name.is_empty() {
                format!("{} {}", t.profile_fallback, p.profile_index)
            } else {
                raw_name.clone()
            };
            let sources: Vec<SourceTag> = sources
                .iter()
                .filter(|s| s.profile_index == p.profile_index)
                .map(|s| SourceTag {
                    name: s.name.clone(),
                    kind: kind_label(s.kind),
                    is_own: s.is_own,
                })
                .collect();
            let avatar = Avatar::new(
                &name,
                &p.avatar_color_hex,
                p.avatar_id.as_deref(),
                p.avatar_url.as_deref(),
                catalog,
            );
            // The same precedence as the apps: an own URL wins. A choice is
            // only pre-selected when Tivio can show it; otherwise (an `http`
            // URL or an unknown figure saved by the apps) no radio is
            // checked, so a save leaves the stored avatar untouched.
            let stored_url = p.avatar_url.as_deref().unwrap_or_default();
            let (avatar_mode, avatar_id, avatar_url, avatar_unusable) = if !stored_url.is_empty() {
                match avatars::parse_custom_url(stored_url) {
                    Ok(url) => ("url", String::new(), url, false),
                    Err(_) => ("", String::new(), String::new(), true),
                }
            } else if let Some(id) = p.avatar_id.as_deref() {
                if catalog.get(id).is_some() {
                    ("catalog", id.to_owned(), String::new(), false)
                } else {
                    // Without a catalog (gateway down) nothing can be judged.
                    ("", String::new(), String::new(), !catalog.is_empty())
                }
            } else {
                ("initials", String::new(), String::new(), false)
            };
            ProfileView {
                index: p.profile_index,
                color: avatar.color.clone(),
                avatar,
                avatar_mode,
                avatar_id,
                avatar_url,
                avatar_unusable,
                pin_enabled: p.pin_enabled,
                uses_primary_addons: p.uses_primary_addons,
                uses_primary_plugins: p.uses_primary_plugins,
                primary_addons_warning: p.uses_primary_addons && !sources.is_empty(),
                copy_default: if p.profile_index == 1 { first_other } else { 1 },
                copy_heading: t.copy_heading.replace("{name}", &name),
                copy_overwrite: t.copy_overwrite.replace("{name}", &name),
                copy_hint: t.copy_hint.replace("{name}", &name),
                sources,
                name,
                raw_name,
            }
        })
        .collect()
}

/// The profiles with their sources; `full_catalog` loads the catalog even
/// when no profile uses a figure (the edit dialog offers all of them).
async fn load_views(
    state: &AppState,
    scope: &Scope,
    t: &Texts,
    full_catalog: bool,
) -> Result<(Vec<ProfileView>, std::sync::Arc<Catalog>), db::Error> {
    let actor = scope.actor();
    let profiles = db::list_profiles(&state.db, actor, scope.target).await?;
    let sources = db::profile_source_names(&state.db, actor, scope.target).await?;
    let catalog = if full_catalog {
        avatars::catalog(state).await
    } else {
        avatars::catalog_for(state, &profiles).await
    };
    Ok((views(t, profiles, sources, &catalog), catalog))
}

/// The account's profiles as (index, display name), for "Einstellungen
/// kopieren".
pub(super) async fn profile_names(
    state: &AppState,
    scope: &Scope,
    t: &Texts,
) -> Result<Vec<(i16, String)>, db::Error> {
    let profiles = db::list_profiles(&state.db, scope.actor(), scope.target).await?;
    Ok(views(t, profiles, Vec::new(), &Catalog::default())
        .into_iter()
        .map(|p| (p.index, p.name))
        .collect())
}

/// `#RRGGBB` (any case) normalised to upper case, like the apps store it.
pub(super) fn parse_color(value: &str) -> Option<String> {
    avatars::parse_hex_color(value)
}

// ---------------------------------------------------------------------------
// Overview
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewTemplate<'a> {
    t: &'static Texts,
    email: &'a str,
    admin: bool,
    profiles_url: String,
    profile_count: usize,
    profiles: Vec<ProfileView>,
    /// Nuvio sync data of the signed-in account (never for another account).
    sync: Option<SyncSummary>,
    /// Why the sync part is missing.
    sync_error: Option<&'static str>,
}

pub async fn overview(
    State(state): State<AppState>,
    lang: Lang,
    root: Option<RootSession>,
    matched: MatchedPath,
    scope: Result<Scope, Response>,
    session: Option<UserSession>,
    param: ProfileParam,
) -> Response {
    // `GET /manage` is the entry of the web interface: Root, which has no
    // account overview, goes to its start page, the administration. Every
    // other user page answers Root with `404`.
    if root.is_some() && matched.as_str() == OVERVIEW_PATH {
        return Redirect::to(ROOT_HOME).into_response();
    }
    let scope = match scope {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let t = lang.texts();
    let profiles = match load_views(&state, &scope, t, false).await {
        Ok((profiles, _)) => profiles,
        Err(e) => return internal(lang, e),
    };
    // The sync counters (Nuvio's overview) of the active profile; the admin
    // does not see another account's sync data. Without the gateway the
    // Tivio parts still show.
    let (mut sync, mut sync_error) = (None, None);
    let mut api = None;
    if let (Some(account), Some(UserSession(session))) = (scope.account(), session) {
        let api = api.insert(UserApi::new(&state, session));
        let tz = &state.config.timezone;
        // An invalid `?profil=` keeps the current choice (it is not a profile).
        let active = account.menu.active;
        let requested = param.or_active(active).unwrap_or(active);
        match sync_data::overview_summary(api, scope.target, lang, tz, requested).await {
            Ok(summary) => sync = Some(summary),
            // Only GoTrue ends the session; a gateway 401 after a successful
            // renewal must not log out (that would loop), it is a notice.
            Err(SyncError::Unauthorized) if api.session_ended() => {
                return sync::session_rejected();
            }
            Err(e) => sync_error = Some(sync::failure_parts(t, e).1),
        }
    }
    // The sidebar counts the active profile's add-ons: the same number.
    let addon_badge = sync
        .as_ref()
        .map(|s| AddonBadge::Known(u64::try_from(s.addon_count).unwrap_or(0)));
    let shown = sync.as_ref().map(|s| s.profile_index);
    let body = layout::render(&OverviewTemplate {
        t,
        email: &scope.email,
        admin: scope.admin,
        profiles_url: scope.profiles_url(),
        profile_count: profiles.len(),
        profiles,
        sync,
        sync_error,
    });
    let nav = scope.nav(layout::Nav::Overview);
    let viewer = match (shown, scope.account()) {
        (Some(index), Some(account)) => account.viewer_for(nav, index),
        _ => scope.viewer(nav),
    };
    let mut response = layout::page(lang, t.overview_title, Some(viewer), body).into_response();
    if let Some(badge) = addon_badge {
        response.extensions_mut().insert(badge);
    }
    if let (Some(index), Some(account)) = (shown, scope.account()) {
        response = account.remember_profile(&state.config.secret_key, response, index);
    }
    match api {
        Some(api) => api.finish(response),
        None => response,
    }
}

// ---------------------------------------------------------------------------
// Profile list and actions
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "profiles.html")]
struct ProfilesTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    email: &'a str,
    admin: bool,
    profiles_url: String,
    can_add: bool,
    /// "Einstellungen kopieren" is offered (own account, > 1 profile).
    can_copy: bool,
    error: Option<&'a str>,
    /// The result of "Einstellungen kopieren".
    notice: Option<String>,
    profiles: Vec<ProfileView>,
    /// The avatar catalog by category (empty without the gateway).
    groups: Vec<AvatarGroup>,
    static_prefix: &'static str,
    asset_version: &'static str,
}

pub(super) async fn profiles_page(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    status: StatusCode,
    error: Option<&str>,
    notice: Option<&str>,
) -> Response {
    let t = lang.texts();
    let (profiles, catalog) = match load_views(state, scope, t, true).await {
        Ok(loaded) => loaded,
        Err(e) => return internal(lang, e),
    };
    let body = layout::render(&ProfilesTemplate {
        t,
        csrf: scope.csrf(),
        email: &scope.email,
        admin: scope.admin,
        profiles_url: scope.profiles_url(),
        can_add: profiles.len() < usize::from(MAX_PROFILES.unsigned_abs()),
        can_copy: !scope.admin && profiles.len() > 1,
        error,
        notice: notice.map(str::to_owned),
        profiles,
        groups: avatar_groups(t, &catalog),
        static_prefix: STATIC_PREFIX,
        asset_version: super::asset_version(),
    });
    (
        status,
        layout::page(
            lang,
            t.profiles_title,
            Some(scope.viewer(scope.nav(layout::Nav::Profiles))),
            body,
        ),
    )
        .into_response()
}

pub async fn list(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    headers: HeaderMap,
) -> Response {
    // The one-time message of "Einstellungen kopieren": shown once, then
    // removed (a forged or stale one only gets removed).
    let flash = scope.account().and_then(|account| {
        profile_copy::read_flash(&headers, &state.config.secret_key, &account.menu.session_id)
    });
    let (error, notice) = match &flash {
        Some(Flash::Done(text)) => (None, Some(text.as_str())),
        Some(Flash::Failed(text)) => (Some(text.as_str()), None),
        None => (None, None),
    };
    let mut response = profiles_page(&state, lang, &scope, StatusCode::OK, error, notice).await;
    if profile_copy::has_flash(&headers) {
        let clear = HeaderValue::from_str(&profile_copy::clear_flash()).expect("cookie is ASCII");
        response.headers_mut().append(header::SET_COOKIE, clear);
    }
    response
}

#[derive(Deserialize)]
pub struct ProfileForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    avatar_color: String,
    /// `initials`, `url` or `id:<catalog id>`; missing: avatar unchanged.
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    avatar_url: String,
    /// Present when the form shows the shared-setup switches; only then do
    /// missing switches mean "off".
    #[serde(default)]
    shared: Option<String>,
    #[serde(default)]
    uses_primary_addons: Option<String>,
    #[serde(default)]
    uses_primary_plugins: Option<String>,
}

impl ProfileForm {
    /// Trimmed name and normalised colour, or the message to show.
    fn validate(&self, t: &'static Texts) -> Result<(String, String), &'static str> {
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > NAME_MAX_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(t.error_profile_name);
        }
        let color = parse_color(&self.avatar_color).ok_or(t.error_avatar_color)?;
        Ok((name.to_owned(), color))
    }

    /// The whole edit of profile `index`; a catalog id must be in the
    /// current catalog, an own URL plain `https://`.
    async fn change(
        &self,
        state: &AppState,
        t: &'static Texts,
        index: i16,
    ) -> Result<ProfileChange, &'static str> {
        let (name, color) = self.validate(t)?;
        let avatar = match self.avatar.as_deref().map(str::trim) {
            None => None,
            Some("initials") => Some(AvatarChoice::Initials),
            Some("url") => Some(AvatarChoice::Url(
                avatars::parse_custom_url(&self.avatar_url).map_err(|_| t.error_avatar_url)?,
            )),
            Some(choice) => {
                let id = choice.strip_prefix("id:").ok_or(t.error_avatar_unknown)?;
                let catalog = avatars::catalog(state).await;
                let figure = catalog.get(id).ok_or(t.error_avatar_unknown)?;
                Some(AvatarChoice::Catalog(figure.id.clone()))
            }
        };
        let shared = (index > 1 && self.shared.is_some()).then(|| SharedSetup {
            uses_primary_addons: self.uses_primary_addons.is_some(),
            uses_primary_plugins: self.uses_primary_plugins.is_some(),
        });
        Ok(ProfileChange {
            name,
            color,
            avatar,
            shared,
        })
    }
}

fn back(scope: &Scope) -> Response {
    Redirect::to(&scope.profiles_url()).into_response()
}

pub async fn create(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    Form(form): Form<ProfileForm>,
) -> Response {
    let t = lang.texts();
    let (name, color) = match form.validate(t) {
        Ok(valid) => valid,
        Err(message) => {
            return profiles_page(
                &state,
                lang,
                &scope,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(message),
                None,
            )
            .await;
        }
    };
    match db::create_profile(&state.db, scope.actor(), scope.target, &name, &color).await {
        Ok(Some(_)) => back(&scope),
        Ok(None) => {
            profiles_page(
                &state,
                lang,
                &scope,
                StatusCode::CONFLICT,
                Some(t.error_profiles_full),
                None,
            )
            .await
        }
        Err(e) => internal(lang, e),
    }
}

pub async fn update(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(index): ProfileIndex,
    session: Option<UserSession>,
    Form(form): Form<ProfileForm>,
) -> Response {
    let t = lang.texts();
    let change = match form.change(&state, t, index).await {
        Ok(change) => change,
        Err(message) => {
            return profiles_page(
                &state,
                lang,
                &scope,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(message),
                None,
            )
            .await;
        }
    };
    if scope.admin {
        return match db::update_profile(
            &state.db,
            &state.config.public_url,
            scope.actor(),
            scope.target,
            index,
            &change,
        )
        .await
        {
            Ok(()) => back(&scope),
            Err(db::Error::NotFound) => not_found(),
            Err(e) => internal(lang, e),
        };
    }
    // The own account's session (its scope needed one).
    let Some(UserSession(session)) = session else {
        return not_found();
    };
    let api = UserApi::new(&state, session);
    let response = update_own(&state, lang, &scope, &api, index, &change).await;
    api.finish(response)
}

/// Makes sure the own profile `index` exists for the RPCs: `404` for a
/// missing profile 2–6, profile 1 gets its row like the apps create it.
pub(super) async fn prepare_own(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    index: i16,
) -> Option<Response> {
    let actor = scope.actor();
    match db::profile_exists(&state.db, actor, scope.target, index).await {
        Ok(true) => {}
        Ok(false) | Err(db::Error::NotFound) => return Some(not_found()),
        Err(e) => return Some(internal(lang, e)),
    }
    if index == 1
        && let Err(e) = db::ensure_primary_profile(&state.db, actor, scope.target).await
    {
        return Some(internal(lang, e));
    }
    None
}

/// The answer to a failed RPC of the profile page; `rejected` replaces the
/// generic message for a refusal (never the upstream text).
pub(super) async fn rpc_failure(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    api: &UserApi<'_>,
    error: SyncError,
    rejected: Option<&'static str>,
) -> Response {
    let t = lang.texts();
    match error {
        SyncError::Unauthorized if api.session_ended() => sync::session_rejected(),
        SyncError::Rejected(404) => not_found(),
        SyncError::Rejected(_) if rejected.is_some() => {
            profiles_page(
                state,
                lang,
                scope,
                StatusCode::UNPROCESSABLE_ENTITY,
                rejected,
                None,
            )
            .await
        }
        e => {
            let (status, message) = sync::failure_parts(t, e);
            profiles_page(state, lang, scope, status, Some(message), None).await
        }
    }
}

/// The owner's edit through `sync_patch_profile`, sent like the Nuvio
/// dashboard sends it. The audit entry is committed only when the RPC
/// succeeded. When the answer says the profile uses its own add-ons, the
/// managed add-on row is brought in line (R19); while it uses profile 1's
/// add-ons the row stays untouched (a sync would undo the switch).
async fn update_own(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    api: &UserApi<'_>,
    index: i16,
    change: &ProfileChange,
) -> Response {
    if let Some(response) = prepare_own(state, lang, scope, index).await {
        return response;
    }
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &mut *tx,
        scope.actor(),
        "profile.update",
        &db::profile_audit_target(scope.target, index),
        change.audit_details(),
    )
    .await
    {
        return internal(lang, e);
    }
    let (avatar_id, avatar_url) = change
        .avatar
        .as_ref()
        .map_or((None, None), AvatarChoice::columns);
    let provided = change.avatar.is_some();
    let args = json!({
        "p_profile_id": index,
        "p_name": change.name,
        "p_avatar_color_hex": change.color,
        "p_uses_primary_addons": change.shared.map(|s| s.uses_primary_addons),
        "p_uses_primary_plugins": change.shared.map(|s| s.uses_primary_plugins),
        "p_avatar_url": avatar_url,
        "p_avatar_url_provided": provided,
        // A URL alone already clears the id in the RPC.
        "p_avatar_id": avatar_id,
        "p_avatar_id_provided": provided && !matches!(change.avatar, Some(AvatarChoice::Url(_))),
        "p_profile_background_id": null,
        "p_profile_background_id_provided": false,
        "p_profile_background_url": null,
        "p_profile_background_url_provided": false,
    });
    let answer = match api
        .rpc::<serde_json::Value>("sync_patch_profile", args)
        .await
    {
        Ok(answer) => answer,
        Err(e) => return rpc_failure(state, lang, scope, api, e, None).await,
    };
    let own_addons = answer
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("uses_primary_addons"))
        .and_then(serde_json::Value::as_bool)
        == Some(false);
    if own_addons {
        let profile = ProfileRef {
            user_id: scope.target,
            profile_index: index,
        };
        if let Err(e) =
            crate::addon_rows::sync_profile_addon_in(&mut tx, &state.config.public_url, profile)
                .await
        {
            return internal(lang, e);
        }
    }
    match tx.commit().await {
        Ok(()) => back(scope),
        Err(e) => internal(lang, e),
    }
}

#[derive(Deserialize)]
pub struct PinForm {
    #[serde(default)]
    pin: String,
    #[serde(default)]
    pin_confirm: String,
    #[serde(default)]
    current_pin: String,
    #[serde(default)]
    account_password: String,
}

/// A profile PIN as the apps take it: exactly four ASCII digits.
fn four_digits(value: &str) -> bool {
    value.len() == 4 && value.bytes().all(|b| b.is_ascii_digit())
}

/// One PIN RPC for an own profile: its name, arguments and audit entry.
struct PinCall {
    action: &'static str,
    /// Never the PIN or the password.
    details: serde_json::Value,
    rpc: &'static str,
    args: serde_json::Value,
}

/// Runs a PIN RPC for the own profile `index`, with its audit entry
/// (committed only on success).
async fn pin_rpc(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    session: SessionData,
    index: i16,
    call: PinCall,
) -> Response {
    if let Some(response) = prepare_own(state, lang, scope, index).await {
        return response;
    }
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &mut *tx,
        scope.actor(),
        call.action,
        &db::profile_audit_target(scope.target, index),
        call.details,
    )
    .await
    {
        return internal(lang, e);
    }
    let api = UserApi::new(state, session);
    let response = match api.rpc::<serde_json::Value>(call.rpc, call.args).await {
        Ok(_) => match tx.commit().await {
            Ok(()) => back(scope),
            Err(e) => internal(lang, e),
        },
        Err(e) => {
            let rejected = Some(lang.texts().error_pin_rejected);
            rpc_failure(state, lang, scope, &api, e, rejected).await
        }
    };
    api.finish(response)
}

/// Sets or changes the PIN of an own profile (`set_profile_pin`); a PIN
/// already set needs the current one (the RPC checks it).
pub async fn set_pin(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(index): ProfileIndex,
    UserSession(session): UserSession,
    Form(form): Form<PinForm>,
) -> Response {
    if scope.admin {
        return not_found();
    }
    let t = lang.texts();
    let current = form.current_pin.trim();
    if !four_digits(&form.pin)
        || form.pin != form.pin_confirm
        || !(current.is_empty() || four_digits(current))
    {
        return profiles_page(
            &state,
            lang,
            &scope,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(t.error_pin_format),
            None,
        )
        .await;
    }
    let call = PinCall {
        action: "profile.pin_set",
        details: json!({}),
        rpc: "set_profile_pin",
        args: json!({
            "p_profile_id": index,
            "p_pin": form.pin,
            "p_current_pin": (!current.is_empty()).then_some(current),
        }),
    };
    pin_rpc(&state, lang, &scope, session, index, call).await
}

/// Removes the PIN of an own profile with the current PIN
/// (`clear_profile_pin`) or, PIN forgotten, the account password
/// (`clear_profile_pin_with_account_password`).
pub async fn clear_pin(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(index): ProfileIndex,
    UserSession(session): UserSession,
    Form(form): Form<PinForm>,
) -> Response {
    if scope.admin {
        return not_found();
    }
    let current = form.current_pin.trim();
    let call = if !form.account_password.is_empty() {
        PinCall {
            action: "profile.pin_clear",
            details: json!({ "method": "password" }),
            rpc: "clear_profile_pin_with_account_password",
            args: json!({ "p_account_password": form.account_password, "p_profile_id": index }),
        }
    } else if four_digits(current) {
        PinCall {
            action: "profile.pin_clear",
            details: json!({ "method": "pin" }),
            rpc: "clear_profile_pin",
            args: json!({ "p_profile_id": index, "p_current_pin": current }),
        }
    } else {
        let message = lang.texts().error_pin_remove_missing;
        return profiles_page(
            &state,
            lang,
            &scope,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(message),
            None,
        )
        .await;
    };
    pin_rpc(&state, lang, &scope, session, index, call).await
}

/// The super-admin removes another account's PIN without knowing it.
pub async fn reset_pin(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(index): ProfileIndex,
) -> Response {
    if !scope.admin {
        return not_found();
    }
    match db::reset_profile_pin(&state.db, scope.actor(), scope.target, index).await {
        Ok(()) => back(&scope),
        Err(db::Error::NotFound) => not_found(),
        Err(e) => internal(lang, e),
    }
}

pub async fn delete(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(index): ProfileIndex,
) -> Response {
    if index == 1 {
        let message = lang.texts().error_primary_delete;
        return profiles_page(
            &state,
            lang,
            &scope,
            StatusCode::CONFLICT,
            Some(message),
            None,
        )
        .await;
    }
    match db::delete_profile(&state.db, scope.actor(), scope.target, index).await {
        Ok(()) => back(&scope),
        Err(db::Error::NotFound) => not_found(),
        Err(e) => internal(lang, e),
    }
}

#[cfg(test)]
mod tests {
    use super::{four_digits, parse_color};

    #[test]
    fn colors_are_validated_and_normalised() {
        assert_eq!(parse_color("#1e88e5").as_deref(), Some("#1E88E5"));
        assert_eq!(parse_color(" #ABCDEF ").as_deref(), Some("#ABCDEF"));
        for bad in [
            "",
            "#",
            "1E88E5",
            "#1E88E",
            "#1E88E55",
            "#GGGGGG",
            "#12345\u{e4}",
            "red",
        ] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn pins_are_four_digits() {
        assert!(four_digits("0000"));
        assert!(four_digits("1234"));
        for bad in [
            "",
            "123",
            "12345",
            "12a4",
            "\u{661}\u{662}\u{663}\u{664}",
            " 123",
        ] {
            assert!(!four_digits(bad), "{bad}");
        }
    }
}
