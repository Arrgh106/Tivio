//! TVDB API v4 (`https://api4.thetvdb.com/v4`): the connection test, the
//! episode lists of a series in an order TVDB offers (`default`, `official`,
//! `dvd`, `absolute`, …), the details of a series and the series of an
//! IMDb/TMDB id.
//!
//! The access (API key, optional subscriber PIN) is Tivio's own and is never
//! distributed to profiles or apps. `POST /login` yields a bearer token; it
//! is kept in memory for one set of credentials (by their hash), renewed once
//! when TVDB answers 401 and after [`TOKEN_MAX_AGE`], and dropped when the
//! credentials change. A login TVDB refuses is not tried again with the same
//! credentials for [`FAILURE_TTL`] (except by the connection test). Key, PIN,
//! token and response bodies never reach logs or error texts.
//!
//! Lookups used while answering a request ([`Tvdb::series_episodes`],
//! [`Tvdb::series_info`], [`Tvdb::series_for_remote_id`]) wait at most until a deadline the caller
//! sets. The lookup itself runs as a background task (one per list or id,
//! bounded by the client time limit and [`MAX_PAGES`]) and caches its real
//! outcome, failures for [`FAILURE_TTL`]; a caller whose deadline passes
//! gets [`TvdbError::Unreachable`], which is not cached. A failure never
//! replaces a cached answer that is still valid.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::net::NetPolicy;
use crate::tmdb::TtlCache;

/// Production base URL.
pub const API_BASE: &str = "https://api4.thetvdb.com/v4";
/// The series the connection test fetches (Breaking Bad).
pub const CHECK_SERIES: u64 = 81189;
/// TVDB tokens are valid for about a month; renewed well before.
const TOKEN_MAX_AGE: Duration = Duration::from_secs(25 * 24 * 3600);
const TIMEOUT: Duration = Duration::from_secs(5);
/// Pages of an episode list read at most.
const MAX_PAGES: u32 = 20;
/// Episode lists kept at most.
const MAX_LISTS: usize = 1_000;
const POSITIVE_TTL: Duration = Duration::from_secs(24 * 3600);
/// A failed lookup or refused login is not tried again for this long.
const FAILURE_TTL: Duration = Duration::from_secs(120);
/// Series ids of remote ids kept at most.
const MAX_REMOTE_IDS: usize = 10_000;
/// A series found for a remote id is kept this long …
const REMOTE_ID_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// … "no series" this long.
const NO_SERIES_TTL: Duration = Duration::from_secs(24 * 3600);
/// Refused credentials remembered at most.
const MAX_REFUSED: usize = 64;
/// Longest episode or series name kept (characters).
const MAX_NAME_CHARS: usize = 300;
/// Longest overview kept (characters).
const MAX_OVERVIEW_CHARS: usize = 4_000;
/// Longest image URL kept (bytes).
const MAX_URL_BYTES: usize = 500;
/// Series details kept at most.
const MAX_INFOS: usize = 1_000;
/// Name searches kept at most.
const MAX_SEARCHES: usize = 200;
/// Hits of a name search kept at most.
const MAX_HITS: usize = 10;
/// Longest search text (characters).
const MAX_QUERY_CHARS: usize = 100;
/// Where TVDB's relative image paths are served.
const ARTWORK_BASE: &str = "https://artworks.thetvdb.com";
/// The language every missing translation falls back to.
const FALLBACK_LANG: &str = "eng";

/// Tivio's TVDB access.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub apikey: String,
    /// Subscriber PIN; blank counts as none.
    pub pin: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("apikey", &"***")
            .field("pin", &self.pin().map(|_| "***"))
            .finish()
    }
}

impl Credentials {
    fn apikey(&self) -> &str {
        self.apikey.trim()
    }

    fn pin(&self) -> Option<&str> {
        self.pin.as_deref().map(str::trim).filter(|p| !p.is_empty())
    }

    /// Identifies the credentials of a stored token without keeping them.
    fn fingerprint(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(self.apikey().as_bytes());
        hash.update([0]);
        hash.update(self.pin().unwrap_or_default().as_bytes());
        hash.finalize().into()
    }
}

/// Why a TVDB request brought no answer. The texts name no contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TvdbError {
    /// Key or PIN not accepted (401/403).
    #[error("TVDB hat den Zugang nicht akzeptiert")]
    Unauthorized,
    /// No connection or time limit exceeded.
    #[error("TVDB nicht erreichbar")]
    Unreachable,
    /// Another error status or an unreadable answer.
    #[error("unerwartete Antwort von TVDB")]
    Unexpected,
    /// TVDB answered 404 for the series' details: it does not know it
    /// ([`Tvdb::series_info`] only).
    #[error("Serie bei TVDB nicht gefunden")]
    NotFound,
}

