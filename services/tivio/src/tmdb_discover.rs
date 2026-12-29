//! TMDB "discover" client for the catalogs Tivio delivers itself: lists
//! (trending, popular, ...), the free discover query, search, genres and
//! keywords, and the mapping of a TMDB id to the IMDb id the apps use as the
//! title's id.
//!
//! The requests use the instance-wide TMDB key (Root's standard key, else
//! `TMDB_API_KEY`), not a profile's. The key is part of the request URL, so
//! errors never carry it (see [`crate::tmdb`]). A rejected key (401/403) is
//! never remembered.
//!
//! The mapping TMDB id -> IMDb id (and TVDB id of a series) is kept in
//! `tivio.tmdb_ids` (migration 31): a title without IMDb id is asked again
//! after [`RECHECK_AFTER_DAYS`] days. Genre and provider lists are cached
//! for a day, a failure to get one for two minutes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;

use crate::AppState;
use crate::tmdb::{Failure, Lane, TtlCache};

pub(crate) const POSTER_BASE: &str = "https://image.tmdb.org/t/p/w500";
pub(crate) const BACKGROUND_BASE: &str = "https://image.tmdb.org/t/p/w1280";
/// TMDB answers pages up to 500.
pub(crate) const MAX_PAGE: u32 = 500;
/// Concurrent `external_ids` requests of [`stremio_ids`].
const MAX_CONCURRENT: usize = 8;
const GENRES_TTL: Duration = Duration::from_secs(24 * 3600);
/// How long a failed genre or provider list is not asked again.
const FAILURE_TTL: Duration = Duration::from_secs(120);
/// A title TMDB has no IMDb id for is asked again after this many days.
const RECHECK_AFTER_DAYS: i32 = 30;
/// Longest overview and title kept (characters).
const MAX_TEXT_CHARS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Movie,
    Series,
}

impl Kind {
    /// The type in the add-on protocol.
    pub fn as_stremio(self) -> &'static str {
        match self {
            Kind::Movie => "movie",
            Kind::Series => "series",
        }
    }

    /// The path segment at TMDB.
    pub fn tmdb_path(self) -> &'static str {
        match self {
            Kind::Movie => "movie",
            Kind::Series => "tv",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub tmdb: u64,
    pub kind: Kind,
    pub name: String,
    /// Full image URL (width 500).
    pub poster: Option<String>,
    /// Full image URL (width 1280).
    pub background: Option<String>,
    /// Four-digit year of the release or first air date.
    pub year: Option<String>,
    pub overview: Option<String>,
    pub rating: Option<f32>,
    /// TMDB's vote count, when the answer had one.
    pub votes: Option<u32>,
    /// TMDB genre ids, when the answer had them.
    pub genres: Option<Vec<u32>>,
    /// Original language (ISO 639-1, lower case), when the answer had one.
    pub original_language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiscoverQuery {
    /// TMDB genre ids, all of them (any of them with [`Self::any_genre`]).
    pub genres: Vec<u32>,
    pub keywords: Vec<u64>,
    pub year_from: Option<u16>,
    pub year_to: Option<u16>,
    /// Original language (ISO 639-1).
    pub language: Option<String>,
    /// Streaming providers (TMDB provider ids), any of them.
    pub providers: Vec<u32>,
    /// TMDB's `sort_by`, e.g. `popularity.desc`; empty = TMDB's default.
    pub sort: String,
    /// `genres` are alternatives (`with_genres` joined by `|`).
    pub any_genre: bool,
    /// TMDB genre ids none of which a title may have (`without_genres`).
    pub without_genres: Vec<u32>,
    /// Movies only: a release of one of these TMDB release types in any
    /// country on or before today (`with_release_type`, `release_date.lte`;
    /// the primary release on or before today too). Which country counts is
    /// decided per title (see [`crate::title_facts::release_status`]).
    pub release_types: Vec<u8>,
    /// Lowest TMDB rating (`vote_average.gte`).
    pub min_rating: Option<f64>,
    /// Fewest TMDB votes (`vote_count.gte`).
    pub min_votes: Option<u32>,
}

/// A list of titles. `NowPlaying` and `Upcoming` exist for movies only,
/// `AiringToday` and `OnTheAir` for series only: [`list`] answers
/// [`TmdbError::NotFound`] for the other pairs without asking TMDB.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Trending,
    Popular,
    NowPlaying,
    Upcoming,
    TopRated,
    AiringToday,
    OnTheAir,
    Discover(DiscoverQuery),
    Search(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmdbError {
    /// Neither Root's standard key nor `TMDB_API_KEY`.
    NoKey,
    /// TMDB does not accept the key (401/403).
    Unauthorized,
    /// Unreachable, another error status or an unreadable answer.
    Unreachable,
    NotFound,
}

impl std::fmt::Display for TmdbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TmdbError::NoKey => "kein TMDB-Schlüssel",
            TmdbError::Unauthorized => "TMDB-Schlüssel nicht akzeptiert",
            TmdbError::Unreachable => "TMDB nicht erreichbar",
            TmdbError::NotFound => "bei TMDB nicht gefunden",
        })
    }
}

impl std::error::Error for TmdbError {}

