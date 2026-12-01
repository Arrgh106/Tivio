//! Source pages under `/manage/quellen`: the account's own sources (create,
//! edit, connection test, delete, submit to Root, the access pool and the
//! profile assignments) and the sources Root granted to it (assign one of
//! its accesses to its profiles only).
//!
//! Only the signed-in account's own sources open here (Root's view of all
//! sources is a separate page): any other id is `404`
//! without data, whether it does not exist, belongs to someone else or is a
//! granted source (those only allow `…/profile/{index}`). The owner sees per
//! access whether it is free, granted to itself or granted to someone else,
//! never to whom. Secrets are never sent back: secret fields are not
//! prefilled, connection tests and errors only name a coarse outcome. Every
//! change writes its audit entry in the same transaction.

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

use super::avatar::Avatar;
use super::profiles::{ProfileIndex, kind_label, not_found};
use super::{Account, layout};
use crate::AppState;
use crate::avatars::Catalog;
use crate::db::{
    self, AccessCredential, AccessState, AccessView, Actor, GrantedAccess, Profile, ProfileRef,
    SecretChange, Source, SourceSecret, SourceStatus, SourceType,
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
        .route("/manage/quellen/{id}/einreichen", post(submit))
        .route("/manage/quellen/{id}/zurueckziehen", post(withdraw))
        .route("/manage/quellen/{id}/zugaenge", post(create_access))
        .route(
            "/manage/quellen/{id}/zugaenge/{access}",
            post(overwrite_access),
        )
        .route(
            "/manage/quellen/{id}/zugaenge/{access}/vergeben",
            post(grant_to_me),
        )
        .route(
            "/manage/quellen/{id}/zugaenge/{access}/zuruecknehmen",
            post(revoke_from_me),
        )
        .route(
            "/manage/quellen/{id}/zugaenge/{access}/loeschen",
            post(delete_access),
        )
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

pub(super) fn kind_value(kind: SourceType) -> &'static str {
    match kind {
        SourceType::Jellyfin => "jellyfin",
        SourceType::Plex => "plex",
        SourceType::Xtream => "xtream",
        SourceType::M3u => "m3u",
    }
}

/// `data-status` value of a source status.
pub(super) fn status_value(status: SourceStatus) -> &'static str {
    match status {
        SourceStatus::Private => "private",
        SourceStatus::Submitted => "submitted",
        SourceStatus::Accepted => "accepted",
        SourceStatus::Rejected => "rejected",
    }
}

pub(super) fn status_label(t: &Texts, status: SourceStatus) -> &'static str {
    match status {
        SourceStatus::Private => t.status_private,
        SourceStatus::Submitted => t.status_submitted,
        SourceStatus::Accepted => t.status_accepted,
        SourceStatus::Rejected => t.status_rejected,
    }
}

/// `None` when `future` takes longer than [`REMOTE_TIMEOUT`].
async fn within<T>(future: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(REMOTE_TIMEOUT, future).await.ok()
}

/// A UUID path parameter; `None` when it is missing or not a UUID.
pub(super) fn uuid_param(params: &HashMap<String, String>, name: &str) -> Option<uuid::Uuid> {
    params
        .get(name)
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
}

/// The `{id}` of a source route; `404` unless it is a UUID.
pub struct SourceId(pub uuid::Uuid);

impl<S: Send + Sync> FromRequestParts<S> for SourceId {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        uuid_param(&params, "id")
            .map(SourceId)
            .ok_or_else(not_found)
    }
}

/// The `{access}` of an access route; `404` unless it is a UUID.
pub struct AccessId(pub uuid::Uuid);

impl<S: Send + Sync> FromRequestParts<S> for AccessId {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        uuid_param(&params, "access")
            .map(AccessId)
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
        .filter(|source| actor.owns(source.owner_user_id)))
}

/// Where the server itself sends its requests.
fn query_url(source: &Source) -> Option<Url> {
    Url::parse(source.internal_url.as_deref().unwrap_or(&source.public_url)).ok()
}

/// Address policy of `source`, from its owner: private addresses only for
/// Root's sources (SSRF guard, see [`crate::net`]); never for an account's.
fn source_policy(state: &AppState, source: &Source) -> NetPolicy {
    owner_policy(state, source.owner_user_id.is_none())
}

/// Address policy of a source: always its owner's, also when Root acts on
/// an account's source (it must not lift the SSRF guard). `root_source`:
/// the source has no owning account.
pub(super) fn owner_policy(state: &AppState, root_source: bool) -> NetPolicy {
    NetPolicy::for_owner(root_source, state.config.allow_private_sources)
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
            tracing::warn!(source = %source.id, error = %e, "Admin-Schlüssel der Quelle nicht lesbar");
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
    pub(super) avatar: Avatar,
}

pub(super) fn chips(t: &Texts, profiles: Vec<Profile>, catalog: &Catalog) -> Vec<ProfileChip> {
    profiles
        .into_iter()
        .map(|p| {
            let name = match p.name.trim() {
                "" => format!("{} {}", t.profile_fallback, p.profile_index),
                name => name.to_owned(),
            };
            ProfileChip {
                index: p.profile_index,
                avatar: Avatar::new(
                    &name,
                    &p.avatar_color_hex,
                    p.avatar_id.as_deref(),
                    p.avatar_url.as_deref(),
                    catalog,
                ),
                name,
            }
        })
        .collect()
}

/// Form values that may be shown again: never a secret, and an address only
/// when it is valid.
#[derive(Default)]
pub(super) struct Values {
    pub(super) kind: String,
    pub(super) name: String,
    pub(super) public_url: String,
    pub(super) internal_url: String,
    /// Only shown for sources of Root.
    pub(super) home_url: String,
}

/// An entered address is shown again only when it is valid (and so carries
/// no credentials); anything else blanks the field.
fn echo_url(value: &str) -> String {
    valid_url(value).unwrap_or_default()
}

impl Values {
    pub(super) fn from_form(form: &SourceForm) -> Values {
        Values {
            kind: form.kind.clone(),
            name: form.name.trim().to_owned(),
            public_url: echo_url(&form.public_url),
            internal_url: echo_url(&form.internal_url),
            home_url: match parse_home_url(&form.home_url) {
                Ok(Some(url)) => home_url_text(&url),
                _ => String::new(),
            },
        }
    }

