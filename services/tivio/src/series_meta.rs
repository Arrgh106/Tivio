//! The add-on's `meta` for series (`GET /addon/{key}/meta/series/{id}.json`,
//! spec "TVDB Schritt B"): TVDB's episode list in the order of the
//! household's library ([`series_order`]), every episode with a fixed id
//! `<series id>:tvdb:<TVDB episode id>` ([`video_id`]).
//!
//! The list itself is the same for every add-on key (the episode order is
//! instance-wide) and depends only on the series and Root's TMDB language
//! standard (else German; texts TVDB lacks in it come in English). It is
//! cached without availability for [`META_TTL`] (like its TVDB inputs), a
//! failure or "not found" for [`FAILURE_TTL`].
//!
//! `available` is per request: only the sources assigned to the profile
//! of the add-on key count (as for its streams), so no key learns what
//! another account's sources hold. That set is cached per (series,
//! profile) for [`AVAILABLE_TTL`] (incomplete: [`FAILURE_TTL`]) and laid
//! over the cached list. [`forget`] (called by [`series_order::forget`],
//! e.g. when Root changes the order) drops both.
//!
//! Without a readable TVDB access and for a series TVDB does not know, the
//! list comes from TMDB instead ([`crate::series_meta_tmdb`], episode ids
//! `<series id>:tmdb:<TMDB episode id>`). On a TVDB failure (also a
//! rejected or unreadable access) and past [`META_BUDGET`] the last list
//! TVDB gave for the series is served, for up to [`LAST_GOOD_TTL`]; also
//! when the access was removed, so the episode ids do not flip to TMDB's.
//! Without one there is no meta ([`MetaError`]): the add-on answers 503
//! (404 for a series neither TVDB nor TMDB knows).
//!
//! One lookup per series and language runs at a time; requests for it
//! wait for that one. One past [`META_BUDGET`] (TVDB still answering, e.g.
//! a series with hundreds of episodes) is no failure: the request gets the
//! last good list or 503, the lookup goes on in the background (at most
//! [`MAX_CONTINUATIONS`] at once, each [`CONTINUATION_LIMIT`] at most) and
//! caches its outcome as any other, so a later request gets the list.
//!
//! A `tmdb:<id>` series is looked up at TVDB through TMDB's `external_ids`
//! ([`crate::tmdb_discover::tvdb_for_tmdb_series`]); with a TVDB id it gets
//! TVDB's list like any other series (ids `tmdb:<id>:tvdb:<episode>`). A
//! `tt…` series is looked up first by TVDB's remote-id search, then by the
//! mapping a Tivio catalog stored when it gave out the id (TMDB's
//! `external_ids`; tried first when the search is slower than
//! [`SEARCH_HEAD_START`], a list built so is kept only for [`FAILURE_TTL`]
//! and is no last good list unless the search has named the same TVDB id
//! by then), then by TMDB's IMDb lookup
//! ([`crate::tmdb_discover::tvdb_for_imdb_series_checked`]); see
//! `fresh_imdb`. A series TVDB's search finds keeps its episode ids; one it
//! does not find (or a failing search) still resolves when a catalog or the
//! search gave out its `tt…` id. The answer carries `imdb_id` when known.
//!
//! `logo` comes from TMDB with Root's central key only; without it, it is
//! left out. No key, token or address reaches logs or answers.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use futures_util::future::join_all;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::db::{Assignment, ProfileRef, SourceType};
use crate::providers::LibraryEpisode;
use crate::series_order::{self, Effective, Order, OrderSource};
use crate::tmdb::{MediaKind, TtlCache};
use crate::tmdb_episode_map::Mapping;
use crate::tvdb::{Credentials, Episode, SeriesInfo, TvdbError};

/// A `meta` request waits this long at most (TVDB, detection, library).
pub const META_BUDGET: Duration = Duration::from_secs(4);
/// The safety margin past [`META_BUDGET`] for the steps that end at it.
const GRACE: Duration = Duration::from_millis(300);
/// The availability always gets this long (within [`META_BUDGET`] plus
/// [`GRACE`]): the order detection is waited for only until this long
/// before the end, so a slow detection does not leave it no time.
const AVAILABLE_RESERVE: Duration = Duration::from_secs(1);
/// The list (without availability) is kept this long, like its inputs.
pub const META_TTL: Duration = Duration::from_secs(24 * 3600);
/// The availability of a series for a profile is kept this long.
pub const AVAILABLE_TTL: Duration = Duration::from_secs(6 * 3600);
/// A failure, "not found" or an incomplete availability is kept this long.
pub const FAILURE_TTL: Duration = Duration::from_secs(120);
/// The last good list is served on a TVDB failure for this long.
pub const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// Entries kept in memory at most (per cache).
const MAX_CACHED: usize = 2_000;
/// Lookups of TVDB's lists going on past [`META_BUDGET`] in the background,
/// at most (all series together; TMDB's lists,
/// [`crate::series_meta_tmdb`], have their own four); beyond that one past
/// the budget ends there.
const MAX_CONTINUATIONS: usize = 4;
/// A lookup going on in the background ends after this long at most.
const CONTINUATION_LIMIT: Duration = Duration::from_secs(60);
/// TVDB's remote-id search gets this long before a TVDB id the stored
/// mapping names is tried instead (`fresh_imdb`).
const SEARCH_HEAD_START: Duration = Duration::from_secs(1);
/// TVDB's attribution, shown by the app on the series page (licence).
pub const ATTRIBUTION: &str = "Daten von TheTVDB.com";
pub const ATTRIBUTION_URL: &str = "https://thetvdb.com";

/// The series a `meta` request names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SeriesKey {
    /// `tt…`
    Imdb(String),
    /// `tvdb:<series id>`
    Tvdb(u64),
    /// `tmdb:<series id>` (a series TMDB knows no IMDb id for)
    Tmdb(u64),
}

impl SeriesKey {
    /// `tt0118480`, `tvdb:72449` or `tmdb:4629`; anything else (episode ids
    /// too) is `None`.
    pub fn parse(id: &str) -> Option<SeriesKey> {
        let digits = |s: &str| {
            (!s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<u64>().ok())
                .flatten()
        };
        if let Some(n) = id.strip_prefix("tvdb:") {
            return digits(n).filter(|n| *n > 0).map(SeriesKey::Tvdb);
        }
        if let Some(n) = id.strip_prefix("tmdb:") {
            return digits(n).filter(|n| *n > 0).map(SeriesKey::Tmdb);
        }
        let n = id.strip_prefix("tt")?;
        digits(n).map(|_| SeriesKey::Imdb(id.to_owned()))
    }

