//! The live status of the app contract: `GET statusUrl` with `Accept:
//! text/event-stream` keeps the connection open and sends the state as
//! Server-Sent Events (`event: status`, `data:` the fields of the JSON
//! answer) whenever it changes, with a `: ping` comment line every
//! [`LIVE_PING`]. The stream ends after `available`, when the profile loses
//! the right (or the key or the service goes), after [`LIVE_MAX`] and when
//! the service shuts down.
//!
//! All connections on one page of one profile share one poller (a task per
//! page that publishes into a [`watch`] channel and ends with its last
//! listener): it asks Radarr/Sonarr past the state cache every
//! [`LIVE_TICK_DOWNLOADING`] while a download runs, else every
//! [`LIVE_TICK`], and searches the profile's sources at most every
//! [`LIVE_SEARCH_EVERY`] (and once more when the state turns
//! `available_soon`). A profile holds at most [`LIVE_PER_PROFILE`] live
//! connections; more get 429. Keys and links are never logged.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

use super::Requests;
use super::link::RequestTarget;
use super::status::RequestStatus;
use super::web::{
    Authorized, contract_json, page_media, read_arr_status, still_allowed, unknown_status,
};
use crate::AppState;
use crate::addon::{EpisodeMatch, SourceSearch, search_sources};
use crate::db::ProfileRef;

/// How often a poller asks Radarr/Sonarr while the title downloads.
pub const LIVE_TICK_DOWNLOADING: Duration = Duration::from_millis(2500);
/// How often a poller asks Radarr/Sonarr otherwise.
pub const LIVE_TICK: Duration = Duration::from_millis(7500);
/// A poller searches the profile's sources at most this often.
pub const LIVE_SEARCH_EVERY: Duration = Duration::from_secs(10);
/// A `: ping` comment line at least this often.
pub const LIVE_PING: Duration = Duration::from_secs(15);
/// The server ends a live connection after this long.
pub const LIVE_MAX: Duration = Duration::from_secs(600);
/// Live connections per profile at once; more get 429.
pub const LIVE_PER_PROFILE: usize = 5;
/// Failed Radarr/Sonarr reads in a row that keep the last good state (no
/// event); the next one falls back to the usual state (requestable). 4 is
/// about 10 s at the downloading pace.
pub const LIVE_FAILURES_KEPT: u32 = 4;

/// The times and limits of the live status; tests shorten them
/// ([`Live::with_timing`]).
#[derive(Clone, Copy, Debug)]
pub struct LiveTiming {
    pub tick_downloading: Duration,
    pub tick: Duration,
    pub search_every: Duration,
    pub ping: Duration,
    pub max_duration: Duration,
    pub per_profile: usize,
}

impl Default for LiveTiming {
    fn default() -> Self {
        LiveTiming {
            tick_downloading: LIVE_TICK_DOWNLOADING,
            tick: LIVE_TICK,
            search_every: LIVE_SEARCH_EVERY,
            ping: LIVE_PING,
            max_duration: LIVE_MAX,
            per_profile: LIVE_PER_PROFILE,
        }
    }
}

/// What a poller publishes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Feed {
    /// Nothing asked yet.
    Pending,
    Status(RequestStatus),
    /// The link no longer opens (right, key or service gone): end.
    Gone,
}

/// One page of one profile: (add-on key hash, page, TMDB id).
type PageKey = (String, String, Option<u64>);

/// The live connections and pollers of the process.
pub struct Live {
    timing: LiveTiming,
    pages: Mutex<HashMap<PageKey, Arc<watch::Sender<Feed>>>>,
    open: Mutex<HashMap<ProfileRef, usize>>,
    shutdown: watch::Sender<bool>,
}

