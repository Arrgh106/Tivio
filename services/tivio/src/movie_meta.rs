//! The add-on's `meta` for movies (`GET /addon/{key}/meta/movie/{id}.json`):
//! the details TMDB has (texts in Root's TMDB language standard, else German),
//! plus whether the profile's own sources hold the movie.
//!
//! The details are the same for every add-on key. They are cached per
//! (id, language) for [`META_TTL`]; next to that, every successful answer is
//! kept for [`LAST_GOOD_TTL`] as the last good state: when TMDB fails once
//! the first cache is over, that content is served (and kept for
//! [`FAILURE_TTL`]) instead of an error. Without any, there is no meta
//! ([`MetaError`]): the add-on answers 503 when TMDB failed or was too slow
//! ([`MetaError::Unavailable`]), else 404.
//!
//! `available` is per profile (only the sources assigned to it count, as for
//! its streams), cached per (id, profile) for [`AVAILABLE_TTL`] (incomplete:
//! [`FAILURE_TTL`]) and laid over the cached details.
//!
//! TMDB is asked with Root's central key only (see
//! [`crate::tmdb_discover`]); no key reaches logs, errors or answers. The
//! rating is TMDB's and travels as `behaviorHints.tivio.rating`, never as
//! `imdbRating`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::AppState;
use crate::db::ProfileRef;
use crate::providers::MediaRef;
use crate::providers::mediathek::Reach;
use crate::tmdb::{MediaKind, TtlCache};
use crate::tmdb_discover::{self, TmdbError};

/// A `meta` request waits this long at most for TMDB.
pub const META_BUDGET: Duration = Duration::from_secs(4);
/// The sources are asked this long at most for `available`.
const AVAILABLE_BUDGET: Duration = Duration::from_secs(3);
/// The details of a movie are kept this long.
pub const META_TTL: Duration = Duration::from_secs(24 * 3600);
/// The last good details are kept this long, for a TMDB failure.
pub const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// The availability of a movie for a profile is kept this long.
pub const AVAILABLE_TTL: Duration = Duration::from_secs(6 * 3600);
/// A failure, a stale answer served for one or an incomplete availability
/// is kept this long.
pub const FAILURE_TTL: Duration = Duration::from_secs(120);
const MAX_CACHED: usize = 2_000;
/// TMDB's attribution, shown by the app on the movie page (licence).
pub const ATTRIBUTION: &str = "Daten von TMDB";
pub const ATTRIBUTION_URL: &str = "https://www.themoviedb.org";
const LOGO_BASE: &str = "https://image.tmdb.org/t/p/w500";
const MAX_CAST: usize = 10;
const MAX_TRAILERS: usize = 3;

/// The movie a `meta` request names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MovieKey {
    /// `tt…`
    Imdb(String),
    /// `tmdb:<id>`
    Tmdb(u64),
}

impl MovieKey {
    /// `tt0133093` or `tmdb:603`; anything else is `None`.
    pub fn parse(id: &str) -> Option<MovieKey> {
        let digits = |s: &str| {
            (!s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<u64>().ok())
                .flatten()
        };
        if let Some(n) = id.strip_prefix("tmdb:") {
            return digits(n).filter(|n| *n > 0).map(MovieKey::Tmdb);
        }
        let n = id.strip_prefix("tt")?;
        digits(n).map(|_| MovieKey::Imdb(id.to_owned()))
    }

    /// The id as requested.
    pub fn as_id(&self) -> String {
        match self {
            MovieKey::Imdb(imdb) => imdb.clone(),
            MovieKey::Tmdb(id) => format!("tmdb:{id}"),
        }
    }
}

/// Why there is no meta (the add-on answers 503 for
/// [`MetaError::Unavailable`], else 404).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MetaError {
    #[error("unbrauchbare Film-ID")]
    BadId,
    #[error("kein TMDB-Zugang")]
    NoAccess,
    #[error("Film bei TMDB nicht gefunden")]
    NotFound,
    #[error("TMDB nicht erreichbar oder zu langsam")]
    Unavailable,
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

// --- Caches -----------------------------------------------------------------

/// The details of a movie, shared by every key.
struct Built {
    /// `{"meta": …}` without `available`.
    meta: Value,
    imdb: Option<String>,
    tmdb: u64,
}

type MetaKey = (String, String);
type AvailableKey = (String, ProfileRef);
type Shared = Result<Arc<Built>, MetaError>;

