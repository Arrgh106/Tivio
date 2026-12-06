//! Subtitles for the add-on's `subtitles` resource
//! (`/addon/{key}/subtitles/{type}/{id}[/{extra}].json`).
//!
//! Tivio asks the public Stremio add-on OpenSubtitles v3
//! ([`DEFAULT_BASE`]; no account, no key) and hands its answer on: only the
//! languages Root chose, at most [`MAX_PER_LANGUAGE`] per language, with the
//! upstream's URLs unchanged. Tivio downloads no subtitle itself.
//!
//! Never an error towards the app: a failure or time-out gives
//! `{"subtitles":[]}`, or the last good answer (kept [`LAST_GOOD_TTL`]). An
//! answer is cached [`FRESH_TTL`] per (type, id, extra).
//!
//! The upstream knows IMDb ids only (`tt…` and `tt…:S:E`, aired numbering);
//! [`upstream_id`] translates Tivio's episode ids.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, Url};
use serde_json::{Value, json};

use crate::AppState;
use crate::net::NetPolicy;
use crate::series_meta::{self, SeriesKey};
use crate::tmdb::TtlCache;

/// The public OpenSubtitles v3 add-on.
pub const DEFAULT_BASE: &str = "https://opensubtitles-v3.strem.io";
/// How long the upstream may take.
pub const TIMEOUT: Duration = Duration::from_secs(4);
/// An answer is kept this long.
pub const FRESH_TTL: Duration = Duration::from_secs(6 * 3600);
/// The last good answer is served for this long when the upstream fails.
pub const LAST_GOOD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// A failure is not asked again for this long.
pub const FAILURE_TTL: Duration = Duration::from_secs(120);
/// Subtitles per language at most.
pub const MAX_PER_LANGUAGE: usize = 10;
/// The upstream's answer may not be larger than this.
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_CACHED: usize = 1_000;

/// The languages Root can choose: ISO 639-1, the name in the language itself
/// and the ISO 639-2 codes (bibliographic first) the upstream may name it by.
pub const LANGUAGES: &[(&str, &str, &[&str])] = &[
    ("de", "Deutsch", &["ger", "deu"]),
    ("en", "English", &["eng"]),
    ("fr", "Français", &["fre", "fra"]),
    ("es", "Español", &["spa"]),
    ("it", "Italiano", &["ita"]),
    ("nl", "Nederlands", &["dut", "nld"]),
    ("pt", "Português", &["por", "pob"]),
    ("pl", "Polski", &["pol"]),
    ("ru", "Русский", &["rus"]),
    ("sv", "Svenska", &["swe"]),
    ("da", "Dansk", &["dan"]),
    ("no", "Norsk", &["nor", "nob"]),
    ("fi", "Suomi", &["fin"]),
    ("cs", "Čeština", &["cze", "ces"]),
    ("hu", "Magyar", &["hun"]),
    ("tr", "Türkçe", &["tur"]),
    ("el", "Ελληνικά", &["gre", "ell"]),
    ("he", "עברית", &["heb"]),
    ("ar", "العربية", &["ara"]),
    ("ja", "日本語", &["jpn"]),
    ("ko", "한국어", &["kor"]),
    ("zh", "中文", &["chi", "zho", "zht"]),
];

/// Whether `code` is one Root can choose.
pub fn is_language(code: &str) -> bool {
    LANGUAGES.iter().any(|(iso, _, _)| *iso == code)
}

/// One subtitle of the upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    id: String,
    lang: String,
    url: String,
}

type Key = (String, String, String);

/// The upstream add-on and what was asked of it.
pub struct Upstream {
    base: String,
    client: Client,
    fresh: Mutex<TtlCache<Key, Arc<Vec<Item>>>>,
    last_good: Mutex<TtlCache<Key, Arc<Vec<Item>>>>,
}

impl std::fmt::Debug for Upstream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upstream")
            .field("base", &self.base)
            .finish()
    }
}

