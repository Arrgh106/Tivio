//! Root's page "Anfragen" under `/manage/verwaltung/anfragen`: the
//! connections to Radarr and Sonarr (address, API key, quality profile,
//! root folder and, for Radarr, the minimum availability) and the right to
//! request per profile.
//!
//! The page has two tabs (`tabs.js`; without script they are anchors and
//! both parts are shown one below the other): "Dienste" (one card, a row
//! per service, as the tab "Zugänge" of the integrations) and "Rechte" (the
//! profiles, with the number that may request on the tab).
//!
//! Root only ([`Admin`]); every user session gets `404` like an unknown page,
//! also for the connection test (an htmx partial). The API key is never shown
//! again, only its last four characters ([`key_tail`]); an empty key field
//! keeps the stored one. A service needs its key: it can be replaced, not
//! removed on its own; "Anbindung entfernen" (behind a confirmation dialog)
//! removes the whole service. The connection test asks the service for its
//! quality profiles and root folders and offers them as choices; without a
//! test the stored choices are shown as fixed values.
//!
//! One form holds both services; saving goes through the bar of unsaved
//! changes (`settings-form.js`, without script a button of its own) to
//! [`save_all`], which stores only the services whose fields changed, each
//! exactly as its own route [`save`] would (checks, sealing, audit entry);
//! if one is refused, nothing is stored. The switches of the rights save at
//! once. Every change writes its audit entry and syncs the add-on rows in
//! the same transaction ([`db::requests`]).

use std::collections::HashMap;

use askama::Template;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use reqwest::Url;
use serde::Deserialize;

use super::admin::{Admin, Target, internal};
use super::profiles::{ProfileIndex, not_found};
use super::settings::{FieldView, key_tail};
use super::sources::{see_other, valid_secret, valid_url};
use super::{Root, STATIC_PREFIX, asset_version, layout};
use crate::AppState;
use crate::db::requests::{self as service_db, LoadedService, RequestService, ServiceUpdate};
use crate::db::{self, ProfileRef, UserId};
use crate::i18n::{Lang, Texts};
use crate::providers::Probe;
use crate::requests::arr::{Arr, ArrError, ServiceKind};

pub const REQUESTS_PATH: &str = "/manage/verwaltung/anfragen";

/// The services, in the order of the page.
const KINDS: [ServiceKind; 2] = [ServiceKind::Radarr, ServiceKind::Sonarr];

/// The logos, inline: drawn in the text colour where the original is dark
/// (NOTICE).
const RADARR_LOGO: &str = include_str!("../../assets/logos/radarr.svg");
const SONARR_LOGO: &str = include_str!("../../assets/logos/sonarr.svg");

/// Radarr's minimum availabilities, in the order they are offered.
const AVAILABILITIES: [&str; 3] = ["announced", "inCinemas", "released"];
/// Preselected when none is chosen yet.
const DEFAULT_AVAILABILITY: &str = "released";
const ROOT_FOLDER_MAX_LEN: usize = 1000;
const PROFILE_NAME_MAX_CHARS: usize = 200;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(REQUESTS_PATH, get(page).post(save_all))
        .route("/manage/verwaltung/anfragen/{kind}", post(save))
        .route("/manage/verwaltung/anfragen/{kind}/test", post(test))
        .route("/manage/verwaltung/anfragen/{kind}/loeschen", post(delete))
        .route(
            "/manage/verwaltung/anfragen/recht/{id}/{index}",
            post(right),
        )
}

/// The `{kind}` of the route; `404` unless it is `radarr` or `sonarr`.
pub struct Kind(pub ServiceKind);

impl<S: Send + Sync> FromRequestParts<S> for Kind {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        params
            .get("kind")
            .and_then(|k| ServiceKind::parse(k))
            .map(Kind)
            .ok_or_else(not_found)
    }
}

fn service_name(kind: ServiceKind) -> &'static str {
    match kind {
        ServiceKind::Radarr => "Radarr",
        ServiceKind::Sonarr => "Sonarr",
    }
}

fn service_logo(kind: ServiceKind) -> &'static str {
    match kind {
        ServiceKind::Radarr => RADARR_LOGO,
        ServiceKind::Sonarr => SONARR_LOGO,
    }
}

