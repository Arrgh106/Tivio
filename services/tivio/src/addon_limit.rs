//! Limit per add-on key: a token bucket per valid key, named by the key's
//! SHA-256 hash (the key itself is never kept). A bucket holds [`CAPACITY`]
//! units and refills [`REFILL_PER_SEC`] units per second; a request costs
//! [`COST_CATALOG`] (catalog page or search), [`COST_META`] or
//! [`COST_SUBTITLES`]. An empty bucket means `429` with `Retry-After` (see
//! [`crate::addon`]). Streams are never limited: playing must not block.
//!
//! Only keys that belong to a profile get a bucket of their own (the caller
//! checks the key first). Every other key shares one bucket
//! ([`check_unknown_at`]): random keys cannot fill the table. A bucket is
//! only dropped once it has refilled completely (it then carries no
//! information), so nothing can reset a drained bucket. When the table
//! holds [`MAX_BUCKETS`] buckets that are all still in use, a new key uses
//! the shared bucket too.
//!
//! Normal browsing (a catalog page per second) and an app loading the
//! infos of a whole home screen at its start never empty a bucket; a long
//! burst does, and recovers within seconds.
//!
//! A refused request is logged (`info`) at most once a minute per bucket,
//! naming the bucket by the first 8 hex digits of the key's hash only
//! (`shared` for the shared bucket), never the key.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Units of a full bucket.
pub const CAPACITY: f64 = 300.0;
/// Units that come back per second.
pub const REFILL_PER_SEC: f64 = 5.0;
/// A catalog page (row, folder) or a search.
pub const COST_CATALOG: u32 = 2;
/// The details of a title.
pub const COST_META: u32 = 1;
/// A subtitle list.
pub const COST_SUBTITLES: u32 = 1;
/// Buckets of their own kept at most.
pub const MAX_BUCKETS: usize = 10_000;
/// Full buckets are swept out at most this often (the sweep walks the
/// table; between sweeps a full table sends new keys to the shared bucket).
const SWEEP_EVERY: Duration = Duration::from_secs(1);
/// A bucket's refusals are logged at most this often.
const LOG_EVERY: Duration = Duration::from_secs(60);

/// Refusals logged so far (for the tests of the log bound).
static LOGGED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    /// When `tokens` was computed.
    at: Instant,
    /// When a refusal of this bucket was last logged.
    logged: Option<Instant>,
}

impl Bucket {
    fn full(now: Instant) -> Self {
        Bucket {
            tokens: CAPACITY,
            at: now,
            logged: None,
        }
    }

    /// [`Bucket::take`], logging a refusal at most every [`LOG_EVERY`];
    /// `name` tells the bucket in the log.
    fn take_logged(
        &mut self,
        cost: u32,
        now: Instant,
        name: impl FnOnce() -> String,
    ) -> Result<(), u64> {
        let taken = self.take(cost, now);
        if let Err(retry_after) = taken {
            let due = self
                .logged
                .is_none_or(|at| now.saturating_duration_since(at) >= LOG_EVERY);
            if due {
                self.logged = Some(now);
                LOGGED.fetch_add(1, Ordering::Relaxed);
                tracing::info!(
                    bucket = %name(),
                    cost,
                    retry_after,
                    "Add-on: Begrenzung greift (429)"
                );
            }
        }
        taken
    }

    /// The units at `now`.
    fn refilled(&self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        (self.tokens + elapsed * REFILL_PER_SEC).min(CAPACITY)
    }

    /// Takes `cost` units, else `Err(seconds)` until they are back.
    fn take(&mut self, cost: u32, now: Instant) -> Result<(), u64> {
        let cost = f64::from(cost);
        let tokens = self.refilled(now);
        // `at` never goes back: a request with an earlier `now` uses the later one.
        self.at = self.at.max(now);
        if tokens >= cost {
            self.tokens = tokens - cost;
            return Ok(());
        }
        self.tokens = tokens;
        let wait = ((cost - tokens) / REFILL_PER_SEC).ceil();
        // Small and positive: the cast cannot truncate.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Err((wait as u64).max(1))
    }
}

struct Table {
    keys: HashMap<[u8; 32], Bucket>,
    /// Unknown keys, and new keys while the table is full.
    shared: Bucket,
    last_sweep: Option<Instant>,
}

static TABLE: Mutex<Option<Table>> = Mutex::new(None);

fn with_table<T>(now: Instant, f: impl FnOnce(&mut Table) -> T) -> T {
    let mut guard = TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let table = guard.get_or_insert_with(|| Table {
        keys: HashMap::new(),
        shared: Bucket::full(now),
        last_sweep: None,
    });
    f(table)
}

/// The SHA-256 of an add-on key, the name of its bucket.
pub fn key_hash(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

/// Whether a request of `cost` units with the valid key hashed to
/// `key_hash` may go on now (the units are taken when it may).
pub fn allow(key_hash: &[u8; 32], cost: u32) -> bool {
    check_at(key_hash, cost, Instant::now()).is_ok()
}

/// [`allow`] at the time `now`; `Err(seconds)` tells when enough units are
/// back (the `Retry-After`, at least 1). Only for keys that belong to a
/// profile; others go through [`check_unknown_at`].
pub fn check_at(key_hash: &[u8; 32], cost: u32, now: Instant) -> Result<(), u64> {
    with_table(now, |table| {
        if !table.keys.contains_key(key_hash) && table.keys.len() >= MAX_BUCKETS {
            let due = table
                .last_sweep
                .is_none_or(|at| now.saturating_duration_since(at) >= SWEEP_EVERY);
            if due {
                table.last_sweep = Some(now);
                // Only buckets that have refilled completely: dropping one
                // changes nothing for its key.
                table.keys.retain(|_, b| b.refilled(now) < CAPACITY);
            }
            if table.keys.len() >= MAX_BUCKETS {
                return table.shared.take_logged(cost, now, || "shared".to_owned());
            }
        }
        table
            .keys
            .entry(*key_hash)
            .or_insert_with(|| Bucket::full(now))
            .take_logged(cost, now, || hash_prefix(key_hash))
    })
}

/// The first 8 hex digits of a key's hash: enough to tell buckets apart in
/// the log, nothing to find the key by.
fn hash_prefix(key_hash: &[u8; 32]) -> String {
    key_hash[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// The shared bucket of all keys that belong to no profile, at the time
/// `now` (see [`check_at`]).
pub fn check_unknown_at(cost: u32, now: Instant) -> Result<(), u64> {
    with_table(now, |table| {
        table.shared.take_logged(cost, now, || "shared".to_owned())
    })
}

/// The number of refusals logged so far (for the tests of the log bound).
#[doc(hidden)]
pub fn logged_refusals() -> usize {
    LOGGED.load(Ordering::Relaxed)
}

/// The number of buckets of their own (for the tests of the bound).
pub fn bucket_count() -> usize {
    TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map_or(0, |t| t.keys.len())
}

/// Forgets every bucket (tests only: the table is process-wide).
#[doc(hidden)]
pub fn reset() {
    *TABLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}
