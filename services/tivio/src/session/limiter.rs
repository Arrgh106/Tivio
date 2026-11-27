//! In-memory login rate limit.
//!
//! Limits failed logins to 5 per (IP, e-mail) in 5 minutes, 20 per e-mail in
//! 15 minutes regardless of IP, and 50 per IP in 15 minutes across all
//! e-mails. An attempt is reserved atomically before GoTrue is asked
//! ([`LoginLimiter::try_begin`]), so parallel requests cannot slip past the
//! limit; the reservation counts as a failure unless the login succeeds
//! ([`LoginAttempt::succeeded`]). E-mail addresses are only kept as SHA-256
//! hashes. At most [`MAX_KEYS`] counters are kept; when the table is full,
//! the least recently active ones are evicted.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Most counters tracked; beyond, the least recently active are evicted.
pub const MAX_KEYS: usize = 10_000;
/// Smallest size that triggers the amortised sweep of expired counters.
const MIN_SWEEP_SIZE: usize = 64;

type EmailHash = [u8; 32];

fn email_hash(email: &str) -> EmailHash {
    Sha256::digest(email.trim().to_lowercase().as_bytes()).into()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Pair(IpAddr, EmailHash),
    Email(EmailHash),
    Ip(IpAddr),
}

impl Key {
    /// (most failures, window) of this kind of counter.
    fn limit(self) -> (usize, Duration) {
        match self {
            Key::Pair(..) => (5, Duration::from_secs(5 * 60)),
            Key::Email(_) => (20, Duration::from_secs(15 * 60)),
            Key::Ip(_) => (50, Duration::from_secs(15 * 60)),
        }
    }

    fn keys(ip: IpAddr, email: EmailHash) -> [Key; 3] {
        [Key::Pair(ip, email), Key::Email(email), Key::Ip(ip)]
    }
}

struct Counter {
    attempts: Vec<Instant>,
    /// Position in the activity order (`State::by_activity`).
    seq: u64,
}

#[derive(Default)]
struct State {
    counters: HashMap<Key, Counter>,
    /// Activity order: smallest sequence number = least recently active.
    by_activity: BTreeMap<u64, Key>,
    next_seq: u64,
    size_at_last_sweep: usize,
}

fn prune(key: Key, attempts: &mut Vec<Instant>, now: Instant) {
    let (_, window) = key.limit();
    attempts.retain(|t| now.saturating_duration_since(*t) < window);
}

impl State {
    fn len(&self) -> usize {
        self.counters.len()
    }

    /// Marks the counter as just active, creating it if needed.
    fn touch(&mut self, key: Key) -> &mut Counter {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.by_activity.insert(seq, key);
        let counter = self.counters.entry(key).or_insert(Counter {
            attempts: Vec::new(),
            seq,
        });
        if counter.seq != seq {
            self.by_activity.remove(&counter.seq);
            counter.seq = seq;
        }
        counter
    }

    fn evict_oldest(&mut self) {
        if let Some((_, key)) = self.by_activity.pop_first() {
            self.counters.remove(&key);
        }
    }

    fn sweep_if_due(&mut self, now: Instant) {
        if self.len() < MIN_SWEEP_SIZE.max(2 * self.size_at_last_sweep) {
            return;
        }
        self.counters.retain(|key, counter| {
            prune(*key, &mut counter.attempts, now);
            !counter.attempts.is_empty()
        });
        let counters = &self.counters;
        self.by_activity.retain(|_, key| counters.contains_key(key));
        self.size_at_last_sweep = self.len();
    }
}

#[derive(Default)]
pub struct LoginLimiter {
    state: Mutex<State>,
}

/// A reserved login attempt. Dropping it without [`succeeded`](Self::succeeded)
/// keeps it counted as a failure.
#[must_use = "an attempt counts as failed unless `succeeded` is called"]
pub struct LoginAttempt<'a> {
    limiter: &'a LoginLimiter,
    ip: IpAddr,
    email: EmailHash,
    at: Instant,
}

impl LoginAttempt<'_> {
    /// The login worked: release the reservation.
    pub fn succeeded(self) {
        let mut state = self.limiter.lock();
        for key in Key::keys(self.ip, self.email) {
            if let Some(counter) = state.counters.get_mut(&key)
                && let Some(pos) = counter.attempts.iter().position(|t| *t == self.at)
            {
                counter.attempts.swap_remove(pos);
            }
        }
    }
}

impl LoginLimiter {
    pub fn new() -> LoginLimiter {
        LoginLimiter::default()
    }

