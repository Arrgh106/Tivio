//! The add-on's `meta` for a series without TVDB (spec "Teil C", "Nach der
//! Prüfung entschieden" 2): when Tivio has no TVDB access or TVDB does not
//! know the series, [`crate::series_meta::build`] answers with TMDB's episode
//! list instead. Every episode gets the fixed id
//! `<series id>:tmdb:<TMDB episode id>` ([`video_id`]); `season`/`episode`
//! are TMDB's numbers and `behaviorHints.tivio.order` is `"tmdb"`. The forms
//! `tt…:S:E` (TVDB's aired order) and `<series>:tvdb:<id>` keep their
//! meaning.
//!
//! The list is the same for every add-on key; it is cached per (series id,
//! language) for [`META_TTL`], and every successful answer is kept for
//! [`LAST_GOOD_TTL`] as the last good state, served (and kept for
//! [`FAILURE_TTL`]) when TMDB fails. Without one there is no meta: the
//! add-on answers 503 when TMDB failed or was too slow, else (no key, a
//! rejected key, a series TMDB does not know) 404. One lookup per series
//! and language runs at a time, in a task of its own; one past
//! [`META_BUDGET`] is no failure: the request gets the last good list or
//! 503 (nothing cached), the lookup goes on in the background (in TMDB's
//! bulk lane, at most four of TMDB's lists at once, besides the four of
//! [`crate::series_meta`], each a minute at most) and caches its outcome as
//! any other. A single TMDB request slower than TMDB's own limit (5 s)
//! still fails, and is cached as a failure. The same machinery as [`crate::series_meta`]'s,
//! copied (its cache entries and outcomes differ). TMDB is asked with Root's central key
//! ([`crate::tmdb_discover::api_key`]) in Root's language standard, else
//! `de-DE`; no key reaches logs, errors or answers.
//!
//! A stream request by such an id ([`episode_request`]) finds the episode
//! in each source as follows, never by a guess:
//!
//! - TVDB known (access, and a TVDB id from TMDB's `external_ids`): the
//!   episode maps by its air date to TVDB's aired list
//!   ([`crate::tmdb_episode_map::tvdb_partners`]). One partner: a request by
//!   that TVDB episode (as `<series>:tvdb:<id>`, Xtream with TMDB's own
//!   numbers). None or several: Xtream only, by TMDB's numbers.
//! - No TVDB to compare (no access, no TVDB id, TVDB answers 404 for the
//!   series): every source by TMDB's numbers; Jellyfin and Plex take the
//!   episode at those numbers only when both its and TMDB's air date are
//!   known and lie within a day ([`crate::providers::date_fits`]), else
//!   they give none.
//! - TVDB failed (any other error): Xtream only.
//!
//! `available` follows the same ways, per profile, cached for
//! [`AVAILABLE_TTL`] (incomplete: [`FAILURE_TTL`]).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::AppState;
use crate::db::{Assignment, ProfileRef, SourceType};
use crate::providers::{ById, MediaRef};
use crate::series_meta::{MetaError, SeriesKey};
use crate::series_order::Order;
use crate::tmdb::{Lane, MediaKind, SeasonEpisode, TtlCache};
use crate::tmdb_discover::{self, TmdbError};
use crate::tvdb::{Episode, TvdbError};

/// A `meta` request waits this long at most for TMDB.
pub const META_BUDGET: Duration = Duration::from_secs(4);
/// The sources are asked this long at most for `available`.
const AVAILABLE_BUDGET: Duration = Duration::from_secs(3);
/// The list of a series is kept this long.
pub const META_TTL: Duration = Duration::from_secs(24 * 3600);
/// The last good list is kept this long, for a TMDB failure.
pub const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// The availability of a series for a profile is kept this long.
pub const AVAILABLE_TTL: Duration = Duration::from_secs(6 * 3600);
/// A failure, a stale answer served for one or an incomplete availability
/// is kept this long.
pub const FAILURE_TTL: Duration = Duration::from_secs(120);
const MAX_CACHED: usize = 2_000;
/// Seasons read at most (TMDB's season lists, one request each).
const MAX_SEASONS: usize = 100;
/// Season lists asked at once.
const MAX_CONCURRENT: usize = 4;
/// TMDB's attribution, shown by the app on the series page (licence).
pub const ATTRIBUTION: &str = "Daten von TMDB";
pub const ATTRIBUTION_URL: &str = "https://www.themoviedb.org";
const LOGO_BASE: &str = "https://image.tmdb.org/t/p/w500";
const STILL_BASE: &str = "https://image.tmdb.org/t/p/w500";

/// The fixed id of a TMDB episode: `tt0118480:tmdb:334079`,
/// `tmdb:4629:tmdb:334079`.
pub fn video_id(series_key: &SeriesKey, tmdb_episode: u64) -> String {
    format!("{}:tmdb:{tmdb_episode}", series_key.as_id())
}

/// The series and TMDB episode of an id of [`video_id`]'s form; anything
/// else (`tmdb:1399:1:2` too) is `None`.
pub fn parse_video_id(id: &str) -> Option<(SeriesKey, u64)> {
    let (series, episode) = id.rsplit_once(":tmdb:")?;
    if episode.is_empty() || episode.len() > 12 || !episode.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let episode = episode.parse::<u64>().ok().filter(|n| *n > 0)?;
    Some((SeriesKey::parse(series)?, episode))
}