/// An episode list with what is known about its completeness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeList {
    pub episodes: Vec<Episode>,
    /// TVDB announced more pages than [`MAX_PAGES`]: episodes are missing.
    pub truncated: bool,
    /// The English list was needed to fill names or overviews and failed.
    pub degraded: bool,
    /// Ids of the episodes whose name was taken from the English list.
    pub named_from_english: Vec<u64>,
}

/// One episode of a list in a given order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    /// TVDB's episode id (the same in every order).
    pub id: u64,
    pub season: u32,
    pub number: u32,
    pub absolute: Option<u32>,
    /// `None` when TVDB has none in the language.
    pub name: Option<String>,
    /// Air date as TVDB gives it (`2008-01-20`).
    pub aired: Option<String>,
    pub overview: Option<String>,
    /// URL of the episode's still.
    pub image: Option<String>,
    /// Minutes.
    pub runtime: Option<u32>,
}

/// What TVDB knows about a series, with texts in the language asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesInfo {
    pub id: u64,
    pub name: String,
    pub overview: Option<String>,
    /// Year of the first airing (`2008`).
    pub year: Option<String>,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub genres: Vec<String>,
    /// IMDb id (`tt…`).
    pub imdb: Option<String>,
    /// The episode orders TVDB offers (`default`, `dvd`, `absolute`, …).
    pub orders: Vec<String>,
    /// TVDB's status of the series is `Ended`.
    pub ended: bool,
}

struct Token {
    credentials: [u8; 32],
    value: String,
    issued: Instant,
}

/// Series id, order, language.
type ListKey = (u64, String, String);

/// An episode list as cached.
#[derive(Clone)]
struct Listing {
    episodes: Vec<Episode>,
    /// The English fallback was needed but failed: kept only for
    /// [`FAILURE_TTL`], so it is tried again soon.
    degraded: bool,
    /// More pages than [`MAX_PAGES`].
    truncated: bool,
    /// Ids of the episodes named from the English list.
    named_from_english: Vec<u64>,
}

fn listing_ttl(listing: &Listing) -> Duration {
    if listing.degraded {
        FAILURE_TTL
    } else {
        POSITIVE_TTL
    }
}

/// Series id, language.
type InfoKey = (u64, String);

/// Search text (lower case), language.
type SearchKey = (String, String);

/// One hit of a series name search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub id: u64,
    pub name: String,
    /// Year of the first airing.
    pub year: Option<String>,
}

/// Cached lookups of one kind and the ones running now.
struct Lookups<K, T> {
    cache: Mutex<TtlCache<K, Result<T, TvdbError>>>,
    /// The lookups running now. Locked before `cache` wherever both are
    /// held.
    running: Mutex<HashMap<K, Pending<T>>>,
}

/// The result of a running lookup, `None` until it ends.
type Pending<T> = tokio::sync::watch::Receiver<Option<Result<T, TvdbError>>>;

impl<K: Eq + Hash + Clone, T: Clone> Lookups<K, T> {
    fn new(max: usize) -> Self {
        Self {
            cache: Mutex::new(TtlCache::new(max)),
            running: Mutex::new(HashMap::new()),
        }
    }

    /// Keeps `result` for `ttl` (`None`: not at all), except a failure
    /// while an answer is still valid.
    fn store(&self, key: K, result: &Result<T, TvdbError>, ttl: Option<Duration>) {
        let mut cache = self.cache.lock().unwrap();
        let now = Instant::now();
        if result.is_err() && matches!(cache.get(&key, now), Some(Ok(_))) {
            return;
        }
        if let Some(ttl) = ttl {
            cache.insert(key, result.clone(), ttl, now);
        }
    }
}

/// The TVDB client with its token and caches. Clones share everything.
#[derive(Clone)]
pub struct Tvdb {
    base: Url,
    client: Client,
    /// Held during a login, so concurrent requests log in once.
    token: Arc<tokio::sync::Mutex<Option<Token>>>,
    episodes: Arc<Lookups<ListKey, Listing>>,
    infos: Arc<Lookups<InfoKey, SeriesInfo>>,
    searches: Arc<Lookups<SearchKey, Vec<SearchHit>>>,
    /// Remote id → series id.
    remote_ids: Arc<Lookups<String, Option<u64>>>,
    /// Fingerprints of credentials whose login TVDB refused.
    refused: Arc<Mutex<TtlCache<[u8; 32], ()>>>,
}

impl std::fmt::Debug for Tvdb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tvdb")
            .field("base", &self.base.as_str())
            .finish()
    }
}

impl Tvdb {
    /// TVDB at `base`; production uses [`API_BASE`] with the public-only
    /// policy, tests a local mock with `AllowPrivate`.
    pub fn new(base: Url, policy: NetPolicy) -> Self {
        Self {
            base,
            client: crate::net::client(policy, TIMEOUT),
            token: Arc::new(tokio::sync::Mutex::new(None)),
            episodes: Arc::new(Lookups::new(MAX_LISTS)),
            infos: Arc::new(Lookups::new(MAX_INFOS)),
            searches: Arc::new(Lookups::new(MAX_SEARCHES)),
            remote_ids: Arc::new(Lookups::new(MAX_REMOTE_IDS)),
            refused: Arc::new(Mutex::new(TtlCache::new(MAX_REFUSED))),
        }
    }

