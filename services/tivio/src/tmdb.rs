//! TMDB lookups with bounded in-memory caches: an IMDb id to a TMDB id
//! (`/3/find`, for the add-on) and title, poster and overview of a movie or
//! series (`/3/find` for IMDb ids, `/3/movie/{id}` or `/3/tv/{id}` for TMDB
//! ids, for the web UI). Without an API key every lookup yields `None`.
//!
//! Lookups go through a [`ScopedTmdb`]: the TMDB key of the profile (the apps
//! sync it, see `tivio.profile_tmdb_keys`), else Root's standard key, else
//! the key of profile 1 of the account, else `TMDB_API_KEY` as fallback.
//! The caches hang on the title only, not on the key. An answer 401/403 (key
//! not accepted) is not cached at all, so the next lookup asks again.
//!
//! The API key (v3 form, `api_key` query parameter) is part of the request URL,
//! so request errors are stripped of the URL and the key never reaches logs.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, Url};

use crate::key_check::{self, CheckError};
use crate::net::NetPolicy;
use serde::Deserialize;

const MAX_ENTRIES: usize = 10_000;
const POSITIVE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const NEGATIVE_TTL: Duration = Duration::from_secs(24 * 3600);
/// A failed metadata lookup is not retried for this long, so a page does not
/// wait for an unreachable TMDB on every load.
const FAILURE_TTL: Duration = Duration::from_secs(120);
/// Concurrent TMDB requests of the interactive lookups (streams, infos,
/// subtitles, search): their own slots, so they never wait behind a
/// catalog build.
const INTERACTIVE_SLOTS: usize = 4;
/// Concurrent TMDB requests of the bulk work (catalog rows, collection
/// folders, the lists of the admin pages).
const BULK_SLOTS: usize = 6;
/// TMDB requests per second of this client, all lanes together (TMDB
/// allows about 50).
const REQUESTS_PER_SEC: u32 = 40;
/// Requests that may go out at once before the pacing starts.
const PACER_BURST: u32 = 8;
/// Longest wait before asking again after TMDB's `429`.
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(2);
const IMAGE_BASE: &str = "https://image.tmdb.org/t/p/w185";
/// Longest title and overview kept (characters).
const MAX_TITLE_CHARS: usize = 300;
const MAX_OVERVIEW_CHARS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Movie,
    Series,
}

/// A title as the sync data names it: `tt…` or `tmdb:…`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TitleId {
    Imdb(String),
    Tmdb(u64),
}

impl TitleId {
    /// `tt123` (any case) or `tmdb:603`; a Stremio episode id such as
    /// `tt123:1:2` or `tmdb:1399:1:2` names its show. Anything else is `None`.
    pub fn parse(content_id: &str) -> Option<TitleId> {
        let value = content_id.trim().to_ascii_lowercase();
        let mut parts = value.split(':');
        let first = parts.next()?;
        if first == "tmdb" {
            let id = parts.next()?;
            if id.is_empty() || id.len() > 12 || !id.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            return id.parse().ok().filter(|n| *n > 0).map(TitleId::Tmdb);
        }
        let digits = first.strip_prefix("tt")?;
        (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| TitleId::Imdb(first.to_owned()))
    }
}

/// What the web UI shows of a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleMeta {
    pub title: String,
    /// Full `https://image.tmdb.org/...` URL of a small poster.
    pub poster: Option<String>,
    /// Empty when TMDB has none in the language.
    pub overview: String,
    /// Year of `release_date` (movies) or `first_air_date` (series); `None`
    /// without a usable date.
    pub year: Option<u16>,
}

type MetaKey = (TitleId, MediaKind, &'static str);

/// The TMDB key of a profile: its own, else Root's standard key
/// ([`crate::integrations::store::tmdb_key`]), else the one of profile 1 of
/// the same account; `None` when none has one. The caller falls back to
/// `TMDB_API_KEY` ([`Tmdb::scoped`]).
pub async fn profile_key(
    db: &sqlx::PgPool,
    secret: &[u8; 32],
    user_id: crate::db::UserId,
    profile_index: i16,
) -> Result<Option<String>, crate::db::Error> {
    let (own, primary) = crate::db::profile_tmdb_keys(db, user_id, profile_index).await?;
    if usable(own.clone()).is_some() {
        return Ok(own);
    }
    let central = crate::integrations::store::tmdb_key(db, secret).await?;
    Ok(usable(central).or(primary))
}

/// How a TMDB request ended when it brought no usable answer.
pub(crate) enum Failure {
    /// 401/403: the key is not accepted. Never cached.
    Unauthorized,
    /// Unreachable, another error status or an unreadable body.
    Failed,
}

/// One request's outcome besides an answer: a failure, or TMDB's `429`
/// with the time to wait before asking again.
enum Attempt {
    Failed(Failure),
    RateLimited(Duration),
}

/// The shared TMDB client with its caches; lookups go through
/// [`Tmdb::scoped`].
pub struct Tmdb {
    /// `TMDB_API_KEY`, used when the profile has no key.
    fallback: Option<String>,
    base: Url,
    client: Client,
    cache: Mutex<TtlCache<(String, MediaKind), Option<u64>>>,
    meta_cache: Mutex<TtlCache<MetaKey, Option<TitleMeta>>>,
    /// One lock per metadata lookup in flight: concurrent requests for the
    /// same title wait for the first one and then read its cached result.
    in_flight: Mutex<HashMap<MetaKey, Arc<tokio::sync::Mutex<()>>>>,
    interactive: tokio::sync::Semaphore,
    bulk: tokio::sync::Semaphore,
    /// The pacer's next free send time (a GCRA "theoretical arrival time").
    pacer: Mutex<Instant>,
}

/// Which slots a request takes (see [`INTERACTIVE_SLOTS`], [`BULK_SLOTS`]);
/// both are paced together ([`REQUESTS_PER_SEC`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    Interactive,
    Bulk,
}