impl Default for Live {
    fn default() -> Self {
        Self::with_timing(LiveTiming::default())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Live {
    /// Live status with `timing` instead of the constants.
    pub fn with_timing(timing: LiveTiming) -> Self {
        Live {
            timing,
            pages: Mutex::default(),
            open: Mutex::default(),
            shutdown: watch::channel(false).0,
        }
    }

    /// Ends every live connection and poller (the service shuts down);
    /// later ones end at once.
    pub fn shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Open live connections of `profile`.
    pub fn open_connections(&self, profile: ProfileRef) -> usize {
        lock(&self.open).get(&profile).copied().unwrap_or(0)
    }

    /// Running pollers.
    pub fn pollers(&self) -> usize {
        lock(&self.pages).len()
    }
}

/// Whether the request asks for the live status (`Accept:
/// text/event-stream`).
pub fn wants_live(headers: &HeaderMap) -> bool {
    headers.get_all(header::ACCEPT).iter().any(|v| {
        v.to_str()
            .is_ok_and(|s| s.to_ascii_lowercase().contains("text/event-stream"))
    })
}

/// One of a profile's live connections; frees its place when dropped.
struct Slot {
    requests: Arc<Requests>,
    profile: ProfileRef,
}

impl Slot {
    fn take(requests: &Arc<Requests>, profile: ProfileRef) -> Option<Slot> {
        let live = &requests.live;
        let mut open = lock(&live.open);
        let count = open.entry(profile).or_insert(0);
        if *count >= live.timing.per_profile {
            return None;
        }
        *count += 1;
        Some(Slot {
            requests: requests.clone(),
            profile,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = lock(&self.requests.live.open);
        if let Some(count) = open.get_mut(&self.profile) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.remove(&self.profile);
            }
        }
    }
}

/// The live answer for an authorized `statusUrl` of `key`: 429 past the
/// profile's limit, else the event stream.
pub(super) fn serve(
    state: &AppState,
    key: &str,
    authorized: Authorized,
    device: Option<IpAddr>,
) -> Response {
    let Authorized {
        profile, target, ..
    } = authorized;
    let Some(slot) = Slot::take(&state.requests, profile) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let live = &state.requests.live;
    let timing = live.timing;
    let feed = subscribe(state, key, profile, &target, device);
    let now = Instant::now();
    let mut ping = tokio::time::interval_at(now + timing.ping, timing.ping);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let conn = Conn {
        feed,
        target,
        last: None,
        ping,
        deadline: now + timing.max_duration,
        shutdown: live.shutdown.subscribe(),
        closed: false,
        done: false,
        _slot: slot,
    };
    let mut response = Sse::new(futures_util::stream::unfold(conn, Conn::next)).into_response();
    // nginx (and Nginx Proxy Manager) must pass the events on at once.
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// The feed of the page of `target`: of its running poller, or of a new one.
fn subscribe(
    state: &AppState,
    key: &str,
    profile: ProfileRef,
    target: &RequestTarget,
    device: Option<IpAddr>,
) -> watch::Receiver<Feed> {
    let page: PageKey = (
        crate::crypto::hash_addon_key(key),
        target.i.clone(),
        target.m,
    );
    let mut pages = lock(&state.requests.live.pages);
    if let Some(tx) = pages.get(&page) {
        return tx.subscribe();
    }
    let (tx, rx) = watch::channel(Feed::Pending);
    let tx = Arc::new(tx);
    pages.insert(page.clone(), tx.clone());
    let poller = Poller {
        state: state.clone(),
        key: key.to_owned(),
        profile,
        target: target.clone(),
        device,
        page,
        tx,
    };
    tokio::spawn(poller.run());
    rx
}

async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stop| *stop).await;
}

/// The poller of one page.
struct Poller {
    state: AppState,
    key: String,
    profile: ProfileRef,
    target: RequestTarget,
    /// The device of the connection that started the poller: streams it
    /// may not play (geo restrictions) are no reason for `available`. A
    /// page is shared by the profile's connections, which nearly always
    /// are one device.
    device: Option<IpAddr>,
    page: PageKey,
    tx: Arc<watch::Sender<Feed>>,
}

impl Poller {
    async fn run(self) {
        let live = &self.state.requests.live;
        let timing = live.timing;
        let mut shutdown = live.shutdown.subscribe();
        let mut searched: Option<Instant> = None;
        let mut previous: Option<RequestStatus> = None;
        let mut failures = 0;
        loop {
            let feed = self
                .observe(&mut searched, previous.as_ref(), &mut failures)
                .await;
            let end = matches!(feed, Feed::Gone | Feed::Status(RequestStatus::Available));
            let pause = match &feed {
                Feed::Status(RequestStatus::Downloading { .. }) => timing.tick_downloading,
                _ => timing.tick,
            };
            if let Feed::Status(status) = &feed {
                previous = Some(status.clone());
            }
            self.tx.send_if_modified(|current| {
                if *current == feed {
                    return false;
                }
                *current = feed;
                true
            });
            if end || *shutdown.borrow() {
                break;
            }
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = self.tx.closed() => {}
                () = stopped(&mut shutdown) => break,
            }
            // Ends with its last listener; under the lock, so no new one
            // joins a poller that ends.
            let mut pages = lock(&live.pages);
            if self.tx.receiver_count() == 0 {
                Self::remove(&mut pages, &self.page, &self.tx);
                return;
            }
        }
        Self::remove(&mut lock(&live.pages), &self.page, &self.tx);
    }

