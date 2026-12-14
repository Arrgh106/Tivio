//! Root's management of sources under `/manage/verwaltung`:
//!
//! - the submissions (`…/einreichungen`): accept or reject;
//! - Root's own sources (`…/quellen/neu`): created accepted, they may reach
//!   private addresses;
//! - every source's page (`…/quellen/{id}`): status, name and addresses,
//!   accesses (create, overwrite) and their grants to any account;
//! - the sources of one account (`…/konten/{id}/quellen`): its own sources,
//!   the sources granted to it, creating a source for it and the profile
//!   assignments, never preselected.
//!
//! Root only ([`Admin`]); every user session gets `404` like an unknown page,
//! also for the htmx partials (connection test). The rights themselves are
//! checked in the db functions (R16): grants only at accepted sources (Root's
//! own always are), accesses deleted only by the owner. Access checks against
//! a server use the address policy of the source's owner (private addresses
//! only for Root's sources), so the SSRF guard holds for account sources.
//! Credentials are never shown.
//! Every change writes its audit entry in the same transaction, through the
//! helpers shared with the owner's pages ([`super::sources`]).

use std::collections::HashMap;

use askama::Template;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;

use super::admin::{Admin, Target, label};
use super::profiles::{ProfileIndex, kind_label, not_found};
use super::sources::{
    self, AccessForm, AccessId, AccessItem, AssignForm, CheckedAccess, NewTarget, PlexConfirm,
    SourceForm, SourceId, StatusChange, Values, see_other, status_label, status_value,
};
use super::{Root, layout};
use crate::AppState;
use crate::db::{
    self, AccessView, AccountRow, Actor, GrantedAccess, ProfileRef, SecretChange, Source,
    SourceStatus, SourceType, UserId,
};
use crate::i18n::{Lang, Texts};

const SUBMISSIONS_PATH: &str = "/manage/verwaltung/einreichungen";
const SOURCES_PATH: &str = "/manage/verwaltung/quellen";
const NEW_ROOT_SOURCE_PATH: &str = "/manage/verwaltung/quellen/neu";
const MEDIATHEK_PATH: &str = "/manage/verwaltung/quellen/mediathek";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(SUBMISSIONS_PATH, get(submissions))
        .route(NEW_ROOT_SOURCE_PATH, get(new_root_form).post(create_root))
        .route(MEDIATHEK_PATH, post(create_mediathek))
        .route("/manage/verwaltung/quellen/{id}", get(page).post(update))
        .route("/manage/verwaltung/quellen/{id}/annehmen", post(accept))
        .route("/manage/verwaltung/quellen/{id}/ablehnen", post(reject))
        .route("/manage/verwaltung/quellen/{id}/test", post(test))
        .route("/manage/verwaltung/quellen/{id}/loeschen", post(delete))
        .route(
            "/manage/verwaltung/quellen/{id}/zugaenge",
            post(create_access),
        )
        .route(
            "/manage/verwaltung/quellen/{id}/zugaenge/{access}",
            post(overwrite_access),
        )
        .route(
            "/manage/verwaltung/quellen/{id}/zugaenge/{access}/vergeben",
            post(grant),
        )
        .route(
            "/manage/verwaltung/quellen/{id}/zugaenge/{access}/zuruecknehmen",
            post(revoke),
        )
        .route(
            "/manage/verwaltung/quellen/{id}/zugaenge/{access}/loeschen",
            post(delete_access),
        )
        .route(
            "/manage/verwaltung/konten/{id}/quellen",
            get(account_sources),
        )
        .route(
            "/manage/verwaltung/konten/{id}/quellen/neu",
            get(new_form).post(create),
        )
        .route(
            "/manage/verwaltung/konten/{id}/quellen/{source}/profile/{index}",
            post(assign),
        )
}

fn source_path(id: uuid::Uuid) -> String {
    format!("/manage/verwaltung/quellen/{id}")
}

fn account_path(user: UserId) -> String {
    format!("/manage/verwaltung/konten/{user}/quellen")
}

/// Where a source's owner is listed: the account's sources, or for a source
/// of Root the overview of all sources.
fn owner_path(owner: Option<UserId>) -> String {
    match owner {
        Some(user) => account_path(user),
        None => SOURCES_PATH.to_owned(),
    }
}

fn internal(lang: Lang, e: impl std::fmt::Display) -> Response {
    super::admin::internal(lang, e)
}

/// The answer to a refusal of the db layer: `404` for anything out of
/// sight, `403` for what the admin may not do here.
fn refused(lang: Lang, e: db::Error) -> Response {
    match e {
        db::Error::NotFound => not_found(),
        db::Error::Forbidden => {
            (StatusCode::FORBIDDEN, lang.texts().error_admin_forbidden).into_response()
        }
        e => internal(lang, e),
    }
}

