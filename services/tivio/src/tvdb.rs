//! TVDB API v4 (`https://api4.thetvdb.com/v4`): the connection test, the
//! episode lists of a series in an order TVDB offers (`default`, `official`,
//! `dvd`, `absolute`, …) and the series of an IMDb/TMDB id.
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
//! [`Tvdb::series_for_remote_id`]) wait at most until a deadline the caller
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
}

struct Token {
    credentials: [u8; 32],
    value: String,
    issued: Instant,
}

/// Series id, order, language.
type ListKey = (u64, String, String);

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
    episodes: Arc<Lookups<ListKey, Vec<Episode>>>,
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

    /// The episodes of a series in `order` with names in `lang` (TVDB's
    /// three-letter codes, `deu`, `eng`), all pages up to [`MAX_PAGES`].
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
        if series_id == 0 || !is_segment(order, 16) || !is_segment(lang, 8) {
            return Err(TvdbError::Unexpected);
        }
        let key: ListKey = (series_id, order.to_owned(), lang.to_owned());
        let (this, creds) = (self.clone(), creds.clone());
        let (order, lang) = (key.1.clone(), key.2.clone());
        shared(
            &self.episodes,
            key,
            deadline,
            |_| POSITIVE_TTL,
            async move { this.fetch_episodes(&creds, series_id, &order, &lang).await },
        )
        .await
    }

    async fn fetch_episodes(
        &self,
        creds: &Credentials,
        series_id: u64,
        order: &str,
        lang: &str,
    ) -> Result<Vec<Episode>, TvdbError> {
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
                return Ok(all);
            };
            let episodes = body.data.and_then(|d| d.episodes).unwrap_or_default();
            all.extend(episodes.into_iter().filter_map(RawEpisode::into_episode));
            // The next page is asked for by number, never at the given URL.
            if body
                .links
                .and_then(|l| l.next)
                .is_none_or(|next| next.trim().is_empty())
            {
                return Ok(all);
            }
        }
        tracing::warn!(
            series = series_id,
            pages = MAX_PAGES,
            "TVDB-Folgenliste nach der Höchstzahl an Seiten abgeschnitten"
        );
        Ok(all)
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

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawEpisode {
    id: Option<u64>,
    season_number: Option<u32>,
    number: Option<u32>,
    absolute_number: Option<u32>,
    name: Option<String>,
    aired: Option<String>,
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
