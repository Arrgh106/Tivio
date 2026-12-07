//! Lists kept at MDBList, Trakt and TMDB: the titles of a list, in the
//! list's order, for the home-screen rows ([`crate::home_source::Source::List`]).
//!
//! Every request goes to one of three fixed hosts and its address is built
//! from the provider and the re-validated list id only, never from the
//! address Root pasted (no SSRF through a stored URL). At most [`MAX_ITEMS`]
//! titles are read; a list is fresh for [`FRESH_TTL`], and when the provider
//! fails the last list is served for up to [`LAST_GOOD_TTL`]. One request
//! per list at a time ([`crate::flight`]); TMDB goes through the shared
//! client's bulk lane and pacer.
//!
//! The MDBList key is part of the request address and the Trakt client id a
//! header: errors are logged and returned without either.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;

use crate::AppState;
use crate::home_source::{ListProvider, parse_list_url};
use crate::net::NetPolicy;
use crate::tmdb::{Failure, Lane, TtlCache};
use crate::tmdb_discover::{self as discover, Kind};

/// Most titles read from one list.
pub const MAX_ITEMS: usize = 500;
/// How long a list is used without asking the provider.
pub const FRESH_TTL: Duration = Duration::from_secs(3 * 3600);
/// How long a list is kept to serve while the provider fails.
pub const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long a failure is remembered (nobody asks again meanwhile).
const FAILURE_TTL: Duration = Duration::from_secs(60);
/// Lists kept.
const CACHE_MAX: usize = 256;
/// One HTTP request of MDBList or Trakt.
const TIMEOUT: Duration = Duration::from_secs(8);
/// Most requests for one list (the provider's pages).
const MAX_PAGES: usize = 30;
/// Longest list name kept (characters).
const MAX_NAME_CHARS: usize = 200;

pub const MDBLIST_BASE: &str = "https://api.mdblist.com/";
pub const TRAKT_BASE: &str = "https://api.trakt.tv/";

/// A title of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub kind: Kind,
    pub imdb: Option<String>,
    pub tmdb: Option<u64>,
    pub tvdb: Option<u64>,
    /// Position in the list, from 1.
    pub rank: u32,
}

/// A list: its name at the provider (empty when unknown) and its titles.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListPage {
    pub name: String,
    pub items: Vec<ListItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListError {
    /// No key, the key is not accepted, or the list is private.
    NoAccess,
    /// The list does not exist (any more), or the id is not one.
    NotFound,
    /// Unreachable, rate limited, another error or an unreadable answer.
    Unreachable,
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ListError::NoAccess => "kein Zugriff auf die Liste",
            ListError::NotFound => "Liste nicht gefunden",
            ListError::Unreachable => "Listenanbieter nicht erreichbar",
        })
    }
}

impl std::error::Error for ListError {}

/// The HTTP client of MDBList and Trakt with their base addresses.
pub struct Lists {
    mdblist: Url,
    trakt: Url,
    client: Client,
}

impl std::fmt::Debug for Lists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lists")
            .field("mdblist", &self.mdblist.as_str())
            .field("trakt", &self.trakt.as_str())
            .finish()
    }
}

impl Lists {
    /// The production hosts, public addresses only.
    pub fn standard() -> Self {
        Self::new(
            MDBLIST_BASE.parse().expect("static MDBList URL"),
            TRAKT_BASE.parse().expect("static Trakt URL"),
            NetPolicy::Public,
        )
    }

    /// Other base addresses; tests pass local mocks with `AllowPrivate`.
    pub fn new(mdblist: Url, trakt: Url, policy: NetPolicy) -> Self {
        Self {
            mdblist,
            trakt,
            client: crate::net::client(policy, TIMEOUT),
        }
    }

    /// The connection test of a Trakt client id: one trending list with the
    /// id as header. Errors are logged and returned without the id.
    pub async fn check_trakt(&self, client_id: &str) -> Result<(), crate::key_check::CheckError> {
        use crate::key_check::{self, CheckError};
        let client_id = client_id.trim();
        let mut value = HeaderValue::from_str(client_id)
            .ok()
            .filter(|_| !client_id.is_empty())
            .ok_or(CheckError::Unauthorized)?;
        value.set_sensitive(true);
        let url = address(&self.trakt, &["lists", "trending"], &[("limit", "1")])
            .map_err(|_| CheckError::Unexpected)?;
        let resp = self
            .client
            .get(url)
            .header("trakt-api-key", value)
            .header("trakt-api-version", "2")
            .send()
            .await
            .map_err(|e| key_check::unreachable("Trakt", e))?;
        key_check::check_status("Trakt", resp.status())
    }
}