    /// The connection test: a fresh login (a stored token proves nothing
    /// about the key) and the name of [`CHECK_SERIES`].
    pub async fn check(&self, creds: &Credentials) -> Result<String, TvdbError> {
        {
            let mut slot = self.token.lock().await;
            *slot = None;
            // Always a real try: the key may work again (a renewed
            // subscription); the answer replaces what was remembered.
            self.refused.lock().unwrap().remove(&creds.fingerprint());
            *slot = Some(self.login(creds).await?);
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Series {
            data: Option<SeriesData>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct SeriesData {
            name: Option<String>,
        }
        let id = CHECK_SERIES.to_string();
        let body: Series = self
            .get_json(creds, &["series", &id], &[])
            .await?
            .ok_or(TvdbError::Unexpected)?;
        body.data
            .and_then(|d| d.name)
            .and_then(name)
            .ok_or(TvdbError::Unexpected)
    }

    /// The episodes of a series in `order` with names and overviews in
    /// `lang` (TVDB's three-letter codes, `deu`, `eng`), all pages up to
    /// [`MAX_PAGES`]. What TVDB lacks in `lang` is taken from the English
    /// list (fetched and cached like any other); if that fails, the list is
    /// returned as it is and kept only for [`FAILURE_TTL`].
    /// Waits until `deadline` at most (then [`TvdbError::Unreachable`] while
    /// the list is still fetched and cached in the background; a deadline
    /// already passed starts nothing). An answer is kept for a day, a
    /// failure for [`FAILURE_TTL`], a key TVDB does not accept not at all. A
    /// series TVDB does not know has no episodes; a later page that is
    /// missing is a failure.
    pub async fn series_episodes(
        &self,
        creds: &Credentials,
        series_id: u64,
        order: &str,
        lang: &str,
        deadline: Instant,
    ) -> Result<Vec<Episode>, TvdbError> {
        self.series_episode_list(creds, series_id, order, lang, deadline)
            .await
            .map(|list| list.episodes)
    }

    /// [`Tvdb::series_episodes`] with what is known about the list's
    /// completeness (see [`EpisodeList`]).
    pub async fn series_episode_list(
        &self,
        creds: &Credentials,
        series_id: u64,
        order: &str,
        lang: &str,
        deadline: Instant,
    ) -> Result<EpisodeList, TvdbError> {
        if series_id == 0 || !is_segment(order, 16) || !is_segment(lang, 8) {
            return Err(TvdbError::Unexpected);
        }
        let key: ListKey = (series_id, order.to_owned(), lang.to_owned());
        let (this, creds) = (self.clone(), creds.clone());
        let (order, lang) = (key.1.clone(), key.2.clone());
        let listing = shared(&self.episodes, key, deadline, listing_ttl, async move {
            let (mut list, truncated) = this
                .fetch_episodes(&creds, series_id, &order, &lang)
                .await?;
            let mut degraded = false;
            let mut named_from_english = Vec::new();
            if lang != FALLBACK_LANG
                && list
                    .iter()
                    .any(|e| e.name.is_none() || e.overview.is_none())
            {
                match this.english_episodes(&creds, series_id, &order).await {
                    Ok(english) => named_from_english = fill_from_english(&mut list, &english),
                    Err(error) => {
                        tracing::debug!(
                            series = series_id,
                            %error,
                            "TVDB: englische Ersatzliste fehlt, Liste bleibt ohne Rückfall"
                        );
                        degraded = true;
                    }
                }
            }
            Ok(Listing {
                episodes: list,
                degraded,
                truncated,
                named_from_english,
            })
        })
        .await?;
        Ok(EpisodeList {
            episodes: listing.episodes,
            truncated: listing.truncated,
            degraded: listing.degraded,
            named_from_english: listing.named_from_english,
        })
    }

    /// The English list of the lookup cache, fetched if need be. Bounded by
    /// the time every page of a list may take at most.
    async fn english_episodes(
        &self,
        creds: &Credentials,
        series_id: u64,
        order: &str,
    ) -> Result<Vec<Episode>, TvdbError> {
        let key: ListKey = (series_id, order.to_owned(), FALLBACK_LANG.to_owned());
        let (this, creds, order) = (self.clone(), creds.clone(), order.to_owned());
        shared(
            &self.episodes,
            key,
            Instant::now() + TIMEOUT * MAX_PAGES,
            listing_ttl,
            async move {
                let (episodes, truncated) = this
                    .fetch_episodes(&creds, series_id, &order, FALLBACK_LANG)
                    .await?;
                Ok(Listing {
                    episodes,
                    degraded: false,
                    truncated,
                    named_from_english: Vec::new(),
                })
            },
        )
        .await
        .map(|listing| listing.episodes)
    }

    /// The details of a series with name and overview in `lang` (else
    /// English, else the original). Waits until `deadline` at most, like
    /// [`Tvdb::series_episodes`]; an answer is kept for a day, a failure for
    /// [`FAILURE_TTL`], a key TVDB does not accept not at all. A series TVDB
    /// does not know is a failure.
    pub async fn series_info(
        &self,
        creds: &Credentials,
        series_id: u64,
        lang: &str,
        deadline: Instant,
    ) -> Result<SeriesInfo, TvdbError> {
        if series_id == 0 || !is_segment(lang, 8) {
            return Err(TvdbError::Unexpected);
        }
        let (this, creds, lang_owned) = (self.clone(), creds.clone(), lang.to_owned());
        shared(
            &self.infos,
            (series_id, lang.to_owned()),
            deadline,
            |_| POSITIVE_TTL,
            async move { this.fetch_series_info(&creds, series_id, &lang_owned).await },
        )
        .await
    }

    async fn fetch_series_info(
        &self,
        creds: &Credentials,
        series_id: u64,
        lang: &str,
    ) -> Result<SeriesInfo, TvdbError> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Answer {
            data: Option<RawSeries>,
        }
        let id = series_id.to_string();
        let body: Answer = self
            .get_json(
                creds,
                &["series", &id, "extended"],
                // No `short=true`: it leaves out the artworks (background).
                &[("meta", "translations")],
            )
            .await?
            .ok_or(TvdbError::NotFound)?;
        body.data
            .and_then(|raw| raw.into_info(series_id, lang))
            .ok_or_else(|| {
                tracing::warn!(series = series_id, "TVDB-Serie ohne Namen beantwortet");
                TvdbError::Unexpected
            })
    }

    async fn fetch_episodes(
        &self,
        creds: &Credentials,
        series_id: u64,
        order: &str,
        lang: &str,
    ) -> Result<(Vec<Episode>, bool), TvdbError> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Page {
            data: Option<PageData>,
            links: Option<Links>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct PageData {
            episodes: Option<Vec<RawEpisode>>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Links {
            next: Option<String>,
        }
        let id = series_id.to_string();
        let mut all = Vec::new();
        for page in 0..MAX_PAGES {
            let number = page.to_string();
            let Some(body) = self
                .get_json::<Page>(
                    creds,
                    &["series", &id, "episodes", order, lang],
                    &[("page", &number)],
                )
                .await?
            else {
                // An unknown series has no episodes; a page announced but
                // missing would shorten the list without notice.
                if page > 0 {
                    tracing::warn!(
                        series = series_id,
                        page,
                        "TVDB-Folgenliste: angekündigte Seite fehlt"
                    );
                    return Err(TvdbError::Unexpected);
                }
                return Ok((all, false));
            };
            let episodes = body.data.and_then(|d| d.episodes).unwrap_or_default();
            all.extend(episodes.into_iter().filter_map(RawEpisode::into_episode));
            // The next page is asked for by number, never at the given URL.
            if body
                .links
                .and_then(|l| l.next)
                .is_none_or(|next| next.trim().is_empty())
            {
                return Ok((all, false));
            }
        }
        tracing::warn!(
            series = series_id,
            pages = MAX_PAGES,
            "TVDB-Folgenliste nach der Höchstzahl an Seiten abgeschnitten"
        );
        Ok((all, true))
    }

    /// The series whose name matches `query` (at most [`MAX_HITS`], TVDB's
    /// order), with names in `lang` where TVDB has them. Waits until
    /// `deadline` at most, like [`Tvdb::series_episodes`]; an answer is
    /// kept for a day, a failure for [`FAILURE_TTL`], a key TVDB does not
    /// accept not at all. A blank or overlong query finds nothing.
    pub async fn search_series(
        &self,
        creds: &Credentials,
        query: &str,
        lang: &str,
        deadline: Instant,
    ) -> Result<Vec<SearchHit>, TvdbError> {
        let query: String = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS || !is_segment(lang, 8) {
            return Ok(Vec::new());
        }
        let key: SearchKey = (query.to_lowercase(), lang.to_owned());
        let (this, creds, lang) = (self.clone(), creds.clone(), lang.to_owned());
        shared(
            &self.searches,
            key,
            deadline,
            |_| POSITIVE_TTL,
            async move { this.fetch_search(&creds, &query, &lang).await },
        )
        .await
    }

    async fn fetch_search(
        &self,
        creds: &Credentials,
        query: &str,
        lang: &str,
    ) -> Result<Vec<SearchHit>, TvdbError> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Found {
            data: Option<Vec<RawHit>>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct RawHit {
            tvdb_id: Option<serde_json::Value>,
            name: Option<String>,
            year: Option<serde_json::Value>,
            translations: Option<HashMap<String, String>>,
        }
        let body: Option<Found> = self
            .get_json(creds, &["search"], &[("query", query), ("type", "series")])
            .await?;
        Ok(body
            .and_then(|b| b.data)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|hit| {
                let id = match hit.tvdb_id? {
                    serde_json::Value::String(text) => text.trim().parse::<u64>().ok()?,
                    serde_json::Value::Number(number) => number.as_u64()?,
                    _ => return None,
                };
                let translated = hit.translations.and_then(|mut t| t.remove(lang));
                let name = translated
                    .and_then(name)
                    .or_else(|| hit.name.and_then(name))?;
                let year = match hit.year {
                    Some(serde_json::Value::String(text)) => Some(text),
                    Some(serde_json::Value::Number(number)) => Some(number.to_string()),
                    _ => None,
                }
                .and_then(year_text);
                (id > 0).then_some(SearchHit { id, name, year })
            })
            .take(MAX_HITS)
            .collect())
    }

    /// The TVDB id of the series with this IMDb (`tt…`) or TMDB id; `None`
    /// when TVDB knows none (or only a movie or episode) and for ids that
    /// are no plain id. Waits until `deadline` at most, like
    /// [`Tvdb::series_episodes`]; a series is kept for 7 days, "none" for a
    /// day, a failure for [`FAILURE_TTL`], a key TVDB does not accept not at
    /// all.
    pub async fn series_for_remote_id(
        &self,
        creds: &Credentials,
        remote_id: &str,
        deadline: Instant,
    ) -> Result<Option<u64>, TvdbError> {
        let remote_id = remote_id.trim();
        if !is_segment(remote_id, 32) {
            return Ok(None);
        }
        let (this, creds, id) = (self.clone(), creds.clone(), remote_id.to_owned());
        let found_ttl = |found: &Option<u64>| {
            if found.is_some() {
                REMOTE_ID_TTL
            } else {
                NO_SERIES_TTL
            }
        };
        shared(
            &self.remote_ids,
            remote_id.to_owned(),
            deadline,
            found_ttl,
            async move { this.fetch_series_for_remote_id(&creds, &id).await },
        )
        .await
    }

    async fn fetch_series_for_remote_id(
        &self,
        creds: &Credentials,
        remote_id: &str,
    ) -> Result<Option<u64>, TvdbError> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Found {
            data: Option<Vec<Hit>>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Hit {
            series: Option<IdOnly>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct IdOnly {
            id: u64,
        }
        let body: Option<Found> = self
            .get_json(creds, &["search", "remoteid", remote_id], &[])
            .await?;
        Ok(body
            .and_then(|b| b.data)
            .unwrap_or_default()
            .into_iter()
            .find_map(|hit| hit.series.map(|s| s.id).filter(|id| *id > 0)))
    }

    /// The stored token of `creds`, else a new login. `stale` is a token TVDB
    /// just refused: it is not handed out again.
    async fn token(&self, creds: &Credentials, stale: Option<&str>) -> Result<String, TvdbError> {
        let fingerprint = creds.fingerprint();
        let mut slot = self.token.lock().await;
        if let Some(token) = slot.as_ref()
            && token.credentials == fingerprint
            && token.issued.elapsed() < TOKEN_MAX_AGE
            && stale != Some(token.value.as_str())
        {
            return Ok(token.value.clone());
        }
        // Other credentials, expired or refused: never used again.
        *slot = None;
        if self
            .refused
            .lock()
            .unwrap()
            .get(&fingerprint, Instant::now())
            .is_some()
        {
            return Err(TvdbError::Unauthorized);
        }
        let token = self.login(creds).await?;
        let value = token.value.clone();
        *slot = Some(token);
        Ok(value)
    }

    async fn login(&self, creds: &Credentials) -> Result<Token, TvdbError> {
        #[derive(serde::Serialize)]
        struct Login<'a> {
            apikey: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            pin: Option<&'a str>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Answer {
            data: Option<AnswerData>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct AnswerData {
            token: String,
        }
        if creds.apikey().is_empty() {
            return Err(TvdbError::Unauthorized);
        }
        let url = self.url(&["login"], &[])?;
        let body = Login {
            apikey: creds.apikey(),
            pin: creds.pin(),
        };
        let resp = self
            .client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(unreachable)?;
        if let Err(e) = check_status(resp.status(), "Anmeldung") {
            if e == TvdbError::Unauthorized {
                self.refused.lock().unwrap().insert(
                    creds.fingerprint(),
                    (),
                    FAILURE_TTL,
                    Instant::now(),
                );
            }
            return Err(e);
        }
        let answer: Answer = resp.json().await.map_err(unreadable)?;
        let value = answer
            .data
            .map(|d| d.token)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                tracing::warn!("TVDB-Anmeldung ohne Token beantwortet");
                TvdbError::Unexpected
            })?;
        Ok(Token {
            credentials: creds.fingerprint(),
            value,
            issued: Instant::now(),
        })
    }

