//! Source pages under `/manage/quellen`: the account's own sources (create,
//! edit, connection test, delete, per-profile access) and the sources an
//! admin granted to it (assign one of its accesses to its profiles only).
//!
//! Only the signed-in account's own sources open here, admins included (the
//! admin view of all sources is a separate page): any other id is `404`
//! without data, whether it does not exist, belongs to someone else or is a
//! granted source (those only allow `…/profile/{index}`). For an own source
//! the per-profile form keeps one access per profile ("Profil N", granted to
//! the account itself) in the source's pool. Secrets are never
//! sent back: secret fields are not prefilled, connection tests and errors
//! only name a coarse outcome. Every change writes its audit entry in the
//! same transaction.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use askama::Template;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use reqwest::Url;
use serde::Deserialize;
use serde_json::json;

use super::profiles::{ProfileIndex, kind_label, not_found, parse_color};
use super::{Account, layout};
use crate::AppState;
use crate::db::{
    self, AccessCredential, Actor, Profile, ProfileRef, SecretChange, Source, SourceSecret,
    SourceType,
};
use crate::i18n::{Lang, Texts};
use crate::net::{self, NetPolicy};
use crate::providers::{Probe, jellyfin, plex, xtream};

const LIST_PATH: &str = "/manage/quellen";
const NAME_MAX_CHARS: usize = 60;
const URL_MAX_LEN: usize = 500;
const SECRET_MAX_LEN: usize = 1000;
/// Limit for every request the pages make to a media server.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(5);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(LIST_PATH, get(list))
        .route("/manage/quellen/neu", get(new_form).post(create))
        .route("/manage/quellen/{id}", get(edit).post(update))
        .route("/manage/quellen/{id}/test", post(test))
        .route("/manage/quellen/{id}/profile/{index}", post(assign))
        .route("/manage/quellen/{id}/loeschen", post(delete))
}

pub(super) fn internal(lang: Lang, e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Quellenverwaltung: Fehler");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        lang.texts().error_internal,
    )
        .into_response()
}

pub(super) fn see_other(path: &str) -> Response {
    Redirect::to(path).into_response()
}

pub(super) fn edit_path(id: uuid::Uuid) -> String {
    format!("{LIST_PATH}/{id}")
}

/// Audit target of a source: `source:{id}`.
pub(super) fn audit_target(id: uuid::Uuid) -> String {
    format!("source:{id}")
}

fn kind_value(kind: SourceType) -> &'static str {
    match kind {
        SourceType::Jellyfin => "jellyfin",
        SourceType::Plex => "plex",
        SourceType::Xtream => "xtream",
        SourceType::M3u => "m3u",
    }
}

/// `None` when `future` takes longer than [`REMOTE_TIMEOUT`].
async fn within<T>(future: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(REMOTE_TIMEOUT, future).await.ok()
}

/// The `{id}` of a source route; `404` unless it is a UUID.
pub struct SourceId(pub uuid::Uuid);

impl<S: Send + Sync> FromRequestParts<S> for SourceId {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        params
            .get("id")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .map(SourceId)
            .ok_or_else(not_found)
    }
}