    /// The id as requested (`tt…`, `tvdb:…`, `tmdb:…`).
    pub fn as_id(&self) -> String {
        match self {
            SeriesKey::Imdb(imdb) => imdb.clone(),
            SeriesKey::Tvdb(id) => format!("tvdb:{id}"),
            SeriesKey::Tmdb(id) => format!("tmdb:{id}"),
        }
    }

    /// The TMDB id of a `tmdb:` series.
    pub fn tmdb(&self) -> Option<u64> {
        match self {
            SeriesKey::Tmdb(id) => Some(*id),
            _ => None,
        }
    }
}

/// The fixed id of an episode: `tt0118480:tvdb:7497869`,
/// `tvdb:72449:tvdb:7497869`, `tmdb:4629:tvdb:7497869`.
pub fn video_id(series_key: &SeriesKey, tvdb_episode: u64) -> String {
    format!("{}:tvdb:{tvdb_episode}", series_key.as_id())
}

/// Why there is no meta (the add-on answers 503 for
/// [`MetaError::Unavailable`], else 404).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MetaError {
    /// No TVDB access stored, or it does not open.
    #[error("kein TVDB-Zugang")]
    NoAccess,
    /// TVDB knows no such series (or none for the IMDb id).
    #[error("Serie bei TVDB nicht gefunden")]
    NotFound,
    /// TVDB failed or was too slow.
    #[error("TVDB nicht erreichbar oder zu langsam")]
    Unavailable,
}

/// The language of the texts: ISO 639-1 (TMDB, `de`) and TVDB's code (`deu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Lang {
    iso: &'static str,
    tvdb: &'static str,
}

/// The languages Root's TMDB standard can name, with TVDB's code.
const LANGS: &[(&str, &str)] = &[
    ("de", "deu"),
    ("en", "eng"),
    ("fr", "fra"),
    ("es", "spa"),
    ("it", "ita"),
    ("nl", "nld"),
    ("pt", "por"),
    ("pl", "pol"),
    ("ru", "rus"),
    ("sv", "swe"),
    ("da", "dan"),
    ("no", "nor"),
    ("fi", "fin"),
    ("cs", "ces"),
    ("hu", "hun"),
    ("tr", "tur"),
    ("el", "ell"),
    ("he", "heb"),
    ("ar", "ara"),
    ("ja", "jpn"),
    ("ko", "kor"),
    ("zh", "zho"),
];

/// The language of a content language TVDB has no code for here.
const ENGLISH: Lang = Lang {
    iso: "en",
    tvdb: "eng",
};

/// TVDB's language for a TMDB language (`de`, `de-DE`, `pt_BR`); `None`
/// for one TVDB has no code for here.
pub fn tvdb_language(tmdb: &str) -> Option<&'static str> {
    lang_of(tmdb).map(|l| l.tvdb)
}

fn lang_of(tmdb: &str) -> Option<Lang> {
    let base = tmdb.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    LANGS
        .iter()
        .find(|(iso, _)| *iso == base)
        .map(|(iso, tvdb)| Lang { iso, tvdb })
}

/// Root's TMDB language standard, else the server's content language
/// ([`crate::locale::content_language`], `de-DE` by default), else (a
/// language TVDB has no code for here) English.
async fn central_language(state: &AppState) -> Lang {
    let value: Result<Option<Value>, sqlx::Error> = sqlx::query_scalar(
        "SELECT value FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'",
    )
    .fetch_optional(&state.db)
    .await;
    let value = value.unwrap_or_else(|_| {
        tracing::warn!(error = "database", "Serien-Meta: Sprache nicht lesbar");
        None
    });
    if let Some(lang) = value.as_ref().and_then(Value::as_str).and_then(lang_of) {
        return lang;
    }
    lang_of(&crate::locale::content_language(state).await).unwrap_or(ENGLISH)
}

// --- Caches -----------------------------------------------------------------

/// A built list, shared by every key.
struct Built {
    /// `{"meta": …}` without `available`.
    meta: Value,
    tvdb_series: u64,
    imdb: Option<String>,
    order: Effective,
    /// Built from a stored mapping TVDB's search has not confirmed (yet)
    /// (`fresh_imdb`): served, but cached as briefly as a failure and never
    /// the last good list.
    provisional: bool,
}

#[derive(Clone)]
struct Cached {
    /// The TVDB series, when it was resolved (for [`forget`]).
    tvdb: Option<u64>,
    result: Result<Arc<Built>, MetaError>,
}

