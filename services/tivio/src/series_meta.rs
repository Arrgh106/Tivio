//! The add-on's `meta` for series (`GET /addon/{key}/meta/series/{id}.json`,
//! spec "TVDB Schritt B"): TVDB's episode list in the order of the
//! household's library ([`series_order`]), every episode with a fixed id
//! `<series id>:tvdb:<TVDB episode id>` ([`video_id`]).
//!
//! The answer is the same for every add-on key (one family, one library)
//! and depends only on the series and Root's TMDB language standard (else
//! German; texts TVDB lacks in it come in English). It is cached as a
//! whole for [`META_TTL`]; a failure, "not found" and an answer whose
//! availability is incomplete for [`FAILURE_TTL`]. [`forget`] (called by
//! [`series_order::forget`], e.g. when Root changes the order) drops it.
//!
//! Without a readable TVDB access, for a series TVDB does not know, on a
//! TVDB failure and past [`META_BUDGET`] there is no meta ([`MetaError`]):
//! the add-on answers 404 and the app asks the next meta add-on.
//!
//! `imdbRating` and `logo` come from TMDB with Root's central key only;
//! without it they are left out. No key, token or address reaches logs or
//! answers.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::series_order::{self, Effective, Order, OrderSource};
use crate::tmdb::{MediaKind, SeriesExtras, TtlCache};
use crate::tvdb::{Credentials, Episode, SeriesInfo, TvdbError};
use crate::tvdb_match::{self, SeriesIds};

/// A `meta` request waits this long at most (TVDB, detection, library).
pub const META_BUDGET: Duration = Duration::from_secs(4);
/// The safety margin past [`META_BUDGET`] for the steps that end at it.
const GRACE: Duration = Duration::from_millis(300);
/// A complete answer is kept this long (the availability may be this old).
pub const META_TTL: Duration = Duration::from_secs(6 * 3600);
/// The availability of a series is kept this long.
pub const AVAILABLE_TTL: Duration = Duration::from_secs(6 * 3600);
/// A failure, "not found" or an incomplete answer is kept this long.
pub const FAILURE_TTL: Duration = Duration::from_secs(120);
/// Answers kept in memory at most.
const MAX_CACHED: usize = 2_000;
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
}

impl SeriesKey {
    /// `tt0118480` or `tvdb:72449`; anything else (episode ids too) is `None`.
    pub fn parse(id: &str) -> Option<SeriesKey> {
        let digits = |s: &str| {
            (!s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<u64>().ok())
                .flatten()
        };
        if let Some(n) = id.strip_prefix("tvdb:") {
            return digits(n).filter(|n| *n > 0).map(SeriesKey::Tvdb);
        }
        let n = id.strip_prefix("tt")?;
        digits(n).map(|_| SeriesKey::Imdb(id.to_owned()))
    }

    /// The id as requested (`tt…`, `tvdb:…`).
    pub fn as_id(&self) -> String {
        match self {
            SeriesKey::Imdb(imdb) => imdb.clone(),
            SeriesKey::Tvdb(id) => format!("tvdb:{id}"),
        }
    }
}

/// The fixed id of an episode: `tt0118480:tvdb:7497869`,
/// `tvdb:72449:tvdb:7497869`.
pub fn video_id(series_key: &SeriesKey, tvdb_episode: u64) -> String {
    format!("{}:tvdb:{tvdb_episode}", series_key.as_id())
}

/// Why there is no meta (the add-on answers 404 for all of them).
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

const GERMAN: Lang = Lang {
    iso: "de",
    tvdb: "deu",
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

/// Root's TMDB language standard, else German.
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
    value
        .as_ref()
        .and_then(Value::as_str)
        .and_then(lang_of)
        .unwrap_or(GERMAN)
}

// --- Caches -----------------------------------------------------------------

#[derive(Clone)]
struct Cached {
    /// The TVDB series, when it was resolved (for [`forget`]).
    tvdb: Option<u64>,
    result: Result<Arc<Value>, MetaError>,
}

type MetaKey = (String, &'static str);

static META: Mutex<Option<TtlCache<MetaKey, Cached>>> = Mutex::new(None);
static AVAILABLE: Mutex<Option<TtlCache<u64, Arc<HashSet<u64>>>>> = Mutex::new(None);

fn with_cache<K: Eq + std::hash::Hash + Clone, V: Clone, R>(
    cache: &Mutex<Option<TtlCache<K, V>>>,
    f: impl FnOnce(&mut TtlCache<K, V>) -> R,
) -> R {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(|| TtlCache::new(MAX_CACHED)))
}

