//! Overview and profile management: `GET /manage`, `/manage/profile…`, and
//! the same routes for admins under `/manage/konten/{user_id}/…`.
//!
//! Every handler works on a [`Scope`]: the signed-in account plus the account
//! it manages. The own routes always target the signed-in account; the admin
//! prefix is only open to admins (everyone else gets `404`) and only for
//! existing accounts.

use std::collections::HashMap;

use askama::Template;
use axum::Form;
use axum::Router;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;

use super::{Account, OVERVIEW_PATH, layout};
use crate::AppState;
use crate::db::{self, MAX_PROFILES, Profile, ProfileSourceName, SourceType, UserId};
use crate::i18n::{Lang, Texts};

/// URL prefix of the admin variant.
const ADMIN_PREFIX: &str = "/manage/konten/";
const NAME_MAX_CHARS: usize = 40;

/// The routes, once for the own account and once with the admin prefix.
pub fn routes() -> Router<AppState> {
    let mut router = Router::new();
    for (overview_path, base) in [
        (OVERVIEW_PATH, "/manage"),
        ("/manage/konten/{user_id}", "/manage/konten/{user_id}"),
    ] {
        router = router
            .route(overview_path, get(overview))
            .route(&format!("{base}/profile"), get(list).post(create))
            .route(&format!("{base}/profile/{{index}}"), post(update))
            .route(
                &format!("{base}/profile/{{index}}/pin-zuruecksetzen"),
                post(reset_pin),
            )
            .route(&format!("{base}/profile/{{index}}/loeschen"), post(delete));
    }
    router
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn internal(lang: Lang, e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Profilverwaltung: Datenbankfehler");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        lang.texts().error_internal,
    )
        .into_response()
}

/// The signed-in account and the account it manages on this request.
pub struct Scope {
    account: Account,
    target: UserId,
    /// E-mail address of the target account (may be empty).
    email: String,
    /// `/manage` or `/manage/konten/{user_id}`.
    base: String,
    admin: bool,
}

impl Scope {
    fn profiles_url(&self) -> String {
        format!("{}/profile", self.base)
    }

    fn nav(&self, own: layout::Nav) -> layout::Nav {
        if self.admin {
            layout::Nav::AdminAccounts
        } else {
            own
        }
    }
}

impl FromRequestParts<AppState> for Scope {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let account = Account::from_request_parts(parts, state).await?;
        if !parts.uri.path().starts_with(ADMIN_PREFIX) {
            return Ok(Scope {
                target: account.actor.user_id,
                email: account.email.clone(),
                base: "/manage".to_owned(),
                admin: false,
                account,
            });
        }
        if !account.actor.is_admin {
            return Err(not_found());
        }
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
            account,
            target,
            email,
            base: format!("{ADMIN_PREFIX}{target}"),
            admin: true,
        })
    }
}

/// The `{index}` of a profile route; `404` unless it is 1..=6.
pub struct ProfileIndex(i16);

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
    initial: String,
    /// Always a valid `#RRGGBB`.
    color: String,
    pin_enabled: bool,
    sources: Vec<SourceTag>,
}

fn kind_label(kind: SourceType) -> &'static str {
    match kind {
        SourceType::Jellyfin => "Jellyfin",
        SourceType::Plex => "Plex",
        SourceType::Xtream => "Xtream",
        SourceType::M3u => "M3U",
    }
}

fn views(t: &Texts, profiles: Vec<Profile>, sources: Vec<ProfileSourceName>) -> Vec<ProfileView> {
    profiles
        .into_iter()
        .map(|p| {
            let raw_name = p.name.trim().to_owned();
            let name = if raw_name.is_empty() {
                format!("{} {}", t.profile_fallback, p.profile_index)
            } else {
                raw_name.clone()
            };
            let initial = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_default();
            ProfileView {
                index: p.profile_index,
                initial,
                color: parse_color(&p.avatar_color_hex)
                    .unwrap_or_else(|| db::DEFAULT_AVATAR_COLOR.to_owned()),
                pin_enabled: p.pin_enabled,
                sources: sources
                    .iter()
                    .filter(|s| s.profile_index == p.profile_index)
                    .map(|s| SourceTag {
                        name: s.name.clone(),
                        kind: kind_label(s.kind),
                        is_own: s.is_own,
                    })
                    .collect(),
                name,
                raw_name,
            }
        })
        .collect()
}

async fn load_views(
    state: &AppState,
    scope: &Scope,
    t: &Texts,
) -> Result<Vec<ProfileView>, db::Error> {
    let actor = &scope.account.actor;
    let profiles = db::list_profiles(&state.db, actor, scope.target).await?;
    let sources = db::profile_source_names(&state.db, actor, scope.target).await?;
    Ok(views(t, profiles, sources))
}

