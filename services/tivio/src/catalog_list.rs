//! The ordered title lists behind the catalog rows ([`crate::catalog`]) and
//! the collection folders ([`crate::central_collections`]), built lazily.
//!
//! A list is the included titles (folders only), then the source's titles in
//! the source's order (TMDB's pages, or a list kept at MDBList, Trakt or
//! TMDB, see [`crate::lists`]) without duplicates and without the excluded
//! ones, at most `max` titles. With filters ([`Spec::check`]) only the
//! source's titles that pass them are taken (the included ones never are
//! filtered): the list is filled up from further source titles until it
//! holds what the request needs or the source ends, at most
//! [`FILTERED_MAX_PAGES`] TMDB pages (a list source has at most
//! [`crate::lists::MAX_ITEMS`] titles anyway). It is built only as far as a
//! request needs (`skip + 100`):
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
//! extension per list at a time ([`crate::flight`]). Lists filtered by age
//! rating are dropped when Root changes a rating ([`forget_age_filtered`]).

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::AppState;
use crate::catalog::{self, PAGE_SIZE};
use crate::certifications;
use crate::home_source::{Filters, ListProvider, ReleaseStatus, Sort};
use crate::lists::{ListError, ListItem};
use crate::title_facts;
use crate::tmdb::TtlCache;
use crate::tmdb_discover::{self as discover, DiscoverQuery, Item, Kind, Source, TmdbError};

/// How long a list is used without asking TMDB.
pub(crate) const FRESH_TTL: Duration = Duration::from_secs(3 * 3600);
/// How long a list is kept to serve while TMDB fails.
pub(crate) const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long a failure (and a list with a failed lookup) is remembered.
pub(crate) const FAILURE_TTL: Duration = Duration::from_secs(60);
/// Lists kept (rows x genres asked, folders).
const CACHE_MAX: usize = 128;
/// Most TMDB pages read to fill up a filtered list (500 titles).
pub(crate) const FILTERED_MAX_PAGES: u32 = 25;
/// Titles looked up or checked at the same time.
const MAX_CONCURRENT: usize = 8;
/// Time a catalog request gives a build or extension by default (see
/// [`set_build_budget`]); a rebuild in the background gets
/// [`BACKGROUND_BUDGET`]. When it runs out, the list is kept as far as it
/// got and resumed by the next request.
const BUILD_BUDGET: Duration = Duration::from_secs(8);
const BACKGROUND_BUDGET: Duration = Duration::from_secs(60);
/// The current request budget in milliseconds (0: [`BUILD_BUDGET`]).
static BUDGET_MS: AtomicU64 = AtomicU64::new(0);
/// Bumped by [`forget_age_filtered`]: a list filtered by age rating that
/// began before is not stored.
static AGE_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Bumped by [`forget_all`]: a list that began before is not stored.
static ALL_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Longest wait for a list kept at a provider.
const LIST_WAIT: Duration = Duration::from_secs(30);
/// How long the details of a title named by a Stremio id are reused.
const ITEM_TTL: Duration = Duration::from_secs(24 * 3600);
const ITEM_CACHE_MAX: usize = 1024;

/// (list id, kind, template, parameters, 0, genre, language): the list's
/// cache key; the first part names the row or folder ([`forget`]).
pub(crate) type ListKey = (String, String, String, String, u32, String, String);

#[derive(Clone)]
struct Entry {
    metas: Arc<Vec<Value>>,
    seen_tmdb: Arc<HashSet<(Kind, u64)>>,
    seen_ids: Arc<HashSet<String>>,
    /// Where the next chunk of the source starts (titles).
    next_skip: u32,
    /// Nothing more to append (the source ended, or `max` is reached).
    done: bool,
    built: Instant,
    fresh_until: Instant,
    /// Filtered by age rating (see [`forget_age_filtered`]).
    age_filtered: bool,
    /// [`AGE_GENERATION`] when the build began.
    generation: u64,
    /// [`ALL_GENERATION`] when the build began.
    all_generation: u64,
}

static LISTS: Mutex<Option<TtlCache<ListKey, Entry>>> = Mutex::new(None);
/// Failures remembered, with whether the list is filtered by age rating.
static FAILURES: Mutex<Option<TtlCache<ListKey, bool>>> = Mutex::new(None);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The kind of a row or folder: one kind, or movies and series together
/// (each entry carries its own `type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    One(Kind),
    Mixed,
}