// --- Caches -----------------------------------------------------------------

/// One episode of TMDB's list (what the stream search needs).
#[derive(Debug, Clone)]
struct TmdbEpisode {
    id: u64,
    season: u32,
    number: u32,
    air_date: Option<String>,
}

/// A built list, shared by every key.
struct Built {
    /// `{"meta": …}` without `available`.
    meta: Value,
    tmdb: u64,
    imdb: Option<String>,
    /// TVDB's id of the series (the request's, else TMDB's `external_ids`).
    tvdb: Option<u64>,
    episodes: Vec<TmdbEpisode>,
}

impl Built {
    /// TMDB's season `season` as [`crate::tmdb_episode_map`] compares it.
    fn season(&self, season: u32) -> Vec<SeasonEpisode> {
        self.episodes
            .iter()
            .filter(|e| e.season == season)
            .map(|e| SeasonEpisode {
                number: e.number,
                air_date: e.air_date.clone(),
                name: None,
                runtime: None,
            })
            .collect()
    }
}

type MetaKey = (String, String);
type AvailableKey = (String, ProfileRef);
/// A list, or why there is none (also other values of the same lookups).
type Shared<T = Arc<Built>> = Result<T, MetaError>;

static FRESH: Mutex<Option<TtlCache<MetaKey, Shared>>> = Mutex::new(None);
static LAST_GOOD: Mutex<Option<TtlCache<MetaKey, Arc<Built>>>> = Mutex::new(None);
static AVAILABLE: Mutex<Option<TtlCache<AvailableKey, Arc<HashSet<u64>>>>> = Mutex::new(None);

fn with_cache<K: Eq + std::hash::Hash + Clone, V: Clone, R>(
    cache: &Mutex<Option<TtlCache<K, V>>>,
    f: impl FnOnce(&mut TtlCache<K, V>) -> R,
) -> R {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(|| TtlCache::new(MAX_CACHED)))
}

/// Drops every cached list and availability; the last good lists stay.
pub fn forget_all() {
    // Under the lock of the running lookups, as they cache under it.
    with_running(|running| {
        running.clear();
        with_cache(&FRESH, |c| c.retain(|_, _| false));
    });
    with_cache(&AVAILABLE, |c| c.retain(|_, _| false));
}

/// Ends the 24 h cache of `id` (every language) as if its time were over;
/// the last good state stays (for tests).
#[doc(hidden)]
pub fn expire_fresh(id: &str) {
    with_cache(&FRESH, |c| c.retain(|(cached, _), _| cached != id));
}

// --- meta -------------------------------------------------------------------

/// TMDB's list of a series as `profile` gets it, with `available` from the
/// profile's own sources.
pub async fn build(
    state: &AppState,
    series_key: &SeriesKey,
    profile: ProfileRef,
) -> Result<Value, MetaError> {
    let lang = tmdb_discover::central_language(state).await;
    let built = shared(state, series_key, &lang).await?;
    let available = available(state, series_key, &built, profile).await;
    let mut meta = built.meta.clone();
    if let Some(videos) = meta["meta"]["videos"].as_array_mut() {
        for v in videos {
            let id = v["tmdb_id"].as_u64();
            v["available"] = json!(id.is_some_and(|id| available.contains(&id)));
        }
    }
    Ok(meta)
}

impl From<TmdbError> for MetaError {
    fn from(e: TmdbError) -> Self {
        match e {
            TmdbError::NoKey | TmdbError::Unauthorized => MetaError::NoAccess,
            TmdbError::Unreachable => MetaError::Unavailable,
            TmdbError::NotFound => MetaError::NotFound,
        }
    }
}

/// The list of a series: cached, else fresh from TMDB, else the last good.
/// One lookup per cache key runs at a time ([`RUNNING`]), in a task of its
/// own; a request waits for it [`META_BUDGET`] at most. Past that the
/// request gets the last good list or [`MetaError::Unavailable`] (nothing
/// cached), while the lookup goes on in the background ([`lookup`]) and
/// caches its outcome as any other, so a later request gets the list.
async fn shared(state: &AppState, series_key: &SeriesKey, lang: &str) -> Shared {
    let cache_key: MetaKey = (series_key.as_id(), lang.to_owned());
    let deadline = Instant::now() + META_BUDGET;
    // Under the lock of the running lookups: a lookup ends by caching its
    // outcome and leaving them under the same lock, so it is found either
    // running or cached.
    let mut outcome = {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        let running = running.get_or_insert_with(HashMap::new);
        if let Some(hit) = with_cache(&FRESH, |c| c.get(&cache_key, Instant::now())) {
            return hit;
        }
        match running.get(&cache_key) {
            Some(lookup) => lookup.outcome.clone(),
            None => {
                let id = NEXT_LOOKUP.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = tokio::sync::watch::channel(None);
                running.insert(
                    cache_key.clone(),
                    Running {
                        id,
                        outcome: rx.clone(),
                    },
                );
                let marker = RunningMarker {
                    key: Some(cache_key.clone()),
                    id,
                };
                let (state, series_key) = (state.clone(), series_key.clone());
                tokio::spawn(async move {
                    // Out of time without a place in the background: no
                    // outcome; the waiters see the channel closed (cut off).
                    if let Some(outcome) = lookup(state, series_key, marker, deadline).await {
                        // Nobody waiting any more is fine.
                        let _ = tx.send(Some(outcome));
                    }
                });
                rx
            }
        }
    };
    let waited = tokio::time::timeout_at(deadline.into(), outcome.wait_for(Option::is_some)).await;
    match waited {
        // An outcome, a failure too (cached as such).
        Ok(Ok(done)) => match done.clone() {
            Some(result) => result,
            None => late(&cache_key),
        },
        // Past the budget (the lookup goes on), or the lookup ended without
        // an outcome (past the budget without a place in the background, a
        // panic, the runtime shutting down).
        Ok(Err(_)) | Err(_) => {
            // A stream request for a `tmdb:` video id: "try again".
            crate::addon::note_cut_off();
            late(&cache_key)
        }
    }
}