impl std::fmt::Debug for Tmdb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tmdb")
            .field("fallback", &self.fallback.as_ref().map(|_| "***"))
            .field("base", &self.base.as_str())
            .finish()
    }
}

/// The trimmed key, `None` when blank.
fn usable(key: Option<String>) -> Option<String> {
    key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty())
}

/// [`Tmdb`] with the key of one request: the profile's, else the fallback.
#[derive(Clone)]
pub struct ScopedTmdb {
    tmdb: Arc<Tmdb>,
    key: Option<String>,
    /// The slots [`ScopedTmdb::details`] and the season lookups take.
    lane: Lane,
}

impl std::fmt::Debug for ScopedTmdb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedTmdb")
            .field("key", &self.key.as_ref().map(|_| "***"))
            .finish()
    }
}

impl ScopedTmdb {
    /// Whether lookups can find anything (a key is set).
    pub fn enabled(&self) -> bool {
        self.key.is_some()
    }

    /// For work nobody waits for: [`ScopedTmdb::details`] and the season
    /// lookups take the bulk slots, never those of requests being answered.
    pub(crate) fn in_background(&self) -> ScopedTmdb {
        ScopedTmdb {
            lane: Lane::Bulk,
            ..self.clone()
        }
    }

    /// The cached metadata of `id`: `Some(found)` when known (also "TMDB
    /// does not know it" and a recent failure, both `Some(None)`), `None`
    /// when it has to be looked up.
    pub fn cached_meta(
        &self,
        id: &TitleId,
        kind: MediaKind,
        language: &'static str,
    ) -> Option<Option<TitleMeta>> {
        self.tmdb.cached_meta(id, kind, language)
    }

    /// Title, poster and overview of a movie or series in `language`
    /// (`de-DE`, `en-US`). `None` without API key, for unknown ids and on
    /// failure; failures are remembered for [`FAILURE_TTL`], a key TMDB does
    /// not accept is not.
    pub async fn meta(
        &self,
        id: &TitleId,
        kind: MediaKind,
        language: &'static str,
    ) -> Option<TitleMeta> {
        let api_key = self.key.as_deref()?;
        self.tmdb.meta(api_key, id, kind, language).await
    }

    /// TMDB id of the movie/series with this IMDb id. `None` without API key,
    /// for unknown ids and on any failure (failures are not cached).
    pub async fn imdb_to_tmdb(&self, imdb: &str, kind: MediaKind) -> Option<u64> {
        self.imdb_to_tmdb_checked(imdb, kind).await.ok().flatten()
    }

    /// [`ScopedTmdb::imdb_to_tmdb`] that tells a failure (TMDB unreachable,
    /// an error status, an unreadable answer, a key TMDB does not accept)
    /// from "TMDB knows no such title" (`Ok(None)`, also without API key).
    pub async fn imdb_to_tmdb_checked(
        &self,
        imdb: &str,
        kind: MediaKind,
    ) -> Result<Option<u64>, LookupFailed> {
        let Some(api_key) = self.key.as_deref() else {
            return Ok(None);
        };
        self.tmdb
            .imdb_to_tmdb(Lane::Interactive, api_key, imdb, kind)
            .await
    }

    /// The logo of a series (`/3/tv/{id}/images`) in `lang` (ISO 639-1,
    /// `de`), else English, else without language, as a full URL. `None`
    /// without API key, without logo, for unknown ids and on any failure
    /// (nothing is cached here: the caller caches its whole answer).
    pub async fn series_logo(&self, tmdb: u64, lang: &str) -> Option<String> {
        let api_key = self.key.as_deref()?;
        self.tmdb.series_logo(api_key, tmdb, lang).await
    }

