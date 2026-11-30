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
//! Memory is bounded without ever dropping a counter that currently blocks:
//! - client and (client, e-mail) counters: at most [`MAX_KEYS`]. Blocking
//!   counters are kept apart from the others, so making room only looks at
//!   counters that may go: expired ones first, then the least recently active.
//! - e-mail counters: a separate table of at most [`MAX_EMAILS`] that only
//!   loses expired entries.
//!
//! A full table neither refuses an attempt by itself nor lets it through
//! without a limit: an attempt for which a counter cannot be created is
//! charged to one overflow counter shared by all such attempts
//! ([`OVERFLOW_LIMIT`]). Only attempts that need it are refused while it is
//! at its limit.

use std::collections::hash_map::Entry;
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
/// Failed attempts without their own counters, across all such attempts.
const OVERFLOW_LIMIT: (usize, Duration) = (30, Duration::from_secs(60));
/// A saturated table is reported at most this often.
const WARN_INTERVAL: Duration = Duration::from_secs(60);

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

/// Adds `at`, keeping the attempts in ascending order.
fn insert_sorted(attempts: &mut Vec<Instant>, at: Instant) {
    let pos = attempts.partition_point(|t| *t <= at);
    attempts.insert(pos, at);
}

/// Removes one attempt made at `at`, keeping the order.
fn remove_one(attempts: Option<&mut Vec<Instant>>, at: Instant) {
    if let Some(attempts) = attempts
        && let Some(pos) = attempts.iter().position(|t| *t == at)
    {
        attempts.remove(pos);
    }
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

/// Where a counter is filed in [`Indexes`].
#[derive(Clone, Copy)]
enum Slot {
    /// Does not block and may be evicted. `activity` is its last attempt,
    /// `expiry` the time that attempt expires.
    Evictable { expiry: Instant, activity: Instant },
    /// Blocks until the given time.
    Blocking(Instant),
}

impl Slot {
    /// `attempts` in ascending order; `fallback` stands in for the last
    /// attempt of an empty counter.
    fn of(key: Key, attempts: &[Instant], fallback: Instant) -> Slot {
        let (limit, window) = key.limit();
        if attempts.len() >= limit {
            Slot::Blocking(attempts[attempts.len() - limit] + window)
        } else {
            let activity = attempts.last().copied().unwrap_or(fallback);
            Slot::Evictable {
                expiry: activity + window,
                activity,
            }
        }
    }
}

struct Counter {
    /// Ascending.
    attempts: Vec<Instant>,
    /// Unique per counter; breaks ties in the indexes.
    id: u64,
    slot: Option<Slot>,
}

type Index = BTreeMap<(Instant, u64), Key>;

/// Orders of the client counters. Blocking counters are only in `blocking`,
/// so making room never has to step over them.
#[derive(Default)]
struct Indexes {
    /// Non-blocking counters by the time their last attempt expires.
    by_expiry: Index,
    /// Non-blocking counters by their last attempt, least recent first.
    by_activity: Index,
    /// Blocking counters by the time they stop blocking.
    blocking: Index,
}

impl Indexes {
    fn insert(&mut self, slot: Slot, id: u64, key: Key) {
        match slot {
            Slot::Evictable { expiry, activity } => {
                self.by_expiry.insert((expiry, id), key);
                self.by_activity.insert((activity, id), key);
            }
            Slot::Blocking(until) => {
                self.blocking.insert((until, id), key);
            }
        }
    }

    fn remove(&mut self, slot: Slot, id: u64) {
        match slot {
            Slot::Evictable { expiry, activity } => {
                self.by_expiry.remove(&(expiry, id));
                self.by_activity.remove(&(activity, id));
            }
            Slot::Blocking(until) => {
                self.blocking.remove(&(until, id));
            }
        }
    }

    /// Files the counter anew after its attempts changed.
    fn refile(&mut self, key: Key, counter: &mut Counter, fallback: Instant) {
        if let Some(old) = counter.slot {
            self.remove(old, counter.id);
        }
        let slot = Slot::of(key, &counter.attempts, fallback);
        self.insert(slot, counter.id, key);
        counter.slot = Some(slot);
    }
}

/// Client and (client, e-mail) counters.
#[derive(Default)]
struct Clients {
    counters: HashMap<Key, Counter>,
    index: Indexes,
    next_id: u64,
    size_at_last_sweep: usize,
}

impl Clients {
    /// Prunes an existing counter; `Some(true)` if it blocks.
    fn check(&mut self, key: Key, now: Instant) -> Option<bool> {
        let counter = self.counters.get_mut(&key)?;
        prune(&mut counter.attempts, key.limit(), now);
        self.index.refile(key, counter, now);
        Some(counter.attempts.len() >= key.limit().0)
    }

    /// Counts an attempt, creating the counter if needed.
    fn add(&mut self, key: Key, now: Instant) {
        let counter = match self.counters.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let id = self.next_id;
                self.next_id += 1;
                entry.insert(Counter {
                    attempts: Vec::new(),
                    id,
                    slot: None,
                })
            }
        };
        insert_sorted(&mut counter.attempts, now);
        self.index.refile(key, counter, now);
    }

    /// Takes back the attempt made at `at`.
    fn release(&mut self, key: Key, at: Instant) {
        if let Some(counter) = self.counters.get_mut(&key) {
            remove_one(Some(&mut counter.attempts), at);
            self.index.refile(key, counter, at);
        }
    }

    fn sweep_if_due(&mut self, now: Instant) {
        if self.counters.len() < MIN_SWEEP_SIZE.max(2 * self.size_at_last_sweep) {
            return;
        }
        let index = &mut self.index;
        self.counters.retain(|key, counter| {
            prune(&mut counter.attempts, key.limit(), now);
            if counter.attempts.is_empty() {
                if let Some(slot) = counter.slot {
                    index.remove(slot, counter.id);
                }
                false
            } else {
                index.refile(*key, counter, now);
                true
            }
        });
        self.size_at_last_sweep = self.counters.len();
    }

    /// Moves the counter whose block ended first back among the evictable
    /// ones. Returns whether there was one.
    fn release_ended_block(&mut self, now: Instant) -> bool {
        let Some(entry) = self.index.blocking.first_entry() else {
            return false;
        };
        if entry.key().0 > now {
            return false;
        }
        let key = entry.remove();
        let counter = self.counters.get_mut(&key).expect("index matches table");
        counter.slot = None;
        prune(&mut counter.attempts, key.limit(), now);
        self.index.refile(key, counter, now);
        true
    }

    /// The counter to evict next, never one of `keep`: an expired one if
    /// there is one, else the least recently active. Blocking counters are
    /// not in these indexes; `keep` holds at most two keys, so this is
    /// O(log n).
    fn candidate(&self, keep: &[Key], now: Instant) -> Option<Key> {
        let first = |index: &Index| {
            index
                .iter()
                .find(|(_, key)| !keep.contains(key))
                .map(|(&(at, _), &key)| (at, key))
        };
        match first(&self.index.by_expiry)? {
            (expiry, key) if expiry <= now => Some(key),
            _ => first(&self.index.by_activity).map(|(_, key)| key),
        }
    }

    /// Frees room for up to `needed` new counters without touching `keep` or
    /// any blocking counter. Returns how many new counters fit afterwards
    /// (fewer than `needed` only if no other counter may go).
    fn make_room(&mut self, needed: usize, keep: &[Key], now: Instant, max: usize) -> usize {
        let mut excess = (self.counters.len() + needed).saturating_sub(max);
        while excess > 0 {
            // Counters whose block has ended become candidates again, one
            // per step, so each eviction does a bounded amount of work.
            let released = self.release_ended_block(now);
            let Some(key) = self.candidate(keep, now) else {
                if released {
                    continue;
                }
                break;
            };
            let counter = self.counters.remove(&key).expect("index matches table");
            if let Some(slot) = counter.slot {
                self.index.remove(slot, counter.id);
            }
            excess -= 1;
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
    /// Attempts charged because one of their counters could not be created.
    overflow: Vec<Instant>,
    last_warning: Option<Instant>,
}

pub struct LoginLimiter {
    state: Mutex<State>,
    max_keys: usize,
    max_emails: usize,
    /// Whether the per-e-mail counter applies (see [`LoginLimiter::clients_only`]).
    per_email: bool,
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
    /// Whether this attempt was charged to the overflow counter.
    overflow: bool,
    at: Instant,
}

impl LoginAttempt<'_> {
    /// The login worked: release the reservation.
    pub fn succeeded(self) {
        let mut guard = self.limiter.lock();
        let state = &mut *guard;
        for key in self.keys.into_iter().flatten() {
            state.clients.release(key, self.at);
        }
        if let Some(email) = self.email {
            remove_one(state.emails.counters.get_mut(&email), self.at);
        }
        if self.overflow {
            remove_one(Some(&mut state.overflow), self.at);
        }
    }
}