#[derive(Clone)]
struct Entry {
    page: Arc<ListPage>,
    fresh_until: Instant,
}

type CacheKey = (ListProvider, String);

static LISTS: Mutex<Option<TtlCache<CacheKey, Entry>>> = Mutex::new(None);
static FAILURES: Mutex<Option<TtlCache<CacheKey, ListError>>> = Mutex::new(None);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn stored(key: &CacheKey, now: Instant) -> Option<Entry> {
    locked(&LISTS)
        .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
        .get(key, now)
}

fn failed(key: &CacheKey, now: Instant) -> Option<ListError> {
    locked(&FAILURES)
        .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
        .get(key, now)
}

/// Drops the remembered failures (the 60 s memo) of all lists of `provider`,
/// e.g. after Root saved its key; stored lists stay.
pub fn forget_failures(provider: ListProvider) {
    if let Some(cache) = locked(&FAILURES).as_mut() {
        cache.retain(|key, _| key.0 != provider);
    }
}

/// Drops the stored list (also the last good one) and failure of a list, so
/// the next [`fetch`] asks the provider.
pub fn forget(provider: ListProvider, id: &str) {
    let key = (provider, id.to_owned());
    if let Some(cache) = locked(&LISTS).as_mut() {
        cache.remove(&key);
    }
    if let Some(cache) = locked(&FAILURES).as_mut() {
        cache.remove(&key);
    }
}

/// The list `id` of `provider` as of now: fresh from the cache, else asked
/// at the provider (with the key Root saved: MDBList's standard key, Trakt's
/// client id, TMDB's key), else (provider failing) the last good list.
/// Gives up at `deadline`; the work then goes on no further.
pub async fn fetch(
    state: &AppState,
    provider: ListProvider,
    id: &str,
    deadline: Instant,
) -> Result<ListPage, ListError> {
    let key = (provider, id.to_owned());
    // A cached list needs no key.
    if let Some(e) = stored(&key, Instant::now()).filter(|e| Instant::now() < e.fresh_until) {
        return Ok((*e.page).clone());
    }
    let secret = key_of(state, provider).await;
    fetch_with(state, provider, id, secret.as_deref(), deadline).await
}

/// [`fetch`] with the key given (`None`: no key saved).
pub async fn fetch_with(
    state: &AppState,
    provider: ListProvider,
    id: &str,
    secret: Option<&str>,
    deadline: Instant,
) -> Result<ListPage, ListError> {
    let key = (provider, id.to_owned());
    let now = Instant::now();
    if let Some(e) = stored(&key, now).filter(|e| now < e.fresh_until) {
        return Ok((*e.page).clone());
    }
    if let Some(error) = failed(&key, now) {
        return last_good(&key, error);
    }
    let work = async {
        let _flight =
            crate::flight::single_flight(format!("list:{}:{id}", provider.as_str())).await;
        // The request we waited for may have filled the cache.
        let now = Instant::now();
        if let Some(e) = stored(&key, now).filter(|e| now < e.fresh_until) {
            return Ok((*e.page).clone());
        }
        if let Some(error) = failed(&key, now) {
            return last_good(&key, error);
        }
        match fetch_fresh(state, provider, id, secret).await {
            Ok(page) => {
                let now = Instant::now();
                locked(&LISTS)
                    .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
                    .insert(
                        key.clone(),
                        Entry {
                            page: Arc::new(page.clone()),
                            fresh_until: now + FRESH_TTL,
                        },
                        LAST_GOOD_TTL,
                        now,
                    );
                if let Some(cache) = locked(&FAILURES).as_mut() {
                    cache.remove(&key);
                }
                Ok(page)
            }
            Err(error) => {
                locked(&FAILURES)
                    .get_or_insert_with(|| TtlCache::new(CACHE_MAX))
                    .insert(key.clone(), error, FAILURE_TTL, Instant::now());
                last_good(&key, error)
            }
        }
    };
    let until = tokio::time::Instant::from_std(deadline);
    match tokio::time::timeout_at(until, work).await {
        Ok(result) => result,
        Err(_) => last_good(&key, ListError::Unreachable),
    }
}

/// The last good list of `key`, else `error`.
fn last_good(key: &CacheKey, error: ListError) -> Result<ListPage, ListError> {
    match stored(key, Instant::now()) {
        Some(e) => Ok((*e.page).clone()),
        None => Err(error),
    }
}

