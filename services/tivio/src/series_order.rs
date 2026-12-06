//! The episode order of a series: which of TVDB's orders (`default` =
//! aired, `dvd`, `absolute`) the household's library uses.
//!
//! Detection: for every Jellyfin and Plex source of the instance (one
//! family, one shared library, not per profile) the series' episodes with
//! their TVDB ids are compared with TVDB's lists. An order scores one point
//! for every library episode whose (season, episode) holds the same TVDB id
//! in that order's list; the highest score wins, a tie or no hit gives
//! aired. The order shown is the one of the source with the most episodes
//! of the series. Root can fix an order per series ([`set_override`]); it
//! wins over the detection.
//!
//! A detection runs once per series at a time, in its own task with its
//! own time limit ([`DETECTION_BUDGET`], [`SOURCE_TIME_LIMIT`]): a caller
//! waits for it until its own deadline only and then gets the fallback
//! (the caller's deadline neither cuts the detection short nor counts as a
//! source failure). A complete detection is kept in memory for a day (see
//! [`forget`]) and stored in `tivio.series_order` (`detected`,
//! `detected_at`); a stored one younger than a day is used as it is
//! (without per-source orders). An incomplete detection (a TVDB list or
//! any source could not be read) is never stored: the last stored order
//! (else aired) serves, remembered in memory for [`FAILURE_TTL`] only.
//! [`known`] answers from what is stored or remembered, without detecting.
//! No keys, tokens or addresses reach logs.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sqlx::PgPool;
use uuid::Uuid;

use crate::AppState;
use crate::db::SourceType;
use crate::providers::LibraryEpisode;
use crate::tvdb::{Episode, TvdbError};

/// A detection stays valid this long.
const DETECTION_TTL: Duration = Duration::from_secs(24 * 3600);
/// An incomplete detection is not repeated for this long.
const FAILURE_TTL: Duration = Duration::from_secs(120);
/// TVDB's lists for a detection are read within this long.
const DETECTION_BUDGET: Duration = Duration::from_secs(8);
/// A library source has this long to give the episodes of a series; past
/// it, the source counts as failed.
const SOURCE_TIME_LIMIT: Duration = Duration::from_secs(6);
/// Detections kept in memory at most.
const MAX_CACHED: usize = 5_000;
/// Only ids and numbers are used: the language does not matter.
const LANG: &str = "eng";

/// One of TVDB's episode orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Order {
    /// TVDB `default`.
    Aired,
    Dvd,
    Absolute,
}

impl Order {
    /// TVDB's name of the order (`default`, `dvd`, `absolute`).
    pub fn as_tvdb(self) -> &'static str {
        match self {
            Order::Aired => "default",
            Order::Dvd => "dvd",
            Order::Absolute => "absolute",
        }
    }

    /// The name in the database and in JSON (`aired`, `dvd`, `absolute`).
    pub fn as_str(self) -> &'static str {
        match self {
            Order::Aired => "aired",
            Order::Dvd => "dvd",
            Order::Absolute => "absolute",
        }
    }

    /// The order named by [`Order::as_str`].
    pub fn parse(name: &str) -> Option<Order> {
        match name {
            "aired" => Some(Order::Aired),
            "dvd" => Some(Order::Dvd),
            "absolute" => Some(Order::Absolute),
            _ => None,
        }
    }
}

/// Where the order of a series comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderSource {
    /// Detected from the library.
    Auto,
    /// Set by Root.
    Admin,
}

/// The order that applies to a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    /// The order to display: Root's, else that of the source with the most
    /// episodes of the series, else aired.
    pub order: Order,
    pub source: OrderSource,
    /// The order each library source numbers the series in (detected
    /// sources only; empty with an override). A source not in the map
    /// counts in `order`.
    pub per_source: HashMap<Uuid, Order>,
    /// The order is settled: Root's, a stored detection of the last day or
    /// a complete detection. `false` for the fallback after an incomplete
    /// detection (kept for [`FAILURE_TTL`] only): whoever caches what
    /// depends on the order keeps it that briefly, too.
    pub complete: bool,
}