    /// The TVDB id of the series with this TMDB id (`/3/tv/{id}/external_ids`).
    /// `None` without API key, when TMDB knows none and on any failure
    /// (failures are not cached).
    pub async fn tvdb_id(&self, tmdb: u64) -> Option<u64> {
        let api_key = self.key.as_deref()?;
        self.tmdb.tvdb_id(api_key, tmdb).await
    }

    /// The episodes of season `season` of a series
    /// (`/3/tv/{id}/season/{n}`): empty when TMDB does not know the season,
    /// `None` without API key and on any failure. Nothing is cached here
    /// (see [`crate::tmdb_episode_map`]).
    pub async fn season_episodes(&self, tmdb: u64, season: u32) -> Option<Vec<SeasonEpisode>> {
        let api_key = self.key.as_deref()?;
        self.tmdb
            .season_episodes(self.lane, api_key, tmdb, season, None)
            .await
    }

    /// [`ScopedTmdb::season_episodes`] with the episode names in `language`
    /// (`de-DE`). Nothing is cached here.
    pub(crate) async fn season_episodes_in(
        &self,
        tmdb: u64,
        season: u32,
        language: &str,
    ) -> Option<Vec<SeasonEpisode>> {
        let api_key = self.key.as_deref()?;
        self.tmdb
            .season_episodes(self.lane, api_key, tmdb, season, Some(language))
            .await
    }

    /// Titles, year and runtime of a movie or series (`/3/movie/{id}`,
    /// `/3/tv/{id}`) in `language`. `None` without API key, for unknown ids
    /// and on failure; nothing is cached here.
    pub(crate) async fn details(
        &self,
        kind: MediaKind,
        tmdb: u64,
        language: &str,
    ) -> Option<Details> {
        let api_key = self.key.as_deref()?;
        let segment = match kind {
            MediaKind::Movie => "movie",
            MediaKind::Series => "tv",
        };
        let id = tmdb.to_string();
        let body: RawDetails = self
            .tmdb
            .get_json_in(
                self.lane,
                &["3", segment, &id],
                &[("language", language)],
                api_key,
            )
            .await
            .ok()??;
        let text = |v: Option<String>| Some(clean(v?, MAX_TITLE_CHARS)).filter(|t| !t.is_empty());
        Some(Details {
            title: text(body.title.or(body.name)),
            original_title: text(body.original_title.or(body.original_name)),
            year: body
                .release_date
                .as_deref()
                .or(body.first_air_date.as_deref())
                .and_then(year_of),
            runtime_min: body.runtime.filter(|r| *r > 0),
            seasons: body
                .seasons
                .unwrap_or_default()
                .into_iter()
                .filter_map(|s| Some((s.season_number?, s.air_date)))
                .collect(),
        })
    }

    /// The `(title, original title)` of the first page of movie search hits
    /// for `query` in `language`. `None` without API key and on failure;
    /// nothing is cached here.
    pub(crate) async fn search_movies(
        &self,
        query: &str,
        language: &str,
    ) -> Option<Vec<(String, Option<String>)>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Hits {
            results: Vec<RawDetails>,
        }
        let api_key = self.key.as_deref()?;
        let body: Option<Hits> = self
            .tmdb
            .get_json(
                &["3", "search", "movie"],
                &[("query", query), ("language", language)],
                api_key,
            )
            .await
            .ok()?;
        Some(
            body.unwrap_or_default()
                .results
                .into_iter()
                .filter_map(|r| Some((r.title?, r.original_title)))
                .collect(),
        )
    }
}

/// What the matching of Mediathek streams needs of a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Details {
    /// In the language asked for.
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    /// Minutes; movies only.
    pub runtime_min: Option<u32>,
    /// A series' seasons: number and first air date (`2025-01-01`).
    pub seasons: Vec<(u32, Option<String>)>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawDetails {
    title: Option<String>,
    original_title: Option<String>,
    name: Option<String>,
    original_name: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    runtime: Option<u32>,
    seasons: Option<Vec<RawSeason>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawSeason {
    season_number: Option<u32>,
    air_date: Option<String>,
}

/// A TMDB lookup failed (not: TMDB does not know the title).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LookupFailed;

/// One episode of a TMDB season.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeasonEpisode {
    pub number: u32,
    /// Air date as TMDB gives it (`1997-07-27`).
    pub air_date: Option<String>,
    /// The episode's name in the language asked for (TMDB's default, English,
    /// without one).
    pub name: Option<String>,
    /// Minutes, when TMDB knows them.
    pub runtime: Option<u32>,
}

impl Tmdb {
    /// `fallback` is `TMDB_API_KEY`: used when a profile has no key.
    pub fn new(fallback: Option<String>) -> Self {
        Self::with_base_url(
            fallback,
            "https://api.themoviedb.org/"
                .parse()
                .expect("static TMDB URL"),
            NetPolicy::Public,
        )
    }