/// `#RRGGBB` (any case) normalised to upper case, like the apps store it.
fn parse_color(value: &str) -> Option<String> {
    let hex = value.trim().strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_uppercase()))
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
    open_offers: i64,
    profiles: Vec<ProfileView>,
}

pub async fn overview(State(state): State<AppState>, lang: Lang, scope: Scope) -> Response {
    let t = lang.texts();
    let profiles = match load_views(&state, &scope, t).await {
        Ok(profiles) => profiles,
        Err(e) => return internal(lang, e),
    };
    let open_offers =
        match db::open_offer_count(&state.db, &scope.account.actor, scope.target).await {
            Ok(n) => n,
            Err(e) => return internal(lang, e),
        };
    let body = layout::render(&OverviewTemplate {
        t,
        email: &scope.email,
        admin: scope.admin,
        profiles_url: scope.profiles_url(),
        profile_count: profiles.len(),
        open_offers,
        profiles,
    });
    layout::page(
        lang,
        t.overview_title,
        Some(scope.account.viewer(scope.nav(layout::Nav::Overview))),
        body,
    )
    .into_response()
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
    error: Option<&'a str>,
    profiles: Vec<ProfileView>,
}

async fn profiles_page(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    status: StatusCode,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let profiles = match load_views(state, scope, t).await {
        Ok(profiles) => profiles,
        Err(e) => return internal(lang, e),
    };
    let body = layout::render(&ProfilesTemplate {
        t,
        csrf: &scope.account.csrf,
        email: &scope.email,
        admin: scope.admin,
        profiles_url: scope.profiles_url(),
        can_add: profiles.len() < usize::from(MAX_PROFILES.unsigned_abs()),
        error,
        profiles,
    });
    (
        status,
        layout::page(
            lang,
            t.profiles_title,
            Some(scope.account.viewer(scope.nav(layout::Nav::Profiles))),
            body,
        ),
    )
        .into_response()
}

pub async fn list(State(state): State<AppState>, lang: Lang, scope: Scope) -> Response {
    profiles_page(&state, lang, &scope, StatusCode::OK, None).await
}

#[derive(Deserialize)]
pub struct ProfileForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    avatar_color: String,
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
}

fn audit_target(user: UserId, index: i16) -> String {
    format!("profile:{user}:{index}")
}

/// Writes the audit entry; a failure is logged, the change itself stands.
async fn audit(
    state: &AppState,
    scope: &Scope,
    action: &str,
    index: i16,
    details: serde_json::Value,
) {
    let target = audit_target(scope.target, index);
    if let Err(e) = db::audit(&state.db, &scope.account.actor, action, &target, details).await {
        tracing::error!(error = %e, action, target, "Protokolleintrag fehlgeschlagen");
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
            )
            .await;
        }
    };
    match db::create_profile(&state.db, &scope.account.actor, scope.target, &name, &color).await {
        Ok(Some(index)) => {
            audit(
                &state,
                &scope,
                "profile.create",
                index,
                json!({ "name": name, "avatar_color": color }),
            )
            .await;
            back(&scope)
        }
        Ok(None) => {
            profiles_page(
                &state,
                lang,
                &scope,
                StatusCode::CONFLICT,
                Some(t.error_profiles_full),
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
            )
            .await;
        }
    };
    match db::update_profile(
        &state.db,
        &scope.account.actor,
        scope.target,
        index,
        &name,
        &color,
    )
    .await
    {
        Ok(()) => {
            audit(
                &state,
                &scope,
                "profile.update",
                index,
                json!({ "name": name, "avatar_color": color }),
            )
            .await;
            back(&scope)
        }
        Err(db::Error::NotFound) => not_found(),
        Err(e) => internal(lang, e),
    }
}

pub async fn reset_pin(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(index): ProfileIndex,
) -> Response {
    match db::reset_profile_pin(&state.db, &scope.account.actor, scope.target, index).await {
        Ok(()) => {
            audit(&state, &scope, "profile.pin_reset", index, json!({})).await;
            back(&scope)
        }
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
        return profiles_page(&state, lang, &scope, StatusCode::CONFLICT, Some(message)).await;
    }
    match db::delete_profile(&state.db, &scope.account.actor, scope.target, index).await {
        Ok(()) => {
            audit(&state, &scope, "profile.delete", index, json!({})).await;
            back(&scope)
        }
        Err(db::Error::NotFound) => not_found(),
        Err(e) => internal(lang, e),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_color;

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
}