/// No list within the budget: the last good list of `cache_key`, else
/// [`MetaError::Unavailable`]. Not cached (the lookup caches its outcome).
fn late(cache_key: &MetaKey) -> Shared {
    match with_cache(&LAST_GOOD, |c| c.get(cache_key, Instant::now())) {
        Some(old) => {
            tracing::info!("Serien-Meta (TMDB): über dem Zeitlimit, letzter guter Stand");
            Ok(old)
        }
        None => Err(MetaError::Unavailable),
    }
}

/// The lookup of [`shared`]: [`fresh`] until `deadline`; past it the same
/// lookup goes on in the background for at most [`CONTINUATION_LIMIT`]
/// (its further TMDB requests in the bulk lane), unless
/// [`MAX_CONTINUATIONS`] are running. The outcome is cached ([`settle`]);
/// running out of time without a continuation gives none (`None`, nothing
/// cached).
async fn lookup(
    state: AppState,
    series_key: SeriesKey,
    marker: RunningMarker,
    deadline: Instant,
) -> Option<Shared> {
    let lang = marker
        .key
        .as_ref()
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    let background = AtomicBool::new(false);
    let fetch = fresh(&state, &series_key, &lang, &background);
    tokio::pin!(fetch);
    let outcome = match tokio::time::timeout_at(deadline.into(), &mut fetch).await {
        Ok(result) => Some(result),
        Err(_) => match Continuation::take() {
            Some(slot) => {
                tracing::info!(
                    series = %series_key.as_id(),
                    "Serien-Meta (TMDB): über dem Zeitlimit, Abruf läuft im Hintergrund weiter"
                );
                background.store(true, Ordering::Release);
                let until = Instant::now() + CONTINUATION_LIMIT;
                let result = tokio::time::timeout_at(until.into(), &mut fetch)
                    .await
                    .unwrap_or(Err(MetaError::Unavailable));
                drop(slot);
                Some(result)
            }
            None => {
                tracing::info!(
                    series = %series_key.as_id(),
                    "Serien-Meta (TMDB): über dem Zeitlimit, kein Platz für einen Abruf im Hintergrund"
                );
                None
            }
        },
    };
    match outcome {
        Some(result) => {
            let (result, ttl) = settle(marker.key.as_ref().expect("running"), result);
            if let Some(ttl) = ttl {
                marker.finish(Some((result.clone(), ttl)));
            } else {
                marker.finish(None);
            }
            Some(result)
        }
        None => {
            marker.finish(None);
            None
        }
    }
}

/// A list as served and how long it is cached (`None`: not at all): a list
/// also as the last good one; a failure as the last good list, if any.
fn settle(cache_key: &MetaKey, fetched: Result<Built, MetaError>) -> (Shared, Option<Duration>) {
    let now = Instant::now();
    match fetched.map(Arc::new) {
        Ok(built) => {
            with_cache(&LAST_GOOD, |c| {
                c.insert(cache_key.clone(), Arc::clone(&built), LAST_GOOD_TTL, now)
            });
            (Ok(built), Some(META_TTL))
        }
        // TMDB does not know the series: that is an answer, not a failure.
        Err(MetaError::NotFound) => (Err(MetaError::NotFound), Some(META_TTL)),
        // A missing or rejected key may be fixed any moment: the last good
        // list is served (kept for FAILURE_TTL only), the error never kept.
        Err(MetaError::NoAccess) => match with_cache(&LAST_GOOD, |c| c.get(cache_key, now)) {
            Some(old) => {
                tracing::warn!("Serien-Meta: kein TMDB-Zugang, letzter guter Stand");
                (Ok(old), Some(FAILURE_TTL))
            }
            None => (Err(MetaError::NoAccess), None),
        },
        Err(e) => match with_cache(&LAST_GOOD, |c| c.get(cache_key, now)) {
            Some(old) => {
                tracing::warn!("Serien-Meta: TMDB nicht erreichbar, letzter guter Stand");
                (Ok(old), Some(FAILURE_TTL))
            }
            None => (Err(e), Some(FAILURE_TTL)),
        },
    }
}

/// A lookup running for a cache key ([`shared`]).
struct Running {
    /// Tells this lookup from a later one for the same key.
    id: u64,
    outcome: tokio::sync::watch::Receiver<Option<Shared>>,
}

