//! The add-on's `catalog` answers over TMDB, in the central TMDB language
//! ([`crate::tmdb_discover`]): search (Stremio's `search` extra) and the
//! home-screen rows (`tivio.catalog_rows`, catalog id `tivio-row-<id>`:
//! pages of 100, optionally filtered by the `genre` extra).
//!
//! Titles are named by their IMDb id (`tt...`) where TMDB knows it, else by
//! `tmdb:<id>`. Search answers are kept for [`SEARCH_TTL`] (answers only; a
//! TMDB failure is an empty list and is not remembered, nor is an answer
//! in which an id lookup failed).
//!
//! A row is one ordered list without duplicates of at most
//! [`MAX_ROW_TITLES`] titles (TMDB's pages in order), so a page is exactly
//! `[skip, skip + 100)` of it, empty past the end, whatever `skip` the app
//! sends. The list is kept for [`PAGE_TTL`]; when TMDB fails the last good
//! list is served for up to [`LAST_GOOD_TTL`], else the empty list, and the
//! failure is remembered for [`FAILURE_TTL`]. Concurrent requests for the
//! same list share one build ([`single_flight`]). The ids of a page are
//! looked up per page (a page in which a lookup failed is not kept).
//! Nothing here carries a key or an add-on key.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::AppState;
use crate::tmdb::TtlCache;
use crate::tmdb_discover::{self as discover, DiscoverQuery, Item, Kind, Source};

/// How long a search answer is reused.
const SEARCH_TTL: Duration = Duration::from_secs(15 * 60);
const SEARCH_CACHE_MAX: usize = 256;
/// How long a row page is reused without asking TMDB.
const PAGE_TTL: Duration = Duration::from_secs(3 * 3600);
/// How long a row page is kept to serve while TMDB fails.
const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const PAGE_CACHE_MAX: usize = 512;
/// How long a failed list build is not tried again (the last good list,
/// else the empty list, is served meanwhile).
const FAILURE_TTL: Duration = Duration::from_secs(60);
/// Titles of a whole row (25 TMDB pages).
pub const MAX_ROW_TITLES: usize = 500;
/// Row lists kept (rows x genres asked; a list holds up to 500 titles).
const LIST_CACHE_MAX: usize = 64;
/// Titles per catalog answer, and the TMDB pages (20 titles) they take.
pub(crate) const PAGE_SIZE: u32 = 100;
pub(crate) const TMDB_PAGE_SIZE: u32 = 20;
/// The first part of a row's catalog id.
pub const ROW_PREFIX: &str = "tivio-row-";
/// Longest wait of the manifest for TMDB's genre lists.
const GENRES_WAIT: Duration = Duration::from_secs(2);
/// Longest query handed on to TMDB (characters).
const MAX_QUERY_CHARS: usize = 200;

type SearchKey = (Kind, String, String);

static SEARCHES: Mutex<Option<TtlCache<SearchKey, Value>>> = Mutex::new(None);

/// (row id, kind, template, row parameters, skip, genre, language) -> (page, when stored).
pub(crate) type PageKey = (String, String, String, String, u32, String, String);

static PAGES: Mutex<Option<TtlCache<PageKey, (Value, Instant)>>> = Mutex::new(None);
/// Builds of [`PAGES`] entries that failed recently.
static PAGE_FAILURES: Mutex<Option<TtlCache<PageKey, ()>>> = Mutex::new(None);

/// A row's whole list. `stored`: kept in [`LISTS`] (its pages may be kept
/// too); `generation` tells lists apart, so a page is never taken from an
/// older list.
#[derive(Clone)]
struct RowList {
    items: Arc<Vec<Item>>,
    at: Instant,
    generation: u64,
    stored: bool,
}