/// A source of the signed-in account; `None` for every other id (the
/// handlers answer `404`).
pub(super) async fn own_source(
    state: &AppState,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Option<Source>, db::Error> {
    Ok(db::get_source_for(&state.db, actor, id)
        .await?
        .filter(|source| source.owner_user_id == actor.user_id))
}

/// Where the server itself sends its requests.
fn query_url(source: &Source) -> Option<Url> {
    Url::parse(source.internal_url.as_deref().unwrap_or(&source.public_url)).ok()
}

/// Address policy for the signed-in account's own sources: private
/// addresses only for admins (SSRF guard, see [`crate::net`]).
fn policy(state: &AppState, actor: &Actor) -> NetPolicy {
    NetPolicy::for_owner(actor.is_admin, state.config.allow_private_sources)
}

pub(super) async fn stored_secret(
    state: &AppState,
    actor: &Actor,
    source: &Source,
) -> Option<SourceSecret> {
    match db::source_secret(&state.db, &state.config.secret_key, actor, source.id).await {
        Ok(Some(plain)) => SourceSecret::parse(source.kind, &plain).ok().flatten(),
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(source = %source.id, error = %e, "Quellen-Zugang nicht lesbar");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

/// A profile as the source pages show it.
pub(super) struct ProfileChip {
    pub(super) index: i16,
    pub(super) name: String,
    pub(super) initial: String,
    pub(super) color: String,
}

pub(super) fn chips(t: &Texts, profiles: Vec<Profile>) -> Vec<ProfileChip> {
    profiles
        .into_iter()
        .map(|p| {
            let name = match p.name.trim() {
                "" => format!("{} {}", t.profile_fallback, p.profile_index),
                name => name.to_owned(),
            };
            ProfileChip {
                index: p.profile_index,
                initial: name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().collect())
                    .unwrap_or_default(),
                color: parse_color(&p.avatar_color_hex)
                    .unwrap_or_else(|| db::DEFAULT_AVATAR_COLOR.to_owned()),
                name,
            }
        })
        .collect()
}

/// Form values that may be shown again: never a secret, and an address only
/// when it is valid.
#[derive(Default)]
struct Values {
    kind: String,
    name: String,
    public_url: String,
    internal_url: String,
}

/// An entered address is shown again only when it is valid (and so carries
/// no credentials); anything else blanks the field.
fn echo_url(value: &str) -> String {
    valid_url(value).unwrap_or_default()
}

impl Values {
    fn from_form(form: &SourceForm) -> Values {
        Values {
            kind: form.kind.clone(),
            name: form.name.trim().to_owned(),
            public_url: echo_url(&form.public_url),
            internal_url: echo_url(&form.internal_url),
        }
    }

    fn from_source(source: &Source) -> Values {
        Values {
            kind: kind_value(source.kind).to_owned(),
            name: source.name.clone(),
            public_url: source.public_url.clone(),
            internal_url: source.internal_url.clone().unwrap_or_default(),
        }
    }
}

// ---------------------------------------------------------------------------
// List
// ---------------------------------------------------------------------------

struct OwnCard {
    id: uuid::Uuid,
    name: String,
    kind: &'static str,
    address: String,
    profiles: String,
}

struct Toggle {
    index: i16,
    name: String,
    initial: String,
    color: String,
    assigned: bool,
}

/// A source granted to the account: name and type only (never address,
/// owner or access content).
struct GrantedCard {
    id: uuid::Uuid,
    name: String,
    kind: &'static str,
    profiles: String,
    toggles: Vec<Toggle>,
    /// The account's accesses of this source, to choose one per profile.
    accesses: Vec<db::GrantedAccess>,
}

#[derive(Template)]
#[template(path = "sources.html")]
struct ListTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    own: Vec<OwnCard>,
    granted: Vec<GrantedCard>,
}

pub async fn list(State(state): State<AppState>, lang: Lang, account: Account) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let me = actor.user_id;
    let loaded = async {
        let sources = db::sources_for_account(&state.db, actor, me).await?;
        let mut accesses = Vec::with_capacity(sources.granted.len());
        for s in &sources.granted {
            accesses.push(db::account_accesses(&state.db, actor, me, s.id).await?);
        }
        Ok::<_, db::Error>((
            sources,
            accesses,
            db::list_profiles(&state.db, actor, me).await?,
            db::profile_source_names(&state.db, actor, me).await?,
        ))
    }
    .await;
    let (sources, accesses, profiles, assigned) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => return internal(lang, e),
    };
    let profiles = chips(t, profiles);
    let names_of = |source: uuid::Uuid| {
        let names: Vec<&str> = profiles
            .iter()
            .filter(|p| {
                assigned
                    .iter()
                    .any(|a| a.source_id == source && a.profile_index == p.index)
            })
            .map(|p| p.name.as_str())
            .collect();
        if names.is_empty() {
            t.source_no_profiles.to_owned()
        } else {
            names.join(", ")
        }
    };
    let own = sources
        .own
        .iter()
        .map(|s| OwnCard {
            id: s.id,
            name: s.name.clone(),
            kind: kind_label(s.kind),
            address: s.public_url.clone(),
            profiles: names_of(s.id),
        })
        .collect();
    let granted = sources
        .granted
        .iter()
        .zip(accesses)
        .map(|(s, accesses)| GrantedCard {
            id: s.id,
            name: s.name.clone(),
            kind: kind_label(s.kind),
            profiles: names_of(s.id),
            accesses,
            toggles: profiles
                .iter()
                .map(|p| Toggle {
                    index: p.index,
                    name: p.name.clone(),
                    initial: p.initial.clone(),
                    color: p.color.clone(),
                    assigned: assigned
                        .iter()
                        .any(|a| a.source_id == s.id && a.profile_index == p.index),
                })
                .collect(),
        })
        .collect();
    let body = layout::render(&ListTemplate {
        t,
        csrf: &account.csrf,
        own,
        granted,
    });
    layout::page(
        lang,
        t.sources_title,
        Some(account.viewer(layout::Nav::Sources)),
        body,
    )
    .into_response()
}