type MetaKey = (String, &'static str);
type AvailableKey = (u64, ProfileRef);

static META: Mutex<Option<TtlCache<MetaKey, Cached>>> = Mutex::new(None);
/// The last list TVDB gave (settled order only), served on any later
/// failure for [`LAST_GOOD_TTL`]; survives [`forget`] and [`forget_all`]
/// (the fixed episode ids do not depend on the order).
static LAST_GOOD: Mutex<Option<TtlCache<MetaKey, Arc<Built>>>> = Mutex::new(None);
static AVAILABLE: Mutex<Option<TtlCache<AvailableKey, Arc<HashSet<u64>>>>> = Mutex::new(None);

/// A lookup running for a cache key ([`shared`]).
struct Running {
    /// Tells this lookup from a later one for the same key.
    id: u64,
    outcome: tokio::sync::watch::Receiver<Option<Result<Arc<Built>, MetaError>>>,
}

/// The lookups running, at most one per cache key. Dropped by [`forget`],
/// [`forget_all`] and [`forget_key`]: a lookup no longer listed caches
/// nothing (it might hold an outdated order), and the next request starts
/// a new one.
static RUNNING: Mutex<Option<HashMap<MetaKey, Running>>> = Mutex::new(None);
static NEXT_LOOKUP: AtomicU64 = AtomicU64::new(0);
/// Lookups going on past the budget in the background ([`Continuation`]).
static CONTINUING: AtomicUsize = AtomicUsize::new(0);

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
    /// ([`forget`]) or belongs to a later lookup.
    fn finish(mut self, cached: Option<(Cached, Duration)>) {
        let Some(key) = self.key.take() else {
            return;
        };
        with_running(|running| {
            if running.get(&key).is_none_or(|r| r.id != self.id) {
                return;
            }
            running.remove(&key);
            if let Some((cached, ttl)) = cached {
                with_cache(&META, |c| c.insert(key, cached, ttl, Instant::now()));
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

/// Lookups going on past the budget right now (for tests).
#[doc(hidden)]
pub fn continuing() -> usize {
    CONTINUING.load(Ordering::Acquire)
}

fn with_cache<K: Eq + std::hash::Hash + Clone, V: Clone, R>(
    cache: &Mutex<Option<TtlCache<K, V>>>,
    f: impl FnOnce(&mut TtlCache<K, V>) -> R,
) -> R {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(|| TtlCache::new(MAX_CACHED)))
}

/// Drops the cached list (all languages, both id forms) and every
/// profile's availability of a series, and every remembered failure whose
/// series was never resolved (it might be this one).
pub fn forget(tvdb_series: u64) {
    // A running lookup does not know its series yet, it might be this one.
    // Both under the lock of the running lookups, which a lookup caches
    // under too: none caches its list in the old order after this.
    with_running(|running| {
        with_cache(&META, |c| {
            c.retain(|_, cached| cached.tvdb.is_some_and(|s| s != tvdb_series))
        });
        running.clear();
    });
    with_cache(&AVAILABLE, |c| c.retain(|(s, _), _| *s != tvdb_series));
}

/// Drops every cached list and availability (Root's "Alle neu erkennen"),
/// also those of TMDB's lists ([`crate::series_meta_tmdb::forget_all`]).
pub fn forget_all() {
    // As in [`forget`]: under the lock a lookup caches under.
    with_running(|running| {
        with_cache(&META, |c| c.retain(|_, _| false));
        running.clear();
    });
    with_cache(&AVAILABLE, |c| c.retain(|_, _| false));
    crate::series_meta_tmdb::forget_all();
}

/// Drops every last good list (for tests: a list another test fetched must
/// not stand in for a failure they expect).
#[doc(hidden)]
pub fn forget_last_good() {
    with_cache(&LAST_GOOD, |c| c.retain(|_, _| false));
}

/// Drops the cached list of `series_key` in every language, also a
/// remembered failure whose series was never resolved (which [`forget`]
/// cannot tell apart).
pub fn forget_key(series_key: &SeriesKey) {
    let id = series_key.as_id();
    // As in [`forget`]: under the lock a lookup caches under.
    with_running(|running| {
        with_cache(&META, |c| c.retain(|(key, _), _| *key != id));
        running.retain(|(key, _), _| *key != id);
    });
}

/// How much longer the list of `series_key` in `tvdb_lang` (`deu`) stays
/// cached; `None` when it is not (for checks and tests).
pub fn cached_for(series_key: &SeriesKey, tvdb_lang: &str) -> Option<Duration> {
    let (_, lang) = LANGS.iter().find(|(_, tvdb)| *tvdb == tvdb_lang)?;
    let key: MetaKey = (series_key.as_id(), lang);
    with_cache(&META, |c| c.remaining(&key, Instant::now()))
}

/// Whether a last good list of `series_key` in `tvdb_lang` (`deu`) is kept
/// (for tests).
#[doc(hidden)]
pub fn has_last_good(series_key: &SeriesKey, tvdb_lang: &str) -> bool {
    let Some((_, lang)) = LANGS.iter().find(|(_, tvdb)| *tvdb == tvdb_lang) else {
        return false;
    };
    let key: MetaKey = (series_key.as_id(), lang);
    with_cache(&LAST_GOOD, |c| c.remaining(&key, Instant::now())).is_some()
}

/// An episode as the cached list of its series shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedEpisode {
    pub title: String,
    /// Season and number in the order the list uses.
    pub season: u32,
    pub episode: u32,
}

/// The series and TVDB episode of a fixed episode id ([`video_id`]):
/// `tt0118480:tvdb:7497869`, `tvdb:72449:tvdb:7497869`,
/// `tmdb:4629:tvdb:7497869`; anything else is `None`.
pub fn parse_video_id(id: &str) -> Option<(SeriesKey, u64)> {
    let (series, episode) = id.rsplit_once(":tvdb:")?;
    if episode.is_empty() || episode.len() > 12 || !episode.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let episode = episode.parse::<u64>().ok().filter(|n| *n > 0)?;
    Some((SeriesKey::parse(series)?, episode))
}

/// Title and numbers of the episode with the fixed id `video_id`, from a
/// list already cached only: never asks TVDB or the database (for the
/// Gesehen/Fortschritt pages). `None` for other ids, an episode the list
/// does not have and when no list of the series (in that id form) is
/// cached. With lists in several languages cached (Root changed the
/// language within a day), the first in [`LANGS`] order wins.
pub fn cached_episode(video_id: &str) -> Option<CachedEpisode> {
    let (series_key, tvdb_episode) = parse_video_id(video_id)?;
    let id = series_key.as_id();
    let now = Instant::now();
    let built = with_cache(&META, |c| {
        LANGS.iter().find_map(|(_, lang)| {
            c.get(&(id.clone(), *lang), now)
                .and_then(|cached| cached.result.ok())
        })
    })?;
    let videos = built.meta["meta"]["videos"].as_array()?;
    let video = videos
        .iter()
        .find(|v| v["tvdb_id"].as_u64() == Some(tvdb_episode))?;
    Some(CachedEpisode {
        title: video["title"].as_str()?.to_owned(),
        season: u32::try_from(video["season"].as_u64()?).ok()?,
        episode: u32::try_from(video["episode"].as_u64()?).ok()?,
    })
}

/// The IMDb series id and the aired-order numbers of the episode with the
/// fixed id `video_id` ([`video_id`]), from a list already cached only (see
/// [`cached_episode`]). Used for the subtitles, which the upstream indexes
/// by IMDb series and aired season/episode. `None` for other ids, an
/// episode the list does not have, a series without an IMDb id and an
/// episode of another order that the aired list does not hold (a DVD
/// double episode).
pub fn cached_aired_episode(video_id: &str) -> Option<(String, u32, u32)> {
    let (series_key, tvdb_episode) = parse_video_id(video_id)?;
    let id = series_key.as_id();
    let now = Instant::now();
    let built = with_cache(&META, |c| {
        LANGS.iter().find_map(|(_, lang)| {
            c.get(&(id.clone(), *lang), now)
                .and_then(|cached| cached.result.ok())
        })
    })?;
    let imdb = built.imdb.clone()?;
    let videos = built.meta["meta"]["videos"].as_array()?;
    let video = videos
        .iter()
        .find(|v| v["tvdb_id"].as_u64() == Some(tvdb_episode))?;
    let number = |season: &str, episode: &str| {
        Some((
            u32::try_from(video[season].as_u64()?).ok()?,
            u32::try_from(video[episode].as_u64()?).ok()?,
        ))
    };
    let (season, episode) = if built.order.order == Order::Aired {
        number("season", "episode")?
    } else {
        number("aired_season", "aired_episode")?
    };
    Some((imdb, season, episode))
}

/// How much longer the availability of a series for `profile` stays
/// cached; `None` when it is not (for checks and tests).
pub fn available_cached_for(tvdb_series: u64, profile: ProfileRef) -> Option<Duration> {
    with_cache(&AVAILABLE, |c| {
        c.remaining(&(tvdb_series, profile), Instant::now())
    })
}

// --- meta -------------------------------------------------------------------

/// The `{"meta": …}` answer for a series as `profile` gets it (see the
/// spec's "Schnittstelle"): the shared list with `available` from the
/// profile's own sources. Without TVDB access and for a series TVDB does
/// not know, TMDB's list ([`crate::series_meta_tmdb::build`]).
pub async fn build(
    state: &AppState,
    series_key: &SeriesKey,
    profile: ProfileRef,
) -> Result<Value, MetaError> {
    let deadline = Instant::now() + META_BUDGET;
    let built = match shared(state, series_key, deadline).await {
        Ok(built) => built,
        Err(MetaError::NoAccess | MetaError::NotFound) => {
            return crate::series_meta_tmdb::build(state, series_key, profile).await;
        }
        Err(e) => return Err(e),
    };
    let available = available_until(
        state,
        profile,
        built.tvdb_series,
        built.imdb.as_deref(),
        series_key.tmdb(),
        &built.order,
        available_deadline(deadline),
    )
    .await;
    let mut meta = built.meta.clone();
    if let Some(videos) = meta["meta"]["videos"].as_array_mut() {
        for v in videos {
            let id = v["tvdb_id"].as_u64();
            v["available"] = json!(id.is_some_and(|id| available.contains(&id)));
        }
    }
    Ok(meta)
}

/// The end of the availability: at least [`AVAILABLE_RESERVE`] from now,
/// not before `deadline`, never past `deadline` plus [`GRACE`].
fn available_deadline(deadline: Instant) -> Instant {
    (Instant::now() + AVAILABLE_RESERVE)
        .max(deadline)
        .min(deadline + GRACE)
}

/// The order of a series as far as it is settled by [`AVAILABLE_RESERVE`]
/// before `deadline` (the detection goes on on its own).
async fn order_until(
    state: &AppState,
    tvdb_series: u64,
    imdb: Option<&str>,
    deadline: Instant,
) -> Effective {
    let until = deadline.checked_sub(AVAILABLE_RESERVE).unwrap_or(deadline);
    series_order::effective_until(state, tvdb_series, imdb, until).await
}

/// The shared list of a series, cached. One lookup per cache key runs at
/// a time ([`RUNNING`]); a request waits for it until `deadline` plus
/// [`GRACE`] at most, then gets the last good list or
/// [`MetaError::Unavailable`] while the lookup goes on ([`lookup`]).
async fn shared(
    state: &AppState,
    series_key: &SeriesKey,
    deadline: Instant,
) -> Result<Arc<Built>, MetaError> {
    let lang = central_language(state).await;
    let cache_key: MetaKey = (series_key.as_id(), lang.tvdb);
    // No access: the last good list, else TMDB's list. A database failure
    // is no answer (503) unless there is a last good list, never TMDB's
    // list: its ids would flip back later.
    let creds = match crate::addon::tvdb_access(state).await {
        Ok(Some(creds)) => creds,
        Ok(None) => return last_good_or(&cache_key, MetaError::NoAccess),
        Err(_) => return last_good_or(&cache_key, MetaError::Unavailable),
    };
    // Under the lock of the running lookups: a lookup ends by caching its
    // outcome and leaving them under the same lock, so it is found either
    // running or cached.
    let mut outcome = {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        let running = running.get_or_insert_with(HashMap::new);
        if let Some(hit) = with_cache(&META, |c| c.get(&cache_key, Instant::now())) {
            return hit.result;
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
                    let outcome = lookup(&state, &creds, &series_key, lang, deadline, marker).await;
                    // Nobody waiting any more is fine.
                    let _ = tx.send(Some(outcome));
                });
                rx
            }
        }
    };
    let waited =
        tokio::time::timeout_at((deadline + GRACE).into(), outcome.wait_for(Option::is_some)).await;
    match waited {
        Ok(Ok(done)) => match done.clone() {
            // Settled with the last good list already, if there was one.
            Some(result @ (Ok(_) | Err(MetaError::NoAccess | MetaError::NotFound))) => result,
            // A failure (with no last good list then), or past the budget
            // without a place in the background.
            Some(Err(MetaError::Unavailable)) | None => late(&cache_key),
        },
        // Past the budget (the lookup goes on), or the lookup ended without
        // an outcome (a panic, the runtime shutting down).
        Ok(Err(_)) | Err(_) => late(&cache_key),
    }
}