/// The number of library episodes that hold, at their (season, episode),
/// the same TVDB id in `order_list`.
pub fn score(order_list: &[Episode], lib: &[LibraryEpisode]) -> usize {
    let ids: HashMap<(u32, u32), u64> = order_list
        .iter()
        .map(|e| ((e.season, e.number), e.id))
        .collect();
    lib.iter()
        .filter(|(s, n, tvdb)| tvdb.is_some() && ids.get(&(*s, *n)) == tvdb.as_ref())
        .count()
}

/// The order with the highest score; a tie for the top, no hit and no score
/// at all give [`Order::Aired`].
pub fn pick(scores: &[(Order, usize)]) -> Order {
    let top = scores.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let mut best = scores.iter().filter(|(_, n)| *n == top);
    match (best.next(), best.next()) {
        (Some((order, _)), None) if top > 0 => *order,
        _ => Order::Aired,
    }
}

/// A detection result as kept in memory.
#[derive(Clone)]
struct Detected {
    order: Order,
    per_source: HashMap<Uuid, Order>,
    /// Not the fallback after an incomplete detection.
    complete: bool,
}

static CACHE: Mutex<Option<HashMap<u64, (Instant, Detected)>>> = Mutex::new(None);
// The instant is when the entry expires.

fn cached(series: u64) -> Option<Detected> {
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (at, detected) = cache.as_ref()?.get(&series)?;
    (Instant::now() < *at).then(|| detected.clone())
}

fn remember(series: u64, detected: Detected, ttl: Duration) {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = cache.get_or_insert_with(HashMap::new);
    if map.len() >= MAX_CACHED {
        map.retain(|_, (at, _)| Instant::now() < *at);
        if map.len() >= MAX_CACHED {
            map.clear();
        }
    }
    map.insert(series, (Instant::now() + ttl, detected));
}

/// A running detection: its result once it is there.
type Running = tokio::sync::watch::Receiver<Option<Detected>>;

/// The detections running now, at most one per series.
static RUNNING: Mutex<Option<HashMap<u64, Running>>> = Mutex::new(None);

/// Drops the remembered detection of a series: the next [`effective`]
/// detects again (a detection still running is not waited for). Also drops
/// the series' cached `meta` and availability ([`crate::series_meta::forget`]).
pub fn forget(tvdb_series: u64) {
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = cache.as_mut() {
            map.remove(&tvdb_series);
        }
    }
    {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = running.as_mut() {
            map.remove(&tvdb_series);
        }
    }
    crate::series_meta::forget(tvdb_series);
}

/// Root's "Alle neu erkennen": every stored detection counts as outdated
/// and every remembered one is dropped, so each series is detected anew
/// the next time it is asked for (no detection is started here). The
/// stored order stays as the fallback while a series is being detected;
/// Root's fixed orders are untouched. Returns the number of series.
pub async fn redetect_all(db: &PgPool) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE tivio.series_order SET detected_at = NULL, updated_at = now()
          WHERE detected IS NOT NULL",
    )
    .execute(db)
    .await?;
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).take();
    RUNNING.lock().unwrap_or_else(|e| e.into_inner()).take();
    crate::series_meta::forget_all();
    Ok(done.rows_affected())
}

/// Sets (`Some`) or removes (`None`, automatic) Root's order of a series.
/// Also drops the stored detection: back on automatic, the series is
/// detected anew instead of reusing a detection made before Root stepped
/// in (e.g. from library metadata that has been corrected since).
pub async fn set_override(
    db: &PgPool,
    tvdb_series: u64,
    order: Option<Order>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO tivio.series_order (tvdb_series, override) VALUES ($1, $2)
         ON CONFLICT (tvdb_series)
         DO UPDATE SET override = excluded.override, detected = NULL,
                       detected_at = NULL, updated_at = now()",
    )
    .bind(tvdb_series as i64)
    .bind(order.map(Order::as_str))
    .execute(db)
    .await?;
    forget(tvdb_series);
    Ok(())
}

/// What is stored of a series.
#[derive(Default)]
struct Stored {
    fixed: Option<Order>,
    detected: Option<Order>,
    /// `detected` is younger than [`DETECTION_TTL`].
    fresh: bool,
}