// ---------------------------------------------------------------------------
// Create
// ---------------------------------------------------------------------------

struct KindOption {
    value: &'static str,
    label: &'static str,
    hint: &'static str,
    checked: bool,
}

#[derive(Template)]
#[template(path = "source_new.html")]
struct NewTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    /// Only admins get the internal-address field.
    admin: bool,
    values: Values,
    kinds: Vec<KindOption>,
    error: Option<&'a str>,
}

fn new_page(
    lang: Lang,
    account: &Account,
    status: StatusCode,
    values: Values,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let selected = match values.kind.as_str() {
        kind @ ("plex" | "xtream") => kind,
        _ => "jellyfin",
    };
    let kinds = [
        ("jellyfin", "Jellyfin", t.kind_jellyfin_hint),
        ("plex", "Plex", t.kind_plex_hint),
        ("xtream", "Xtream", t.kind_xtream_hint),
    ]
    .into_iter()
    .map(|(value, label, hint)| KindOption {
        value,
        label,
        hint,
        checked: value == selected,
    })
    .collect();
    let body = layout::render(&NewTemplate {
        t,
        csrf: &account.csrf,
        admin: account.actor.is_admin,
        values,
        kinds,
        error,
    });
    (
        status,
        layout::page(
            lang,
            t.source_new_title,
            Some(account.viewer(layout::Nav::Sources)),
            body,
        ),
    )
        .into_response()
}

pub async fn new_form(lang: Lang, account: Account) -> Response {
    new_page(lang, &account, StatusCode::OK, Values::default(), None)
}

/// The create and edit form. Secrets are only read, never shown again.
#[derive(Deserialize, Default)]
pub struct SourceForm {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    public_url: String,
    #[serde(default)]
    internal_url: String,
    #[serde(default)]
    admin_key: String,
    #[serde(default)]
    xtream_username: String,
    #[serde(default)]
    xtream_password: String,
}

/// An http(s) address with a host and without credentials, query or fragment.
fn valid_url(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > URL_MAX_LEN {
        return None;
    }
    let url = Url::parse(value).ok()?;
    let ok = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    ok.then(|| value.to_owned())
}

pub(super) fn valid_secret(value: &str) -> bool {
    value.len() <= SECRET_MAX_LEN && !value.chars().any(char::is_control)
}

/// Name and addresses of a source.
struct Common {
    name: String,
    public_url: String,
    internal_url: Option<String>,
}

impl SourceForm {
    /// Name and addresses; only admins may set an internal address (it
    /// usually points into the private network).
    fn common(&self, t: &'static Texts, admin: bool) -> Result<Common, &'static str> {
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > NAME_MAX_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(t.error_source_name);
        }
        let public_url = valid_url(&self.public_url).ok_or(t.error_source_url)?;
        let internal_url = match self.internal_url.trim() {
            "" => None,
            _ if !admin => return Err(t.error_internal_url_admin),
            value => Some(valid_url(value).ok_or(t.error_source_url)?),
        };
        Ok(Common {
            name: name.to_owned(),
            public_url,
            internal_url,
        })
    }

    /// Admin key and Xtream login as entered (`None` when left empty).
    fn admin_key(&self, t: &'static Texts) -> Result<Option<String>, &'static str> {
        match self.admin_key.trim() {
            "" => Ok(None),
            key if valid_secret(key) => Ok(Some(key.to_owned())),
            _ => Err(t.error_admin_key),
        }
    }

    fn xtream_login(
        &self,
        t: &'static Texts,
    ) -> Result<(Option<String>, Option<String>), &'static str> {
        let username = self.xtream_username.trim();
        let password = self.xtream_password.as_str();
        if !valid_secret(username) || !valid_secret(password) {
            return Err(t.error_xtream_login);
        }
        let some = |v: &str| (!v.is_empty()).then(|| v.to_owned());
        Ok((some(username), some(password)))
    }
}