/// Drops the cached meta (all languages, both id forms) and availability
/// of a series.
pub fn forget(tvdb_series: u64) {
    with_cache(&META, |c| {
        c.retain(|_, cached| cached.tvdb != Some(tvdb_series))
    });
    with_cache(&AVAILABLE, |c| c.remove(&tvdb_series));
}

// --- meta -------------------------------------------------------------------

/// The `{"meta": …}` answer for a series (see the spec's "Schnittstelle").
pub async fn build(state: &AppState, series_key: &SeriesKey) -> Result<Value, MetaError> {
    let creds = crate::addon::tvdb_credentials(state)
        .await
        .ok_or(MetaError::NoAccess)?;
    let lang = central_language(state).await;
    let cache_key: MetaKey = (series_key.as_id(), lang.tvdb);
    if let Some(hit) = with_cache(&META, |c| c.get(&cache_key, Instant::now())) {
        return hit.result.map(|v| (*v).clone());
    }
    let deadline = Instant::now() + META_BUDGET;
    let fresh = fresh(state, &creds, series_key, lang, deadline);
    let (tvdb, result) = match tokio::time::timeout_at((deadline + GRACE).into(), fresh).await {
        Ok(outcome) => outcome,
        Err(_) => (None, Err(MetaError::Unavailable)),
    };
    let (cached, ttl) = match result {
        Ok((value, complete)) => (
            Ok(Arc::new(value)),
            if complete { META_TTL } else { FAILURE_TTL },
        ),
        Err(e) => (Err(e), FAILURE_TTL),
    };
    with_cache(&META, |c| {
        c.insert(
            cache_key,
            Cached {
                tvdb,
                result: cached.clone(),
            },
            ttl,
            Instant::now(),
        )
    });
    cached.map(|v| (*v).clone())
}

/// The meta of a series fresh from TVDB, with whether its availability is
/// complete; also the TVDB series when it was resolved.
async fn fresh(
    state: &AppState,
    creds: &Credentials,
    series_key: &SeriesKey,
    lang: Lang,
    deadline: Instant,
) -> (Option<u64>, Result<(Value, bool), MetaError>) {
    let (tvdb_series, imdb) = match series_key {
        SeriesKey::Tvdb(id) => (*id, None),
        SeriesKey::Imdb(imdb) => {
            // The IMDb way only: no TMDB id, so no TMDB key is used.
            let ids = SeriesIds {
                imdb: Some(imdb),
                tmdb: None,
            };
            let tmdb = state.tmdb.scoped(None);
            match tvdb_match::series_id(&state.tvdb, creds, &tmdb, ids, deadline).await {
                Some(id) => (id, Some(imdb.clone())),
                None => return (None, Err(MetaError::NotFound)),
            }
        }
    };
    let result = series_meta(state, creds, series_key, tvdb_series, imdb, lang, deadline).await;
    (Some(tvdb_series), result)
}