impl RowKind {
    /// `movie`, `series` or `mixed`; anything else is `None`.
    pub(crate) fn parse(kind: &str) -> Option<RowKind> {
        match kind {
            "movie" => Some(RowKind::One(Kind::Movie)),
            "series" => Some(RowKind::One(Kind::Series)),
            "mixed" => Some(RowKind::Mixed),
            _ => None,
        }
    }

    /// The catalog's `type` in the manifest: a mixed catalog is announced
    /// as `movie` (its entries carry their own `type`).
    pub(crate) fn catalog_type(self) -> &'static str {
        match self {
            RowKind::One(kind) => kind.as_stremio(),
            RowKind::Mixed => "movie",
        }
    }

    /// Whether a catalog request of type `kind` is answered (a mixed one
    /// under either type).
    pub(crate) fn serves(self, kind: Kind) -> bool {
        match self {
            RowKind::One(own) => own == kind,
            RowKind::Mixed => true,
        }
    }

    /// The one kind; `None` when mixed.
    pub(crate) fn only(self) -> Option<Kind> {
        match self {
            RowKind::One(kind) => Some(kind),
            RowKind::Mixed => None,
        }
    }
}

/// Where the source's titles of a list come from.
#[derive(Debug, Clone)]
pub(crate) enum Origin {
    /// TMDB's pages of `source`, at most `max_pages` of them.
    Tmdb {
        kind: Kind,
        source: Source,
        max_pages: u32,
    },
    /// A list kept at `provider`; only its titles of `kind` (`None`: all).
    List {
        provider: ListProvider,
        id: String,
        kind: Option<Kind>,
    },
}

/// What a list is made of.
pub(crate) struct Spec<'a> {
    pub origin: Origin,
    /// What every title of the source must pass ([`passes`]; `None`:
    /// nothing to check). Its `sort` and `limit` play no part here.
    pub check: Option<Filters>,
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

/// Drops every list filtered by age rating (also the last good ones) and
/// their failures: any of them may hold, or lack, a title whose rating Root
/// just set or cleared. The next request builds them anew.
pub(crate) fn forget_age_filtered() {
    // Builds under way store nothing (see `refresh`).
    AGE_GENERATION.fetch_add(1, Ordering::SeqCst);
    if let Some(cache) = locked(&LISTS).as_mut() {
        cache.retain(|_, entry| !entry.age_filtered);
    }
    if let Some(cache) = locked(&FAILURES).as_mut() {
        cache.retain(|_, age_filtered| !age_filtered);
    }
}

/// Drops every list (also the last good ones) and every failure: the
/// server's country or language changed, which the cache keys do not hold
/// (region of the cinema lists and the provider filter, release status).
/// The next request builds them anew.
pub(crate) fn forget_all() {
    // Builds under way store nothing (see `refresh`).
    ALL_GENERATION.fetch_add(1, Ordering::SeqCst);
    // The titles seen without a rating were judged in the former country.
    title_facts::forget_all_unrated();
    *locked(&LISTS) = None;
    *locked(&FAILURES) = None;
}

/// Sets the time a catalog request gives a build or extension (tests).
pub(crate) fn set_build_budget(budget: Duration) {
    let ms = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX).max(1);
    BUDGET_MS.store(ms, Ordering::SeqCst);
}

fn request_budget() -> Duration {
    match BUDGET_MS.load(Ordering::SeqCst) {
        0 => BUILD_BUDGET,
        ms => Duration::from_millis(ms),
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
    let deadline = Instant::now() + request_budget();
    let served = refresh(state, key, spec, need, now, deadline, start).await;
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
        let deadline = Instant::now() + BACKGROUND_BUDGET;
        refresh(&state, key, &owned.spec(), need, now, deadline, start).await;
    });
}

/// A [`Spec`] that owns its parts (for [`rebuild_in_background`]).
struct OwnedSpec {
    origin: Origin,
    check: Option<Filters>,
    lang: String,
    max: usize,
    include: Vec<String>,
    exclude: Vec<String>,
}