async fn stored(db: &PgPool, series: u64) -> Result<Stored, sqlx::Error> {
    let row: Option<(Option<String>, Option<String>, bool)> = sqlx::query_as(
        "SELECT override, detected,
                coalesce(detected_at > now() - make_interval(secs => $2), false)
           FROM tivio.series_order WHERE tvdb_series = $1",
    )
    .bind(series as i64)
    .bind(DETECTION_TTL.as_secs_f64())
    .fetch_optional(db)
    .await?;
    let order = |name: Option<String>| name.as_deref().and_then(Order::parse);
    Ok(row.map_or_else(Stored::default, |(o, d, fresh)| Stored {
        fixed: order(o),
        detected: order(d),
        fresh,
    }))
}

/// [`effective_until`] with the usual time limit.
pub async fn effective(state: &AppState, tvdb_series: u64, imdb: Option<&str>) -> Effective {
    effective_until(state, tvdb_series, imdb, Instant::now() + DETECTION_BUDGET).await
}

fn auto(d: Detected) -> Effective {
    Effective {
        order: d.order,
        source: OrderSource::Auto,
        per_source: d.per_source,
        complete: d.complete,
    }
}

/// The fallback while nothing settled is known: the stored detection (also
/// an old one), else aired; not complete.
fn fallback(stored: Option<Order>) -> Detected {
    Detected {
        order: stored.unwrap_or(Order::Aired),
        per_source: HashMap::new(),
        complete: false,
    }
}

/// What is known of a series without detecting: Root's override, the
/// remembered detection (or the remembered fallback), the stored detection
/// of the last day; else `Err` with the stored (old) detection.
async fn settled(state: &AppState, tvdb_series: u64) -> Result<Effective, Option<Order>> {
    let stored = match stored(&state.db, tvdb_series).await {
        Ok(row) => row,
        Err(_) => {
            tracing::warn!(error = "database", "Serienreihenfolge nicht lesbar");
            Stored::default()
        }
    };
    if let Some(order) = stored.fixed {
        return Ok(Effective {
            order,
            source: OrderSource::Admin,
            per_source: HashMap::new(),
            complete: true,
        });
    }
    if let Some(d) = cached(tvdb_series) {
        return Ok(auto(d));
    }
    // A stored detection of the last day needs no new one (after a restart
    // the library indexes are cold, too).
    if let (true, Some(order)) = (stored.fresh, stored.detected) {
        return Ok(auto(Detected {
            order,
            per_source: HashMap::new(),
            complete: true,
        }));
    }
    Err(stored.detected)
}

/// The order of a series as far as it is known, without asking TVDB or a
/// library source (the stream path): see [`settled`]; else the stored
/// detection, else aired, not complete and without per-source orders.
pub async fn known(state: &AppState, tvdb_series: u64) -> Effective {
    settled(state, tvdb_series)
        .await
        .unwrap_or_else(|stored| auto(fallback(stored)))
}

/// The order of a series: Root's override, else the detection of the last
/// day, else a new detection. The detection runs in its own task (one per
/// series, see the module text); past `deadline` the caller gets the
/// fallback (the stored detection, else aired, not complete) while the
/// detection goes on. Falls back the same way when TVDB or the database
/// cannot be asked.
pub async fn effective_until(
    state: &AppState,
    tvdb_series: u64,
    imdb: Option<&str>,
    deadline: Instant,
) -> Effective {
    let stored = match settled(state, tvdb_series).await {
        Ok(known) => return known,
        Err(stored) => stored,
    };
    let mut running = start_detection(state, tvdb_series, imdb, stored);
    let done = tokio::time::timeout_at(deadline.into(), running.wait_for(Option::is_some)).await;
    match done {
        Ok(Ok(d)) => auto(d.clone().unwrap_or_else(|| fallback(stored))),
        // Too late for this caller, or the detection was dropped.
        _ => auto(fallback(stored)),
    }
}