impl From<Failure> for TmdbError {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Unauthorized => TmdbError::Unauthorized,
            Failure::Failed => TmdbError::Unreachable,
        }
    }
}

/// Root's TMDB language standard (`tmdb_language`), else the server's
/// content language ([`crate::locale::content_language`], `de-DE` by
/// default).
pub async fn central_language(state: &AppState) -> String {
    let value: Result<Option<serde_json::Value>, sqlx::Error> = sqlx::query_scalar(
        "SELECT value FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'",
    )
    .fetch_optional(&state.db)
    .await;
    let value = value.unwrap_or_else(|_| {
        tracing::warn!(error = "database", "TMDB-Sprache nicht lesbar");
        None
    });
    let standard = value
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.len() <= 10)
        .map(str::to_owned);
    match standard {
        Some(language) => language,
        None => crate::locale::content_language(state).await,
    }
}

/// The key of the instance-wide lookups: Root's standard key, else
/// `TMDB_API_KEY`. [`TmdbError::NoKey`] only when there is neither; when
/// Root's key cannot be read (the database) and there is no `TMDB_API_KEY`,
/// [`TmdbError::Unreachable`]: a key may well be stored.
pub(crate) async fn api_key(state: &AppState) -> Result<String, TmdbError> {
    let (central, unreadable) =
        match crate::integrations::store::tmdb_key(&state.db, &state.config.secret_key).await {
            Ok(key) => (key, false),
            Err(_) => {
                tracing::warn!(error = "database", "TMDB-Standardschlüssel nicht lesbar");
                (None, true)
            }
        };
    let key = [central.as_deref(), state.tmdb.fallback_key()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|k| !k.is_empty())
        .map(str::to_owned);
    match key {
        Some(key) => Ok(key),
        None if unreadable => Err(TmdbError::Unreachable),
        None => Err(TmdbError::NoKey),
    }
}

// --- Lists --------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct Page {
    results: Vec<Raw>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Raw {
    id: u64,
    title: Option<String>,
    name: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    overview: Option<String>,
    vote_average: Option<f32>,
    vote_count: Option<u32>,
    /// In lists and search answers.
    genre_ids: Option<Vec<u32>>,
    /// In a title's details.
    genres: Option<Vec<RawGenre>>,
    original_language: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawGenre {
    id: u32,
}

pub(crate) fn clean(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim().chars().take(MAX_TEXT_CHARS).collect::<String>())
        .filter(|t| !t.is_empty())
}

pub(crate) fn image(base: &str, path: Option<String>) -> Option<String> {
    path.filter(|p| p.starts_with('/') && !p.contains(['?', '#', ' ']))
        .map(|p| format!("{base}{p}"))
}

pub(crate) fn year_of(date: Option<&str>) -> Option<String> {
    let year = date?.get(..4)?;
    year.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| year.to_owned())
}

impl Raw {
    fn into_item(self, kind: Kind) -> Option<Item> {
        let name = clean(match kind {
            Kind::Movie => self.title.or(self.name),
            Kind::Series => self.name.or(self.title),
        })?;
        if self.id == 0 {
            return None;
        }
        let date = match kind {
            Kind::Movie => self.release_date,
            Kind::Series => self.first_air_date,
        };
        Some(Item {
            tmdb: self.id,
            kind,
            name,
            poster: image(POSTER_BASE, self.poster_path),
            background: image(BACKGROUND_BASE, self.backdrop_path),
            year: year_of(date.as_deref()),
            overview: clean(self.overview),
            rating: self.vote_average.filter(|r| r.is_finite() && *r > 0.0),
            votes: self.vote_count,
            genres: self
                .genre_ids
                .or_else(|| self.genres.map(|g| g.into_iter().map(|g| g.id).collect())),
            original_language: self
                .original_language
                .map(|l| l.trim().to_ascii_lowercase())
                .filter(|l| !l.is_empty()),
        })
    }
}