    /// Reserves a login attempt, or `None` when a limit is reached.
    pub fn try_begin(&self, ip: IpAddr, email: &str) -> Option<LoginAttempt<'_>> {
        self.try_begin_at(ip, email, Instant::now())
    }

    pub fn try_begin_at(&self, ip: IpAddr, email: &str, now: Instant) -> Option<LoginAttempt<'_>> {
        let email = email_hash(email);
        let keys = Key::keys(ip, email);
        let mut state = self.lock();
        state.sweep_if_due(now);

        // Existing counters become the most recently active, so the eviction
        // below never removes them.
        let mut limited = false;
        for key in keys {
            if let Some(counter) = state.counters.get_mut(&key) {
                prune(key, &mut counter.attempts, now);
                limited |= counter.attempts.len() >= key.limit().0;
                state.touch(key);
            }
        }
        if limited {
            return None;
        }
        let missing = keys
            .iter()
            .filter(|key| !state.counters.contains_key(key))
            .count();
        while state.len() + missing > MAX_KEYS {
            state.evict_oldest();
        }
        for key in keys {
            state.touch(key).attempts.push(now);
        }
        Some(LoginAttempt {
            limiter: self,
            ip,
            email,
            at: now,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, last])
    }

    fn nth_ip(n: usize) -> IpAddr {
        let [_, a, b, c] = (n as u32).to_be_bytes();
        IpAddr::from([10, a, b, c])
    }

    #[test]
    fn stores_only_email_hashes() {
        let limiter = LoginLimiter::new();
        assert!(limiter.try_begin(ip(1), "Geheim@Example.de").is_some());
        let state = limiter.lock();
        let hash = email_hash(" geheim@example.de ");
        assert!(state.counters.contains_key(&Key::Email(hash)));
    }

    #[test]
    fn per_email_limit_across_ips() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for i in 0..20 {
            // Four attempts per IP stay below the per-pair limit.
            assert!(
                limiter.try_begin_at(ip(i / 4), "a@b.de", start).is_some(),
                "attempt {i}"
            );
        }
        assert!(limiter.try_begin_at(ip(200), "a@b.de", start).is_none());
        assert!(limiter.try_begin_at(ip(200), "c@b.de", start).is_some());
        let later = start + Duration::from_secs(15 * 60 + 1);
        assert!(limiter.try_begin_at(ip(200), "a@b.de", later).is_some());
    }

    #[test]
    fn per_ip_limit_across_emails() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for i in 0..50 {
            let email = format!("u{i}@b.de");
            assert!(limiter.try_begin_at(ip(1), &email, start).is_some(), "{i}");
        }
        // The spraying IP is stopped, also for fresh e-mail addresses ...
        assert!(limiter.try_begin_at(ip(1), "neu@b.de", start).is_none());
        // ... while another IP still gets in, even for a sprayed address.
        assert!(limiter.try_begin_at(ip(2), "u0@b.de", start).is_some());
        assert!(limiter.try_begin_at(ip(2), "neu@b.de", start).is_some());
        let later = start + Duration::from_secs(15 * 60 + 1);
        assert!(limiter.try_begin_at(ip(1), "neu@b.de", later).is_some());
    }

    #[test]
    fn success_releases_reservation() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for _ in 0..10 {
            limiter
                .try_begin_at(ip(1), "a@b.de", start)
                .unwrap()
                .succeeded();
        }
        for _ in 0..5 {
            drop(limiter.try_begin_at(ip(1), "a@b.de", start).unwrap());
        }
        assert!(limiter.try_begin_at(ip(1), "a@b.de", start).is_none());
    }

    #[test]
    fn full_table_evicts_least_recently_active() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        // Each attempt from a fresh IP with a fresh e-mail adds three counters.
        let attempts = MAX_KEYS / 3 + 10;
        for i in 0..attempts {
            let email = format!("u{i}@b.de");
            assert!(
                limiter.try_begin_at(nth_ip(i), &email, start).is_some(),
                "{i}"
            );
        }
        assert_eq!(limiter.lock().len(), MAX_KEYS);
        // A newcomer is admitted, not refused.
        assert!(limiter.try_begin_at(ip(1), "neu@b.de", start).is_some());
        let state = limiter.lock();
        assert_eq!(state.len(), MAX_KEYS);
        assert_eq!(state.by_activity.len(), MAX_KEYS);
        // The oldest counters are gone, the newest are kept.
        assert!(!state.counters.contains_key(&Key::Ip(nth_ip(0))));
        assert!(state.counters.contains_key(&Key::Ip(nth_ip(attempts - 1))));
        assert!(state.counters.contains_key(&Key::Ip(ip(1))));
    }

    #[test]
    fn recently_active_counters_survive_eviction() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for _ in 0..5 {
            drop(limiter.try_begin_at(ip(1), "opfer@b.de", start).unwrap());
        }
        for i in 0..MAX_KEYS {
            let email = format!("u{i}@b.de");
            let _ = limiter.try_begin_at(nth_ip(i), &email, start);
            if i % 1000 == 0 {
                // The blocked pair keeps trying, which keeps its counter fresh.
                assert!(limiter.try_begin_at(ip(1), "opfer@b.de", start).is_none());
            }
        }
        assert!(limiter.try_begin_at(ip(1), "opfer@b.de", start).is_none());
    }

    #[test]
    fn sweep_is_amortised() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for i in 0..40 {
            assert!(
                limiter
                    .try_begin_at(ip(1), &format!("u{i}@b.de"), start)
                    .is_some()
            );
        }
        // One IP counter plus two counters per attempt: 81. The first sweep
        // ran at 65 counters, when nothing had expired; no sweep since.
        let state = limiter.lock();
        assert_eq!(state.size_at_last_sweep, 65);
        assert_eq!(state.len(), 81);
    }

    #[test]
    fn parallel_attempts_cannot_exceed_limit() {
        let limiter = LoginLimiter::new();
        let barrier = std::sync::Barrier::new(32);
        let granted = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..32)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        limiter.try_begin(ip(1), "a@b.de").map(drop).is_some()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|ok| *ok)
                .count()
        });
        assert_eq!(granted, 5);
    }
}