/// No list within the budget: the last good list of `cache_key`, else
/// [`MetaError::Unavailable`]. Not cached (the lookup caches its outcome).
fn late(cache_key: &MetaKey) -> Result<Arc<Built>, MetaError> {
    match with_cache(&LAST_GOOD, |c| c.get(cache_key, Instant::now())) {
        Some(old) => {
            tracing::info!("Serien-Meta: über dem Zeitlimit, letzter guter Stand");
            Ok(old)
        }
        None => Err(MetaError::Unavailable),
    }
}

/// The lookup of `series_key` for [`shared`]: [`fresh`] within the
/// request's budget; past it (TVDB still answering) once more as a
/// continuation of at most [`CONTINUATION_LIMIT`] in the background (its
/// TVDB lookups already running are joined, [`crate::tvdb`]), unless
/// [`MAX_CONTINUATIONS`] are running. The outcome is cached as before, a
/// failure for [`FAILURE_TTL`]; only running out of the budget without a
/// continuation is not cached.
async fn lookup(
    state: &AppState,
    creds: &Credentials,
    series_key: &SeriesKey,
    lang: Lang,
    deadline: Instant,
    marker: RunningMarker,
) -> Result<Arc<Built>, MetaError> {
    let first = tokio::time::timeout_at(
        (deadline + GRACE).into(),
        fresh(state, creds, series_key, lang, deadline),
    )
    .await;
    let outcome = match first {
        // TVDB's lookups give up at the deadline ([`TvdbError::Unreachable`])
        // while they go on: no answer yet, not a failure.
        Ok((_, Err(MetaError::Unavailable))) if Instant::now() >= deadline => None,
        Ok(outcome) => Some(outcome),
        Err(_) => None,
    };
    let outcome = match outcome {
        Some(outcome) => Some(outcome),
        None => match Continuation::take() {
            Some(slot) => {
                tracing::info!(
                    series = %series_key.as_id(),
                    "Serien-Meta: über dem Zeitlimit, Abruf läuft im Hintergrund weiter"
                );
                let until = Instant::now() + CONTINUATION_LIMIT;
                let outcome = tokio::time::timeout_at(
                    until.into(),
                    fresh(state, creds, series_key, lang, until),
                )
                .await
                .unwrap_or((None, Err(MetaError::Unavailable)));
                drop(slot);
                Some(outcome)
            }
            None => {
                tracing::info!(
                    series = %series_key.as_id(),
                    "Serien-Meta: über dem Zeitlimit, kein Platz für einen Abruf im Hintergrund"
                );
                None
            }
        },
    };
    match outcome {
        Some((tvdb, result)) => {
            let cache_key = (series_key.as_id(), lang.tvdb);
            let (result, ttl) = settle(&cache_key, result);
            marker.finish(Some((
                Cached {
                    tvdb,
                    result: result.clone(),
                },
                ttl,
            )));
            result
        }
        None => {
            marker.finish(None);
            Err(MetaError::Unavailable)
        }
    }
}

