//! The ordered title lists behind the catalog rows ([`crate::catalog`]) and
//! the collection folders ([`crate::central_collections`]), built lazily.
//!
//! A list is the included titles (folders only), then the source's titles in
//! TMDB's order without duplicates and without the excluded ones, at most
//! `max` titles. It is built only as far as a request needs (`skip + 100`):
//! the first page of a cold list costs one chunk of five TMDB pages and its
//! id lookups. Later requests extend it by appending only, so a title never
//! moves and every page is exactly `[skip, skip + 100)` of the same list.
//!
//! A list is fresh for [`FRESH_TTL`] after its build started, then rebuilt
//! from the start on the next request: in the background, while that
//! request and the ones meanwhile get the stale list at once (one rebuild
//! per list). When TMDB fails, the last list is
//! served (for up to [`LAST_GOOD_TTL`]) and the failure is remembered for
//! [`FAILURE_TTL`] (no request asks TMDB again meanwhile; a list cut short
//! by the failure is served as far as it got). A list with a failed id
//! lookup (a `tmdb:<id>` that may be a `tt...` later) is fresh for
//! [`FAILURE_TTL`] only. One build or
//! extension per list at a time ([`crate::flight`]).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::AppState;
use crate::catalog::{self, PAGE_SIZE};
use crate::tmdb::TtlCache;
use crate::tmdb_discover::{self as discover, Item, Kind, Source, TmdbError};

/// How long a list is used without asking TMDB.
pub(crate) const FRESH_TTL: Duration = Duration::from_secs(3 * 3600);
/// How long a list is kept to serve while TMDB fails.
pub(crate) const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long a failure (and a list with a failed lookup) is remembered.
pub(crate) const FAILURE_TTL: Duration = Duration::from_secs(60);
/// Lists kept (rows x genres asked, folders).
const CACHE_MAX: usize = 128;

/// (list id, kind, template, parameters, 0, genre, language): the list's
/// cache key; the first part names the row or folder ([`forget`]).
pub(crate) type ListKey = (String, String, String, String, u32, String, String);

#[derive(Clone)]
struct Entry {
    metas: Arc<Vec<Value>>,
    seen_tmdb: Arc<HashSet<u64>>,
    seen_ids: Arc<HashSet<String>>,
    /// Where the next chunk of the source starts (titles).
    next_skip: u32,
    /// Nothing more to append (the source ended, or `max` is reached).
    done: bool,
    built: Instant,
    fresh_until: Instant,
}

static LISTS: Mutex<Option<TtlCache<ListKey, Entry>>> = Mutex::new(None);
static FAILURES: Mutex<Option<TtlCache<ListKey, ()>>> = Mutex::new(None);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a list is made of.
pub(crate) struct Spec<'a> {
    pub kind: Kind,
    pub source: Source,
    pub lang: &'a str,
    /// Longest list.
    pub max: usize,
    /// Stremio ids listed first (their titles come from the `start` of
    /// [`page`]); the source's titles with these ids give way.
    pub include: &'a [String],
    /// Stremio ids left out of the source's titles.
    pub exclude: &'a [String],
}

/// Drops the lists (also the last good ones) and failures of `id`.
pub(crate) fn forget(id: &str) {
    if let Some(cache) = locked(&LISTS).as_mut() {
        cache.retain(|key, _| key.0 != id);
    }
    if let Some(cache) = locked(&FAILURES).as_mut() {
        cache.retain(|key, _| key.0 != id);
    }
}

