//! The request links of the add-on (see [`super::link`]):
//!
//! - `GET`/`HEAD /addon/{key}/anfrage/{blob}.mp4` ([`trigger`]): the
//!   fallback for players that do not know the marker. Opening it requests
//!   the movie, episode or season in Radarr/Sonarr ([`super::execute`]) and
//!   answers with a short clip saying what happened; a status link never
//!   acts and plays the status clip.
//! - `POST /addon/{key}/anfrage/{blob}` ([`request_now`], the app contract's
//!   `requestUrl`, `.mp4` optional): the same request for the Tivio apps,
//!   answered with the state as JSON.
//! - `GET /addon/{key}/anfrage-stand/{blob}` ([`status_now`], the contract's
//!   `statusUrl`): the current state as JSON, or with `Accept:
//!   text/event-stream` as Server-Sent Events while it changes
//!   ([`super::live`]).
//!
//! The contract is described in `docs/app-request-contract.md`.
//!
//! Players open a clip link several times: by themselves right after the
//! list (autoplay: "choose to request" instead of an action), with `HEAD`
//! and with ranges past the start (never an action, the clip served last).
//! Every serve of a link inside the autoplay window slides that window, so
//! a player replaying or re-buffering the clip never acts by itself.
//! Only a `GET` from the first byte or a `POST` acts, once per
//! [`super::guard::LOCK_WINDOW`]; repeated taps get the first outcome. A
//! `POST` skips the autoplay guard: players never send one by themselves.
//! Anything invalid is a 404 without details; keys and links are never
//! logged.

use std::net::SocketAddr;
use std::time::Instant;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};

use super::arr::ServiceKind;
use super::clips::{self, Clip};
use super::entries::label;
use super::guard::{self, Claim, Outcome};
use super::lang::lang_from_code;
use super::link::{RequestKind, RequestTarget, open_request, page_scopes};
use super::status::{
    RequestStatus, STATUS_TIMEOUT, TitleRef, current_status, fresh_status, status_json,
};
use crate::AppState;
use crate::addon::{
    EpisodeMatch, SourceSearch, parse_id, profile_for_key, search_sources, unix_now,
};
use crate::db::ProfileRef;
use crate::db::requests::RequestService;
use crate::providers::MediaRef;

/// A valid link: its key's profile, its target and the service it goes to.
pub(super) struct Authorized {
    pub profile: ProfileRef,
    pub target: RequestTarget,
    pub svc: RequestService,
}

/// Opens `blob` for `key` and checks, as of now, that the key is valid, the
/// link was issued for its profile, and the profile may still request from
/// a complete service. `None`: answer 404.
async fn authorize(state: &AppState, key: &str, blob: &str) -> Option<Authorized> {
    let target = open_request(&state.config.secret_key, key, blob, unix_now())?;
    let (profile, svc) = still_allowed(state, key, &target).await?;
    Some(Authorized {
        profile,
        target,
        svc,
    })
}

/// The access checks of [`authorize`] for an opened `target`: the key is
/// valid, `target` was issued for its profile, and the profile may still
/// request from a complete service. The live status repeats them while it
/// runs.
pub(super) async fn still_allowed(
    state: &AppState,
    key: &str,
    target: &RequestTarget,
) -> Option<(ProfileRef, RequestService)> {
    let profile = match profile_for_key(&state.db, key).await {
        Ok(found) => found?.profile,
        Err(_) => {
            tracing::warn!(error = "database", "Anfrage: Schlüssel nicht prüfbar");
            return None;
        }
    };
    if profile.user_id != target.u || profile.profile_index != target.p {
        return None;
    }
    let svc = service_for(state, profile, service_kind(target)).await?;
    Some((profile, svc))
}