/// A list as served and how long it is cached: a list also as the last good
/// one; a failure but "not found" as the last good list, if any.
fn settle(
    cache_key: &MetaKey,
    result: Result<Built, MetaError>,
) -> (Result<Arc<Built>, MetaError>, Duration) {
    let result = result.map(Arc::new);
    let now = Instant::now();
    let mut stand_in = false;
    let result = match result {
        Ok(built) => {
            // Only a list in a settled order: one in the fallback order of
            // an incomplete detection may carry another order's numbers.
            // Nor a provisional one: its series may not be the search's.
            if built.order.complete && !built.provisional {
                with_cache(&LAST_GOOD, |c| {
                    c.insert(cache_key.clone(), Arc::clone(&built), LAST_GOOD_TTL, now)
                });
            }
            Ok(built)
        }
        // TVDB does not know the series: an answer (TMDB's list then).
        Err(MetaError::NotFound) => Err(MetaError::NotFound),
        // Any other failure (TVDB down, rejected, too slow): the last good
        // list, kept as briefly as a failure, so TVDB is asked again soon.
        Err(e) => match with_cache(&LAST_GOOD, |c| c.get(cache_key, now)) {
            Some(old) => {
                tracing::warn!("Serien-Meta: TVDB nicht erreichbar, letzter guter Stand");
                stand_in = true;
                Ok(old)
            }
            None => Err(e),
        },
    };
    // A list in the fallback order of an incomplete detection is kept only
    // as briefly as that fallback: its ids may be those of another order.
    // A last good list stands in for a failure: kept as briefly. So is a
    // provisional list, so the search's answer counts soon.
    let ttl = match &result {
        Ok(built) if built.order.complete && !built.provisional && !stand_in => META_TTL,
        _ => FAILURE_TTL,
    };
    (result, ttl)
}

/// The last good list of `cache_key`, else `e`. Not cached: the access is
/// read again with the next request.
fn last_good_or(cache_key: &MetaKey, e: MetaError) -> Result<Arc<Built>, MetaError> {
    match with_cache(&LAST_GOOD, |c| c.get(cache_key, Instant::now())) {
        Some(old) => {
            tracing::warn!(error = %e, "Serien-Meta: kein TVDB-Zugang, letzter guter Stand");
            Ok(old)
        }
        None => Err(e),
    }
}

/// The list of a series fresh from TVDB; also the TVDB series when it was
/// resolved.
async fn fresh(
    state: &AppState,
    creds: &Credentials,
    series_key: &SeriesKey,
    lang: Lang,
    deadline: Instant,
) -> (Option<u64>, Result<Built, MetaError>) {
    let tvdb_series = match series_key {
        SeriesKey::Tvdb(id) => *id,
        // TMDB's `external_ids` (stored for good once known). Only a
        // confirmed "no TVDB id" (or TMDB not knowing the series) is "not
        // found" (TMDB's list then); a failure is no answer (the ids must
        // not flip between the lists). Without a TMDB key there is no way
        // to a TVDB id: no failure either (else 503 for good; TMDB's list
        // has no key then and gives 404).
        SeriesKey::Tmdb(id) => {
            use crate::tmdb_discover::TmdbError;
            match crate::tmdb_discover::tvdb_for_tmdb_series_checked(state, *id).await {
                Ok(Some(tvdb)) => tvdb,
                Ok(None) | Err(TmdbError::NotFound | TmdbError::NoKey) => {
                    return (None, Err(MetaError::NotFound));
                }
                Err(_) => return (None, Err(MetaError::Unavailable)),
            }
        }
        SeriesKey::Imdb(imdb) => {
            return fresh_imdb(state, creds, series_key, imdb, lang, deadline).await;
        }
    };
    let result = series_meta(state, creds, series_key, tvdb_series, None, lang, deadline).await;
    (Some(tvdb_series), result)
}

