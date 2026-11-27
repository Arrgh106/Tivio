//! In-memory login rate limit.
//!
//! Limits failed logins to 5 per (client, e-mail) in 5 minutes, 20 per e-mail
//! in 15 minutes regardless of client, and 50 per client in 15 minutes across
//! all e-mails. IPv4 addresses (also IPv4-mapped) count per address; for
//! IPv6 the per-client counter groups the /48 network and the (client, e-mail)
//! counter the /64 network.
//!
//! An attempt is reserved atomically before GoTrue is asked
//! ([`LoginLimiter::try_begin`]), so parallel requests cannot slip past the
//! limit; the reservation counts as a failure unless the login succeeds
//! ([`LoginAttempt::succeeded`]). E-mail addresses are only kept as SHA-256
//! hashes.
//!
//! Memory is bounded without ever dropping a counter that currently blocks,
//! and a full table never refuses a login by itself:
//! - client and (client, e-mail) counters: at most [`MAX_KEYS`]; to make room,
//!   expired counters go first, then the least recently active ones that do
//!   not block, looking at no more than [`EVICTION_SCAN`] counters. If that
//!   frees too little, the attempt goes ahead without the missing counters.
//! - e-mail counters: a separate table of at most [`MAX_EMAILS`] that only
//!   loses expired entries; when it is full, an e-mail address not yet tracked
//!   goes ahead without a counter.
//!
//! Existing counters of an attempt are always checked and, unless the login
//! succeeds, incremented.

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
/// Most counters one attempt inspects to make room.
const EVICTION_SCAN: usize = 256;

const PAIR_LIMIT: (usize, Duration) = (5, Duration::from_secs(5 * 60));
const EMAIL_LIMIT: (usize, Duration) = (20, Duration::from_secs(15 * 60));
const CLIENT_LIMIT: (usize, Duration) = (50, Duration::from_secs(15 * 60));

type EmailHash = [u8; 32];

fn email_hash(email: &str) -> EmailHash {
    Sha256::digest(email.trim().to_lowercase().as_bytes()).into()
}

/// IPv4 addresses as they are, IPv6 addresses reduced to their network of
/// `16 * segments` bits.
fn ip_group(ip: IpAddr, segments: usize) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let mut s = v6.segments();
            s[segments..].fill(0);
            IpAddr::V6(Ipv6Addr::from(s))
        }
        v4 => v4,
    }
}

/// Group of the per-client counter: IPv6 /48.
fn client_group(ip: IpAddr) -> IpAddr {
    ip_group(ip, 3)
}