fn service_usage(t: &'static Texts, kind: ServiceKind) -> &'static str {
    match kind {
        ServiceKind::Radarr => t.requests_usage_movies,
        ServiceKind::Sonarr => t.requests_usage_series,
    }
}

fn availability_label(t: &'static Texts, value: &str) -> &'static str {
    match value {
        "announced" => t.requests_avail_announced,
        "inCinemas" => t.requests_avail_in_cinemas,
        _ => t.requests_avail_released,
    }
}

// ---------------------------------------------------------------------------
// The form
// ---------------------------------------------------------------------------

/// A service card as submitted (save and connection test).
#[derive(Default)]
pub struct ServiceForm {
    url: String,
    api_key: String,
    quality_profile_id: String,
    /// Name of the chosen profile, sent with the fixed values.
    quality_profile_name: String,
    /// After a test: the names of all offered profiles, JSON `{"id": "name"}`.
    quality_profile_names: String,
    root_folder_path: String,
    minimum_availability: String,
}

/// The choices of a form; `Err` for values no page offers (`400`).
#[derive(Clone)]
struct Choices {
    quality_profile_id: Option<i32>,
    /// Display only: a missing or odd name is no error.
    quality_profile_name: Option<String>,
    root_folder_path: Option<String>,
    minimum_availability: Option<String>,
}

impl ServiceForm {
    /// The field of the form named `name` (without the service in front).
    fn slot(&mut self, name: &str) -> Option<&mut String> {
        Some(match name {
            "url" => &mut self.url,
            "api_key" => &mut self.api_key,
            "quality_profile_id" => &mut self.quality_profile_id,
            "quality_profile_name" => &mut self.quality_profile_name,
            "quality_profile_names" => &mut self.quality_profile_names,
            "root_folder_path" => &mut self.root_folder_path,
            "minimum_availability" => &mut self.minimum_availability,
            _ => return None,
        })
    }

    /// Service `kind` of the page's form, which holds both: its fields named
    /// `<kind>.<field>`, its key `k:<kind>` (as the key fields of the
    /// integrations). `None` if the form has none of them.
    fn of_page(kind: ServiceKind, pairs: &[(String, String)]) -> Option<ServiceForm> {
        let prefix = format!("{}.", kind.as_str());
        let key = format!("k:{}", kind.as_str());
        let mut form = ServiceForm::default();
        let mut found = false;
        for (name, value) in pairs {
            let field = if *name == key {
                Some("api_key")
            } else {
                name.strip_prefix(&prefix)
            };
            if let Some(slot) = field.and_then(|f| form.slot(f)) {
                *slot = value.clone();
                found = true;
            }
        }
        found.then_some(form)
    }

    /// A service's own form (plain names), or its part of the page's form.
    fn read(kind: ServiceKind, pairs: &[(String, String)]) -> ServiceForm {
        if let Some(form) = ServiceForm::of_page(kind, pairs) {
            return form;
        }
        let mut form = ServiceForm::default();
        for (name, value) in pairs {
            if let Some(slot) = form.slot(name) {
                *slot = value.clone();
            }
        }
        form
    }

    /// The choices, and the key is one that may be stored; `Err` (`400`)
    /// for values no page sends.
    fn checked_choices(&self, kind: ServiceKind) -> Result<Choices, ()> {
        let choices = self.choices(kind)?;
        if valid_secret(self.api_key.trim()) {
            Ok(choices)
        } else {
            Err(())
        }
    }

    /// Whether saving would change `stored` (`None`: not set up): a key was
    /// typed, or the address or a choice differs.
    fn changes(&self, choices: &Choices, stored: Option<&RequestService>) -> bool {
        if !self.api_key.trim().is_empty() {
            return true;
        }
        match stored {
            None => {
                !self.url.trim().is_empty()
                    || choices.quality_profile_id.is_some()
                    || choices.root_folder_path.is_some()
                    || choices.minimum_availability.is_some()
            }
            Some(s) => {
                self.url.trim() != s.url
                    || choices.quality_profile_id != s.quality_profile_id
                    || choices.root_folder_path != s.root_folder_path
                    || choices.minimum_availability != s.minimum_availability
            }
        }
    }

    fn choices(&self, kind: ServiceKind) -> Result<Choices, ()> {
        let quality_profile_id = match self.quality_profile_id.trim() {
            "" => None,
            id => Some(id.parse::<i32>().ok().filter(|id| *id > 0).ok_or(())?),
        };
        let root_folder_path = match self.root_folder_path.trim() {
            "" => None,
            path if path.len() > ROOT_FOLDER_MAX_LEN || path.chars().any(char::is_control) => {
                return Err(());
            }
            path => Some(path.to_owned()),
        };
        let minimum_availability = match (kind, self.minimum_availability.trim()) {
            (ServiceKind::Sonarr, _) | (ServiceKind::Radarr, "") => None,
            (ServiceKind::Radarr, value) if AVAILABILITIES.contains(&value) => {
                Some(value.to_owned())
            }
            _ => return Err(()),
        };
        Ok(Choices {
            quality_profile_name: quality_profile_id.and_then(|id| self.profile_name(id)),
            quality_profile_id,
            root_folder_path,
            minimum_availability,
        })
    }

    /// The name of profile `id`: from the offered list after a test, else
    /// the fixed value; `None` if missing or not a plain line of text.
    fn profile_name(&self, id: i32) -> Option<String> {
        let names: HashMap<String, String> =
            serde_json::from_str(&self.quality_profile_names).unwrap_or_default();
        let name = names
            .get(&id.to_string())
            .map_or(self.quality_profile_name.trim(), |n| n.trim());
        let plain = !name.is_empty()
            && name.chars().count() <= PROFILE_NAME_MAX_CHARS
            && !name.chars().any(char::is_control);
        plain.then(|| name.to_owned())
    }

    /// The choices as far as they are valid (for showing them again).
    fn lenient_choices(&self, kind: ServiceKind) -> Choices {
        self.choices(kind).unwrap_or(Choices {
            quality_profile_id: None,
            quality_profile_name: None,
            root_folder_path: None,
            minimum_availability: None,
        })
    }
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

struct OptionView {
    value: String,
    label: String,
    selected: bool,
}

/// The lists a successful connection test offers.
struct Offered {
    profiles: Vec<OptionView>,
    /// JSON `{"id": "name"}` of `profiles`, sent along so saving keeps the name.
    profile_names: String,
    folders: Vec<OptionView>,
    /// Empty for Sonarr.
    availabilities: Vec<OptionView>,
}

/// The choice area of a service card: the stored (or entered) choices as
/// fixed values, or after a successful test the lists to choose from. Also
/// the htmx partial of the connection test.
struct ChoiceView {
    kind: &'static str,
    radarr: bool,
    /// Outcome of a connection test: ok and text.
    result: Option<(bool, &'static str)>,
    offered: Option<Offered>,
    quality_profile_id: Option<i32>,
    quality_profile_name: Option<String>,
    root_folder_path: Option<String>,
    minimum_availability: Option<String>,
    availability_label: &'static str,
}

impl ChoiceView {
    fn fixed(t: &'static Texts, kind: ServiceKind, choices: Choices) -> ChoiceView {
        ChoiceView {
            kind: kind.as_str(),
            radarr: kind == ServiceKind::Radarr,
            result: None,
            offered: None,
            quality_profile_id: choices.quality_profile_id,
            quality_profile_name: choices.quality_profile_name,
            availability_label: choices
                .minimum_availability
                .as_deref()
                .map_or("", |v| availability_label(t, v)),
            root_folder_path: choices.root_folder_path,
            minimum_availability: choices.minimum_availability,
        }
    }
}

/// A service on the tab "Dienste": its mark (named as in a group card, for
/// `service_brand.html`), what it is for, its fields and choices.
struct ServiceView {
    kind: &'static str,
    label: &'static str,
    logo: Option<&'static str>,
    icon: Option<&'static str>,
    image: Option<String>,
    monogram: Option<&'static str>,
    /// "Filme", "Serien".
    usage: &'static str,
    url: String,
    /// The message of a refused address.
    url_error: Option<&'static str>,
    /// The key field (`secret_field.html`); also carries a refused key's
    /// message.
    key: FieldView,
    /// A service is stored (it can be removed).
    stored: bool,
    complete: bool,
    choice: ChoiceView,
}

struct RightView {
    user_id: UserId,
    index: i16,
    account: String,
    profile: String,
    on: bool,
    /// Has the right but no TMDB key to use (none of its own, none on the
    /// server): it never gets request entries.
    no_tmdb_key: bool,
}

#[derive(Template)]
#[template(path = "admin_requests.html")]
struct RequestsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    action: &'static str,
    services: Vec<ServiceView>,
    rights: Vec<RightView>,
    /// The badge of the tab "Rechte": how many profiles may request and
    /// what that means (for screen readers); none when none may.
    rights_badge: Option<(usize, String)>,
    /// The form shows submitted values (refused save).
    edited: bool,
    static_prefix: &'static str,
    asset_version: &'static str,
}

#[derive(Template)]
#[template(path = "admin_request_test.html")]
struct ChoiceTemplate {
    t: &'static Texts,
    c: ChoiceView,
}

fn stored_choices(service: &RequestService) -> Choices {
    Choices {
        quality_profile_id: service.quality_profile_id,
        quality_profile_name: service.quality_profile_name.clone(),
        root_folder_path: service.root_folder_path.clone(),
        minimum_availability: service.minimum_availability.clone(),
    }
}

fn rights_badge(rights: &[RightView], t: &'static Texts) -> Option<(usize, String)> {
    match rights.iter().filter(|r| r.on).count() {
        0 => None,
        1 => Some((1, t.requests_rights_one.to_owned())),
        n => Some((n, t.requests_rights_many.replace("{n}", &n.to_string()))),
    }
}

/// A form that was not saved: shown again in its service's row, with the
/// message if it was the one refused.
struct Failed<'a> {
    kind: ServiceKind,
    form: &'a ServiceForm,
    error: Option<&'static str>,
}

/// The key field of a service: write-only, its last four characters when
/// it opens, "nicht lesbar" when it does not.
fn key_field(t: &'static Texts, kind: ServiceKind, loaded: &LoadedService) -> FieldView {
    let mut key = FieldView::blank(kind.as_str(), t.requests_api_key, "secret");
    key.maxlen = 1000;
    key.secret_required = true;
    key.unreadable_hint = Some(t.requests_key_unusable);
    match loaded {
        LoadedService::Missing => {}
        LoadedService::Ready(service) => {
            key.secret_stored = true;
            key.secret_hint_tail = key_tail(&service.api_key);
        }
        LoadedService::Unreadable(_) => {
            key.secret_stored = true;
            key.secret_unreadable = true;
        }
    }
    key
}

async fn requests_page(
    state: &AppState,
    lang: Lang,
    root: &Root,
    status: StatusCode,
    failed: &[Failed<'_>],
) -> Response {
    let t = lang.texts();
    let mut services = Vec::new();
    for kind in KINDS {
        let loaded = match service_db::load_request_service(
            &state.db,
            &state.config.secret_key,
            &state.config.public_url,
            kind,
        )
        .await
        {
            Ok(loaded) => loaded,
            Err(e) => return internal(lang, e),
        };
        let mut key = key_field(t, kind, &loaded);
        let stored = match &loaded {
            LoadedService::Missing => None,
            LoadedService::Ready(service) | LoadedService::Unreadable(service) => Some(service),
        };
        let refused = failed.iter().find(|f| f.kind == kind);
        let (url, choices) = match (refused, stored) {
            (Some(f), _) => (f.form.url.trim().to_owned(), f.form.lenient_choices(kind)),
            (None, Some(service)) => (service.url.clone(), stored_choices(service)),
            (None, None) => (String::new(), ServiceForm::default().lenient_choices(kind)),
        };
        let error = refused.and_then(|f| f.error);
        let url_error = error.filter(|e| *e == t.error_source_url);
        if url_error.is_none() {
            key.error = error.map(str::to_owned);
        }
        // A key typed into a form that was not saved is not shown again:
        // ask for it, with the field open.
        if key.error.is_none() && refused.is_some_and(|f| !f.form.api_key.trim().is_empty()) {
            key.error = Some(t.requests_key_again.to_owned());
        }
        services.push(ServiceView {
            kind: kind.as_str(),
            label: service_name(kind),
            logo: None,
            icon: Some(service_logo(kind)),
            image: None,
            monogram: None,
            usage: service_usage(t, kind),
            url,
            url_error,
            key,
            stored: stored.is_some(),
            complete: matches!(&loaded, LoadedService::Ready(s) if s.is_complete()),
            choice: ChoiceView::fixed(t, kind, choices),
        });
    }
    let server_tmdb_key = state.tmdb.has_fallback();
    let rights: Vec<RightView> =
        match service_db::request_rights(&state.db, &state.config.secret_key).await {
            Ok(rows) => rows
                .into_iter()
                .map(|row| RightView {
                    user_id: row.user_id,
                    index: row.profile_index,
                    account: row.account,
                    profile: if row.profile_name.is_empty() {
                        format!("{} {}", t.profile_fallback, row.profile_index)
                    } else {
                        row.profile_name
                    },
                    on: row.on,
                    no_tmdb_key: row.on && !row.has_tmdb_key && !server_tmdb_key,
                })
                .collect(),
            Err(e) => return internal(lang, e),
        };
    let body = layout::render(&RequestsTemplate {
        t,
        csrf: &root.csrf,
        action: REQUESTS_PATH,
        services,
        rights_badge: rights_badge(&rights, t),
        rights,
        edited: !failed.is_empty(),
        static_prefix: STATIC_PREFIX,
        asset_version: asset_version(),
    });
    (
        status,
        layout::page(
            lang,
            t.nav_admin_requests,
            Some(root.viewer(layout::Nav::AdminRequests)),
            body,
        ),
    )
        .into_response()
}

pub async fn page(State(state): State<AppState>, lang: Lang, Admin(root): Admin) -> Response {
    requests_page(&state, lang, &root, StatusCode::OK, &[]).await
}

// ---------------------------------------------------------------------------
// Save and remove a service
// ---------------------------------------------------------------------------

/// Checks a submitted service as saving does: the address must be http(s)
/// without credentials; an empty key keeps the stored one (a new service, a
/// changed address or an unreadable stored key need one). The update to
/// store, or the message that refuses it.
async fn check(
    state: &AppState,
    t: &'static Texts,
    kind: ServiceKind,
    form: &ServiceForm,
    choices: Choices,
) -> Result<Result<ServiceUpdate, &'static str>, db::Error> {
    let Some(url) = valid_url(&form.url) else {
        return Ok(Err(t.error_source_url));
    };
    let api_key = form.api_key.trim();
    if api_key.is_empty()
        && let Err(message) = stored_key(state, kind, &url).await?
    {
        return Ok(Err(message(t)));
    }
    Ok(Ok(ServiceUpdate {
        url,
        api_key: (!api_key.is_empty()).then(|| api_key.to_owned()),
        quality_profile_id: choices.quality_profile_id,
        quality_profile_name: choices.quality_profile_name,
        root_folder_path: choices.root_folder_path,
        minimum_availability: choices.minimum_availability,
    }))
}

/// Stores a checked service (sealed key, audit entry, add-on rows).
async fn store(
    state: &AppState,
    root: &Root,
    kind: ServiceKind,
    update: ServiceUpdate,
) -> Result<(), db::Error> {
    service_db::save_request_service(
        &state.db,
        &state.config.secret_key,
        &state.config.public_url,
        &root.actor,
        kind,
        update,
    )
    .await
}

/// Saves one service from its own form (plain names, see
/// [`ServiceForm::read`]).
pub async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Kind(kind): Kind,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let form = ServiceForm::read(kind, &pairs);
    let Ok(choices) = form.checked_choices(kind) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let refuse = |error: &'static str| Failed {
        kind,
        form: &form,
        error: Some(error),
    };
    let update = match check(&state, t, kind, &form, choices).await {
        Ok(Ok(update)) => update,
        Ok(Err(message)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            return requests_page(&state, lang, &root, status, &[refuse(message)]).await;
        }
        Err(e) => return internal(lang, e),
    };
    match store(&state, &root, kind, update).await {
        Ok(()) => see_other(REQUESTS_PATH),
        Err(db::Error::Invalid(_)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            let failed = [refuse(t.requests_key_required)];
            requests_page(&state, lang, &root, status, &failed).await
        }
        Err(e) => internal(lang, e),
    }
}