/// The series' details: unknown to TVDB is "not found".
fn info_error(e: TvdbError) -> MetaError {
    match e {
        TvdbError::Unexpected => MetaError::NotFound,
        TvdbError::Unreachable | TvdbError::Unauthorized => MetaError::Unavailable,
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
) -> Result<(Value, bool), MetaError> {
    let info = state
        .tvdb
        .series_info(creds, tvdb_series, lang.tvdb, deadline)
        .await
        .map_err(info_error)?;
    let imdb = imdb.or_else(|| info.imdb.clone());
    let order = series_order::effective_until(state, tvdb_series, imdb.as_deref(), deadline).await;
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
    let library = available_until(
        state,
        creds,
        tvdb_series,
        imdb.as_deref(),
        None,
        &order,
        lang.tvdb,
        deadline,
    );
    let extras = async {
        tokio::time::timeout_at(deadline.into(), extras(state, imdb.as_deref(), lang))
            .await
            .ok()
            .flatten()
    };
    let ((available, complete), extras) = tokio::join!(library, extras);
    let value = meta_json(&Parts {
        key: series_key,
        info: &info,
        order: &order,
        shown: &shown,
        aired: &aired,
        available: &available,
        extras: extras.as_ref(),
        lang,
    });
    Ok((value, complete))
}

/// Rating and logo from TMDB with Root's central key; `None` without it.
async fn extras(state: &AppState, imdb: Option<&str>, lang: Lang) -> Option<SeriesExtras> {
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
    tmdb.series_extras(id, lang.iso).await
}

struct Parts<'a> {
    key: &'a SeriesKey,
    info: &'a SeriesInfo,
    order: &'a Effective,
    shown: &'a [Episode],
    aired: &'a [Episode],
    available: &'a HashSet<u64>,
    extras: Option<&'a SeriesExtras>,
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
    put(
        "logo",
        p.extras.and_then(|x| x.logo.as_ref()).map(|u| json!(u)),
    );
    put("releaseInfo", p.info.year.as_ref().map(|y| json!(y)));
    put("genres", Some(json!(p.info.genres)));
    put(
        "imdbRating",
        p.extras.and_then(|x| x.rating.as_ref()).map(|r| json!(r)),
    );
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
    v.insert("available".into(), json!(p.available.contains(&e.id)));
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

/// The TVDB episode ids of a series that lie in some source of the
/// instance: Jellyfin/Plex episodes by their TVDB id, without one by their
/// numbers in the order that source counts in; Xtream follows with its
/// TMDB mapping. Cached for [`AVAILABLE_TTL`]; empty without TVDB access.
pub async fn available_ids(
    state: &AppState,
    tvdb_series: u64,
    imdb: Option<&str>,
    tmdb: Option<u64>,
) -> HashSet<u64> {
    let Some(creds) = crate::addon::tvdb_credentials(state).await else {
        return HashSet::new();
    };
    let deadline = Instant::now() + META_BUDGET;
    let order = series_order::effective_until(state, tvdb_series, imdb, deadline).await;
    let (ids, _) = available_until(
        state,
        &creds,
        tvdb_series,
        imdb,
        tmdb,
        &order,
        "eng",
        deadline,
    )
    .await;
    (*ids).clone()
}

/// The order a library source numbers the series in: its detected order,
/// else Root's, else aired.
fn source_order(order: &Effective, source: Uuid) -> Order {
    match (order.per_source.get(&source), order.source) {
        (Some(o), _) => *o,
        (None, OrderSource::Admin) => order.order,
        (None, OrderSource::Auto) => Order::Aired,
    }
}

/// [`available_ids`] ending by `deadline`, with whether every source
/// answered (an incomplete set is cached for [`FAILURE_TTL`] only).
#[allow(clippy::too_many_arguments)]
async fn available_until(
    state: &AppState,
    creds: &Credentials,
    tvdb_series: u64,
    imdb: Option<&str>,
    tmdb: Option<u64>,
    order: &Effective,
    lang: &str,
    deadline: Instant,
) -> (Arc<HashSet<u64>>, bool) {
    if let Some(hit) = with_cache(&AVAILABLE, |c| c.get(&tvdb_series, Instant::now())) {
        return (hit, true);
    }
    let read = series_order::library_episodes(state, tvdb_series, imdb, deadline);
    let library = tokio::time::timeout_at(deadline.into(), read)
        .await
        .ok()
        .flatten();
    let mut complete = library.as_ref().is_some_and(|l| !l.failed);
    let mut ids = HashSet::new();
    let mut lists: HashMap<Order, Option<Vec<Episode>>> = HashMap::new();
    for (source, episodes) in library.map(|l| l.answered).unwrap_or_default() {
        for (season, number, tvdb) in episodes {
            if let Some(id) = tvdb {
                ids.insert(id);
                continue;
            }
            let o = source_order(order, source);
            if let std::collections::hash_map::Entry::Vacant(slot) = lists.entry(o) {
                let list = state
                    .tvdb
                    .series_episodes(creds, tvdb_series, o.as_tvdb(), lang, deadline)
                    .await
                    .ok();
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
    // Extension point for Xtream (TVDB Schritt B, task 4): its episodes
    // join here through the TMDB mapping of the series (`tmdb`).
    let _ = tmdb;
    let ids = Arc::new(ids);
    let ttl = if complete { AVAILABLE_TTL } else { FAILURE_TTL };
    with_cache(&AVAILABLE, |c| {
        c.insert(tvdb_series, Arc::clone(&ids), ttl, Instant::now())
    });
    (ids, complete)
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