impl Upstream {
    /// The add-on at `base`; production uses [`DEFAULT_BASE`] with the
    /// public-only policy, tests a local mock with `AllowPrivate`.
    pub fn new(base: &Url, policy: NetPolicy) -> Self {
        Self {
            base: base.as_str().trim_end_matches('/').to_owned(),
            client: crate::net::client(policy, TIMEOUT),
            fresh: Mutex::new(TtlCache::new(MAX_CACHED)),
            last_good: Mutex::new(TtlCache::new(MAX_CACHED)),
        }
    }

    /// The production upstream.
    pub fn standard() -> Self {
        Self::new(
            &DEFAULT_BASE.parse().expect("static subtitles URL"),
            NetPolicy::Public,
        )
    }

    /// The upstream's subtitles for the page; empty on any failure.
    ///
    /// The answer is cached per (type, id, extra): `extra` carries the
    /// file's hash and name, so only the same file hits. The last good
    /// answer, the fallback for a failure, is kept per (type, id) only: a
    /// file of another extra gets the list of the same title (right
    /// episode, without the hash-matched ranking) instead of nothing.
    async fn get(&self, kind: &str, id: &str, extra: &str) -> Arc<Vec<Item>> {
        let key: Key = (kind.to_owned(), id.to_owned(), extra.to_owned());
        let title: Key = (kind.to_owned(), id.to_owned(), String::new());
        let now = Instant::now();
        if let Some(hit) = lock(&self.fresh).get(&key, now) {
            return hit;
        }
        match self.request(kind, id, extra).await {
            Ok(items) => {
                let items = Arc::new(items);
                lock(&self.last_good).insert(title, Arc::clone(&items), LAST_GOOD_TTL, now);
                lock(&self.fresh).insert(key, Arc::clone(&items), FRESH_TTL, now);
                items
            }
            Err(class) => {
                let old = lock(&self.last_good).get(&title, now);
                tracing::warn!(
                    error = class,
                    last_good = old.is_some(),
                    "Untertitel: Upstream nicht erreichbar"
                );
                let items = old.unwrap_or_default();
                lock(&self.fresh).insert(key, Arc::clone(&items), FAILURE_TTL, now);
                items
            }
        }
    }

    /// `GET {base}/subtitles/{type}/{id}[/{extra}].json`.
    async fn request(&self, kind: &str, id: &str, extra: &str) -> Result<Vec<Item>, &'static str> {
        let mut url = format!("{}/subtitles/{kind}/{id}", self.base);
        if !extra.is_empty() {
            url.push('/');
            url.push_str(extra);
        }
        url.push_str(".json");
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| "unreachable")?;
        if !response.status().is_success() {
            return Err("status");
        }
        let body = response.bytes().await.map_err(|_| "unreachable")?;
        if body.len() > MAX_BODY {
            return Err("too large");
        }
        let body: Value = serde_json::from_slice(&body).map_err(|_| "unexpected")?;
        let list = body["subtitles"].as_array().ok_or("unexpected")?;
        Ok(list.iter().filter_map(item).collect())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One entry of the upstream's list; entries without a usable URL or
/// language are dropped.
fn item(v: &Value) -> Option<Item> {
    let url = v["url"].as_str()?;
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let lang = v["lang"].as_str()?.trim();
    if lang.is_empty() {
        return None;
    }
    let id = match &v["id"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    Some(Item {
        id,
        lang: lang.to_owned(),
        url: url.to_owned(),
    })
}

/// Whether the upstream's `lang` names the language `iso` (ISO 639-1); the
/// upstream says ISO 639-2 (`ger`), tolerated are the other 639-2 code and
/// the 639-1 code itself.
fn is_lang(iso: &str, lang: &str) -> bool {
    let lang = lang.to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(code, _, _)| *code == iso)
        .is_some_and(|(code, _, codes)| lang == *code || codes.contains(&lang.as_str()))
}