    /// TMDB at another base URL; production always uses [`Tmdb::new`] with
    /// the public-only policy, tests pass a local mock with `AllowPrivate`.
    pub fn with_base_url(fallback: Option<String>, base: Url, policy: NetPolicy) -> Self {
        Self {
            fallback: usable(fallback),
            base,
            client: crate::net::client(policy, Duration::from_secs(5)),
            cache: Mutex::new(TtlCache::new(MAX_ENTRIES)),
            meta_cache: Mutex::new(TtlCache::new(MAX_ENTRIES)),
            in_flight: Mutex::new(HashMap::new()),
            interactive: tokio::sync::Semaphore::new(INTERACTIVE_SLOTS),
            bulk: tokio::sync::Semaphore::new(BULK_SLOTS),
            pacer: Mutex::new(Instant::now()),
        }
    }

    /// The connection test of a key (Root's standard key on the
    /// integrations page): `/3/configuration` needs nothing but a key TMDB
    /// accepts. Nothing is cached; the answer's content is not used.
    pub async fn check(&self, api_key: &str) -> Result<(), CheckError> {
        const SERVICE: &str = "TMDB";
        let api_key = api_key.trim();
        if api_key.is_empty() {
            return Err(CheckError::Unauthorized);
        }
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|()| CheckError::Unexpected)?
            .pop_if_empty()
            .extend(["3", "configuration"]);
        url.query_pairs_mut().append_pair("api_key", api_key);
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| key_check::unreachable(SERVICE, e))?;
        key_check::check_status(SERVICE, resp.status())?;
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| key_check::unreadable(SERVICE, e))?;
        if !body.is_object() {
            tracing::warn!("TMDB-Verbindungstest: Antwort ist kein Objekt");
            return Err(CheckError::Unexpected);
        }
        Ok(())
    }

    /// `TMDB_API_KEY`, the last resort of the instance-wide lookups.
    pub(crate) fn fallback_key(&self) -> Option<&str> {
        self.fallback.as_deref()
    }

    /// Whether `TMDB_API_KEY` is set (profiles without a key use it).
    pub fn has_fallback(&self) -> bool {
        self.fallback.is_some()
    }

    /// Lookups with `key` (the profile's TMDB key), else the fallback.
    pub fn scoped(self: &Arc<Self>, key: Option<String>) -> ScopedTmdb {
        ScopedTmdb {
            tmdb: Arc::clone(self),
            key: usable(key).or_else(|| self.fallback.clone()),
            lane: Lane::Interactive,
        }
    }

    /// [`Tmdb::scoped`] with the key of a profile ([`profile_key`]). A
    /// database error counts as "no key" and is logged without it.
    pub async fn for_profile(
        self: &Arc<Self>,
        db: &sqlx::PgPool,
        secret: &[u8; 32],
        user_id: crate::db::UserId,
        profile_index: i16,
    ) -> ScopedTmdb {
        let key = match profile_key(db, secret, user_id, profile_index).await {
            Ok(key) => key,
            Err(_) => {
                tracing::warn!(
                    error = "database",
                    "TMDB-Schlüssel des Profils nicht lesbar"
                );
                None
            }
        };
        self.scoped(key)
    }

    fn cached_meta(
        &self,
        id: &TitleId,
        kind: MediaKind,
        language: &'static str,
    ) -> Option<Option<TitleMeta>> {
        let key = (id.clone(), kind, language);
        self.meta_cache.lock().unwrap().get(&key, Instant::now())
    }

    async fn meta(
        &self,
        api_key: &str,
        id: &TitleId,
        kind: MediaKind,
        language: &'static str,
    ) -> Option<TitleMeta> {
        if let Some(hit) = self.cached_meta(id, kind, language) {
            return hit;
        }
        let key: MetaKey = (id.clone(), kind, language);
        let lock = Arc::clone(
            self.in_flight
                .lock()
                .unwrap()
                .entry(key.clone())
                .or_default(),
        );
        let value = {
            let _same_title = lock.lock().await;
            // A request for the same title may have filled the cache meanwhile.
            if let Some(hit) = self.cached_meta(id, kind, language) {
                hit
            } else {
                // The request itself waits for a slot (see `get_json_in`).
                let (value, ttl) = match self.fetch_meta(api_key, id, kind, language).await {
                    Ok(Some(meta)) => (Some(meta), Some(POSITIVE_TTL)),
                    Ok(None) => (None, Some(NEGATIVE_TTL)),
                    Err(Failure::Failed) => (None, Some(FAILURE_TTL)),
                    // Another key may work: nothing is remembered.
                    Err(Failure::Unauthorized) => (None, None),
                };
                // Written while the slot and the title lock are held, so no
                // waiter can miss it.
                if let Some(ttl) = ttl {
                    self.meta_cache.lock().unwrap().insert(
                        key.clone(),
                        value.clone(),
                        ttl,
                        Instant::now(),
                    );
                }
                value
            }
        };
        // Only this map holds the lock now unless another request waits.
        let mut in_flight = self.in_flight.lock().unwrap();
        if in_flight
            .get(&key)
            .is_some_and(|l| Arc::strong_count(l) <= 2)
        {
            in_flight.remove(&key);
        }
        value
    }

    /// `Ok(result)` when TMDB answered (a 404 is "unknown").
    async fn fetch_meta(
        &self,
        api_key: &str,
        id: &TitleId,
        kind: MediaKind,
        language: &'static str,
    ) -> Result<Option<TitleMeta>, Failure> {
        match id {
            TitleId::Imdb(imdb) => {
                let body: FindResponse = self
                    .get_json(
                        &["3", "find", imdb],
                        &[("external_source", "imdb_id"), ("language", language)],
                        api_key,
                    )
                    .await?
                    .unwrap_or_default();
                let results = match kind {
                    MediaKind::Movie => body.movie_results,
                    MediaKind::Series => body.tv_results,
                };
                let found = results.into_iter().find(|r| r.id > 0);
                if let Some(r) = &found {
                    // The add-on's lookup gets the id for free.
                    self.cache.lock().unwrap().insert(
                        (imdb.clone(), kind),
                        Some(r.id),
                        POSITIVE_TTL,
                        Instant::now(),
                    );
                }
                Ok(found.and_then(FindResult::into_meta))
            }
            TitleId::Tmdb(tmdb) => {
                let kind_segment = match kind {
                    MediaKind::Movie => "movie",
                    MediaKind::Series => "tv",
                };
                let tmdb = tmdb.to_string();
                let body: Option<FindResult> = self
                    .get_json(
                        &["3", kind_segment, &tmdb],
                        &[("language", language)],
                        api_key,
                    )
                    .await?;
                Ok(body.and_then(FindResult::into_meta))
            }
        }
    }

    /// GET `segments` with `query` and the API key: `Ok(Some(body))` on
    /// success, `Ok(None)` on 404, otherwise the failure (logged without the
    /// URL, which carries the key). An interactive request; see
    /// [`Tmdb::get_json_in`].
    pub(crate) async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        api_key: &str,
    ) -> Result<Option<T>, Failure> {
        self.get_json_in(Lane::Interactive, segments, query, api_key)
            .await
    }

    /// [`Tmdb::get_json`] in `lane`: every request waits for one of the
    /// lane's slots and for the pacer ([`REQUESTS_PER_SEC`] for the whole
    /// client), so a cold home screen cannot exceed TMDB's limit. A slot is
    /// held for one HTTP request only, never while waiting for another one.
    /// TMDB's `429` is asked once more after its `Retry-After` (at most
    /// [`RATE_LIMIT_WAIT`], without holding a slot); a second `429` is a
    /// failure ([`Failure::Failed`]), never "unknown".
    pub(crate) async fn get_json_in<T: serde::de::DeserializeOwned>(
        &self,
        lane: Lane,
        segments: &[&str],
        query: &[(&str, &str)],
        api_key: &str,
    ) -> Result<Option<T>, Failure> {
        let mut retried = false;
        loop {
            match self.get_json_once(lane, segments, query, api_key).await {
                Err(Attempt::RateLimited(wait)) if !retried => {
                    retried = true;
                    tokio::time::sleep(wait).await;
                }
                Err(Attempt::RateLimited(_)) => {
                    tracing::warn!("TMDB-Anfragegrenze erreicht");
                    return Err(Failure::Failed);
                }
                Err(Attempt::Failed(f)) => return Err(f),
                Ok(body) => return Ok(body),
            }
        }
    }

    /// Waits until the pacer lets one more request go.
    async fn pace(&self) {
        let interval = Duration::from_secs(1) / REQUESTS_PER_SEC;
        let wait = {
            let mut next = self.pacer.lock().unwrap();
            let now = Instant::now();
            let start = (*next).max(now);
            *next = start + interval;
            // Up to `PACER_BURST` requests go out without waiting.
            start
                .saturating_duration_since(now)
                .saturating_sub(interval * PACER_BURST)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    async fn get_json_once<T: serde::de::DeserializeOwned>(
        &self,
        lane: Lane,
        segments: &[&str],
        query: &[(&str, &str)],
        api_key: &str,
    ) -> Result<Option<T>, Attempt> {
        let slots = match lane {
            Lane::Interactive => &self.interactive,
            Lane::Bulk => &self.bulk,
        };
        let _slot = slots
            .acquire()
            .await
            .map_err(|_| Attempt::Failed(Failure::Failed))?;
        self.pace().await;
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|()| Attempt::Failed(Failure::Failed))?
            .pop_if_empty()
            .extend(segments);
        {
            let mut pairs = url.query_pairs_mut();
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
            pairs.append_pair("api_key", api_key);
        }
        let resp = match self.client.get(url).send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e.without_url(), "TMDB nicht erreichbar");
                return Err(Attempt::Failed(Failure::Failed));
            }
        };
        match resp.status() {
            reqwest::StatusCode::NOT_FOUND => return Ok(None),
            reqwest::StatusCode::TOO_MANY_REQUESTS => {
                let wait = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .map_or(Duration::from_secs(1), Duration::from_secs)
                    .min(RATE_LIMIT_WAIT);
                return Err(Attempt::RateLimited(wait));
            }
            status @ (reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN) => {
                tracing::warn!(%status, "TMDB-Schlüssel nicht akzeptiert");
                return Err(Attempt::Failed(Failure::Unauthorized));
            }
            status if !status.is_success() => {
                tracing::warn!(%status, "TMDB-Abfrage fehlgeschlagen");
                return Err(Attempt::Failed(Failure::Failed));
            }
            _ => {}
        }
        match resp.json().await {
            Ok(body) => Ok(Some(body)),
            Err(e) => {
                tracing::warn!(error = %e.without_url(), "TMDB-Antwort nicht lesbar");
                Err(Attempt::Failed(Failure::Failed))
            }
        }
    }

    /// The TMDB id of IMDb id `imdb` (cached), asked in `lane`.
    pub(crate) async fn imdb_to_tmdb(
        &self,
        lane: Lane,
        key: &str,
        imdb: &str,
        kind: MediaKind,
    ) -> Result<Option<u64>, LookupFailed> {
        let cache_key = (imdb.to_ascii_lowercase(), kind);
        if let Some(hit) = self.cache.lock().unwrap().get(&cache_key, Instant::now()) {
            return Ok(hit);
        }
        let found = self
            .find(lane, key, imdb, kind)
            .await
            .map_err(|_| LookupFailed)?;
        let ttl = if found.is_some() {
            POSITIVE_TTL
        } else {
            NEGATIVE_TTL
        };
        self.cache
            .lock()
            .unwrap()
            .insert(cache_key, found, ttl, Instant::now());
        Ok(found)
    }

    /// Cached in the id cache under `("tvdb:{tmdb}", Series)`.
    async fn tvdb_id(&self, key: &str, tmdb: u64) -> Option<u64> {
        #[derive(Deserialize)]
        struct ExternalIds {
            tvdb_id: Option<u64>,
        }
        let cache_key = (format!("tvdb:{tmdb}"), MediaKind::Series);
        if let Some(hit) = self.cache.lock().unwrap().get(&cache_key, Instant::now()) {
            return hit;
        }
        let id = tmdb.to_string();
        let body: Option<ExternalIds> = self
            .get_json(&["3", "tv", &id, "external_ids"], &[], key)
            .await
            .ok()?;
        let found = body.and_then(|b| b.tvdb_id).filter(|id| *id > 0);
        let ttl = if found.is_some() {
            POSITIVE_TTL
        } else {
            NEGATIVE_TTL
        };
        self.cache
            .lock()
            .unwrap()
            .insert(cache_key, found, ttl, Instant::now());
        found
    }

    async fn series_logo(&self, key: &str, tmdb: u64, lang: &str) -> Option<String> {
        let lang: String = lang
            .chars()
            .filter(char::is_ascii_alphabetic)
            .take(3)
            .collect();
        let languages = format!("{lang},en,null");
        let id = tmdb.to_string();
        let body: LogosAnswer = self
            .get_json(
                &["3", "tv", &id, "images"],
                &[("include_image_language", &languages)],
                key,
            )
            .await
            .ok()??;
        logo_of(body, &lang)
    }

    async fn season_episodes(
        &self,
        lane: Lane,
        key: &str,
        tmdb: u64,
        season: u32,
        language: Option<&str>,
    ) -> Option<Vec<SeasonEpisode>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Season {
            episodes: Vec<RawEpisode>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct RawEpisode {
            episode_number: Option<u32>,
            air_date: Option<String>,
            name: Option<String>,
            runtime: Option<u32>,
        }
        let (id, season) = (tmdb.to_string(), season.to_string());
        let query: Vec<(&str, &str)> = language.map(|l| ("language", l)).into_iter().collect();
        let body: Option<Season> = self
            .get_json_in(lane, &["3", "tv", &id, "season", &season], &query, key)
            .await
            .ok()?;
        Some(
            body.unwrap_or_default()
                .episodes
                .into_iter()
                .filter_map(|e| {
                    Some(SeasonEpisode {
                        number: e.episode_number?,
                        air_date: e.air_date.filter(|d| !d.trim().is_empty()),
                        name: e
                            .name
                            .map(|n| clean(n, MAX_TITLE_CHARS))
                            .filter(|n| !n.is_empty()),
                        runtime: e.runtime.filter(|m| *m > 0),
                    })
                })
                .collect(),
        )
    }

    /// `Ok(result)` when TMDB answered.
    async fn find(
        &self,
        lane: Lane,
        key: &str,
        imdb: &str,
        kind: MediaKind,
    ) -> Result<Option<u64>, Failure> {
        let body: FindResponse = self
            .get_json_in(
                lane,
                &["3", "find", imdb],
                &[("external_source", "imdb_id")],
                key,
            )
            .await?
            .unwrap_or_default();
        let results = match kind {
            MediaKind::Movie => body.movie_results,
            MediaKind::Series => body.tv_results,
        };
        Ok(results.first().map(|r| r.id).filter(|id| *id > 0))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FindResponse {
    movie_results: Vec<FindResult>,
    tv_results: Vec<FindResult>,
}

/// A `/find` result or a `/movie/{id}` / `/tv/{id}` answer: movies have a
/// `title`, series a `name`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct FindResult {
    id: u64,
    title: Option<String>,
    name: Option<String>,
    poster_path: Option<String>,
    overview: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
}

