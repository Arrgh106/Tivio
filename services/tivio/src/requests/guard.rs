//! In-memory protection of the request links: autoplay, one action per
//! request at a time, a rate limit per profile, and the last clip served.
//!
//! All state lives in this process only; a restart forgets it (the worst
//! case is one more audit entry or request, which Radarr/Sonarr ignore as
//! duplicates). Every map drops its expired entries when it grows past
//! [`PRUNE_ABOVE`].

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use super::clips::Clip;
use crate::db::ProfileRef;

/// A link opened this soon after the stream list (or after the last such
/// open) is the player starting by itself, not a tap.
pub const AUTOPLAY_GUARD: Duration = Duration::from_secs(3);
/// How long the first outcome of a request answers repeated taps.
pub const LOCK_WINDOW: Duration = Duration::from_secs(600);
/// Actions per profile within [`RATE_WINDOW`].
pub const RATE_LIMIT: usize = 20;
pub const RATE_WINDOW: Duration = Duration::from_secs(3600);
/// How long a link opened while another open of it acts waits for that
/// outcome (parallel range requests of one player get the same file).
pub const CLAIM_WAIT: Duration = Duration::from_secs(2);
/// Maps are pruned of expired entries once they hold more than this.
const PRUNE_ABOVE: usize = 10_000;

/// The result of one request action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Requested,
    AlreadyDownloading,
    AlreadyAvailable,
    Failed,
    RateLimited,
}

/// The answer to [`Guard::claim`].
pub enum Claim {
    /// Nobody acts on this request: the caller does and sends its outcome.
    Fresh(watch::Sender<Option<Outcome>>),
    /// An action ran or runs within [`LOCK_WINDOW`]: its outcome (`None`
    /// while it runs).
    Existing(watch::Receiver<Option<Outcome>>),
}

type Lock = (Instant, watch::Receiver<Option<Outcome>>);

/// The outcome behind [`Claim::Existing`]: at once when there is one, else
/// as soon as the running action sends it, at most [`CLAIM_WAIT`]; `None`
/// when it does not come (still running, or the action died).
pub async fn await_outcome(mut rx: watch::Receiver<Option<Outcome>>) -> Option<Outcome> {
    if let Ok(Ok(outcome)) = tokio::time::timeout(CLAIM_WAIT, rx.wait_for(Option::is_some)).await {
        return *outcome;
    }
    *rx.borrow()
}

pub struct Guard {
    /// [`AUTOPLAY_GUARD`]; tests that must not depend on the machine's speed
    /// widen it ([`Guard::with_autoplay_window`]).
    autoplay_window: Duration,
    /// (add-on key hash, title) → last time the list or a link was served.
    served: Mutex<HashMap<(String, String), Instant>>,
    /// (profile, scope) → start of the action and its outcome.
    locks: Mutex<HashMap<(ProfileRef, String), Lock>>,
    /// Profile → times of its actions within [`RATE_WINDOW`].
    rates: Mutex<HashMap<ProfileRef, VecDeque<Instant>>>,
    /// (profile, scope) → the clip served last, and when.
    clips: Mutex<HashMap<(ProfileRef, String), (Instant, Clip)>>,
}