/// `{"subtitles": []}`.
pub fn empty() -> Value {
    json!({"subtitles": []})
}

/// The subtitles for `kind` (`movie`, `series`), `id` (already the
/// upstream's, see [`upstream_id`]) and `extra` (Stremio's `key=value&…`
/// segment as sent, may be empty) in the languages `langs` (ISO 639-1; the
/// answer follows their order), at most [`MAX_PER_LANGUAGE`] each, as
/// `{"subtitles":[{id,lang,url}]}` with the upstream's URLs.
pub async fn list(state: &AppState, kind: &str, id: &str, extra: &str, langs: &[String]) -> Value {
    if langs.is_empty() || !matches!(kind, "movie" | "series") || !is_upstream_id(id) {
        return empty();
    }
    let extra = if extra_is_safe(extra) { extra } else { "" };
    let all = state.subtitles.get(kind, id, extra).await;
    let mut out = Vec::new();
    for iso in langs {
        out.extend(
            all.iter()
                .filter(|i| is_lang(iso, &i.lang))
                .take(MAX_PER_LANGUAGE)
                .map(|i| json!({"id": i.id, "lang": i.lang, "url": i.url})),
        );
    }
    json!({"subtitles": out})
}

/// `tt…` or `tt…:S:E`.
fn is_upstream_id(id: &str) -> bool {
    let mut parts = id.split(':');
    let imdb = parts.next().and_then(|p| p.strip_prefix("tt"));
    let numbers = |p: &str| !p.is_empty() && p.len() <= 12 && p.bytes().all(|b| b.is_ascii_digit());
    if !imdb.is_some_and(numbers) {
        return false;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => true,
        (Some(s), Some(e), None) => numbers(s) && numbers(e),
        _ => false,
    }
}

/// The extra segment (without `.json`) is passed through only when it is a
/// plain, still percent-encoded query string.
fn extra_is_safe(extra: &str) -> bool {
    extra.len() <= 1000
        && extra.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'=' | b'&' | b'%' | b'.' | b'_' | b'-' | b'~')
        })
}

/// How long the whole id translation may take; past it the list is empty.
pub const TRANSLATE_BUDGET: Duration = Duration::from_secs(2);

/// The id the upstream knows for Tivio's `id` of the page `kind`: `tt…` and
/// `tt…:S:E` unchanged; a movie `tmdb:<id>` by TMDB's stored IMDb mapping;
/// for a series the fixed episode ids `<series>:tvdb:<episode>` (aired
/// season and episode of TVDB's list) and `<series>:tmdb:<episode>` (TMDB's
/// own season and episode: such ids are only made when there is no TVDB
/// list, and TMDB's numbering follows the aired one for nearly every
/// series) become `tt…:S:E` of the series' IMDb id. `None` without an IMDb
/// number, without TVDB access for a TVDB id, and when the translation takes
/// longer than [`TRANSLATE_BUDGET`].
///
/// Cheap by design: never builds the app's episode list (no library scan);
/// a TVDB episode id is looked up in the cached list, else in TVDB's aired
/// episode list alone.
pub async fn upstream_id(state: &AppState, kind: &str, id: &str) -> Option<String> {
    if is_upstream_id(id) {
        return Some(id.to_owned());
    }
    let work = async {
        match kind {
            "movie" => movie_imdb(state, id).await,
            "series" => episode_triplet(state, id).await,
            _ => None,
        }
    };
    tokio::time::timeout(TRANSLATE_BUDGET, work)
        .await
        .ok()
        .flatten()
        .filter(|id| is_upstream_id(id))
}

/// `tmdb:<id>` of a movie as `tt…`.
async fn movie_imdb(state: &AppState, id: &str) -> Option<String> {
    let tmdb = id.strip_prefix("tmdb:")?;
    if tmdb.is_empty() || tmdb.len() > 12 || !tmdb.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let tmdb = tmdb.parse::<u64>().ok().filter(|n| *n > 0)?;
    let found =
        crate::tmdb_discover::stremio_id(state, crate::tmdb_discover::Kind::Movie, tmdb).await;
    found.starts_with("tt").then_some(found)
}