/// Path segments and extra query of a source; `region` is the server's
/// country ([`crate::locale::country`]) for the cinema lists and the
/// streaming-provider filter.
fn request_of(
    kind: Kind,
    source: &Source,
    today: jiff::civil::Date,
    region: &str,
) -> (Vec<&'static str>, Vec<(String, String)>) {
    let t = kind.tmdb_path();
    let mut query = Vec::new();
    let path = match source {
        Source::Trending => vec!["3", "trending", t, "week"],
        Source::Popular => vec!["3", t, "popular"],
        Source::NowPlaying => {
            query.push(("region".to_owned(), region.to_owned()));
            vec!["3", t, "now_playing"]
        }
        Source::Upcoming => {
            query.push(("region".to_owned(), region.to_owned()));
            vec!["3", t, "upcoming"]
        }
        Source::TopRated => vec!["3", t, "top_rated"],
        Source::AiringToday => vec!["3", t, "airing_today"],
        Source::OnTheAir => vec!["3", t, "on_the_air"],
        Source::Search(q) => {
            query.push(("query".to_owned(), q.clone()));
            vec!["3", "search", t]
        }
        Source::Discover(d) => {
            fn join<T: ToString>(sep: &str, ids: &[T]) -> String {
                ids.iter().map(T::to_string).collect::<Vec<_>>().join(sep)
            }
            if !d.genres.is_empty() {
                let sep = if d.any_genre { "|" } else { "," };
                query.push(("with_genres".to_owned(), join(sep, &d.genres)));
            }
            if !d.without_genres.is_empty() {
                query.push(("without_genres".to_owned(), join(",", &d.without_genres)));
            }
            if !d.keywords.is_empty() {
                query.push(("with_keywords".to_owned(), join(",", &d.keywords)));
            }
            let date = match kind {
                Kind::Movie => "primary_release_date",
                Kind::Series => "first_air_date",
            };
            if let Some(y) = d.year_from {
                query.push((format!("{date}.gte"), format!("{y}-01-01")));
            }
            // Sorted by release date, titles not out yet would come first:
            // the list ends today (or at `year_to`, when that is earlier).
            // So does a release filter: only titles out by now.
            let released_only = kind == Kind::Movie && !d.release_types.is_empty();
            let mut until = d.year_to.map(|y| format!("{y}-12-31"));
            if d.sort.starts_with(date) || released_only {
                let today = today.to_string();
                until = Some(until.map_or(today.clone(), |u| u.min(today)));
            }
            if let Some(until) = until {
                query.push((format!("{date}.lte"), until));
            }
            if released_only {
                query.push(("with_release_type".to_owned(), join("|", &d.release_types)));
                query.push(("release_date.lte".to_owned(), today.to_string()));
            }
            if let Some(l) = d.language.as_deref().filter(|l| !l.is_empty()) {
                query.push(("with_original_language".to_owned(), l.to_owned()));
            }
            if !d.providers.is_empty() {
                query.push(("with_watch_providers".to_owned(), join("|", &d.providers)));
                query.push(("watch_region".to_owned(), region.to_owned()));
            }
            if !d.sort.is_empty() {
                query.push(("sort_by".to_owned(), d.sort.clone()));
            }
            // Sorted by rating, titles with a handful of votes (rated 10.0)
            // would come first.
            let floor = match kind {
                _ if !d.sort.starts_with("vote_average") => 0,
                Kind::Movie => 200,
                Kind::Series => 100,
            };
            let votes = d.min_votes.unwrap_or(0).max(floor);
            if votes > 0 {
                query.push(("vote_count.gte".to_owned(), votes.to_string()));
            }
            if let Some(rating) = d.min_rating {
                query.push(("vote_average.gte".to_owned(), rating.to_string()));
            }
            vec!["3", "discover", t]
        }
    };
    (path, query)
}

/// Whether TMDB has the list for the kind (see [`Source`]).
fn fits(kind: Kind, source: &Source) -> bool {
    !matches!(
        (kind, source),
        (Kind::Series, Source::NowPlaying | Source::Upcoming)
            | (Kind::Movie, Source::AiringToday | Source::OnTheAir)
    )
}

/// One page (20 titles) of a source, as bulk work (catalog rows, folders;
/// see [`crate::tmdb::Lane`]). Titles without a name are left out.
pub async fn list(
    state: &AppState,
    kind: Kind,
    source: &Source,
    page: u32,
    lang: &str,
) -> Result<Vec<Item>, TmdbError> {
    list_in(state, Lane::Bulk, kind, source, page, lang).await
}

