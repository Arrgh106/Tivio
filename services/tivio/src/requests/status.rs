//! The state of a title in Radarr/Sonarr, as the request entries show it
//! (table "Einträge" of the spec): asked with a short timeout and kept for
//! [`STATUS_CACHE_TTL`]. A service that does not answer in time counts as
//! "requestable" (the trigger then reports the failure in its clip).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::arr::{ArrError, QueueItem, ServiceKind};
use super::radarr::{self, Movie};
use super::sonarr::{self, Episode, Series};
use crate::AppState;
use crate::db::requests::RequestService;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestStatus {
    /// Not there (or the series, season or episode is not monitored).
    Requestable,
    /// Monitored, nothing loaded yet: the service searches.
    Requested,
    /// In the queue. `time_left`: the remaining time as the service
    /// reports it (`timeleft`, `[d.]HH:MM:SS`, for the label); `eta`: the
    /// expected end (`estimatedCompletionTime`) as an ISO time.
    Downloading {
        progress: u8,
        time_left: Option<String>,
        eta: Option<String>,
    },
    /// Downloaded, the service moves it into the library.
    Importing,
    /// Monitored but not released yet; `available_from`: `YYYY-MM-DD`.
    WaitingRelease {
        available_from: Option<String>,
    },
    /// The file is there, the sources do not have it yet.
    AvailableSoon,
    /// A source has it.
    Available,
    Error,
    RateLimited,
}

/// How long the stream list waits for the state.
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a state is kept.
pub const STATUS_CACHE_TTL: Duration = Duration::from_secs(15);
/// Shorter for a running download, so polling apps get fresh progress.
pub const DOWNLOADING_CACHE_TTL: Duration = Duration::from_secs(5);

fn ttl(status: &RequestStatus) -> Duration {
    if matches!(status, RequestStatus::Downloading { .. }) {
        DOWNLOADING_CACHE_TTL
    } else {
        STATUS_CACHE_TTL
    }
}
/// The cache is pruned of expired entries once it holds more than this.
const PRUNE_ABOVE: usize = 10_000;

/// The title whose state is asked: a movie, or an episode of a series.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleRef {
    pub tmdb: u64,
    /// The series' TVDB id (Sonarr finds series by it).
    pub tvdb: Option<u64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

type CacheKey = (ServiceKind, u64, Option<u32>, Option<u32>);