/// An account as the admin pages name it: display name, else e-mail.
fn account_name(row: &AccountRow, viewer: &Actor) -> String {
    label(row.display_name.as_deref(), &row.email, viewer)
}

// ---------------------------------------------------------------------------
// Submissions
// ---------------------------------------------------------------------------

struct SubmissionView {
    id: uuid::Uuid,
    name: String,
    kind: &'static str,
    owner: String,
    address: String,
    accesses: i64,
}

#[derive(Template)]
#[template(path = "admin_submissions.html")]
struct SubmissionsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    error: Option<&'a str>,
    submissions: Vec<SubmissionView>,
}

async fn submissions_page(
    state: &AppState,
    lang: Lang,
    root: &Root,
    status: StatusCode,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let rows = match db::submitted_sources(&state.db, &root.actor).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let submissions = rows
        .into_iter()
        .map(|row| SubmissionView {
            id: row.source.id,
            kind: kind_label(row.source.kind),
            address: row.source.public_url,
            name: row.source.name,
            owner: row.owner,
            accesses: row.accesses,
        })
        .collect();
    let body = layout::render(&SubmissionsTemplate {
        t,
        csrf: &root.csrf,
        error,
        submissions,
    });
    (
        status,
        layout::page(
            lang,
            t.nav_admin_submissions,
            Some(root.viewer(layout::Nav::AdminSubmissions)),
            body,
        ),
    )
        .into_response()
}

pub async fn submissions(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
) -> Response {
    submissions_page(&state, lang, &root, StatusCode::OK, None).await
}

/// Where accept and reject return to: the source's page (`from=source`) or
/// the submissions.
#[derive(Deserialize, Default)]
pub struct StatusForm {
    #[serde(default)]
    from: String,
}

async fn change_status(
    state: &AppState,
    lang: Lang,
    root: &Root,
    source: &Source,
    change: StatusChange,
    form: &StatusForm,
) -> Response {
    let from_source = form.from == "source";
    match sources::store_status(state, &root.actor, source, change).await {
        Ok(()) if from_source => see_other(&source_path(source.id)),
        Ok(()) => see_other(SUBMISSIONS_PATH),
        // Not possible from this status (or the source of an admin).
        Err(db::Error::Invalid(_)) => {
            let message = lang.texts().error_status_change;
            if from_source {
                let view = PageView::failed(source, StatusCode::CONFLICT, message);
                source_page(state, lang, root, source, view).await
            } else {
                submissions_page(state, lang, root, StatusCode::CONFLICT, Some(message)).await
            }
        }
        Err(e) => refused(lang, e),
    }
}

pub async fn accept(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    Form(form): Form<StatusForm>,
) -> Response {
    change_status(&state, lang, &root, &source, StatusChange::Accept, &form).await
}

pub async fn reject(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    Form(form): Form<StatusForm>,
) -> Response {
    change_status(&state, lang, &root, &source, StatusChange::Reject, &form).await
}

// ---------------------------------------------------------------------------
// One source
// ---------------------------------------------------------------------------

/// The source in the `{id}` of the route, whoever owns it; `404` unless it
/// exists, and for every session but Root's. Extract it after [`Admin`].
pub struct AnySource(Source);

impl FromRequestParts<AppState> for AnySource {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let SourceId(id) = SourceId::from_request_parts(parts, state).await?;
        let Admin(root) = Admin::from_request_parts(parts, state).await?;
        match db::get_source_for(&state.db, &root.actor, id).await {
            Ok(Some(source)) => Ok(AnySource(source)),
            Ok(None) => Err(not_found()),
            Err(e) => Err(internal(Lang::default(), e)),
        }
    }
}

/// The owner of a source as the page needs it.
struct Owner {
    name: String,
    /// A source of Root (no owning account): the only ones that may reach
    /// private addresses.
    root: bool,
}

async fn owner_of(state: &AppState, actor: &Actor, source: &Source) -> Result<Owner, db::Error> {
    let Some(user) = source.owner_user_id else {
        return Ok(Owner {
            name: db::ROOT_LABEL.to_owned(),
            root: true,
        });
    };
    let row = db::admin_account(&state.db, user)
        .await?
        .ok_or(db::Error::NotFound)?;
    Ok(Owner {
        name: account_name(&row, actor),
        root: false,
    })
}