impl OwnedSpec {
    fn of(spec: &Spec<'_>) -> Self {
        OwnedSpec {
            origin: spec.origin.clone(),
            check: spec.check.clone(),
            lang: spec.lang.to_owned(),
            max: spec.max,
            include: spec.include.to_vec(),
            exclude: spec.exclude.to_vec(),
        }
    }

    fn spec(&self) -> Spec<'_> {
        Spec {
            origin: self.origin.clone(),
            check: self.check.clone(),
            lang: &self.lang,
            max: self.max,
            include: &self.include,
            exclude: &self.exclude,
        }
    }
}

/// Builds (from the start, when not fresh) or extends the list `key` up to
/// `need` titles until `deadline`, one build per list at a time, and returns
/// the list to serve: the new one, else the last one. A list filtered by
/// age rating whose build began before [`forget_age_filtered`] is served to
/// this request but not stored.
async fn refresh<F, Fut>(
    state: &AppState,
    key: ListKey,
    spec: &Spec<'_>,
    need: usize,
    now: Instant,
    deadline: Instant,
    start: F,
) -> Option<Entry>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Item>, TmdbError>>,
{
    let _flight = crate::flight::single_flight(format!("list:{key:?}")).await;
    // A failure of a build that began before `forget_all` is not kept.
    let all_generation = ALL_GENERATION.load(Ordering::SeqCst);
    // A build that may have used the default country and language (the
    // database could not be read) is served but not kept.
    let locale_failures = crate::locale::read_failures();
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
                fail(&key, spec, now, &e, all_generation);
                return stored;
            }
        },
    };
    let failed = match extend(state, spec, &mut entry, need, deadline).await {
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
        fail(&key, spec, now, e, entry.all_generation);
        return stored;
    }
    if let Some(e) = &failed {
        fail(&key, spec, now, e, entry.all_generation);
    }
    // An unfiltered TMDB list whose id lookup failed is built anew after a
    // minute (a `tmdb:<id>` may be a `tt...` soon; same titles, same order).
    // A filtered list or a list kept elsewhere is never built anew before
    // its time: an app may have paged through it, and a new build could
    // shift its titles. When incomplete (out of time, a check or lookup
    // failed) it stays fresh and the next request appends to it; the titles
    // delivered keep their places. (A failure is remembered above, the list
    // goes on once it has passed.)
    if !conclusive && !appends_only(spec) {
        entry.fresh_until = entry.fresh_until.min(now + FAILURE_TTL);
    }
    if crate::locale::read_failures() != locale_failures {
        return Some(entry);
    }
    let ttl = LAST_GOOD_TTL.saturating_sub(now.saturating_duration_since(entry.built));
    // Checked under the lock: `forget_all` and `forget_age_filtered` bump
    // their generation before they take it, so none slips in between.
    let mut lists = locked(&LISTS);
    if entry.age_filtered && entry.generation != AGE_GENERATION.load(Ordering::SeqCst) {
        return Some(entry);
    }
    if entry.all_generation != ALL_GENERATION.load(Ordering::SeqCst) {
        return Some(entry);
    }
    lists
        .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
        .insert(key, entry.clone(), ttl, now);
    drop(lists);
    Some(entry)
}

/// Remembers a failure of the list `key` for [`FAILURE_TTL`], unless
/// [`forget_all`] ran since its build began (`all_generation`): the
/// failure may belong to the former country or language.
fn fail(key: &ListKey, spec: &Spec<'_>, now: Instant, e: &TmdbError, all_generation: u64) {
    tracing::debug!(error = %e, list = %key.0, "Katalog: Liste nicht lesbar");
    let mut failures = locked(&FAILURES);
    if all_generation != ALL_GENERATION.load(Ordering::SeqCst) {
        return;
    }
    failures
        .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
        .insert(key.clone(), age_filtered(spec), FAILURE_TTL, now);
}

/// Whether a list is only ever appended to until its [`FRESH_TTL`]: one
/// with filters or kept elsewhere (see `refresh`).
fn appends_only(spec: &Spec<'_>) -> bool {
    spec.check.is_some() || matches!(spec.origin, Origin::List { .. })
}