/// Recent states per (service, TMDB id, season, episode).
#[derive(Default)]
pub struct StatusCache {
    entries: Mutex<HashMap<CacheKey, (Instant, RequestStatus)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl StatusCache {
    fn get(&self, key: &CacheKey, now: Instant) -> Option<RequestStatus> {
        lock(&self.entries)
            .get(key)
            .filter(|(at, status)| now.saturating_duration_since(*at) < ttl(status))
            .map(|(_, status)| status.clone())
    }

    fn put(&self, key: CacheKey, status: RequestStatus, now: Instant) {
        let mut entries = lock(&self.entries);
        if entries.len() > PRUNE_ABOVE {
            entries.retain(|_, (at, _)| now.saturating_duration_since(*at) < STATUS_CACHE_TTL);
        }
        entries.insert(key, (now, status));
    }

    /// Drops every state of the title `tmdb` in `kind` (after a request).
    pub fn forget(&self, kind: ServiceKind, tmdb: u64) {
        lock(&self.entries).retain(|(k, t, _, _), _| !(*k == kind && *t == tmdb));
    }
}

/// The state of a movie Radarr has (or not), with its queue entries.
pub fn movie_status(movie: Option<&Movie>, queue: &[QueueItem]) -> RequestStatus {
    let Some(m) = movie else {
        return RequestStatus::Requestable;
    };
    if let Some(item) = queue.first() {
        return queued(item);
    }
    if m.has_file {
        return RequestStatus::AvailableSoon;
    }
    if m.monitored && !m.is_available {
        return match radarr::release_date(m) {
            Some(date) => RequestStatus::WaitingRelease {
                available_from: Some(date),
            },
            None => RequestStatus::Requested,
        };
    }
    if m.monitored {
        RequestStatus::Requested
    } else {
        RequestStatus::Requestable
    }
}

/// The state of the opened episode (`episode`) of a series
/// Sonarr has (or not), with the series' queue entries.
pub fn episode_status(
    series: Option<&Series>,
    episode: Option<&Episode>,
    queue: &[QueueItem],
    now: jiff::Timestamp,
) -> RequestStatus {
    let not_requested = RequestStatus::Requestable;
    let (Some(s), Some(ep)) = (series, episode) else {
        return not_requested;
    };
    // Loading or there, however it is monitored.
    if let Some(item) = queue.iter().find(|q| q.episode_id == Some(ep.id)) {
        return queued(item);
    }
    if ep.has_file {
        return RequestStatus::AvailableSoon;
    }
    // Sonarr searches a monitored episode of a monitored series, whatever
    // its season says (an episode request leaves the season off). An
    // unmonitored series is not searched: it can be requested again.
    if !s.monitored || !ep.monitored {
        return not_requested;
    }
    if ep.aired(now) {
        RequestStatus::Requested
    } else {
        RequestStatus::WaitingRelease {
            available_from: ep
                .air_date_utc
                .as_deref()
                .and_then(|d| d.get(..10))
                .map(str::to_owned),
        }
    }
}

fn queued(item: &QueueItem) -> RequestStatus {
    if item.importing() {
        RequestStatus::Importing
    } else {
        RequestStatus::Downloading {
            progress: item.progress(),
            time_left: item.timeleft.clone(),
            eta: item
                .eta
                .as_deref()
                .and_then(|t| t.parse::<jiff::Timestamp>().ok())
                // Whole seconds, UTC (`2026-12-03T12:12:00Z`), as the contract says.
                .and_then(|t| t.round(jiff::Unit::Second).ok())
                .map(|t| t.to_string()),
        }
    }
}

/// The state of `title` in `svc`: from the cache, else asked within
/// [`STATUS_TIMEOUT`]. Failures and timeouts give `Requestable` (not
/// cached); only the error class is logged.
pub async fn current_status(
    state: &AppState,
    svc: &RequestService,
    title: &TitleRef,
) -> RequestStatus {
    ask(state, svc, title, true)
        .await
        .unwrap_or(RequestStatus::Requestable)
}

/// [`current_status`] without the cache: always asks the service (and
/// keeps the answer for the others). For the live status, whose pace is
/// shorter than the cache's. `None` when the service failed or did not
/// answer in time (logged like [`current_status`]).
pub async fn fresh_status(
    state: &AppState,
    svc: &RequestService,
    title: &TitleRef,
) -> Option<RequestStatus> {
    ask(state, svc, title, false).await
}

async fn ask(
    state: &AppState,
    svc: &RequestService,
    title: &TitleRef,
    cached: bool,
) -> Option<RequestStatus> {
    let cache = &state.requests.status;
    let key = (svc.kind, title.tmdb, title.season, title.episode);
    if cached && let Some(hit) = cache.get(&key, Instant::now()) {
        return Some(hit);
    }
    let fallback = None;
    match tokio::time::timeout(STATUS_TIMEOUT, fetch(svc, title)).await {
        Ok(Ok(status)) => {
            cache.put(key, status.clone(), Instant::now());
            Some(status)
        }
        Ok(Err(e)) => {
            tracing::warn!(
                service = svc.kind.as_str(),
                error = arr_error_class(&e),
                "Anfrage: Stand nicht abfragbar"
            );
            fallback
        }
        Err(_) => {
            tracing::warn!(
                service = svc.kind.as_str(),
                error = "timeout",
                "Anfrage: Stand nicht abfragbar"
            );
            fallback
        }
    }
}

async fn fetch(svc: &RequestService, title: &TitleRef) -> Result<RequestStatus, ArrError> {
    let arr = svc.arr().ok_or(ArrError::Unexpected)?;
    match svc.kind {
        ServiceKind::Radarr => {
            let Some(movie) = radarr::movie(&arr, title.tmdb, STATUS_TIMEOUT).await? else {
                return Ok(movie_status(None, &[]));
            };
            let queue = radarr::queue(&arr, movie.id, STATUS_TIMEOUT).await?;
            Ok(movie_status(Some(&movie), &queue))
        }
        ServiceKind::Sonarr => {
            let (Some(tvdb), Some(season)) = (title.tvdb, title.season) else {
                return Err(ArrError::Unexpected);
            };
            let Some(series) = sonarr::series(&arr, tvdb, STATUS_TIMEOUT).await? else {
                return Ok(episode_status(None, None, &[], jiff::Timestamp::now()));
            };
            let (episodes, queue) = tokio::try_join!(
                sonarr::episodes(&arr, series.id, season, STATUS_TIMEOUT),
                sonarr::queue(&arr, series.id, STATUS_TIMEOUT),
            )?;
            let episode = episodes.iter().find(|e| Some(e.number) == title.episode);
            Ok(episode_status(
                Some(&series),
                episode,
                &queue,
                jiff::Timestamp::now(),
            ))
        }
    }
}

/// The class of a Radarr/Sonarr error, for logs.
pub(crate) fn arr_error_class(e: &ArrError) -> &'static str {
    match e {
        ArrError::Unreachable => "unreachable",
        ArrError::Timeout => "timeout",
        ArrError::AuthFailed => "auth",
        ArrError::Blocked => "blocked",
        ArrError::Unexpected => "unexpected",
        ArrError::Validation(_) => "validation",
    }
}