/// [`fresh`] for a `tt…` series. The TVDB series is looked for in turn:
///
/// 1. TVDB's remote-id search (first: a series found this way keeps its
///    episode ids `tt…:tvdb:<episode>`, even when TMDB names another TVDB
///    id);
/// 2. the mapping a Tivio catalog stored when it gave out this IMDb id
///    (TMDB's `external_ids` of the title, database only), so every `tt…`
///    id of a catalog or the search resolves;
/// 3. the TVDB id TMDB names after its IMDb lookup
///    ([`crate::tmdb_discover::tvdb_for_imdb_series_checked`]; also when
///    TMDB no longer knows the series a stored mapping names).
///
/// The search and the reading of the stored mapping start together. When
/// the search has not answered within [`SEARCH_HEAD_START`] and the mapping
/// names a TVDB id, that id is tried first (the search goes on and is
/// waited for only when that id leads nowhere). Both name the same series
/// in the normal case, so the episode ids are the same either way. When
/// they differ, the search's id wins whenever it answered in time. A list
/// built from the mapping's id first counts only once the search confirms
/// it: right after the list is built the search is checked without waiting;
/// has it answered with the same TVDB id, the list is cached as any other.
/// Has it not answered yet, or named another series, the list is served
/// but provisional ([`Built::provisional`]): cached only for
/// [`FAILURE_TTL`] and never the last good list, so the episode ids do not
/// settle on the mapping's series (and flip with every restart) while the
/// search names another; a later lookup finds the search's answer cached
/// by TVDB and builds the search's list.
///
/// A series TVDB does not know (404 for its details) lets the next way
/// try; a failure of TVDB's remote-id search does too, but then only a
/// series found is an answer (a "none" is no answer: TVDB might know it).
/// Only a confirmed "none" from every way is "not found" (TMDB's list
/// then); any other failure is no answer (the ids must not flip between
/// the lists).
async fn fresh_imdb(
    state: &AppState,
    creds: &Credentials,
    series_key: &SeriesKey,
    imdb: &str,
    lang: Lang,
    deadline: Instant,
) -> (Option<u64>, Result<Built, MetaError>) {
    let mut tried: Vec<u64> = Vec::new();
    // Builds the list of `id` unless it was tried; `None`: TVDB does not
    // know it (the next way tries), else the outcome.
    let mut attempt = async |id: u64| -> Option<(Option<u64>, Result<Built, MetaError>)> {
        if tried.contains(&id) {
            return None;
        }
        tried.push(id);
        let imdb = Some(imdb.to_owned());
        match series_meta(state, creds, series_key, id, imdb, lang, deadline).await {
            Err(MetaError::NotFound) => None,
            result => Some((Some(id), result)),
        }
    };
    let search = state.tvdb.series_for_remote_id(creds, imdb, deadline);
    tokio::pin!(search);
    let soon = (Instant::now() + SEARCH_HEAD_START).min(deadline);
    let (early, stored) = tokio::join!(
        async {
            tokio::time::timeout_at(soon.into(), search.as_mut())
                .await
                .ok()
        },
        // A database failure is no answer here: TMDB's lookup follows.
        crate::tmdb_discover::stored_for_imdb(state, crate::tmdb_discover::Kind::Series, imdb),
    );
    let stored_tvdb = stored.ok().flatten().and_then(|s| s.tvdb);
    let remote = match early {
        Some(remote) => remote,
        None => {
            if let Some(tvdb) = stored_tvdb
                && let Some(mut outcome) = attempt(tvdb).await
            {
                // Confirmed only by a search already answered with this
                // id; not waited for (TVDB's search runs in its own task,
                // one poll sees its answer).
                let confirmed = matches!(
                    search.as_mut().now_or_never(),
                    Some(Ok(Some(found))) if found == tvdb
                );
                if let (Ok(built), false) = (&mut outcome.1, confirmed) {
                    tracing::info!(
                        series = %series_key.as_id(),
                        "Serien-Meta: gespeicherte Zuordnung, von der Suche noch nicht bestätigt"
                    );
                    built.provisional = true;
                }
                return outcome;
            }
            search.await
        }
    };
    if let Ok(Some(id)) = remote
        && let Some(outcome) = attempt(id).await
    {
        return outcome;
    }
    if let Some(tvdb) = stored_tvdb
        && let Some(outcome) = attempt(tvdb).await
    {
        return outcome;
    }
    match crate::tmdb_discover::tvdb_for_imdb_series_checked(state, imdb).await {
        Ok(Some(id)) => {
            if let Some(outcome) = attempt(id).await {
                return outcome;
            }
        }
        // Without a TMDB key there is no such way: no failure (else every
        // series TVDB does not know would be "unavailable" for good).
        Ok(None) | Err(crate::tmdb_discover::TmdbError::NoKey) => {}
        Err(_) => return (tried.last().copied(), Err(MetaError::Unavailable)),
    }
    let last = tried.last().copied();
    match remote {
        Ok(_) => (last, Err(MetaError::NotFound)),
        Err(_) => (last, Err(MetaError::Unavailable)),
    }
}

/// The series' details: only TVDB's 404 is "not found" (TMDB's list then);
/// any other failure is no answer.
fn info_error(e: TvdbError) -> MetaError {
    match e {
        TvdbError::NotFound => MetaError::NotFound,
        TvdbError::Unexpected | TvdbError::Unreachable | TvdbError::Unauthorized => {
            MetaError::Unavailable
        }
    }
}

async fn series_meta(
    state: &AppState,
    creds: &Credentials,
    series_key: &SeriesKey,
    tvdb_series: u64,
    imdb: Option<String>,
    lang: Lang,
    deadline: Instant,
) -> Result<Built, MetaError> {
    let info = state
        .tvdb
        .series_info(creds, tvdb_series, lang.tvdb, deadline)
        .await
        .map_err(info_error)?;
    let imdb = imdb.or_else(|| info.imdb.clone());
    let order = order_until(state, tvdb_series, imdb.as_deref(), deadline).await;
    let list = |o: Order| async move {
        state
            .tvdb
            .series_episodes(creds, tvdb_series, o.as_tvdb(), lang.tvdb, deadline)
            .await
            .map_err(|_| MetaError::Unavailable)
    };
    let shown = list(order.order).await?;
    let aired = if order.order == Order::Aired {
        shown.clone()
    } else {
        list(Order::Aired).await?
    };
    let logo = tokio::time::timeout_at(deadline.into(), logo(state, imdb.as_deref(), lang))
        .await
        .ok()
        .flatten();
    let meta = meta_json(&Parts {
        key: series_key,
        info: &info,
        order: &order,
        shown: &shown,
        aired: &aired,
        logo: logo.as_deref(),
        imdb: imdb.as_deref(),
        lang,
    });
    Ok(Built {
        meta,
        tvdb_series,
        imdb,
        order,
        provisional: false,
    })
}

/// The logo from TMDB with Root's central key; `None` without it.
async fn logo(state: &AppState, imdb: Option<&str>, lang: Lang) -> Option<String> {
    let imdb = imdb?;
    let key = crate::integrations::store::tmdb_key(&state.db, &state.config.secret_key)
        .await
        .inspect_err(|_| {
            tracing::warn!(
                error = "database",
                "Serien-Meta: TMDB-Schlüssel nicht lesbar"
            )
        })
        .ok()??;
    let tmdb = state.tmdb.scoped(Some(key));
    let id = tmdb.imdb_to_tmdb(imdb, MediaKind::Series).await?;
    tmdb.series_logo(id, lang.iso).await
}

struct Parts<'a> {
    key: &'a SeriesKey,
    info: &'a SeriesInfo,
    order: &'a Effective,
    shown: &'a [Episode],
    aired: &'a [Episode],
    logo: Option<&'a str>,
    /// The request's IMDb id, else TVDB's.
    imdb: Option<&'a str>,
    lang: Lang,
}