/// The lookups running, at most one per cache key. Cleared by
/// [`forget_all`]: a lookup no longer listed caches nothing.
static RUNNING: Mutex<Option<HashMap<MetaKey, Running>>> = Mutex::new(None);
static NEXT_LOOKUP: AtomicU64 = AtomicU64::new(0);
/// Lookups going on past the budget in the background ([`Continuation`]).
static CONTINUING: AtomicUsize = AtomicUsize::new(0);
/// Lookups of TMDB's lists going on past [`META_BUDGET`] in the background,
/// at most (all series together; [`crate::series_meta`] has its own four);
/// beyond that one past the budget ends there.
const MAX_CONTINUATIONS: usize = 4;
/// A lookup going on in the background ends after this long at most.
const CONTINUATION_LIMIT: Duration = Duration::from_secs(60);

fn with_running<R>(f: impl FnOnce(&mut HashMap<MetaKey, Running>) -> R) -> R {
    let mut guard = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

/// The [`RUNNING`] entry of one lookup task. The task ends through
/// [`RunningMarker::finish`]; when it ends any other way (a panic, dropped
/// with the runtime) the entry goes on drop, so the key is never blocked.
struct RunningMarker {
    /// `None` once finished.
    key: Option<MetaKey>,
    id: u64,
}

impl RunningMarker {
    /// Caches `cached` for its TTL (if any) and removes the entry under the
    /// lock of [`RUNNING`]; nothing is cached when the entry was dropped
    /// ([`forget_all`]) or belongs to a later lookup.
    fn finish(mut self, cached: Option<(Shared, Duration)>) {
        let Some(key) = self.key.take() else {
            return;
        };
        with_running(|running| {
            if running.get(&key).is_none_or(|r| r.id != self.id) {
                return;
            }
            running.remove(&key);
            if let Some((cached, ttl)) = cached {
                with_cache(&FRESH, |c| c.insert(key, cached, ttl, Instant::now()));
            }
        });
    }
}

impl Drop for RunningMarker {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            with_running(|running| {
                if running.get(&key).is_some_and(|r| r.id == self.id) {
                    running.remove(&key);
                }
            });
        }
    }
}

/// A place for a lookup going on past the budget; freed on drop (also on
/// a panic or an abort).
struct Continuation;

impl Continuation {
    /// A place, unless [`MAX_CONTINUATIONS`] are taken.
    fn take() -> Option<Continuation> {
        // Taken first, so two at once never both get the last place.
        let slot = Continuation;
        (CONTINUING.fetch_add(1, Ordering::AcqRel) < MAX_CONTINUATIONS).then_some(slot)
    }
}

