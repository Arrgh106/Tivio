//! TMDB lookup: maps an IMDb id to a TMDB id (`/3/find`), with a bounded
//! in-memory cache. Without an API key every lookup yields `None`.
//!
//! The API key (v3 form, `api_key` query parameter) is part of the request URL,
//! so request errors are stripped of the URL and the key never reaches logs.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::{Client, Url};

use crate::net::NetPolicy;
use serde::Deserialize;

const MAX_ENTRIES: usize = 10_000;
const POSITIVE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const NEGATIVE_TTL: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Movie,
    Series,
}

pub struct Tmdb {
    key: Option<String>,
    base: Url,
    client: Client,
    cache: Mutex<TtlCache<(String, MediaKind), Option<u64>>>,
}

impl std::fmt::Debug for Tmdb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tmdb")
            .field("key", &self.key.as_ref().map(|_| "***"))
            .field("base", &self.base.as_str())
            .finish()
    }
}

impl Tmdb {
    pub fn new(key: Option<String>) -> Self {
        Self::with_base_url(
            key,
            "https://api.themoviedb.org/"
                .parse()
                .expect("static TMDB URL"),
            NetPolicy::Public,
        )
    }

    /// TMDB at another base URL; production always uses [`Tmdb::new`] with
    /// the public-only policy, tests pass a local mock with `AllowPrivate`.
    pub fn with_base_url(key: Option<String>, base: Url, policy: NetPolicy) -> Self {
        Self {
            key: key.filter(|k| !k.is_empty()),
            base,
            client: crate::net::client(policy, Duration::from_secs(5)),
            cache: Mutex::new(TtlCache::new(MAX_ENTRIES)),
        }
    }

    /// TMDB id of the movie/series with this IMDb id. `None` without API key,
    /// for unknown ids and on any failure (failures are not cached).
    pub async fn imdb_to_tmdb(&self, imdb: &str, kind: MediaKind) -> Option<u64> {
        let key = self.key.as_deref()?;
        let cache_key = (imdb.to_ascii_lowercase(), kind);
        if let Some(hit) = self.cache.lock().unwrap().get(&cache_key, Instant::now()) {
            return hit;
        }
        let found = self.find(key, imdb, kind).await?;
        let ttl = if found.is_some() {
            POSITIVE_TTL
        } else {
            NEGATIVE_TTL
        };
        self.cache
            .lock()
            .unwrap()
            .insert(cache_key, found, ttl, Instant::now());
        Some(found).flatten()
    }

    /// `Some(result)` when TMDB answered, `None` on failure.
    async fn find(&self, key: &str, imdb: &str, kind: MediaKind) -> Option<Option<u64>> {
        let mut url = self.base.clone();
        url.set_query(None);
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["3", "find", imdb]);
        url.query_pairs_mut()
            .append_pair("external_source", "imdb_id")
            .append_pair("api_key", key);
        let resp = match self.client.get(url).send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e.without_url(), "TMDB nicht erreichbar");
                return None;
            }
        };
        if !resp.status().is_success() {
            tracing::warn!(status = %resp.status(), "TMDB-Abfrage fehlgeschlagen");
            return None;
        }
        let body: FindResponse = match resp.json().await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e.without_url(), "TMDB-Antwort nicht lesbar");
                return None;
            }
        };
        let results = match kind {
            MediaKind::Movie => body.movie_results,
            MediaKind::Series => body.tv_results,
        };
        Some(results.first().map(|r| r.id).filter(|id| *id > 0))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FindResponse {
    movie_results: Vec<FindResult>,
    tv_results: Vec<FindResult>,
}

#[derive(Deserialize)]
struct FindResult {
    id: u64,
}

/// Bounded map with per-entry expiry. When full, expired entries are dropped
/// first, then the entry closest to expiry.
struct TtlCache<K, V> {
    max: usize,
    map: HashMap<K, (Instant, V)>,
}

impl<K: Eq + Hash + Clone, V: Clone> TtlCache<K, V> {
    fn new(max: usize) -> Self {
        Self {
            max,
            map: HashMap::new(),
        }
    }

    fn get(&mut self, k: &K, now: Instant) -> Option<V> {
        match self.map.get(k) {
            Some((expires, v)) if *expires > now => Some(v.clone()),
            Some(_) => {
                self.map.remove(k);
                None
            }
            None => None,
        }
    }

    fn insert(&mut self, k: K, v: V, ttl: Duration, now: Instant) {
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