    /// GET `segments` with `query` and the token: `Ok(Some(body))` on
    /// success, `Ok(None)` on 404. A 401 renews the token once and repeats
    /// the request; a second 401 is [`TvdbError::Unauthorized`].
    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        creds: &Credentials,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Option<T>, TvdbError> {
        let url = self.url(segments, query)?;
        let mut token = self.token(creds, None).await?;
        let mut renewed = false;
        loop {
            let resp = self
                .client
                .get(url.clone())
                .bearer_auth(&token)
                .send()
                .await
                .map_err(unreachable)?;
            match resp.status() {
                StatusCode::UNAUTHORIZED if !renewed => {
                    renewed = true;
                    token = self.token(creds, Some(&token)).await?;
                    continue;
                }
                StatusCode::NOT_FOUND => return Ok(None),
                status => check_status(status, "Abfrage")?,
            }
            return resp.json().await.map(Some).map_err(unreadable);
        }
    }

    fn url(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Url, TvdbError> {
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|()| TvdbError::Unexpected)?
            .pop_if_empty()
            .extend(segments);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }
}

/// The cached result of `key`, else the result of the lookup running for
/// it, else of `fetch` started now as a background task that caches its
/// outcome ([`cache_ttl`]). Waits until `deadline` at most: then
/// [`TvdbError::Unreachable`], not cached, while the lookup goes on. A
/// deadline already passed starts nothing.
async fn shared<K, T>(
    lookups: &Arc<Lookups<K, T>>,
    key: K,
    deadline: Instant,
    found_ttl: fn(&T) -> Duration,
    fetch: impl Future<Output = Result<T, TvdbError>> + Send + 'static,
) -> Result<T, TvdbError>
where
    K: Eq + Hash + Clone + Send + Sync + 'static,
    T: Clone + Send + Sync + 'static,
{
    let mut result = {
        let mut running = lookups.running.lock().unwrap();
        if let Some(hit) = lookups.cache.lock().unwrap().get(&key, Instant::now()) {
            return hit;
        }
        match running.get(&key) {
            Some(result) => result.clone(),
            None => {
                if Instant::now() >= deadline {
                    return Err(TvdbError::Unreachable);
                }
                let (tx, rx) = tokio::sync::watch::channel(None);
                running.insert(key.clone(), rx.clone());
                let marker = RunningMarker {
                    lookups: Arc::clone(lookups),
                    key: Some(key),
                };
                tokio::spawn(async move {
                    let result = fetch.await;
                    marker.finish(&result, cache_ttl(&result, found_ttl));
                    // Nobody waiting any more is fine.
                    let _ = tx.send(Some(result));
                });
                rx
            }
        }
    };
    match tokio::time::timeout_at(deadline.into(), result.wait_for(Option::is_some)).await {
        Ok(Ok(done)) => done.clone().unwrap_or(Err(TvdbError::Unexpected)),
        // The task ended without a result (runtime shutting down).
        Ok(Err(_)) => Err(TvdbError::Unexpected),
        Err(_) => {
            crate::addon::note_cut_off();
            tracing::debug!("TVDB-Abfrage läuft über das Zeitlimit hinaus im Hintergrund weiter");
            Err(TvdbError::Unreachable)
        }
    }
}