/// [`list`] in `lane`.
pub(crate) async fn list_in(
    state: &AppState,
    lane: Lane,
    kind: Kind,
    source: &Source,
    page: u32,
    lang: &str,
) -> Result<Vec<Item>, TmdbError> {
    if !fits(kind, source) {
        return Err(TmdbError::NotFound);
    }
    let key = api_key(state).await?;
    let today = jiff::Timestamp::now()
        .to_zoned(state.config.timezone.clone())
        .date();
    let region = crate::locale::country(state).await;
    let (path, extra) = request_of(kind, source, today, &region);
    let page = page.clamp(1, MAX_PAGE).to_string();
    let mut query: Vec<(&str, &str)> = vec![("language", lang), ("page", &page)];
    query.extend(extra.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let body: Page = state
        .tmdb
        .get_json_in(lane, &path, &query, &key)
        .await?
        .ok_or(TmdbError::NotFound)?;
    Ok(body
        .results
        .into_iter()
        .filter_map(|r| r.into_item(kind))
        .collect())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Found {
    movie_results: Vec<Raw>,
    tv_results: Vec<Raw>,
}

/// The title a Stremio id (`tt...` or `tmdb:<id>`) names, for a catalog
/// entry. `Ok(None)`: TMDB does not know it (or the id is of no use);
/// `Err`: TMDB could not be asked.
pub(crate) async fn item_of_stremio_id(
    state: &AppState,
    kind: Kind,
    id: &str,
    lang: &str,
) -> Result<Option<Item>, TmdbError> {
    let key = api_key(state).await?;
    let query = [("language", lang)];
    if let Some(tmdb) = id.strip_prefix("tmdb:") {
        if tmdb.is_empty() || !tmdb.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let raw: Option<Raw> = state
            .tmdb
            .get_json_in(Lane::Bulk, &["3", kind.tmdb_path(), tmdb], &query, &key)
            .await?;
        return Ok(raw.and_then(|r| r.into_item(kind)));
    }
    let valid =
        id.len() > 2 && id.starts_with("tt") && id[2..].bytes().all(|b| b.is_ascii_alphanumeric());
    if !valid {
        return Ok(None);
    }
    let query = [("language", lang), ("external_source", "imdb_id")];
    let found: Option<Found> = state
        .tmdb
        .get_json_in(Lane::Bulk, &["3", "find", id], &query, &key)
        .await?;
    Ok(found.and_then(|f| {
        let results = match kind {
            Kind::Movie => f.movie_results,
            Kind::Series => f.tv_results,
        };
        results.into_iter().find_map(|r| r.into_item(kind))
    }))
}

// --- Genres and keywords -------------------------------------------------------

type GenreKey = (Kind, String);
type GenreList = Vec<(u32, String)>;

static GENRES: Mutex<Option<TtlCache<GenreKey, GenreList>>> = Mutex::new(None);
/// Genre lists that failed recently (see [`FAILURE_TTL`]).
static GENRE_FAILURES: Mutex<Option<TtlCache<GenreKey, TmdbError>>> = Mutex::new(None);
/// The last genre list TMDB gave per kind and language, without expiry:
/// the manifest's genre options while TMDB fails or is slow.
static LAST_GENRES: Mutex<Option<HashMap<GenreKey, GenreList>>> = Mutex::new(None);
/// Most languages kept in [`LAST_GENRES`] (in practice: the central one).
const LAST_GENRES_MAX: usize = 64;

/// A cached list entry (`cache`), else a failure remembered in `failures`.
fn cached_or_failed<K: Eq + std::hash::Hash + Clone, V: Clone>(
    cache: &Mutex<Option<TtlCache<K, V>>>,
    failures: &Mutex<Option<TtlCache<K, TmdbError>>>,
    key: &K,
    now: Instant,
) -> Option<Result<V, TmdbError>> {
    let hit = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .and_then(|c| c.get(key, now));
    if let Some(hit) = hit {
        return Some(Ok(hit));
    }
    failures
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .and_then(|c| c.get(key, now))
        .map(Err)
}

/// Remembers a failed list for [`FAILURE_TTL`] when TMDB was unreachable
/// (slow, down, rate limited): pages that show the list do not wait for it
/// again. "No key" and a rejected key are not remembered (Root may fix them
/// any moment, and they answer fast).
fn remember_failure<K: Eq + std::hash::Hash + Clone>(
    failures: &Mutex<Option<TtlCache<K, TmdbError>>>,
    key: K,
    error: TmdbError,
) {
    if error == TmdbError::Unreachable {
        failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(|| TtlCache::new(64))
            .insert(key, error, FAILURE_TTL, Instant::now());
    }
}

/// Forgets the cached genre and provider lists and their failures; the last
/// known genre lists stay. For tests (the caches are process-wide).
#[doc(hidden)]
pub fn expire_list_caches() {
    *GENRES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    *PROVIDERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    *GENRE_FAILURES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    *PROVIDER_FAILURES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// The genre names of a kind for the manifest, waiting at most `wait`: the
/// current list when TMDB answers in time, else the last list it gave
/// (`None`: never known). A slow request goes on in the background and
/// fills the cache for the next manifest; concurrent manifests share it
/// ([`genres`] is single-flight per kind and language).
pub async fn genre_names_within(
    state: &AppState,
    kind: Kind,
    lang: &str,
    wait: Duration,
) -> Option<Vec<String>> {
    let fetch = {
        let state = state.clone();
        let lang = lang.to_owned();
        tokio::spawn(async move { genres(&state, kind, &lang).await })
    };
    let list = match tokio::time::timeout(wait, fetch).await {
        Ok(Ok(Ok(list))) => Some(list),
        _ => LAST_GENRES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|m| m.get(&(kind, lang.to_owned())).cloned()),
    };
    list.map(|l| l.into_iter().map(|(_, name)| name).collect())
}

/// [`genres`], else the last list TMDB gave for the kind and language
/// (`None`: none known).
pub async fn known_genres(state: &AppState, kind: Kind, lang: &str) -> Option<GenreList> {
    match genres(state, kind, lang).await {
        Ok(list) => Some(list),
        Err(_) => LAST_GENRES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|m| m.get(&(kind, lang.to_owned())).cloned()),
    }
}

/// The genres of a kind in `lang`, cached for a day (only answers); a
/// failure is remembered for [`FAILURE_TTL`] (see [`remember_failure`]).
pub async fn genres(
    state: &AppState,
    kind: Kind,
    lang: &str,
) -> Result<Vec<(u32, String)>, TmdbError> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Genres {
        genres: Vec<Genre>,
    }
    #[derive(Deserialize)]
    struct Genre {
        id: u32,
        name: String,
    }
    let cache_key = (kind, lang.to_owned());
    if let Some(known) = cached_or_failed(&GENRES, &GENRE_FAILURES, &cache_key, Instant::now()) {
        return known;
    }
    // One request per list at a time; the others read its result.
    let _flight = crate::flight::single_flight(format!("genres:{kind:?}:{lang}")).await;
    if let Some(known) = cached_or_failed(&GENRES, &GENRE_FAILURES, &cache_key, Instant::now()) {
        return known;
    }
    let fetched = async {
        let key = api_key(state).await?;
        let body: Genres = state
            .tmdb
            .get_json_in(
                Lane::Bulk,
                &["3", "genre", kind.tmdb_path(), "list"],
                &[("language", lang)],
                &key,
            )
            .await?
            .ok_or(TmdbError::NotFound)?;
        Ok::<_, TmdbError>(body.genres.into_iter().map(|g| (g.id, g.name)).collect())
    }
    .await;
    let genres: GenreList = match fetched {
        Ok(genres) => genres,
        Err(e) => {
            remember_failure(&GENRE_FAILURES, cache_key, e);
            return Err(e);
        }
    };
    GENRES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(|| TtlCache::new(64))
        .insert(
            cache_key.clone(),
            genres.clone(),
            GENRES_TTL,
            Instant::now(),
        );
    let mut last = LAST_GENRES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let last = last.get_or_insert_with(HashMap::new);
    if last.len() >= LAST_GENRES_MAX && !last.contains_key(&cache_key) {
        last.clear();
    }
    last.insert(cache_key, genres.clone());
    Ok(genres)
}

