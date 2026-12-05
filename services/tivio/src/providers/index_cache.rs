//! Generic per-(internal URL, token) library index cache shared by the
//! providers: TTL, stale-while-refresh and single-flight first build. An
//! index can be marked stale early ([`IndexCache::mark_stale`]), at most once
//! per [`STALE_EVERY`].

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
/// An index is marked stale early ([`IndexCache::mark_stale`]) at most once
/// per this time, so apps polling a status cannot cause a refresh storm.
pub const STALE_EVERY: Duration = Duration::from_secs(60);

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
    /// Marked stale early: the next `get` refreshes regardless of the TTL.
    stale: AtomicBool,
    /// When it was last marked stale (see [`STALE_EVERY`]).
    marked_at: Mutex<Option<Instant>>,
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
    /// [`STALE_EVERY`]; shorter in tests.
    stale_every: Duration,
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
            stale_every: STALE_EVERY,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn slot(&self, internal: &Url, token: &str) -> Option<Arc<Slot<I>>> {
        self.slots
            .lock()
            .unwrap()
            .get(&slot_key(internal, token))
            .cloned()
    }

    /// Marks the built index for (`internal`, `token`) stale: the next
    /// [`get`](Self::get) serves it and starts the usual background refresh
    /// (single-flight). At most once per [`STALE_EVERY`] per index; `false`
    /// when not marked (no index built yet, or marked too recently).
    pub fn mark_stale(&self, internal: &Url, token: &str) -> bool {
        let Some(slot) = self.slot(internal, token) else {
            return false;
        };
        if slot.current().is_none() {
            return false;
        }
        let mut marked_at = slot.marked_at.lock().unwrap();
        if marked_at.is_some_and(|at| at.elapsed() < self.stale_every) {
            return false;
        }
        *marked_at = Some(Instant::now());
        slot.stale.store(true, Ordering::Release);
        true
    }

    /// The state of the index for (`internal`, `token`); never starts a build.
    pub fn warmth(&self, internal: &Url, token: &str) -> Warmth {
        let Some(slot) = self.slot(internal, token) else {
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
                    stale: AtomicBool::new(false),
                    marked_at: Mutex::new(None),
                    failed_at: Mutex::new(None),
                    building_since: Mutex::new(None),
                })
            })
            .clone();
        let fut = build(internal.clone(), token.to_string());
        if let Some((built, idx)) = slot.current() {
            let due = built.elapsed() >= self.ttl || slot.stale.load(Ordering::Acquire);
            if due && !slot.refreshing.swap(true, Ordering::AcqRel) {
                // A mark set while this refresh runs triggers the next one.
                slot.stale.store(false, Ordering::Release);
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
    tvdb: HashMap<String, Vec<String>>,
}

impl KindIndex {
    /// `scheme` is matched case-insensitively; only imdb, tmdb and tvdb
    /// are kept.
    pub fn add(&mut self, scheme: &str, value: &str, key: &str) {
        let map = match scheme.to_ascii_lowercase().as_str() {
            "imdb" => &mut self.imdb,
            "tmdb" => &mut self.tmdb,
            "tvdb" => &mut self.tvdb,
            _ => return,
        };
        let keys = map.entry(value.to_ascii_lowercase()).or_default();
        if !keys.iter().any(|k| k == key) {
            keys.push(key.to_string());
        }
    }

    /// Union of the IMDb, TMDB and TVDB hits, deduplicated, in index order.
    pub fn find(&self, imdb: Option<&str>, tmdb: Option<u64>, tvdb: Option<u64>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let hits = imdb
            .and_then(|i| self.imdb.get(&i.to_ascii_lowercase()))
            .into_iter()
            .chain(tmdb.and_then(|t| self.tmdb.get(&t.to_string())))
            .chain(tvdb.and_then(|t| self.tvdb.get(&t.to_string())))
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

    /// `get` with a build that counts its runs and yields their number.
    async fn counted(cache: &IndexCache<u32>, runs: &Arc<std::sync::atomic::AtomicU32>) -> u32 {
        let runs = runs.clone();
        *cache
            .get("Test", &url(), "tok", move |_, _| async move {
                Ok(runs.fetch_add(1, Ordering::SeqCst) + 1)
            })
            .await
            .unwrap()
    }

    /// Waits until the background refresh has replaced the index with `want`.
    async fn wait_for(cache: &IndexCache<u32>, want: u32) {
        for _ in 0..100 {
            let current = cache.slot(&url(), "tok").unwrap().current().unwrap().1;
            if *current == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("Index wurde nicht auf {want} aufgefrischt");
    }

    #[tokio::test]
    async fn marked_stale_refreshes_in_background_once_per_window() {
        let cache: IndexCache<u32> = IndexCache {
            stale_every: Duration::from_millis(400),
            ..IndexCache::default()
        };
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        // Nothing built yet: nothing to mark.
        assert!(!cache.mark_stale(&url(), "tok"));
        assert_eq!(counted(&cache, &runs).await, 1);
        // Fresh within the TTL: no refresh.
        assert_eq!(counted(&cache, &runs).await, 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        assert!(cache.mark_stale(&url(), "tok"));
        // Throttled: a second mark within the window does nothing.
        assert!(!cache.mark_stale(&url(), "tok"));
        // The stale index is served at once; the refresh runs behind it.
        assert_eq!(counted(&cache, &runs).await, 1);
        wait_for(&cache, 2).await;
        assert_eq!(counted(&cache, &runs).await, 2);
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        // Another index (token) has its own window.
        assert!(!cache.mark_stale(&url(), "anders"));

        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(cache.mark_stale(&url(), "tok"));
        assert_eq!(counted(&cache, &runs).await, 2);
        wait_for(&cache, 3).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn mark_during_refresh_triggers_one_more() {
        let cache: Arc<IndexCache<u32>> = Arc::new(IndexCache {
            stale_every: Duration::ZERO,
            ..IndexCache::default()
        });
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let slow = |runs: Arc<std::sync::atomic::AtomicU32>| {
            move |_: Url, _: String| async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Ok(runs.fetch_add(1, Ordering::SeqCst) + 1)
            }
        };
        cache
            .get("Test", &url(), "tok", slow(runs.clone()))
            .await
            .unwrap();
        assert!(cache.mark_stale(&url(), "tok"));
        // Starts the refresh (single-flight: the second get joins nothing).
        cache
            .get("Test", &url(), "tok", slow(runs.clone()))
            .await
            .unwrap();
        assert!(cache.mark_stale(&url(), "tok"));
        cache
            .get("Test", &url(), "tok", slow(runs.clone()))
            .await
            .unwrap();
        wait_for(&cache, 2).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        // The mark set during that refresh starts the next one.
        cache
            .get("Test", &url(), "tok", slow(runs.clone()))
            .await
            .unwrap();
        wait_for(&cache, 3).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }
}