    fn remove(
        pages: &mut HashMap<PageKey, Arc<watch::Sender<Feed>>>,
        page: &PageKey,
        tx: &Arc<watch::Sender<Feed>>,
    ) {
        if pages.get(page).is_some_and(|own| Arc::ptr_eq(own, tx)) {
            pages.remove(page);
        }
    }

    /// The state now: `Gone` when the link no longer opens; `available`
    /// when a source has it (searched when due), else the fresh state in
    /// Radarr/Sonarr. A failed read keeps `previous` for up to
    /// [`LIVE_FAILURES_KEPT`] reads in a row (`failures` counts them); then,
    /// or without a previous state, the usual fallback.
    async fn observe(
        &self,
        searched: &mut Option<Instant>,
        previous: Option<&RequestStatus>,
        failures: &mut u32,
    ) -> Feed {
        let state = &self.state;
        let Some((profile, svc)) = still_allowed(state, &self.key, &self.target).await else {
            return Feed::Gone;
        };
        let Some(media) = page_media(&self.target) else {
            return Feed::Gone;
        };
        let every = state.requests.live.timing.search_every;
        let mut search = None;
        if searched.is_none_or(|at| at.elapsed() >= every) {
            search = self.search(&media, searched).await;
            if search.as_ref().is_some_and(SourceSearch::found) {
                return Feed::Status(RequestStatus::Available);
            }
        }
        let status = match read_arr_status(state, profile, &svc, &self.target, &media, true).await {
            Some(status) => {
                *failures = 0;
                status
            }
            None => {
                *failures += 1;
                match previous {
                    Some(kept) if *failures <= LIVE_FAILURES_KEPT => {
                        return Feed::Status(kept.clone());
                    }
                    _ => unknown_status(state, profile, &self.target, &media),
                }
            }
        };
        if status == RequestStatus::AvailableSoon {
            // Just turned `available_soon`: look again at once.
            if search.is_none() && previous != Some(&RequestStatus::AvailableSoon) {
                search = self.search(&media, searched).await;
                if search.as_ref().is_some_and(SourceSearch::found) {
                    return Feed::Status(RequestStatus::Available);
                }
            }
            // Each index at most once a minute.
            if let Some(search) = &search {
                search.refresh_indexes(state).await;
            }
        }
        Feed::Status(status)
    }

    async fn search(
        &self,
        media: &crate::providers::MediaRef,
        searched: &mut Option<Instant>,
    ) -> Option<SourceSearch> {
        *searched = Some(Instant::now());
        match search_sources(&self.state, self.profile, media, EpisodeMatch::Numbers).await {
            Ok(mut search) => {
                search.drop_blocked(&self.state, self.device).await;
                Some(search)
            }
            Err(_) => {
                tracing::warn!(error = "database", "Anfrage: Quellen nicht ladbar");
                None
            }
        }
    }
}

/// One live connection.
struct Conn {
    feed: watch::Receiver<Feed>,
    target: RequestTarget,
    /// The data of the last event sent.
    last: Option<Value>,
    ping: tokio::time::Interval,
    deadline: Instant,
    shutdown: watch::Receiver<bool>,
    /// The poller is gone: nothing more comes.
    closed: bool,
    /// `available` was sent.
    done: bool,
    _slot: Slot,
}

enum Wake {
    Changed,
    Closed,
    Ping,
    End,
}

impl Conn {
    /// The next event or ping; `None` ends the stream.
    async fn next(mut self) -> Option<(Result<Event, Infallible>, Self)> {
        loop {
            if self.done {
                return None;
            }
            let feed = self.feed.borrow_and_update().clone();
            match feed {
                Feed::Gone => return None,
                Feed::Status(status) => {
                    let available = status == RequestStatus::Available;
                    let data = contract_json(&self.target, &status);
                    if self.last.as_ref() != Some(&data) {
                        let event = Event::default().event("status").data(data.to_string());
                        self.last = Some(data);
                        self.done = available;
                        return Some((Ok(event), self));
                    }
                    if available {
                        return None;
                    }
                }
                Feed::Pending => {}
            }
            if self.closed {
                return None;
            }
            let wake = tokio::select! {
                changed = self.feed.changed() => {
                    if changed.is_ok() { Wake::Changed } else { Wake::Closed }
                }
                _ = self.ping.tick() => Wake::Ping,
                () = tokio::time::sleep_until(self.deadline) => Wake::End,
                () = stopped(&mut self.shutdown) => Wake::End,
            };
            match wake {
                Wake::Changed => {}
                Wake::Closed => self.closed = true,
                Wake::Ping => return Some((Ok(Event::default().comment("ping")), self)),
                Wake::End => return None,
            }
        }
    }
}
