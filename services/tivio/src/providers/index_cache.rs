//! Generic per-(internal URL, token) library index cache shared by the
//! providers: TTL, stale-while-refresh and single-flight first build.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::Context;
use reqwest::Url;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

/// (internal URL, sha256 of the token); the clear token is never a key.
type SlotKey = (String, [u8; 32]);

/// How long a failed first build counts as failing (see [`Warmth::Failing`]).
const FAILING_FOR: Duration = Duration::from_secs(5 * 60);
/// A first build running longer than this counts as failing too: a hanging
/// or very slow server costs the long wait once, not on every request.
pub const COLD_FOR: Duration = Duration::from_secs(10);

/// State of one index, for how long a stream request may wait for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warmth {
    /// Built; a stale one is served while it refreshes.
    Ready,
    /// Not built yet, or its first build has been running for less than
    /// [`COLD_FOR`].
    Cold,
    /// Not built, and its first build has been running for longer than
    /// [`COLD_FOR`] or its last one failed less than five minutes ago.
    Failing,
}

fn slot_key(internal: &Url, token: &str) -> SlotKey {
    (
        internal.to_string(),
        <[u8; 32]>::from(Sha256::digest(token)),
    )
}

struct Slot<I> {
    current: RwLock<Option<(Instant, Arc<I>)>>,
    /// Single-flight guard for the first (synchronous) build.
    building: tokio::sync::Mutex<()>,
    refreshing: AtomicBool,
    /// When the last first build failed; cleared by a successful one.
    failed_at: Mutex<Option<Instant>>,
    /// When the running first build started; `None` while none runs.
    building_since: Mutex<Option<Instant>>,
}

impl<I> Slot<I> {
    fn current(&self) -> Option<(Instant, Arc<I>)> {
        self.current.read().unwrap().clone()
    }
}

pub struct IndexCache<I> {
    ttl: Duration,
    /// [`COLD_FOR`]; shorter in tests.
    cold_for: Duration,
    slots: Mutex<HashMap<SlotKey, Arc<Slot<I>>>>,
}

impl<I: Send + Sync + 'static> Default for IndexCache<I> {
    fn default() -> Self {
        Self::with_ttl(Duration::from_secs(15 * 60))
    }
}

impl<I: Send + Sync + 'static> IndexCache<I> {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            cold_for: COLD_FOR,
            slots: Mutex::new(HashMap::new()),
        }
    }

    /// The state of the index for (`internal`, `token`); never starts a build.
    pub fn warmth(&self, internal: &Url, token: &str) -> Warmth {
        let slot = self
            .slots
            .lock()
            .unwrap()
            .get(&slot_key(internal, token))
            .cloned();
        let Some(slot) = slot else {
            return Warmth::Cold;
        };
        if slot.current().is_some() {
            return Warmth::Ready;
        }
        if slot
            .building_since
            .lock()
            .unwrap()
            .is_some_and(|since| since.elapsed() >= self.cold_for)
        {
            return Warmth::Failing;
        }
        match *slot.failed_at.lock().unwrap() {
            Some(at) if at.elapsed() < FAILING_FOR => Warmth::Failing,
            _ => Warmth::Cold,
        }
    }

    /// Fresh index; a stale one is served while a background refresh runs. The
    /// first build runs in its own task so a caller timeout does not abort it.
    /// `build` receives owned copies of the URL and token.
    pub async fn get<F, Fut>(
        &self,
        what: &'static str,
        internal: &Url,
        token: &str,
        build: F,
    ) -> anyhow::Result<Arc<I>>
    where
        F: FnOnce(Url, String) -> Fut,
        Fut: Future<Output = anyhow::Result<I>> + Send + 'static,
    {
        let key = slot_key(internal, token);
        let slot = self
            .slots
            .lock()
            .unwrap()
            .entry(key)
            .or_insert_with(|| {
                Arc::new(Slot {
                    current: RwLock::new(None),
                    building: tokio::sync::Mutex::new(()),
                    refreshing: AtomicBool::new(false),
                    failed_at: Mutex::new(None),
                    building_since: Mutex::new(None),
                })
            })
            .clone();
        let fut = build(internal.clone(), token.to_string());
        if let Some((built, idx)) = slot.current() {
            if built.elapsed() >= self.ttl && !slot.refreshing.swap(true, Ordering::AcqRel) {
                tokio::spawn(async move {
                    match fut.await {
                        Ok(i) => {
                            *slot.current.write().unwrap() = Some((Instant::now(), Arc::new(i)));
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "{what}-Index konnte nicht aktualisiert werden");
                        }
                    }
                    slot.refreshing.store(false, Ordering::Release);
                });
            }
            return Ok(idx);
        }
        tokio::spawn(async move {
            let _guard = slot.building.lock().await;
            if let Some((_, idx)) = slot.current() {
                return Ok(idx);
            }
            *slot.building_since.lock().unwrap() = Some(Instant::now());
            let built = fut.await;
            *slot.building_since.lock().unwrap() = None;
            match built {
                Ok(index) => {
                    let idx = Arc::new(index);
                    *slot.current.write().unwrap() = Some((Instant::now(), idx.clone()));
                    *slot.failed_at.lock().unwrap() = None;
                    Ok(idx)
                }
                Err(e) => {
                    *slot.failed_at.lock().unwrap() = Some(Instant::now());
                    Err(e)
                }
            }
        })
        .await
        .with_context(|| format!("{what}-Index abgebrochen"))?
    }
}

