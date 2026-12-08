//! The add-on's `catalog` answers over TMDB, in the central TMDB language
//! ([`crate::tmdb_discover`]): search (Stremio's `search` extra) and the
//! home-screen rows (`tivio.catalog_rows`, catalog id `tivio-row-<id>`:
//! pages of 100, optionally filtered by the `genre` extra).
//!
//! A row's source is a TMDB template or a list kept elsewhere
//! ([`home_source::Source`]), narrowed by its filters
//! ([`home_source::Filters`]): a TMDB discover query takes what it can as
//! query parameters, the rest is checked per title (see
//! [`crate::catalog_list::push_filters`]). A row of kind `mixed` (a list
//! only) holds movies and series, each entry with its own `type`.
//!
//! Titles are named by their IMDb id (`tt...`) where TMDB knows it, else by
//! `tmdb:<id>`. Search answers are kept for [`SEARCH_TTL`] (answers only; a
//! TMDB failure is an empty list and is not remembered, nor is an answer
//! in which an id lookup failed).
//!
//! A row is one ordered list without duplicates of at most
//! [`MAX_ROW_TITLES`] titles (TMDB's pages in order), built lazily and kept
//! as described in [`crate::catalog_list`]: a page is exactly
//! `[skip, skip + 100)` of it, empty past the end, whatever `skip` the app
//! sends. [`warm_up`] builds the first page of every row and folder when
//! Root switches "Infos liefern" on (the catalogs come with it), and after
//! the server's start while it is on ([`warm_up_at_start`]).
//! Nothing here carries a key or an add-on key.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::AppState;
use crate::catalog_list::{FILTERED_MAX_PAGES, Origin, RowKind};
use crate::home_source;
use crate::tmdb::TtlCache;
use crate::tmdb_discover::{self as discover, DiscoverQuery, Item, Kind, Source};

/// How long a search answer is reused.
const SEARCH_TTL: Duration = Duration::from_secs(15 * 60);
const SEARCH_CACHE_MAX: usize = 256;
/// Titles of a whole row (25 TMDB pages).
pub const MAX_ROW_TITLES: usize = 500;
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

/// One catalog row (`tivio.catalog_rows`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CatalogRow {
    pub id: String,
    /// `movie`, `series` or `mixed` (a list's movies and series).
    pub kind: String,
    pub template: String,
    pub params: Value,
    pub name: String,
    pub position: i32,
    pub enabled: bool,
    pub builtin: bool,
    /// The stored [`home_source::Source`] as JSON (`NULL` for rows written
    /// without one); see [`CatalogRow::home_source`].
    pub source: Option<Value>,
    /// The stored [`home_source::Filters`] as JSON (`{}` = none).
    pub filters: Value,
}

impl CatalogRow {
    fn kind(&self) -> Option<RowKind> {
        RowKind::parse(&self.kind)
    }

    /// Whether the row answers a catalog request of type `kind` (a mixed
    /// row answers either).
    pub fn serves(&self, kind: Kind) -> bool {
        self.kind().is_some_and(|k| k.serves(kind))
    }

    /// The row's catalog id in the manifest.
    pub fn catalog_id(&self) -> String {
        format!("{ROW_PREFIX}{}", self.id)
    }

    /// The row's source: a list when one is stored; else the TMDB source of
    /// `template` and `params`, which stay authoritative for TMDB rows (Root's
    /// page writes them, a stored TMDB source is only their copy). An
    /// unreadable stored source is an error.
    pub fn home_source(&self) -> Result<home_source::Source, serde_json::Error> {
        let derived = || home_source::Source::of_row(&self.template, &self.params);
        match home_source::stored_source(self.source.as_ref(), derived)? {
            list @ home_source::Source::List { .. } => Ok(list),
            home_source::Source::Tmdb { .. } => Ok(derived()),
        }
    }

    /// The row's filters (`{}` = none). Unreadable stored filters are an
    /// error, never "no filters".
    pub fn home_filters(&self) -> Result<home_source::Filters, serde_json::Error> {
        home_source::stored_filters(&self.filters)
    }
}

/// All rows (also the disabled ones) in `position` order.
pub async fn rows(db: &PgPool) -> Result<Vec<CatalogRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, kind, template, params, name, position, enabled, builtin, source, filters
           FROM tivio.catalog_rows ORDER BY position, id",
    )
    .fetch_all(db)
    .await
}