fn expired(since: Instant, now: Instant, window: Duration) -> bool {
    now.saturating_duration_since(since) >= window
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // The maps stay consistent even if a holder panicked.
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Default for Guard {
    fn default() -> Self {
        Self::with_autoplay_window(AUTOPLAY_GUARD)
    }
}

impl Guard {
    /// A guard whose autoplay window is `window` instead of
    /// [`AUTOPLAY_GUARD`].
    pub fn with_autoplay_window(window: Duration) -> Self {
        Guard {
            autoplay_window: window,
            served: Mutex::default(),
            locks: Mutex::default(),
            rates: Mutex::default(),
            clips: Mutex::default(),
        }
    }

    /// The stream list with a request entry for `title` was served.
    pub fn list_served(&self, key_hash: &str, title: &str, now: Instant) {
        let mut served = lock(&self.served);
        if served.len() > PRUNE_ABOVE {
            served.retain(|_, at| !expired(*at, now, self.autoplay_window));
        }
        served.insert((key_hash.to_owned(), title.to_owned()), now);
    }

    /// Whether a link for `title` opened at `now` is autoplay: within
    /// [`AUTOPLAY_GUARD`] (the guard's window) of the list or of the last
    /// autoplay open (the window slides with every hit).
    pub fn is_autoplay(&self, key_hash: &str, title: &str, now: Instant) -> bool {
        let mut served = lock(&self.served);
        match served.get_mut(&(key_hash.to_owned(), title.to_owned())) {
            Some(at) if !expired(*at, now, self.autoplay_window) => {
                *at = now;
                true
            }
            _ => false,
        }
    }

    /// Claims the action for `scope` of `profile`; see [`Claim`]. The action
    /// owns the sender until it has sent its outcome
    /// ([`super::execute::run`]); a lock whose sender went without an
    /// outcome (the action died) is free again.
    pub fn claim(&self, profile: ProfileRef, scope: &str, now: Instant) -> Claim {
        let mut locks = lock(&self.locks);
        let id = (profile, scope.to_owned());
        if let Some((since, rx)) = locks.get(&id) {
            let abandoned = rx.borrow().is_none() && rx.has_changed().is_err();
            if !expired(*since, now, LOCK_WINDOW) && !abandoned {
                return Claim::Existing(rx.clone());
            }
        }
        if locks.len() > PRUNE_ABOVE {
            locks.retain(|_, (since, _)| !expired(*since, now, LOCK_WINDOW));
        }
        let (tx, rx) = watch::channel(None);
        locks.insert(id, (now, rx));
        Claim::Fresh(tx)
    }

    /// Whether `scope` of `profile` is being requested: an action runs, or
    /// one within [`LOCK_WINDOW`] requested it (outcome `Requested` or
    /// `AlreadyDownloading`). Read only; a failed or abandoned action does
    /// not count.
    pub fn is_requesting(&self, profile: ProfileRef, scope: &str, now: Instant) -> bool {
        let locks = lock(&self.locks);
        let Some((since, rx)) = locks.get(&(profile, scope.to_owned())) else {
            return false;
        };
        if expired(*since, now, LOCK_WINDOW) {
            return false;
        }
        match *rx.borrow() {
            // Running while its sender lives.
            None => rx.has_changed().is_ok(),
            Some(outcome) => matches!(outcome, Outcome::Requested | Outcome::AlreadyDownloading),
        }
    }

    /// Frees the lock of `scope` (the action did not happen).
    pub fn release(&self, profile: ProfileRef, scope: &str) {
        lock(&self.locks).remove(&(profile, scope.to_owned()));
    }

    /// Takes one of the [`RATE_LIMIT`] actions per [`RATE_WINDOW`] of
    /// `profile`; `false` when none is left.
    pub fn take_rate_slot(&self, profile: ProfileRef, now: Instant) -> bool {
        let mut rates = lock(&self.rates);
        if rates.len() > PRUNE_ABOVE {
            rates.retain(|_, times| times.back().is_some_and(|t| !expired(*t, now, RATE_WINDOW)));
        }
        let times = rates.entry(profile).or_default();
        while times.front().is_some_and(|t| expired(*t, now, RATE_WINDOW)) {
            times.pop_front();
        }
        if times.len() >= RATE_LIMIT {
            return false;
        }
        times.push_back(now);
        true
    }

    /// The clip served last for `scope` of `profile`, within [`LOCK_WINDOW`].
    pub fn last_clip(&self, profile: ProfileRef, scope: &str) -> Option<Clip> {
        self.last_clip_at(profile, scope, Instant::now())
    }

    fn last_clip_at(&self, profile: ProfileRef, scope: &str, now: Instant) -> Option<Clip> {
        lock(&self.clips)
            .get(&(profile, scope.to_owned()))
            .filter(|(at, _)| !expired(*at, now, LOCK_WINDOW))
            .map(|(_, clip)| *clip)
    }

    /// Remembers the clip served for `scope` of `profile`, so that the
    /// player's follow-up range requests get the same file.
    pub fn set_last_clip(&self, profile: ProfileRef, scope: &str, clip: Clip, now: Instant) {
        let mut clips = lock(&self.clips);
        if clips.len() > PRUNE_ABOVE {
            clips.retain(|_, (at, _)| !expired(*at, now, LOCK_WINDOW));
        }
        clips.insert((profile, scope.to_owned()), (now, clip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requesting_while_running_or_requested() {
        let g = Guard::default();
        let p = profile(1);
        let t0 = Instant::now();
        assert!(!g.is_requesting(p, "movie:1", t0));
        let Claim::Fresh(tx) = g.claim(p, "movie:1", t0) else {
            panic!("fresh claim expected");
        };
        assert!(g.is_requesting(p, "movie:1", t0));
        assert!(!g.is_requesting(p, "movie:2", t0));
        assert!(!g.is_requesting(profile(2), "movie:1", t0));
        tx.send(Some(Outcome::Requested)).unwrap();
        assert!(g.is_requesting(p, "movie:1", t0 + ms(1000)));
        assert!(!g.is_requesting(p, "movie:1", t0 + LOCK_WINDOW));
        // Failed, already available, abandoned: not requesting.
        for outcome in [Outcome::Failed, Outcome::AlreadyAvailable] {
            let Claim::Fresh(tx) = g.claim(p, "movie:3", t0) else {
                panic!("fresh claim expected");
            };
            tx.send(Some(outcome)).unwrap();
            assert!(!g.is_requesting(p, "movie:3", t0));
            g.release(p, "movie:3");
        }
        let Claim::Fresh(tx) = g.claim(p, "movie:4", t0) else {
            panic!("fresh claim expected");
        };
        drop(tx);
        assert!(!g.is_requesting(p, "movie:4", t0));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn profile(index: i16) -> ProfileRef {
        ProfileRef {
            user_id: uuid::Uuid::from_u128(7),
            profile_index: index,
        }
    }

    #[test]
    fn autoplay_window_slides_and_expires() {
        let g = Guard::default();
        let t0 = Instant::now();
        assert!(!g.is_autoplay("h", "movie/tt1", t0));
        g.list_served("h", "movie/tt1", t0);
        assert!(g.is_autoplay("h", "movie/tt1", t0 + ms(2900)));
        assert!(g.is_autoplay("h", "movie/tt1", t0 + ms(5800))); // slides with every hit
        assert!(!g.is_autoplay("h", "movie/tt1", t0 + ms(8900))); // 3.1 s quiet: deliberate tap
        assert!(!g.is_autoplay("h", "movie/tt2", t0)); // other title
        assert!(!g.is_autoplay("x", "movie/tt1", t0)); // other key
    }

    #[test]
    fn autoplay_window_can_be_widened() {
        let g = Guard::with_autoplay_window(Duration::from_secs(60));
        let t0 = Instant::now();
        g.list_served("h", "movie/tt1", t0);
        assert!(g.is_autoplay("h", "movie/tt1", t0 + ms(59_000)));
        assert!(!g.is_autoplay("h", "movie/tt1", t0 + ms(119_000)));
    }

    #[test]
    fn lock_returns_first_outcome_for_ten_minutes() {
        let g = Guard::default();
        let t0 = Instant::now();
        let Claim::Fresh(tx) = g.claim(profile(1), "movie:1", t0) else {
            panic!("first claim must be fresh");
        };
        tx.send(Some(Outcome::Requested)).unwrap();
        match g.claim(profile(1), "movie:1", t0 + ms(1000)) {
            Claim::Existing(rx) => assert_eq!(*rx.borrow(), Some(Outcome::Requested)),
            Claim::Fresh(_) => panic!("second claim must see the first"),
        }
        assert!(matches!(
            g.claim(profile(1), "movie:1", t0 + LOCK_WINDOW + ms(1000)),
            Claim::Fresh(_)
        ));
        assert!(matches!(
            g.claim(profile(2), "movie:1", t0),
            Claim::Fresh(_)
        ));
        assert!(matches!(
            g.claim(profile(1), "movie:2", t0),
            Claim::Fresh(_)
        ));
        g.release(profile(1), "movie:2");
        assert!(matches!(
            g.claim(profile(1), "movie:2", t0),
            Claim::Fresh(_)
        ));
    }

    #[test]
    fn claim_in_flight_is_existing_without_outcome() {
        let g = Guard::default();
        let t0 = Instant::now();
        let Claim::Fresh(tx) = g.claim(profile(1), "s", t0) else {
            panic!("fresh");
        };
        match g.claim(profile(1), "s", t0) {
            Claim::Existing(rx) => assert_eq!(*rx.borrow(), None),
            Claim::Fresh(_) => panic!("in flight"),
        }
        // An action that ended without an outcome (it died) frees the lock.
        drop(tx);
        assert!(matches!(g.claim(profile(1), "s", t0), Claim::Fresh(_)));
    }

    #[tokio::test]
    async fn existing_claim_waits_for_the_outcome() {
        // Sent while waiting.
        let (tx, rx) = watch::channel(None);
        let send = tokio::spawn(async move {
            tokio::time::sleep(ms(100)).await;
            tx.send(Some(Outcome::Requested)).unwrap();
            tx
        });
        let started = Instant::now();
        assert_eq!(await_outcome(rx).await, Some(Outcome::Requested));
        assert!(started.elapsed() < CLAIM_WAIT);
        drop(send.await.unwrap());

        // Already there.
        let (tx, rx) = watch::channel(Some(Outcome::Failed));
        assert_eq!(await_outcome(rx).await, Some(Outcome::Failed));
        drop(tx);

        // Cancelled action: no waiting.
        let (tx, rx) = watch::channel(None::<Outcome>);
        drop(tx);
        let started = Instant::now();
        assert_eq!(await_outcome(rx).await, None);
        assert!(started.elapsed() < ms(500));

        // Still running: gives up after CLAIM_WAIT.
        let (_tx, rx) = watch::channel(None::<Outcome>);
        let started = Instant::now();
        assert_eq!(await_outcome(rx).await, None);
        assert!(started.elapsed() >= CLAIM_WAIT);
    }

    #[test]
    fn twenty_executions_per_profile_and_hour() {
        let g = Guard::default();
        let t0 = Instant::now();
        for n in 0..RATE_LIMIT {
            assert!(g.take_rate_slot(profile(1), t0 + ms(n as u64)), "{n}");
        }
        assert!(!g.take_rate_slot(profile(1), t0 + ms(100)));
        assert!(g.take_rate_slot(profile(2), t0 + ms(100)));
        assert!(g.take_rate_slot(profile(1), t0 + RATE_WINDOW));
        assert!(!g.take_rate_slot(profile(1), t0 + RATE_WINDOW));
    }

    #[test]
    fn last_clip_lives_for_the_lock_window() {
        let g = Guard::default();
        let t0 = Instant::now();
        assert_eq!(g.last_clip(profile(1), "s"), None);
        g.set_last_clip(profile(1), "s", Clip::Requested, t0);
        assert_eq!(
            g.last_clip_at(profile(1), "s", t0 + ms(10)),
            Some(Clip::Requested)
        );
        assert_eq!(g.last_clip(profile(2), "s"), None);
        assert_eq!(g.last_clip_at(profile(1), "s", t0 + LOCK_WINDOW), None);
    }
}