impl LoginLimiter {
    pub fn new() -> LoginLimiter {
        LoginLimiter::default()
    }

    /// A limiter without the per-e-mail counter: only the per-client and
    /// per-(client, name) limits apply. For the Root account and the setup
    /// code, where a counter shared by all clients would let anybody lock
    /// out the one operator. For the same reason an attempt whose counters
    /// do not fit a full table passes uncounted instead of being charged to
    /// the shared overflow counter.
    pub fn clients_only() -> LoginLimiter {
        LoginLimiter {
            per_email: false,
            ..LoginLimiter::default()
        }
    }

    fn with_caps(max_keys: usize, max_emails: usize) -> LoginLimiter {
        LoginLimiter {
            state: Mutex::default(),
            max_keys,
            max_emails,
            per_email: true,
        }
    }

    /// Forgets every counted attempt (e.g. after the Root password was reset).
    pub fn clear(&self) {
        *self.lock() = State::default();
    }

    /// Reserves a login attempt, or `None` when a limit is reached. A full
    /// table alone never refuses: an attempt whose counters do not fit is
    /// charged to the shared overflow counter instead.
    pub fn try_begin(&self, ip: IpAddr, email: &str) -> Option<LoginAttempt<'_>> {
        self.try_begin_at(ip, email, Instant::now())
    }

    pub fn try_begin_at(&self, ip: IpAddr, email: &str, now: Instant) -> Option<LoginAttempt<'_>> {
        self.begin(ip, Some(email), now)
    }

    /// Reserves an attempt against the per-client counter only (no
    /// per-(client, e-mail) and no per-e-mail counter): for logins that have
    /// their own limiter (Root) but must not get a second client budget.
    ///
    /// Refuses only when this client's own counter blocks. When the table is
    /// full and the shared overflow counter is exhausted (a flood from many
    /// addresses), the attempt passes uncounted instead: the Root login must
    /// never be refused by other clients' floods; its own brakes still apply.
    pub fn try_begin_client(&self, ip: IpAddr) -> Option<LoginAttempt<'_>> {
        self.try_begin_client_at(ip, Instant::now())
    }

    pub fn try_begin_client_at(&self, ip: IpAddr, now: Instant) -> Option<LoginAttempt<'_>> {
        self.begin(ip, None, now)
    }

    fn begin(&self, ip: IpAddr, email: Option<&str>, now: Instant) -> Option<LoginAttempt<'_>> {
        let email = email.map(email_hash);
        let per_email = self.per_email && email.is_some();
        // Client counter first: if only one new counter fits, it is the one
        // that also catches spraying across e-mail addresses.
        let keys = [
            Some(Key::Client(client_group(ip))),
            email.map(|email| Key::Pair(pair_group(ip), email)),
        ];
        let present: Vec<Key> = keys.iter().flatten().copied().collect();
        let mut guard = self.lock();
        let state = &mut *guard;
        let clients = &mut state.clients;
        let emails = &mut state.emails;
        clients.sweep_if_due(now);
        emails.sweep_if_due(now, self.max_emails);

        let mut limited = false;
        for &key in &present {
            limited |= clients.check(key, now) == Some(true);
        }
        if per_email
            && let Some(email) = email
            && let Some(attempts) = emails.counters.get_mut(&email)
        {
            prune(attempts, EMAIL_LIMIT, now);
            limited |= attempts.len() >= EMAIL_LIMIT.0;
        }
        if limited {
            return None;
        }

        let missing = present
            .iter()
            .filter(|key| !clients.counters.contains_key(key))
            .count();
        let mut room = clients.make_room(missing, &present, now, self.max_keys);
        let counted = keys.map(|key| {
            let key = key?;
            if clients.counters.contains_key(&key) {
                Some(key)
            } else if room > 0 {
                room -= 1;
                Some(key)
            } else {
                None
            }
        });
        let all_counted = keys
            .iter()
            .zip(&counted)
            .all(|(key, counted)| key.is_none() || counted.is_some());
        let email_counted = per_email
            && email.is_some_and(|email| {
                emails.counters.contains_key(&email) || emails.counters.len() < self.max_emails
            });

        let mut overflow = !all_counted || (per_email && !email_counted);
        if overflow && (email.is_none() || !self.per_email) {
            // Client-only attempts and limiters without the e-mail counter
            // (Root login, setup code) never depend on the shared overflow
            // counter: uncounted rather than refused, so a flood from many
            // addresses cannot lock the operator out.
            overflow = false;
        } else if overflow {
            let warned = state.last_warning;
            if warned.is_none_or(|t| now.saturating_duration_since(t) >= WARN_INTERVAL) {
                state.last_warning = Some(now);
                tracing::warn!(
                    "login rate limit table full; attempts without own counters share the overflow limit"
                );
            }
            prune(&mut state.overflow, OVERFLOW_LIMIT, now);
            if state.overflow.len() >= OVERFLOW_LIMIT.0 {
                return None;
            }
            insert_sorted(&mut state.overflow, now);
        }
        for key in counted.into_iter().flatten() {
            state.clients.add(key, now);
        }
        let email = email.filter(|_| email_counted);
        if let Some(email) = email {
            state.emails.counters.entry(email).or_default().push(now);
        }
        Some(LoginAttempt {
            limiter: self,
            keys: counted,
            email,
            overflow,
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
    fn clients_only_has_no_shared_counter_and_can_be_cleared() {
        let limiter = LoginLimiter::clients_only();
        let start = Instant::now();
        for i in 0..200 {
            fail(&limiter, ip((i / 4) as u8), "root", start);
        }
        assert!(limiter.try_begin_at(ip(250), "root", start).is_some());
        assert!(limiter.lock().emails.counters.is_empty());
        // The per-(client, name) limit still applies.
        for _ in 0..5 {
            fail(&limiter, ip(251), "root", start);
        }
        assert!(limiter.try_begin_at(ip(251), "root", start).is_none());
        limiter.clear();
        assert!(limiter.try_begin_at(ip(251), "root", start).is_some());
    }

    #[test]
    fn client_only_attempts_share_the_client_budget() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        // 25 attempts through the client counter alone, 25 with e-mails.
        for _ in 0..25 {
            drop(limiter.try_begin_client_at(ip(7), start).expect("allowed"));
        }
        for i in 0..25 {
            fail(&limiter, ip(7), &format!("u{i}@b.de"), start);
        }
        assert!(limiter.try_begin_client_at(ip(7), start).is_none());
        assert!(limiter.try_begin_at(ip(7), "x@b.de", start).is_none());
        // No e-mail or pair counter was created by client-only attempts.
        assert!(limiter.try_begin_client_at(ip(8), start).is_some());
        let state = limiter.lock();
        assert_eq!(state.emails.counters.len(), 25);
    }

    #[test]
    fn client_only_attempts_pass_a_full_table() {
        let limiter = LoginLimiter::with_caps(11, 100);
        let start = Instant::now();
        let _held = fill_with_blocking(&limiter, start);
        // Other clients exhaust the shared overflow counter.
        for i in 0..OVERFLOW_LIMIT.0 {
            fail(&limiter, nth_ip(i), &format!("x{i}@b.de"), start);
        }
        assert!(limiter.try_begin_at(ip(200), "y@b.de", start).is_none());
        // A client-only attempt still passes (uncounted) ...
        let attempt = limiter
            .try_begin_client_at(ip(200), start)
            .expect("never refused by the overflow");
        assert!(!attempt.overflow);
        drop(attempt);
        assert!(limiter.try_begin_client_at(ip(201), start).is_some());
        // ... but a client whose own counter blocks stays refused.
        assert!(limiter.try_begin_client_at(ip(1), start).is_none());
    }

    #[test]
    fn clients_only_limiter_passes_a_full_table() {
        let limiter = LoginLimiter {
            per_email: false,
            ..LoginLimiter::with_caps(11, 100)
        };
        let start = Instant::now();
        let _held = fill_with_blocking(&limiter, start);
        // The table is full of blocking counters: new clients do not fit,
        // yet their Root attempts pass, uncounted and without overflow.
        for n in 10..100 {
            let attempt = limiter
                .try_begin_at(ip(n), "root", start)
                .expect("never refused by a full table");
            assert!(!attempt.overflow);
            drop(attempt);
        }
        assert!(limiter.lock().overflow.is_empty());
        // The blocked client stays blocked.
        assert!(limiter.try_begin_at(ip(1), "root", start).is_none());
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
        assert_eq!(state.clients.index.by_activity.len(), MAX_KEYS);
        assert!(state.clients.index.blocking.is_empty());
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

    /// Fills a table of 11 counters with blocking ones: ip 1 fails five
    /// times on each of ten addresses (ten blocking pairs, a blocking client
    /// counter). The last failure is returned still held.
    fn fill_with_blocking(limiter: &LoginLimiter, start: Instant) -> LoginAttempt<'_> {
        for k in 0..10 {
            for n in 0..5 {
                if (k, n) != (9, 4) {
                    fail(limiter, ip(1), &format!("u{k}@b.de"), start);
                }
            }
        }
        limiter
            .try_begin_at(ip(1), "u9@b.de", start)
            .expect("allowed")
    }

    #[test]
    fn full_table_of_blocking_counters_charges_overflow() {
        let limiter = LoginLimiter::with_caps(11, 100);
        let start = Instant::now();
        let held = fill_with_blocking(&limiter, start);
        // New clients find no room and share the overflow counter: 30 pass ...
        for i in 0..30 {
            fail(&limiter, nth_ip(i), &format!("x{i}@b.de"), start);
        }
        // ... then every attempt that would need it is refused.
        assert!(
            limiter
                .try_begin_at(nth_ip(30), "x30@b.de", start)
                .is_none()
        );
        assert!(limiter.try_begin_at(nth_ip(0), "x0@b.de", start).is_none());
        {
            let state = limiter.lock();
            assert_eq!(state.clients.counters.len(), 11);
            assert_eq!(state.overflow.len(), 30);
        }
        // An attempt whose counters all exist does not need the overflow.
        held.succeeded();
        fail(&limiter, ip(1), "u9@b.de", start);
        assert_eq!(limiter.lock().overflow.len(), 30);
    }

    #[test]
    fn full_email_table_charges_overflow() {
        let limiter = LoginLimiter::with_caps(MAX_KEYS, 3);
        let start = Instant::now();
        for i in 0..20 {
            fail(&limiter, ip(i / 4), "opfer@b.de", start);
        }
        fail(&limiter, ip(30), "u1@b.de", start);
        fail(&limiter, ip(31), "u2@b.de", start);
        // A new address gets no counter but is charged to the overflow:
        // 30 failures pass, then new addresses are refused.
        for i in 0..30 {
            fail(&limiter, nth_ip(i), "neu@b.de", start);
        }
        assert!(
            limiter
                .try_begin_at(nth_ip(30), "neu@b.de", start)
                .is_none()
        );
        assert!(limiter.try_begin_at(nth_ip(31), "x@b.de", start).is_none());
        // Tracked addresses go on as before.
        fail(&limiter, ip(99), "u1@b.de", start);
        assert!(limiter.try_begin_at(ip(98), "opfer@b.de", start).is_none());
        let state = limiter.lock();
        assert_eq!(state.emails.counters.len(), 3);
        assert_eq!(state.emails.counters[&email_hash("u1@b.de")].len(), 2);
        assert_eq!(state.overflow.len(), 30);
    }

    #[test]
    fn blocking_counters_do_not_hide_evictable_ones() {
        // 330 blocking counters (30 clients with ten blocking pairs each and
        // a blocking client counter), then two evictable ones behind them.
        let max_keys = 30 * 11 + 2;
        let limiter = LoginLimiter::with_caps(max_keys, MAX_EMAILS);
        let start = Instant::now();
        for i in 0..30 {
            for k in 0..10 {
                for _ in 0..5 {
                    fail(&limiter, nth_ip(i), &format!("u{i}-{k}@b.de"), start);
                }
            }
        }
        fail(&limiter, ip(250), "b@b.de", start);
        // A new client takes the evictable places and gets real counters.
        fail(&limiter, ip(251), "neu@b.de", start);
        let state = limiter.lock();
        let clients = &state.clients.counters;
        assert_eq!(clients.len(), max_keys);
        assert!(clients.contains_key(&Key::Client(ip(251))));
        assert!(clients.contains_key(&Key::Pair(ip(251), email_hash("neu@b.de"))));
        assert!(!clients.contains_key(&Key::Client(ip(250))));
        assert_eq!(state.clients.index.blocking.len(), 330);
        assert_eq!(state.clients.index.by_activity.len(), 2);
        assert!(state.overflow.is_empty());
    }

    #[test]
    fn ended_blocks_become_evictable() {
        let limiter = LoginLimiter::with_caps(11, 100);
        let start = Instant::now();
        drop(fill_with_blocking(&limiter, start));
        // The pairs stop blocking after 5 minutes, the client counter not.
        let later = start + Duration::from_secs(5 * 60 + 1);
        fail(&limiter, ip(2), "neu@b.de", later);
        assert!(limiter.try_begin_at(ip(1), "u0@b.de", later).is_none());
        let state = limiter.lock();
        assert!(state.clients.counters.contains_key(&Key::Client(ip(2))));
        assert!(state.clients.counters.contains_key(&Key::Client(ip(1))));
        assert!(state.overflow.is_empty());
    }

    #[test]
    fn overflow_recovers_after_a_minute() {
        let limiter = LoginLimiter::with_caps(11, 100);
        let start = Instant::now();
        drop(fill_with_blocking(&limiter, start));
        for i in 0..30 {
            fail(&limiter, nth_ip(i), &format!("x{i}@b.de"), start);
        }
        let soon = start + Duration::from_secs(59);
        assert!(limiter.try_begin_at(nth_ip(30), "x30@b.de", soon).is_none());
        let later = start + Duration::from_secs(61);
        fail(&limiter, nth_ip(30), "x30@b.de", later);
        // The blocking counters still block.
        assert!(limiter.try_begin_at(ip(1), "u0@b.de", later).is_none());
    }

    #[test]
    fn success_releases_overflow_charge() {
        let limiter = LoginLimiter::with_caps(11, 100);
        let start = Instant::now();
        drop(fill_with_blocking(&limiter, start));
        for i in 0..30 {
            let attempt = limiter.try_begin_at(nth_ip(i), &format!("x{i}@b.de"), start);
            attempt.expect("allowed").succeeded();
        }
        assert!(limiter.lock().overflow.is_empty());
        for i in 30..60 {
            fail(&limiter, nth_ip(i), &format!("x{i}@b.de"), start);
        }
        assert!(
            limiter
                .try_begin_at(nth_ip(60), "x60@b.de", start)
                .is_none()
        );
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
