//! In-memory login rate limit.
//!
//! Limits failed logins to 5 per (client, e-mail) in 5 minutes, 20 per e-mail
//! in 15 minutes regardless of client, and 50 per client in 15 minutes across
//! all e-mails. A client is an IPv4 address or an IPv6 /64 network.
//!
//! An attempt is reserved atomically before GoTrue is asked
//! ([`LoginLimiter::try_begin`]), so parallel requests cannot slip past the
//! limit; the reservation counts as a failure unless the login succeeds
//! ([`LoginAttempt::succeeded`]). E-mail addresses are only kept as SHA-256
//! hashes.
//!
//! Memory is bounded without ever dropping a counter that currently blocks:
//! - client and (client, e-mail) counters: at most [`MAX_KEYS`]; to make room,
//!   expired counters go first, then the least recently active ones that do
//!   not block; if only blocking counters are left, the new key is refused.
//! - e-mail counters: a separate table of at most [`MAX_EMAILS`] that only
//!   loses expired entries; when it is full of active ones, only requests for
//!   an e-mail address not yet tracked are refused.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Most client and (client, e-mail) counters.
pub const MAX_KEYS: usize = 10_000;
/// Most e-mail counters.
pub const MAX_EMAILS: usize = 100_000;
/// Smallest table size that triggers the amortised sweep of expired counters.
const MIN_SWEEP_SIZE: usize = 64;
/// A full e-mail table is swept for expired entries at most this often.
const FULL_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
/// How far past enough evictable counters the search for expired ones goes.
const EXPIRED_LOOKAHEAD: usize = 256;

const PAIR_LIMIT: (usize, Duration) = (5, Duration::from_secs(5 * 60));
const EMAIL_LIMIT: (usize, Duration) = (20, Duration::from_secs(15 * 60));
const CLIENT_LIMIT: (usize, Duration) = (50, Duration::from_secs(15 * 60));

type EmailHash = [u8; 32];

fn email_hash(email: &str) -> EmailHash {
    Sha256::digest(email.trim().to_lowercase().as_bytes()).into()
}

/// IPv4 addresses as they are, IPv6 addresses reduced to their /64 network.
fn client_group(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

fn prune(attempts: &mut Vec<Instant>, (_, window): (usize, Duration), now: Instant) {
    attempts.retain(|t| now.saturating_duration_since(*t) < window);
}

/// Counters that may be evicted while they do not block.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Pair(IpAddr, EmailHash),
    Client(IpAddr),
}

impl Key {
    fn limit(self) -> (usize, Duration) {
        match self {
            Key::Pair(..) => PAIR_LIMIT,
            Key::Client(_) => CLIENT_LIMIT,
        }
    }
}

struct Counter {
    attempts: Vec<Instant>,
    /// Position in the activity order (`Clients::by_activity`).
    seq: u64,
}

/// Client and (client, e-mail) counters with an activity order for eviction.
#[derive(Default)]
struct Clients {
    counters: HashMap<Key, Counter>,
    /// Smallest sequence number = least recently active.
    by_activity: BTreeMap<u64, Key>,
    next_seq: u64,
    size_at_last_sweep: usize,
}

impl Clients {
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

    fn sweep_if_due(&mut self, now: Instant) {
        if self.counters.len() < MIN_SWEEP_SIZE.max(2 * self.size_at_last_sweep) {
            return;
        }
        self.counters.retain(|key, counter| {
            prune(&mut counter.attempts, key.limit(), now);
            !counter.attempts.is_empty()
        });
        let counters = &self.counters;
        self.by_activity.retain(|_, key| counters.contains_key(key));
        self.size_at_last_sweep = self.counters.len();
    }