static FRESH: Mutex<Option<TtlCache<MetaKey, Shared>>> = Mutex::new(None);
static LAST_GOOD: Mutex<Option<TtlCache<MetaKey, Arc<Built>>>> = Mutex::new(None);
static AVAILABLE: Mutex<Option<TtlCache<AvailableKey, Reach>>> = Mutex::new(None);

fn with_cache<K: Eq + std::hash::Hash + Clone, V: Clone, R>(
    cache: &Mutex<Option<TtlCache<K, V>>>,
    f: impl FnOnce(&mut TtlCache<K, V>) -> R,
) -> R {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(|| TtlCache::new(MAX_CACHED)))
}

/// Drops every cached detail, last good state and availability.
pub fn forget_all() {
    with_cache(&FRESH, |c| c.retain(|_, _| false));
    with_cache(&LAST_GOOD, |c| c.retain(|_, _| false));
    with_cache(&AVAILABLE, |c| c.retain(|_, _| false));
}

/// Ends the 24 h cache of `id` (every language) as if its time were over;
/// the last good state stays (for tests).
pub fn expire_fresh(id: &str) {
    with_cache(&FRESH, |c| c.retain(|(cached, _), _| cached != id));
}

// --- meta -------------------------------------------------------------------

/// The `{"meta": …}` answer for a movie (`tt…` or `tmdb:…`) as `profile`
/// gets it: the shared details with `available` from the profile's sources
/// (a stream the device at `device` may not play does not count, as in the
/// stream list).
pub async fn build(
    state: &AppState,
    id: &str,
    profile: ProfileRef,
    device: Option<std::net::IpAddr>,
) -> Result<Value, MetaError> {
    let movie = MovieKey::parse(id).ok_or(MetaError::BadId)?;
    let lang = tmdb_discover::central_language(state).await;
    let built = shared(state, &movie, &lang).await?;
    let available = available(state, &movie, &built, profile)
        .await
        .playable_from(state, device)
        .await;
    let mut meta = built.meta.clone();
    meta["meta"]["behaviorHints"]["tivio"]["available"] = json!(available);
    Ok(meta)
}

/// The details of a movie: cached, else fresh from TMDB, else the last good.
async fn shared(state: &AppState, movie: &MovieKey, lang: &str) -> Result<Arc<Built>, MetaError> {
    let cache_key: MetaKey = (movie.as_id(), lang.to_owned());
    if let Some(hit) = with_cache(&FRESH, |c| c.get(&cache_key, Instant::now())) {
        return hit;
    }
    let fetched = match tokio::time::timeout(META_BUDGET, fresh(state, movie, lang)).await {
        Ok(result) => result.map(Arc::new),
        Err(_) => Err(MetaError::Unavailable),
    };
    let now = Instant::now();
    let (result, ttl) = match fetched {
        Ok(built) => {
            with_cache(&LAST_GOOD, |c| {
                c.insert(cache_key.clone(), Arc::clone(&built), LAST_GOOD_TTL, now)
            });
            (Ok(built), META_TTL)
        }
        // TMDB does not know the movie: that is an answer, not a failure.
        Err(MetaError::NotFound) => (Err(MetaError::NotFound), META_TTL),
        // A rejected or missing key may be fixed any moment: the last good
        // state is served (kept for FAILURE_TTL only), the error never kept.
        Err(MetaError::NoAccess | MetaError::BadId) => {
            match with_cache(&LAST_GOOD, |c| c.get(&cache_key, now)) {
                Some(old) => {
                    tracing::warn!("Film-Meta: kein TMDB-Zugang, letzter guter Stand");
                    (Ok(old), FAILURE_TTL)
                }
                None => return Err(MetaError::NoAccess),
            }
        }
        Err(e) => match with_cache(&LAST_GOOD, |c| c.get(&cache_key, now)) {
            Some(old) => {
                tracing::warn!("Film-Meta: TMDB nicht erreichbar, letzter guter Stand");
                (Ok(old), FAILURE_TTL)
            }
            None => (Err(e), FAILURE_TTL),
        },
    };
    with_cache(&FRESH, |c| c.insert(cache_key, result.clone(), ttl, now));
    result
}