/// Whether Tivio has what `provider` needs to read lists (MDBList's key,
/// Trakt's client id, TMDB's key); for Root's hints.
pub async fn has_key(state: &AppState, provider: ListProvider) -> bool {
    key_of(state, provider).await.is_some()
}

/// The saved key of `provider`; `None` without one.
async fn key_of(state: &AppState, provider: ListProvider) -> Option<String> {
    let secret = &state.config.secret_key;
    match provider {
        ListProvider::Mdblist => {
            match crate::integrations::store::standard_key(&state.db, secret, "mdblist").await {
                Ok(key) => key,
                Err(_) => {
                    tracing::warn!(error = "database", "MDBList-Schlüssel nicht lesbar");
                    None
                }
            }
        }
        ListProvider::Trakt => {
            match crate::tivio_keys::get(&state.db, secret, crate::tivio_keys::TRAKT_CLIENT_ID)
                .await
            {
                Ok(crate::tivio_keys::KeyState::Present(key)) => Some(key),
                Ok(_) => None,
                Err(_) => {
                    tracing::warn!(error = "database", "Trakt-Client-ID nicht lesbar");
                    None
                }
            }
        }
        ListProvider::Tmdb => discover::api_key(state).await.ok(),
    }
    .map(|k| k.trim().to_owned())
    .filter(|k| !k.is_empty())
}

async fn fetch_fresh(
    state: &AppState,
    provider: ListProvider,
    id: &str,
    secret: Option<&str>,
) -> Result<ListPage, ListError> {
    let id = valid_id(provider, id).ok_or(ListError::NotFound)?;
    let secret = secret
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .ok_or(ListError::NoAccess)?;
    match provider {
        ListProvider::Mdblist => mdblist(&state.lists, &id, secret).await,
        ListProvider::Trakt => trakt(&state.lists, &id, secret).await,
        ListProvider::Tmdb => tmdb(state, &id, secret).await,
    }
}

/// `id` as [`parse_list_url`] would give it for `provider`, else `None`.
fn valid_id(provider: ListProvider, id: &str) -> Option<String> {
    let url = match provider {
        ListProvider::Mdblist => format!("mdblist.com/lists/{id}"),
        ListProvider::Trakt => {
            let (user, slug) = id.split_once('/')?;
            format!("trakt.tv/users/{user}/lists/{slug}")
        }
        ListProvider::Tmdb => format!("themoviedb.org/list/{id}"),
    };
    match parse_list_url(&url) {
        Some((p, parsed)) if p == provider && parsed == id => Some(parsed),
        _ => None,
    }
}

/// `base` with `segments` as its path and `query`.
fn address(base: &Url, segments: &[&str], query: &[(&str, &str)]) -> Result<Url, ListError> {
    let mut url = base.clone();
    url.set_query(None);
    url.path_segments_mut()
        .map_err(|()| ListError::Unreachable)?
        .pop_if_empty()
        .extend(segments);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (name, value) in query {
            pairs.append_pair(name, value);
        }
    }
    Ok(url)
}

/// What a status means for a list (`None`: success).
fn status_error(status: StatusCode) -> Option<ListError> {
    match status {
        s if s.is_success() => None,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Some(ListError::NoAccess),
        StatusCode::NOT_FOUND | StatusCode::GONE => Some(ListError::NotFound),
        _ => Some(ListError::Unreachable),
    }
}

struct Answer {
    body: Value,
    headers: HeaderMap,
}

/// GET `url` (which may carry the key) as JSON. Logged without the address.
async fn get(
    client: &Client,
    service: &str,
    url: Url,
    headers: HeaderMap,
) -> Result<Answer, ListError> {
    let resp = client.get(url).headers(headers).send().await.map_err(|e| {
        tracing::warn!(error = %e.without_url(), "{service} nicht erreichbar");
        ListError::Unreachable
    })?;
    let status = resp.status();
    if let Some(error) = status_error(status) {
        tracing::warn!(%status, "{service}-Liste nicht abgerufen");
        return Err(error);
    }
    let headers = resp.headers().clone();
    let body = resp.json().await.map_err(|e| {
        tracing::warn!(error = %e.without_url(), "{service}-Antwort nicht lesbar");
        ListError::Unreachable
    })?;
    Ok(Answer { body, headers })
}

fn clean_name(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// A positive id as number or numeric text.
fn number(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n| *n > 0)
}

