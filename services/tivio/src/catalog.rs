//! The add-on's `catalog` answers over TMDB, in the central TMDB language
//! ([`crate::tmdb_discover`]): search (Stremio's `search` extra) and the
//! home-screen rows (`tivio.catalog_rows`, catalog id `tivio-row-<id>`:
//! pages of 100, optionally filtered by the `genre` extra).
//!
//! Titles are named by their IMDb id (`tt...`) where TMDB knows it, else by
//! `tmdb:<id>`. Search answers are kept for [`SEARCH_TTL`] (answers only; a
//! TMDB failure is an empty list and is not remembered, nor is an answer
//! in which an id lookup failed). Row pages are kept for [`PAGE_TTL`]; when
//! TMDB fails the last good page is served for up to [`LAST_GOOD_TTL`], else
//! the empty list. Nothing here carries a key or an add-on key.

use std::collections::HashMap;
use std::sync::Mutex;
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
/// Titles per catalog answer, and the TMDB pages (20 titles) they take.
pub(crate) const PAGE_SIZE: u32 = 100;
pub(crate) const TMDB_PAGE_SIZE: u32 = 20;
/// The first part of a row's catalog id.
pub const ROW_PREFIX: &str = "tivio-row-";
/// Longest query handed on to TMDB (characters).
const MAX_QUERY_CHARS: usize = 200;

type SearchKey = (Kind, String, String);

static SEARCHES: Mutex<Option<TtlCache<SearchKey, Value>>> = Mutex::new(None);

/// (row id, kind, template, row parameters, skip, genre, language) -> (page, when stored).
pub(crate) type PageKey = (String, String, String, String, u32, String, String);

static PAGES: Mutex<Option<TtlCache<PageKey, (Value, Instant)>>> = Mutex::new(None);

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

/// Drops the cached pages of row `id` (also the last good ones): called when
/// Root changes or deletes the row.
pub fn forget_row(id: &str) {
    if let Some(cache) = PAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        cache.retain(|key, _| key.0 != id);
    }
}

/// The manifest's catalogs: the enabled rows in `position` order (with the
/// genre names of TMDB as options when TMDB answers), the folders of the
/// active collections, then one search per type.
pub async fn manifest_catalogs(state: &AppState, lang: &str) -> Vec<Value> {
    let rows = match rows(&state.db).await {
        Ok(rows) => rows,
        Err(_) => {
            tracing::warn!(error = "database", "Katalog: Reihen nicht lesbar");
            Vec::new()
        }
    };
    let mut genre_names: HashMap<&str, Option<Vec<String>>> = HashMap::new();
    let mut catalogs = Vec::new();
    for row in rows.iter().filter(|r| r.enabled) {
        let Some(kind) = row.kind() else { continue };
        if !genre_names.contains_key(row.kind.as_str()) {
            let names = match discover::genres(state, kind, lang).await {
                Ok(genres) => Some(genres.into_iter().map(|(_, name)| name).collect()),
                Err(e) => {
                    tracing::debug!(error = %e, "Katalog: Genres nicht lesbar");
                    None
                }
            };
            genre_names.insert(kind.as_stremio(), names);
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

/// [`page`] at the time `now`. A page is reused for [`PAGE_TTL`]; when TMDB
/// fails the last good page is served for up to [`LAST_GOOD_TTL`], else
/// `{"metas": []}`. A page in which an id lookup failed is served but not
/// kept (a `tmdb:<id>` in it may be a `tt...` on the next request).
pub async fn page_at(
    state: &AppState,
    row: &CatalogRow,
    skip: u32,
    genre: Option<&str>,
    lang: &str,
    now: Instant,
) -> Value {
    // TMDB pages hold 20 titles; a skip between two of them rounds down.
    let skip = skip / TMDB_PAGE_SIZE * TMDB_PAGE_SIZE;
    // TMDB has no page past its cap: the list ends there.
    if skip / TMDB_PAGE_SIZE + 1 > discover::MAX_PAGE {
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
        skip,
        genre.map(str::to_lowercase).unwrap_or_default(),
        lang.to_owned(),
    );
    cached_page(key, now, &row.id, fetch_page(state, row, skip, genre, lang)).await
}

/// The page cache around one fetch: a page is reused for [`PAGE_TTL`]; when
/// the fetch fails the last good page is served for up to [`LAST_GOOD_TTL`],
/// else `{"metas": []}`. A page that is not conclusive is served but not
/// kept. Shared by the rows and the collection folders
/// ([`crate::central_collections`]); `name` is only for the log.
pub(crate) async fn cached_page(
    key: PageKey,
    now: Instant,
    name: &str,
    fetch: impl std::future::Future<Output = Result<(Value, bool), discover::TmdbError>>,
) -> Value {
    let stored = PAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .and_then(|c| c.get(&key, now));
    if let Some((answer, at)) = &stored
        && now.saturating_duration_since(*at) < PAGE_TTL
    {
        return answer.clone();
    }
    match fetch.await {
        Ok((answer, conclusive)) => {
            if conclusive {
                PAGES
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_or_insert_with(|| TtlCache::new(PAGE_CACHE_MAX))
                    .insert(key, (answer.clone(), now), LAST_GOOD_TTL, now);
            }
            answer
        }
        Err(e) => {
            tracing::debug!(error = %e, row = %name, "Katalog: Reihe nicht lesbar");
            stored.map_or_else(empty, |(answer, _)| answer)
        }
    }
}

/// Asks TMDB for the page; `true` when every id lookup was conclusive.
async fn fetch_page(
    state: &AppState,
    row: &CatalogRow,
    skip: u32,
    genre: Option<&str>,
    lang: &str,
) -> Result<(Value, bool), discover::TmdbError> {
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
                None => return Ok((empty(), true)),
            }
        }
    };
    let source = source_of(row, genre_id).ok_or(discover::TmdbError::NotFound)?;
    let items = fetch_items(state, kind, &source, skip, lang).await?;
    let (ids, conclusive) = discover::stremio_ids_checked(state, &items).await;
    let metas: Vec<Value> = items
        .iter()
        .zip(&ids)
        .map(|(item, id)| meta_preview(item, id))
        .collect();
    Ok((json!({ "metas": metas }), conclusive))
}

/// The (up to) [`PAGE_SIZE`] titles of `source` from `skip` on (a multiple of
/// 20), fetched as TMDB pages in parallel, without duplicates.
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
    let mut seen = std::collections::HashSet::new();
    items.retain(|item| seen.insert(item.tmdb));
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