impl FindResult {
    /// `None` without a usable title.
    fn into_meta(self) -> Option<TitleMeta> {
        let title = clean(self.title.or(self.name)?, MAX_TITLE_CHARS);
        if title.is_empty() {
            return None;
        }
        Some(TitleMeta {
            title,
            poster: self.poster_path.as_deref().and_then(poster_url),
            overview: clean(self.overview.unwrap_or_default(), MAX_OVERVIEW_CHARS),
            year: self
                .release_date
                .as_deref()
                .or(self.first_air_date.as_deref())
                .and_then(year_of),
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LogosAnswer {
    logos: Vec<LogoImage>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LogoImage {
    file_path: Option<String>,
    iso_639_1: Option<String>,
}

const LOGO_BASE: &str = "https://image.tmdb.org/t/p/w500";

/// The logo of a `/3/tv/{id}/images` answer: the first in `lang`, else in
/// English, else one without language.
fn logo_of(body: LogosAnswer, lang: &str) -> Option<String> {
    let in_lang = |want: Option<&str>| {
        body.logos
            .iter()
            .filter(|l| l.iso_639_1.as_deref() == want)
            .find_map(|l| l.file_path.as_deref().and_then(|p| image_url(LOGO_BASE, p)))
    };
    in_lang(Some(lang))
        .or_else(|| in_lang(Some("en")))
        .or_else(|| in_lang(None))
}

/// The year of a TMDB date (`2024-03-01`): its first four digits; `None`
/// when it is empty or does not start with a year.
fn year_of(date: &str) -> Option<u16> {
    let year = date.trim().get(..4)?;
    if !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    year.parse().ok().filter(|y| *y > 0)
}

/// Trimmed, without control characters, at most `max` characters.
fn clean(value: String, max: usize) -> String {
    value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect()
}

/// `/abc.jpg` → the small poster on image.tmdb.org; other paths are refused.
fn poster_url(path: &str) -> Option<String> {
    image_url(IMAGE_BASE, path)
}

/// `/abc.png` → `{base}/abc.png`; other paths are refused.
fn image_url(base: &str, path: &str) -> Option<String> {
    let file = path.strip_prefix('/')?;
    let ok = !file.is_empty()
        && file.len() <= 100
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    ok.then(|| format!("{base}/{file}"))
}

/// Bounded map with per-entry expiry. When full, expired entries are dropped
/// first, then the entry closest to expiry. Also used by [`crate::tvdb`].
pub(crate) struct TtlCache<K, V> {
    max: usize,
    map: HashMap<K, (Instant, V)>,
}

impl<K: Eq + Hash + Clone, V: Clone> TtlCache<K, V> {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            max,
            map: HashMap::new(),
        }
    }

    pub(crate) fn get(&mut self, k: &K, now: Instant) -> Option<V> {
        match self.map.get(k) {
            Some((expires, v)) if *expires > now => Some(v.clone()),
            Some(_) => {
                self.map.remove(k);
                None
            }
            None => None,
        }
    }

    pub(crate) fn remove(&mut self, k: &K) {
        self.map.remove(k);
    }

    /// How long `k` stays valid; `None` when it is not cached or expired.
    pub(crate) fn remaining(&self, k: &K, now: Instant) -> Option<Duration> {
        self.map
            .get(k)
            .and_then(|(expires, _)| expires.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }

    /// Keeps the entries `keep` says yes to (expired ones included).
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.map.retain(|k, (_, v)| keep(k, v));
    }

    pub(crate) fn insert(&mut self, k: K, v: V, ttl: Duration, now: Instant) {
        if self.map.len() >= self.max && !self.map.contains_key(&k) {
            self.map.retain(|_, (expires, _)| *expires > now);
            if self.map.len() >= self.max
                && let Some(oldest) = self
                    .map
                    .iter()
                    .min_by_key(|(_, (expires, _))| *expires)
                    .map(|(k, _)| k.clone())
            {
                self.map.remove(&oldest);
            }
        }
        self.map.insert(k, (now + ttl, v));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_logo_by_language() {
        let body = |v: serde_json::Value| -> LogosAnswer { serde_json::from_value(v).unwrap() };
        let url = |f: &str| Some(format!("https://image.tmdb.org/t/p/w500/{f}"));
        let full = body(serde_json::json!({"logos": [
            {"file_path": "/fr.png", "iso_639_1": "fr"},
            {"file_path": "/none.png", "iso_639_1": null},
            {"file_path": "/en.png", "iso_639_1": "en"},
            {"file_path": "/de.png", "iso_639_1": "de"}
        ]}));
        assert_eq!(logo_of(full, "de"), url("de.png"));
        let fallback = body(serde_json::json!({"logos": [
            {"file_path": "/none.png", "iso_639_1": null},
            {"file_path": "/en.png", "iso_639_1": "en"}
        ]}));
        assert_eq!(logo_of(fallback, "de"), url("en.png"));
        let bare = body(serde_json::json!({"logos": [
            {"file_path": "https://evil/x.png", "iso_639_1": null},
            {"file_path": "/n.png", "iso_639_1": null}
        ]}));
        assert_eq!(logo_of(bare, "de"), url("n.png"));
        assert_eq!(logo_of(body(serde_json::json!({})), "de"), None);
    }

    #[test]
    fn title_ids() {
        assert_eq!(
            TitleId::parse(" Tt5622316 "),
            Some(TitleId::Imdb("tt5622316".into()))
        );
        assert_eq!(
            TitleId::parse("tt0903747:1:2"),
            Some(TitleId::Imdb("tt0903747".into()))
        );
        assert_eq!(TitleId::parse("tmdb:603"), Some(TitleId::Tmdb(603)));
        assert_eq!(TitleId::parse("tmdb:1399:1:2"), Some(TitleId::Tmdb(1399)));
        for bad in [
            "", "tt", "ttx1", "tmdb:", "tmdb:0", "tmdb:-1", "kitsu:1", "603",
        ] {
            assert_eq!(TitleId::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn results_map_to_meta() {
        let movie: FindResult = serde_json::from_value(serde_json::json!({
            "id": 603, "title": " The Matrix ", "poster_path": "/p.jpg",
            "overview": "Neo\u{7} wakes up.", "release_date": "1999-03-30"
        }))
        .unwrap();
        assert_eq!(
            movie.into_meta(),
            Some(TitleMeta {
                title: "The Matrix".into(),
                poster: Some("https://image.tmdb.org/t/p/w185/p.jpg".into()),
                overview: "Neo wakes up.".into(),
                year: Some(1999),
            })
        );
        let series: FindResult = serde_json::from_value(serde_json::json!({
            "id": 1396, "name": "Breaking Bad", "poster_path": null, "overview": null
        }))
        .unwrap();
        let meta = series.into_meta().unwrap();
        assert_eq!(meta.title, "Breaking Bad");
        assert_eq!(meta.poster, None);
        assert_eq!(meta.overview, "");
        assert_eq!(meta.year, None);
        let untitled: FindResult = serde_json::from_value(serde_json::json!({"id": 1})).unwrap();
        assert_eq!(untitled.into_meta(), None);
        assert_eq!(poster_url("/a/../b.jpg"), None);
        for (date, year) in [
            ("2008-01-20", Some(2008)),
            ("2024", Some(2024)),
            ("", None),
            ("20x8-01-01", None),
            ("0000-00-00", None),
            ("08-1-1", None),
        ] {
            assert_eq!(year_of(date), year, "{date}");
        }
        assert_eq!(poster_url("x.jpg"), None);
        assert_eq!(poster_url("/\"x.jpg"), None);
    }

    #[test]
    fn entries_expire() {
        let t0 = Instant::now();
        let mut c = TtlCache::new(10);
        c.insert("a", 1, Duration::from_secs(10), t0);
        assert_eq!(c.get(&"a", t0 + Duration::from_secs(9)), Some(1));
        assert_eq!(c.get(&"a", t0 + Duration::from_secs(10)), None);
        assert!(c.map.is_empty());
    }

    #[test]
    fn cache_is_bounded_and_evicts_expired_first() {
        let t0 = Instant::now();
        let mut c = TtlCache::new(3);
        c.insert("short", 1, Duration::from_secs(1), t0);
        c.insert("long1", 2, Duration::from_secs(100), t0);
        c.insert("long2", 3, Duration::from_secs(100), t0);
        let later = t0 + Duration::from_secs(5);
        c.insert("new", 4, Duration::from_secs(100), later);
        assert_eq!(c.map.len(), 3);
        assert_eq!(c.get(&"short", later), None);
        assert_eq!(c.get(&"new", later), Some(4));
        // nothing expired: the entry closest to expiry goes
        c.insert("newer", 5, Duration::from_secs(200), later);
        assert_eq!(c.map.len(), 3);
        assert_eq!(c.get(&"newer", later), Some(5));
        assert_eq!(c.get(&"new", later), Some(4));
    }
}