async fn episode_triplet(state: &AppState, id: &str) -> Option<String> {
    let (imdb, season, episode) = if let Some((series, ep)) = series_meta::parse_video_id(id) {
        aired_of_tvdb_episode(state, id, &series, ep).await?
    } else {
        let (series, ep) = crate::series_meta_tmdb::parse_video_id(id)?;
        crate::series_meta_tmdb::imdb_numbers(state, &series, ep).await?
    };
    Some(format!("{imdb}:{season}:{episode}"))
}

/// IMDb series id and aired numbers of the TVDB episode `tvdb_episode`:
/// from the cached list of the add-on, else from TVDB's aired list of the
/// series alone (TVDB's own caches apply). Needs the TVDB access.
async fn aired_of_tvdb_episode(
    state: &AppState,
    video_id: &str,
    series: &SeriesKey,
    tvdb_episode: u64,
) -> Option<(String, u32, u32)> {
    if let Some(found) = series_meta::cached_aired_episode(video_id) {
        return Some(found);
    }
    let creds = crate::addon::tvdb_access(state).await.ok().flatten()?;
    let deadline = Instant::now() + TRANSLATE_BUDGET;
    let lang = crate::tmdb_discover::central_language(state).await;
    let lang = series_meta::tvdb_language(&lang).unwrap_or("deu");
    let (tvdb_series, mut imdb) = match series {
        SeriesKey::Tvdb(id) => (*id, None),
        SeriesKey::Tmdb(id) => (
            crate::tmdb_discover::tvdb_for_tmdb_series_checked(state, *id)
                .await
                .ok()??,
            None,
        ),
        SeriesKey::Imdb(imdb) => {
            let found = match state
                .tvdb
                .series_for_remote_id(&creds, imdb, deadline)
                .await
            {
                Ok(Some(id)) => id,
                Ok(None) => crate::tmdb_discover::tvdb_for_imdb_series_checked(state, imdb)
                    .await
                    .ok()??,
                Err(_) => return None,
            };
            (found, Some(imdb.clone()))
        }
    };
    let list = state
        .tvdb
        .series_episodes(
            &creds,
            tvdb_series,
            crate::series_order::Order::Aired.as_tvdb(),
            lang,
            deadline,
        )
        .await
        .ok()?;
    let ep = list.iter().find(|e| e.id == tvdb_episode)?;
    let (season, number) = (ep.season, ep.number);
    if imdb.is_none() {
        imdb = state
            .tvdb
            .series_info(&creds, tvdb_series, lang, deadline)
            .await
            .ok()?
            .imdb;
    }
    Some((imdb.filter(|i| is_upstream_id(i))?, season, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_ids() {
        for ok in ["tt0118480", "tt0118480:1:3"] {
            assert!(is_upstream_id(ok), "{ok}");
        }
        for bad in [
            "",
            "tt",
            "tt1:1",
            "tt1:1:2:3",
            "tt1:a:2",
            "tvdb:1",
            "tmdb:1:1:2",
            "tt1:tvdb:5",
        ] {
            assert!(!is_upstream_id(bad), "{bad}");
        }
    }

    #[test]
    fn language_codes() {
        assert!(is_lang("de", "ger") && is_lang("de", "deu") && is_lang("de", "DE"));
        assert!(is_lang("en", "eng") && !is_lang("en", "ger"));
        assert!(!is_lang("xx", "xx"));
    }

    #[test]
    fn extras() {
        assert!(extra_is_safe("videoHash=abc&videoSize=12"));
        assert!(extra_is_safe("filename=a%20b.mkv"));
        assert!(!extra_is_safe("../x"));
        assert!(!extra_is_safe("a b"));
    }
}
