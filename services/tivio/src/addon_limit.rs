//! Limit per add-on key: a token bucket per key, named by the key's SHA-256
//! hash (the key itself is never kept). A bucket holds [`CAPACITY`] units
//! and refills [`REFILL_PER_SEC`] units per second; a request costs
//! [`COST_CATALOG`] (catalog page or search), [`COST_META`] or
//! [`COST_SUBTITLES`]. An empty bucket means `429` with `Retry-After` (see
//! [`crate::addon`]). Streams are never limited: playing must not block.
//!
//! Normal browsing (a catalog page per second) never empties a bucket; a
//! burst does, and recovers within seconds. At most [`MAX_BUCKETS`] buckets
//! are kept: the one used longest ago goes first.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use sha2::{Digest, Sha256};

/// Units of a full bucket.
pub const CAPACITY: f64 = 120.0;
/// Units that come back per second.
pub const REFILL_PER_SEC: f64 = 2.0;
/// A catalog page (row, folder) or a search.
pub const COST_CATALOG: u32 = 2;
/// The details of a title.
pub const COST_META: u32 = 1;
/// A subtitle list.
pub const COST_SUBTITLES: u32 = 1;
/// Buckets kept at most.
pub const MAX_BUCKETS: usize = 10_000;

struct Bucket {
    tokens: f64,
    /// When `tokens` was computed (also: last use, for the eviction).
    at: Instant,
}

static BUCKETS: Mutex<Option<HashMap<[u8; 32], Bucket>>> = Mutex::new(None);

/// The SHA-256 of an add-on key, the name of its bucket.
pub fn key_hash(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

/// Whether a request of `cost` units with the key hashed to `key_hash` may
/// go on now (the units are taken when it may).
pub fn allow(key_hash: &[u8; 32], cost: u32) -> bool {
    check_at(key_hash, cost, Instant::now()).is_ok()
}

/// [`allow`] at the time `now`; `Err(seconds)` tells when enough units are
/// back (the `Retry-After`, at least 1).
pub fn check_at(key_hash: &[u8; 32], cost: u32, now: Instant) -> Result<(), u64> {
    let cost = f64::from(cost);
    let mut guard = BUCKETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let buckets = guard.get_or_insert_with(HashMap::new);
    if !buckets.contains_key(key_hash) && buckets.len() >= MAX_BUCKETS {
        // A bucket that has refilled completely carries no information.
        buckets.retain(|_, b| refilled(b, now) < CAPACITY);
        if buckets.len() >= MAX_BUCKETS
            && let Some(oldest) = buckets.iter().min_by_key(|(_, b)| b.at).map(|(k, _)| *k)
        {
            buckets.remove(&oldest);
        }
    }
    let bucket = buckets.entry(*key_hash).or_insert(Bucket {
        tokens: CAPACITY,
        at: now,
    });
    let tokens = refilled(bucket, now);
    // `at` never goes back: a request with an earlier `now` uses the later one.
    bucket.at = bucket.at.max(now);
    if tokens >= cost {
        bucket.tokens = tokens - cost;
        Ok(())
    } else {
        bucket.tokens = tokens;
        let wait = ((cost - tokens) / REFILL_PER_SEC).ceil();
        // Small and positive: the cast cannot truncate.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Err((wait as u64).max(1))
    }
}

/// The units of `bucket` at `now`.
fn refilled(bucket: &Bucket, now: Instant) -> f64 {
    let elapsed = now.saturating_duration_since(bucket.at).as_secs_f64();
    (bucket.tokens + elapsed * REFILL_PER_SEC).min(CAPACITY)
}

/// The number of buckets kept (for the tests of the bound).
pub fn bucket_count() -> usize {
    BUCKETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map_or(0, HashMap::len)
}