fn age_filtered(spec: &Spec<'_>) -> bool {
    spec.check.as_ref().is_some_and(|f| f.max_rating.is_some())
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
    let generation = AGE_GENERATION.load(Ordering::SeqCst);
    let all_generation = ALL_GENERATION.load(Ordering::SeqCst);
    let included = start().await?;
    let mut entry = Entry {
        metas: Arc::new(Vec::new()),
        seen_tmdb: Arc::new(HashSet::new()),
        seen_ids: Arc::new(HashSet::new()),
        next_skip: 0,
        done: false,
        built: now,
        fresh_until: now + FRESH_TTL,
        age_filtered: age_filtered(spec),
        generation,
        all_generation,
    };
    let conclusive = append(state, spec, &mut entry, included, false).await;
    Ok((entry, conclusive))
}

/// Appends the source's titles until the list holds `need` titles, ends or
/// reaches `max` (a TMDB source also ends after its `max_pages`), or, with
/// filters, `deadline` passes (after the first chunk of this call). `Ok(false)`: an
/// id lookup or a title's check failed, or the time ran out (the list goes
/// on with the next request). `Err`: the source failed; what was appended
/// before stays, and the chunk that failed is asked again on the next
/// extension.
async fn extend(
    state: &AppState,
    spec: &Spec<'_>,
    entry: &mut Entry,
    need: usize,
    deadline: Instant,
) -> Result<bool, TmdbError> {
    let mut conclusive = true;
    let mut first = true;
    while !entry.done && entry.metas.len() < need {
        // Only filtered lists and lists kept elsewhere are cut short: an
        // unfiltered TMDB list costs what it always did, built as before.
        if appends_only(spec) && !first && Instant::now() >= deadline {
            conclusive = false;
            break;
        }
        first = false;
        if let Origin::Tmdb { max_pages, .. } = &spec.origin
            && entry.next_skip / catalog::TMDB_PAGE_SIZE >= *max_pages
        {
            entry.done = true;
            break;
        }
        let Some(Chunk {
            items: chunk,
            advance,
            complete,
        }) = source_chunk(state, spec, entry.next_skip, deadline).await?
        else {
            // The source ended.
            entry.done = true;
            break;
        };
        // At most the titles that can still fit (the excluded and included
        // ones may give way): no id lookups (and with filters no checks)
        // for titles past `max`.
        let room =
            spec.max.saturating_sub(entry.metas.len()) + spec.exclude.len() + spec.include.len();
        let Some(check) = &spec.check else {
            let new: Vec<Item> = {
                let seen = Arc::make_mut(&mut entry.seen_tmdb);
                chunk
                    .into_iter()
                    .filter(|i| seen.insert((i.kind, i.tmdb)))
                    .take(room)
                    .collect()
            };
            // Nothing new (an empty chunk, or TMDB repeating itself): the end.
            // (A chunk of a list may hold none of the row's kind and the list
            // still go on: it ends when its titles do.)
            if new.is_empty() && matches!(spec.origin, Origin::Tmdb { .. }) {
                entry.done = true;
                break;
            }
            conclusive &= append(state, spec, entry, new, true).await;
            entry.next_skip += advance;
            if !complete {
                // Out of time within a list's entries: the next request
                // goes on from the first entry not looked up.
                conclusive = false;
                break;
            }
            continue;
        };
        let mut once = HashSet::new();
        let new: Vec<Item> = chunk
            .into_iter()
            .filter(|i| {
                !entry.seen_tmdb.contains(&(i.kind, i.tmdb)) && once.insert((i.kind, i.tmdb))
            })
            .collect();
        if new.is_empty() && matches!(spec.origin, Origin::Tmdb { .. }) {
            entry.done = true;
            break;
        }
        // Checked before the id lookups: none for titles left out.
        let checked = passing(state, check, &new, room, deadline).await;
        conclusive &= checked.conclusive;
        conclusive &= append(state, spec, entry, checked.kept, true).await;
        // The titles checked are seen, taken or not; the ones not checked
        // for lack of room are left like the ones past `room` above.
        Arc::make_mut(&mut entry.seen_tmdb)
            .extend(new[..checked.checked].iter().map(|i| (i.kind, i.tmdb)));
        if !checked.complete {
            // Out of time within the chunk: the next request checks the
            // rest of it.
            conclusive = false;
            break;
        }
        entry.next_skip += advance;
        if !complete {
            conclusive = false;
            break;
        }
    }
    if entry.metas.len() >= spec.max {
        entry.done = true;
    }
    Ok(conclusive)
}