/// The `state` of the app contract.
pub fn state_name(s: &RequestStatus) -> &'static str {
    match s {
        RequestStatus::Requestable => "requestable",
        RequestStatus::Requested => "requested",
        RequestStatus::Downloading { .. } => "downloading",
        RequestStatus::Importing => "importing",
        RequestStatus::WaitingRelease { .. } => "waiting_release",
        RequestStatus::AvailableSoon => "available_soon",
        RequestStatus::Available => "available",
        RequestStatus::Error => "error",
        RequestStatus::RateLimited => "rate_limited",
    }
}

/// The state as the app contract carries it: `state`, `label` and, when
/// known, `progress`, `eta` (ISO time) and `availableFrom` (`YYYY-MM-DD`).
pub fn status_json(s: &RequestStatus, label: &str) -> Value {
    let mut v = json!({ "state": state_name(s), "label": label });
    match s {
        RequestStatus::Downloading { progress, eta, .. } => {
            v["progress"] = json!(progress);
            if let Some(eta) = eta {
                v["eta"] = json!(eta);
            }
        }
        RequestStatus::WaitingRelease {
            available_from: Some(date),
        } => v["availableFrom"] = json!(date),
        _ => {}
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(has_file: bool, monitored: bool, is_available: bool) -> Movie {
        serde_json::from_value(json!({
            "id": 7, "title": "The Matrix", "hasFile": has_file, "monitored": monitored,
            "isAvailable": is_available, "minimumAvailability": "released",
            "digitalRelease": "2027-01-15T00:00:00Z", "physicalRelease": "2027-02-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn queue_item(state: &str, episode_id: Option<i64>) -> QueueItem {
        serde_json::from_value(json!({
            "size": 1000.0, "sizeleft": 550.0, "timeleft": "00:12:00",
            "estimatedCompletionTime": "2026-12-03T12:12:00Z",
            "trackedDownloadState": state, "episodeId": episode_id
        }))
        .unwrap()
    }

    /// A series with seasons 0 (off), 1 and 2 monitored as given.
    fn series(s1: bool, s2: bool) -> Series {
        let raw = json!({"id": 3, "seasons": [
            {"seasonNumber": 0, "monitored": false},
            {"seasonNumber": 1, "monitored": s1},
            {"seasonNumber": 2, "monitored": s2},
        ]});
        Series {
            id: 3,
            monitored: true,
            seasons: vec![(0, false), (1, s1), (2, s2)],
            raw,
        }
    }

    fn episode(has_file: bool, monitored: bool, air: Option<&str>) -> Episode {
        serde_json::from_value(json!({
            "id": 11, "seasonNumber": 1, "episodeNumber": 2, "hasFile": has_file,
            "monitored": monitored, "airDateUtc": air
        }))
        .unwrap()
    }

    fn now() -> jiff::Timestamp {
        "2026-12-03T12:00:00Z".parse().unwrap()
    }

    const PAST: Option<&str> = Some("2020-01-01T02:00:00Z");
    const FUTURE: Option<&str> = Some("2027-01-15T02:00:00Z");

    fn requestable() -> RequestStatus {
        RequestStatus::Requestable
    }

    #[test]
    fn movie_not_in_radarr_is_requestable() {
        assert_eq!(movie_status(None, &[]), requestable());
    }

    #[test]
    fn movie_in_queue_downloads_or_imports() {
        let m = movie(false, true, true);
        assert_eq!(
            movie_status(Some(&m), &[queue_item("downloading", None)]),
            RequestStatus::Downloading {
                progress: 45,
                time_left: Some("00:12:00".into()),
                eta: Some("2026-12-03T12:12:00Z".into())
            }
        );
        assert_eq!(
            movie_status(Some(&m), &[queue_item("importPending", None)]),
            RequestStatus::Importing
        );
    }

    #[test]
    fn movie_with_file_is_available_soon() {
        assert_eq!(
            movie_status(Some(&movie(true, true, true)), &[]),
            RequestStatus::AvailableSoon
        );
    }

    #[test]
    fn unreleased_monitored_movie_waits_for_its_date() {
        assert_eq!(
            movie_status(Some(&movie(false, true, false)), &[]),
            RequestStatus::WaitingRelease {
                available_from: Some("2027-01-15".into())
            }
        );
        let mut undated = movie(false, true, false);
        undated.digital_release = None;
        undated.physical_release = None;
        assert_eq!(movie_status(Some(&undated), &[]), RequestStatus::Requested);
    }

    #[test]
    fn monitored_movie_is_requested_unmonitored_requestable() {
        assert_eq!(
            movie_status(Some(&movie(false, true, true)), &[]),
            RequestStatus::Requested
        );
        assert_eq!(
            movie_status(Some(&movie(false, false, true)), &[]),
            requestable()
        );
    }

    #[test]
    fn series_not_in_sonarr_is_requestable() {
        assert_eq!(episode_status(None, None, &[], now()), requestable());
    }

    #[test]
    fn unmonitored_season_is_requestable() {
        let s = series(false, true);
        let ep = episode(false, false, PAST);
        assert_eq!(
            episode_status(Some(&s), Some(&ep), &[], now()),
            requestable()
        );
    }

    #[test]
    fn unmonitored_series_is_requestable_like_an_unmonitored_season() {
        // Season and episode monitored, the series not: Sonarr searches
        // nothing, so it is not "requested".
        let mut s = series(true, false);
        s.monitored = false;
        let ep = episode(false, true, PAST);
        assert_eq!(
            episode_status(Some(&s), Some(&ep), &[], now()),
            requestable()
        );
    }

    #[test]
    fn unknown_episode_is_requestable() {
        assert_eq!(
            episode_status(Some(&series(true, false)), None, &[], now()),
            requestable()
        );
    }

    #[test]
    fn episode_in_queue_downloads_or_imports() {
        let s = series(true, false);
        let ep = episode(false, true, PAST);
        assert_eq!(
            episode_status(
                Some(&s),
                Some(&ep),
                &[
                    queue_item("downloading", Some(10)),
                    queue_item("downloading", Some(11))
                ],
                now()
            ),
            RequestStatus::Downloading {
                progress: 45,
                time_left: Some("00:12:00".into()),
                eta: Some("2026-12-03T12:12:00Z".into())
            }
        );
        assert_eq!(
            episode_status(
                Some(&s),
                Some(&ep),
                &[queue_item("importing", Some(11))],
                now()
            ),
            RequestStatus::Importing
        );
        // Another episode's download says nothing about this one.
        assert_eq!(
            episode_status(
                Some(&s),
                Some(&ep),
                &[queue_item("downloading", Some(10))],
                now()
            ),
            RequestStatus::Requested
        );
    }

    #[test]
    fn episode_with_file_is_available_soon() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), Some(&episode(true, true, PAST)), &[], now()),
            RequestStatus::AvailableSoon
        );
    }

    #[test]
    fn episode_unaired_and_monitored_waits() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), Some(&episode(false, true, FUTURE)), &[], now()),
            RequestStatus::WaitingRelease {
                available_from: Some("2027-01-15".into())
            }
        );
        assert_eq!(
            episode_status(Some(&s), Some(&episode(false, true, None)), &[], now()),
            RequestStatus::WaitingRelease {
                available_from: None
            }
        );
        // Unaired and not monitored: request entries.
        assert_eq!(
            episode_status(Some(&s), Some(&episode(false, false, FUTURE)), &[], now()),
            requestable()
        );
    }

    #[test]
    fn aired_monitored_episode_is_requested() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), Some(&episode(false, true, PAST)), &[], now()),
            RequestStatus::Requested
        );
    }

    #[test]
    fn season_monitored_episode_not_is_requestable() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), Some(&episode(false, false, PAST)), &[], now()),
            requestable()
        );
    }

    #[test]
    fn requested_episode_of_an_unmonitored_season_shows_its_state() {
        // After an episode request: series on, season 1 off, episode on.
        let s = series(false, false);
        let ep = episode(false, true, PAST);
        assert_eq!(
            episode_status(Some(&s), Some(&ep), &[], now()),
            RequestStatus::Requested
        );
        assert_eq!(
            episode_status(
                Some(&s),
                Some(&ep),
                &[queue_item("downloading", Some(11))],
                now()
            ),
            RequestStatus::Downloading {
                progress: 45,
                time_left: Some("00:12:00".into()),
                eta: Some("2026-12-03T12:12:00Z".into())
            }
        );
        assert_eq!(
            episode_status(Some(&s), Some(&episode(true, true, PAST)), &[], now()),
            RequestStatus::AvailableSoon
        );
        assert_eq!(
            episode_status(Some(&s), Some(&episode(false, true, FUTURE)), &[], now()),
            RequestStatus::WaitingRelease {
                available_from: Some("2027-01-15".into())
            }
        );
        // Loading or there counts in a paused series too.
        let mut paused = series(false, false);
        paused.monitored = false;
        assert_eq!(
            episode_status(
                Some(&paused),
                Some(&ep),
                &[queue_item("importing", Some(11))],
                now()
            ),
            RequestStatus::Importing
        );
        assert_eq!(
            episode_status(Some(&paused), Some(&ep), &[], now()),
            requestable()
        );
    }

    #[test]
    fn running_download_is_cached_only_briefly() {
        let cache = StatusCache::default();
        let t0 = Instant::now();
        let key = (ServiceKind::Radarr, 7, None, None);
        let downloading = RequestStatus::Downloading {
            progress: 45,
            time_left: None,
            eta: None,
        };
        cache.put(key, downloading.clone(), t0);
        assert_eq!(
            cache.get(&key, t0 + Duration::from_secs(4)),
            Some(downloading)
        );
        assert_eq!(cache.get(&key, t0 + DOWNLOADING_CACHE_TTL), None);
    }

    #[test]
    fn eta_is_whole_seconds_utc() {
        let item: QueueItem = serde_json::from_value(serde_json::json!({
            "size": 1000.0, "sizeleft": 550.0,
            "estimatedCompletionTime": "2026-12-03T13:12:00.4567+01:00",
            "trackedDownloadState": "downloading"
        }))
        .unwrap();
        match queued(&item) {
            RequestStatus::Downloading { progress, eta, .. } => {
                assert_eq!(progress, 45);
                assert_eq!(eta.as_deref(), Some("2026-12-03T12:12:00Z"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn cache_keeps_states_for_the_ttl_and_forgets_a_title() {
        let cache = StatusCache::default();
        let t0 = Instant::now();
        let key = (ServiceKind::Sonarr, 1399, Some(1), Some(2));
        cache.put(key, RequestStatus::Requested, t0);
        cache.put(
            (ServiceKind::Sonarr, 1399, Some(2), Some(1)),
            RequestStatus::Requested,
            t0,
        );
        cache.put(
            (ServiceKind::Radarr, 1399, None, None),
            RequestStatus::Requested,
            t0,
        );
        assert_eq!(
            cache.get(&key, t0 + Duration::from_secs(14)),
            Some(RequestStatus::Requested)
        );
        assert_eq!(cache.get(&key, t0 + STATUS_CACHE_TTL), None);
        cache.forget(ServiceKind::Sonarr, 1399);
        assert_eq!(cache.get(&key, t0), None);
        assert_eq!(
            cache.get(&(ServiceKind::Sonarr, 1399, Some(2), Some(1)), t0),
            None
        );
        assert_eq!(
            cache.get(&(ServiceKind::Radarr, 1399, None, None), t0),
            Some(RequestStatus::Requested)
        );
    }

    #[test]
    fn json_forms() {
        assert_eq!(
            status_json(
                &RequestStatus::Downloading {
                    progress: 45,
                    time_left: Some("00:12:00".into()),
                    eta: Some("2026-12-03T12:12:00Z".into())
                },
                "L"
            ),
            json!({"state": "downloading", "label": "L", "progress": 45, "eta": "2026-12-03T12:12:00Z"})
        );
        // Without a known end, no `eta`.
        assert_eq!(
            status_json(
                &RequestStatus::Downloading {
                    progress: 3,
                    time_left: None,
                    eta: None
                },
                "L"
            ),
            json!({"state": "downloading", "label": "L", "progress": 3})
        );
        assert_eq!(
            status_json(
                &RequestStatus::WaitingRelease {
                    available_from: Some("2027-01-15".into())
                },
                "L"
            ),
            json!({"state": "waiting_release", "label": "L", "availableFrom": "2027-01-15"})
        );
        assert_eq!(
            status_json(&requestable(), "L"),
            json!({"state": "requestable", "label": "L"})
        );
        for (s, name) in [
            (RequestStatus::Requested, "requested"),
            (RequestStatus::Importing, "importing"),
            (RequestStatus::AvailableSoon, "available_soon"),
            (RequestStatus::Available, "available"),
            (RequestStatus::Error, "error"),
            (RequestStatus::RateLimited, "rate_limited"),
        ] {
            assert_eq!(state_name(&s), name);
        }
    }
}