/// The running detection of a series, else a new one.
fn start_detection(
    state: &AppState,
    series: u64,
    imdb: Option<&str>,
    stored: Option<Order>,
) -> Running {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let map = running.get_or_insert_with(HashMap::new);
    // A detection whose task is gone (its runtime ended) no longer counts.
    if let Some(rx) = map.get(&series).filter(|rx| rx.has_changed().is_ok()) {
        return rx.clone();
    }
    let (tx, rx) = tokio::sync::watch::channel(None);
    map.insert(series, rx.clone());
    let (state, imdb, mine) = (state.clone(), imdb.map(str::to_owned), rx.clone());
    tokio::spawn(async move {
        let deadline = Instant::now() + DETECTION_BUDGET;
        let found = detect(&state, series, imdb.as_deref(), deadline).await;
        // Stored only if not forgotten meanwhile (Root fixed the order or
        // asked to detect anew while this one ran on older data).
        let current = || {
            RUNNING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|map| map.get(&series))
                .is_some_and(|rx| rx.same_channel(&mine))
        };
        if let Some(d) = found.as_ref().filter(|_| current()) {
            store_detection(&state.db, series, d.order).await;
        }
        let (d, ttl) = match found {
            Some(d) => (d, DETECTION_TTL),
            // Incomplete: the stored row stays as it is.
            None => (fallback(stored), FAILURE_TTL),
        };
        {
            let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            let map = running.get_or_insert_with(HashMap::new);
            // Remembered only if not forgotten meanwhile.
            if map.get(&series).is_some_and(|rx| rx.same_channel(&mine)) {
                map.remove(&series);
                remember(series, d.clone(), ttl);
            }
        }
        let _ = tx.send(Some(d));
    });
    rx
}

/// Stores a detection, as a finished detection task does (for tests).
#[doc(hidden)]
pub async fn store_detection_for_test(db: &PgPool, series: u64, order: Order) {
    store_detection(db, series, order).await;
}

async fn store_detection(db: &PgPool, series: u64, order: Order) {
    let stored = sqlx::query(
        "INSERT INTO tivio.series_order (tvdb_series, detected, detected_at)
         VALUES ($1, $2, now())
         ON CONFLICT (tvdb_series)
         DO UPDATE SET detected = excluded.detected, detected_at = excluded.detected_at,
                       updated_at = now()
         -- A detection still running when Root fixed the order must not
         -- store its (possibly outdated) result over the cleared one.
         WHERE series_order.override IS NULL",
    )
    .bind(series as i64)
    .bind(order.as_str())
    .execute(db)
    .await;
    if stored.is_err() {
        tracing::warn!(error = "database", "Serienreihenfolge nicht gespeichert");
    }
}

/// Detects the order of a series in the library sources that answer;
/// `None` when the detection is incomplete:
///  - no TVDB access, or a TVDB list fails (also the aired list of a series
///    TVDB does not know; only a non-aired order of a series whose details
///    TVDB could not give may be missing);
///  - no usable source (none assigned, or all ignored because their
///    provider cannot be built): the detection knows nothing;
///  - some usable source failed (a result from part of the library is never
///    taken, also when nothing is stored yet).
async fn detect(
    state: &AppState,
    series: u64,
    imdb: Option<&str>,
    deadline: Instant,
) -> Option<Detected> {
    let creds = crate::addon::tvdb_credentials(state).await?;
    let mut offered_known = true;
    let orders = match state.tvdb.series_info(&creds, series, LANG, deadline).await {
        Ok(info) => [Order::Aired, Order::Dvd, Order::Absolute]
            .into_iter()
            .filter(|o| *o == Order::Aired || info.orders.iter().any(|n| n == o.as_tvdb()))
            .collect(),
        Err(TvdbError::Unreachable | TvdbError::Unauthorized) => return None,
        // Unknown details: ask for every order, a missing one scores 0.
        Err(_) => {
            offered_known = false;
            vec![Order::Aired, Order::Dvd, Order::Absolute]
        }
    };
    let mut lists: Vec<(Order, Vec<Episode>)> = Vec::new();
    for order in orders {
        match state
            .tvdb
            .series_episodes(&creds, series, order.as_tvdb(), LANG, deadline)
            .await
        {
            Ok(list) => lists.push((order, list)),
            // Only an order TVDB does not answer for (details unknown, so
            // not known to be offered) may be missing.
            Err(TvdbError::Unexpected) if !offered_known && order != Order::Aired => {}
            Err(_) => return None,
        }
    }
    let Library { answered, failed } = library_episodes(state, series, imdb).await?;
    if failed {
        return None;
    }
    let sources = answered;
    let mut per_source = HashMap::new();
    let mut biggest: Option<(usize, Order)> = None;
    for (id, lib) in sources.iter().filter(|(_, lib)| !lib.is_empty()) {
        let scores: Vec<(Order, usize)> = lists
            .iter()
            .map(|(order, list)| (*order, score(list, lib)))
            .collect();
        let order = pick(&scores);
        per_source.insert(*id, order);
        if biggest.is_none_or(|(n, _)| lib.len() > n) {
            biggest = Some((lib.len(), order));
        }
    }
    let order = biggest.map_or(Order::Aired, |(_, order)| order);
    Some(Detected {
        order,
        per_source,
        complete: true,
    })
}