/// A chunk of the source: its titles, how far it moves the source on, and
/// whether it is whole (`false`: the time ran out within a list's entries).
struct Chunk {
    items: Vec<Item>,
    advance: u32,
    complete: bool,
}

/// The source's titles from `skip` on: a chunk of [`PAGE_SIZE`] titles
/// (TMDB's pages, or the list's entries of the row's kind); `None` past the
/// end of the source. A list kept elsewhere is waited for and looked up at
/// most until `deadline` (a catalog request's budget); its first
/// [`MAX_CONCURRENT`] entries are always looked up, so every call gets on.
async fn source_chunk(
    state: &AppState,
    spec: &Spec<'_>,
    skip: u32,
    deadline: Instant,
) -> Result<Option<Chunk>, TmdbError> {
    match &spec.origin {
        Origin::Tmdb { kind, source, .. } => {
            match catalog::fetch_items(state, *kind, source, skip, spec.lang).await {
                Ok(items) => Ok(Some(Chunk {
                    items,
                    advance: PAGE_SIZE,
                    complete: true,
                })),
                // Past the last page TMDB may answer 404: the list ends there.
                Err(TmdbError::NotFound) if skip > 0 => Ok(None),
                Err(e) => Err(e),
            }
        }
        Origin::List { provider, id, kind } => {
            let wait = deadline.min(Instant::now() + LIST_WAIT);
            let list = crate::lists::fetch(state, *provider, id, wait)
                .await
                .map_err(|e| match e {
                    ListError::NoAccess => TmdbError::Unauthorized,
                    ListError::NotFound => TmdbError::NotFound,
                    ListError::Unreachable => TmdbError::Unreachable,
                })?;
            let start = skip as usize;
            if start >= list.items.len() {
                return Ok(None);
            }
            let window: Vec<&ListItem> = list.items[start..]
                .iter()
                .take(PAGE_SIZE as usize)
                .collect();
            let (items, looked_at) =
                items_of_list(state, &window, *kind, spec.lang, deadline).await?;
            Ok(Some(Chunk {
                items,
                advance: u32::try_from(looked_at).unwrap_or(PAGE_SIZE),
                complete: looked_at == window.len(),
            }))
        }
    }
}

/// The titles of list entries of `kind` (all kinds with `None`), in order:
/// looked up at TMDB by their TMDB id, else their IMDb id (an entry TMDB
/// does not know is left out). Stops after the first [`MAX_CONCURRENT`]
/// once `deadline` has passed; returns the titles and how many of the
/// entries were dealt with (a prefix). Any other failure fails them all.
async fn items_of_list(
    state: &AppState,
    entries: &[&ListItem],
    kind: Option<Kind>,
    lang: &str,
    deadline: Instant,
) -> Result<(Vec<Item>, usize), TmdbError> {
    let now = Instant::now();
    let lookups: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(at, e)| {
            let id = match (e.tmdb, &e.imdb) {
                _ if kind.is_some_and(|k| e.kind != k) => None,
                (Some(tmdb), _) => Some(format!("tmdb:{tmdb}")),
                (None, Some(imdb)) => Some(imdb.clone()),
                (None, None) => None,
            };
            lookup(state, at, e.kind, id, lang, now)
        })
        .collect();
    let mut found = futures_util::stream::iter(lookups).buffered(MAX_CONCURRENT);
    let mut items = Vec::new();
    let mut done = 0;
    while let Some((at, item)) = found.next().await {
        items.extend(item?);
        done = at + 1;
        if done >= MAX_CONCURRENT && done < entries.len() && Instant::now() >= deadline {
            break;
        }
    }
    Ok((items, done))
}

/// The title of entry `at` ([`item_of`]); nothing for an entry left out.
async fn lookup(
    state: &AppState,
    at: usize,
    kind: Kind,
    id: Option<String>,
    lang: &str,
    now: Instant,
) -> (usize, Result<Option<Item>, TmdbError>) {
    match id {
        Some(id) => (at, item_of(state, kind, id, lang, now).await),
        None => (at, Ok(None)),
    }
}

type ItemKey = (Kind, String, String);