/// Keywords matching `q` (first page, not cached).
pub async fn search_keywords(state: &AppState, q: &str) -> Result<Vec<(u64, String)>, TmdbError> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Keywords {
        results: Vec<Keyword>,
    }
    #[derive(Deserialize)]
    struct Keyword {
        id: u64,
        name: String,
    }
    let key = api_key(state).await?;
    let body: Keywords = state
        .tmdb
        .get_json_in(
            Lane::Bulk,
            &["3", "search", "keyword"],
            &[("query", q), ("page", "1")],
            &key,
        )
        .await?
        .ok_or(TmdbError::NotFound)?;
    Ok(body.results.into_iter().map(|k| (k.id, k.name)).collect())
}

// --- IMDb and TVDB ids ---------------------------------------------------------

type StoredRow = (Option<String>, Option<i64>, bool);

/// What `tivio.tmdb_ids` knows of a title.
#[derive(Debug, Clone, Default)]
struct Ids {
    imdb: Option<String>,
    tvdb: Option<u64>,
}

fn db_id(tmdb: u64) -> Option<i64> {
    i64::try_from(tmdb).ok().filter(|id| *id > 0)
}

/// The stored row and whether it still counts. It counts for good with an
/// IMDb id (a series also needs its TVDB id); otherwise until
/// [`RECHECK_AFTER_DAYS`] days after the check. A row that no longer counts
/// is still the answer when TMDB cannot be asked.
async fn stored(state: &AppState, kind: Kind, tmdb: i64) -> Option<(Ids, bool)> {
    let row: Result<Option<StoredRow>, sqlx::Error> = sqlx::query_as(
        "SELECT imdb, tvdb,
                (checked_at > now() - make_interval(days => $3)
                 OR (imdb IS NOT NULL AND (kind <> 'series' OR tvdb IS NOT NULL)))
           FROM tivio.tmdb_ids WHERE kind = $1 AND tmdb = $2",
    )
    .bind(kind.as_stremio())
    .bind(tmdb)
    .bind(RECHECK_AFTER_DAYS)
    .fetch_optional(&state.db)
    .await;
    match row {
        Ok(row) => row.map(|(imdb, tvdb, fresh)| {
            (
                Ids {
                    imdb,
                    tvdb: tvdb.and_then(|t| u64::try_from(t).ok()),
                },
                fresh,
            )
        }),
        Err(_) => {
            tracing::warn!(error = "database", "IMDb-Zuordnung nicht lesbar");
            None
        }
    }
}

async fn store(state: &AppState, kind: Kind, tmdb: i64, ids: &Ids) {
    let tvdb = ids.tvdb.and_then(|t| i64::try_from(t).ok());
    let done = sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, tvdb, checked_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (kind, tmdb) DO UPDATE
            SET imdb = EXCLUDED.imdb, tvdb = EXCLUDED.tvdb, checked_at = now()",
    )
    .bind(kind.as_stremio())
    .bind(tmdb)
    .bind(&ids.imdb)
    .bind(tvdb)
    .execute(&state.db)
    .await;
    if done.is_err() {
        tracing::warn!(error = "database", "IMDb-Zuordnung nicht gespeichert");
    }
}

/// Asks TMDB for the external ids and stores the answer, with whether TMDB
/// answered 404 (does not know the title). A 404 is stored as "no IMDb id"
/// too, but keeps what `old` (the stored row) already knew: a title TMDB no
/// longer finds does not lose its known IMDb or TVDB id. No key, a rejected
/// key or an unreachable TMDB is not stored (`Err`).
async fn fetch_ids(
    state: &AppState,
    lane: Lane,
    kind: Kind,
    tmdb: i64,
    old: Option<&Ids>,
) -> Result<(Ids, bool), TmdbError> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct External {
        imdb_id: Option<String>,
        tvdb_id: Option<u64>,
    }
    let key = api_key(state).await?;
    let id = tmdb.to_string();
    let body: Option<External> = state
        .tmdb
        .get_json_in(
            lane,
            &["3", kind.tmdb_path(), &id, "external_ids"],
            &[],
            &key,
        )
        .await?;
    let gone = body.is_none();
    let ids = match body {
        Some(body) => Ids {
            imdb: body
                .imdb_id
                .map(|i| i.trim().to_ascii_lowercase())
                .filter(|i| {
                    i.strip_prefix("tt")
                        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                }),
            tvdb: match kind {
                Kind::Series => body.tvdb_id.filter(|t| *t > 0),
                Kind::Movie => None,
            },
        },
        None => old.cloned().unwrap_or_default(),
    };
    store(state, kind, tmdb, &ids).await;
    Ok((ids, gone))
}