/// A source that failed is not asked again for this long.
const SOURCE_FAILURE_TTL: Duration = Duration::from_secs(300);

static FAILED_SOURCES: Mutex<Option<HashMap<Uuid, Instant>>> = Mutex::new(None);

fn source_failed_recently(id: Uuid) -> bool {
    let mut map = FAILED_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    match map.get(&id) {
        Some(until) if Instant::now() < *until => true,
        Some(_) => {
            map.remove(&id);
            false
        }
        None => false,
    }
}

fn mark_source_failed(id: Uuid) {
    let mut map = FAILED_SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    if map.len() >= MAX_CACHED {
        map.retain(|_, until| Instant::now() < *until);
    }
    map.insert(id, Instant::now() + SOURCE_FAILURE_TTL);
}

/// The outcome of asking one source.
enum Read {
    Answered(Uuid, Vec<LibraryEpisode>),
    /// A request error, a timeout, or a recent failure.
    Failed,
    /// The provider cannot be built from the stored data.
    Ignored,
}

/// What the library sources of the instance gave.
struct Library {
    /// The sources that answered, sorted by id (so a tie of sizes is
    /// stable), with the episodes of the series (none: not in the library).
    answered: Vec<(Uuid, Vec<LibraryEpisode>)>,
    /// Some usable source did not answer (error, time, skipped after a failure).
    failed: bool,
}

/// The episodes of the series in every Jellyfin and Plex source of the
/// instance. A source that fails (error, or no answer within its
/// [`SOURCE_TIME_LIMIT`]) is skipped and not asked again for
/// [`SOURCE_FAILURE_TTL`]; one whose provider cannot be built is
/// ignored. `None` when the sources cannot be listed, there is no usable
/// source, or none of the usable sources answered.
async fn library_episodes(state: &AppState, series: u64, imdb: Option<&str>) -> Option<Library> {
    let assignments = crate::db::active_assignments(&state.db, &state.config.secret_key)
        .await
        .inspect_err(|_| tracing::warn!(error = "database", "Quellen nicht lesbar"))
        .ok()?;
    let mut seen = std::collections::HashSet::new();
    let wanted: Vec<_> = assignments
        .iter()
        .filter(|a| matches!(a.source.kind, SourceType::Jellyfin | SourceType::Plex))
        .filter(|a| seen.insert(a.source.id))
        .collect();
    let reads = wanted.iter().map(|a| async move {
        let source_id = a.source.id;
        // A source whose provider cannot be built (unusable stored data)
        // is ignored: it neither answered nor failed.
        let Ok(Some(provider)) = crate::addon::provider_for(state, a, state.tmdb.scoped(None))
        else {
            return Read::Ignored;
        };
        if source_failed_recently(source_id) {
            return Read::Failed;
        }
        let read = provider.series_episodes_with_tvdb(imdb, series);
        match tokio::time::timeout(SOURCE_TIME_LIMIT, read).await {
            Ok(Ok(list)) => Read::Answered(source_id, list),
            _ => {
                tracing::warn!(%source_id, "Serienreihenfolge: Quelle nicht lesbar");
                mark_source_failed(source_id);
                Read::Failed
            }
        }
    });
    let (mut answered, mut failed) = (Vec::new(), false);
    for read in futures_util::future::join_all(reads).await {
        match read {
            Read::Ignored => {}
            Read::Failed => failed = true,
            Read::Answered(id, list) => answered.push((id, list)),
        }
    }
    // No usable source, or none of them answered: nothing is known.
    if answered.is_empty() {
        return None;
    }
    answered.sort_by_key(|(id, _)| *id);
    Some(Library { answered, failed })
}