impl Drop for Continuation {
    fn drop(&mut self) {
        CONTINUING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Every place for a lookup in the background, held until dropped (for
/// tests: what happens with all of them taken).
#[doc(hidden)]
pub struct HeldContinuations(#[allow(dead_code)] Vec<Continuation>);

/// Takes every free place for a lookup in the background (for tests).
#[doc(hidden)]
pub fn hold_continuations() -> HeldContinuations {
    HeldContinuations(std::iter::from_fn(Continuation::take).collect())
}

/// The TMDB lane of a lookup: the bulk one once it goes on in the
/// background ([`lookup`]), so requests being answered keep theirs.
fn lane(background: &AtomicBool) -> Lane {
    if background.load(Ordering::Acquire) {
        Lane::Bulk
    } else {
        Lane::Interactive
    }
}

/// What TMDB answers for `/3/tv/{id}` with the appended parts.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Details {
    name: Option<String>,
    overview: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    first_air_date: Option<String>,
    episode_run_time: Option<Vec<u32>>,
    genres: Option<Vec<Genre>>,
    seasons: Option<Vec<SeasonRef>>,
    external_ids: External,
    images: Images,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Genre {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeasonRef {
    season_number: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct External {
    imdb_id: Option<String>,
    tvdb_id: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Images {
    logos: Option<Vec<Logo>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Logo {
    file_path: Option<String>,
    iso_639_1: Option<String>,
}

/// `/3/tv/{id}/season/{n}`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Season {
    episodes: Option<Vec<RawEpisode>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawEpisode {
    id: u64,
    name: Option<String>,
    overview: Option<String>,
    air_date: Option<String>,
    episode_number: Option<u32>,
    season_number: Option<u32>,
    still_path: Option<String>,
    runtime: Option<u32>,
}

/// `/3/find/{id}`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Found {
    tv_results: Vec<FoundSeries>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FoundSeries {
    id: u64,
}

fn is_imdb(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// The TMDB id of the series of `series_key`, and whether it comes from a
/// stored mapping (which may name a series TMDB no longer knows).
async fn tmdb_series(
    state: &AppState,
    series_key: &SeriesKey,
    key: &str,
    background: &AtomicBool,
) -> Shared<(u64, bool)> {
    match series_key {
        SeriesKey::Tmdb(id) => Ok((*id, false)),
        // The mapping a Tivio catalog stored when it gave out this id
        // (TMDB's own `external_ids`, database only) first: TMDB's IMDb
        // lookup does not find every IMDb id its titles name.
        SeriesKey::Imdb(imdb) => {
            match tmdb_discover::stored_for_imdb(state, tmdb_discover::Kind::Series, imdb).await {
                Ok(Some(stored)) => Ok((stored.tmdb, true)),
                _ => imdb_lookup(state, imdb, key, background)
                    .await
                    .map(|id| (id, false)),
            }
        }
        SeriesKey::Tvdb(tvdb) => {
            let id = tvdb.to_string();
            let found: Found = state
                .tmdb
                .get_json_in(
                    lane(background),
                    &["3", "find", &id],
                    &[("external_source", "tvdb_id")],
                    key,
                )
                .await
                .map_err(|f| MetaError::from(TmdbError::from(f)))?
                .unwrap_or_default();
            found
                .tv_results
                .into_iter()
                .map(|s| s.id)
                .find(|id| *id > 0)
                .map(|id| (id, false))
                .ok_or(MetaError::NotFound)
        }
    }
}

/// TMDB's IMDb lookup (`/3/find`) for a series.
async fn imdb_lookup(
    state: &AppState,
    imdb: &str,
    key: &str,
    background: &AtomicBool,
) -> Shared<u64> {
    state
        .tmdb
        .imdb_to_tmdb(lane(background), key, imdb, MediaKind::Series)
        .await
        .map_err(|_| MetaError::Unavailable)?
        .ok_or(MetaError::NotFound)
}

/// `/3/tv/{tmdb}` with the appended parts; `None`: TMDB does not know it.
async fn details(
    state: &AppState,
    tmdb: u64,
    lang: &str,
    key: &str,
    background: &AtomicBool,
) -> Shared<Option<Details>> {
    let iso = lang.split(['-', '_']).next().unwrap_or(lang);
    let images = format!("{iso},null");
    let id = tmdb.to_string();
    state
        .tmdb
        .get_json_in(
            lane(background),
            &["3", "tv", &id],
            &[
                ("language", lang),
                ("append_to_response", "external_ids,images"),
                ("include_image_language", &images),
            ],
            key,
        )
        .await
        .map_err(|f| MetaError::from(TmdbError::from(f)))
}

/// The list fresh from TMDB.
/// Its TMDB requests go in [`lane`]`(background)`, read per request.
async fn fresh(
    state: &AppState,
    series_key: &SeriesKey,
    lang: &str,
    background: &AtomicBool,
) -> Result<Built, MetaError> {
    let key = tmdb_discover::api_key(state).await?;
    let (mut tmdb, stored) = tmdb_series(state, series_key, &key, background).await?;
    let iso = lang.split(['-', '_']).next().unwrap_or(lang).to_owned();
    let mut found = details(state, tmdb, lang, &key, background).await?;
    // A stored mapping naming a series TMDB no longer knows is a dead end:
    // TMDB's IMDb lookup is the next way.
    if found.is_none()
        && stored
        && let SeriesKey::Imdb(imdb) = series_key
    {
        let other = imdb_lookup(state, imdb, &key, background).await?;
        if other != tmdb {
            tmdb = other;
            found = details(state, tmdb, lang, &key, background).await?;
        }
    }
    let details = found.ok_or(MetaError::NotFound)?;
    let id = tmdb.to_string();
    let mut seasons: Vec<u32> = details
        .seasons
        .iter()
        .flatten()
        .filter_map(|s| s.season_number)
        .collect();
    seasons.sort_unstable();
    seasons.dedup();
    seasons.truncate(MAX_SEASONS);
    let lists: Vec<Result<Option<Season>, MetaError>> = futures_util::stream::iter(seasons)
        .map(|n| {
            let (state, key, id) = (state, &key, &id);
            async move {
                let n = n.to_string();
                state
                    .tmdb
                    .get_json_in(
                        lane(background),
                        &["3", "tv", id, "season", &n],
                        &[("language", lang)],
                        key,
                    )
                    .await
                    .map_err(|f| MetaError::from(TmdbError::from(f)))
            }
        })
        .buffered(MAX_CONCURRENT)
        .collect()
        .await;
    let mut episodes = Vec::new();
    for list in lists {
        // A season TMDB lists but cannot show is left out; any failure
        // fails the whole list (a partial list would be kept for a day).
        if let Some(season) = list? {
            episodes.extend(season.episodes.into_iter().flatten());
        }
    }
    let imdb = match series_key {
        SeriesKey::Imdb(imdb) => Some(imdb.clone()),
        _ => details
            .external_ids
            .imdb_id
            .as_deref()
            .map(|i| i.trim().to_ascii_lowercase())
            .filter(|i| is_imdb(i)),
    };
    let tvdb = match series_key {
        SeriesKey::Tvdb(tvdb) => Some(*tvdb),
        _ => details.external_ids.tvdb_id.filter(|t| *t > 0),
    };
    let (mut meta, episodes) =
        meta_json(series_key, details, episodes, &iso).ok_or(MetaError::NotFound)?;
    if let Some(imdb) = &imdb {
        meta["meta"]["imdb_id"] = json!(imdb);
    }
    Ok(Built {
        meta,
        tmdb,
        imdb,
        tvdb,
        episodes,
    })
}

fn meta_json(
    series_key: &SeriesKey,
    d: Details,
    raw: Vec<RawEpisode>,
    iso: &str,
) -> Option<(Value, Vec<TmdbEpisode>)> {
    let name = tmdb_discover::clean(d.name)?;
    let mut raw: Vec<(u32, u32, RawEpisode)> = raw
        .into_iter()
        .filter(|e| e.id > 0)
        .filter_map(|e| Some((e.season_number?, e.episode_number?, e)))
        .collect();
    raw.sort_by_key(|(s, n, _)| (*s, *n));
    raw.dedup_by_key(|(_, _, e)| e.id);
    let mut minutes: Vec<u32> = raw
        .iter()
        .filter_map(|(_, _, e)| e.runtime)
        .filter(|m| *m > 0)
        .collect();
    minutes.sort_unstable();
    let runtime = minutes.get(minutes.len() / 2).copied().or_else(|| {
        d.episode_run_time
            .iter()
            .flatten()
            .copied()
            .find(|m| *m > 0)
    });
    let episodes: Vec<TmdbEpisode> = raw
        .iter()
        .map(|(season, number, e)| TmdbEpisode {
            id: e.id,
            season: *season,
            number: *number,
            air_date: e.air_date.clone(),
        })
        .collect();
    let videos: Vec<Value> = raw
        .into_iter()
        .map(|(season, number, e)| video_json(series_key, season, number, e, iso))
        .collect();
    let mut meta = Map::new();
    meta.insert("id".into(), json!(series_key.as_id()));
    meta.insert("type".into(), json!("series"));
    meta.insert("name".into(), json!(name));
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            meta.insert(key.into(), value);
        }
    };
    put(
        "description",
        tmdb_discover::clean(d.overview).map(|o| json!(o)),
    );
    put(
        "poster",
        tmdb_discover::image(tmdb_discover::POSTER_BASE, d.poster_path).map(|u| json!(u)),
    );
    put(
        "background",
        tmdb_discover::image(tmdb_discover::BACKGROUND_BASE, d.backdrop_path).map(|u| json!(u)),
    );
    put(
        "logo",
        logo(d.images.logos.unwrap_or_default(), iso).map(|u| json!(u)),
    );
    put(
        "releaseInfo",
        tmdb_discover::year_of(d.first_air_date.as_deref()).map(|y| json!(y)),
    );
    put(
        "genres",
        Some(json!(
            d.genres
                .into_iter()
                .flatten()
                .map(|g| g.name)
                .filter(|n| !n.trim().is_empty())
                .collect::<Vec<_>>()
        )),
    );
    put("runtime", runtime.map(|m| json!(format!("{m} min"))));
    put("videos", Some(Value::Array(videos)));
    put(
        "behaviorHints",
        Some(json!({"tivio": {
            "order": "tmdb",
            "order_source": "tmdb",
            "attribution": ATTRIBUTION,
            "attribution_url": ATTRIBUTION_URL,
        }})),
    );
    Some((json!({ "meta": meta }), episodes))
}

/// One episode; `available` is set per request ([`build`]).
fn video_json(series_key: &SeriesKey, season: u32, number: u32, e: RawEpisode, iso: &str) -> Value {
    let title = tmdb_discover::clean(e.name).unwrap_or_else(|| match iso {
        "de" => format!("Folge {number}"),
        _ => format!("Episode {number}"),
    });
    let mut v = Map::new();
    v.insert("id".into(), json!(video_id(series_key, e.id)));
    v.insert("title".into(), json!(title));
    v.insert("season".into(), json!(season));
    v.insert("episode".into(), json!(number));
    if let Some(released) = e.air_date.as_deref().and_then(released) {
        v.insert("released".into(), json!(released));
    }
    if let Some(overview) = tmdb_discover::clean(e.overview) {
        v.insert("overview".into(), json!(overview));
    }
    if let Some(still) = tmdb_discover::image(STILL_BASE, e.still_path) {
        v.insert("thumbnail".into(), json!(still));
    }
    if let Some(runtime) = e.runtime.filter(|m| *m > 0) {
        v.insert("runtime".into(), json!(runtime));
    }
    v.insert("available".into(), json!(false));
    v.insert("tmdb_id".into(), json!(e.id));
    Value::Object(v)
}

/// TMDB's date (`1997-07-27`) as ISO time (`1997-07-27T00:00:00.000Z`).
fn released(date: &str) -> Option<String> {
    let day: jiff::civil::Date = date.trim().get(..10)?.parse().ok()?;
    Some(format!("{day}T00:00:00.000Z"))
}

/// The logo in the language, else one without a language.
fn logo(logos: Vec<Logo>, iso: &str) -> Option<String> {
    let pick = |lang: Option<&str>| {
        logos
            .iter()
            .find(|l| l.iso_639_1.as_deref() == lang)
            .and_then(|l| tmdb_discover::image(LOGO_BASE, l.file_path.clone()))
    };
    pick(Some(iso)).or_else(|| pick(None))
}

// --- How the libraries are matched ------------------------------------------

/// How Jellyfin and Plex find a TMDB episode (see the module documentation).
enum Libraries {
    /// Through TVDB's aired list of the series.
    ByTvdb { tvdb: u64, aired: Vec<Episode> },
    /// By TMDB's numbers (no TVDB to compare).
    Numbers,
    /// Not at all (TVDB failed: its answer cannot be told).
    Unknown,
}

async fn libraries(state: &AppState, built: &Built, deadline: Instant) -> Libraries {
    // A database failure reading the access is no "no TVDB": unknown.
    let Ok(creds) = crate::addon::tvdb_access(state).await else {
        return Libraries::Unknown;
    };
    let Some(creds) = creds else {
        return Libraries::Numbers;
    };
    let Some(tvdb) = built.tvdb else {
        return Libraries::Numbers;
    };
    // Only ids, numbers and dates are used: the language does not matter.
    let aired = state
        .tvdb
        .series_episodes(&creds, tvdb, Order::Aired.as_tvdb(), "eng", deadline)
        .await;
    match aired {
        Ok(aired) if !aired.is_empty() => Libraries::ByTvdb { tvdb, aired },
        // TVDB answered: it has no episode of the series (a 404 is an empty
        // list, see `Tvdb::series_episodes`).
        Ok(_) | Err(TvdbError::NotFound) => Libraries::Numbers,
        // Another status, an unreadable answer, no connection: unknown.
        Err(TvdbError::Unexpected | TvdbError::Unreachable | TvdbError::Unauthorized) => {
            Libraries::Unknown
        }
    }
}

/// The one TVDB episode (aired order) TMDB's `e` maps to by its air date.
fn tvdb_partner(built: &Built, aired: &[Episode], e: &TmdbEpisode) -> Option<u64> {
    let season = built.season(e.season);
    match crate::tmdb_episode_map::tvdb_partners(e.season, e.number, aired, &season)[..] {
        [one] => Some(one),
        _ => None,
    }
}

/// The IMDb series id and TMDB's own season and episode number of the TMDB
/// episode `tmdb_episode` of `series_key`; `None` when TMDB's list cannot be
/// had, does not hold the episode or the series has no IMDb id (for the
/// subtitles, which the upstream indexes by IMDb series id and
/// season/episode).
pub async fn imdb_numbers(
    state: &AppState,
    series_key: &SeriesKey,
    tmdb_episode: u64,
) -> Option<(String, u32, u32)> {
    let lang = tmdb_discover::central_language(state).await;
    let built = shared(state, series_key, &lang).await.ok()?;
    let e = built.episodes.iter().find(|e| e.id == tmdb_episode)?;
    Some((built.imdb.clone()?, e.season, e.number))
}

// --- Streams ----------------------------------------------------------------

/// What the stream search asks the sources for a `<series>:tmdb:<episode>`
/// id ([`episode_request`]).
#[derive(Debug, Clone)]
pub struct EpisodeRequest {
    pub media: MediaRef,
    /// Jellyfin and Plex are asked too (else Xtream only).
    pub libraries: bool,
}

/// The request for TMDB's episode `tmdb_episode` of `series_key` (see the
/// module documentation); `None` when TMDB's list cannot be had or does not
/// hold the episode.
pub async fn episode_request(
    state: &AppState,
    series_key: &SeriesKey,
    tmdb_episode: u64,
) -> Option<EpisodeRequest> {
    let lang = tmdb_discover::central_language(state).await;
    let built = shared(state, series_key, &lang).await.ok()?;
    let e = built.episodes.iter().find(|e| e.id == tmdb_episode)?;
    let deadline = Instant::now() + crate::addon::TVDB_LOOKUP_BUDGET;
    let dated = e
        .air_date
        .as_deref()
        .is_some_and(|d| crate::providers::day(d).is_some());
    let numbers = |date: bool| MediaRef::Episode {
        imdb: built.imdb.clone(),
        tmdb: Some(built.tmdb),
        season: e.season,
        episode: e.number,
        tvdb_series: None,
        tvdb_episode: None,
        // TMDB's date: a library episode at the numbers is taken only when
        // it aired within a day of it (`providers::date_fits`).
        tvdb_aired: e.air_date.clone().filter(|_| date),
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
    };
    Some(match libraries(state, &built, deadline).await {
        Libraries::ByTvdb { tvdb, aired } => match tvdb_partner(&built, &aired, e) {
            Some(partner) => EpisodeRequest {
                // A request by the TVDB episode; its numbers are TMDB's, so
                // Xtream takes them as they are.
                media: MediaRef::Episode {
                    imdb: built.imdb.clone(),
                    tmdb: Some(built.tmdb),
                    season: e.season,
                    episode: e.number,
                    tvdb_series: Some(tvdb),
                    tvdb_episode: Some(partner),
                    tvdb_aired: None,
                    tvdb_previous: None,
                    tvdb_aired_ids: None,
                    by_id: Some(ById::default()),
                },
                libraries: true,
            },
            None => EpisodeRequest {
                media: numbers(false),
                libraries: false,
            },
        },
        // Without TMDB's air date the libraries' numbers cannot be checked.
        Libraries::Numbers => EpisodeRequest {
            media: numbers(dated),
            libraries: dated,
        },
        Libraries::Unknown => EpisodeRequest {
            media: numbers(false),
            libraries: false,
        },
    })
}

// --- Availability -----------------------------------------------------------

/// The TMDB episode ids of the series the sources assigned to `profile`
/// hold, the ways the stream search goes. Cached per (series, profile).
async fn available(
    state: &AppState,
    series_key: &SeriesKey,
    built: &Built,
    profile: ProfileRef,
) -> Arc<HashSet<u64>> {
    let cache_key: AvailableKey = (series_key.as_id(), profile);
    if let Some(hit) = with_cache(&AVAILABLE, |c| c.get(&cache_key, Instant::now())) {
        return hit;
    }
    // Past the time limit: nothing found, incomplete.
    let (ids, complete) =
        tokio::time::timeout(AVAILABLE_BUDGET, available_now(state, built, profile))
            .await
            .unwrap_or_default();
    let ids = Arc::new(ids);
    let ttl = if complete { AVAILABLE_TTL } else { FAILURE_TTL };
    with_cache(&AVAILABLE, |c| {
        c.insert(cache_key, Arc::clone(&ids), ttl, Instant::now())
    });
    ids
}

/// [`available`] uncached, with whether everything could be read.
async fn available_now(
    state: &AppState,
    built: &Built,
    profile: ProfileRef,
) -> (HashSet<u64>, bool) {
    let assignments = match crate::db::assignments_for_profile(
        &state.db,
        &state.config.secret_key,
        profile,
    )
    .await
    {
        Ok(a) => a,
        Err(_) => {
            tracing::warn!(error = "database", "Serien-Meta: Quellen nicht ladbar");
            return (HashSet::new(), false);
        }
    };
    let mut complete = true;
    let mut found = HashSet::new();
    // Xtream counts like TMDB.
    let (held, answered) = xtream_numbers(state, profile, built, &assignments).await;
    complete &= answered;
    let has_library = assignments
        .iter()
        .any(|a| matches!(a.source.kind, SourceType::Jellyfin | SourceType::Plex));
    let deadline = Instant::now() + AVAILABLE_BUDGET;
    let mut library_dated: Vec<crate::providers::DatedEpisode> = Vec::new();
    let mut by_tvdb: Option<(Vec<Episode>, HashSet<u64>)> = None;
    if has_library {
        match libraries(state, built, deadline).await {
            Libraries::ByTvdb { tvdb, aired } => {
                let ids = crate::series_meta::available_ids(
                    state,
                    profile,
                    tvdb,
                    built.imdb.as_deref(),
                    Some(built.tmdb),
                )
                .await;
                by_tvdb = Some((aired, ids));
            }
            Libraries::Numbers => {
                let (dated, answered) = library_episodes(state, built, &assignments).await;
                complete &= answered;
                library_dated = dated;
            }
            Libraries::Unknown => complete = false,
        }
    }
    for e in &built.episodes {
        let at = (e.season, e.number);
        let in_library = match &by_tvdb {
            Some((aired, ids)) => tvdb_partner(built, aired, e).is_some_and(|id| ids.contains(&id)),
            // As the stream search: the numbers, confirmed by both dates.
            None => library_dated.iter().any(|(season, number, aired)| {
                (*season, *number) == at
                    && e.air_date.is_some()
                    && crate::providers::date_fits(None, e.air_date.as_deref(), aired.as_deref())
            }),
        };
        if held.contains(&at) || in_library {
            found.insert(e.id);
        }
    }
    (found, complete)
}

/// The `(season, episode)` numbers the Xtream sources of `assignments`
/// hold of the series, with whether every one answered.
async fn xtream_numbers(
    state: &AppState,
    profile: ProfileRef,
    built: &Built,
    assignments: &[Assignment],
) -> (HashSet<(u32, u32)>, bool) {
    let scoped = state
        .tmdb
        .for_profile(
            &state.db,
            &state.config.secret_key,
            profile.user_id,
            profile.profile_index,
        )
        .await;
    let mut seen = HashSet::new();
    let mut held = HashSet::new();
    let mut complete = true;
    for a in assignments
        .iter()
        .filter(|a| a.source.kind == SourceType::Xtream && seen.insert(a.source.id))
    {
        let Ok(Some(provider)) = crate::addon::provider_for(state, a, scoped.clone()) else {
            continue;
        };
        match provider
            .episode_numbers(built.imdb.as_deref(), Some(built.tmdb))
            .await
        {
            Ok(numbers) => held.extend(numbers),
            Err(_) => {
                tracing::warn!(source_id = %a.source.id, "Serien-Meta: Quelle nicht lesbar");
                complete = false;
            }
        }
    }
    (held, complete)
}

/// The episodes (with air date) the Jellyfin and Plex sources of
/// `assignments` hold of the series, with whether every one answered.
async fn library_episodes(
    state: &AppState,
    built: &Built,
    assignments: &[Assignment],
) -> (Vec<crate::providers::DatedEpisode>, bool) {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut complete = true;
    for a in assignments.iter().filter(|a| {
        matches!(a.source.kind, SourceType::Jellyfin | SourceType::Plex) && seen.insert(a.source.id)
    }) {
        // Finding a series in the library index needs no TMDB key.
        let Ok(Some(provider)) = crate::addon::provider_for(state, a, state.tmdb.scoped(None))
        else {
            continue;
        };
        let read = provider
            .series_episodes_dated(built.imdb.as_deref(), Some(built.tmdb), built.tvdb)
            .await;
        match read {
            Ok(list) => out.extend(list),
            Err(_) => {
                tracing::warn!(source_id = %a.source.id, "Serien-Meta: Quelle nicht lesbar");
                complete = false;
            }
        }
    }
    (out, complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_ids_round_trip() {
        let key = SeriesKey::Tmdb(4629);
        assert_eq!(video_id(&key, 334079), "tmdb:4629:tmdb:334079");
        assert_eq!(
            parse_video_id("tmdb:4629:tmdb:334079"),
            Some((SeriesKey::Tmdb(4629), 334079))
        );
        assert_eq!(
            parse_video_id("tt0118480:tmdb:7"),
            Some((SeriesKey::Imdb("tt0118480".into()), 7))
        );
        for bad in [
            "tmdb:4629:1:2",
            "tmdb:4629:tmdb:",
            "tmdb:4629:tmdb:0",
            "tmdb:4629:tmdb:1a",
            "tt0118480:tvdb:7",
            "tmdb:4629",
            "x:tmdb:1",
        ] {
            assert_eq!(parse_video_id(bad), None, "{bad}");
        }
    }
}