/// The `running` entry of one lookup task. The task ends through
/// [`RunningMarker::finish`]; when it ends any other way (a panic, or
/// dropped with the runtime) the entry goes on drop, so the key is never
/// blocked until a restart. Waiters then see the channel closed.
struct RunningMarker<K: Eq + Hash, T> {
    lookups: Arc<Lookups<K, T>>,
    /// `None` once finished.
    key: Option<K>,
}

impl<K: Eq + Hash + Clone, T: Clone> RunningMarker<K, T> {
    /// Caches `result` (see [`Lookups::store`]) and removes the entry under
    /// one lock: a caller finds the lookup either running or cached.
    fn finish(mut self, result: &Result<T, TvdbError>, ttl: Option<Duration>) {
        let Some(key) = self.key.take() else {
            return;
        };
        let mut running = self.lookups.running.lock().unwrap();
        self.lookups.store(key.clone(), result, ttl);
        running.remove(&key);
    }
}

impl<K: Eq + Hash, T> Drop for RunningMarker<K, T> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            // Never panics here: a poisoned lock still gets the entry removed.
            let mut running = self
                .lookups
                .running
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            running.remove(&key);
        }
    }
}

/// How long a lookup's `result` is kept: `found_ttl` for an answer,
/// [`FAILURE_TTL`] for a failure, not at all for a key TVDB does not accept
/// (another key may work).
fn cache_ttl<T>(result: &Result<T, TvdbError>, found_ttl: fn(&T) -> Duration) -> Option<Duration> {
    match result {
        Ok(found) => Some(found_ttl(found)),
        Err(TvdbError::Unauthorized) => None,
        Err(_) => Some(FAILURE_TTL),
    }
}

