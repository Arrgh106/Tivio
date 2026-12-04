//! Root's page "Anfragen" under `/manage/verwaltung/anfragen`: the
//! connections to Radarr and Sonarr (address, API key, quality profile,
//! root folder and, for Radarr, the minimum availability) and the right to
//! request per profile.
//!
//! Root only ([`Admin`]); every user session gets `404` like an unknown page,
//! also for the connection test (an htmx partial). The API key is never shown
//! again: an empty key field keeps the stored one. The connection test asks
//! the service for its quality profiles and root folders and offers them as
//! choices; without a test the stored choices are shown as fixed values.
//! Every change writes its audit entry and syncs the add-on rows in the same
//! transaction ([`db::requests`]).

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
use super::sources::{see_other, valid_secret, valid_url};
use super::{Root, layout};
use crate::AppState;
use crate::db::requests::{self as service_db, LoadedService, RequestService, ServiceUpdate};
use crate::db::{self, ProfileRef, UserId};
use crate::i18n::{Lang, Texts};
use crate::providers::Probe;
use crate::requests::arr::{Arr, ArrError, ServiceKind};

pub const REQUESTS_PATH: &str = "/manage/verwaltung/anfragen";

/// Radarr's minimum availabilities, in the order they are offered.
const AVAILABILITIES: [&str; 3] = ["announced", "inCinemas", "released"];
/// Preselected when none is chosen yet.
const DEFAULT_AVAILABILITY: &str = "released";
const ROOT_FOLDER_MAX_LEN: usize = 1000;
const PROFILE_NAME_MAX_CHARS: usize = 200;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(REQUESTS_PATH, get(page))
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
#[derive(Deserialize, Default)]
pub struct ServiceForm {
    #[serde(default)]
    url: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    quality_profile_id: String,
    /// Name of the chosen profile, sent with the fixed values.
    #[serde(default)]
    quality_profile_name: String,
    /// After a test: the names of all offered profiles, JSON `{"id": "name"}`.
    #[serde(default)]
    quality_profile_names: String,
    #[serde(default)]
    root_folder_path: String,
    #[serde(default)]
    minimum_availability: String,
}

/// The choices of a form; `Err` for values no page offers (`400`).
struct Choices {
    quality_profile_id: Option<i32>,
    /// Display only: a missing or odd name is no error.
    quality_profile_name: Option<String>,
    root_folder_path: Option<String>,
    minimum_availability: Option<String>,
}

impl ServiceForm {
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

    fn has_fixed(&self) -> bool {
        self.quality_profile_id.is_some()
            || self.root_folder_path.is_some()
            || self.minimum_availability.is_some()
    }
}

struct CardView {
    kind: &'static str,
    name: &'static str,
    url: String,
    /// A service is stored (with a key).
    stored: bool,
    /// Its stored key does not open any more: it must be entered again.
    unreadable: bool,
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
    error: Option<&'a str>,
    cards: Vec<CardView>,
    rights: Vec<RightView>,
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

/// A form that failed to save: shown again in its card with the message.
struct Failed<'a> {
    kind: ServiceKind,
    form: &'a ServiceForm,
    error: &'a str,
}

async fn requests_page(
    state: &AppState,
    lang: Lang,
    root: &Root,
    status: StatusCode,
    failed: Option<Failed<'_>>,
) -> Response {
    let t = lang.texts();
    let mut cards = Vec::new();
    for kind in [ServiceKind::Radarr, ServiceKind::Sonarr] {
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
        let (stored, unreadable) = match loaded {
            LoadedService::Missing => (None, false),
            LoadedService::Ready(service) => (Some(service), false),
            LoadedService::Unreadable(service) => (Some(service), true),
        };
        let (url, choices) = match (&failed, &stored) {
            (Some(f), _) if f.kind == kind => (f.form.url.trim().to_owned(), {
                f.form.lenient_choices(kind)
            }),
            (_, Some(service)) => (service.url.clone(), stored_choices(service)),
            (_, None) => (String::new(), ServiceForm::default().lenient_choices(kind)),
        };
        cards.push(CardView {
            kind: kind.as_str(),
            name: service_name(kind),
            url,
            stored: stored.is_some(),
            unreadable,
            complete: !unreadable && stored.as_ref().is_some_and(RequestService::is_complete),
            choice: ChoiceView::fixed(t, kind, choices),
        });
    }
    let server_tmdb_key = state.tmdb.has_fallback();
    let rights = match service_db::request_rights(&state.db, &state.config.secret_key).await {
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
        error: failed.as_ref().map(|f| f.error),
        cards,
        rights,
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
    requests_page(&state, lang, &root, StatusCode::OK, None).await
}

// ---------------------------------------------------------------------------
// Save and remove a service
// ---------------------------------------------------------------------------

/// Saves a service card. The address must be http(s) without credentials;
/// an empty key keeps the stored one (a new service needs one).
pub async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Kind(kind): Kind,
    Form(form): Form<ServiceForm>,
) -> Response {
    let t = lang.texts();
    let refuse = |error: &'static str| Failed {
        kind,
        form: &form,
        error,
    };
    let Ok(choices) = form.choices(kind) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let api_key = form.api_key.trim();
    if !valid_secret(api_key) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(url) = valid_url(&form.url) else {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return requests_page(
            &state,
            lang,
            &root,
            status,
            Some(refuse(t.error_source_url)),
        )
        .await;
    };
    if api_key.is_empty() {
        let missing = match stored_key(&state, kind, &url).await {
            Ok(Ok(_)) => None,
            Ok(Err(message)) => Some(message(t)),
            Err(e) => return internal(lang, e),
        };
        if let Some(message) = missing {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            return requests_page(&state, lang, &root, status, Some(refuse(message))).await;
        }
    }
    let update = ServiceUpdate {
        url,
        api_key: (!api_key.is_empty()).then(|| api_key.to_owned()),
        quality_profile_id: choices.quality_profile_id,
        quality_profile_name: choices.quality_profile_name,
        root_folder_path: choices.root_folder_path,
        minimum_availability: choices.minimum_availability,
    };
    let saved = service_db::save_request_service(
        &state.db,
        &state.config.secret_key,
        &state.config.public_url,
        &root.actor,
        kind,
        update,
    )
    .await;
    match saved {
        Ok(()) => see_other(REQUESTS_PATH),
        Err(db::Error::Invalid(_)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            requests_page(
                &state,
                lang,
                &root,
                status,
                Some(refuse(t.requests_key_required)),
            )
            .await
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
    Form(form): Form<ServiceForm>,
) -> Response {
    let t = lang.texts();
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