/// What an id lookup found. `conclusive` is false when TMDB had to be asked
/// and could not be (no key, a rejected key, a failure, named by
/// `failure`): `ids` is then the stored row that no longer counts, if any,
/// and an answer built on it must not be kept. `gone`: TMDB was asked just
/// now and does not know the title (404).
struct Lookup {
    ids: Option<Ids>,
    conclusive: bool,
    failure: Option<TmdbError>,
    gone: bool,
}

async fn ids_of(state: &AppState, lane: Lane, kind: Kind, tmdb: u64) -> Lookup {
    let Some(id) = db_id(tmdb) else {
        // No usable TMDB id: nothing to look up, now or later.
        return Lookup {
            ids: None,
            conclusive: true,
            failure: None,
            gone: false,
        };
    };
    let old = stored(state, kind, id).await;
    if let Some((ids, true)) = old {
        return Lookup {
            ids: Some(ids),
            conclusive: true,
            failure: None,
            gone: false,
        };
    }
    let old = old.map(|(ids, _)| ids);
    match fetch_ids(state, lane, kind, id, old.as_ref()).await {
        Ok((ids, gone)) => Lookup {
            ids: Some(ids),
            conclusive: true,
            failure: None,
            gone,
        },
        Err(e) => Lookup {
            ids: old,
            conclusive: false,
            failure: Some(e),
            gone: false,
        },
    }
}

/// The title's id for the apps: `tt...` when known (stored or asked from
/// TMDB), else `tmdb:<id>`.
pub async fn stremio_id(state: &AppState, kind: Kind, tmdb: u64) -> String {
    stremio_id_checked(state, Lane::Interactive, kind, tmdb)
        .await
        .0
}

/// [`stremio_id`] and whether the lookup was conclusive (`false`: TMDB had
/// to be asked and failed, the id may change on the next request).
pub(crate) async fn stremio_id_checked(
    state: &AppState,
    lane: Lane,
    kind: Kind,
    tmdb: u64,
) -> (String, bool) {
    let lookup = ids_of(state, lane, kind, tmdb).await;
    let id = lookup
        .ids
        .and_then(|ids| ids.imdb)
        .unwrap_or_else(|| format!("tmdb:{tmdb}"));
    (id, lookup.conclusive)
}

/// [`stremio_id`] of every item, at most 8 requests at a time, in order.
pub async fn stremio_ids(state: &AppState, items: &[Item]) -> Vec<String> {
    stremio_ids_checked(state, items).await.0
}

/// [`stremio_ids`] and whether every lookup was conclusive. An answer with
/// an inconclusive id (a `tmdb:<id>` that may be a `tt...` on the next
/// request) must not be cached.
pub async fn stremio_ids_checked(state: &AppState, items: &[Item]) -> (Vec<String>, bool) {
    stremio_ids_checked_in(state, Lane::Bulk, items).await
}

/// [`stremio_ids_checked`] in `lane`.
pub(crate) async fn stremio_ids_checked_in(
    state: &AppState,
    lane: Lane,
    items: &[Item],
) -> (Vec<String>, bool) {
    // The futures are built first: a closure over `&Item` would not be
    // `Send` for every lifetime where a handler awaits this.
    let found: Vec<(String, bool)> = futures_util::stream::iter(
        items
            .iter()
            .map(|item| stremio_id_checked(state, lane, item.kind, item.tmdb))
            .collect::<Vec<_>>(),
    )
    .buffered(MAX_CONCURRENT)
    .collect()
    .await;
    let conclusive = found.iter().all(|(_, conclusive)| *conclusive);
    (found.into_iter().map(|(id, _)| id).collect(), conclusive)
}

/// The TVDB id of a series (stored with the IMDb mapping).
pub async fn tvdb_for_tmdb_series(state: &AppState, tmdb: u64) -> Option<u64> {
    ids_of(state, Lane::Interactive, Kind::Series, tmdb)
        .await
        .ids?
        .tvdb
}

/// [`tvdb_for_tmdb_series`] that tells "TMDB names no TVDB id" (`Ok(None)`)
/// from "TMDB does not know the series" ([`TmdbError::NotFound`]: a 404 and
/// no TVDB id stored) and from "nothing stored and TMDB could not be asked"
/// (`Err`: [`TmdbError::NoKey`], a rejected key, a failure).
pub async fn tvdb_for_tmdb_series_checked(
    state: &AppState,
    tmdb: u64,
) -> Result<Option<u64>, TmdbError> {
    db_id(tmdb).ok_or(TmdbError::NotFound)?;
    let lookup = ids_of(state, Lane::Interactive, Kind::Series, tmdb).await;
    match lookup.ids {
        Some(Ids {
            tvdb: Some(tvdb), ..
        }) => Ok(Some(tvdb)),
        Some(_) if lookup.gone => Err(TmdbError::NotFound),
        Some(_) => Ok(None),
        None => Err(lookup.failure.unwrap_or(TmdbError::Unreachable)),
    }
}