/// What the admin may do at a source, from its status and owner.
#[derive(Clone, Copy)]
struct Rights {
    /// Accepted (Root's own sources always are): accesses may be
    /// created, overwritten and granted to any account.
    distribute: bool,
    /// Only the owner deletes accesses.
    owner: bool,
    /// Deleting: the owner's own sources always, other accounts' only while
    /// private or rejected (R11).
    delete: bool,
}

impl Rights {
    fn of(actor: &Actor, source: &Source) -> Rights {
        let owner = actor.owns(source.owner_user_id);
        Rights {
            distribute: source.status == SourceStatus::Accepted || owner,
            owner,
            delete: owner
                || !matches!(
                    source.status,
                    SourceStatus::Submitted | SourceStatus::Accepted
                ),
        }
    }
}

struct StatusView {
    value: &'static str,
    label: &'static str,
    text: &'static str,
    accept: bool,
    reject: bool,
}

impl StatusView {
    fn of(t: &'static Texts, source: &Source) -> StatusView {
        let status = source.status;
        let root_source = source.owner_user_id.is_none();
        let text = match status {
            _ if root_source => t.admin_status_admin_text,
            SourceStatus::Private => t.admin_status_private_text,
            SourceStatus::Submitted => t.admin_status_submitted_text,
            SourceStatus::Accepted => t.admin_status_accepted_text,
            SourceStatus::Rejected => t.admin_status_rejected_text,
        };
        StatusView {
            value: status_value(status),
            label: status_label(t, status),
            text,
            accept: !root_source && status == SourceStatus::Submitted,
            reject: !root_source
                && matches!(status, SourceStatus::Submitted | SourceStatus::Accepted),
        }
    }
}

/// An access as the admin sees it: its state and holder, never its content.
struct AdminAccess {
    item: AccessItem,
    holder: Option<String>,
}

/// A target account in the grant select.
struct AccountOption {
    id: UserId,
    text: String,
}

/// The Mediathek's card: the state of the film list instead of address and
/// connection test.
struct MediathekView {
    /// "Filmliste vom …, N Einträge", or that it is not loaded yet.
    text: String,
    loaded: bool,
    /// Why the last refresh failed (the index sanitizes it).
    error: Option<String>,
    /// No TMDB key anywhere: the Mediathek then finds no movies.
    no_tmdb: bool,
}

async fn mediathek_view(state: &AppState, t: &'static Texts) -> Result<MediathekView, db::Error> {
    let status = state.mediathek_index.status();
    let loaded = status.loaded_at.is_some() || status.entries > 0;
    let text = match (&status.list_created, loaded) {
        (_, false) => t.mediathek_not_loaded.to_owned(),
        (Some(created), true) => format!(
            "{} {created}, {} {}",
            t.mediathek_list_from, status.entries, t.mediathek_entries
        ),
        (None, true) => format!(
            "{}, {} {}",
            t.mediathek_list_loaded, status.entries, t.mediathek_entries
        ),
    };
    // `TMDB_API_KEY`, else Root's standard key or any profile's key.
    let no_tmdb = state.config.tmdb_api_key.is_none()
        && !db::any_tmdb_key(&state.db, &state.config.secret_key).await?;
    Ok(MediathekView {
        text,
        loaded,
        error: status.last_error,
        no_tmdb,
    })
}

#[derive(Template)]
#[template(path = "admin_source.html")]
struct SourceTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    id: uuid::Uuid,
    title: String,
    kind: &'static str,
    kind_label: &'static str,
    owner: String,
    owner_href: String,
    status: StatusView,
    values: Values,
    error: Option<&'a str>,
    confirm: Option<PlexConfirm>,
    accesses: Vec<AdminAccess>,
    accounts: Vec<AccountOption>,
    rights: Rights,
    jellyfin_users: Vec<String>,
    jellyfin_error: Option<&'static str>,
    /// The owner is an admin: the internal address may be set.
    internal_allowed: bool,
    /// Home network playback: `None` at account sources (no home address),
    /// else whether the source has a home address.
    home_playback: Option<bool>,
    /// The own public IPs are not resolved yet (shown with an active home
    /// network playback; never the IPs themselves).
    own_ips_unknown: bool,
    label_max: usize,
    /// The Mediathek has a status card and no address or credentials.
    mediathek: Option<MediathekView>,
}

/// What the page shows besides the stored state.
struct PageView<'a> {
    status: StatusCode,
    values: Values,
    error: Option<&'a str>,
    confirm: Option<PlexConfirm>,
}

impl PageView<'_> {
    fn of(source: &Source) -> PageView<'static> {
        PageView {
            status: StatusCode::OK,
            values: Values::from_source(source),
            error: None,
            confirm: None,
        }
    }

    fn failed<'a>(source: &Source, status: StatusCode, error: &'a str) -> PageView<'a> {
        PageView {
            status,
            error: Some(error),
            ..PageView::of(source)
        }
    }
}