static ITEMS: Mutex<Option<TtlCache<ItemKey, Option<Item>>>> = Mutex::new(None);

/// The title a Stremio id (`tt...`, `tmdb:<id>`) names as a catalog entry,
/// details cached for [`ITEM_TTL`] (only answers; `None`: TMDB does not
/// know it).
pub(crate) async fn item_of(
    state: &AppState,
    kind: Kind,
    id: String,
    lang: &str,
    now: Instant,
) -> Result<Option<Item>, TmdbError> {
    let key = (kind, id, lang.to_owned());
    if let Some(item) = locked(&ITEMS).as_mut().and_then(|c| c.get(&key, now)) {
        return Ok(item);
    }
    let item = discover::item_of_stremio_id(state, kind, &key.1, lang).await?;
    locked(&ITEMS)
        .get_or_insert_with(|| TtlCache::new(ITEM_CACHE_MAX))
        .insert(key, item.clone(), ITEM_TTL, now);
    Ok(item)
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
        seen_tmdb.insert((item.kind, item.tmdb));
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        metas.push(catalog::meta_preview(item, &id));
    }
    conclusive
}

/// What [`passing`] found in a chunk.
struct Checked {
    /// The titles that passed, in order.
    kept: Vec<Item>,
    /// How many titles (from the first) were checked.
    checked: usize,
    /// `false`: the time ran out before every title was checked or `room`
    /// titles had passed.
    complete: bool,
    /// `false`: a title's check failed (it may pass later).
    conclusive: bool,
}

/// Checks `items` in order ([`passes`], several at a time) until `room` of
/// them passed or `deadline` passes (the first [`MAX_CONCURRENT`] are always
/// checked, so every call gets on).
async fn passing(
    state: &AppState,
    f: &Filters,
    items: &[Item],
    room: usize,
    deadline: Instant,
) -> Checked {
    let today = crate::central_collections::today(state);
    let checks: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(i, item)| async move {
            if i >= MAX_CONCURRENT && Instant::now() >= deadline {
                return None;
            }
            Some(passes(state, f, item, today).await)
        })
        .collect();
    let mut verdicts = futures_util::stream::iter(checks).buffered(MAX_CONCURRENT);
    let mut out = Checked {
        kept: Vec::new(),
        checked: 0,
        complete: true,
        conclusive: true,
    };
    while out.kept.len() < room
        && let Some(verdict) = verdicts.next().await
    {
        match verdict {
            None => {
                out.complete = false;
                break;
            }
            Some(Verdict::Pass) => out.kept.push(items[out.checked].clone()),
            Some(Verdict::Fail) => {}
            Some(Verdict::Unknown) => out.conclusive = false,
        }
        out.checked += 1;
    }
    out
}

/// Whether a title passes the filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Pass,
    Fail,
    /// It could not be told now (TMDB, Wikidata or the database failed):
    /// left out for now, the list is built again soon.
    Unknown,
}

/// What [`passes`] compares; `None` where not known.
struct Known {
    rating: Option<f32>,
    votes: Option<u32>,
    year: Option<u16>,
    language: Option<String>,
    genres: Option<Vec<u32>>,
}

impl Known {
    fn of_item(item: &Item) -> Known {
        Known {
            rating: item.rating,
            votes: item.votes,
            year: item.year.as_deref().and_then(|y| y.parse().ok()),
            language: item.original_language.clone(),
            genres: item.genres.clone(),
        }
    }

    /// Fills in what the item did not tell from its facts.
    fn complete(mut self, facts: &title_facts::Facts) -> Known {
        // TMDB's list answers carry 32-bit ratings: compared as such.
        self.rating = self.rating.or(facts.rating.map(|r| r as f32));
        self.votes = self.votes.or(Some(facts.votes));
        self.year = self.year.or(facts.year);
        self.language = self.language.or_else(|| facts.original_language.clone());
        self.genres = self.genres.or_else(|| Some(facts.genres.clone()));
        self
    }

