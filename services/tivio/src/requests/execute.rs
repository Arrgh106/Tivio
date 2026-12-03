//! Carrying out a request (movie, season, whole series) in Radarr/Sonarr.
//!
//! The action runs in its own task: a player that hangs up does not cancel
//! it, and nobody acts twice, because the task owns the lock's sender until
//! the outcome is sent (see [`super::guard::Guard::claim`]). The task writes
//! the audit entry, drops the cached states of the title, frees the lock
//! after a failure and then sends the outcome, in that order: whoever sees
//! the outcome finds it logged and, after a failure, the lock free.

use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;

use super::arr::{RequestResult, ServiceKind, profile_tag};
use super::guard::Outcome;
use super::lang::{lang_from_code, tmdb_code};
use super::link::{RequestKind, RequestTarget};
use super::sonarr::SeasonScope;
use super::status::arr_error_class;
use super::web::{service_for, service_kind};
use super::{radarr, sonarr};
use crate::AppState;
use crate::db::{Actor, ProfileRef};
use crate::tmdb::{MediaKind, TitleId};

/// How long the opening of a link waits for the outcome; then the request
/// finishes in the background.
pub const TRIGGER_WAIT: Duration = Duration::from_secs(5);

/// Starts the request of `target` and waits at most [`TRIGGER_WAIT`] for its
/// outcome; `None`: it still runs. The task sends the outcome through `tx`.
pub async fn run(
    state: &AppState,
    target: &RequestTarget,
    tx: watch::Sender<Option<Outcome>>,
) -> Option<Outcome> {
    let mut rx = tx.subscribe();
    let state = state.clone();
    let target = target.clone();
    tokio::spawn(async move {
        let profile = ProfileRef {
            user_id: target.u,
            profile_index: target.p,
        };
        let kind = service_kind(&target);
        let result = request(&state, profile, kind, &target).await;
        if let Err(class) = result {
            tracing::warn!(
                service = kind.as_str(),
                error = class,
                "Anfrage fehlgeschlagen"
            );
        }
        audit(&state, profile, kind, &target, result).await;
        if let Some(tmdb) = target.m {
            state.requests.status.forget(kind, tmdb);
        }
        let outcome = match result {
            Ok(RequestResult::Requested) => Outcome::Requested,
            Ok(RequestResult::AlreadyDownloading) => Outcome::AlreadyDownloading,
            Ok(RequestResult::AlreadyAvailable) => Outcome::AlreadyAvailable,
            Err(_) => Outcome::Failed,
        };
        if outcome == Outcome::Failed {
            // A failure does not hold the request: the next tap tries again.
            // Waiters on this action still get the outcome through `tx`.
            state.requests.guard.release(profile, &target.scope());
        }
        // Nobody may be listening; the lock keeps the value either way.
        let _ = tx.send(Some(outcome));
    });
    match tokio::time::timeout(TRIGGER_WAIT, rx.wait_for(Option::is_some)).await {
        Ok(Ok(outcome)) => *outcome,
        // Still running (or the task died: the lock is free again).
        _ => None,
    }
}

/// The request itself; `Err` carries the error class for the log.
async fn request(
    state: &AppState,
    profile: ProfileRef,
    kind: ServiceKind,
    target: &RequestTarget,
) -> Result<RequestResult, &'static str> {
    let tmdb = target.m.ok_or("tmdb")?;
    let svc = service_for(state, profile, kind).await.ok_or("service")?;
    let arr = svc.arr().ok_or("url")?;
    let tag = profile_tag(profile.user_id, profile.profile_index);
    let scope = match target.k {
        RequestKind::Movie => {
            return radarr::request_movie(&arr, &svc, tmdb, &tag)
                .await
                .map_err(|e| arr_error_class(&e));
        }
        RequestKind::Season => SeasonScope::One(target.s.ok_or("season")?),
        RequestKind::Series => SeasonScope::AllRegular,
        RequestKind::Status => return Err("status"),
    };
    let tvdb = state
        .tmdb
        .for_profile(&state.db, profile.user_id, profile.profile_index)
        .await
        .tvdb_id(tmdb)
        .await
        .ok_or("tvdb")?;
    sonarr::request_seasons(&arr, &svc, tvdb, scope, &tag)
        .await
        .map_err(|e| arr_error_class(&e))
}

/// The audit entry of one carried out request (also a failed one).
async fn audit(
    state: &AppState,
    profile: ProfileRef,
    kind: ServiceKind,
    target: &RequestTarget,
    result: Result<RequestResult, &'static str>,
) {
    let (action, scope) = match target.k {
        RequestKind::Movie => ("request.movie", "movie".to_owned()),
        RequestKind::Season => (
            "request.season",
            format!("season {}", target.s.unwrap_or(0)),
        ),
        RequestKind::Series => ("request.series", "series".to_owned()),
        RequestKind::Status => return,
    };
    let mut details = json!({
        "service": kind.as_str(),
        "tmdb_id": target.m,
        "scope": scope,
        "result": match result {
            Ok(RequestResult::Requested) => "requested",
            Ok(RequestResult::AlreadyDownloading) => "already_downloading",
            Ok(RequestResult::AlreadyAvailable) => "already_available",
            Err(_) => "error",
        },
    });
    if let Some(title) = known_title(state, target) {
        details["title"] = json!(title);
    }
    let written = crate::db::audit(
        &state.db,
        &Actor::User(profile.user_id),
        action,
        &crate::db::profile_audit_target(profile.user_id, profile.profile_index),
        details,
    )
    .await;
    if written.is_err() {
        tracing::warn!(error = "database", "Anfrage nicht protokolliert");
    }
}

/// The title's name as the stream list got it from TMDB (cache only).
fn known_title(state: &AppState, target: &RequestTarget) -> Option<String> {
    let media = match target.k {
        RequestKind::Movie => MediaKind::Movie,
        _ => MediaKind::Series,
    };
    let language = tmdb_code(lang_from_code(&target.l));
    state
        .tmdb
        .scoped(None)
        .cached_meta(&TitleId::Tmdb(target.m?), media, language)
        .flatten()
        .map(|meta| meta.title)
}