fn meta_json(p: &Parts) -> Value {
    let mut aired_at: HashMap<u64, (u32, u32)> = HashMap::new();
    for e in p.aired {
        aired_at.entry(e.id).or_insert((e.season, e.number));
    }
    let mut shown: Vec<&Episode> = p.shown.iter().collect();
    shown.sort_by_key(|e| (e.season, e.number));
    let videos: Vec<Value> = shown
        .iter()
        .map(|e| video_json(p, e, aired_at.get(&e.id).copied()))
        .collect();
    let mut meta = Map::new();
    meta.insert("id".into(), json!(p.key.as_id()));
    meta.insert("type".into(), json!("series"));
    meta.insert("name".into(), json!(p.info.name));
    let mut put = |name: &str, value: Option<Value>| {
        if let Some(value) = value {
            meta.insert(name.into(), value);
        }
    };
    put("description", p.info.overview.as_ref().map(|o| json!(o)));
    put("poster", p.info.poster.as_ref().map(|u| json!(u)));
    put("background", p.info.background.as_ref().map(|u| json!(u)));
    put("logo", p.logo.map(|u| json!(u)));
    put("imdb_id", p.imdb.map(|i| json!(i)));
    put("releaseInfo", p.info.year.as_ref().map(|y| json!(y)));
    put("genres", Some(json!(p.info.genres)));
    put(
        "runtime",
        median_runtime(p.shown).map(|m| json!(format!("{m} min"))),
    );
    put("videos", Some(Value::Array(videos)));
    put(
        "behaviorHints",
        Some(json!({"tivio": {
            "order": p.order.order.as_str(),
            "order_source": match p.order.source {
                OrderSource::Auto => "auto",
                OrderSource::Admin => "admin",
            },
            "attribution": ATTRIBUTION,
            "attribution_url": ATTRIBUTION_URL,
        }})),
    );
    json!({ "meta": meta })
}

/// One episode; `available` is set per request ([`build`]).
fn video_json(p: &Parts, e: &Episode, aired: Option<(u32, u32)>) -> Value {
    let title = e.name.clone().unwrap_or_else(|| match p.lang.iso {
        "de" => format!("Folge {}", e.number),
        _ => format!("Episode {}", e.number),
    });
    let mut v = Map::new();
    v.insert("id".into(), json!(video_id(p.key, e.id)));
    v.insert("title".into(), json!(title));
    v.insert("season".into(), json!(e.season));
    v.insert("episode".into(), json!(e.number));
    if let Some(released) = e.aired.as_deref().and_then(released) {
        v.insert("released".into(), json!(released));
    }
    if let Some(overview) = &e.overview {
        v.insert("overview".into(), json!(overview));
    }
    if let Some(image) = &e.image {
        v.insert("thumbnail".into(), json!(image));
    }
    if let Some(runtime) = e.runtime {
        v.insert("runtime".into(), json!(runtime));
    }
    v.insert("available".into(), json!(false));
    v.insert("tvdb_id".into(), json!(e.id));
    if let Some((season, episode)) = aired {
        v.insert("aired_season".into(), json!(season));
        v.insert("aired_episode".into(), json!(episode));
    }
    Value::Object(v)
}

/// TVDB's air date (`1997-07-27`) as ISO time (`1997-07-27T00:00:00.000Z`).
fn released(aired: &str) -> Option<String> {
    let day: jiff::civil::Date = aired.trim().get(..10)?.parse().ok()?;
    Some(format!("{day}T00:00:00.000Z"))
}

/// The median running time of the episodes (minutes).
fn median_runtime(episodes: &[Episode]) -> Option<u32> {
    let mut minutes: Vec<u32> = episodes.iter().filter_map(|e| e.runtime).collect();
    minutes.sort_unstable();
    minutes.get(minutes.len() / 2).copied()
}

// --- Availability -----------------------------------------------------------

/// The TVDB episode ids of a series that lie in a source assigned to
/// `profile` (as its streams would come): Jellyfin/Plex episodes by their
/// TVDB id, without one by their numbers in the order that source counts
/// in; Xtream follows with its TMDB mapping. Cached per (series, profile)
/// for [`AVAILABLE_TTL`]; empty without TVDB access.
pub async fn available_ids(
    state: &AppState,
    profile: ProfileRef,
    tvdb_series: u64,
    imdb: Option<&str>,
    tmdb: Option<u64>,
) -> HashSet<u64> {
    if crate::addon::tvdb_credentials(state).await.is_none() {
        return HashSet::new();
    }
    let deadline = Instant::now() + META_BUDGET;
    let order = order_until(state, tvdb_series, imdb, deadline).await;
    let until = available_deadline(deadline);
    let ids = available_until(state, profile, tvdb_series, imdb, tmdb, &order, until).await;
    (*ids).clone()
}

/// The order a library source numbers the series in: its detected order,
/// else the displayed one (Root's, or a stored detection read after a
/// restart, which has no per-source orders).
pub(crate) fn source_order(order: &Effective, source: Uuid) -> Order {
    order
        .per_source
        .get(&source)
        .copied()
        .unwrap_or(order.order)
}

/// The episodes of the series in the Jellyfin and Plex sources of
/// `assignments`, with whether every usable one answered by `deadline`. A
/// source whose provider cannot be built is ignored.
async fn profile_library(
    state: &AppState,
    assignments: &[Assignment],
    tvdb_series: u64,
    imdb: Option<&str>,
    deadline: Instant,
) -> (Vec<(Uuid, Vec<LibraryEpisode>)>, bool) {
    let mut seen = HashSet::new();
    let reads = assignments
        .iter()
        .filter(|a| matches!(a.source.kind, SourceType::Jellyfin | SourceType::Plex))
        .filter(|a| seen.insert(a.source.id))
        .map(|a| async move {
            let source_id = a.source.id;
            let Ok(Some(provider)) = crate::addon::provider_for(state, a, state.tmdb.scoped(None))
            else {
                return None;
            };
            let read = provider.series_episodes_with_tvdb(imdb, tvdb_series);
            match tokio::time::timeout_at(deadline.into(), read).await {
                Ok(Ok(list)) => Some(Some((source_id, list))),
                _ => {
                    tracing::warn!(%source_id, "Serien-Meta: Quelle nicht lesbar");
                    Some(None)
                }
            }
        });
    let mut complete = true;
    let mut answered = Vec::new();
    for read in join_all(reads).await.into_iter().flatten() {
        match read {
            Some(found) => answered.push(found),
            None => complete = false,
        }
    }
    (answered, complete)
}