/// (row id, kind, template, row parameters, 0, genre, language) -> list.
static LISTS: Mutex<Option<TtlCache<PageKey, RowList>>> = Mutex::new(None);
/// List builds that failed recently.
static LIST_FAILURES: Mutex<Option<TtlCache<PageKey, ()>>> = Mutex::new(None);
/// (list key with `skip`, generation) -> `{"metas": [...]}` of the page.
static SLICES: Mutex<Option<TtlCache<(PageKey, u64), Value>>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(1);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One build in flight per key: concurrent requests for the same list wait
/// for the first build and then read its result from the cache.
static FLIGHTS: Mutex<Option<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = Mutex::new(None);

/// Held while a build of `key` runs; see [`single_flight`].
pub(crate) struct Flight {
    key: String,
    lock: Arc<tokio::sync::Mutex<()>>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.guard.take();
        let mut flights = locked(&FLIGHTS);
        if let Some(map) = flights.as_mut()
            // Only the map and this guard hold the lock: nobody waits.
            && Arc::strong_count(&self.lock) <= 2
        {
            map.remove(&self.key);
        }
    }
}

/// Waits until no other build of `key` runs and returns the right to build
/// it. The caller looks at the cache again afterwards: the build it waited
/// for may have filled it.
pub(crate) async fn single_flight(key: String) -> Flight {
    let lock = Arc::clone(
        locked(&FLIGHTS)
            .get_or_insert_with(HashMap::new)
            .entry(key.clone())
            .or_default(),
    );
    let guard = Arc::clone(&lock).lock_owned().await;
    Flight {
        key,
        lock,
        guard: Some(guard),
    }
}

/// One catalog row (`tivio.catalog_rows`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CatalogRow {
    pub id: String,
    /// `movie` or `series`.
    pub kind: String,
    pub template: String,
    pub params: Value,
    pub name: String,
    pub position: i32,
    pub enabled: bool,
    pub builtin: bool,
}

impl CatalogRow {
    fn kind(&self) -> Option<Kind> {
        match self.kind.as_str() {
            "movie" => Some(Kind::Movie),
            "series" => Some(Kind::Series),
            _ => None,
        }
    }

    /// The row's catalog id in the manifest.
    pub fn catalog_id(&self) -> String {
        format!("{ROW_PREFIX}{}", self.id)
    }
}

/// All rows (also the disabled ones) in `position` order.
pub async fn rows(db: &PgPool) -> Result<Vec<CatalogRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, kind, template, params, name, position, enabled, builtin
           FROM tivio.catalog_rows ORDER BY position, id",
    )
    .fetch_all(db)
    .await
}

/// Drops the cached lists and pages of row `id` (also the last good ones):
/// called when Root changes or deletes the row (or a folder, see
/// [`crate::central_collections`]).
pub fn forget_row(id: &str) {
    if let Some(cache) = locked(&PAGES).as_mut() {
        cache.retain(|key, _| key.0 != id);
    }
    if let Some(cache) = locked(&PAGE_FAILURES).as_mut() {
        cache.retain(|key, _| key.0 != id);
    }
    if let Some(cache) = locked(&LISTS).as_mut() {
        cache.retain(|key, _| key.0 != id);
    }
    if let Some(cache) = locked(&LIST_FAILURES).as_mut() {
        cache.retain(|key, _| key.0 != id);
    }
    if let Some(cache) = locked(&SLICES).as_mut() {
        cache.retain(|(key, _), _| key.0 != id);
    }
}