fn slice(entry: Option<&Entry>, skip: usize) -> Value {
    let metas: Vec<Value> = entry
        .map(|e| {
            e.metas
                .iter()
                .skip(skip)
                .take(PAGE_SIZE as usize)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    json!({ "metas": metas })
}

/// One page (`[skip, skip + 100)`) of the list `key` as `{"metas": [...]}`
/// at the time `now`. `start` gives the included titles when the list is
/// (re)built; its failure fails the build. Never an error: a failure gives
/// the last list, else the empty one.
///
/// A list past its [`FRESH_TTL`] that holds the page is served at once and
/// rebuilt in the background ([`rebuild_in_background`]); a request waits
/// only for a list that does not hold its page yet (cold, too short, or
/// rebuilt early after a failed id lookup).
pub(crate) async fn page<F, Fut>(
    state: &AppState,
    key: ListKey,
    spec: &Spec<'_>,
    skip: usize,
    now: Instant,
    start: F,
) -> Value
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Vec<Item>, TmdbError>> + Send + 'static,
{
    if skip >= spec.max {
        return catalog::empty();
    }
    let need = (skip + PAGE_SIZE as usize).min(spec.max);
    let (stored, _, settled) = look(&key, need, now);
    if settled {
        return slice(stored.as_ref(), skip);
    }
    if let Some(old) = &stored
        && now.saturating_duration_since(old.built) >= FRESH_TTL
        && (old.done || old.metas.len() >= need)
    {
        rebuild_in_background(state, &key, spec, need, now, start);
        return slice(stored.as_ref(), skip);
    }
    let served = refresh(state, key, spec, need, now, start).await;
    slice(served.as_ref(), skip)
}

/// The stored list of `key` at `now`, the same if still fresh, and whether
/// it answers a request needing `need` titles without TMDB (fresh and long
/// enough, or a failure remembered).
fn look(key: &ListKey, need: usize, now: Instant) -> (Option<Entry>, Option<Entry>, bool) {
    let stored = locked(&LISTS).as_mut().and_then(|c| c.get(key, now));
    let fresh = stored.as_ref().filter(|e| now < e.fresh_until);
    let enough = fresh.is_some_and(|e| e.done || e.metas.len() >= need);
    let failed = locked(&FAILURES)
        .as_mut()
        .and_then(|c| c.get(key, now))
        .is_some();
    let fresh = fresh.cloned();
    (stored, fresh, enough || failed)
}

/// Lists being rebuilt in the background now (one task per list).
static REBUILDING: Mutex<Option<HashSet<ListKey>>> = Mutex::new(None);

/// Removes its list from [`REBUILDING`] when the task ends (also when it is
/// cancelled).
struct Rebuilding(ListKey);

impl Drop for Rebuilding {
    fn drop(&mut self) {
        if let Some(set) = locked(&REBUILDING).as_mut() {
            set.remove(&self.0);
        }
    }
}

/// Rebuilds the list `key` up to `need` titles in a task of its own,
/// unless one already does; the requests meanwhile get the stale list.
fn rebuild_in_background<F, Fut>(
    state: &AppState,
    key: &ListKey,
    spec: &Spec<'_>,
    need: usize,
    now: Instant,
    start: F,
) where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Vec<Item>, TmdbError>> + Send + 'static,
{
    if !locked(&REBUILDING)
        .get_or_insert_with(HashSet::new)
        .insert(key.clone())
    {
        return;
    }
    let claim = Rebuilding(key.clone());
    let state = state.clone();
    let key = key.clone();
    let owned = OwnedSpec::of(spec);
    tokio::spawn(async move {
        let _claim = claim;
        refresh(&state, key, &owned.spec(), need, now, start).await;
    });
}

/// A [`Spec`] that owns its parts (for [`rebuild_in_background`]).
struct OwnedSpec {
    kind: Kind,
    source: Source,
    lang: String,
    max: usize,
    include: Vec<String>,
    exclude: Vec<String>,
}

impl OwnedSpec {
    fn of(spec: &Spec<'_>) -> Self {
        OwnedSpec {
            kind: spec.kind,
            source: spec.source.clone(),
            lang: spec.lang.to_owned(),
            max: spec.max,
            include: spec.include.to_vec(),
            exclude: spec.exclude.to_vec(),
        }
    }

    fn spec(&self) -> Spec<'_> {
        Spec {
            kind: self.kind,
            source: self.source.clone(),
            lang: &self.lang,
            max: self.max,
            include: &self.include,
            exclude: &self.exclude,
        }
    }
}

/// Builds (from the start, when not fresh) or extends the list `key` up to
/// `need` titles, one build per list at a time, and returns the list to
/// serve: the new one, else the last one.
async fn refresh<F, Fut>(
    state: &AppState,
    key: ListKey,
    spec: &Spec<'_>,
    need: usize,
    now: Instant,
    start: F,
) -> Option<Entry>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Item>, TmdbError>>,
{
    let _flight = crate::flight::single_flight(format!("list:{key:?}")).await;
    // The build this request waited for may have answered meanwhile.
    let (stored, fresh, settled) = look(&key, need, now);
    if settled {
        return stored;
    }
    let (mut entry, mut conclusive) = match fresh {
        Some(entry) => (entry, true),
        None => match begin(state, spec, now, start).await {
            Ok(begun) => begun,
            Err(e) => {
                fail(&key, now, &e);
                return stored;
            }
        },
    };
    let failed = match extend(state, spec, &mut entry, need).await {
        Ok(lookups) => {
            conclusive &= lookups;
            None
        }
        Err(e) => Some(e),
    };
    // A new list that brought nothing: the last one (if any) stays.
    let is_new = stored.as_ref().is_none_or(|s| s.built != entry.built);
    if let Some(e) = &failed
        && is_new
        && entry.metas.is_empty()
    {
        fail(&key, now, e);
        return stored;
    }
    if let Some(e) = &failed {
        fail(&key, now, e);
    }
    // A `tmdb:<id>` of a failed lookup may be a `tt...` soon: rebuilt
    // after a minute. (A failure is remembered above; the list as far as it
    // got stays fresh, and is extended once the failure has passed.)
    if !conclusive {
        entry.fresh_until = entry.fresh_until.min(now + FAILURE_TTL);
    }
    let ttl = LAST_GOOD_TTL.saturating_sub(now.saturating_duration_since(entry.built));
    locked(&LISTS)
        .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
        .insert(key, entry.clone(), ttl, now);
    Some(entry)
}

fn fail(key: &ListKey, now: Instant, e: &TmdbError) {
    tracing::debug!(error = %e, list = %key.0, "Katalog: Liste nicht lesbar");
    locked(&FAILURES)
        .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
        .insert(key.clone(), (), FAILURE_TTL, now);
}

/// A new list with the included titles; `true` when their ids are sure.
async fn begin<F, Fut>(
    state: &AppState,
    spec: &Spec<'_>,
    now: Instant,
    start: F,
) -> Result<(Entry, bool), TmdbError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Item>, TmdbError>>,
{
    let included = start().await?;
    let mut entry = Entry {
        metas: Arc::new(Vec::new()),
        seen_tmdb: Arc::new(HashSet::new()),
        seen_ids: Arc::new(HashSet::new()),
        next_skip: 0,
        done: false,
        built: now,
        fresh_until: now + FRESH_TTL,
    };
    let conclusive = append(state, spec, &mut entry, included, false).await;
    Ok((entry, conclusive))
}

/// Appends the source's titles until the list holds `need` titles, ends or
/// reaches `max`. `Ok(false)`: an id lookup failed. `Err`: TMDB failed;
/// what was appended before stays.
async fn extend(
    state: &AppState,
    spec: &Spec<'_>,
    entry: &mut Entry,
    need: usize,
) -> Result<bool, TmdbError> {
    let mut conclusive = true;
    while !entry.done && entry.metas.len() < need {
        if entry.next_skip / catalog::TMDB_PAGE_SIZE >= discover::MAX_PAGE {
            entry.done = true;
            break;
        }
        let chunk =
            match catalog::fetch_items(state, spec.kind, &spec.source, entry.next_skip, spec.lang)
                .await
            {
                Ok(chunk) => chunk,
                // Past the last page TMDB may answer 404: the list ends there.
                Err(TmdbError::NotFound) if entry.next_skip > 0 => {
                    entry.done = true;
                    break;
                }
                Err(e) => return Err(e),
            };
        entry.next_skip += PAGE_SIZE;
        // At most the titles that can still fit (the excluded and included
        // ones may give way): no id lookups for titles past `max`.
        let room =
            spec.max.saturating_sub(entry.metas.len()) + spec.exclude.len() + spec.include.len();
        let new: Vec<Item> = {
            let seen = Arc::make_mut(&mut entry.seen_tmdb);
            chunk
                .into_iter()
                .filter(|i| seen.insert(i.tmdb))
                .take(room)
                .collect()
        };
        // Nothing new (an empty chunk, or TMDB repeating itself): the end.
        if new.is_empty() {
            entry.done = true;
            break;
        }
        conclusive &= append(state, spec, entry, new, true).await;
    }
    if entry.metas.len() >= spec.max {
        entry.done = true;
    }
    Ok(conclusive)
}

/// Looks up the ids of `items` and appends the ones that belong in the list
/// (for the source's titles: not excluded, not included, not there yet).
/// `false` when an id lookup failed.
async fn append(
    state: &AppState,
    spec: &Spec<'_>,
    entry: &mut Entry,
    items: Vec<Item>,
    from_source: bool,
) -> bool {
    let (ids, conclusive) = discover::stremio_ids_checked(state, &items).await;
    let listed = |id: &str| spec.include.iter().any(|i| i == id);
    let excluded = |id: &str| spec.exclude.iter().any(|e| e == id);
    let seen_ids = Arc::make_mut(&mut entry.seen_ids);
    let seen_tmdb = Arc::make_mut(&mut entry.seen_tmdb);
    let metas = Arc::make_mut(&mut entry.metas);
    for (item, id) in items.iter().zip(ids) {
        if metas.len() >= spec.max {
            break;
        }
        let by_tmdb = format!("tmdb:{}", item.tmdb);
        if from_source && (excluded(&id) || excluded(&by_tmdb) || listed(&id) || listed(&by_tmdb)) {
            continue;
        }
        seen_tmdb.insert(item.tmdb);
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        metas.push(catalog::meta_preview(item, &id));
    }
    conclusive
}