/// A title a stored mapping (`tivio.tmdb_ids`, written from TMDB's own
/// `external_ids` whenever a catalog or the search gave out its IMDb id)
/// names for an IMDb id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoredImdb {
    pub tmdb: u64,
    /// Series only: TMDB's TVDB id of the series.
    pub tvdb: Option<u64>,
}

/// The stored mapping of the title of `kind` with IMDb id `imdb` (one with
/// a TVDB id first, then the newest), from the database only: never asks
/// TMDB. `Err` when the database cannot be read.
pub(crate) async fn stored_for_imdb(
    state: &AppState,
    kind: Kind,
    imdb: &str,
) -> Result<Option<StoredImdb>, ()> {
    let row: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT tmdb, tvdb FROM tivio.tmdb_ids
          WHERE kind = $1 AND imdb = $2
          ORDER BY (tvdb IS NULL), checked_at DESC
          LIMIT 1",
    )
    .bind(kind.as_stremio())
    .bind(imdb.trim().to_ascii_lowercase())
    .fetch_optional(&state.db)
    .await
    .map_err(|_| {
        tracing::warn!(error = "database", "IMDb-Zuordnung nicht lesbar");
    })?;
    Ok(row.and_then(|(tmdb, tvdb)| {
        Some(StoredImdb {
            tmdb: u64::try_from(tmdb).ok().filter(|t| *t > 0)?,
            tvdb: tvdb.and_then(|t| u64::try_from(t).ok()).filter(|t| *t > 0),
        })
    }))
}

/// The TVDB id TMDB names for the series with IMDb id `imdb`: a stored
/// mapping first, else (also when TMDB no longer knows the series the
/// mapping names) TMDB's IMDb lookup (`/3/find`) and
/// [`tvdb_for_tmdb_series_checked`]. `Ok(None)`: TMDB does not know the
/// series or names no TVDB id; `Err`: it could not be told (no key, a
/// rejected key, a failure, the database).
pub async fn tvdb_for_imdb_series_checked(
    state: &AppState,
    imdb: &str,
) -> Result<Option<u64>, TmdbError> {
    // A stored mapping with a TVDB id first; else the TMDB id it names.
    let row = stored_for_imdb(state, Kind::Series, imdb)
        .await
        .map_err(|()| TmdbError::Unreachable)?;
    let stored = match row {
        Some(StoredImdb {
            tvdb: Some(tvdb), ..
        }) => return Ok(Some(tvdb)),
        Some(StoredImdb { tmdb, tvdb: None }) => {
            match tvdb_for_tmdb_series_checked(state, tmdb).await {
                // A dead end: TMDB's own lookup may know better.
                Err(TmdbError::NotFound) => Some(tmdb),
                found => return found,
            }
        }
        None => None,
    };
    let key = api_key(state).await?;
    let tmdb = match state
        .tmdb
        .scoped(Some(key))
        .imdb_to_tmdb_checked(imdb, crate::tmdb::MediaKind::Series)
        .await
    {
        Ok(Some(tmdb)) if Some(tmdb) != stored => tmdb,
        Ok(_) => return Ok(None),
        Err(_) => return Err(TmdbError::Unreachable),
    };
    match tvdb_for_tmdb_series_checked(state, tmdb).await {
        Err(TmdbError::NotFound) => Ok(None),
        found => found,
    }
}

// --- Streaming providers ---------------------------------------------------------

/// The kind and the region the list is for.
type ProviderKey = (Kind, String);
/// The providers of a kind and region, most important first.
type ProviderList = Vec<WatchProvider>;

/// Where TMDB serves a provider's logo in its original size (the logo path
/// follows, it starts with `/`).
pub const LOGO_BASE: &str = "https://image.tmdb.org/t/p/original";

/// A streaming provider TMDB lists for a region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchProvider {
    pub id: u32,
    pub name: String,
    /// TMDB's logo path (`/abc.jpg`), only when it is a plain file path.
    pub logo_path: Option<String>,
    /// TMDB's display priority in the region (`u32::MAX`: none).
    pub priority: u32,
}

impl WatchProvider {
    /// The address of the provider's logo ([`LOGO_BASE`]).
    pub fn logo_url(&self) -> Option<String> {
        self.logo_path.as_ref().map(|p| format!("{LOGO_BASE}{p}"))
    }
}

