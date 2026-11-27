//! In-memory login rate limit.
//!
//! Limits failed logins to 5 per (IP, e-mail) in 5 minutes and 20 per e-mail
//! in 15 minutes regardless of IP. An attempt is reserved atomically before
//! GoTrue is asked ([`LoginLimiter::try_begin`]), so parallel requests cannot
//! slip past the limit; the reservation counts as a failure unless the login
//! succeeds ([`LoginAttempt::succeeded`]). E-mail addresses are only kept as
//! SHA-256 hashes, the number of tracked keys is capped.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

const PAIR_MAX: usize = 5;
const PAIR_WINDOW: Duration = Duration::from_secs(5 * 60);
const EMAIL_MAX: usize = 20;
const EMAIL_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Most (IP, e-mail) plus e-mail keys tracked; beyond, new keys are refused.
const MAX_KEYS: usize = 10_000;
/// Smallest size that triggers the amortised sweep.
const MIN_SWEEP_SIZE: usize = 64;
/// When the table is full, expired entries are swept at most this often.
const FULL_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

type EmailHash = [u8; 32];

fn email_hash(email: &str) -> EmailHash {
    Sha256::digest(email.trim().to_lowercase().as_bytes()).into()
}

#[derive(Default)]
struct State {
    pairs: HashMap<(IpAddr, EmailHash), Vec<Instant>>,
    emails: HashMap<EmailHash, Vec<Instant>>,
    size_at_last_sweep: usize,
    last_sweep: Option<Instant>,
}

fn prune(attempts: &mut Vec<Instant>, now: Instant, window: Duration) {
    attempts.retain(|t| now.saturating_duration_since(*t) < window);
}

fn remove_one(attempts: Option<&mut Vec<Instant>>, at: Instant) {
    if let Some(attempts) = attempts
        && let Some(pos) = attempts.iter().position(|t| *t == at)
    {
        attempts.swap_remove(pos);
    }
}

impl State {
    fn len(&self) -> usize {
        self.pairs.len() + self.emails.len()
    }

    fn sweep_if_due(&mut self, now: Instant) {
        let len = self.len();
        let doubled = len >= MIN_SWEEP_SIZE.max(2 * self.size_at_last_sweep);
        let full_and_stale = len >= MAX_KEYS
            && self
                .last_sweep
                .is_none_or(|t| now.saturating_duration_since(t) >= FULL_SWEEP_INTERVAL);
        if !(doubled || full_and_stale) {
            return;
        }
        self.pairs.retain(|_, a| {
            prune(a, now, PAIR_WINDOW);
            !a.is_empty()
        });
        self.emails.retain(|_, a| {
            prune(a, now, EMAIL_WINDOW);
            !a.is_empty()
        });
        self.size_at_last_sweep = self.len();
        self.last_sweep = Some(now);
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
        remove_one(state.pairs.get_mut(&(self.ip, self.email)), self.at);
        remove_one(state.emails.get_mut(&self.email), self.at);
    }
}

impl LoginLimiter {
    pub fn new() -> LoginLimiter {
        LoginLimiter::default()
    }

    /// Reserves a login attempt, or `None` when the limit is reached.
    pub fn try_begin(&self, ip: IpAddr, email: &str) -> Option<LoginAttempt<'_>> {
        self.try_begin_at(ip, email, Instant::now())
    }

    pub fn try_begin_at(&self, ip: IpAddr, email: &str, now: Instant) -> Option<LoginAttempt<'_>> {
        let email = email_hash(email);
        let pair = (ip, email);
        let mut state = self.lock();
        state.sweep_if_due(now);

        let new_keys = usize::from(!state.pairs.contains_key(&pair))
            + usize::from(!state.emails.contains_key(&email));
        if new_keys > 0 && state.len() + new_keys > MAX_KEYS {
            return None;
        }
        let pair_count = state.pairs.get_mut(&pair).map_or(0, |a| {
            prune(a, now, PAIR_WINDOW);
            a.len()
        });
        let email_count = state.emails.get_mut(&email).map_or(0, |a| {
            prune(a, now, EMAIL_WINDOW);
            a.len()
        });
        if pair_count >= PAIR_MAX || email_count >= EMAIL_MAX {
            return None;
        }
        state.pairs.entry(pair).or_default().push(now);
        state.emails.entry(email).or_default().push(now);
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

    #[cfg(test)]
    fn tracked_keys(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, last])
    }

    #[test]
    fn stores_only_email_hashes() {
        let limiter = LoginLimiter::new();
        assert!(limiter.try_begin(ip(1), "Geheim@Example.de").is_some());
        let state = limiter.lock();
        assert!(
            state
                .emails
                .contains_key(&email_hash(" geheim@example.de "))
        );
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
    fn full_table_refuses_new_keys_until_entries_expire() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        // Each attempt adds one pair key and one e-mail key.
        for i in 0..MAX_KEYS / 2 {
            let email = format!("u{i}@b.de");
            drop(limiter.try_begin_at(ip(1), &email, start).unwrap());
        }
        assert_eq!(limiter.tracked_keys(), MAX_KEYS);
        assert!(limiter.try_begin_at(ip(2), "neu@b.de", start).is_none());
        // Existing keys keep working within their limit.
        assert!(limiter.try_begin_at(ip(1), "u0@b.de", start).is_some());
        // Once the entries expired, a sweep makes room again.
        let later = start + EMAIL_WINDOW + Duration::from_secs(1);
        assert!(limiter.try_begin_at(ip(2), "neu@b.de", later).is_some());
        assert_eq!(limiter.tracked_keys(), 2);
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
        // 80 keys reached the first threshold (64) at a time nothing had expired.
        let state = limiter.lock();
        assert_eq!(state.size_at_last_sweep, 64);
        assert_eq!(state.len(), 80);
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
        assert_eq!(granted, PAIR_MAX);
    }
}