    /// Whether a filter is sure to fail: a known value fails it, and with
    /// `complete` also a missing one.
    fn fails(&self, f: &Filters, complete: bool) -> bool {
        fn check<T>(value: &Option<T>, complete: bool, ok: impl FnOnce(&T) -> bool) -> bool {
            match value {
                Some(v) => !ok(v),
                None => complete,
            }
        }
        // 7.1 as a 32-bit number: a rating of 7.1 passes "at least 7.1".
        f.min_rating
            .is_some_and(|min| check(&self.rating, complete, |r| *r >= min as f32))
            || f.min_votes
                .is_some_and(|min| check(&self.votes, complete, |v| *v >= min))
            || f.year_from
                .is_some_and(|from| check(&self.year, complete, |y| *y >= from))
            || f.year_to
                .is_some_and(|to| check(&self.year, complete, |y| *y <= to))
            || f.language
                .as_ref()
                .is_some_and(|l| check(&self.language, complete, |own| own == l))
            || (!f.genres_in.is_empty()
                && check(&self.genres, complete, |g| {
                    g.iter().any(|g| f.genres_in.contains(g))
                }))
            || (!f.genres_out.is_empty()
                && check(&self.genres, complete, |g| {
                    !g.iter().any(|g| f.genres_out.contains(g))
                }))
    }
}

/// Whether a source's title passes the filters `f`: first by what TMDB's
/// answer told (poster, rating, votes, year, language, genres); then, when
/// still needed, by the title's facts ([`title_facts::facts`]: the release
/// of a movie and what the answer lacked); last by the age rating
/// ([`title_facts::rating_checked`] in the server's country, compared on
/// the country's ladder, [`certifications::allows`]). A title without a
/// known rating, with one not on the ladder, or under a limit of another
/// country than the server's never passes an age filter.
/// [`Verdict::Unknown`] when a source (or the ladder) failed.
async fn passes(state: &AppState, f: &Filters, item: &Item, today: jiff::civil::Date) -> Verdict {
    let country = crate::locale::country(state).await;
    // A limit of another country cannot be compared: nothing passes (the
    // lists are dropped when the country changes, `forget_all`).
    if f.max_rating
        .as_ref()
        .is_some_and(|max| max.country != country)
    {
        return Verdict::Fail;
    }
    if f.hide_without_poster && item.poster.is_none() {
        return Verdict::Fail;
    }
    let known = Known::of_item(item);
    if known.fails(f, false) {
        return Verdict::Fail;
    }
    let release = item.kind == Kind::Movie && f.release != ReleaseStatus::Any;
    let missing = (f.min_rating.is_some() && known.rating.is_none())
        || (f.min_votes.is_some() && known.votes.is_none())
        || ((f.year_from.is_some() || f.year_to.is_some()) && known.year.is_none())
        || (f.language.is_some() && known.language.is_none())
        || ((!f.genres_in.is_empty() || !f.genres_out.is_empty()) && known.genres.is_none());
    if release || missing {
        let facts = match title_facts::facts(state, item.kind, item.tmdb).await {
            Ok(facts) => facts,
            // A title TMDB does not know passes no filter.
            Err(TmdbError::NotFound) => return Verdict::Fail,
            Err(_) => return Verdict::Unknown,
        };
        if known.complete(&facts).fails(f, true) {
            return Verdict::Fail;
        }
        if release {
            let status = title_facts::release_status(&facts, today, &country);
            if !title_facts::release_matches(f.release, status) {
                return Verdict::Fail;
            }
        }
    }
    if let Some(max) = &f.max_rating {
        let ladder = match certifications::ladder(state, item.kind, &country).await {
            Ok(ladder) => ladder,
            // No system known for the country: nothing can pass.
            Err(TmdbError::NotFound) => return Verdict::Fail,
            Err(_) => return Verdict::Unknown,
        };
        // By TMDB id: the rating resolves the IMDb id itself (Wikidata).
        let id = format!("tmdb:{}", item.tmdb);
        match title_facts::rating_checked(state, item.kind, &id, item.tmdb, &country).await {
            Ok(Some((have, _))) => {
                if certifications::order_of(&ladder, &have).is_none() {
                    // A rating the country's ladder does not hold: never
                    // shown, and listed for Root (who can rate it).
                    note_unrated(item, Some(have));
                    return Verdict::Fail;
                }
                if certifications::allows(&ladder, &have, &max.certification) != Some(true) {
                    return Verdict::Fail;
                }
            }
            // No source has a rating: never shown, and listed for Root.
            Ok(None) => {
                note_unrated(item, None);
                return Verdict::Fail;
            }
            Err(title_facts::RatingUnknown) => return Verdict::Unknown,
        }
    }
    Verdict::Pass
}