/// What TMDB answers for `/3/movie/{id}` with the appended parts.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Details {
    imdb_id: Option<String>,
    title: Option<String>,
    overview: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    release_date: Option<String>,
    runtime: Option<u32>,
    vote_average: Option<f32>,
    genres: Vec<Genre>,
    credits: Credits,
    videos: Videos,
    images: Images,
    external_ids: External,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Genre {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Credits {
    cast: Vec<Person>,
    crew: Vec<Person>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Person {
    name: String,
    job: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Videos {
    results: Vec<Video>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Video {
    key: String,
    site: String,
    #[serde(rename = "type")]
    kind: String,
    official: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Images {
    logos: Vec<Logo>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Logo {
    file_path: Option<String>,
    iso_639_1: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct External {
    imdb_id: Option<String>,
}

fn is_imdb(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// TMDB's IMDb lookup (`/3/find`) for a movie.
async fn imdb_lookup(state: &AppState, imdb: &str, key: &str) -> Result<u64, MetaError> {
    state
        .tmdb
        .scoped(Some(key.to_owned()))
        .imdb_to_tmdb_checked(imdb, MediaKind::Movie)
        .await
        .map_err(|_| MetaError::Unavailable)?
        .ok_or(MetaError::NotFound)
}

/// `/3/movie/{tmdb}` with the appended parts; `None`: TMDB does not know it.
async fn details(
    state: &AppState,
    tmdb: u64,
    lang: &str,
    key: &str,
) -> Result<Option<Details>, MetaError> {
    let iso = lang.split(['-', '_']).next().unwrap_or(lang);
    let images = format!("{iso},null");
    let id = tmdb.to_string();
    state
        .tmdb
        .get_json(
            &["3", "movie", &id],
            &[
                ("language", lang),
                ("append_to_response", "credits,videos,images,external_ids"),
                ("include_image_language", &images),
            ],
            key,
        )
        .await
        .map_err(|f| MetaError::from(TmdbError::from(f)))
}

/// The details fresh from TMDB.
async fn fresh(state: &AppState, movie: &MovieKey, lang: &str) -> Result<Built, MetaError> {
    let key = tmdb_discover::api_key(state).await?;
    let (mut tmdb, stored) = match movie {
        MovieKey::Tmdb(id) => (*id, false),
        // The mapping a Tivio catalog stored when it gave out this id
        // (TMDB's own `external_ids`, database only) first: TMDB's IMDb
        // lookup does not find every IMDb id its titles name.
        MovieKey::Imdb(imdb) => {
            match tmdb_discover::stored_for_imdb(state, tmdb_discover::Kind::Movie, imdb).await {
                Ok(Some(stored)) => (stored.tmdb, true),
                _ => (imdb_lookup(state, imdb, &key).await?, false),
            }
        }
    };
    let iso = lang.split(['-', '_']).next().unwrap_or(lang);
    let mut found = details(state, tmdb, lang, &key).await?;
    // A stored mapping naming a movie TMDB no longer knows is a dead end:
    // TMDB's IMDb lookup is the next way.
    if found.is_none()
        && stored
        && let MovieKey::Imdb(imdb) = movie
    {
        let other = imdb_lookup(state, imdb, &key).await?;
        if other != tmdb {
            tmdb = other;
            found = details(state, tmdb, lang, &key).await?;
        }
    }
    let details = found.ok_or(MetaError::NotFound)?;
    let imdb = match movie {
        MovieKey::Imdb(imdb) => Some(imdb.clone()),
        MovieKey::Tmdb(_) => details
            .imdb_id
            .as_deref()
            .or(details.external_ids.imdb_id.as_deref())
            .map(|i| i.trim().to_ascii_lowercase())
            .filter(|i| is_imdb(i)),
    };
    let mut meta = meta_json(movie, details, iso).ok_or(MetaError::NotFound)?;
    if let Some(imdb) = &imdb {
        meta["meta"]["imdb_id"] = json!(imdb);
    }
    Ok(Built { meta, imdb, tmdb })
}

fn meta_json(movie: &MovieKey, d: Details, iso: &str) -> Option<Value> {
    let name = tmdb_discover::clean(d.title)?;
    let mut meta = Map::new();
    meta.insert("id".into(), json!(movie.as_id()));
    meta.insert("type".into(), json!("movie"));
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
    put("logo", logo(d.images.logos, iso).map(|u| json!(u)));
    put(
        "releaseInfo",
        tmdb_discover::year_of(d.release_date.as_deref()).map(|y| json!(y)),
    );
    put(
        "released",
        d.release_date
            .as_deref()
            .and_then(released)
            .map(|r| json!(r)),
    );
    put(
        "runtime",
        d.runtime
            .filter(|m| *m > 0)
            .map(|m| json!(format!("{m} min"))),
    );
    put(
        "genres",
        Some(json!(
            d.genres
                .into_iter()
                .map(|g| g.name)
                .filter(|n| !n.trim().is_empty())
                .collect::<Vec<_>>()
        )),
    );
    let cast: Vec<String> = d
        .credits
        .cast
        .into_iter()
        .map(|p| p.name)
        .filter(|n| !n.trim().is_empty())
        .take(MAX_CAST)
        .collect();
    put("cast", (!cast.is_empty()).then(|| json!(cast)));
    let directors: Vec<String> = d
        .credits
        .crew
        .into_iter()
        .filter(|p| p.job == "Director" && !p.name.trim().is_empty())
        .map(|p| p.name)
        .collect();
    put(
        "director",
        (!directors.is_empty()).then(|| json!(directors)),
    );
    put("trailers", Some(json!(trailers(d.videos.results))));
    put("links", Some(json!([])));
    let mut hints = Map::new();
    hints.insert("available".into(), json!(false));
    if let Some(rating) = d.vote_average.filter(|r| r.is_finite() && *r > 0.0) {
        // One decimal, as TMDB shows it (an f32 would print as 8.199999809…).
        let value = (f64::from(rating) * 10.0).round() / 10.0;
        hints.insert("rating".into(), json!({"source": "tmdb", "value": value}));
    }
    hints.insert("attribution".into(), json!(ATTRIBUTION));
    hints.insert("attribution_url".into(), json!(ATTRIBUTION_URL));
    put("behaviorHints", Some(json!({ "tivio": hints })));
    Some(json!({ "meta": meta }))
}

/// TMDB's date (`1999-03-30`) as ISO time (`1999-03-30T00:00:00.000Z`).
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

/// YouTube trailers, official ones first.
fn trailers(videos: Vec<Video>) -> Vec<Value> {
    let key_ok = |k: &str| {
        !k.is_empty()
            && k.len() <= 20
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    let mut found: Vec<Video> = videos
        .into_iter()
        .filter(|v| v.site == "YouTube" && v.kind == "Trailer" && key_ok(&v.key))
        .collect();
    found.sort_by_key(|v| !v.official);
    found
        .into_iter()
        .take(MAX_TRAILERS)
        .map(|v| json!({"source": v.key, "type": "Trailer"}))
        .collect()
}

// --- Availability -----------------------------------------------------------

/// Whether a source assigned to `profile` returns a stream for the movie
/// (the same search the stream list uses). Cached per (id, profile) for
/// [`AVAILABLE_TTL`]; an incomplete answer (a source failed or was too slow,
/// nothing found) for [`FAILURE_TTL`]. Kept as where the streams found may
/// be played ([`Reach`]): the device decides later, so one cached answer
/// serves every device of the profile.
async fn available(
    state: &AppState,
    movie: &MovieKey,
    built: &Built,
    profile: ProfileRef,
) -> Reach {
    let cache_key: AvailableKey = (movie.as_id(), profile);
    if let Some(hit) = with_cache(&AVAILABLE, |c| c.get(&cache_key, Instant::now())) {
        return hit;
    }
    let media = MediaRef::Movie {
        imdb: built.imdb.clone(),
        tmdb: Some(built.tmdb),
    };
    let search =
        crate::addon::search_sources(state, profile, &media, crate::addon::EpisodeMatch::Tvdb);
    let (reach, complete) = match tokio::time::timeout(AVAILABLE_BUDGET, search).await {
        Ok(Ok(search)) => (
            Reach::of(search.hits.iter().map(|(_, candidates)| candidates)),
            search.all_answered,
        ),
        Ok(Err(_)) => {
            tracing::warn!(error = "database", "Film-Meta: Quellen nicht ladbar");
            (Reach::default(), false)
        }
        Err(_) => (Reach::default(), false),
    };
    let ttl = if reach.found() || complete {
        AVAILABLE_TTL
    } else {
        FAILURE_TTL
    };
    with_cache(&AVAILABLE, |c| {
        c.insert(cache_key, reach.clone(), ttl, Instant::now())
    });
    reach
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_parse() {
        assert_eq!(
            MovieKey::parse("tt0133093"),
            Some(MovieKey::Imdb("tt0133093".into()))
        );
        assert_eq!(MovieKey::parse("tmdb:603"), Some(MovieKey::Tmdb(603)));
        for bad in [
            "", "tt", "ttx", "tmdb:", "tmdb:0", "tmdb:1a", "tvdb:1", "603",
        ] {
            assert_eq!(MovieKey::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn released_is_iso_time() {
        assert_eq!(
            released("1999-03-30").as_deref(),
            Some("1999-03-30T00:00:00.000Z")
        );
        assert_eq!(released(""), None);
    }
}