pub async fn create(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    Form(form): Form<SourceForm>,
) -> Response {
    let t = lang.texts();
    let values = Values::from_form(&form);
    let kind = match form.kind.as_str() {
        "jellyfin" => SourceType::Jellyfin,
        "plex" => SourceType::Plex,
        "xtream" => SourceType::Xtream,
        // M3U follows in phase 2.
        _ => {
            return new_page(
                lang,
                &account,
                StatusCode::BAD_REQUEST,
                values,
                Some(t.error_source_kind),
            );
        }
    };
    let invalid = |message| {
        new_page(
            lang,
            &account,
            StatusCode::UNPROCESSABLE_ENTITY,
            Values::from_form(&form),
            Some(message),
        )
    };
    let common = match form.common(t, account.actor.is_admin) {
        Ok(common) => common,
        Err(message) => return invalid(message),
    };
    let secret = match kind {
        SourceType::Jellyfin => match form.admin_key(t) {
            Ok(Some(admin_key)) => Some(SourceSecret::JellyfinAdmin { admin_key }),
            Ok(None) => return invalid(t.error_admin_key),
            Err(message) => return invalid(message),
        },
        SourceType::Xtream => match form.xtream_login(t) {
            Ok((Some(username), Some(password))) => {
                Some(SourceSecret::Xtream { username, password })
            }
            Ok(_) => return invalid(t.error_xtream_login),
            Err(message) => return invalid(message),
        },
        SourceType::Plex | SourceType::M3u => None,
    };
    let new = db::NewSource {
        kind,
        name: common.name,
        internal_url: common.internal_url,
        public_url: common.public_url,
        config: json!({}),
        secret: secret.map(|s| s.to_json()),
    };
    let actor = &account.actor;
    let created = async {
        let mut tx = state.db.begin().await?;
        let source =
            db::create_source_in(&mut tx, &state.config.secret_key, actor, actor.user_id, new)
                .await?;
        db::audit(
            &mut *tx,
            actor,
            "source.create",
            &audit_target(source.id),
            json!({ "name": source.name, "type": kind_value(kind) }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(source.id)
    }
    .await;
    match created {
        Ok(id) => see_other(&edit_path(id)),
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Edit page
// ---------------------------------------------------------------------------

/// One profile on the edit page with the state of its access.
struct AccessRow {
    index: i16,
    name: String,
    initial: String,
    color: String,
    assigned: bool,
    status: &'static str,
}

struct PlexConfirm {
    index: i16,
    name: String,
    /// The owner check could not be made (as opposed to: it is the owner token).
    unknown: bool,
}

struct JellyfinUser {
    id: String,
    name: String,
}

#[derive(Template)]
#[template(path = "source_edit.html")]
struct EditTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    id: uuid::Uuid,
    title: String,
    kind: &'static str,
    kind_label: &'static str,
    values: Values,
    error: Option<&'a str>,
    rows: Vec<AccessRow>,
    jellyfin_users: Vec<JellyfinUser>,
    /// Why the Jellyfin users could not be listed.
    jellyfin_error: Option<&'static str>,
    plex_confirm: Option<PlexConfirm>,
    /// Only admins get the internal-address field.
    admin: bool,
}

/// The Jellyfin server's users, listed with the stored admin key; the error
/// is the message to show.
async fn jellyfin_users(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
) -> Result<Vec<(String, String)>, &'static str> {
    let Some(SourceSecret::JellyfinAdmin { admin_key }) = stored_secret(state, actor, source).await
    else {
        return Err(t.jellyfin_users_failed);
    };
    let url = query_url(source).ok_or(t.jellyfin_users_failed)?;
    match within(jellyfin::list_users(&url, &admin_key, policy(state, actor))).await {
        Some(Ok(users)) => Ok(users),
        Some(Err(e)) if net::is_blocked_anyhow(&e) => {
            tracing::info!(source = %source.id, error = "blocked", "Jellyfin-Benutzer nicht ladbar");
            Err(t.test_blocked)
        }
        Some(Err(e)) => {
            tracing::info!(source = %source.id, error = %e, "Jellyfin-Benutzer nicht ladbar");
            Err(t.jellyfin_users_failed)
        }
        None => {
            tracing::info!(source = %source.id, "Jellyfin-Benutzer: Zeitlimit");
            Err(t.jellyfin_users_failed)
        }
    }
}

/// What the edit page shows besides the stored state.
pub(super) struct EditView<'a> {
    pub(super) status: StatusCode,
    values: Values,
    pub(super) error: Option<&'a str>,
    /// Profile whose Plex token needs the acknowledgement, and whether the
    /// owner check was inconclusive.
    plex_confirm: Option<(i16, bool)>,
}

impl EditView<'_> {
    pub(super) fn of(source: &Source) -> EditView<'static> {
        EditView {
            status: StatusCode::OK,
            values: Values::from_source(source),
            error: None,
            plex_confirm: None,
        }
    }
}