/// The manifest's catalogs: the enabled rows in `position` order (with the
/// genre names of TMDB as options: the current ones when TMDB answers
/// within [`GENRES_WAIT`], else the last known ones, else none), the
/// folders of the active collections, then one search per type.
pub async fn manifest_catalogs(state: &AppState, lang: &str) -> Vec<Value> {
    let rows = match rows(&state.db).await {
        Ok(rows) => rows,
        Err(_) => {
            tracing::warn!(error = "database", "Katalog: Reihen nicht lesbar");
            Vec::new()
        }
    };
    // The genre options of both kinds at once, waiting at most
    // `GENRES_WAIT` (else the last known options, see
    // `discover::genre_names_within`).
    let wanted = |kind: Kind| {
        rows.iter()
            .any(|r| r.enabled && r.kind() == Some(kind) && takes_genre(&r.template))
    };
    let names_of = |kind: Kind| async move {
        if wanted(kind) {
            discover::genre_names_within(state, kind, lang, GENRES_WAIT).await
        } else {
            None
        }
    };
    let (movie, series) = tokio::join!(names_of(Kind::Movie), names_of(Kind::Series));
    let genre_names: HashMap<&str, Option<Vec<String>>> =
        HashMap::from([("movie", movie), ("series", series)]);
    let mut catalogs = Vec::new();
    for row in rows.iter().filter(|r| r.enabled) {
        if row.kind().is_none() {
            continue;
        }
        let mut extra = vec![json!({"name": "skip"})];
        if takes_genre(&row.template) {
            let mut genre = json!({"name": "genre"});
            if let Some(Some(names)) = genre_names.get(row.kind.as_str()) {
                genre["options"] = json!(names);
            }
            extra.push(genre);
        }
        catalogs.push(json!({
            "type": row.kind,
            "id": row.catalog_id(),
            "name": row.name,
            "extra": extra,
        }));
    }
    catalogs.extend(crate::central_collections::manifest_catalogs(state).await);
    for kind in ["movie", "series"] {
        catalogs.push(json!({
            "type": kind,
            "id": SEARCH_ID,
            "name": "Suche",
            "extra": [{"name": "search", "isRequired": true}],
        }));
    }
    catalogs
}

