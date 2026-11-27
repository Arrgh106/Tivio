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

struct Slot<I> {
    current: RwLock<Option<(Instant, Arc<I>)>>,
    /// Single-flight guard for the first (synchronous) build.
    building: tokio::sync::Mutex<()>,
    refreshing: AtomicBool,
}

impl<I> Slot<I> {
    fn current(&self) -> Option<(Instant, Arc<I>)> {
        self.current.read().unwrap().clone()
    }
}

pub struct IndexCache<I> {
    ttl: Duration,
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
            slots: Mutex::new(HashMap::new()),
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
        let key = (
            internal.to_string(),
            <[u8; 32]>::from(Sha256::digest(token)),
        );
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
            let idx = Arc::new(fut.await?);
            *slot.current.write().unwrap() = Some((Instant::now(), idx.clone()));
            Ok(idx)
        })
        .await
        .with_context(|| format!("{what}-Index abgebrochen"))?
    }
}