/// Drops the cached list of row `id` (also the last good one): called when
/// Root changes or deletes the row (and for a folder, see
/// [`crate::central_collections`]).
pub fn forget_row(id: &str) {
    crate::catalog_list::forget(id);
}

/// Sets the time a catalog request gives a row's or folder's build (8 s by
/// default). For tests.
#[doc(hidden)]
pub fn set_build_budget(budget: Duration) {
    crate::catalog_list::set_build_budget(budget);
}

/// Drops the cached lists (also the last good ones) of every row and folder
/// filtered by age rating: called when Root sets or clears a title's rating,
/// which may move it into or out of any of them.
pub fn forget_age_filtered() {
    crate::catalog_list::forget_age_filtered();
}

/// Drops the cached lists (also the last good ones) of every row and
/// folder: called when Root changes the server's country or language
/// ([`crate::locale`]).
pub fn forget_all_lists() {
    crate::catalog_list::forget_all();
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
            .any(|r| r.enabled && r.kind() == Some(RowKind::One(kind)) && takes_genre(&r.template))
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
        let Some(kind) = row.kind() else {
            continue;
        };
        let mut extra = vec![json!({"name": "skip"})];
        if kind.only().is_some() && takes_genre(&row.template) {
            let mut genre = json!({"name": "genre"});
            if let Some(Some(names)) = genre_names.get(row.kind.as_str()) {
                genre["options"] = json!(names);
            }
            extra.push(genre);
        }
        catalogs.push(json!({
            "type": kind.catalog_type(),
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
        // A list row: not built from TMDB here.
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
/// they offer no genre and ignore one; a list row (template `list`) offers
/// none either.
fn takes_genre(template: &str) -> bool {
    !matches!(
        template,
        "now_playing" | "upcoming" | "airing_today" | "on_the_air" | "list"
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
/// list (see [`crate::catalog_list`]), empty past its end. A genre that is
/// not one of TMDB's (or while no genre list is known) gives the empty list
/// without asking for titles and without a cache entry; so do filters no
/// title can pass and a source or filters that cannot be read.
pub async fn page_at(
    state: &AppState,
    row: &CatalogRow,
    skip: u32,
    genre: Option<&str>,
    lang: &str,
    now: Instant,
) -> Value {
    let skip = skip as usize;
    let Some(row_kind) = row.kind() else {
        return empty();
    };
    // Past the longest list: nothing to ask for.
    if skip >= MAX_ROW_TITLES {
        return empty();
    }
    let (source, filters) = match (row.home_source(), row.home_filters()) {
        (Ok(source), Ok(filters)) => (source, filters),
        _ => {
            tracing::warn!(row = %row.id, "Katalog: Quelle oder Filter der Reihe nicht lesbar");
            return empty();
        }
    };
    let max = filters
        .limit
        .map_or(MAX_ROW_TITLES, |l| (l as usize).min(MAX_ROW_TITLES));
    if let home_source::Source::List { provider, id, .. } = &source {
        let key: crate::catalog_list::ListKey = (
            row.id.clone(),
            row.kind.clone(),
            row.template.clone(),
            json!([source.to_json(), filters.to_json()]).to_string(),
            0,
            String::new(),
            lang.to_owned(),
        );
        let spec = crate::catalog_list::Spec {
            origin: Origin::List {
                provider: *provider,
                id: id.clone(),
                kind: row_kind.only(),
            },
            check: crate::catalog_list::list_check(&filters),
            lang,
            max,
            include: &[],
            exclude: &[],
        };
        return crate::catalog_list::page(state, key, &spec, skip, now, || async {
            Ok(Vec::new())
        })
        .await;
    }
    // A TMDB source names one kind.
    let RowKind::One(kind) = row_kind else {
        return empty();
    };
    let genre = genre
        .map(str::trim)
        .filter(|g| !g.is_empty() && takes_genre(&row.template));
    let genre_id = match genre {
        None => None,
        Some(name) => {
            let Some(genres) = discover::known_genres(state, kind, lang).await else {
                return empty();
            };
            match genres
                .iter()
                .find(|(_, g)| g.to_lowercase() == name.to_lowercase())
            {
                Some((id, _)) => Some(*id),
                // A genre TMDB does not have: nothing matches it.
                None => return empty(),
            }
        }
    };
    let Some(mut source) = source_of(row, genre_id) else {
        return empty();
    };
    let (check, max_pages, params) = if filters.is_empty() {
        (None, discover::MAX_PAGE, row.params.to_string())
    } else {
        let Some(rest) = crate::catalog_list::push_filters(kind, &mut source, &filters) else {
            // The filters contradict the template: nothing matches.
            return empty();
        };
        (
            Some(rest).filter(|r| !r.is_empty()),
            FILTERED_MAX_PAGES,
            json!([row.params, filters.to_json()]).to_string(),
        )
    };
    let key: crate::catalog_list::ListKey = (
        row.id.clone(),
        row.kind.clone(),
        row.template.clone(),
        params,
        0,
        genre_id.map(|g| g.to_string()).unwrap_or_default(),
        lang.to_owned(),
    );
    let spec = crate::catalog_list::Spec {
        origin: Origin::Tmdb {
            kind,
            source,
            max_pages,
        },
        check,
        lang,
        max,
        include: &[],
        exclude: &[],
    };
    crate::catalog_list::page(state, key, &spec, skip, now, || async { Ok(Vec::new()) }).await
}

/// [`warm_up`] after the server's start, when the catalogs are served
/// ("Infos liefern" on): the caches are in memory and start empty. Returns
/// whether it ran.
pub async fn warm_up_at_start(state: AppState) -> bool {
    let on =
        crate::tivio_settings::enabled(&state.db, crate::tivio_settings::SERVE_SERIES_META).await;
    if on {
        tracing::info!("Katalog: erste Seiten werden nach dem Start vorbereitet");
        warm_up(state).await;
    }
    on
}

/// Builds the first page of every enabled row and of every folder of the
/// active collections, one after the other (paced by the TMDB client), so
/// the first home screen after Root switches "Infos liefern" on (or after the
/// server's start, [`warm_up_at_start`]) is ready.
pub async fn warm_up(state: AppState) {
    let lang = discover::central_language(&state).await;
    let rows = match rows(&state.db).await {
        Ok(rows) => rows,
        Err(_) => {
            tracing::warn!(error = "database", "Katalog: Reihen nicht lesbar");
            Vec::new()
        }
    };
    let started = Instant::now();
    let mut lists = 0_u32;
    for row in rows.iter().filter(|r| r.enabled) {
        page(&state, row, 0, None, &lang).await;
        lists += 1;
    }
    lists += crate::central_collections::warm_up(&state, &lang).await;
    tracing::info!(
        lists,
        seconds = started.elapsed().as_secs(),
        "Katalog: erste Seiten vorbereitet"
    );
}

/// The (up to) [`PAGE_SIZE`] titles of `source` from `skip` on (a multiple of
/// 20), fetched as TMDB pages in parallel, in order (duplicates stay: see
/// [`crate::catalog_list`]).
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
    // Someone is typing: the interactive lane, not behind catalog builds.
    let lane = crate::tmdb::Lane::Interactive;
    let items = match discover::list_in(state, lane, kind, &Source::Search(query), 1, lang).await {
        Ok(items) => items,
        Err(e) => {
            tracing::debug!(error = %e, "Katalog: Suche ohne Ergebnis");
            return empty();
        }
    };
    let (ids, conclusive) = discover::stremio_ids_checked_in(state, lane, &items).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn row(template: &str) -> CatalogRow {
        CatalogRow {
            id: "r".to_owned(),
            kind: "movie".to_owned(),
            template: template.to_owned(),
            params: json!({}),
            name: "R".to_owned(),
            position: 1,
            enabled: true,
            builtin: false,
            source: None,
            filters: json!({}),
        }
    }

    #[test]
    fn a_list_row_offers_no_genre_and_no_tmdb_source() {
        assert!(!takes_genre("list"));
        assert!(takes_genre("popular"));
        assert_eq!(source_of(&row("list"), None), None);
        assert_eq!(source_of(&row("list"), Some(28)), None);
        assert_eq!(source_of(&row("popular"), None), Some(Source::Popular));
    }
}