/// The TMDB source of a row, narrowed to `genre` when given. `None` for a
/// template this code does not know. A genre turns a list into a discover
/// query sorted like the list (best rated, else most popular).
fn source_of(row: &CatalogRow, genre: Option<u32>) -> Option<Source> {
    let list = match row.template.as_str() {
        "trending" => Some(Source::Trending),
        "popular" => Some(Source::Popular),
        "now_playing" => Some(Source::NowPlaying),
        "upcoming" => Some(Source::Upcoming),
        "top_rated" => Some(Source::TopRated),
        "airing_today" => Some(Source::AiringToday),
        "on_the_air" => Some(Source::OnTheAir),
        "year" | "language" | "provider" | "genre" => None,
        _ => return None,
    };
    let mut query = DiscoverQuery::default();
    if let Some(list) = list {
        let Some(genre) = genre else {
            return Some(list);
        };
        query.genres.push(genre);
        query.sort = if list == Source::TopRated {
            "vote_average.desc"
        } else {
            "popularity.desc"
        }
        .to_owned();
        return Some(Source::Discover(query));
    }
    let params = &row.params;
    let number = |name: &str| params.get(name).and_then(Value::as_u64);
    let ids = |name: &str| -> Vec<u32> {
        params
            .get(name)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_u64)
                    .filter_map(|n| u32::try_from(n).ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    query.year_from = number("year_from").and_then(|y| u16::try_from(y).ok());
    query.year_to = number("year_to").and_then(|y| u16::try_from(y).ok());
    query.language = params
        .get("language")
        .and_then(Value::as_str)
        .map(str::to_owned);
    query.providers = ids("providers");
    query.genres = ids("genres");
    query.genres.extend(genre);
    query.sort = "popularity.desc".to_owned();
    Some(Source::Discover(query))
}

/// Whether the `genre` extra applies to a row. The date-window lists (cinema,
/// upcoming, airing) would lose their window as a plain discover query, so
/// they offer no genre and ignore one.
fn takes_genre(template: &str) -> bool {
    !matches!(
        template,
        "now_playing" | "upcoming" | "airing_today" | "on_the_air"
    )
}

/// One page (100 titles, from `skip`) of a row as `{"metas": [...]}`; see
/// [`page_at`].
pub async fn page(
    state: &AppState,
    row: &CatalogRow,
    skip: u32,
    genre: Option<&str>,
    lang: &str,
) -> Value {
    page_at(state, row, skip, genre, lang, Instant::now()).await
}

/// [`page`] at the time `now`: exactly `[skip, skip + 100)` of the row's
/// list (see the module documentation), empty past its end.
pub async fn page_at(
    state: &AppState,
    row: &CatalogRow,
    skip: u32,
    genre: Option<&str>,
    lang: &str,
    now: Instant,
) -> Value {
    let skip = skip as usize;
    // Past the longest list: nothing to ask for.
    if skip >= MAX_ROW_TITLES {
        return empty();
    }
    let genre = genre
        .map(str::trim)
        .filter(|g| !g.is_empty() && takes_genre(&row.template));
    let key: PageKey = (
        row.id.clone(),
        row.kind.clone(),
        row.template.clone(),
        row.params.to_string(),
        0,
        genre.map(str::to_lowercase).unwrap_or_default(),
        lang.to_owned(),
    );
    let Some(list) = cached_list(&key, now, &row.id, || fetch_list(state, row, genre, lang)).await
    else {
        return empty();
    };
    let end = (skip + PAGE_SIZE as usize).min(list.items.len());
    let Some(slice) = list.items.get(skip..end).filter(|s| !s.is_empty()) else {
        return empty();
    };
    let mut slice_key = key;
    slice_key.4 = u32::try_from(skip).unwrap_or(u32::MAX);
    let slice_key = (slice_key, list.generation);
    if list.stored
        && let Some(page) = locked(&SLICES)
            .as_mut()
            .and_then(|c| c.get(&slice_key, now))
    {
        return page;
    }
    let (ids, conclusive) = discover::stremio_ids_checked(state, slice).await;
    let metas: Vec<Value> = slice
        .iter()
        .zip(&ids)
        .map(|(item, id)| meta_preview(item, id))
        .collect();
    let page = json!({ "metas": metas });
    // A `tmdb:<id>` of a failed lookup may be a `tt...` on the next request.
    if list.stored && conclusive {
        let ttl = LAST_GOOD_TTL.saturating_sub(now.saturating_duration_since(list.at));
        locked(&SLICES)
            .get_or_insert_with(|| TtlCache::new(LIST_CACHE_MAX * 5))
            .insert(slice_key, page.clone(), ttl, now);
    }
    page
}

/// The row's list from [`LISTS`] when fresh ([`PAGE_TTL`]); else built by
/// `build` (one build per key at a time). A failed build is remembered for
/// [`FAILURE_TTL`] and the last good list served (up to [`LAST_GOOD_TTL`]);
/// `None` when there is none. A build that is not complete (a later TMDB
/// page failed) is served but not kept.
async fn cached_list<F, Fut>(key: &PageKey, now: Instant, name: &str, build: F) -> Option<RowList>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(Vec<Item>, bool), discover::TmdbError>>,
{
    let look = || {
        let stored = locked(&LISTS).as_mut().and_then(|c| c.get(key, now));
        let fresh = stored
            .as_ref()
            .is_some_and(|l| now.saturating_duration_since(l.at) < PAGE_TTL);
        let failed = locked(&LIST_FAILURES)
            .as_mut()
            .and_then(|c| c.get(key, now))
            .is_some();
        (stored, fresh || failed)
    };
    if let (stored, true) = look() {
        return stored;
    }
    let _flight = single_flight(format!("list:{key:?}")).await;
    // The build this request waited for may have answered meanwhile.
    let (stored, settled) = look();
    if settled {
        return stored;
    }
    match build().await {
        Ok((items, complete)) => {
            let list = RowList {
                items: Arc::new(items),
                at: now,
                generation: GENERATION.fetch_add(1, Ordering::Relaxed),
                stored: complete,
            };
            if complete {
                locked(&LISTS)
                    .get_or_insert_with(|| TtlCache::new(LIST_CACHE_MAX))
                    .insert(key.clone(), list.clone(), LAST_GOOD_TTL, now);
            }
            Some(list)
        }
        Err(e) => {
            tracing::debug!(error = %e, row = %name, "Katalog: Reihe nicht lesbar");
            locked(&LIST_FAILURES)
                .get_or_insert_with(|| TtlCache::new(LIST_CACHE_MAX))
                .insert(key.clone(), (), FAILURE_TTL, now);
            stored
        }
    }
}

/// The page cache around one fetch of a whole folder list
/// ([`crate::central_collections`]): an answer is reused for [`PAGE_TTL`];
/// when the fetch fails the last good one is served for up to
/// [`LAST_GOOD_TTL`], else `{"metas": []}`, and the failure is remembered
/// for [`FAILURE_TTL`]. An answer that is not conclusive is served but not
/// kept. One fetch per key at a time; `name` is only for the log.
pub(crate) async fn cached_page<F, Fut>(key: PageKey, now: Instant, name: &str, fetch: F) -> Value
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(Value, bool), discover::TmdbError>>,
{
    let look = || {
        let stored = locked(&PAGES).as_mut().and_then(|c| c.get(&key, now));
        let fresh = stored
            .as_ref()
            .is_some_and(|(_, at)| now.saturating_duration_since(*at) < PAGE_TTL);
        let failed = locked(&PAGE_FAILURES)
            .as_mut()
            .and_then(|c| c.get(&key, now))
            .is_some();
        (stored, fresh || failed)
    };
    let last_good = |stored: Option<(Value, Instant)>| stored.map_or_else(empty, |(a, _)| a);
    if let (stored, true) = look() {
        return last_good(stored);
    }
    let _flight = single_flight(format!("page:{key:?}")).await;
    let (stored, settled) = look();
    if settled {
        return last_good(stored);
    }
    match fetch().await {
        Ok((answer, conclusive)) => {
            if conclusive {
                locked(&PAGES)
                    .get_or_insert_with(|| TtlCache::new(PAGE_CACHE_MAX))
                    .insert(key, (answer.clone(), now), LAST_GOOD_TTL, now);
            }
            answer
        }
        Err(e) => {
            tracing::debug!(error = %e, row = %name, "Katalog: Reihe nicht lesbar");
            locked(&PAGE_FAILURES)
                .get_or_insert_with(|| TtlCache::new(PAGE_CACHE_MAX))
                .insert(key, (), FAILURE_TTL, now);
            last_good(stored)
        }
    }
}

/// Asks TMDB for the row's whole list (at most [`MAX_ROW_TITLES`]); `true`
/// when it is complete (no later page failed).
async fn fetch_list(
    state: &AppState,
    row: &CatalogRow,
    genre: Option<&str>,
    lang: &str,
) -> Result<(Vec<Item>, bool), discover::TmdbError> {
    let kind = row.kind().ok_or(discover::TmdbError::NotFound)?;
    let genre_id = match genre {
        None => None,
        Some(name) => {
            let genres = discover::genres(state, kind, lang).await?;
            match genres
                .iter()
                .find(|(_, g)| g.to_lowercase() == name.to_lowercase())
            {
                Some((id, _)) => Some(*id),
                // A genre TMDB does not have: nothing matches it.
                None => return Ok((Vec::new(), true)),
            }
        }
    };
    let source = source_of(row, genre_id).ok_or(discover::TmdbError::NotFound)?;
    fetch_ordered(state, kind, &source, MAX_ROW_TITLES, lang).await
}

/// The first `max` titles of `source` in TMDB's order, without duplicates:
/// TMDB's pages a hundred titles at a time until there are enough, the
/// list ends or TMDB's page cap is reached. `true` when complete; a failure
/// of the first pages is an error, of later ones an incomplete list.
pub(crate) async fn fetch_ordered(
    state: &AppState,
    kind: Kind,
    source: &Source,
    max: usize,
    lang: &str,
) -> Result<(Vec<Item>, bool), discover::TmdbError> {
    let mut found: Vec<Item> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut skip = 0;
    let mut complete = true;
    while found.len() < max && skip / TMDB_PAGE_SIZE < discover::MAX_PAGE {
        let chunk = match fetch_items(state, kind, source, skip, lang).await {
            Ok(chunk) => chunk,
            Err(discover::TmdbError::NotFound) if skip > 0 => break,
            Err(e) if skip > 0 => {
                tracing::debug!(error = %e, "Katalog: Liste unvollständig");
                complete = false;
                break;
            }
            Err(e) => return Err(e),
        };
        let before = found.len();
        found.extend(chunk.into_iter().filter(|i| seen.insert(i.tmdb)));
        // Nothing new (an empty chunk, or TMDB repeating itself): the end.
        if found.len() == before {
            break;
        }
        skip += PAGE_SIZE;
    }
    found.truncate(max);
    Ok((found, complete))
}

/// The (up to) [`PAGE_SIZE`] titles of `source` from `skip` on (a multiple of
/// 20), fetched as TMDB pages in parallel, in order (duplicates stay: see
/// [`fetch_ordered`]).
pub(crate) async fn fetch_items(
    state: &AppState,
    kind: Kind,
    source: &Source,
    skip: u32,
    lang: &str,
) -> Result<Vec<Item>, discover::TmdbError> {
    let first = skip / TMDB_PAGE_SIZE + 1;
    let pages = futures_util::future::join_all(
        (first..(first + PAGE_SIZE / TMDB_PAGE_SIZE).min(discover::MAX_PAGE + 1))
            .map(|p| discover::list(state, kind, source, p, lang)),
    )
    .await;
    let mut items: Vec<Item> = Vec::new();
    for (i, page) in pages.into_iter().enumerate() {
        match page {
            Ok(page) => items.extend(page),
            // Past the last page TMDB may answer 404: the list ends there.
            Err(discover::TmdbError::NotFound) if i > 0 => {}
            Err(e) => return Err(e),
        }
    }
    Ok(items)
}

/// The id of the search catalog.
pub const SEARCH_ID: &str = "tivio-search";

/// Parses Stremio's extra segment `search=...&skip=...&genre=...`
/// (percent-decoded; the segment must come without `.json` and not yet
/// decoded). A part without `=` is a key with an empty value.
pub fn parse_extra(s: &str) -> HashMap<String, String> {
    form_urlencoded::parse(s.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// The first page (20) of TMDB's search for `query` as `{"metas": [...]}`.
/// A blank query, TMDB without a key and any TMDB failure give an empty
/// list.
pub async fn search(state: &AppState, kind: Kind, query: &str, lang: &str) -> Value {
    let query: String = query.trim().chars().take(MAX_QUERY_CHARS).collect();
    if query.is_empty() {
        return empty();
    }
    let cache_key = (kind, lang.to_owned(), query.to_lowercase());
    let cached = SEARCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .and_then(|c| c.get(&cache_key, Instant::now()));
    if let Some(answer) = cached {
        return answer;
    }
    let items = match discover::list(state, kind, &Source::Search(query), 1, lang).await {
        Ok(items) => items,
        Err(e) => {
            tracing::debug!(error = %e, "Katalog: Suche ohne Ergebnis");
            return empty();
        }
    };
    let (ids, conclusive) = discover::stremio_ids_checked(state, &items).await;
    let answer = json!({
        "metas": items.iter().zip(&ids).map(|(item, id)| meta_preview(item, id)).collect::<Vec<_>>(),
    });
    // An id lookup failed: a `tmdb:<id>` here may be a `tt...` on the next
    // request, so the answer is not kept.
    if !conclusive {
        return answer;
    }
    SEARCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(|| TtlCache::new(SEARCH_CACHE_MAX))
        .insert(cache_key, answer.clone(), SEARCH_TTL, Instant::now());
    answer
}

/// `{"metas": []}`.
pub fn empty() -> Value {
    json!({ "metas": [] })
}

/// One entry of a catalog; absent values are left out.
pub(crate) fn meta_preview(item: &Item, id: &str) -> Value {
    let mut meta = Map::new();
    meta.insert("id".into(), json!(id));
    meta.insert("type".into(), json!(item.kind.as_stremio()));
    meta.insert("name".into(), json!(item.name));
    if let Some(poster) = &item.poster {
        meta.insert("poster".into(), json!(poster));
    }
    if let Some(year) = &item.year {
        meta.insert("releaseInfo".into(), json!(year));
    }
    if let Some(overview) = &item.overview {
        meta.insert("description".into(), json!(overview));
    }
    Value::Object(meta)
}