    pub(super) fn from_source(source: &Source) -> Values {
        Values {
            kind: kind_value(source.kind).to_owned(),
            name: source.name.clone(),
            public_url: source.public_url.clone(),
            internal_url: source.internal_url.clone().unwrap_or_default(),
            home_url: source.home_url.clone().unwrap_or_default(),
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
    status: &'static str,
    status_label: &'static str,
    address: String,
    /// Size of the access pool, with how many are granted to someone else.
    accesses: String,
    profiles: String,
}

struct Toggle {
    index: i16,
    name: String,
    avatar: Avatar,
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
    accesses: Vec<GrantedAccess>,
}

#[derive(Template)]
#[template(path = "sources.html")]
struct ListTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    own: Vec<OwnCard>,
    granted: Vec<GrantedCard>,
}

fn accesses_summary(t: &Texts, accesses: &[AccessView]) -> String {
    let distributed = accesses
        .iter()
        .filter(|a| a.state == AccessState::Distributed)
        .count();
    match (accesses.len(), distributed) {
        (0, _) => t.source_accesses_none.to_owned(),
        (n, 0) => n.to_string(),
        (n, d) => format!("{n} · {d} {}", t.source_accesses_distributed),
    }
}

pub async fn list(State(state): State<AppState>, lang: Lang, account: Account) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let me = account.user_id;
    let loaded = async {
        let sources = db::sources_for_account(&state.db, actor, me).await?;
        let mut pools = Vec::with_capacity(sources.own.len());
        for s in &sources.own {
            pools.push(db::list_accesses(&state.db, actor, s.id).await?);
        }
        let mut accesses = Vec::with_capacity(sources.granted.len());
        for s in &sources.granted {
            accesses.push(db::account_accesses(&state.db, actor, me, s.id).await?);
        }
        Ok::<_, db::Error>((
            sources,
            pools,
            accesses,
            db::list_profiles(&state.db, actor, me).await?,
            db::profile_source_names(&state.db, actor, me).await?,
        ))
    }
    .await;
    let (sources, pools, accesses, profiles, assigned) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => return internal(lang, e),
    };
    let catalog = crate::avatars::catalog_for(&state, &profiles).await;
    let profiles = chips(t, profiles, &catalog);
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
        .zip(pools)
        .map(|(s, pool)| OwnCard {
            id: s.id,
            name: s.name.clone(),
            kind: kind_label(s.kind),
            status: status_value(s.status),
            status_label: status_label(t, s.status),
            address: s.public_url.clone(),
            accesses: accesses_summary(t, &pool),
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
                    avatar: p.avatar.clone(),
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
    /// Only sources of Root get the internal-address field.
    admin: bool,
    values: Values,
    kinds: Vec<KindOption>,
    error: Option<&'a str>,
    target: &'a NewTarget<'a>,
}

/// Where the create form is sent and who will own the source.
pub(super) struct NewTarget<'a> {
    pub(super) action: &'a str,
    pub(super) back: &'a str,
    pub(super) back_label: &'a str,
    /// The future owner is Root (internal address allowed).
    pub(super) owner_is_root: bool,
    /// The future owner's name, when Root creates it for an account.
    pub(super) owner: Option<&'a str>,
    pub(super) nav: layout::Nav,
}

impl NewTarget<'static> {
    fn own(t: &'static Texts) -> NewTarget<'static> {
        NewTarget {
            action: "/manage/quellen/neu",
            back: LIST_PATH,
            back_label: t.back_to_sources,
            owner_is_root: false,
            owner: None,
            nav: layout::Nav::Sources,
        }
    }
}

fn new_page(
    lang: Lang,
    account: &Account,
    status: StatusCode,
    values: Values,
    error: Option<&str>,
) -> Response {
    let target = NewTarget::own(lang.texts());
    new_source_page(
        lang,
        account.viewer(target.nav),
        &target,
        status,
        values,
        error,
    )
}

/// The create form: for an own source of a user account, or Root's for
/// itself or for an account.
pub(super) fn new_source_page(
    lang: Lang,
    viewer: layout::Viewer<'_>,
    target: &NewTarget<'_>,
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
        csrf: viewer.csrf,
        admin: target.owner_is_root,
        values,
        kinds,
        error,
        target,
    });
    (
        status,
        layout::page(lang, t.source_new_title, Some(viewer), body),
    )
        .into_response()
}

pub async fn new_form(lang: Lang, account: Account) -> Response {
    new_page(lang, &account, StatusCode::OK, Values::default(), None)
}

/// The create and edit form. The admin key is only read, never shown again;
/// logins belong to the accesses, not to the source.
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
    /// Only read for sources of Root; ignored for every other source.
    #[serde(default)]
    home_url: String,
    #[serde(default)]
    admin_key: String,
}

/// Longest home network address (the CHECK of migration 20).
pub const HOME_URL_MAX_LEN: usize = 2048;

/// Why a home network address is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeUrlError {
    /// Longer than [`HOME_URL_MAX_LEN`].
    TooLong,
    /// Not an absolute URL.
    Unparsable,
    /// Neither `http` nor `https`.
    Scheme,
    /// No host.
    Host,
    /// User name or password in the address.
    Credentials,
    /// A query or a fragment.
    QueryOrFragment,
}

/// A home network address as entered: empty is `Ok(None)` (always public);
/// otherwise `http`/`https` with a host, without credentials, query or
/// fragment. A path is allowed; trailing slashes are dropped from it. Tivio
/// never calls this address, so no address policy applies.
pub fn parse_home_url(raw: &str) -> Result<Option<Url>, HomeUrlError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.len() > HOME_URL_MAX_LEN {
        return Err(HomeUrlError::TooLong);
    }
    let mut url = Url::parse(raw).map_err(|_| HomeUrlError::Unparsable)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(HomeUrlError::Scheme);
    }
    if !url.host_str().is_some_and(|h| !h.is_empty()) {
        return Err(HomeUrlError::Host);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HomeUrlError::Credentials);
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(HomeUrlError::QueryOrFragment);
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    // Percent-encoding and IDNA can make the stored text longer than the
    // input; the database refuses more than the limit.
    if home_url_text(&url).chars().count() > HOME_URL_MAX_LEN {
        return Err(HomeUrlError::TooLong);
    }
    Ok(Some(url))
}

