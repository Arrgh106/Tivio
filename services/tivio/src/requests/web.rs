//! `GET`/`HEAD /addon/{key}/anfrage/{blob}.mp4`: a request link (see
//! [`super::link`]). Opening it acts (for now: the test entry writes the
//! audit entry `request.test`) and answers with a short clip saying what
//! happened.
//!
//! Players open such a link several times: by themselves right after the
//! list (autoplay: "choose to request" instead of an action), with `HEAD`
//! and with ranges past the start (never an action, the clip served last).
//! Every serve of a link inside the autoplay window slides that window, so
//! a player replaying or re-buffering the clip never acts by itself.
//! Only a `GET` from the first byte acts, once per [`super::guard::LOCK_WINDOW`];
//! repeated taps get the first outcome. Anything invalid is a 404 without
//! details; keys and links are never logged.

use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::clips::{self, Clip};
use super::guard::{self, Claim, Outcome};
use super::lang::lang_from_code;
use super::link::{RequestKind, RequestTarget, open_request};
use crate::AppState;
use crate::addon::{KeyProfile, profile_for_key, unix_now};
use crate::db::{Actor, ProfileRef};

pub async fn trigger(
    State(state): State<AppState>,
    Path((key, blob)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(blob) = blob.strip_suffix(".mp4") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(target) = open_request(&state.config.secret_key, &key, blob, unix_now()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let key_profile = match profile_for_key(&state.db, &key).await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => {
            tracing::warn!(error = "database", "Anfrage: Schlüssel nicht prüfbar");
            return StatusCode::NOT_FOUND.into_response();
        }
    };
    let profile = key_profile.profile;
    if profile.user_id != target.u
        || profile.profile_index != target.p
        || !may_see_entries(&state, profile).await
    {
        return StatusCode::NOT_FOUND.into_response();
    }

    let lang = lang_from_code(&target.l);
    let scope = target.scope();
    let range = headers.get(header::RANGE);
    let head = method == Method::HEAD;
    let guard = &state.requests.guard;
    let key_hash = crate::crypto::hash_addon_key(&key);
    if head || clips::range_start(range).is_some_and(|start| start != 0) {
        // Only slides an open autoplay window; never acts.
        guard.is_autoplay(&key_hash, &target.i, Instant::now());
        let clip = guard.last_clip(profile, &scope).unwrap_or(Clip::Status);
        return clips::respond(clip, lang, head, range);
    }
    let clip = decide(&state, &key_hash, &key_profile, &target, Instant::now()).await;
    guard.set_last_clip(profile, &scope, clip, Instant::now());
    clips::respond(clip, lang, false, range)
}

/// What a deliberate open of a link does, as the clip to answer with.
async fn decide(
    state: &AppState,
    key_hash: &str,
    key_profile: &KeyProfile,
    target: &RequestTarget,
    now: Instant,
) -> Clip {
    let guard = &state.requests.guard;
    let profile = key_profile.profile;
    if guard.is_autoplay(key_hash, &target.i, now) {
        return Clip::ChooseToRequest;
    }
    let scope = target.scope();
    let tx = match guard.claim(profile, &scope, now) {
        Claim::Existing(rx) => {
            return guard::await_outcome(rx)
                .await
                .map_or(Clip::Running, clip_of);
        }
        Claim::Fresh(tx) => tx,
    };
    if !guard.take_rate_slot(profile, now) {
        guard.release(profile, &scope);
        return Clip::RateLimited;
    }
    let outcome = act(state, profile, target).await;
    // Nobody may be listening; the lock keeps the value either way.
    let _ = tx.send(Some(outcome));
    if outcome == Outcome::Failed {
        // A failure does not hold the request: the next tap tries again.
        guard.release(profile, &scope);
    }
    clip_of(outcome)
}

/// The action of a link.
async fn act(state: &AppState, profile: ProfileRef, target: &RequestTarget) -> Outcome {
    match target.k {
        RequestKind::Test => {
            let written = crate::db::audit(
                &state.db,
                &Actor::User(profile.user_id),
                "request.test",
                &crate::db::profile_audit_target(profile.user_id, profile.profile_index),
                json!({ "title_id": target.i }),
            )
            .await;
            match written {
                Ok(()) => Outcome::Requested,
                Err(_) => {
                    tracing::warn!(error = "database", "Anfrage: Test nicht protokolliert");
                    Outcome::Failed
                }
            }
        }
        // Not issued yet: requests to Radarr/Sonarr follow.
        RequestKind::Movie | RequestKind::Season | RequestKind::Series | RequestKind::Status => {
            Outcome::Failed
        }
    }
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

/// Whether `profile` gets request entries: it has the right and at least
/// one service is complete. `false` when the database cannot tell.
pub(crate) async fn may_see_entries(state: &AppState, profile: ProfileRef) -> bool {
    let check = async {
        Ok::<_, crate::db::Error>(
            crate::db::requests::may_request(&state.db, profile).await?
                && crate::db::requests::any_service_complete(&state.db).await?,
        )
    };
    match check.await {
        Ok(may) => may,
        Err(e) => {
            tracing::warn!(error = error_class(&e), "Anfrage: Recht nicht prüfbar");
            false
        }
    }
}

/// The class of a database error, for logs (never its text).
fn error_class(e: &crate::db::Error) -> &'static str {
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