/// [`available_ids`] ending by `deadline` (an incomplete set is cached
/// for [`FAILURE_TTL`] only).
async fn available_until(
    state: &AppState,
    profile: ProfileRef,
    tvdb_series: u64,
    imdb: Option<&str>,
    tmdb: Option<u64>,
    order: &Effective,
    deadline: Instant,
) -> Arc<HashSet<u64>> {
    let cache_key: AvailableKey = (tvdb_series, profile);
    if let Some(hit) = with_cache(&AVAILABLE, |c| c.get(&cache_key, Instant::now())) {
        return hit;
    }
    let (assignments, loaded) = match crate::db::assignments_for_profile(
        &state.db,
        &state.config.secret_key,
        profile,
    )
    .await
    {
        Ok(a) => (a, true),
        Err(_) => {
            tracing::warn!(error = "database", "Serien-Meta: Quellen nicht ladbar");
            (Vec::new(), false)
        }
    };
    let (library, mut complete) =
        profile_library(state, &assignments, tvdb_series, imdb, deadline).await;
    complete &= loaded;
    // A set counted in the fallback order of an incomplete detection is
    // kept only as briefly as that order (its numbers may be another order's).
    complete &= order.complete;
    let creds = crate::addon::tvdb_credentials(state).await;
    let mut ids = HashSet::new();
    let mut lists: HashMap<Order, Option<Vec<Episode>>> = HashMap::new();
    for (source, episodes) in library {
        for (season, number, tvdb) in episodes {
            if let Some(id) = tvdb {
                ids.insert(id);
                continue;
            }
            let o = source_order(order, source);
            if let std::collections::hash_map::Entry::Vacant(slot) = lists.entry(o) {
                let list = match &creds {
                    // Only ids and numbers are used: the language does not matter.
                    Some(creds) => state
                        .tvdb
                        .series_episodes(creds, tvdb_series, o.as_tvdb(), "eng", deadline)
                        .await
                        .ok(),
                    None => None,
                };
                complete &= list.is_some();
                slot.insert(list);
            }
            let at = lists[&o]
                .iter()
                .flatten()
                .find(|e| e.season == season && e.number == number);
            if let Some(e) = at {
                ids.insert(e.id);
            }
        }
    }
    if let Some(creds) = &creds {
        let xtream = xtream_available(
            state,
            profile,
            &assignments,
            creds,
            tvdb_series,
            imdb,
            tmdb,
            order.order,
            deadline,
        );
        match tokio::time::timeout_at(deadline.into(), xtream).await {
            Ok((found, answered)) => {
                ids.extend(found);
                complete &= answered;
            }
            Err(_) => complete = false,
        }
    }
    let ids = Arc::new(ids);
    let ttl = if complete { AVAILABLE_TTL } else { FAILURE_TTL };
    with_cache(&AVAILABLE, |c| {
        c.insert(cache_key, Arc::clone(&ids), ttl, Instant::now())
    });
    ids
}

/// The TVDB ids (aired order) of the episodes the Xtream sources of
/// `assignments` hold, as the stream search finds them: TMDB's numbers by
/// Root's central key ([`crate::tmdb_episode_map`]), else the aired ones;
/// records only the displayed order `shown` has (DVD, absolute) by TMDB's
/// numbers of their own air date. Also whether everything could be read.
#[allow(clippy::too_many_arguments)]
async fn xtream_available(
    state: &AppState,
    profile: ProfileRef,
    assignments: &[Assignment],
    creds: &Credentials,
    tvdb_series: u64,
    imdb: Option<&str>,
    tmdb: Option<u64>,
    shown: Order,
    deadline: Instant,
) -> (HashSet<u64>, bool) {
    let mut seen = HashSet::new();
    let xtream: Vec<&Assignment> = assignments
        .iter()
        .filter(|a| a.source.kind == SourceType::Xtream)
        .filter(|a| seen.insert(a.source.id))
        .collect();
    let mut found = HashSet::new();
    if xtream.is_empty() {
        return (found, true);
    }
    // Xtream finds a series by its TMDB id through the profile's key.
    let scoped = state
        .tmdb
        .for_profile(
            &state.db,
            &state.config.secret_key,
            profile.user_id,
            profile.profile_index,
        )
        .await;
    let tmdb = match (tmdb, imdb) {
        (Some(t), _) => Some(t),
        (None, Some(imdb)) => match scoped.imdb_to_tmdb_checked(imdb, MediaKind::Series).await {
            Ok(found) => found,
            // TMDB failed: nothing is known, kept briefly.
            Err(_) => return (found, false),
        },
        (None, None) => None,
    };
    let Some(tmdb) = tmdb else {
        // Without a TMDB id no Xtream source can find the series.
        return (found, true);
    };
    let mut complete = true;
    let mut held: HashSet<(u32, u32)> = HashSet::new();
    for a in xtream {
        let Ok(Some(provider)) = crate::addon::provider_for(state, a, scoped.clone()) else {
            continue;
        };
        match provider.episode_numbers(imdb, Some(tmdb)).await {
            Ok(numbers) => held.extend(numbers),
            Err(_) => {
                tracing::warn!(source_id = %a.source.id, "Serien-Meta: Quelle nicht lesbar");
                complete = false;
            }
        }
    }
    if held.is_empty() {
        return (found, complete);
    }
    let Ok(aired) = state
        .tvdb
        .series_episodes(creds, tvdb_series, Order::Aired.as_tvdb(), "eng", deadline)
        .await
    else {
        return (found, false);
    };
    let central = crate::tmdb_episode_map::central_tmdb(state).await;
    for e in &aired {
        // As the stream search: aired numbers only without TMDB to
        // compare, none for an unclear match or a failure (which keeps
        // the set briefly only).
        let numbers = match &central {
            Some(t) => match crate::tmdb_episode_map::map_with(t, tmdb, e, &aired).await {
                Mapping::Mapped(n) => Some(n),
                Mapping::NoMapping => Some((e.season, e.number)),
                Mapping::Unclear => None,
                Mapping::Failed => {
                    complete = false;
                    None
                }
            },
            None => Some((e.season, e.number)),
        };
        if numbers.is_some_and(|n| held.contains(&n)) {
            found.insert(e.id);
        }
    }
    if let (Some(central), Order::Dvd | Order::Absolute) = (&central, shown) {
        let aired_ids: HashSet<u64> = aired.iter().map(|e| e.id).collect();
        match state
            .tvdb
            .series_episodes(creds, tvdb_series, shown.as_tvdb(), "eng", deadline)
            .await
        {
            Ok(list) => {
                for e in list.iter().filter(|e| !aired_ids.contains(&e.id)) {
                    let mapped = crate::tmdb_episode_map::map_with(central, tmdb, e, &aired).await;
                    complete &= mapped != Mapping::Failed;
                    if matches!(mapped, Mapping::Mapped(n) if held.contains(&n)) {
                        found.insert(e.id);
                    }
                }
            }
            Err(_) => complete = false,
        }
    }
    (found, complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_map_to_tvdb() {
        assert_eq!(tvdb_language("de"), Some("deu"));
        assert_eq!(tvdb_language("de-DE"), Some("deu"));
        assert_eq!(tvdb_language("en-US"), Some("eng"));
        assert_eq!(tvdb_language("pt_BR"), Some("por"));
        assert_eq!(tvdb_language("xx"), None);
        assert_eq!(tvdb_language(""), None);
    }

    #[test]
    fn released_is_iso_time() {
        assert_eq!(
            released("1997-07-27").as_deref(),
            Some("1997-07-27T00:00:00.000Z")
        );
        assert_eq!(released("27.07.1997"), None);
        assert_eq!(released("1997"), None);
    }
}