    /// Frees room for `needed` new counters without touching `keep` or any
    /// blocking counter: expired counters first, then the least recently
    /// active non-blocking ones. Returns false (evicting nothing) if impossible.
    fn make_room(&mut self, needed: usize, keep: &[Key], now: Instant, max: usize) -> bool {
        let excess = (self.counters.len() + needed).saturating_sub(max);
        if excess == 0 {
            return true;
        }
        let mut expired = Vec::new();
        let mut inactive = Vec::new();
        let mut scanned_after_enough = 0;
        for (seq, key) in &self.by_activity {
            if expired.len() >= excess {
                break;
            }
            if expired.len() + inactive.len() >= excess {
                scanned_after_enough += 1;
                if scanned_after_enough > EXPIRED_LOOKAHEAD {
                    break;
                }
            }
            if keep.contains(key) {
                continue;
            }
            let counter = self.counters.get_mut(key).expect("index matches table");
            prune(&mut counter.attempts, key.limit(), now);
            if counter.attempts.is_empty() {
                expired.push(*seq);
            } else if counter.attempts.len() < key.limit().0 {
                inactive.push(*seq);
            }
        }
        if expired.len() + inactive.len() < excess {
            return false;
        }
        for seq in expired.into_iter().chain(inactive).take(excess) {
            if let Some(key) = self.by_activity.remove(&seq) {
                self.counters.remove(&key);
            }
        }
        true
    }
}

/// E-mail counters: never evicted, only expired entries are swept.
#[derive(Default)]
struct Emails {
    counters: HashMap<EmailHash, Vec<Instant>>,
    size_at_last_sweep: usize,
    last_sweep: Option<Instant>,
}

impl Emails {
    fn sweep_if_due(&mut self, now: Instant, max: usize) {
        let len = self.counters.len();
        let doubled = len >= MIN_SWEEP_SIZE.max(2 * self.size_at_last_sweep);
        let full_and_stale = len >= max
            && self
                .last_sweep
                .is_none_or(|t| now.saturating_duration_since(t) >= FULL_SWEEP_INTERVAL);
        if !(doubled || full_and_stale) {
            return;
        }
        self.counters.retain(|_, attempts| {
            prune(attempts, EMAIL_LIMIT, now);
            !attempts.is_empty()
        });
        self.size_at_last_sweep = self.counters.len();
        self.last_sweep = Some(now);
    }
}

#[derive(Default)]
struct State {
    clients: Clients,
    emails: Emails,
}

pub struct LoginLimiter {
    state: Mutex<State>,
    max_keys: usize,
    max_emails: usize,
}

impl Default for LoginLimiter {
    fn default() -> LoginLimiter {
        LoginLimiter::with_caps(MAX_KEYS, MAX_EMAILS)
    }
}

/// A reserved login attempt. Dropping it without [`succeeded`](Self::succeeded)
/// keeps it counted as a failure.
#[must_use = "an attempt counts as failed unless `succeeded` is called"]
pub struct LoginAttempt<'a> {
    limiter: &'a LoginLimiter,
    client: IpAddr,
    email: EmailHash,
    at: Instant,
}

fn remove_one(attempts: Option<&mut Vec<Instant>>, at: Instant) {
    if let Some(attempts) = attempts
        && let Some(pos) = attempts.iter().position(|t| *t == at)
    {
        attempts.swap_remove(pos);
    }
}

impl LoginAttempt<'_> {
    /// The login worked: release the reservation.
    pub fn succeeded(self) {
        let mut state = self.limiter.lock();
        for key in [Key::Pair(self.client, self.email), Key::Client(self.client)] {
            let counter = state.clients.counters.get_mut(&key);
            remove_one(counter.map(|c| &mut c.attempts), self.at);
        }
        remove_one(state.emails.counters.get_mut(&self.email), self.at);
    }
}

impl LoginLimiter {
    pub fn new() -> LoginLimiter {
        LoginLimiter::default()
    }

    fn with_caps(max_keys: usize, max_emails: usize) -> LoginLimiter {
        LoginLimiter {
            state: Mutex::default(),
            max_keys,
            max_emails,
        }
    }

