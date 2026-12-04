//! Carrying out a request (movie, episode, season) in Radarr/Sonarr.
//!
//! The action runs in its own task: a player that hangs up does not cancel
//! it, and nobody acts twice, because the task owns the lock's sender until
//! the outcome is sent (see [`super::guard::Guard::claim`]). The task writes
//! the audit entry, drops the cached states of the title, frees the lock
//! after a failure and then sends the outcome, in that order: whoever sees
//! the outcome finds it logged and, after a failure, the lock free.
//!
//! Actions on the same title in the same service run one after the other
//! ([`TitleLocks`]): two requests of one series (two seasons, or a season
//! and an episode, from one profile or two) each read the series and
//! write it back whole, so running at once one would undo the other.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;

use super::arr::{RequestResult, ServiceKind, profile_tag};
use super::guard::Outcome;
use super::lang::{lang_from_code, tmdb_code};
use super::link::{RequestKind, RequestTarget};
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
        let action = request(&state, profile, kind, &target);
        let result = match target.m {
            Some(tmdb) => {
                state
                    .requests
                    .titles
                    .one_at_a_time(kind, tmdb, action)
                    .await
            }
            None => action.await,
        };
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

/// The lock of each title (service, TMDB id) with a request in flight.
type TitleMap = HashMap<(ServiceKind, u64), Arc<tokio::sync::Mutex<()>>>;

/// One lock per title (service, TMDB id), held while a request of it is
/// carried out. Entries go when nobody holds or waits for them.
#[derive(Default)]
pub struct TitleLocks {
    locks: Mutex<TitleMap>,
}

impl TitleLocks {
    /// Runs `action` once no other action on `tmdb` in `kind` runs.
    pub async fn one_at_a_time<T>(
        &self,
        kind: ServiceKind,
        tmdb: u64,
        action: impl Future<Output = T>,
    ) -> T {
        let key = (kind, tmdb);
        let title = Arc::clone(self.map().entry(key).or_default());
        let out = {
            let _turn = title.lock().await;
            action.await
        };
        // The map and `title` are the only holders unless another one waits.
        let mut locks = self.map();
        if locks
            .get(&key)
            .is_some_and(|l| Arc::ptr_eq(l, &title) && Arc::strong_count(l) <= 2)
        {
            locks.remove(&key);
        }
        out
    }

    fn map(&self) -> std::sync::MutexGuard<'_, TitleMap> {
        self.locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map().len()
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
    if target.k == RequestKind::Movie {
        return radarr::request_movie(&arr, &svc, tmdb, &tag)
            .await
            .map_err(|e| arr_error_class(&e));
    }
    if target.k == RequestKind::Status {
        return Err("status");
    }
    let season = target.s.ok_or("season")?;
    let episode = match target.k {
        RequestKind::Episode => Some(target.e.ok_or("episode")?),
        _ => None,
    };
    let tvdb = state
        .tmdb
        .for_profile(
            &state.db,
            &state.config.secret_key,
            profile.user_id,
            profile.profile_index,
        )
        .await
        .tvdb_id(tmdb)
        .await
        .ok_or("tvdb")?;
    let result = match episode {
        Some(number) => sonarr::request_episode(&arr, &svc, tvdb, season, number, &tag).await,
        None => sonarr::request_season(&arr, &svc, tvdb, season, &tag).await,
    };
    result.map_err(|e| arr_error_class(&e))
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
        RequestKind::Episode => (
            "request.episode",
            format!(
                "episode S{}E{}",
                target.s.unwrap_or(0),
                target.e.unwrap_or(0)
            ),
        ),
        RequestKind::Season => (
            "request.season",
            format!("season {}", target.s.unwrap_or(0)),
        ),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn actions_on_one_title_run_one_after_the_other() {
        let locks = Arc::new(TitleLocks::default());
        let running = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let most = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let (locks, running, most) =
                    (Arc::clone(&locks), Arc::clone(&running), Arc::clone(&most));
                tokio::spawn(async move {
                    locks
                        .one_at_a_time(ServiceKind::Sonarr, 1399, async {
                            let now = running.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                            most.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        })
                        .await;
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(most.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Nobody holds or waits: the entry is gone.
        assert_eq!(locks.len(), 0);
    }

    #[tokio::test]
    async fn other_titles_and_services_do_not_wait() {
        let locks = TitleLocks::default();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        // Held until the others are done: they would never finish if they waited.
        let held = locks.one_at_a_time(ServiceKind::Sonarr, 1399, async {
            rx.await.ok();
        });
        let others = async {
            locks
                .one_at_a_time(ServiceKind::Sonarr, 1400, async {})
                .await;
            locks
                .one_at_a_time(ServiceKind::Radarr, 1399, async {})
                .await;
            tx.send(()).ok();
        };
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(held, others) })
            .await
            .expect("other titles ran");
    }
}