pub async fn trigger(
    State(state): State<AppState>,
    Path((key, blob)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(blob) = blob.strip_suffix(".mp4") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(Authorized {
        profile, target, ..
    }) = authorize(&state, &key, blob).await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let lang = lang_from_code(&target.l);
    let head = method == Method::HEAD;
    let range = headers.get(header::RANGE);
    if target.k == RequestKind::Status {
        return clips::respond(Clip::Status, lang, head, range);
    }
    let scope = target.scope();
    let guard = &state.requests.guard;
    let key_hash = crate::crypto::hash_addon_key(&key);
    if head || clips::range_start(range).is_some_and(|start| start != 0) {
        // Only slides an open autoplay window; never acts.
        guard.is_autoplay(&key_hash, &target.i, Instant::now());
        let clip = guard.last_clip(profile, &scope).unwrap_or(Clip::Status);
        return clips::respond(clip, lang, head, range);
    }
    let now = Instant::now();
    let clip = if guard.is_autoplay(&key_hash, &target.i, now) {
        Clip::ChooseToRequest
    } else {
        act(&state, profile, &target, now)
            .await
            .map_or(Clip::Running, clip_of)
    };
    guard.set_last_clip(profile, &scope, clip, Instant::now());
    clips::respond(clip, lang, false, range)
}

/// `POST /addon/{key}/anfrage/{blob}` (the app contract's `requestUrl`;
/// `.mp4` optional): requests like a tap on the clip link, without the
/// autoplay guard, and answers with the state as JSON. A status link, or
/// anything invalid, is a 404.
pub async fn request_now(
    State(state): State<AppState>,
    Path((key, blob)): Path<(String, String)>,
) -> Response {
    let blob = blob.strip_suffix(".mp4").unwrap_or(&blob);
    let Some(Authorized {
        profile,
        target,
        svc,
    }) = authorize(&state, &key, blob).await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if target.k == RequestKind::Status {
        return StatusCode::NOT_FOUND.into_response();
    }
    let now = Instant::now();
    let outcome = act(&state, profile, &target, now).await;
    // A later open of the clip link serves what this request did.
    state.requests.guard.set_last_clip(
        profile,
        &target.scope(),
        outcome.map_or(Clip::Running, clip_of),
        Instant::now(),
    );
    let status = match outcome {
        // Still running: it finishes in the background.
        None | Some(Outcome::Requested) => RequestStatus::Requested,
        Some(Outcome::AlreadyDownloading) => {
            if let Some(tmdb) = target.m {
                state.requests.status.forget(svc.kind, tmdb);
            }
            match page_media(&target) {
                Some(media) => arr_status(&state, profile, &svc, &target, &media, false).await,
                None => RequestStatus::Requested,
            }
        }
        Some(Outcome::AlreadyAvailable) => RequestStatus::AvailableSoon,
        Some(Outcome::Failed) => RequestStatus::Error,
        Some(Outcome::RateLimited) => RequestStatus::RateLimited,
    };
    contract_answer(&target, &status)
}

/// `GET /addon/{key}/anfrage-stand/{blob}` (the app contract's
/// `statusUrl`): `available` once a source of the profile has the title
/// (the same search as the stream list), else the state in Radarr/Sonarr
/// (kept for [`super::status::STATUS_CACHE_TTL`]). A failing source does
/// not change that: the state comes from Radarr/Sonarr. Never requests;
/// `available_soon` starts refreshing the sources' indexes
/// ([`SourceSearch::refresh_indexes`]).
///
/// With `Accept: text/event-stream` the answer is the live status instead
/// ([`super::live`]): the state as Server-Sent Events while it changes.
pub async fn status_now(
    State(state): State<AppState>,
    Path((key, blob)): Path<(String, String)>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Response {
    let peer = connect.map(|Extension(ConnectInfo(peer))| peer);
    // Streams the device may not play (geo restrictions) are no reason
    // for `available`, as in the stream list.
    let device = crate::addon::device_address(&state, &headers, peer);
    let Some(authorized) = authorize(&state, &key, &blob).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(media) = page_media(&authorized.target) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if super::live::wants_live(&headers) {
        return super::live::serve(&state, &key, authorized, device);
    }
    let Authorized {
        profile,
        target,
        svc,
    } = authorized;
    let search = match search_sources(&state, profile, &media, EpisodeMatch::Numbers).await {
        Ok(mut search) => {
            search.drop_blocked(&state, device).await;
            Some(search)
        }
        Err(_) => {
            tracing::warn!(error = "database", "Anfrage: Quellen nicht ladbar");
            None
        }
    };
    if search.as_ref().is_some_and(SourceSearch::found) {
        return contract_answer(&target, &RequestStatus::Available);
    }
    let status = arr_status(&state, profile, &svc, &target, &media, false).await;
    // Radarr/Sonarr has the file, the sources' indexes do not know it yet.
    if status == RequestStatus::AvailableSoon
        && let Some(search) = &search
    {
        search.refresh_indexes(&state).await;
    }
    contract_answer(&target, &status)
}

/// Carries out the request of `target` for `profile`, at most once per lock
/// window and within the rate limit; `None`: it still runs (it finishes in
/// the background).
async fn act(
    state: &AppState,
    profile: ProfileRef,
    target: &RequestTarget,
    now: Instant,
) -> Option<Outcome> {
    let guard = &state.requests.guard;
    let scope = target.scope();
    let tx = match guard.claim(profile, &scope, now) {
        Claim::Existing(rx) => return guard::await_outcome(rx).await,
        Claim::Fresh(tx) => tx,
    };
    if !guard.take_rate_slot(profile, now) {
        guard.release(profile, &scope);
        return Some(Outcome::RateLimited);
    }
    // The action owns `tx` from here on and frees the lock after a failure.
    super::execute::run(state, target, tx).await
}

/// The page a link was issued on (its Stremio type and id).
pub(super) fn page_media(target: &RequestTarget) -> Option<MediaRef> {
    let (kind, id) = target.i.split_once('/')?;
    parse_id(kind, id)
}

/// The state of the link's title in Radarr/Sonarr, like the stream list asks
/// it (TVDB id and state within [`STATUS_TIMEOUT`]); requestable when it
/// cannot be told. `fresh`: past the state cache ([`fresh_status`]).
pub(super) async fn arr_status(
    state: &AppState,
    profile: ProfileRef,
    svc: &RequestService,
    target: &RequestTarget,
    media: &MediaRef,
    fresh: bool,
) -> RequestStatus {
    match read_arr_status(state, profile, svc, target, media, fresh).await {
        Some(status) => status,
        None => unknown_status(state, profile, target, media),
    }
}

/// The state when Radarr/Sonarr (or TMDB for the TVDB id) failed:
/// requestable, unless the profile is requesting the page.
pub(super) fn unknown_status(
    state: &AppState,
    profile: ProfileRef,
    target: &RequestTarget,
    media: &MediaRef,
) -> RequestStatus {
    let unknown = RequestStatus::Requestable;
    let Some(tmdb) = target.m else {
        return unknown;
    };
    let (season, episode) = match media {
        MediaRef::Movie { .. } => (None, None),
        MediaRef::Episode {
            season, episode, ..
        } => (Some(*season), Some(*episode)),
    };
    unless_requesting(state, profile, tmdb, season, episode, unknown)
}

/// [`arr_status`], but `None` when the state cannot be told (the service
/// or TMDB failed or did not answer in time), so the live status can keep
/// its last good state.
pub(super) async fn read_arr_status(
    state: &AppState,
    profile: ProfileRef,
    svc: &RequestService,
    target: &RequestTarget,
    media: &MediaRef,
    fresh: bool,
) -> Option<RequestStatus> {
    let Some(tmdb) = target.m else {
        return Some(RequestStatus::Requestable);
    };
    let (season, episode) = match media {
        MediaRef::Movie { .. } => (None, None),
        MediaRef::Episode {
            season, episode, ..
        } => (Some(*season), Some(*episode)),
    };
    let status = async {
        let tvdb = match media {
            MediaRef::Movie { .. } => None,
            MediaRef::Episode { .. } => Some(
                state
                    .tmdb
                    .for_profile(
                        &state.db,
                        &state.config.secret_key,
                        profile.user_id,
                        profile.profile_index,
                    )
                    .await
                    .tvdb_id(tmdb)
                    .await?,
            ),
        };
        let title = TitleRef {
            tmdb,
            tvdb,
            season,
            episode,
        };
        if fresh {
            fresh_status(state, svc, &title).await
        } else {
            Some(current_status(state, svc, &title).await)
        }
    };
    let status = tokio::time::timeout(STATUS_TIMEOUT, status)
        .await
        .ok()
        .flatten()?;
    Some(unless_requesting(
        state, profile, tmdb, season, episode, status,
    ))
}

/// `status`, but `Requested` instead of requestable while `profile` has a
/// request of the page running or done within the lock window (Radarr or
/// Sonarr may not show it yet).
pub(crate) fn unless_requesting(
    state: &AppState,
    profile: ProfileRef,
    tmdb: u64,
    season: Option<u32>,
    episode: Option<u32>,
    status: RequestStatus,
) -> RequestStatus {
    if status != RequestStatus::Requestable {
        return status;
    }
    let now = Instant::now();
    let requesting = page_scopes(tmdb, season, episode)
        .iter()
        .any(|scope| state.requests.guard.is_requesting(profile, scope, now));
    if requesting {
        RequestStatus::Requested
    } else {
        status
    }
}

/// The contract's JSON answer: `status` with the label in the link's
/// language.
fn contract_answer(target: &RequestTarget, status: &RequestStatus) -> Response {
    Json(contract_json(target, status)).into_response()
}

/// The contract's fields of `status` (`state`, `label`, …) with the label in
/// the link's language.
pub(super) fn contract_json(target: &RequestTarget, status: &RequestStatus) -> serde_json::Value {
    let text = label(
        lang_from_code(&target.l),
        target.k,
        status,
        target.ls.or(target.s),
        target.le.or(target.e),
    );
    status_json(status, &text)
}

fn clip_of(outcome: Outcome) -> Clip {
    match outcome {
        Outcome::Requested => Clip::Requested,
        Outcome::AlreadyDownloading => Clip::AlreadyDownloading,
        Outcome::AlreadyAvailable => Clip::AlreadyAvailable,
        Outcome::Failed => Clip::Failed,
        Outcome::RateLimited => Clip::RateLimited,
    }
}

/// The service a link of `target` goes to: Radarr for movies, Sonarr for
/// episodes and seasons (a status link by its page).
pub(crate) fn service_kind(target: &RequestTarget) -> ServiceKind {
    match target.k {
        RequestKind::Movie => ServiceKind::Radarr,
        RequestKind::Episode | RequestKind::Season => ServiceKind::Sonarr,
        RequestKind::Status if target.i.starts_with("series/") => ServiceKind::Sonarr,
        RequestKind::Status => ServiceKind::Radarr,
    }
}

/// The service of `kind` for requests of `profile`: only when the profile
/// may request and the service is complete. `None` too when the database
/// cannot tell or the stored key does not open (only the class is logged).
pub(crate) async fn service_for(
    state: &AppState,
    profile: ProfileRef,
    kind: ServiceKind,
) -> Option<RequestService> {
    match crate::db::requests::may_request(&state.db, profile).await {
        Ok(true) => {}
        Ok(false) => return None,
        Err(e) => {
            tracing::warn!(error = error_class(&e), "Anfrage: Recht nicht prüfbar");
            return None;
        }
    }
    match crate::db::requests::request_service(&state.db, &state.config.secret_key, kind).await {
        Ok(service) => service.filter(RequestService::is_complete),
        Err(e) => {
            tracing::warn!(
                service = kind.as_str(),
                error = error_class(&e),
                "Anfrage: Dienst nicht ladbar"
            );
            None
        }
    }
}

/// The class of a database error, for logs (never its text).
pub fn error_class(e: &crate::db::Error) -> &'static str {
    use crate::db::Error;
    match e {
        Error::Db(_) => "database",
        Error::Crypto(_) => "crypto",
        Error::Forbidden => "forbidden",
        Error::NotFound => "not_found",
        Error::Invalid(_) => "invalid",
        Error::AlreadyGranted => "already_granted",
    }
}