/// External id -> all item keys carrying it (a title may live in several
/// libraries, e.g. "Filme" and "4K Filme"); keys are deduplicated.
#[derive(Default)]
pub struct KindIndex {
    imdb: HashMap<String, Vec<String>>,
    tmdb: HashMap<String, Vec<String>>,
}

impl KindIndex {
    /// `scheme` is matched case-insensitively; only imdb and tmdb are kept.
    pub fn add(&mut self, scheme: &str, value: &str, key: &str) {
        let map = match scheme.to_ascii_lowercase().as_str() {
            "imdb" => &mut self.imdb,
            "tmdb" => &mut self.tmdb,
            _ => return,
        };
        let keys = map.entry(value.to_ascii_lowercase()).or_default();
        if !keys.iter().any(|k| k == key) {
            keys.push(key.to_string());
        }
    }

    /// Union of the IMDb and TMDB hits, deduplicated, in index order.
    pub fn find(&self, imdb: Option<&str>, tmdb: Option<u64>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let hits = imdb
            .and_then(|i| self.imdb.get(&i.to_ascii_lowercase()))
            .into_iter()
            .chain(tmdb.and_then(|t| self.tmdb.get(&t.to_string())))
            .flatten();
        for k in hits {
            if !out.contains(k) {
                out.push(k.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url() -> Url {
        "http://media.example:8096/".parse().unwrap()
    }

    #[tokio::test]
    async fn warmth_follows_first_build() {
        let cache: IndexCache<u32> = IndexCache::default();
        assert_eq!(cache.warmth(&url(), "tok"), Warmth::Cold);
        let failed = cache
            .get("Test", &url(), "tok", |_, _| async {
                anyhow::bail!("kaputt")
            })
            .await;
        assert!(failed.is_err());
        assert_eq!(cache.warmth(&url(), "tok"), Warmth::Failing);
        // another token is another index
        assert_eq!(cache.warmth(&url(), "anders"), Warmth::Cold);
        let idx = cache
            .get("Test", &url(), "tok", |_, _| async { Ok(7) })
            .await
            .unwrap();
        assert_eq!(*idx, 7);
        assert_eq!(cache.warmth(&url(), "tok"), Warmth::Ready);
    }

    #[tokio::test]
    async fn long_first_build_stops_counting_as_cold() {
        let cache: Arc<IndexCache<u32>> = Arc::new(IndexCache {
            cold_for: Duration::from_millis(300),
            ..IndexCache::default()
        });
        let building = cache.clone();
        let build = tokio::spawn(async move {
            building
                .get("Test", &url(), "tok", |_, _| async {
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    Ok(1)
                })
                .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(cache.warmth(&url(), "tok"), Warmth::Cold);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(cache.warmth(&url(), "tok"), Warmth::Failing);
        build.await.unwrap().unwrap();
        assert_eq!(cache.warmth(&url(), "tok"), Warmth::Ready);
    }
}