/// 401/403 → unauthorized, any other error status → unexpected; logged
/// with the status only.
fn check_status(status: StatusCode, what: &str) -> Result<(), TvdbError> {
    if status.is_success() {
        return Ok(());
    }
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        tracing::warn!(%status, what, "TVDB-Zugang nicht akzeptiert");
        return Err(TvdbError::Unauthorized);
    }
    tracing::warn!(%status, what, "TVDB-Anfrage fehlgeschlagen");
    Err(TvdbError::Unexpected)
}

fn unreachable(e: reqwest::Error) -> TvdbError {
    tracing::warn!(error = %e.without_url(), "TVDB nicht erreichbar");
    TvdbError::Unreachable
}

fn unreadable(e: reqwest::Error) -> TvdbError {
    if e.is_timeout() {
        return unreachable(e);
    }
    // Only the class: a decoding message can quote the answer.
    let class = if e.is_decode() {
        "decode"
    } else if e.is_body() {
        "body"
    } else {
        "other"
    };
    tracing::warn!(class, "TVDB-Antwort nicht lesbar");
    TvdbError::Unexpected
}

/// An order, language or remote id: one plain path segment.
fn is_segment(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// An IMDb id: `tt` and 1 to 12 digits.
fn is_imdb_id(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|n| (1..=12).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A year as four digits, nothing else.
fn year_text(value: String) -> Option<String> {
    let year = value.trim();
    (year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit())).then(|| year.to_owned())
}

/// Trimmed, without control characters, at most [`MAX_NAME_CHARS`];
/// `None` when empty.
fn name(value: String) -> Option<String> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Trimmed, without control characters except line breaks, at most
/// [`MAX_OVERVIEW_CHARS`]; `None` when empty.
fn overview(value: String) -> Option<String> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(MAX_OVERVIEW_CHARS)
        .collect();
    let cleaned = cleaned.trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// An image URL: absolute `http(s)`, or a TVDB path made absolute; `None`
/// for anything else or too long.
fn image_url(value: String) -> Option<String> {
    let value = value.trim();
    let url = if value.starts_with("https://") || value.starts_with("http://") {
        value.to_owned()
    } else if value.starts_with('/') && !value.starts_with("//") {
        format!("{ARTWORK_BASE}{value}")
    } else {
        return None;
    };
    (url.len() <= MAX_URL_BYTES && !url.chars().any(char::is_control)).then_some(url)
}

/// Fills names and overviews TVDB lacks in the asked language from the
/// English list (matched by episode id).
/// Returns the ids of the episodes whose name was filled.
fn fill_from_english(list: &mut [Episode], english: &[Episode]) -> Vec<u64> {
    let by_id: HashMap<u64, &Episode> = english.iter().map(|e| (e.id, e)).collect();
    let mut named = Vec::new();
    for episode in list {
        let Some(en) = by_id.get(&episode.id) else {
            continue;
        };
        if episode.name.is_none() && en.name.is_some() {
            episode.name.clone_from(&en.name);
            named.push(episode.id);
        }
        if episode.overview.is_none() {
            episode.overview.clone_from(&en.overview);
        }
    }
    named
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawEpisode {
    id: Option<u64>,
    season_number: Option<u32>,
    number: Option<u32>,
    absolute_number: Option<u32>,
    name: Option<String>,
    aired: Option<String>,
    overview: Option<String>,
    image: Option<String>,
    runtime: Option<u32>,
}

impl RawEpisode {
    /// `None` without id, season or number; an absolute number 0 is none.
    fn into_episode(self) -> Option<Episode> {
        Some(Episode {
            id: self.id.filter(|id| *id > 0)?,
            season: self.season_number?,
            number: self.number?,
            absolute: self.absolute_number.filter(|n| *n > 0),
            name: self.name.and_then(name),
            aired: self
                .aired
                .map(|a| a.trim().chars().take(32).collect::<String>())
                .filter(|a| !a.is_empty()),
            overview: self.overview.and_then(overview),
            image: self.image.and_then(image_url),
            runtime: self.runtime.filter(|m| *m > 0),
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawSeries {
    name: Option<String>,
    overview: Option<String>,
    image: Option<String>,
    year: Option<String>,
    first_aired: Option<String>,
    artworks: Option<Vec<RawArtwork>>,
    genres: Option<Vec<RawGenre>>,
    remote_ids: Option<Vec<RawRemoteId>>,
    season_types: Option<Vec<RawSeasonType>>,
    translations: Option<RawTranslations>,
    status: Option<RawStatus>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawStatus {
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawArtwork {
    image: Option<String>,
    #[serde(rename = "type")]
    kind: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawGenre {
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawRemoteId {
    id: Option<String>,
    source_name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawSeasonType {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawTranslations {
    name_translations: Option<Vec<RawTranslation>>,
    overview_translations: Option<Vec<RawTranslation>>,
}

/// A translated name or overview; TVDB calls the text `name` in one list
/// and `overview` in the other (an entry may carry both).
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawTranslation {
    language: Option<String>,
    name: Option<String>,
    overview: Option<String>,
}

/// TVDB artwork type of a series background.
const ARTWORK_BACKGROUND: u32 = 3;
/// TVDB artwork type of a series poster.
const ARTWORK_POSTER: u32 = 2;

/// The text in `lang`, else in English; `None` when neither has one.
/// `field` picks the text of the list's own kind (name or overview); an
/// empty text does not count.
fn translated(
    list: Option<&[RawTranslation]>,
    lang: &str,
    field: fn(&RawTranslation) -> Option<&String>,
) -> Option<String> {
    let text = |code: &str| {
        list?
            .iter()
            .filter(|t| t.language.as_deref() == Some(code))
            .filter_map(field)
            .find(|text| !text.trim().is_empty())
            .cloned()
    };
    text(lang).or_else(|| text(FALLBACK_LANG))
}

impl RawSeries {
    /// `None` without any usable name.
    fn into_info(self, id: u64, lang: &str) -> Option<SeriesInfo> {
        let translations = self.translations.unwrap_or_default();
        let names = translations.name_translations.as_deref();
        let overviews = translations.overview_translations.as_deref();
        let title = translated(names, lang, |t| t.name.as_ref())
            .and_then(name)
            .or_else(|| self.name.and_then(name))?;
        let overview = translated(overviews, lang, |t| t.overview.as_ref())
            .and_then(overview)
            .or_else(|| self.overview.and_then(overview));
        let artworks = self.artworks.unwrap_or_default();
        let artwork = |kind: u32| {
            artworks
                .iter()
                .filter(|a| a.kind == Some(kind))
                .find_map(|a| a.image.clone().and_then(image_url))
        };
        let poster = self
            .image
            .and_then(image_url)
            .or_else(|| artwork(ARTWORK_POSTER));
        let year = [self.year, self.first_aired]
            .into_iter()
            .flatten()
            .map(|y| y.trim().chars().take(4).collect::<String>())
            .find(|y| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit()));
        let imdb = self
            .remote_ids
            .unwrap_or_default()
            .into_iter()
            .filter(|r| {
                r.source_name
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("imdb"))
            })
            // Only a real IMDb id (`tt` and digits): it becomes part of
            // ids and requests (`tt…:tvdb:…`).
            .find_map(|r| r.id.map(|i| i.trim().to_owned()).filter(|i| is_imdb_id(i)));
        let mut orders: Vec<String> = Vec::new();
        for kind in self
            .season_types
            .unwrap_or_default()
            .into_iter()
            .filter_map(|t| t.kind)
        {
            if is_segment(&kind, 16) && !orders.contains(&kind) {
                orders.push(kind);
            }
        }
        Some(SeriesInfo {
            id,
            name: title,
            overview,
            year,
            poster,
            background: artwork(ARTWORK_BACKGROUND),
            genres: self
                .genres
                .unwrap_or_default()
                .into_iter()
                .filter_map(|g| g.name.and_then(name))
                .collect(),
            imdb,
            orders,
            ended: self
                .status
                .and_then(|s| s.name)
                .is_some_and(|n| n.trim().eq_ignore_ascii_case("ended")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_never_replaces_a_valid_answer() {
        let lookups: Lookups<u64, Option<u64>> = Lookups::new(4);
        lookups.store(1, &Ok(Some(7)), Some(POSITIVE_TTL));
        lookups.store(1, &Err(TvdbError::Unreachable), Some(FAILURE_TTL));
        lookups.store(1, &Err(TvdbError::Unauthorized), None);
        let now = Instant::now();
        assert_eq!(
            lookups.cache.lock().unwrap().get(&1, now),
            Some(Ok(Some(7)))
        );
        // A newer answer does replace it; a failure is kept without one.
        lookups.store(1, &Ok(None), Some(POSITIVE_TTL));
        lookups.store(2, &Err(TvdbError::Unexpected), Some(FAILURE_TTL));
        let mut cache = lookups.cache.lock().unwrap();
        assert_eq!(cache.get(&1, now), Some(Ok(None)));
        assert_eq!(cache.get(&2, now), Some(Err(TvdbError::Unexpected)));
    }

    async fn crashing_fetch() -> Result<u64, TvdbError> {
        panic!("Testabsturz eines TVDB-Abrufs")
    }

    #[tokio::test]
    async fn crashed_lookup_frees_its_key() {
        let lookups: Arc<Lookups<u64, u64>> = Arc::new(Lookups::new(4));
        let later = Instant::now() + Duration::from_secs(5);
        let crashed = shared(&lookups, 1, later, |_| POSITIVE_TTL, crashing_fetch()).await;
        assert_eq!(crashed, Err(TvdbError::Unexpected));
        assert!(lookups.running.lock().unwrap().is_empty());
        // Nothing cached, nothing blocked: the next caller fetches again.
        let again = shared(&lookups, 1, later, |_| POSITIVE_TTL, async { Ok(7) }).await;
        assert_eq!(again, Ok(7));
        assert!(lookups.running.lock().unwrap().is_empty());
    }
}