async fn source_page(
    state: &AppState,
    lang: Lang,
    root: &Root,
    source: &Source,
    view: PageView<'_>,
) -> Response {
    let t = lang.texts();
    let actor = &root.actor;
    let loaded = async {
        Ok::<_, db::Error>((
            owner_of(state, actor, source).await?,
            db::list_accesses(&state.db, actor, source.id).await?,
            db::admin_accounts(&state.db).await?,
        ))
    }
    .await;
    let (owner, pool, accounts) = match loaded {
        Ok(loaded) => loaded,
        Err(db::Error::NotFound) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let names: HashMap<UserId, String> = accounts
        .iter()
        .map(|row| (row.user_id, account_name(row, actor)))
        .collect();
    let accesses = pool
        .into_iter()
        .map(|access| AdminAccess {
            holder: access
                .granted_to
                .map(|user| names.get(&user).cloned().unwrap_or_default()),
            item: AccessItem::of(t, access),
        })
        .collect();
    // Banned, disabled (both `banned` in the row) and deleted accounts (not
    // listed at all) are no grant targets (also refused in the db).
    let accounts = accounts
        .iter()
        .filter(|row| !row.banned)
        .map(|row| AccountOption {
            id: row.user_id,
            text: match row.display_name.as_deref() {
                Some(name) if !row.email.is_empty() => format!("{name} ({})", row.email),
                _ => account_name(row, actor),
            },
        })
        .collect();
    let rights = Rights::of(actor, source);
    let mediathek = if source.kind == SourceType::Mediathek {
        match mediathek_view(state, t).await {
            Ok(view) => Some(view),
            Err(e) => return internal(lang, e),
        }
    } else {
        None
    };
    // The admin key lists Jellyfin users only at the admin's own sources.
    let (jellyfin_users, jellyfin_error) = if source.kind == SourceType::Jellyfin && rights.owner {
        match sources::jellyfin_users(state, t, actor, source).await {
            Ok(users) => (users.unwrap_or_default(), None),
            Err(message) => (Vec::new(), Some(message)),
        }
    } else {
        (Vec::new(), None)
    };
    let body = layout::render(&SourceTemplate {
        t,
        csrf: &root.csrf,
        id: source.id,
        title: source.name.clone(),
        kind: sources::kind_value(source.kind),
        kind_label: kind_label(source.kind),
        owner_href: owner_path(source.owner_user_id),
        status: StatusView::of(t, source),
        owner: owner.name,
        values: view.values,
        error: view.error,
        confirm: view.confirm,
        accesses,
        accounts,
        rights,
        jellyfin_users,
        jellyfin_error,
        internal_allowed: owner.root,
        home_playback: owner.root.then_some(source.home_url.is_some()),
        own_ips_unknown: !state.home.own_ips_known(),
        label_max: db::ACCESS_LABEL_MAX_CHARS,
        mediathek,
    });
    (
        view.status,
        layout::page(
            lang,
            &source.name,
            Some(root.viewer(layout::Nav::AdminSources)),
            body,
        ),
    )
        .into_response()
}

pub async fn page(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
) -> Response {
    source_page(&state, lang, &root, &source, PageView::of(&source)).await
}

/// The Mediathek has a fixed address and no credentials: the page with an
/// error, `422`, instead of a refusal of the db layer. `None` for every
/// other source.
async fn mediathek_fixed(
    state: &AppState,
    lang: Lang,
    root: &Root,
    source: &Source,
) -> Option<Response> {
    if source.kind != SourceType::Mediathek {
        return None;
    }
    let view = PageView::failed(
        source,
        StatusCode::UNPROCESSABLE_ENTITY,
        lang.texts().mediathek_fixed,
    );
    Some(source_page(state, lang, root, source, view).await)
}

/// Name and addresses; the status stays (Root's edits never change it). The
/// internal address and the admin key only for Root's own sources; at
/// account sources the internal address and the admin key stay.
pub async fn update(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    Form(form): Form<SourceForm>,
) -> Response {
    let t = lang.texts();
    let actor = &root.actor;
    if let Some(response) = mediathek_fixed(&state, lang, &root, &source).await {
        return response;
    }
    let root_source = match owner_of(&state, actor, &source).await {
        Ok(owner) => owner.root,
        Err(e) => return refused(lang, e),
    };
    // Root's own Jellyfin sources: the admin key may be replaced (never
    // shown); at account sources it stays the owner's.
    let checked = form.common(t, root_source).and_then(|common| {
        let secret = match source.kind {
            SourceType::Jellyfin if root_source => match form.admin_key(t)? {
                Some(admin_key) => SecretChange::Set(
                    crate::db::SourceSecret::JellyfinAdmin { admin_key }.to_json(),
                ),
                None => SecretChange::Keep,
            },
            _ => SecretChange::Keep,
        };
        Ok((common, secret))
    });
    let (common, secret) = match checked {
        Ok(checked) => checked,
        Err(message) => {
            let mut values = Values::from_form(&form);
            values.kind = sources::kind_value(source.kind).to_owned();
            let view = PageView {
                values,
                ..PageView::failed(&source, StatusCode::UNPROCESSABLE_ENTITY, message)
            };
            return source_page(&state, lang, &root, &source, view).await;
        }
    };
    let change = db::UpdateSource {
        name: common.name,
        internal_url: if root_source {
            common.internal_url
        } else {
            source.internal_url.clone()
        },
        // Only Root's own sources have one (`common` ignores the field
        // for the others).
        home_url: if root_source {
            common.home_url
        } else {
            source.home_url.clone()
        },
        public_url: common.public_url,
        config: source.config.clone(),
        secret,
    };
    match sources::store_source_update(&state, actor, &source, change).await {
        Ok(()) => see_other(&source_path(source.id)),
        Err(e) => refused(lang, e),
    }
}

pub async fn delete(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
) -> Response {
    if !Rights::of(&root.actor, &source).delete {
        return refused(lang, db::Error::Forbidden);
    }
    match sources::store_source_delete(&state, &root.actor, &source).await {
        Ok(()) => see_other(&owner_path(source.owner_user_id)),
        Err(e) => refused(lang, e),
    }
}

/// The connection test, with the owner's address policy.
pub async fn test(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
) -> Response {
    let actor = &root.actor;
    let root_source = match owner_of(&state, actor, &source).await {
        Ok(owner) => owner.root,
        Err(e) => return refused(lang, e),
    };
    let policy = sources::owner_policy(&state, root_source);
    sources::test_response(&state, lang.texts(), actor, &source, policy).await
}

// ---------------------------------------------------------------------------
// Accesses and grants
// ---------------------------------------------------------------------------

/// One access of the source in the route; `None` when it is not in its pool.
async fn access_of(
    state: &AppState,
    actor: &Actor,
    source: &Source,
    access: uuid::Uuid,
) -> Result<Option<AccessView>, db::Error> {
    Ok(db::list_accesses(&state.db, actor, source.id)
        .await?
        .into_iter()
        .find(|a| a.id == access))
}

/// An access form after the check: the content to store, or the page to show.
enum Checked {
    Valid(db::AccessCredential),
    Refused(Response),
}

/// Checks an access form against the server with the address policy of the
/// source's owner (never the admin's: the SSRF guard must hold).
async fn checked_access(
    state: &AppState,
    lang: Lang,
    root: &Root,
    source: &Source,
    form: &AccessForm,
    action: String,
    label: Option<String>,
) -> Checked {
    let t = lang.texts();
    let root_source = match owner_of(state, &root.actor, source).await {
        Ok(owner) => owner.root,
        Err(e) => return Checked::Refused(refused(lang, e)),
    };
    let policy = sources::owner_policy(state, root_source);
    let view = match sources::check_access(t, source, policy, form).await {
        CheckedAccess::Valid(credential) => return Checked::Valid(credential),
        CheckedAccess::Invalid(message) => {
            PageView::failed(source, StatusCode::UNPROCESSABLE_ENTITY, message)
        }
        CheckedAccess::ConfirmOwner { unknown } => PageView {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            confirm: Some(PlexConfirm {
                action,
                label,
                unknown,
                cancel: source_path(source.id),
            }),
            ..PageView::of(source)
        },
    };
    Checked::Refused(source_page(state, lang, root, source, view).await)
}

/// `403`, before any server is asked, when the admin may not set up
/// accesses at this source; `None` when it may.
fn not_set_up(lang: Lang, actor: &Actor, source: &Source) -> Option<Response> {
    (!Rights::of(actor, source).distribute).then(|| refused(lang, db::Error::Forbidden))
}

pub async fn create_access(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    Form(form): Form<AccessForm>,
) -> Response {
    let t = lang.texts();
    let actor = &root.actor;
    if let Some(response) = not_set_up(lang, actor, &source) {
        return response;
    }
    let refuse = |message| PageView::failed(&source, StatusCode::UNPROCESSABLE_ENTITY, message);
    let label = match sources::access_label(t, form.label()) {
        Ok(label) => label,
        Err(message) => {
            return source_page(&state, lang, &root, &source, refuse(message)).await;
        }
    };
    // The Mediathek takes a label only: no server to check, no credentials.
    if source.kind == SourceType::Mediathek {
        return match db::create_mediathek_access(&state.db, &state.config.secret_key, actor, &label)
            .await
        {
            Ok(_) => see_other(&source_path(source.id)),
            Err(db::Error::Invalid(_)) => {
                let view = refuse(t.error_access_label_taken);
                source_page(&state, lang, &root, &source, view).await
            }
            Err(e) => refused(lang, e),
        };
    }
    // A taken label is refused before the server is asked.
    match db::list_accesses(&state.db, actor, source.id).await {
        Ok(pool) if pool.iter().any(|a| a.label == label) => {
            let view = refuse(t.error_access_label_taken);
            return source_page(&state, lang, &root, &source, view).await;
        }
        Ok(_) => {}
        Err(e) => return internal(lang, e),
    }
    let action = format!("{}/zugaenge", source_path(source.id));
    let checked = checked_access(
        &state,
        lang,
        &root,
        &source,
        &form,
        action,
        Some(label.clone()),
    );
    let credential = match checked.await {
        Checked::Valid(credential) => credential,
        Checked::Refused(response) => return response,
    };
    match sources::store_access(&state, actor, source.id, &label, &credential).await {
        Ok(()) => see_other(&source_path(source.id)),
        // Taken meanwhile.
        Err(db::Error::Invalid(_)) => {
            let view = refuse(t.error_access_label_taken);
            source_page(&state, lang, &root, &source, view).await
        }
        Err(e) => refused(lang, e),
    }
}

pub async fn overwrite_access(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    AccessId(access): AccessId,
    Form(form): Form<AccessForm>,
) -> Response {
    let actor = &root.actor;
    if let Some(response) = mediathek_fixed(&state, lang, &root, &source).await {
        return response;
    }
    let view = match access_of(&state, actor, &source, access).await {
        Ok(Some(view)) => view,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    if let Some(response) = not_set_up(lang, actor, &source) {
        return response;
    }
    let action = format!("{}/zugaenge/{access}", source_path(source.id));
    let credential = match checked_access(&state, lang, &root, &source, &form, action, None).await {
        Checked::Valid(credential) => credential,
        Checked::Refused(response) => return response,
    };
    match sources::store_credential(&state, actor, source.id, &view, &credential).await {
        Ok(()) => see_other(&source_path(source.id)),
        Err(e) => refused(lang, e),
    }
}

/// The target account of a grant.
#[derive(Deserialize, Default)]
pub struct GrantForm {
    #[serde(default)]
    account: String,
}

pub async fn grant(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    AccessId(access): AccessId,
    Form(form): Form<GrantForm>,
) -> Response {
    let t = lang.texts();
    let actor = &root.actor;
    let view = match access_of(&state, actor, &source, access).await {
        Ok(Some(view)) => view,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    // Only existing, not deleted accounts.
    let target = match uuid::Uuid::parse_str(form.account.trim()) {
        Ok(user) => db::admin_account(&state.db, user).await,
        Err(_) => Ok(None),
    };
    let to = match target {
        Ok(Some(row)) if row.banned => {
            let view = PageView::failed(
                &source,
                StatusCode::UNPROCESSABLE_ENTITY,
                t.error_account_banned,
            );
            return source_page(&state, lang, &root, &source, view).await;
        }
        Ok(Some(row)) => row.user_id,
        Ok(None) => {
            let view = PageView::failed(
                &source,
                StatusCode::UNPROCESSABLE_ENTITY,
                t.error_account_required,
            );
            return source_page(&state, lang, &root, &source, view).await;
        }
        Err(e) => return internal(lang, e),
    };
    match sources::store_grant(&state, actor, source.id, &view, to).await {
        Ok(()) => see_other(&source_path(source.id)),
        // Never moved from the account that holds it.
        Err(db::Error::AlreadyGranted) => {
            let view = PageView::failed(&source, StatusCode::CONFLICT, t.error_access_taken);
            source_page(&state, lang, &root, &source, view).await
        }
        // Banned meanwhile (checked again in the db).
        Err(db::Error::Invalid(_)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            let view = PageView::failed(&source, status, t.error_account_banned);
            source_page(&state, lang, &root, &source, view).await
        }
        Err(e) => refused(lang, e),
    }
}

/// Takes a grant back (audited in [`db::revoke_grant_in`]).
pub async fn revoke(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    AccessId(access): AccessId,
) -> Response {
    let actor = &root.actor;
    match access_of(&state, actor, &source, access).await {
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
        Ok(()) => see_other(&source_path(source.id)),
        Err(e) => refused(lang, e),
    }
}

/// Deleting an access is the owner's alone: `403` at other owners' sources
/// (refused in [`db::delete_access_in`]).
pub async fn delete_access(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    AnySource(source): AnySource,
    AccessId(access): AccessId,
) -> Response {
    let actor = &root.actor;
    let view = match access_of(&state, actor, &source, access).await {
        Ok(Some(view)) => view,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    match sources::store_access_delete(&state, actor, source.id, &view).await {
        Ok(()) => see_other(&source_path(source.id)),
        Err(e) => refused(lang, e),
    }
}

// ---------------------------------------------------------------------------
// The sources of one account
// ---------------------------------------------------------------------------

/// One profile of the account with the access it uses for a source.
struct ProfileRow {
    index: i16,
    name: String,
    avatar: super::avatar::Avatar,
    current: Option<String>,
}

struct AccountSourceCard {
    id: uuid::Uuid,
    name: String,
    kind: &'static str,
    /// `data-status` and label; only for the account's own sources.
    status: &'static str,
    status_label: &'static str,
    /// The accesses granted to the account, the choice for its profiles.
    accesses: Vec<GrantedAccess>,
    profiles: Vec<ProfileRow>,
}

#[derive(Template)]
#[template(path = "admin_account_sources.html")]
struct AccountSourcesTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    base: String,
    name: String,
    error: Option<&'a str>,
    own: Vec<AccountSourceCard>,
    granted: Vec<AccountSourceCard>,
}

async fn account_page(
    state: &AppState,
    lang: Lang,
    root: &Root,
    target: &AccountRow,
    status: StatusCode,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let actor = &root.actor;
    let user = target.user_id;
    let loaded = async {
        let sources = db::sources_for_account(&state.db, actor, user).await?;
        let profiles = db::list_profiles(&state.db, actor, user).await?;
        let catalog = crate::avatars::catalog_for(state, &profiles).await;
        let ids: Vec<(uuid::Uuid, String, SourceType, Option<SourceStatus>)> = sources
            .own
            .iter()
            .map(|s| (s.id, s.name.clone(), s.kind, Some(s.status)))
            .chain(
                sources
                    .granted
                    .iter()
                    .map(|s| (s.id, s.name.clone(), s.kind, None)),
            )
            .collect();
        let mut cards = Vec::with_capacity(ids.len());
        for (id, name, kind, status) in ids {
            let accesses = db::account_accesses(&state.db, actor, user, id).await?;
            let assigned = db::source_profiles(&state.db, actor, user, id).await?;
            let profiles = sources::chips(t, profiles.clone(), &catalog)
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
            let card = AccountSourceCard {
                id,
                name,
                kind: kind_label(kind),
                status: status.map_or("", status_value),
                status_label: status.map_or("", |s| status_label(t, s)),
                accesses,
                profiles,
            };
            cards.push((status.is_some(), card));
        }
        Ok::<_, db::Error>(cards)
    }
    .await;
    let cards = match loaded {
        Ok(cards) => cards,
        Err(e) => return internal(lang, e),
    };
    let (own, granted): (Vec<_>, Vec<_>) = cards.into_iter().partition(|(own, _)| *own);
    let name = account_name(target, actor);
    let body = layout::render(&AccountSourcesTemplate {
        t,
        csrf: &root.csrf,
        base: account_path(user),
        name: name.clone(),
        error,
        own: own.into_iter().map(|(_, card)| card).collect(),
        granted: granted.into_iter().map(|(_, card)| card).collect(),
    });
    (
        status,
        layout::page(
            lang,
            &format!("{} · {name}", t.admin_account_sources_title),
            Some(root.viewer(layout::Nav::AdminAccounts)),
            body,
        ),
    )
        .into_response()
}

pub async fn account_sources(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Target(target): Target,
) -> Response {
    account_page(&state, lang, &root, &target, StatusCode::OK, None).await
}

fn new_target<'a>(
    t: &'static Texts,
    action: &'a str,
    back: &'a str,
    owner: &'a str,
) -> NewTarget<'a> {
    NewTarget {
        action,
        back,
        back_label: t.admin_account_sources_title,
        owner_is_root: false,
        owner: Some(owner),
        nav: layout::Nav::AdminAccounts,
    }
}

pub async fn new_form(lang: Lang, Admin(root): Admin, Target(target): Target) -> Response {
    let back = account_path(target.user_id);
    let action = format!("{back}/neu");
    let owner = account_name(&target, &root.actor);
    let target = new_target(lang.texts(), &action, &back, &owner);
    sources::new_source_page(
        lang,
        root.viewer(target.nav),
        &target,
        StatusCode::OK,
        Values::default(),
        None,
    )
}

/// A new source owned by the account; Root creates it accepted.
pub async fn create(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Target(target): Target,
    Form(form): Form<SourceForm>,
) -> Response {
    let t = lang.texts();
    let new = match form.new_source(t, false) {
        Ok(new) => new,
        Err((status, message)) => {
            let back = account_path(target.user_id);
            let action = format!("{back}/neu");
            let owner = account_name(&target, &root.actor);
            let page = new_target(t, &action, &back, &owner);
            let values = Values::from_form(&form);
            let viewer = root.viewer(page.nav);
            return sources::new_source_page(lang, viewer, &page, status, values, Some(message));
        }
    };
    match sources::store_new_source(&state, &root.actor, Some(target.user_id), new).await {
        Ok(id) => see_other(&source_path(id)),
        Err(e) => refused(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Root's own sources
// ---------------------------------------------------------------------------

fn root_target(t: &'static Texts) -> NewTarget<'static> {
    NewTarget {
        action: NEW_ROOT_SOURCE_PATH,
        back: SOURCES_PATH,
        back_label: t.nav_admin_sources,
        owner_is_root: true,
        owner: None,
        nav: layout::Nav::AdminSources,
    }
}

pub async fn new_root_form(lang: Lang, Admin(root): Admin) -> Response {
    let target = root_target(lang.texts());
    sources::new_source_page(
        lang,
        root.viewer(target.nav),
        &target,
        StatusCode::OK,
        Values::default(),
        None,
    )
}

/// A new source of Root: accepted at once, an internal address (private
/// network) allowed. Its accesses are created and granted on its page.
pub async fn create_root(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<SourceForm>,
) -> Response {
    let t = lang.texts();
    let new = match form.new_source(t, true) {
        Ok(new) => new,
        Err((status, message)) => {
            let target = root_target(t);
            let values = Values::from_form(&form);
            let viewer = root.viewer(target.nav);
            return sources::new_source_page(lang, viewer, &target, status, values, Some(message));
        }
    };
    match sources::store_new_source(&state, &root.actor, None, new).await {
        Ok(id) => see_other(&source_path(id)),
        Err(e) => refused(lang, e),
    }
}

/// Adds the Mediathek source (Root only; there is one per installation) and
/// wakes the refresh loop to load the film list. Already there: back to the
/// list.
pub async fn create_mediathek(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
) -> Response {
    match db::create_mediathek_source(&state.db, &state.config.secret_key, &root.actor).await {
        Ok(source) => {
            state.mediathek_index.wake();
            see_other(&source_path(source.id))
        }
        Err(db::Error::Invalid(_)) => see_other(SOURCES_PATH),
        Err(e) => refused(lang, e),
    }
}

/// The `{source}` of an account route; `404` unless it is a UUID.
pub struct SourceParam(uuid::Uuid);

impl<S: Send + Sync> FromRequestParts<S> for SourceParam {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        sources::uuid_param(&params, "source")
            .map(SourceParam)
            .ok_or_else(not_found)
    }
}

/// Assigns (with one of the accesses granted to the account) or removes
/// (`action=remove`) a source for one of its profiles.
pub async fn assign(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Target(target): Target,
    SourceParam(source): SourceParam,
    ProfileIndex(index): ProfileIndex,
    Form(form): Form<AssignForm>,
) -> Response {
    let t = lang.texts();
    let actor = &root.actor;
    let user = target.user_id;
    match db::list_profiles(&state.db, actor, user).await {
        Ok(profiles) if profiles.iter().any(|p| p.profile_index == index) => {}
        Ok(_) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let profile = ProfileRef {
        user_id: user,
        profile_index: index,
    };
    let back = account_path(user);
    if form.removes() {
        return match sources::store_unassignment(&state, actor, profile, source).await {
            Ok(()) => see_other(&back),
            Err(e) => refused(lang, e),
        };
    }
    let choices = match db::account_accesses(&state.db, actor, user, source).await {
        Ok(choices) => choices,
        Err(e) => return internal(lang, e),
    };
    let Some(access) = form.chosen(&choices) else {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return account_page(
            &state,
            lang,
            &root,
            &target,
            status,
            Some(t.error_access_required),
        )
        .await;
    };
    match sources::store_assignment(&state, actor, profile, source, access).await {
        Ok(()) => see_other(&back),
        Err(e) => refused(lang, e),
    }
}