/// Saves the page's form (both services): only the services whose fields
/// changed ([`ServiceForm::changes`]), each checked as [`save`] does, all
/// in one transaction. If one is refused, nothing is stored and the page
/// shows every changed service as typed, the message at the refused one;
/// a key typed for another one is asked for again (it is never shown).
pub async fn save_all(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let mut changed = Vec::new();
    for kind in KINDS {
        let Some(form) = ServiceForm::of_page(kind, &pairs) else {
            continue;
        };
        let Ok(choices) = form.checked_choices(kind) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let loaded = match service_db::load_request_service(
            &state.db,
            &state.config.secret_key,
            &state.config.public_url,
            kind,
        )
        .await
        {
            Ok(loaded) => loaded,
            Err(e) => return internal(lang, e),
        };
        let stored = match &loaded {
            LoadedService::Missing => None,
            LoadedService::Ready(service) | LoadedService::Unreadable(service) => Some(service),
        };
        if form.changes(&choices, stored) {
            changed.push((kind, form, choices));
        }
    }
    let mut updates = Vec::new();
    let mut refused = Vec::new();
    for (kind, form, choices) in &changed {
        match check(&state, t, *kind, form, choices.clone()).await {
            Ok(Ok(update)) => updates.push((*kind, update)),
            Ok(Err(message)) => refused.push((*kind, message)),
            Err(e) => return internal(lang, e),
        }
    }
    let shown = |refused: &[(ServiceKind, &'static str)]| -> Vec<Failed<'_>> {
        changed
            .iter()
            .map(|(kind, form, _)| Failed {
                kind: *kind,
                form,
                error: refused.iter().find(|(k, _)| k == kind).map(|(_, m)| *m),
            })
            .collect()
    };
    if !refused.is_empty() {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return requests_page(&state, lang, &root, status, &shown(&refused)).await;
    }
    // Only a service saved without a key can be refused here (its stored
    // key changed meanwhile).
    let keyless: Vec<(ServiceKind, &'static str)> = updates
        .iter()
        .filter(|(_, u)| u.api_key.is_none())
        .map(|(kind, _)| (*kind, t.requests_key_required))
        .collect();
    let saved = service_db::save_request_services(
        &state.db,
        &state.config.secret_key,
        &state.config.public_url,
        &root.actor,
        updates,
    )
    .await;
    match saved {
        Ok(()) => see_other(REQUESTS_PATH),
        Err(db::Error::Invalid(_)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            requests_page(&state, lang, &root, status, &shown(&keyless)).await
        }
        Err(e) => internal(lang, e),
    }
}

pub async fn delete(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Kind(kind): Kind,
) -> Response {
    let deleted =
        service_db::delete_request_service(&state.db, &state.config.public_url, &root.actor, kind)
            .await;
    match deleted {
        Ok(()) | Err(db::Error::NotFound) => see_other(REQUESTS_PATH),
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Connection test (htmx)
// ---------------------------------------------------------------------------

fn probe_text(t: &'static Texts, probe: Probe) -> &'static str {
    match probe {
        Probe::Connected => t.test_connected,
        Probe::Unreachable => t.test_unreachable,
        Probe::AuthFailed => t.test_auth_failed,
        Probe::Unexpected => t.test_unexpected,
        Probe::Blocked => t.test_blocked,
        Probe::NoCredential => t.test_no_credential,
    }
}

fn arr_error_text(t: &'static Texts, e: &ArrError) -> &'static str {
    match e {
        ArrError::Unreachable | ArrError::Timeout => t.test_unreachable,
        ArrError::AuthFailed => t.test_auth_failed,
        ArrError::Blocked => t.test_blocked,
        ArrError::Unexpected | ArrError::Validation(_) => t.test_unexpected,
    }
}

/// Which text says why no key can be used.
type KeyMissing = fn(&'static Texts) -> &'static str;

/// The stored key, if it may be sent to `url`: a service is stored, `url`
/// is its address ([`service_db::same_address`]) and the key opens.
/// Otherwise the text that asks for the key; nothing is sent then.
async fn stored_key(
    state: &AppState,
    kind: ServiceKind,
    url: &str,
) -> Result<Result<String, KeyMissing>, db::Error> {
    let loaded = service_db::load_request_service(
        &state.db,
        &state.config.secret_key,
        &state.config.public_url,
        kind,
    )
    .await?;
    Ok(match loaded {
        LoadedService::Missing => Err(|t| t.requests_key_required),
        LoadedService::Unreadable(_) => Err(|t| t.requests_key_unusable),
        LoadedService::Ready(service) if !service_db::same_address(&service.url, url) => {
            Err(|t| t.requests_key_new_address)
        }
        LoadedService::Ready(service) => Ok(service.api_key),
    })
}

/// Tests the entered address with the entered key (else the stored one) and
/// offers the service's quality profiles and root folders. On failure the
/// choices of the form stay as fixed values, so saving keeps them.
pub async fn test(
    State(state): State<AppState>,
    lang: Lang,
    Admin(_root): Admin,
    Kind(kind): Kind,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let form = ServiceForm::read(kind, &pairs);
    let choices = form.lenient_choices(kind);
    let failed = |text: &'static str, choices: Choices| {
        let mut c = ChoiceView::fixed(t, kind, choices);
        c.result = Some((false, text));
        Html(layout::render(&ChoiceTemplate { t, c })).into_response()
    };
    let Some((url, base)) =
        valid_url(&form.url).and_then(|url| Url::parse(&url).ok().map(|base| (url, base)))
    else {
        return failed(t.error_source_url, choices);
    };
    let api_key = match form.api_key.trim() {
        "" => match stored_key(&state, kind, &url).await {
            Ok(Ok(key)) => key,
            Ok(Err(message)) => return failed(message(t), choices),
            Err(e) => return internal(lang, e),
        },
        key => key.to_owned(),
    };
    let arr = Arr::new(kind, base, api_key);
    let probe = arr.probe().await;
    if probe != Probe::Connected {
        return failed(probe_text(t, probe), choices);
    }
    let (profiles, folders) = tokio::join!(arr.quality_profiles(), arr.root_folders());
    let (profiles, folders) = match (profiles, folders) {
        (Ok(profiles), Ok(folders)) => (profiles, folders),
        (Err(e), _) | (_, Err(e)) => return failed(arr_error_text(t, &e), choices),
    };
    let chosen_availability = choices
        .minimum_availability
        .as_deref()
        .unwrap_or(DEFAULT_AVAILABILITY);
    let names: HashMap<String, &str> = profiles
        .iter()
        .map(|p| (p.id.to_string(), p.name.as_str()))
        .collect();
    let profile_names = serde_json::to_string(&names).unwrap_or_default();
    let offered = Offered {
        profile_names,
        profiles: profiles
            .into_iter()
            .map(|p| OptionView {
                selected: choices.quality_profile_id == Some(p.id),
                value: p.id.to_string(),
                label: p.name,
            })
            .collect(),
        folders: folders
            .into_iter()
            .map(|f| OptionView {
                selected: choices.root_folder_path.as_deref() == Some(f.path.as_str()),
                label: f.path.clone(),
                value: f.path,
            })
            .collect(),
        availabilities: match kind {
            ServiceKind::Radarr => AVAILABILITIES
                .iter()
                .map(|v| OptionView {
                    value: (*v).to_owned(),
                    label: availability_label(t, v).to_owned(),
                    selected: *v == chosen_availability,
                })
                .collect(),
            ServiceKind::Sonarr => Vec::new(),
        },
    };
    let mut c = ChoiceView::fixed(t, kind, choices);
    c.result = Some((true, t.test_connected));
    c.offered = Some(offered);
    Html(layout::render(&ChoiceTemplate { t, c })).into_response()
}

// ---------------------------------------------------------------------------
// Right to request
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct RightForm {
    #[serde(default)]
    on: String,
}

/// Gives a profile the right to request (`on=1`) or takes it (`on=0`);
/// anything else is `400`, a profile that does not exist `404`.
pub async fn right(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Target(target): Target,
    ProfileIndex(index): ProfileIndex,
    Form(form): Form<RightForm>,
) -> Response {
    let on = match form.on.as_str() {
        "1" => true,
        "0" => false,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let actor = &root.actor;
    match db::list_profiles(&state.db, actor, target.user_id).await {
        Ok(profiles) if profiles.iter().any(|p| p.profile_index == index) => {}
        Ok(_) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let profile = ProfileRef {
        user_id: target.user_id,
        profile_index: index,
    };
    match service_db::set_may_request(&state.db, &state.config.public_url, actor, profile, on).await
    {
        Ok(()) => see_other(REQUESTS_PATH),
        Err(e) => internal(lang, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn the_page_form_holds_both_services() {
        let form = pairs(&[
            ("csrf", "x"),
            ("radarr.url", "http://r"),
            ("k:radarr", "rk"),
            ("radarr.root_folder_path", "/movies"),
            ("sonarr.url", "http://s"),
            ("k:sonarr", ""),
        ]);
        let radarr = ServiceForm::of_page(ServiceKind::Radarr, &form).unwrap();
        assert_eq!(radarr.url, "http://r");
        assert_eq!(radarr.api_key, "rk");
        assert_eq!(radarr.root_folder_path, "/movies");
        let sonarr = ServiceForm::of_page(ServiceKind::Sonarr, &form).unwrap();
        assert_eq!(sonarr.url, "http://s");
        assert_eq!(sonarr.api_key, "");
        assert_eq!(sonarr.root_folder_path, "");
        // A service's own form: plain names.
        let own = pairs(&[("url", "http://r"), ("api_key", "k")]);
        assert!(ServiceForm::of_page(ServiceKind::Radarr, &own).is_none());
        let read = ServiceForm::read(ServiceKind::Radarr, &own);
        assert_eq!(
            (read.url.as_str(), read.api_key.as_str()),
            ("http://r", "k")
        );
        // The page's names win, the other service's are not read.
        let read = ServiceForm::read(ServiceKind::Sonarr, &form);
        assert_eq!(read.url, "http://s");
    }

    #[test]
    fn only_changed_services_are_saved() {
        let stored = RequestService {
            kind: ServiceKind::Radarr,
            url: "http://r".to_owned(),
            api_key: "k".to_owned(),
            quality_profile_id: Some(4),
            quality_profile_name: Some("HD".to_owned()),
            root_folder_path: Some("/movies".to_owned()),
            minimum_availability: Some("released".to_owned()),
        };
        let form = |list: &[(&str, &str)]| ServiceForm::read(ServiceKind::Radarr, &pairs(list));
        let same = [
            ("radarr.url", "http://r"),
            ("k:radarr", ""),
            ("radarr.quality_profile_id", "4"),
            ("radarr.quality_profile_name", "anders"),
            ("radarr.root_folder_path", "/movies"),
            ("radarr.minimum_availability", "released"),
        ];
        let changes = |f: &ServiceForm, s: Option<&RequestService>| {
            f.changes(&f.choices(ServiceKind::Radarr).unwrap(), s)
        };
        // The profile's name alone is display only.
        assert!(!changes(&form(&same), Some(&stored)));
        for (i, value) in [
            (0, "http://r2"),
            (1, "neu"),
            (2, "5"),
            (4, "/filme"),
            (5, "announced"),
        ] {
            let mut list = same;
            list[i].1 = value;
            assert!(changes(&form(&list), Some(&stored)), "{i}");
        }
        // Not set up: an empty form changes nothing.
        assert!(!changes(
            &form(&[("radarr.url", " "), ("k:radarr", "")]),
            None
        ));
        assert!(changes(&form(&[("radarr.url", "http://r")]), None));
        assert!(changes(&form(&[("k:radarr", "k")]), None));
    }

    /// The logos are inlined: nothing the Content-Security-Policy would
    /// block or that loads anything, no ids that could clash.
    #[test]
    fn logos_are_plain_inline_svg() {
        for svg in [RADARR_LOGO, SONARR_LOGO] {
            assert!(svg.starts_with("<svg "), "{svg}");
            assert!(svg.contains(r#"aria-hidden="true""#));
            assert!(svg.contains(r#"class="service-icon""#));
            for forbidden in [
                "<style", "style=", "<script", "href", "<image", "url(", " id=", "<use", " on",
            ] {
                assert!(!svg.contains(forbidden), "{forbidden}");
            }
        }
    }
}