/// How a home network address is stored and shown: without the trailing
/// slash of an empty path.
pub(super) fn home_url_text(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_owned()
}

/// The internal address of a source of Root as the placeholder of its home
/// network address, when its host is a private IP address (RFC 1918 or an
/// IPv6 unique local address); `None` otherwise (a host name like
/// `jellyfin` only resolves inside Docker).
pub(super) fn home_url_suggestion(internal_url: Option<&str>) -> Option<String> {
    let url = Url::parse(internal_url?).ok()?;
    let private = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_private(),
        url::Host::Ipv6(ip) => (ip.segments()[0] & 0xfe00) == 0xfc00,
        url::Host::Domain(_) => false,
    };
    private.then(|| home_url_text(&url))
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
pub(super) struct Common {
    pub(super) name: String,
    pub(super) public_url: String,
    pub(super) internal_url: Option<String>,
    /// Always `None` unless the source is Root's.
    pub(super) home_url: Option<String>,
}

impl SourceForm {
    /// Name and addresses; only sources of Root may have an internal
    /// address (it usually points into the private network) and a home
    /// network address (for any other source the field is ignored).
    pub(super) fn common(&self, t: &'static Texts, admin: bool) -> Result<Common, &'static str> {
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
        let home_url = if admin {
            parse_home_url(&self.home_url)
                .map_err(|_| t.error_home_url)?
                .map(|url| home_url_text(&url))
        } else {
            None
        };
        Ok(Common {
            name: name.to_owned(),
            public_url,
            internal_url,
            home_url,
        })
    }

    /// The optional Jellyfin admin key as entered (`None` when left empty).
    pub(super) fn admin_key(&self, t: &'static Texts) -> Result<Option<String>, &'static str> {
        match self.admin_key.trim() {
            "" => Ok(None),
            key if valid_secret(key) => Ok(Some(key.to_owned())),
            _ => Err(t.error_admin_key),
        }
    }
}

impl SourceForm {
    /// The new source the form describes, or the status and message to show.
    /// `owner_is_root`: whether an internal address is allowed.
    pub(super) fn new_source(
        &self,
        t: &'static Texts,
        owner_is_root: bool,
    ) -> Result<db::NewSource, (StatusCode, &'static str)> {
        let kind = match self.kind.as_str() {
            "jellyfin" => SourceType::Jellyfin,
            "plex" => SourceType::Plex,
            "xtream" => SourceType::Xtream,
            // M3U follows in phase 2.
            _ => return Err((StatusCode::BAD_REQUEST, t.error_source_kind)),
        };
        let invalid = |message| (StatusCode::UNPROCESSABLE_ENTITY, message);
        let common = self.common(t, owner_is_root).map_err(invalid)?;
        // Only Jellyfin keeps a source-wide secret: the optional admin key.
        let secret = match kind {
            SourceType::Jellyfin => self
                .admin_key(t)
                .map_err(invalid)?
                .map(|admin_key| SourceSecret::JellyfinAdmin { admin_key }),
            SourceType::Plex | SourceType::Xtream | SourceType::M3u => None,
        };
        Ok(db::NewSource {
            kind,
            name: common.name,
            internal_url: common.internal_url,
            home_url: common.home_url,
            public_url: common.public_url,
            config: json!({}),
            secret: secret.map(|s| s.to_json()),
        })
    }
}

/// Creates a source for `owner` (`None`: Root), with its audit entry
/// (`source.create`).
pub(super) async fn store_new_source(
    state: &AppState,
    actor: &Actor,
    owner: Option<db::UserId>,
    new: db::NewSource,
) -> Result<uuid::Uuid, db::Error> {
    let kind = new.kind;
    let home_url_set = new.home_url.is_some();
    let mut tx = state.db.begin().await?;
    let source = db::create_source_in(&mut tx, &state.config.secret_key, actor, owner, new).await?;
    let mut details = json!({
        "name": source.name,
        "type": kind_value(kind),
        "status": status_value(source.status),
    });
    if let Some(owner) = owner.filter(|owner| actor.user_id() != Some(*owner)) {
        details["owner"] = json!(owner);
    }
    // Whether it has one, never the address.
    if home_url_set {
        details["home_url_changed"] = json!(true);
    }
    db::audit(
        &mut *tx,
        actor,
        "source.create",
        &audit_target(source.id),
        details,
    )
    .await?;
    tx.commit().await?;
    Ok(source.id)
}

pub async fn create(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    Form(form): Form<SourceForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    // An account's own source: never an internal address.
    let new = match form.new_source(t, false) {
        Ok(new) => new,
        Err((status, message)) => {
            let values = Values::from_form(&form);
            return new_page(lang, &account, status, values, Some(message));
        }
    };
    match store_new_source(&state, actor, Some(account.user_id), new).await {
        Ok(id) => see_other(&edit_path(id)),
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Edit page
// ---------------------------------------------------------------------------

/// The status card: where the source stands and what the owner may do.
struct StatusPanel {
    value: &'static str,
    label: &'static str,
    text: &'static str,
    /// Label of the submit button, when submitting is possible.
    submit: Option<&'static str>,
    withdraw: bool,
}

impl StatusPanel {
    fn of(t: &'static Texts, source: &Source) -> StatusPanel {
        let status = source.status;
        let (text, submit, withdraw) = match status {
            SourceStatus::Private => (t.status_private_text, Some(t.source_submit), false),
            SourceStatus::Submitted => (t.status_submitted_text, None, true),
            SourceStatus::Accepted => (t.status_accepted_text, None, true),
            SourceStatus::Rejected => (t.status_rejected_text, Some(t.source_resubmit), false),
        };
        StatusPanel {
            value: status_value(status),
            label: status_label(t, status),
            text,
            submit,
            withdraw,
        }
    }
}

/// An access of the pool as its owner sees it: never its content, never
/// who else holds it.
pub(super) struct AccessItem {
    pub(super) id: uuid::Uuid,
    pub(super) label: String,
    /// `data-state`: `free`, `mine` or `distributed`.
    pub(super) state: &'static str,
    pub(super) state_label: &'static str,
    pub(super) state_class: &'static str,
}

impl AccessItem {
    pub(super) fn of(t: &Texts, access: AccessView) -> AccessItem {
        let (state, state_label, state_class) = match access.state {
            AccessState::Free => ("free", t.access_state_free, ""),
            AccessState::Mine | AccessState::GrantedToYou => {
                ("mine", t.access_state_mine, " tag-ok")
            }
            AccessState::Distributed => ("distributed", t.access_state_distributed, " tag-accent"),
        };
        AccessItem {
            id: access.id,
            label: access.label,
            state,
            state_label,
            state_class,
        }
    }
}

/// One profile with the access it uses for this source, if any.
struct ProfileRow {
    index: i16,
    name: String,
    avatar: Avatar,
    current: Option<String>,
}

/// The Plex owner-token acknowledgement: the form to send again.
pub(super) struct PlexConfirm {
    pub(super) action: String,
    /// Label of a new access, carried over (an overwrite keeps its label).
    pub(super) label: Option<String>,
    /// The owner check could not be made (as opposed to: it is the owner token).
    pub(super) unknown: bool,
    /// Where "cancel" leads.
    pub(super) cancel: String,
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
    status: StatusPanel,
    values: Values,
    error: Option<&'a str>,
    accesses: Vec<AccessItem>,
    /// Accesses granted to the account, the choice for its profiles.
    mine: Vec<GrantedAccess>,
    profiles: Vec<ProfileRow>,
    /// Users of the Jellyfin server (with an admin key), to choose from.
    jellyfin_users: Vec<String>,
    /// Why the Jellyfin users could not be listed.
    jellyfin_error: Option<&'static str>,
    confirm: Option<PlexConfirm>,
    label_max: usize,
}

/// The Jellyfin server's user names, listed with the stored admin key:
/// `Ok(None)` without a key, the error is the message to show.
pub(super) async fn jellyfin_users(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
) -> Result<Option<Vec<String>>, &'static str> {
    let Some(SourceSecret::JellyfinAdmin { admin_key }) = stored_secret(state, actor, source).await
    else {
        return Ok(None);
    };
    let url = query_url(source).ok_or(t.jellyfin_users_failed)?;
    match within(jellyfin::list_users(
        &url,
        &admin_key,
        source_policy(state, source),
    ))
    .await
    {
        Some(Ok(users)) => Ok(Some(users.into_iter().map(|(_, name)| name).collect())),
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
    confirm: Option<PlexConfirm>,
}

impl EditView<'_> {
    pub(super) fn of(source: &Source) -> EditView<'static> {
        EditView {
            status: StatusCode::OK,
            values: Values::from_source(source),
            error: None,
            confirm: None,
        }
    }

    fn failed<'a>(source: &Source, status: StatusCode, error: &'a str) -> EditView<'a> {
        EditView {
            status,
            error: Some(error),
            ..EditView::of(source)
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
        confirm,
    } = view;
    let t = lang.texts();
    let actor = &account.actor;
    let me = account.user_id;
    let loaded = async {
        Ok::<_, db::Error>((
            db::list_accesses(&state.db, actor, source.id).await?,
            db::account_accesses(&state.db, actor, me, source.id).await?,
            db::list_profiles(&state.db, actor, me).await?,
            db::source_profiles(&state.db, actor, me, source.id).await?,
        ))
    }
    .await;
    let (pool, mine, profiles, assigned) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => return internal(lang, e),
    };
    let catalog = crate::avatars::catalog_for(state, &profiles).await;
    let profiles = chips(t, profiles, &catalog)
        .into_iter()
        .map(|p| ProfileRow {
            current: assigned
                .iter()
                .find(|a| a.profile_index == p.index)
                .map(|a| a.access_label.clone()),
            index: p.index,
            name: p.name,
            avatar: p.avatar,
        })
        .collect();
    let (jellyfin_users, jellyfin_error) = if source.kind == SourceType::Jellyfin {
        match jellyfin_users(state, t, actor, source).await {
            Ok(users) => (users.unwrap_or_default(), None),
            Err(message) => (Vec::new(), Some(message)),
        }
    } else {
        (Vec::new(), None)
    };
    let body = layout::render(&EditTemplate {
        t,
        csrf: &account.csrf,
        id: source.id,
        title: source.name.clone(),
        kind: kind_value(source.kind),
        kind_label: kind_label(source.kind),
        status: StatusPanel::of(t, source),
        values,
        error,
        accesses: pool.into_iter().map(|a| AccessItem::of(t, a)).collect(),
        mine,
        profiles,
        jellyfin_users,
        jellyfin_error,
        confirm,
        label_max: db::ACCESS_LABEL_MAX_CHARS,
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
    let checked = (|| {
        let common = form.common(t, false)?;
        let secret = match source.kind {
            SourceType::Jellyfin => match form.admin_key(t)? {
                Some(admin_key) => {
                    SecretChange::Set(SourceSecret::JellyfinAdmin { admin_key }.to_json())
                }
                None => SecretChange::Keep,
            },
            SourceType::Plex | SourceType::Xtream | SourceType::M3u => SecretChange::Keep,
        };
        Ok((common, secret))
    })();
    let (common, secret) = match checked {
        Ok(checked) => checked,
        Err(message) => {
            let mut values = Values::from_form(&form);
            values.kind = kind_value(source.kind).to_owned();
            let view = EditView {
                values,
                ..EditView::failed(&source, StatusCode::UNPROCESSABLE_ENTITY, message)
            };
            return edit_page(&state, lang, &account, &source, view).await;
        }
    };
    let change = db::UpdateSource {
        name: common.name,
        // Accounts never see or change the internal address (Root sets it
        // in the administration).
        internal_url: source.internal_url.clone(),
        // Sources of accounts never have one.
        home_url: source.home_url.clone(),
        public_url: common.public_url,
        config: source.config.clone(),
        secret,
    };
    match store_source_update(&state, actor, &source, change).await {
        Ok(()) => see_other(&edit_path(id)),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// Saves a changed source with its audit entry (`source.update`): whether
/// the secret changed and, only when it did, that the home network address
/// changed (never the address).
pub(super) async fn store_source_update(
    state: &AppState,
    actor: &Actor,
    before: &Source,
    change: db::UpdateSource,
) -> Result<(), db::Error> {
    let id = before.id;
    let secret_changed = matches!(change.secret, SecretChange::Set(_));
    let home_url_changed = before.home_url != change.home_url;
    let instance = db::Instance {
        key: &state.config.secret_key,
        public_url: &state.config.public_url,
    };
    let mut tx = state.db.begin().await?;
    let (source, _) = db::update_source_in(&mut tx, instance, actor, id, change).await?;
    let mut details = json!({ "name": source.name, "secret_changed": secret_changed });
    if home_url_changed {
        details["home_url_changed"] = json!(true);
    }
    db::audit(&mut *tx, actor, "source.update", &audit_target(id), details).await?;
    tx.commit().await?;
    Ok(())
}

/// Deletes a source with its audit entry (`source.delete`); the dropped
/// grants are audited in [`db::delete_source_in`].
pub(super) async fn store_source_delete(
    state: &AppState,
    actor: &Actor,
    source: &Source,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    let affected =
        db::delete_source_in(&mut tx, &state.config.public_url, actor, source.id).await?;
    db::audit(
        &mut *tx,
        actor,
        "source.delete",
        &audit_target(source.id),
        json!({ "name": source.name, "profiles": affected.len() }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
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
    match store_source_delete(&state, actor, &source).await {
        Ok(()) => see_other(LIST_PATH),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Status: submit to the admin, withdraw
// ---------------------------------------------------------------------------

/// A status change of a source (see [`db::SourceStatus`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusChange {
    /// The owner submits it to the admin.
    Submit,
    /// The owner takes it back.
    Withdraw,
    /// The admin accepts it.
    Accept,
    /// The admin rejects it.
    Reject,
}

/// Changes the status of a source with its audit entry (`source.submit`,
/// `.withdraw`, `.accept`, `.reject`); dropped grants are audited in the db
/// layer.
pub(super) async fn store_status(
    state: &AppState,
    actor: &Actor,
    source: &Source,
    change: StatusChange,
) -> Result<(), db::Error> {
    let public_url = &state.config.public_url;
    let id = source.id;
    let mut tx = state.db.begin().await?;
    let (affected, action) = match change {
        StatusChange::Submit => (
            db::submit_source_in(&mut tx, public_url, actor, id).await?,
            "source.submit",
        ),
        StatusChange::Withdraw => (
            db::withdraw_source_in(&mut tx, public_url, actor, id).await?,
            "source.withdraw",
        ),
        StatusChange::Accept => (
            db::accept_source_in(&mut tx, public_url, actor, id).await?,
            "source.accept",
        ),
        StatusChange::Reject => (
            db::reject_source_in(&mut tx, public_url, actor, id).await?,
            "source.reject",
        ),
    };
    db::audit(
        &mut *tx,
        actor,
        action,
        &audit_target(id),
        json!({
            "name": source.name,
            "from": status_value(source.status),
            "profiles": affected.len(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn change_status(
    state: &AppState,
    lang: Lang,
    account: &Account,
    id: uuid::Uuid,
    submit: bool,
) -> Response {
    let actor = &account.actor;
    let source = match own_source(state, actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let change = if submit {
        StatusChange::Submit
    } else {
        StatusChange::Withdraw
    };
    match store_status(state, actor, &source, change).await {
        Ok(()) => see_other(&edit_path(id)),
        // Not possible from this status (or an admin's source).
        Err(db::Error::Invalid(_)) => {
            let view = EditView::failed(
                &source,
                StatusCode::CONFLICT,
                lang.texts().error_status_change,
            );
            edit_page(state, lang, account, &source, view).await
        }
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

pub async fn submit(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
) -> Response {
    change_status(&state, lang, &account, id, true).await
}

pub async fn withdraw(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
) -> Response {
    change_status(&state, lang, &account, id, false).await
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

/// Tests the connection over the internal address (with `policy`, the
/// address rules of the source's owner): Jellyfin with the stored admin key,
/// Plex and Xtream for reachability (their logins are in the accesses and
/// checked when one is added).
async fn probe(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
    policy: NetPolicy,
) -> (bool, &'static str) {
    let Some(url) = query_url(source) else {
        return (false, t.test_unreachable);
    };
    let outcome = match source.kind {
        SourceType::Jellyfin => match stored_secret(state, actor, source).await {
            Some(SourceSecret::JellyfinAdmin { admin_key }) => {
                within(jellyfin::probe(&url, &admin_key, policy)).await
            }
            _ => return (false, t.test_no_admin_key),
        },
        SourceType::Plex => within(plex::probe(&url, policy)).await,
        // A panel answering a login without credentials is reachable.
        SourceType::Xtream => match within(xtream::probe(&url, "", "", policy)).await {
            Some(Probe::Connected | Probe::AuthFailed) => return (true, t.test_reachable),
            other => other,
        },
        SourceType::M3u => Some(Probe::NoCredential),
    };
    let outcome = outcome.unwrap_or(Probe::Unreachable);
    tracing::info!(source = %source.id, ?outcome, "Verbindungstest");
    probe_text(t, outcome)
}

fn probe_text(t: &'static Texts, outcome: Probe) -> (bool, &'static str) {
    match outcome {
        Probe::Connected => (true, t.test_connected),
        Probe::Unreachable => (false, t.test_unreachable),
        Probe::AuthFailed => (false, t.test_auth_failed),
        Probe::Unexpected => (false, t.test_unexpected),
        Probe::Blocked => (false, t.test_blocked),
        Probe::NoCredential => (false, t.test_no_credential),
    }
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
    let policy = source_policy(&state, &source);
    test_response(&state, t, &account.actor, &source, policy).await
}

/// The htmx answer of a connection test (see [`probe`]).
pub(super) async fn test_response(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
    policy: NetPolicy,
) -> Response {
    let (ok, text) = probe(state, t, actor, source, policy).await;
    Html(layout::render(&TestTemplate { ok, text })).into_response()
}

// ---------------------------------------------------------------------------
// Accesses: create, overwrite, grant to me, take back, delete
// ---------------------------------------------------------------------------

/// The access form. Passwords are only used for the Jellyfin login or the
/// Xtream check; nothing entered is shown again except the label.
#[derive(Deserialize, Default)]
pub struct AccessForm {
    #[serde(default)]
    label: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    owner_ack: String,
}

impl AccessForm {
    /// The label as entered (checked with [`access_label`]).
    pub(super) fn label(&self) -> &str {
        &self.label
    }
}

/// The result of checking an access form against the server.
pub(super) enum CheckedAccess {
    Valid(AccessCredential),
    /// Show the page again with this message.
    Invalid(&'static str),
    /// A Plex owner token (or one that could not be checked, `unknown`)
    /// without acknowledgement.
    ConfirmOwner {
        unknown: bool,
    },
}

/// A trimmed access label, at most [`db::ACCESS_LABEL_MAX_CHARS`] long.
pub(super) fn access_label(t: &'static Texts, label: &str) -> Result<String, &'static str> {
    let label = label.trim();
    if label.is_empty()
        || label.chars().count() > db::ACCESS_LABEL_MAX_CHARS
        || label.chars().any(char::is_control)
    {
        return Err(t.error_access_label);
    }
    Ok(label.to_owned())
}

/// The Plex owner check; a timeout or failure is [`plex::OwnerCheck::Unknown`].
async fn owner_check(url: &Url, token: &str, policy: NetPolicy) -> plex::OwnerCheck {
    within(plex::owner_check(url, token, policy))
        .await
        .unwrap_or(plex::OwnerCheck::Unknown)
}

/// Turns the entered login into the content of an access, asking the server
/// (with `policy`, the address rules of the source's owner):
/// - Jellyfin: signs in once with username and password and keeps the
///   user id and token (the password is never stored or logged);
/// - Plex: the token, after the owner check (or its acknowledgement);
/// - Xtream: username and password, after a login test.
pub(super) async fn check_access(
    t: &'static Texts,
    source: &Source,
    policy: NetPolicy,
    form: &AccessForm,
) -> CheckedAccess {
    use CheckedAccess::{ConfirmOwner, Invalid, Valid};
    let Some(url) = query_url(source) else {
        return Invalid(t.test_unreachable);
    };
    match source.kind {
        SourceType::Jellyfin => {
            let username = form.username.trim();
            if username.is_empty() || !valid_secret(username) || !valid_secret(&form.password) {
                return Invalid(t.error_jellyfin_username);
            }
            match within(jellyfin::login(&url, username, &form.password, policy)).await {
                Some(Ok((user_id, token))) => Valid(AccessCredential::Jellyfin { user_id, token }),
                Some(Err(e)) if net::is_blocked_anyhow(&e) => Invalid(t.test_blocked),
                Some(Err(e)) => {
                    tracing::info!(source = %source.id, error = %e, "Jellyfin-Zugang: Anmeldung fehlgeschlagen");
                    Invalid(t.error_jellyfin_login)
                }
                None => Invalid(t.test_unreachable),
            }
        }
        SourceType::Plex => {
            let token = form.token.trim();
            if token.is_empty() || !valid_secret(token) {
                return Invalid(t.error_plex_token);
            }
            if net::check_url(&url, policy).is_err() {
                return Invalid(t.test_blocked);
            }
            if form.owner_ack.is_empty() {
                match owner_check(&url, token, policy).await {
                    plex::OwnerCheck::NotOwner => {}
                    plex::OwnerCheck::Owner => return ConfirmOwner { unknown: false },
                    plex::OwnerCheck::Unknown => return ConfirmOwner { unknown: true },
                }
            }
            Valid(AccessCredential::Plex {
                token: token.to_owned(),
            })
        }
        SourceType::Xtream => {
            let username = form.username.trim();
            let password = form.password.as_str();
            if username.is_empty()
                || password.is_empty()
                || !valid_secret(username)
                || !valid_secret(password)
            {
                return Invalid(t.error_login_required);
            }
            match within(xtream::probe(&url, username, password, policy)).await {
                Some(Probe::Connected) => Valid(AccessCredential::Xtream {
                    username: username.to_owned(),
                    password: password.to_owned(),
                }),
                Some(outcome) => Invalid(probe_text(t, outcome).1),
                None => Invalid(t.test_unreachable),
            }
        }
        SourceType::M3u => Invalid(t.error_source_kind),
    }
}

/// An own source and one access of its pool; `None` for anything else (the
/// handlers answer `404`).
async fn own_access(
    state: &AppState,
    actor: &Actor,
    id: uuid::Uuid,
    access: uuid::Uuid,
) -> Result<Option<(Source, AccessView)>, db::Error> {
    let Some(source) = own_source(state, actor, id).await? else {
        return Ok(None);
    };
    Ok(db::list_accesses(&state.db, actor, id)
        .await?
        .into_iter()
        .find(|a| a.id == access)
        .map(|view| (source, view)))
}

/// The page again after a failed check of the access form.
async fn access_refused(
    state: &AppState,
    lang: Lang,
    account: &Account,
    source: &Source,
    checked: CheckedAccess,
    action: String,
    label: Option<String>,
) -> Response {
    let view = match checked {
        CheckedAccess::Invalid(message) => {
            EditView::failed(source, StatusCode::UNPROCESSABLE_ENTITY, message)
        }
        CheckedAccess::ConfirmOwner { unknown } => EditView {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            confirm: Some(PlexConfirm {
                action,
                label,
                unknown,
                cancel: edit_path(source.id),
            }),
            ..EditView::of(source)
        },
        CheckedAccess::Valid(_) => unreachable!("only refusals are shown"),
    };
    edit_page(state, lang, account, source, view).await
}

pub async fn create_access(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    Form(form): Form<AccessForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let source = match own_source(&state, actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let refused = |message| EditView::failed(&source, StatusCode::UNPROCESSABLE_ENTITY, message);
    let label = match access_label(t, &form.label) {
        Ok(label) => label,
        Err(message) => return edit_page(&state, lang, &account, &source, refused(message)).await,
    };
    // A taken label is refused before the server is asked.
    match db::list_accesses(&state.db, actor, id).await {
        Ok(pool) if pool.iter().any(|a| a.label == label) => {
            let view = refused(t.error_access_label_taken);
            return edit_page(&state, lang, &account, &source, view).await;
        }
        Ok(_) => {}
        Err(e) => return internal(lang, e),
    }
    let credential = match check_access(t, &source, source_policy(&state, &source), &form).await {
        CheckedAccess::Valid(credential) => credential,
        checked => {
            let action = format!("{}/zugaenge", edit_path(id));
            return access_refused(
                &state,
                lang,
                &account,
                &source,
                checked,
                action,
                Some(label),
            )
            .await;
        }
    };
    match store_access(&state, actor, id, &label, &credential).await {
        Ok(()) => see_other(&edit_path(id)),
        // Taken meanwhile (the label was checked above).
        Err(db::Error::Invalid(_)) => {
            let view = refused(t.error_access_label_taken);
            edit_page(&state, lang, &account, &source, view).await
        }
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

pub async fn overwrite_access(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    AccessId(access): AccessId,
    Form(form): Form<AccessForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let (source, view) = match own_access(&state, actor, id, access).await {
        Ok(Some(found)) => found,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let credential = match check_access(t, &source, source_policy(&state, &source), &form).await {
        CheckedAccess::Valid(credential) => credential,
        checked => {
            let action = format!("{}/zugaenge/{access}", edit_path(id));
            return access_refused(&state, lang, &account, &source, checked, action, None).await;
        }
    };
    match store_credential(&state, actor, id, &view, &credential).await {
        Ok(()) => see_other(&edit_path(id)),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

pub async fn grant_to_me(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    AccessId(access): AccessId,
) -> Response {
    let actor = &account.actor;
    let (source, view) = match own_access(&state, actor, id, access).await {
        Ok(Some(found)) => found,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    if view.state == AccessState::Mine {
        return see_other(&edit_path(id));
    }
    match store_grant(&state, actor, id, &view, account.user_id).await {
        Ok(()) => see_other(&edit_path(id)),
        // Never moved away from the account the admin gave it to.
        Err(db::Error::AlreadyGranted) => {
            let view = EditView::failed(
                &source,
                StatusCode::CONFLICT,
                lang.texts().error_access_taken,
            );
            edit_page(&state, lang, &account, &source, view).await
        }
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// Takes the owner's own grant back (the dropped grant is audited in
/// [`db::revoke_grant_in`]); a grant to someone else is not the owner's to
/// take (`404`).
pub async fn revoke_from_me(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    AccessId(access): AccessId,
) -> Response {
    let actor = &account.actor;
    match own_access(&state, actor, id, access).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let revoked = async {
        let mut tx = state.db.begin().await?;
        db::revoke_grant_in(&mut tx, &state.config.public_url, actor, access).await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match revoked {
        Ok(()) => see_other(&edit_path(id)),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// Deletes an access, also a distributed one: its grant and assignments go
/// (audited in [`db::delete_access_in`]).
pub async fn delete_access(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    AccessId(access): AccessId,
) -> Response {
    let actor = &account.actor;
    let view = match own_access(&state, actor, id, access).await {
        Ok(Some((_, view))) => view,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    match store_access_delete(&state, actor, id, &view).await {
        Ok(()) => see_other(&edit_path(id)),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// Adds an access to the pool of `source`, with its audit entry
/// (`access.create`).
pub(super) async fn store_access(
    state: &AppState,
    actor: &Actor,
    source: uuid::Uuid,
    label: &str,
    credential: &AccessCredential,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    let key = &state.config.secret_key;
    let access = db::create_access_in(&mut tx, key, actor, source, label, credential).await?;
    db::audit(
        &mut *tx,
        actor,
        "access.create",
        &db::access_audit_target(access),
        json!({ "source": source, "label": label }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Overwrites the content of an access, with its audit entry
/// (`access.update`, never the content).
pub(super) async fn store_credential(
    state: &AppState,
    actor: &Actor,
    source: uuid::Uuid,
    access: &AccessView,
    credential: &AccessCredential,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    let key = &state.config.secret_key;
    db::update_access_credential_in(&mut tx, key, actor, access.id, credential).await?;
    db::audit(
        &mut *tx,
        actor,
        "access.update",
        &db::access_audit_target(access.id),
        json!({ "source": source, "label": access.label }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Grants an access to `to`, with its audit entry (`access.grant`).
pub(super) async fn store_grant(
    state: &AppState,
    actor: &Actor,
    source: uuid::Uuid,
    access: &AccessView,
    to: db::UserId,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    db::grant_access_in(&mut tx, actor, access.id, to).await?;
    db::audit(
        &mut *tx,
        actor,
        "access.grant",
        &db::access_audit_target(access.id),
        json!({ "source": source, "label": access.label, "to": to }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Deletes an access with its audit entry (`access.delete`); a dropped
/// grant is audited in [`db::delete_access_in`].
pub(super) async fn store_access_delete(
    state: &AppState,
    actor: &Actor,
    source: uuid::Uuid,
    access: &AccessView,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    let affected =
        db::delete_access_in(&mut tx, &state.config.public_url, actor, access.id).await?;
    db::audit(
        &mut *tx,
        actor,
        "access.delete",
        &db::access_audit_target(access.id),
        json!({ "source": source, "label": access.label, "profiles": affected.len() }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Assignment to a profile
// ---------------------------------------------------------------------------

/// Assign (default) or remove (`action=remove`) a source for one profile,
/// always with one of the accesses granted to the account (`access`),
/// chosen explicitly.
#[derive(Deserialize, Default)]
pub struct AssignForm {
    #[serde(default)]
    action: String,
    #[serde(default)]
    access: String,
}

pub async fn assign(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    ProfileIndex(index): ProfileIndex,
    Form(form): Form<AssignForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let me = account.user_id;
    match db::list_profiles(&state.db, actor, me).await {
        Ok(profiles) if profiles.iter().any(|p| p.profile_index == index) => {}
        Ok(_) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let own = match own_source(&state, actor, id).await {
        Ok(own) => own,
        Err(e) => return internal(lang, e),
    };
    // The account's accesses of this source; without any, a foreign source
    // is not visible.
    let choices = match db::account_accesses(&state.db, actor, me, id).await {
        Ok(choices) if own.is_none() && choices.is_empty() => return not_found(),
        Ok(choices) => choices,
        Err(e) => return internal(lang, e),
    };
    let back = match own {
        Some(_) => edit_path(id),
        None => LIST_PATH.to_owned(),
    };
    let target = ProfileRef {
        user_id: me,
        profile_index: index,
    };

    if form.removes() {
        return match store_unassignment(&state, actor, target, id).await {
            Ok(()) => see_other(&back),
            Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
            Err(e) => internal(lang, e),
        };
    }

    let Some(access) = form.chosen(&choices) else {
        return match &own {
            Some(source) => {
                let view = EditView::failed(
                    source,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    t.error_access_required,
                );
                edit_page(&state, lang, &account, source, view).await
            }
            None => (StatusCode::UNPROCESSABLE_ENTITY, t.error_access_required).into_response(),
        };
    };
    match store_assignment(&state, actor, target, id, access).await {
        Ok(()) => see_other(&back),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

impl AssignForm {
    /// Removing (`action=remove`) instead of assigning.
    pub(super) fn removes(&self) -> bool {
        self.action == "remove"
    }

    /// The chosen access, if it is one of `choices` (the accesses granted to
    /// the profile's account).
    pub(super) fn chosen(&self, choices: &[GrantedAccess]) -> Option<uuid::Uuid> {
        uuid::Uuid::parse_str(self.access.trim())
            .ok()
            .filter(|a| choices.iter().any(|c| c.id == *a))
    }
}

/// Connects a profile with an access of `source`, with its audit entry
/// (`source.assign`).
pub(super) async fn store_assignment(
    state: &AppState,
    actor: &Actor,
    profile: ProfileRef,
    source: uuid::Uuid,
    access: uuid::Uuid,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    db::assign_profile_in(&mut tx, &state.config.public_url, actor, profile, access).await?;
    db::audit(
        &mut *tx,
        actor,
        "source.assign",
        &audit_target(source),
        json!({
            "profile": db::profile_audit_target(profile.user_id, profile.profile_index),
            "access": access,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Removes `source` from a profile, with its audit entry (`source.unassign`).
pub(super) async fn store_unassignment(
    state: &AppState,
    actor: &Actor,
    profile: ProfileRef,
    source: uuid::Uuid,
) -> Result<(), db::Error> {
    let mut tx = state.db.begin().await?;
    db::unassign_profile_in(&mut tx, &state.config.public_url, actor, profile, source).await?;
    db::audit(
        &mut *tx,
        actor,
        "source.unassign",
        &audit_target(source),
        json!({ "profile": db::profile_audit_target(profile.user_id, profile.profile_index) }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HOME_URL_MAX_LEN, HomeUrlError, home_url_suggestion, home_url_text, parse_home_url,
        valid_url,
    };

    #[test]
    fn home_urls_are_http_with_host_without_credentials() {
        let text = |raw: &str| parse_home_url(raw).map(|url| url.map(|u| home_url_text(&u)));
        assert_eq!(text(""), Ok(None));
        assert_eq!(text("   "), Ok(None));
        for (raw, stored) in [
            ("http://192.168.3.28:8096", "http://192.168.3.28:8096"),
            ("http://192.168.3.28:8096/", "http://192.168.3.28:8096"),
            (" https://jelly.lan/base/ ", "https://jelly.lan/base"),
            ("https://jelly.lan/base//", "https://jelly.lan/base"),
            ("http://[fd00::1]:8096", "http://[fd00::1]:8096"),
        ] {
            assert_eq!(text(raw), Ok(Some(stored.to_owned())), "{raw}");
        }
        for (raw, error) in [
            ("ftp://x", HomeUrlError::Scheme),
            ("javascript:alert(1)", HomeUrlError::Scheme),
            ("http://", HomeUrlError::Unparsable),
            ("jelly.lan", HomeUrlError::Unparsable),
            ("http://user:pw@host", HomeUrlError::Credentials),
            ("http://user@host", HomeUrlError::Credentials),
            ("http://host/?a=1", HomeUrlError::QueryOrFragment),
            ("http://host/#x", HomeUrlError::QueryOrFragment),
        ] {
            assert_eq!(text(raw), Err(error), "{raw}");
        }
        let long = format!("http://host/{}", "a".repeat(2048));
        assert_eq!(text(&long), Err(HomeUrlError::TooLong));
        // Short input whose stored (percent-encoded) text is too long:
        // 400 × `ä` are 800 bytes, stored as 2400 characters `%C3%A4`.
        let expands = format!("http://host/{}", "ä".repeat(400));
        assert!(expands.len() < HOME_URL_MAX_LEN);
        assert_eq!(text(&expands), Err(HomeUrlError::TooLong));
        // Right at the limit after encoding is still fine.
        let prefix = "http://host/";
        let fits = format!(
            "{prefix}{}",
            "ä".repeat((HOME_URL_MAX_LEN - prefix.len()) / 6)
        );
        assert!(text(&fits).unwrap().unwrap().chars().count() <= HOME_URL_MAX_LEN);
    }

    #[test]
    fn only_private_ip_internal_urls_are_suggested() {
        for (internal, suggestion) in [
            (
                Some("http://192.168.3.28:8096"),
                Some("http://192.168.3.28:8096"),
            ),
            (
                Some("http://10.0.0.5:32400/"),
                Some("http://10.0.0.5:32400"),
            ),
            (Some("http://[fd12::5]:8096"), Some("http://[fd12::5]:8096")),
            (Some("http://jellyfin:8096"), None),
            (Some("http://127.0.0.1:8096"), None),
            (Some("https://jelly.example"), None),
            (Some("kaputt"), None),
            (None, None),
        ] {
            assert_eq!(
                home_url_suggestion(internal).as_deref(),
                suggestion,
                "{internal:?}"
            );
        }
    }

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