/// An IMDb title id (`tt` and digits), lower case.
fn imdb(value: Option<&Value>) -> Option<String> {
    let id = value?.as_str()?.trim().to_ascii_lowercase();
    let digits = id.strip_prefix("tt")?;
    (digits.len() >= 5 && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(id)
}

/// Gives the items their rank (from 1, in the order given), without titles
/// that name no id and without doubles, at most [`MAX_ITEMS`].
fn ranked(items: impl IntoIterator<Item = ListItem>) -> Vec<ListItem> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for mut item in items {
        if item.imdb.is_none() && item.tmdb.is_none() && item.tvdb.is_none() {
            continue;
        }
        let identity = (
            item.kind,
            item.tmdb,
            item.tmdb.is_none().then(|| item.imdb.clone()),
            (item.tmdb.is_none() && item.imdb.is_none()).then_some(item.tvdb),
        );
        if !seen.insert(identity) {
            continue;
        }
        if out.len() >= MAX_ITEMS {
            break;
        }
        item.rank = u32::try_from(out.len() + 1).unwrap_or(u32::MAX);
        out.push(item);
    }
    out
}

// --- MDBList ---------------------------------------------------------------------

async fn mdblist(lists: &Lists, id: &str, key: &str) -> Result<ListPage, ListError> {
    let (user, slug) = id.split_once('/').ok_or(ListError::NotFound)?;
    let limit = MAX_ITEMS.to_string();
    let mut found: Vec<(u64, ListItem)> = Vec::new();
    let mut offset = 0usize;
    for _ in 0..MAX_PAGES {
        let offset_text = offset.to_string();
        let url = address(
            &lists.mdblist,
            &["lists", user, slug, "items"],
            &[("limit", &limit), ("offset", &offset_text), ("apikey", key)],
        )?;
        let answer = get(&lists.client, "MDBList", url, HeaderMap::new()).await?;
        let page = mdblist_items(&answer.body)?;
        let count = page.len();
        found.extend(page);
        offset += count;
        let more = answer
            .headers
            .get("x-has-more")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        if !more || count == 0 || found.len() >= MAX_ITEMS {
            break;
        }
    }
    // The list's own order (its `rank`); equal ranks keep their place.
    found.sort_by_key(|(rank, _)| *rank);
    let items = ranked(found.into_iter().map(|(_, item)| item));
    Ok(ListPage {
        name: mdblist_name(lists, user, slug, key).await,
        items,
    })
}

/// The items of an answer of `/lists/{user}/{slug}/items`: an object with
/// `movies` and `shows`, or one array of items with their `mediatype`.
fn mdblist_items(body: &Value) -> Result<Vec<(u64, ListItem)>, ListError> {
    let mut out = Vec::new();
    let mut add = |raw: &Value, kind: Option<Kind>, position: usize| {
        let Some(object) = raw.as_object() else {
            return;
        };
        let kind = kind.or_else(|| match object.get("mediatype").and_then(Value::as_str) {
            Some("movie") => Some(Kind::Movie),
            Some("show") => Some(Kind::Series),
            _ => None,
        });
        let Some(kind) = kind else { return };
        let rank = number(object.get("rank")).unwrap_or(position as u64 + 1);
        out.push((
            rank,
            ListItem {
                kind,
                imdb: imdb(object.get("imdb_id")),
                tmdb: number(object.get("id")).or_else(|| number(object.get("tmdb_id"))),
                tvdb: number(object.get("tvdb_id")),
                rank: 0,
            },
        ));
    };
    match body {
        Value::Object(o) => {
            let mut position = 0;
            for (field, kind) in [("movies", Kind::Movie), ("shows", Kind::Series)] {
                if let Some(Value::Array(raws)) = o.get(field) {
                    for raw in raws {
                        add(raw, Some(kind), position);
                        position += 1;
                    }
                }
            }
            if !o.contains_key("movies") && !o.contains_key("shows") {
                return Err(ListError::Unreachable);
            }
        }
        Value::Array(raws) => {
            for (position, raw) in raws.iter().enumerate() {
                add(raw, None, position);
            }
        }
        _ => return Err(ListError::Unreachable),
    }
    Ok(out)
}

/// The list's name; empty when MDBList does not tell.
async fn mdblist_name(lists: &Lists, user: &str, slug: &str, key: &str) -> String {
    let Ok(url) = address(&lists.mdblist, &["lists", user, slug], &[("apikey", key)]) else {
        return String::new();
    };
    let Ok(answer) = get(&lists.client, "MDBList", url, HeaderMap::new()).await else {
        return String::new();
    };
    let first = match &answer.body {
        Value::Array(a) => a.first(),
        other => Some(other),
    };
    first
        .and_then(|v| v.get("name"))
        .and_then(Value::as_str)
        .map(clean_name)
        .unwrap_or_default()
}

