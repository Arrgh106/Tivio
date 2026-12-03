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
    /// Not there (or the series or season is not monitored). `whole_series`: the
    /// "whole series" entry is offered too (only relevant for series).
    Requestable {
        whole_series: bool,
    },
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
            .filter(|(at, _)| now.saturating_duration_since(*at) < STATUS_CACHE_TTL)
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
        return RequestStatus::Requestable {
            whole_series: false,
        };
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
        RequestStatus::Requestable {
            whole_series: false,
        }
    }
}

/// The state of the opened episode (`episode`, of `season`) of a series
/// Sonarr has (or not), with the series' queue entries.
pub fn episode_status(
    series: Option<&Series>,
    season: u32,
    episode: Option<&Episode>,
    queue: &[QueueItem],
    now: jiff::Timestamp,
) -> RequestStatus {
    let Some(s) = series else {
        return RequestStatus::Requestable { whole_series: true };
    };
    // An unmonitored series is not searched, whatever its seasons say:
    // it can be requested like an unmonitored season.
    let season_monitored = s.seasons.iter().any(|(n, on)| *n == season && *on);
    if !s.monitored || !season_monitored {
        let all_regular_monitored = s.seasons.iter().filter(|(n, _)| *n != 0).all(|(_, on)| *on);
        return RequestStatus::Requestable {
            whole_series: !all_regular_monitored,
        };
    }
    let not_requested = RequestStatus::Requestable {
        whole_series: false,
    };
    let Some(ep) = episode else {
        return not_requested;
    };
    if let Some(item) = queue.iter().find(|q| q.episode_id == Some(ep.id)) {
        return queued(item);
    }
    if ep.has_file {
        return RequestStatus::AvailableSoon;
    }
    if !ep.aired(now) {
        return if ep.monitored {
            RequestStatus::WaitingRelease {
                available_from: ep
                    .air_date_utc
                    .as_deref()
                    .and_then(|d| d.get(..10))
                    .map(str::to_owned),
            }
        } else {
            not_requested
        };
    }
    if ep.monitored {
        RequestStatus::Requested
    } else {
        not_requested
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
                .map(|t| t.to_string()),
        }
    }
}

/// The state of `title` in `svc`: from the cache, else asked within
/// [`STATUS_TIMEOUT`]. Failures and timeouts give
/// `Requestable { whole_series: true }` (not cached); only the error class
/// is logged.
pub async fn current_status(
    state: &AppState,
    svc: &RequestService,
    title: &TitleRef,
) -> RequestStatus {
    let cache = &state.requests.status;
    let key = (svc.kind, title.tmdb, title.season, title.episode);
    if let Some(hit) = cache.get(&key, Instant::now()) {
        return hit;
    }
    let fallback = RequestStatus::Requestable { whole_series: true };
    match tokio::time::timeout(STATUS_TIMEOUT, fetch(svc, title)).await {
        Ok(Ok(status)) => {
            cache.put(key, status.clone(), Instant::now());
            status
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
                return Ok(episode_status(
                    None,
                    season,
                    None,
                    &[],
                    jiff::Timestamp::now(),
                ));
            };
            let (episodes, queue) = tokio::try_join!(
                sonarr::episodes(&arr, series.id, season, STATUS_TIMEOUT),
                sonarr::queue(&arr, series.id, STATUS_TIMEOUT),
            )?;
            let episode = episodes.iter().find(|e| Some(e.number) == title.episode);
            Ok(episode_status(
                Some(&series),
                season,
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
        RequestStatus::Requestable { .. } => "requestable",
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

    fn requestable(whole_series: bool) -> RequestStatus {
        RequestStatus::Requestable { whole_series }
    }

    #[test]
    fn movie_not_in_radarr_is_requestable() {
        assert_eq!(movie_status(None, &[]), requestable(false));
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
            requestable(false)
        );
    }

    #[test]
    fn series_not_in_sonarr_offers_whole_series() {
        assert_eq!(episode_status(None, 1, None, &[], now()), requestable(true));
    }

    #[test]
    fn unmonitored_season_is_requestable_with_whole_series() {
        let s = series(false, true);
        let ep = episode(false, false, PAST);
        assert_eq!(
            episode_status(Some(&s), 1, Some(&ep), &[], now()),
            requestable(true)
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
            episode_status(Some(&s), 1, Some(&ep), &[], now()),
            requestable(true)
        );
        // All regular seasons monitored: only the season entry.
        let mut s = series(true, true);
        s.monitored = false;
        assert_eq!(
            episode_status(Some(&s), 1, Some(&ep), &[], now()),
            requestable(false)
        );
    }

    #[test]
    fn all_seasons_monitored_drops_whole_series() {
        // Season 0 is off, but the specials do not count.
        let mut s = series(true, true);
        s.seasons.push((3, true));
        assert_eq!(
            episode_status(Some(&s), 0, None, &[], now()),
            requestable(false)
        );
    }

    #[test]
    fn unknown_episode_is_requestable_without_whole_series() {
        assert_eq!(
            episode_status(Some(&series(true, false)), 1, None, &[], now()),
            requestable(false)
        );
    }

    #[test]
    fn episode_in_queue_downloads_or_imports() {
        let s = series(true, false);
        let ep = episode(false, true, PAST);
        assert_eq!(
            episode_status(
                Some(&s),
                1,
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
                1,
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
                1,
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
            episode_status(Some(&s), 1, Some(&episode(true, true, PAST)), &[], now()),
            RequestStatus::AvailableSoon
        );
    }

    #[test]
    fn episode_unaired_and_monitored_waits() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), 1, Some(&episode(false, true, FUTURE)), &[], now()),
            RequestStatus::WaitingRelease {
                available_from: Some("2027-01-15".into())
            }
        );
        assert_eq!(
            episode_status(Some(&s), 1, Some(&episode(false, true, None)), &[], now()),
            RequestStatus::WaitingRelease {
                available_from: None
            }
        );
        // Unaired and not monitored: request entries.
        assert_eq!(
            episode_status(
                Some(&s),
                1,
                Some(&episode(false, false, FUTURE)),
                &[],
                now()
            ),
            requestable(false)
        );
    }

    #[test]
    fn aired_monitored_episode_is_requested() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), 1, Some(&episode(false, true, PAST)), &[], now()),
            RequestStatus::Requested
        );
    }

    #[test]
    fn season_monitored_episode_not_is_requestable_without_whole_series() {
        let s = series(true, false);
        assert_eq!(
            episode_status(Some(&s), 1, Some(&episode(false, false, PAST)), &[], now()),
            requestable(false)
        );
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
            status_json(&requestable(true), "L"),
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