/// Client part of the (client, e-mail) counter: IPv6 /64.
fn pair_group(ip: IpAddr) -> IpAddr {
    ip_group(ip, 4)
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
    #[cfg(test)]
    last_scan: usize,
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

    /// Frees room for up to `needed` new counters without touching `keep` or
    /// any blocking counter: expired counters first, then the least recently
    /// active non-blocking ones, inspecting at most [`EVICTION_SCAN`] counters.
    /// Returns how many new counters fit afterwards (possibly fewer than
    /// `needed`).
    fn make_room(&mut self, needed: usize, keep: &[Key], now: Instant, max: usize) -> usize {
        let excess = (self.counters.len() + needed).saturating_sub(max);
        if excess > 0 {
            let mut expired = Vec::new();
            let mut inactive = Vec::new();
            let mut scan = self.by_activity.iter().take(EVICTION_SCAN);
            for (seq, key) in scan.by_ref() {
                if keep.contains(key) {
                    continue;
                }
                let counter = self.counters.get_mut(key).expect("index matches table");
                prune(&mut counter.attempts, key.limit(), now);
                if counter.attempts.is_empty() {
                    expired.push(*seq);
                    if expired.len() >= excess {
                        break;
                    }
                } else if counter.attempts.len() < key.limit().0 {
                    inactive.push(*seq);
                }
            }
            #[cfg(test)]
            {
                let not_inspected = scan.count();
                self.last_scan = EVICTION_SCAN.min(self.by_activity.len()) - not_inspected;
            }
            for seq in expired.into_iter().chain(inactive).take(excess) {
                if let Some(key) = self.by_activity.remove(&seq) {
                    self.counters.remove(&key);
                }
            }
        }
        max.saturating_sub(self.counters.len()).min(needed)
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
    /// The client counters this attempt was counted in.
    keys: [Option<Key>; 2],
    /// The e-mail counter, if this attempt was counted in it.
    email: Option<EmailHash>,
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
        for key in self.keys.into_iter().flatten() {
            let counter = state.clients.counters.get_mut(&key);
            remove_one(counter.map(|c| &mut c.attempts), self.at);
        }
        if let Some(email) = self.email {
            remove_one(state.emails.counters.get_mut(&email), self.at);
        }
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

    /// Reserves a login attempt, or `None` when a limit is reached. A full
    /// table alone never refuses: the attempt then goes ahead without the
    /// counters that do not fit.
    pub fn try_begin(&self, ip: IpAddr, email: &str) -> Option<LoginAttempt<'_>> {
        self.try_begin_at(ip, email, Instant::now())
    }

    pub fn try_begin_at(&self, ip: IpAddr, email: &str, now: Instant) -> Option<LoginAttempt<'_>> {
        let email = email_hash(email);
        // Client counter first: if only one new counter fits, it is the one
        // that also catches spraying across e-mail addresses.
        let keys = [
            Key::Client(client_group(ip)),
            Key::Pair(pair_group(ip), email),
        ];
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
        if let Some(attempts) = emails.counters.get_mut(&email) {
            prune(attempts, EMAIL_LIMIT, now);
            limited |= attempts.len() >= EMAIL_LIMIT.0;
        }
        if limited {
            return None;
        }

        let missing = keys
            .iter()
            .filter(|key| !clients.counters.contains_key(key))
            .count();
        let mut room = clients.make_room(missing, &keys, now, self.max_keys);
        let mut counted = [None; 2];
        for (slot, key) in counted.iter_mut().zip(keys) {
            if !clients.counters.contains_key(&key) {
                if room == 0 {
                    continue;
                }
                room -= 1;
            }
            clients.touch(key).attempts.push(now);
            *slot = Some(key);
        }
        let email_counted =
            emails.counters.contains_key(&email) || emails.counters.len() < self.max_emails;
        if email_counted {
            emails.counters.entry(email).or_default().push(now);
        }
        Some(LoginAttempt {
            limiter: self,
            keys: counted,
            email: email_counted.then_some(email),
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
    fn ipv6_pairs_are_grouped_by_64() {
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
    fn full_table_of_blocking_counters_admits_new_clients_untracked() {
        let limiter = LoginLimiter::with_caps(2, 100);
        let start = Instant::now();
        // The pair (ip 1, a) blocks ...
        for _ in 0..5 {
            fail(&limiter, ip(1), "a@b.de", start);
        }
        // ... and the table is full: further e-mails from ip 1 get no pair
        // counter, but ip 1's existing client counter still counts them.
        for i in 0..45 {
            fail(&limiter, ip(1), &format!("u{i}@b.de"), start);
        }
        assert!(limiter.try_begin_at(ip(1), "neu@b.de", start).is_none());
        // A new client is admitted untracked, beyond the pair limit.
        for _ in 0..10 {
            fail(&limiter, ip(2), "b@b.de", start);
        }
        // The blocked pair and client stay blocked, nothing was evicted.
        assert!(limiter.try_begin_at(ip(1), "a@b.de", start).is_none());
        let state = limiter.lock();
        assert_eq!(state.clients.counters.len(), 2);
        assert!(state.clients.counters.contains_key(&Key::Client(ip(1))));
        // Untracked keys leave no counter behind; e-mail counters still count.
        assert_eq!(state.emails.counters[&email_hash("b@b.de")].len(), 10);
    }

    #[test]
    fn eviction_scan_is_bounded() {
        // 40 clients, each with ten blocking pairs and a blocking client
        // counter: 440 blocking counters, more than one scan inspects.
        let max_keys = 40 * 11;
        let limiter = LoginLimiter::with_caps(max_keys, MAX_EMAILS);
        let start = Instant::now();
        for i in 0..40 {
            for k in 0..10 {
                for _ in 0..5 {
                    fail(&limiter, nth_ip(i), &format!("u{i}-{k}@b.de"), start);
                }
            }
        }
        assert!(limiter.try_begin_at(nth_ip(0), "neu@b.de", start).is_none());
        fail(&limiter, ip(250), "neu@b.de", start);
        let state = limiter.lock();
        assert_eq!(state.clients.counters.len(), max_keys);
        assert_eq!(state.clients.last_scan, EVICTION_SCAN);
        assert!(EVICTION_SCAN < max_keys);
    }

    #[test]
    fn full_email_table_admits_new_addresses_untracked() {
        let limiter = LoginLimiter::with_caps(MAX_KEYS, 3);
        let start = Instant::now();
        for i in 0..20 {
            fail(&limiter, ip(i / 4), "opfer@b.de", start);
        }
        fail(&limiter, ip(30), "u1@b.de", start);
        fail(&limiter, ip(31), "u2@b.de", start);
        // A new address is admitted untracked, beyond the e-mail limit.
        for i in 0..25 {
            fail(&limiter, nth_ip(i), "neu@b.de", start);
        }
        // The blocked address stays blocked; an existing one still counts.
        assert!(limiter.try_begin_at(ip(99), "opfer@b.de", start).is_none());
        fail(&limiter, ip(99), "u1@b.de", start);
        let state = limiter.lock();
        assert_eq!(state.emails.counters.len(), 3);
        assert!(!state.emails.counters.contains_key(&email_hash("neu@b.de")));
        assert_eq!(state.emails.counters[&email_hash("u1@b.de")].len(), 2);
    }

    #[test]
    fn ipv6_client_counter_groups_by_48_pair_by_64() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        let v6 = |s: &str| s.parse::<IpAddr>().unwrap();
        for i in 1..=5 {
            fail(&limiter, v6(&format!("2001:db8:0:1::{i}")), "a@b.de", start);
        }
        // Same /64: the pair blocks; other /64 in the same /48: it does not.
        assert!(
            limiter
                .try_begin_at(v6("2001:db8:0:1::99"), "a@b.de", start)
                .is_none()
        );
        fail(&limiter, v6("2001:db8:0:2::1"), "a@b.de", start);
        // 50 failures spread over many /64s of one /48 block the whole /48 ...
        for i in 0..44 {
            let addr = v6(&format!("2001:db8:0:{:x}::1", 0x100 + i));
            fail(&limiter, addr, &format!("u{i}@b.de"), start);
        }
        let fresh_64 = v6("2001:db8:0:ffff::1");
        assert!(limiter.try_begin_at(fresh_64, "neu@b.de", start).is_none());
        // ... but not the neighbouring /48.
        fail(&limiter, v6("2001:db8:1::1"), "neu@b.de", start);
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