// --- Trakt -----------------------------------------------------------------------

async fn trakt(lists: &Lists, id: &str, client_id: &str) -> Result<ListPage, ListError> {
    let (user, slug) = id.split_once('/').ok_or(ListError::NotFound)?;
    let mut headers = HeaderMap::new();
    let mut value = HeaderValue::from_str(client_id).map_err(|_| ListError::NoAccess)?;
    value.set_sensitive(true);
    headers.insert("trakt-api-key", value);
    headers.insert("trakt-api-version", HeaderValue::from_static("2"));
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let mut items = Vec::new();
    for page in (1usize..).take(MAX_PAGES) {
        let page_text = page.to_string();
        let url = address(
            &lists.trakt,
            &["users", user, "lists", slug, "items"],
            &[("page", &page_text), ("limit", "100")],
        )?;
        let answer = get(&lists.client, "Trakt", url, headers.clone()).await?;
        let Value::Array(raws) = &answer.body else {
            return Err(ListError::Unreachable);
        };
        let empty = raws.is_empty();
        items.extend(raws.iter().filter_map(trakt_item));
        let pages = answer
            .headers
            .get("x-pagination-page-count")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1);
        if empty || page >= pages || items.len() >= MAX_ITEMS {
            break;
        }
    }
    let items = ranked(items);
    let name = trakt_name(lists, user, slug, headers).await;
    Ok(ListPage { name, items })
}

/// A movie or show of a Trakt list entry; seasons, episodes and people are
/// not titles.
fn trakt_item(raw: &Value) -> Option<ListItem> {
    let (kind, ids) = match raw.get("type")?.as_str()? {
        "movie" => (Kind::Movie, raw.get("movie")?.get("ids")?),
        "show" => (Kind::Series, raw.get("show")?.get("ids")?),
        _ => return None,
    };
    Some(ListItem {
        kind,
        imdb: imdb(ids.get("imdb")),
        tmdb: number(ids.get("tmdb")),
        tvdb: number(ids.get("tvdb")),
        rank: 0,
    })
}

async fn trakt_name(lists: &Lists, user: &str, slug: &str, headers: HeaderMap) -> String {
    let Ok(url) = address(&lists.trakt, &["users", user, "lists", slug], &[]) else {
        return String::new();
    };
    match get(&lists.client, "Trakt", url, headers).await {
        Ok(answer) => answer
            .body
            .get("name")
            .and_then(Value::as_str)
            .map(clean_name)
            .unwrap_or_default(),
        Err(_) => String::new(),
    }
}

// --- TMDB ------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbList {
    name: String,
    items: Vec<TmdbEntry>,
    /// Not documented for lists; used only when present.
    total_pages: Option<u32>,
    item_count: Option<usize>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TmdbEntry {
    id: u64,
    media_type: String,
}

async fn tmdb(state: &AppState, id: &str, key: &str) -> Result<ListPage, ListError> {
    let mut name = String::new();
    let mut items = Vec::new();
    let mut page = 1u32;
    // Entries read, of any kind (`item_count` counts them all).
    let mut read = 0usize;
    loop {
        let page_text = page.to_string();
        let body: TmdbList = state
            .tmdb
            .get_json_in(Lane::Bulk, &["3", "list", id], &[("page", &page_text)], key)
            .await
            .map_err(ListError::from)?
            .ok_or(ListError::NotFound)?;
        if page == 1 {
            name = clean_name(&body.name);
        }
        let empty = body.items.is_empty();
        read += body.items.len();
        items.extend(body.items.iter().filter_map(|e| {
            let kind = match e.media_type.as_str() {
                "movie" => Kind::Movie,
                "tv" => Kind::Series,
                _ => return None,
            };
            (e.id > 0).then_some(ListItem {
                kind,
                imdb: None,
                tmdb: Some(e.id),
                tvdb: None,
                rank: 0,
            })
        }));
        if empty
            || body.total_pages.is_some_and(|total| page >= total)
            || body.item_count.is_some_and(|count| read >= count)
            || items.len() >= MAX_ITEMS
            || page as usize >= MAX_PAGES
        {
            break;
        }
        page += 1;
    }
    Ok(ListPage {
        name,
        items: ranked(items),
    })
}

impl From<Failure> for ListError {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Unauthorized => ListError::NoAccess,
            Failure::Failed => ListError::Unreachable,
        }
    }
}