/// Lists `item` on Root's page "Ohne Freigabe" (`found`: the rating it has
/// that is not on the country's ladder).
fn note_unrated(item: &Item, found: Option<String>) {
    title_facts::note_unrated(title_facts::Unrated {
        kind: item.kind,
        tmdb: item.tmdb,
        name: item.name.clone(),
        year: item.year.clone(),
        poster: item.poster.clone(),
        found,
    });
}

/// The filters of a row or folder whose source is a list kept elsewhere,
/// all checked per title (`None`: nothing to check).
pub(crate) fn list_check(filters: &Filters) -> Option<Filters> {
    Some(Filters {
        sort: Sort::Source,
        limit: None,
        ..filters.clone()
    })
    .filter(|f| !f.is_empty())
}

/// The filters of a row or folder whose source is TMDB's `source`: what
/// TMDB's discover query can filter goes into the query (a list such as
/// trending cannot filter anything), the rest is returned to be checked per
/// title ([`passes`]: the release and the age rating always are). `None`:
/// nothing can match
/// (the filters contradict the template's own year or language).
pub(crate) fn push_filters(kind: Kind, source: &mut Source, filters: &Filters) -> Option<Filters> {
    let mut rest = Filters {
        sort: Sort::Source,
        limit: None,
        ..filters.clone()
    };
    // Series have no release filter.
    if kind == Kind::Series {
        rest.release = ReleaseStatus::Any;
    }
    let Source::Discover(query) = source else {
        return Some(rest);
    };
    push_into(kind, query, &mut rest, filters.sort)?;
    Some(rest)
}

fn push_into(kind: Kind, query: &mut DiscoverQuery, rest: &mut Filters, sort: Sort) -> Option<()> {
    // TMDB narrows to titles with a fitting release in any country by now
    // (a cinema run that has ended counts as released, so cinema starts
    // count for every status); which country counts (the server's, else the USA,
    // else any) is checked per title. The age rating is never sent: TMDB
    // knows only its own German rating, not Root's or Wikidata's.
    if kind == Kind::Movie {
        query.release_types = match rest.release {
            ReleaseStatus::Any => Vec::new(),
            ReleaseStatus::Released | ReleaseStatus::ReleasedOrCinema => vec![2, 3, 4, 5, 6],
            ReleaseStatus::CinemaOnly => vec![2, 3],
        };
    }
    if let Some(min) = rest.min_rating.take() {
        query.min_rating = Some(min);
    }
    if let Some(min) = rest.min_votes.take() {
        query.min_votes = Some(min);
    }
    if let Some(from) = rest.year_from.take() {
        query.year_from = Some(query.year_from.map_or(from, |y| y.max(from)));
    }
    if let Some(to) = rest.year_to.take() {
        query.year_to = Some(query.year_to.map_or(to, |y| y.min(to)));
    }
    if let (Some(from), Some(to)) = (query.year_from, query.year_to)
        && from > to
    {
        return None;
    }
    if let Some(wanted) = rest.language.take() {
        match query.language.as_deref().filter(|l| !l.is_empty()) {
            Some(own) if own != wanted => return None,
            _ => query.language = Some(wanted),
        }
    }
    query.without_genres = std::mem::take(&mut rest.genres_out);
    // Wanted genres are alternatives: as such only into a query without
    // genres of its own (one wanted genre also next to them).
    if query.genres.is_empty() {
        query.genres = std::mem::take(&mut rest.genres_in);
        query.any_genre = true;
    } else if rest.genres_in.len() == 1 {
        query.genres.append(&mut rest.genres_in);
    }
    let by = match (sort, kind) {
        (Sort::Source, _) => None,
        (Sort::Popularity, _) => Some("popularity.desc"),
        (Sort::Rating, _) => Some("vote_average.desc"),
        (Sort::ReleaseDate, Kind::Movie) => Some("primary_release_date.desc"),
        (Sort::ReleaseDate, Kind::Series) => Some("first_air_date.desc"),
    };
    if let Some(by) = by {
        query.sort = by.to_owned();
    }
    Some(())
}