/// Renders the edit page of an own source.
pub(super) async fn edit_page(
    state: &AppState,
    lang: Lang,
    account: &Account,
    source: &Source,
    view: EditView<'_>,
) -> Response {
    let EditView {
        status,
        values,
        error,
        plex_confirm,
    } = view;
    let t = lang.texts();
    let actor = &account.actor;
    let me = actor.user_id;
    let loaded = async {
        Ok::<_, db::Error>((
            db::list_profiles(&state.db, actor, me).await?,
            db::source_profiles(&state.db, actor, me, source.id).await?,
        ))
    }
    .await;
    let (profiles, assigned) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => return internal(lang, e),
    };
    let rows: Vec<AccessRow> = chips(t, profiles)
        .into_iter()
        .map(|p| {
            let assigned = assigned.iter().any(|a| a.profile_index == p.index);
            AccessRow {
                index: p.index,
                name: p.name,
                initial: p.initial,
                color: p.color,
                assigned,
                status: if assigned {
                    t.access_own
                } else {
                    t.access_none
                },
            }
        })
        .collect();
    let (jellyfin_users, jellyfin_error) = if source.kind == SourceType::Jellyfin {
        match jellyfin_users(state, t, actor, source).await {
            Ok(users) => (
                users
                    .into_iter()
                    .map(|(id, name)| JellyfinUser { id, name })
                    .collect(),
                None,
            ),
            Err(message) => (Vec::new(), Some(message)),
        }
    } else {
        (Vec::new(), None)
    };
    let plex_confirm = plex_confirm.and_then(|(index, unknown)| {
        rows.iter().find(|r| r.index == index).map(|r| PlexConfirm {
            index,
            name: r.name.clone(),
            unknown,
        })
    });
    let body = layout::render(&EditTemplate {
        t,
        csrf: &account.csrf,
        id: source.id,
        title: source.name.clone(),
        kind: kind_value(source.kind),
        kind_label: kind_label(source.kind),
        values,
        error,
        rows,
        jellyfin_users,
        jellyfin_error,
        plex_confirm,
        admin: actor.is_admin,
    });
    (
        status,
        layout::page(
            lang,
            &source.name,
            Some(account.viewer(layout::Nav::Sources)),
            body,
        ),
    )
        .into_response()
}