/// Whether `path` is a logo path as TMDB gives it: `/` and a file name of
/// letters, digits, `.`, `_` and `-`.
pub fn is_logo_path(path: &str) -> bool {
    path.len() <= 200
        && path.strip_prefix('/').is_some_and(|name| {
            !name.is_empty()
                && !name.starts_with('.')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

static PROVIDERS: Mutex<Option<TtlCache<ProviderKey, ProviderList>>> = Mutex::new(None);
/// Provider lists that failed recently (see [`FAILURE_TTL`]).
static PROVIDER_FAILURES: Mutex<Option<TtlCache<ProviderKey, TmdbError>>> = Mutex::new(None);

/// The streaming providers TMDB lists for `kind` in the server's country
/// ([`crate::locale::country`]), cached for a day (only answers; a failure is remembered for
/// [`FAILURE_TTL`]), most important first: (TMDB provider id, name).
pub async fn providers(state: &AppState, kind: Kind) -> Result<Vec<(u32, String)>, TmdbError> {
    Ok(watch_providers(state, kind)
        .await?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect())
}

/// The providers of both kinds in the server's country with a logo, each
/// once (the more important priority of the two lists), most important
/// first; for picking a folder's tile picture. An error only when neither
/// list could be read.
pub async fn provider_logos(state: &AppState) -> Result<Vec<WatchProvider>, TmdbError> {
    let (movie, series) = tokio::join!(
        watch_providers(state, Kind::Movie),
        watch_providers(state, Kind::Series)
    );
    let lists: Vec<ProviderList> = match (movie, series) {
        (Err(e), Err(_)) => return Err(e),
        (movie, series) => [movie, series].into_iter().filter_map(Result::ok).collect(),
    };
    let mut all: Vec<WatchProvider> = Vec::new();
    for provider in lists.into_iter().flatten() {
        if provider.logo_path.is_none() {
            continue;
        }
        match all.iter_mut().find(|p| p.id == provider.id) {
            Some(known) => known.priority = known.priority.min(provider.priority),
            None => all.push(provider),
        }
    }
    all.sort_by(|a, b| (a.priority, &a.name).cmp(&(b.priority, &b.name)));
    Ok(all)
}

/// [`providers`] with logos and priorities (the cached form).
async fn watch_providers(state: &AppState, kind: Kind) -> Result<ProviderList, TmdbError> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Providers {
        results: Vec<Provider>,
    }
    #[derive(Deserialize)]
    struct Provider {
        provider_id: u32,
        provider_name: String,
        #[serde(default)]
        display_priority: Option<u32>,
        #[serde(default)]
        logo_path: Option<String>,
    }
    let region = crate::locale::country(state).await;
    let cache_key = (kind, region);
    let region = cache_key.1.as_str();
    if let Some(known) =
        cached_or_failed(&PROVIDERS, &PROVIDER_FAILURES, &cache_key, Instant::now())
    {
        return known;
    }
    let _flight = crate::flight::single_flight(format!("providers:{kind:?}:{region}")).await;
    if let Some(known) =
        cached_or_failed(&PROVIDERS, &PROVIDER_FAILURES, &cache_key, Instant::now())
    {
        return known;
    }
    let fetched = async {
        let key = api_key(state).await?;
        state
            .tmdb
            .get_json_in::<Providers>(
                Lane::Bulk,
                &["3", "watch", "providers", kind.tmdb_path()],
                &[("watch_region", region)],
                &key,
            )
            .await?
            .ok_or(TmdbError::NotFound)
    }
    .await;
    let body = match fetched {
        Ok(body) => body,
        Err(e) => {
            remember_failure(&PROVIDER_FAILURES, cache_key, e);
            return Err(e);
        }
    };
    let mut list: ProviderList = body
        .results
        .into_iter()
        .map(|p| WatchProvider {
            id: p.provider_id,
            name: p.provider_name,
            logo_path: p.logo_path.filter(|path| is_logo_path(path)),
            priority: p.display_priority.unwrap_or(u32::MAX),
        })
        .collect();
    list.sort_by(|a, b| (a.priority, &a.name).cmp(&(b.priority, &b.name)));
    PROVIDERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(|| TtlCache::new(8))
        .insert(cache_key, list.clone(), GENRES_TTL, Instant::now());
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_paths_are_plain_file_names() {
        assert!(is_logo_path("/pbpMk2JmcoNnQwx5JGpXngfoWtp.jpg"));
        assert!(is_logo_path("/a-b_c.png"));
        for bad in [
            "", "/", "a.png", "/../x", "/a/b.png", "/.hidden", "/a b.png", "/a?x=1",
        ] {
            assert!(!is_logo_path(bad), "{bad}");
        }
    }

    #[test]
    fn kind_names() {
        assert_eq!(Kind::Movie.as_stremio(), "movie");
        assert_eq!(Kind::Series.as_stremio(), "series");
        assert_eq!(Kind::Movie.tmdb_path(), "movie");
        assert_eq!(Kind::Series.tmdb_path(), "tv");
    }

    #[test]
    fn item_fields() {
        let raw: Raw = serde_json::from_str(
            r#"{"id":1,"name":"S","first_air_date":"2020-05-01","poster_path":"/p.jpg","backdrop_path":"/b.jpg","vote_average":0}"#,
        )
        .unwrap();
        let item = raw.into_item(Kind::Series).unwrap();
        assert_eq!(item.year.as_deref(), Some("2020"));
        assert_eq!(
            item.poster.as_deref(),
            Some("https://image.tmdb.org/t/p/w500/p.jpg")
        );
        assert_eq!(item.rating, None);
        assert_eq!(year_of(Some("")), None);
        assert_eq!(year_of(Some("abcd-01-01")), None);
    }
}