    /// Reserves a login attempt, or `None` when a limit is reached.
    pub fn try_begin(&self, ip: IpAddr, email: &str) -> Option<LoginAttempt<'_>> {
        self.try_begin_at(ip, email, Instant::now())
    }

    pub fn try_begin_at(&self, ip: IpAddr, email: &str, now: Instant) -> Option<LoginAttempt<'_>> {
        let client = client_group(ip);
        let email = email_hash(email);
        let keys = [Key::Pair(client, email), Key::Client(client)];
        let mut guard = self.lock();
        let State { clients, emails } = &mut *guard;
        clients.sweep_if_due(now);
        emails.sweep_if_due(now, self.max_emails);

        // Existing counters become the most recently active.
        let mut limited = false;
        for key in keys {
            if let Some(counter) = clients.counters.get_mut(&key) {
                prune(&mut counter.attempts, key.limit(), now);
                limited |= counter.attempts.len() >= key.limit().0;
                clients.touch(key);
            }
        }
        match emails.counters.get_mut(&email) {
            Some(attempts) => {
                prune(attempts, EMAIL_LIMIT, now);
                limited |= attempts.len() >= EMAIL_LIMIT.0;
            }
            None => limited |= emails.counters.len() >= self.max_emails,
        }
        if limited {
            return None;
        }

        let missing = keys
            .iter()
            .filter(|key| !clients.counters.contains_key(key))
            .count();
        if !clients.make_room(missing, &keys, now, self.max_keys) {
            return None;
        }
        for key in keys {
            clients.touch(key).attempts.push(now);
        }
        emails.counters.entry(email).or_default().push(now);
        Some(LoginAttempt {
            limiter: self,
            client,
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

    fn fail(limiter: &LoginLimiter, ip: IpAddr, email: &str, now: Instant) {
        drop(limiter.try_begin_at(ip, email, now).expect("allowed"));
    }

    #[test]
    fn stores_only_email_hashes() {
        let limiter = LoginLimiter::new();
        assert!(limiter.try_begin(ip(1), "Geheim@Example.de").is_some());
        let state = limiter.lock();
        let hash = email_hash(" geheim@example.de ");
        assert!(state.emails.counters.contains_key(&hash));
    }

    #[test]
    fn per_email_limit_across_ips() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for i in 0..20 {
            // Four attempts per IP stay below the per-pair limit.
            fail(&limiter, ip(i / 4), "a@b.de", start);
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
            fail(&limiter, ip(1), &format!("u{i}@b.de"), start);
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
    fn ipv6_clients_are_grouped_by_64() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        let v6 = |s: &str| s.parse::<IpAddr>().unwrap();
        for i in 1..=5 {
            fail(&limiter, v6(&format!("2001:db8::{i}")), "a@b.de", start);
        }
        let same_64 = v6("2001:db8::ffff:1234");
        assert!(limiter.try_begin_at(same_64, "a@b.de", start).is_none());
        let other_64 = v6("2001:db8:0:1::1");
        assert!(limiter.try_begin_at(other_64, "a@b.de", start).is_some());
        // IPv4 stays per address, also when it arrives IPv4-mapped.
        for _ in 0..5 {
            fail(&limiter, ip(1), "c@b.de", start);
        }
        let mapped = v6("::ffff:192.0.2.1");
        assert!(limiter.try_begin_at(mapped, "c@b.de", start).is_none());
        assert!(limiter.try_begin_at(ip(2), "c@b.de", start).is_some());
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
            fail(&limiter, ip(1), "a@b.de", start);
        }
        assert!(limiter.try_begin_at(ip(1), "a@b.de", start).is_none());
    }

    #[test]
    fn full_table_evicts_inactive_counters_instead_of_refusing() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        // Each attempt from a fresh IP with a fresh e-mail adds two client counters.
        let attempts = MAX_KEYS / 2 + 10;
        for i in 0..attempts {
            fail(&limiter, nth_ip(i), &format!("u{i}@b.de"), start);
        }
        assert!(limiter.try_begin_at(ip(1), "neu@b.de", start).is_some());
        let state = limiter.lock();
        assert_eq!(state.clients.counters.len(), MAX_KEYS);
        assert_eq!(state.clients.by_activity.len(), MAX_KEYS);
        // The oldest counters are gone, the newest are kept.
        let clients = &state.clients.counters;
        assert!(!clients.contains_key(&Key::Client(nth_ip(0))));
        assert!(clients.contains_key(&Key::Client(nth_ip(attempts - 1))));
        assert!(clients.contains_key(&Key::Client(ip(1))));
        // E-mail counters are never evicted.
        assert_eq!(state.emails.counters.len(), attempts + 1);
    }

    #[test]
    fn expired_counters_are_evicted_before_active_ones() {
        let limiter = LoginLimiter::with_caps(4, 100);
        let start = Instant::now();
        fail(&limiter, ip(1), "a@b.de", start);
        let later = start + Duration::from_secs(5 * 60 + 1);
        fail(&limiter, ip(2), "b@b.de", later);
        // Pair (ip 1, a) has expired, the client counter of ip 1 has not.
        // A newcomer needs two places: the expired pair goes first, then the
        // least recently active, non-blocking one (ip 1's client counter).
        fail(&limiter, ip(3), "c@b.de", later);
        let state = limiter.lock();
        let clients = &state.clients.counters;
        assert!(!clients.contains_key(&Key::Pair(ip(1), email_hash("a@b.de"))));
        assert!(!clients.contains_key(&Key::Client(ip(1))));
        assert!(clients.contains_key(&Key::Client(ip(2))));
    }

    #[test]
    fn blocking_counters_survive_a_flood() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        // The victim's e-mail is blocked through attempts from five IPs ...
        for i in 0..20 {
            fail(&limiter, ip(i / 4), "opfer@b.de", start);
        }
        // ... and one pair is blocked on its own.
        for _ in 0..5 {
            fail(&limiter, ip(100), "zweit@b.de", start);
        }
        // Many other IPs fill the client table several times over.
        for i in 0..3 * MAX_KEYS {
            fail(&limiter, nth_ip(i), &format!("u{i}@b.de"), start);
        }
        assert!(limiter.try_begin_at(ip(250), "opfer@b.de", start).is_none());
        assert!(limiter.try_begin_at(ip(100), "zweit@b.de", start).is_none());
    }

    #[test]
    fn only_blocking_counters_left_refuses_new_keys() {
        let limiter = LoginLimiter::with_caps(2, 100);
        let start = Instant::now();
        for _ in 0..5 {
            fail(&limiter, ip(1), "a@b.de", start);
        }
        // Only ip 1's client counter could go, but two places are needed.
        assert!(limiter.try_begin_at(ip(2), "b@b.de", start).is_none());
        assert!(limiter.try_begin_at(ip(1), "a@b.de", start).is_none());
        // Once the block expired, the counter can go.
        let later = start + Duration::from_secs(5 * 60 + 1);
        assert!(limiter.try_begin_at(ip(2), "b@b.de", later).is_some());
    }

    #[test]
    fn full_email_table_refuses_only_new_addresses() {
        let limiter = LoginLimiter::with_caps(MAX_KEYS, 3);
        let start = Instant::now();
        for i in 0..3 {
            fail(&limiter, ip(i), &format!("u{i}@b.de"), start);
        }
        assert!(limiter.try_begin_at(ip(9), "neu@b.de", start).is_none());
        assert!(limiter.try_begin_at(ip(9), "u0@b.de", start).is_some());
        // Expired entries are swept to make room again.
        let later = start + Duration::from_secs(15 * 60 + 1);
        assert!(limiter.try_begin_at(ip(9), "neu@b.de", later).is_some());
    }

    #[test]
    fn sweep_is_amortised() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        for i in 0..40 {
            fail(&limiter, nth_ip(i), &format!("u{i}@b.de"), start);
        }
        // Two client counters per attempt: 80. The first sweep ran at 64
        // counters, when nothing had expired; none since.
        let state = limiter.lock();
        assert_eq!(state.clients.size_at_last_sweep, 64);
        assert_eq!(state.clients.counters.len(), 80);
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