pub async fn edit(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
) -> Response {
    let source = match own_source(&state, &account.actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    edit_page(&state, lang, &account, &source, EditView::of(&source)).await
}

pub async fn update(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    Form(form): Form<SourceForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let source = match own_source(&state, actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let checked = async {
        let common = form.common(t, actor.is_admin)?;
        let secret = match source.kind {
            SourceType::Jellyfin => match form.admin_key(t)? {
                Some(admin_key) => {
                    SecretChange::Set(SourceSecret::JellyfinAdmin { admin_key }.to_json())
                }
                None => SecretChange::Keep,
            },
            SourceType::Xtream => match form.xtream_login(t)? {
                (None, None) => SecretChange::Keep,
                // Each field left empty keeps its stored value.
                (username, password) => {
                    let (old_user, old_pass) = match stored_secret(&state, actor, &source).await {
                        Some(SourceSecret::Xtream { username, password }) => {
                            (Some(username), Some(password))
                        }
                        _ => (None, None),
                    };
                    match (username.or(old_user), password.or(old_pass)) {
                        (Some(username), Some(password)) => {
                            SecretChange::Set(SourceSecret::Xtream { username, password }.to_json())
                        }
                        _ => return Err(t.error_xtream_login),
                    }
                }
            },
            SourceType::Plex | SourceType::M3u => SecretChange::Keep,
        };
        Ok((common, secret))
    }
    .await;
    let (common, secret) = match checked {
        Ok(checked) => checked,
        Err(message) => {
            let mut values = Values::from_form(&form);
            values.kind = kind_value(source.kind).to_owned();
            let view = EditView {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                values,
                error: Some(message),
                plex_confirm: None,
            };
            return edit_page(&state, lang, &account, &source, view).await;
        }
    };
    let secret_changed = matches!(secret, SecretChange::Set(_));
    let change = db::UpdateSource {
        name: common.name,
        // Non-admins never see or change the internal address.
        internal_url: if actor.is_admin {
            common.internal_url
        } else {
            source.internal_url.clone()
        },
        public_url: common.public_url,
        config: source.config.clone(),
        secret,
    };
    let instance = db::Instance {
        key: &state.config.secret_key,
        public_url: &state.config.public_url,
    };
    let updated = async {
        let mut tx = state.db.begin().await?;
        let (source, _) = db::update_source_in(&mut tx, instance, actor, id, change).await?;
        db::audit(
            &mut *tx,
            actor,
            "source.update",
            &audit_target(id),
            json!({ "name": source.name, "secret_changed": secret_changed }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match updated {
        Ok(()) => see_other(&edit_path(id)),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

pub async fn delete(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
) -> Response {
    let actor = &account.actor;
    let source = match own_source(&state, actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let deleted = async {
        let mut tx = state.db.begin().await?;
        let affected = db::delete_source_in(&mut tx, &state.config.public_url, actor, id).await?;
        db::audit(
            &mut *tx,
            actor,
            "source.delete",
            &audit_target(id),
            json!({ "name": source.name, "profiles": affected.len() }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match deleted {
        Ok(()) => see_other(LIST_PATH),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Connection test (htmx)
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "source_test.html")]
struct TestTemplate {
    ok: bool,
    text: &'static str,
}

/// Tests the connection over the internal address with the stored secret.
async fn probe(state: &AppState, actor: &Actor, source: &Source) -> Probe {
    let Some(url) = query_url(source) else {
        return Probe::Unreachable;
    };
    let secret = stored_secret(state, actor, source).await;
    let policy = policy(state, actor);
    let check = async {
        match (source.kind, secret) {
            (SourceType::Jellyfin, Some(SourceSecret::JellyfinAdmin { admin_key })) => {
                jellyfin::probe(&url, &admin_key, policy).await
            }
            (SourceType::Plex, _) => plex::probe(&url, policy).await,
            (SourceType::Xtream, Some(SourceSecret::Xtream { username, password })) => {
                xtream::probe(&url, &username, &password, policy).await
            }
            // No stored (or no readable) credential to test with.
            _ => Probe::NoCredential,
        }
    };
    within(check).await.unwrap_or(Probe::Unreachable)
}

pub async fn test(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
) -> Response {
    let t = lang.texts();
    let source = match own_source(&state, &account.actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let outcome = probe(&state, &account.actor, &source).await;
    tracing::info!(source = %id, ?outcome, "Verbindungstest");
    let (ok, text) = match outcome {
        Probe::Connected => (true, t.test_connected),
        Probe::Unreachable => (false, t.test_unreachable),
        Probe::AuthFailed => (false, t.test_auth_failed),
        Probe::Unexpected => (false, t.test_unexpected),
        Probe::Blocked => (false, t.test_blocked),
        Probe::NoCredential => (false, t.test_no_credential),
    };
    Html(layout::render(&TestTemplate { ok, text })).into_response()
}

// ---------------------------------------------------------------------------
// Assignment to a profile
// ---------------------------------------------------------------------------

/// Assign (default) or remove (`action=remove`) a source for one profile:
/// for own sources with the profile's access, for granted sources with one
/// of the account's accesses (`access`). Passwords are only used for the
/// Jellyfin login and never stored or shown.
#[derive(Deserialize, Default)]
pub struct AccessForm {
    #[serde(default)]
    action: String,
    #[serde(default)]
    access: String,
    #[serde(default)]
    jellyfin_user: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    owner_ack: String,
    #[serde(default)]
    xtream_username: String,
    #[serde(default)]
    xtream_password: String,
}

/// Logs the chosen Jellyfin user in once with `password` (used for this
/// login only, never stored or logged) and returns its access.
pub(super) async fn jellyfin_login(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
    user_id: &str,
    password: &str,
) -> Result<AccessCredential, &'static str> {
    let user_id = user_id.trim();
    if user_id.is_empty() {
        return Err(t.error_jellyfin_user);
    }
    if !valid_secret(password) {
        return Err(t.error_jellyfin_login);
    }
    let url = query_url(source).ok_or(t.jellyfin_users_failed)?;
    let users = jellyfin_users(state, t, actor, source).await?;
    let (_, name) = users
        .into_iter()
        .find(|(id, _)| id == user_id)
        .ok_or(t.error_jellyfin_user)?;
    match within(jellyfin::user_token(
        &url,
        &name,
        password,
        policy(state, actor),
    ))
    .await
    {
        Some(Ok(token)) => Ok(AccessCredential::Jellyfin {
            user_id: user_id.to_owned(),
            token,
        }),
        Some(Err(e)) if net::is_blocked_anyhow(&e) => Err(t.test_blocked),
        Some(Err(e)) => {
            tracing::info!(source = %source.id, error = %e, "Jellyfin-Profilzugang: Anmeldung fehlgeschlagen");
            Err(t.error_jellyfin_login)
        }
        None => Err(t.error_jellyfin_login),
    }
}

/// The Plex owner check; a timeout or failure is [`plex::OwnerCheck::Unknown`].
pub(super) async fn owner_check(
    state: &AppState,
    actor: &Actor,
    source: &Source,
    token: &str,
) -> plex::OwnerCheck {
    match query_url(source) {
        Some(url) => within(plex::owner_check(&url, token, policy(state, actor)))
            .await
            .unwrap_or(plex::OwnerCheck::Unknown),
        None => plex::OwnerCheck::Unknown,
    }
}

/// What to do with an assignment request of an own source.
enum Access {
    /// Assign with this access.
    Save(AccessCredential),
    /// Nothing entered for an existing assignment: keep it as it is.
    Keep,
    /// Show the edit page again with this message.
    Invalid(&'static str),
    /// Plex owner token (or one that could not be checked, `true`) without
    /// acknowledgement.
    ConfirmOwner(bool),
}

async fn own_access(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
    form: &AccessForm,
    assigned: bool,
) -> Access {
    match source.kind {
        SourceType::Jellyfin => {
            match jellyfin_login(state, t, actor, source, &form.jellyfin_user, &form.password).await
            {
                Ok(access) => Access::Save(access),
                Err(message) => Access::Invalid(message),
            }
        }
        SourceType::Plex => {
            let token = form.token.trim();
            if token.is_empty() {
                return if assigned {
                    Access::Keep
                } else {
                    Access::Invalid(t.error_plex_token)
                };
            }
            if !valid_secret(token) {
                return Access::Invalid(t.error_plex_token);
            }
            if form.owner_ack.is_empty() {
                match owner_check(state, actor, source, token).await {
                    plex::OwnerCheck::NotOwner => {}
                    plex::OwnerCheck::Owner => return Access::ConfirmOwner(false),
                    plex::OwnerCheck::Unknown => return Access::ConfirmOwner(true),
                }
            }
            Access::Save(AccessCredential::Plex {
                token: token.to_owned(),
            })
        }
        SourceType::Xtream => {
            let username = form.xtream_username.trim();
            let password = form.xtream_password.as_str();
            if !valid_secret(username) || !valid_secret(password) {
                return Access::Invalid(t.error_xtream_login);
            }
            match (username.is_empty(), password.is_empty()) {
                (true, true) if assigned => Access::Keep,
                // No login of its own: the profile's access copies the
                // source-wide one.
                (true, true) => match stored_secret(state, actor, source).await {
                    Some(SourceSecret::Xtream { username, password }) => {
                        Access::Save(AccessCredential::Xtream { username, password })
                    }
                    _ => Access::Invalid(t.error_xtream_login),
                },
                (false, false) => Access::Save(AccessCredential::Xtream {
                    username: username.to_owned(),
                    password: password.to_owned(),
                }),
                _ => Access::Invalid(t.error_xtream_login),
            }
        }
        SourceType::M3u => Access::Invalid(t.error_source_kind),
    }
}

/// Label of the access the per-profile form keeps for profile `index`.
fn profile_access_label(index: i16) -> String {
    format!("Profil {index}")
}

/// Stores `credential` as the access of profile `index` of an own source
/// (created and granted to the account when missing), inside the caller's
/// transaction; returns its id. `AlreadyGranted` when an admin gave that
/// access to another account.
async fn save_profile_access(
    tx: &mut sqlx::PgConnection,
    state: &AppState,
    actor: &Actor,
    source: &Source,
    index: i16,
    credential: &AccessCredential,
) -> Result<uuid::Uuid, db::Error> {
    let key = &state.config.secret_key;
    let label = profile_access_label(index);
    let existing = db::list_accesses_in(&mut *tx, actor, source.id)
        .await?
        .into_iter()
        .find(|a| a.label == label);
    let id = match existing {
        Some(access) if access.state == db::AccessState::Distributed => {
            return Err(db::Error::AlreadyGranted);
        }
        Some(access) => {
            db::update_access_credential_in(&mut *tx, key, actor, access.id, credential).await?;
            access.id
        }
        None => db::create_access_in(&mut *tx, key, actor, source.id, &label, credential).await?,
    };
    db::grant_access_in(&mut *tx, actor, id, actor.user_id).await?;
    Ok(id)
}

pub async fn assign(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    ProfileIndex(index): ProfileIndex,
    Form(form): Form<AccessForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let me = actor.user_id;
    match db::list_profiles(&state.db, actor, me).await {
        Ok(profiles) if profiles.iter().any(|p| p.profile_index == index) => {}
        Ok(_) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let own = match own_source(&state, actor, id).await {
        Ok(own) => own,
        Err(e) => return internal(lang, e),
    };
    // Granted sources: the account's accesses of it (none: not visible).
    let granted = match &own {
        Some(_) => Vec::new(),
        None => match db::account_accesses(&state.db, actor, me, id).await {
            Ok(accesses) if !accesses.is_empty() => accesses,
            Ok(_) => return not_found(),
            Err(e) => return internal(lang, e),
        },
    };
    let back = match own {
        Some(_) => edit_path(id),
        None => LIST_PATH.to_owned(),
    };
    let target = ProfileRef {
        user_id: me,
        profile_index: index,
    };

    if form.action == "remove" {
        let removed = async {
            let mut tx = state.db.begin().await?;
            db::unassign_profile_in(&mut tx, &state.config.public_url, actor, target, id).await?;
            db::audit(
                &mut *tx,
                actor,
                "source.unassign",
                &audit_target(id),
                json!({ "profile": db::profile_audit_target(me, index) }),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, db::Error>(())
        }
        .await;
        return match removed {
            Ok(()) => see_other(&back),
            Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
            Err(e) => internal(lang, e),
        };
    }

    let credential = match &own {
        None => None,
        Some(source) => {
            let assigned = match db::source_profiles(&state.db, actor, me, id).await {
                Ok(rows) => rows.iter().any(|r| r.profile_index == index),
                Err(e) => return internal(lang, e),
            };
            match own_access(&state, t, actor, source, &form, assigned).await {
                Access::Save(credential) => Some(credential),
                Access::Keep => return see_other(&back),
                Access::Invalid(message) => {
                    let view = EditView {
                        status: StatusCode::UNPROCESSABLE_ENTITY,
                        error: Some(message),
                        ..EditView::of(source)
                    };
                    return edit_page(&state, lang, &account, source, view).await;
                }
                Access::ConfirmOwner(unknown) => {
                    let view = EditView {
                        status: StatusCode::UNPROCESSABLE_ENTITY,
                        plex_confirm: Some((index, unknown)),
                        ..EditView::of(source)
                    };
                    return edit_page(&state, lang, &account, source, view).await;
                }
            }
        }
    };
    // A granted source takes one of the account's accesses, chosen in the form.
    let chosen = match &own {
        Some(_) => None,
        None => {
            let chosen = uuid::Uuid::parse_str(form.access.trim())
                .ok()
                .filter(|a| granted.iter().any(|g| g.id == *a));
            match chosen {
                Some(access) => Some(access),
                None => {
                    return (StatusCode::UNPROCESSABLE_ENTITY, t.error_access_required)
                        .into_response();
                }
            }
        }
    };
    let saved = async {
        let mut tx = state.db.begin().await?;
        let access = match (&own, &credential, chosen) {
            (Some(source), Some(credential), _) => {
                save_profile_access(&mut tx, &state, actor, source, index, credential).await?
            }
            (_, _, Some(access)) => access,
            _ => return Err(db::Error::NotFound),
        };
        db::assign_profile_in(&mut tx, &state.config.public_url, actor, target, access).await?;
        db::audit(
            &mut *tx,
            actor,
            "source.assign",
            &audit_target(id),
            json!({
                "profile": db::profile_audit_target(me, index),
                "access": access,
            }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match (saved, &own) {
        (Ok(()), _) => see_other(&back),
        (Err(db::Error::NotFound | db::Error::Forbidden), _) => not_found(),
        (Err(db::Error::AlreadyGranted), Some(source)) => {
            let view = EditView {
                status: StatusCode::CONFLICT,
                error: Some(t.error_access_taken),
                ..EditView::of(source)
            };
            edit_page(&state, lang, &account, source, view).await
        }
        (Err(e), _) => internal(lang, e),
    }
}

#[cfg(test)]
mod tests {
    use super::valid_url;
    #[test]
    fn urls_are_http_without_credentials() {
        for good in [
            "http://192.168.3.28:8096",
            "https://jelly.example.de",
            " https://example.de/jellyfin/ ",
        ] {
            assert_eq!(valid_url(good).as_deref(), Some(good.trim()), "{good}");
        }
        for bad in [
            "",
            "jelly.example.de",
            "ftp://example.de",
            "https://user:pw@example.de",
            "https://user@example.de",
            "https://example.de/?api_key=x",
            "https://example.de/#x",
            "javascript:alert(1)",
        ] {
            assert_eq!(valid_url(bad), None, "{bad}");
        }
    }
}
