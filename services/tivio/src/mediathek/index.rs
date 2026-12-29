//! In-memory index of the MediathekView film list and its periodic refresh.
//! The add-on provider reads [`MediathekIndexCache::current`]; the refresh
//! builds a new index completely and swaps it in, so a reader never sees a
//! half-built or empty one.
//!
//! Measured with `scripts/mediathek-measure.sh` on the list of 29.12.2026
//! (77 MB packed), release build: 235 078 kept entries, 84.9 MB of heap for
//! the index, 8.1 s to read and build. (Plain [`Entry`] values took 211.7 MB
//! on the list of 13.12.2026, hence the compact layout below.)

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, bail};
use futures_util::future::BoxFuture;
use reqwest::{StatusCode, Url, header};
use tokio::io::AsyncWriteExt;

use super::filmliste::{Entry, Variant, read_filmliste};
use super::open_xz;
use crate::geo::GeoScope;

/// Where the film list is fetched from.
pub const DEFAULT_LIST_URL: &str = "https://liste.mediathekview.de/Filmliste-akt.xz";
/// Time between two refreshes.
pub const REFRESH_EVERY: Duration = Duration::from_secs(6 * 3600);

/// The kept entries with look-ups by title key and topic key.
///
/// The index lives in memory for good (about 230 000 entries), so it does not
/// hold [`Entry`] values: the texts of all entries sit back to back in one
/// buffer, channel, topic and geo scope are shared, and the look-ups are
/// sorted hash lists. [`Entry`] values are made on demand, which is cheap for
/// the few that a look-up returns.
#[derive(Default)]
pub struct MediathekIndex {
    records: Vec<Record>,
    /// Per entry, back to back: title, key of the title, key of the episode
    /// (empty: the same as the key of the title), url, then for `url_hd` and
    /// `url_low` each the part after the bytes shared with `url` and the number of shared bytes (empty: none), and `subtitle` (empty: none).
    /// Each text is a LEB128 length and its bytes.
    text: Vec<u8>,
    channels: Vec<Arc<str>>,
    topics: Vec<Topic>,
    geos: Vec<GeoScope>,
    /// `(hash of the title key, record)`, sorted.
    by_title: Vec<(u64, u32)>,
    /// `(hash of the topic key, record)`, sorted.
    by_topic: Vec<(u64, u32)>,
}

/// The fixed-size part of an entry.
struct Record {
    /// Where its texts start in [`MediathekIndex::text`].
    text: u32,
    topic: u32,
    duration_secs: u32,
    channel: u16,
    geo: u16,
    /// 0: unknown.
    year: u16,
    /// Broadcast date in days since [`EPOCH`]; 0: unknown.
    aired: u16,
    variant: Variant,
}

/// Day 0 of [`Record::aired`].
const EPOCH: jiff::civil::Date = jiff::civil::date(1970, 1, 1);

/// [`Record::aired`] of `date`; a date before 1970 counts as unknown.
fn days(date: Option<jiff::civil::Date>) -> u16 {
    date.and_then(|d| u16::try_from((d - EPOCH).get_days()).ok())
        .unwrap_or(0)
}

struct Topic {
    name: Arc<str>,
    key: String,
}

fn hash(key: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

fn put(text: &mut Vec<u8>, s: &str) {
    let mut n = s.len();
    while n >= 0x80 {
        text.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    text.push(n as u8);
    text.extend_from_slice(s.as_bytes());
}

/// Reads the text at `*at` and moves `*at` past it.
fn take<'a>(text: &'a [u8], at: &mut usize) -> &'a str {
    let (mut n, mut shift) = (0usize, 0);
    loop {
        let b = text[*at];
        *at += 1;
        n |= usize::from(b & 0x7f) << shift;
        if b < 0x80 {
            break;
        }
        shift += 7;
    }
    let s = &text[*at..*at + n];
    *at += n;
    std::str::from_utf8(s).expect("only whole texts are stored")
}

/// Bytes `s` shares with the start of `url`, ending on a character boundary.
fn shared_prefix(url: &str, s: &str) -> usize {
    let mut n = url
        .bytes()
        .zip(s.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !(url.is_char_boundary(n) && s.is_char_boundary(n)) {
        n -= 1;
    }
    n
}

fn position_or_push<T>(
    list: &mut Vec<T>,
    same: impl Fn(&T) -> bool,
    make: impl FnOnce() -> T,
) -> usize {
    list.iter().position(same).unwrap_or_else(|| {
        list.push(make());
        list.len() - 1
    })
}

/// Collects entries into a [`MediathekIndex`] one by one, so the list never
/// has to be held as [`Entry`] values.
#[derive(Default)]
pub struct IndexBuilder {
    index: MediathekIndex,
    topic_ids: HashMap<Arc<str>, u32>,
}

impl IndexBuilder {
    pub fn push(&mut self, e: Entry) {
        let ix = &mut self.index;
        let channel = position_or_push(
            &mut ix.channels,
            |c| **c == *e.channel,
            || e.channel.clone(),
        );
        let topic = match self.topic_ids.get(&e.topic) {
            Some(&t) => t,
            None => {
                let t = u32::try_from(ix.topics.len()).expect("fewer than 2^32 topics");
                ix.topics.push(Topic {
                    name: e.topic.clone(),
                    key: e.key_topic.clone(),
                });
                self.topic_ids.insert(e.topic.clone(), t);
                t
            }
        };
        let geo = position_or_push(&mut ix.geos, |g| *g == e.geo, || e.geo.clone());
        let id = u32::try_from(ix.records.len()).expect("fewer than 2^32 entries");
        ix.records.push(Record {
            text: u32::try_from(ix.text.len()).expect("less than 4 GiB of text"),
            topic,
            duration_secs: e.duration_secs,
            channel: u16::try_from(channel).expect("few channels"),
            geo: u16::try_from(geo).expect("few geo scopes"),
            year: e.year.unwrap_or(0),
            aired: days(e.aired),
            variant: e.variant,
        });
        let text = &mut ix.text;
        put(text, &e.title);
        put(text, &e.key_title);
        put(
            text,
            if e.key_episode == e.key_title {
                ""
            } else {
                &e.key_episode
            },
        );
        put(text, &e.url);
        for opt in [&e.url_hd, &e.url_low] {
            match opt {
                Some(s) => {
                    let n = shared_prefix(&e.url, s);
                    put(text, &s[n..]);
                    put(text, &n.to_string());
                }
                None => {
                    put(text, "");
                    put(text, "");
                }
            }
        }
        put(text, e.subtitle.as_deref().unwrap_or(""));
        ix.by_title.push((hash(&e.key_title), id));
        ix.by_topic.push((hash(&e.key_topic), id));
    }

    pub fn finish(mut self) -> MediathekIndex {
        let ix = &mut self.index;
        ix.records.shrink_to_fit();
        ix.text.shrink_to_fit();
        ix.by_title.sort_unstable();
        ix.by_title.shrink_to_fit();
        ix.by_topic.sort_unstable();
        ix.by_topic.shrink_to_fit();
        self.index
    }
}

impl MediathekIndex {
    /// An index of `entries`.
    pub fn new(entries: impl IntoIterator<Item = Entry>) -> MediathekIndex {
        let mut builder = IndexBuilder::default();
        entries.into_iter().for_each(|e| builder.push(e));
        builder.finish()
    }

    /// Entries whose title key (see [`super::normalize::key`]) is `key`.
    pub fn by_title<'a>(&'a self, key: &'a str) -> impl Iterator<Item = Entry> + 'a {
        self.matching(&self.by_title, key, move |ix, id| {
            let mut at = ix.records[id as usize].text as usize;
            take(&ix.text, &mut at); // the title
            take(&ix.text, &mut at) == key
        })
    }

    /// Entries whose topic key is `key`.
    pub fn by_topic<'a>(&'a self, key: &'a str) -> impl Iterator<Item = Entry> + 'a {
        self.matching(&self.by_topic, key, move |ix, id| {
            ix.topics[ix.records[id as usize].topic as usize].key == key
        })
    }

    /// Entries of the series `series_key`: those whose topic key is it (`true`,
    /// exact) and those whose topic key starts with it and a space (`Tatort
    /// aus Österreich` for `tatort`; `false`).
    pub fn by_series<'a>(
        &'a self,
        series_key: &str,
    ) -> impl Iterator<Item = (Entry, bool)> + use<'a> {
        // Several listed topics can share one key.
        let mut keys: Vec<(&'a str, bool)> = self
            .topics
            .iter()
            .filter_map(|t| {
                let rest = t.key.strip_prefix(series_key)?;
                (!series_key.is_empty() && (rest.is_empty() || rest.starts_with(' ')))
                    .then_some((t.key.as_str(), rest.is_empty()))
            })
            .collect();
        keys.sort_unstable();
        keys.dedup();
        keys.into_iter()
            .flat_map(move |(key, exact)| self.by_topic(key).map(move |e| (e, exact)))
    }

    fn matching<'a>(
        &'a self,
        list: &'a [(u64, u32)],
        key: &str,
        is_match: impl Fn(&MediathekIndex, u32) -> bool + 'a,
    ) -> impl Iterator<Item = Entry> + 'a {
        let h = hash(key);
        let start = list.partition_point(|&(x, _)| x < h);
        list[start..]
            .iter()
            .take_while(move |&&(x, _)| x == h)
            .filter(move |&&(_, id)| is_match(self, id))
            .map(|&(_, id)| self.entry(id))
    }

    fn entry(&self, id: u32) -> Entry {
        let r = &self.records[id as usize];
        let mut at = r.text as usize;
        let t = &self.text;
        let title = take(t, &mut at).to_owned();
        let key_title = take(t, &mut at).to_owned();
        let key_episode = match take(t, &mut at) {
            "" => key_title.clone(),
            k => k.to_owned(),
        };
        let url = take(t, &mut at).to_owned();
        let mut linked = || {
            let rest = take(t, &mut at);
            let n = take(t, &mut at);
            (!n.is_empty()).then(|| {
                let n: usize = n.parse().expect("stored length");
                format!("{}{rest}", &url[..n])
            })
        };
        let url_hd = linked();
        let url_low = linked();
        let subtitle = Some(take(t, &mut at).to_owned()).filter(|s| !s.is_empty());
        let topic = &self.topics[r.topic as usize];
        Entry {
            channel: self.channels[usize::from(r.channel)].clone(),
            topic: topic.name.clone(),
            title,
            key_title,
            key_topic: topic.key.clone(),
            key_episode,
            year: Some(r.year).filter(|&y| y != 0),
            aired: (r.aired != 0)
                .then(|| EPOCH.saturating_add(jiff::Span::new().days(i64::from(r.aired)))),
            duration_secs: r.duration_secs,
            geo: self.geos[usize::from(r.geo)].clone(),
            variant: r.variant,
            url,
            url_hd,
            url_low,
            subtitle,
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// What the cache knows about itself, for the admin page.
#[derive(Debug, Clone, Default)]
pub struct MediathekStatus {
    /// When the index was last built or confirmed up to date.
    pub loaded_at: Option<jiff::Timestamp>,
    /// The list's own creation date (`13.12.2026, 21:11`).
    pub list_created: Option<String>,
    pub entries: usize,
    /// Why the last refresh failed; no URL details. Cleared by a success.
    pub last_error: Option<String>,
}

#[derive(Default)]
struct Meta {
    status: MediathekStatus,
    /// `Last-Modified` of the list the current index was built from.
    last_modified: Option<String>,
}

/// The current index, swapped as a whole after each successful refresh.
#[derive(Default)]
pub struct MediathekIndexCache {
    current: RwLock<Option<Arc<MediathekIndex>>>,
    meta: Mutex<Meta>,
    /// One refresh at a time.
    running: tokio::sync::Mutex<()>,
    wake: tokio::sync::Notify,
}

impl MediathekIndexCache {
    /// The index, or `None` while none was built yet. Never waits for a
    /// refresh.
    pub fn current(&self) -> Option<Arc<MediathekIndex>> {
        self.current.read().expect("index lock").clone()
    }

    pub fn status(&self) -> MediathekStatus {
        self.meta.lock().expect("status lock").status.clone()
    }

    /// Puts `index` in place as if a refresh had built it (tests only).
    #[doc(hidden)]
    pub fn set_for_test(&self, index: MediathekIndex) {
        *self.current.write().expect("index lock") = Some(Arc::new(index));
    }

    /// Sets the status as if a refresh had reported it (tests only).
    #[doc(hidden)]
    pub fn set_status_for_test(&self, status: MediathekStatus) {
        self.meta.lock().expect("status lock").status = status;
    }

    /// Drops the index and what is known about it (the source is gone).
    pub fn clear(&self) {
        *self.current.write().expect("index lock") = None;
        *self.meta.lock().expect("status lock") = Meta::default();
    }

    /// Asks [`run_refresh_loop`] for a refresh now (a source was created or
    /// deleted).
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Fetches the list (with `If-Modified-Since`) and, when it changed,
    /// builds a new index and swaps it in. On any failure the old index stays
    /// and `last_error` is set (without URL details).
    pub async fn refresh(&self, client: &reqwest::Client, url: &Url) -> anyhow::Result<()> {
        let _single = self.running.lock().await;
        let result = self.fetch_and_build(client, url).await;
        let mut meta = self.meta.lock().expect("status lock");
        match &result {
            Ok(()) => meta.status.last_error = None,
            // Only the outermost message: the chain may name hosts.
            Err(e) => meta.status.last_error = Some(e.to_string()),
        }
        result
    }

    async fn fetch_and_build(&self, client: &reqwest::Client, url: &Url) -> anyhow::Result<()> {
        let since = self.meta.lock().expect("meta lock").last_modified.clone();
        let mut request = client.get(url.clone());
        if let (Some(since), true) = (since, self.current().is_some()) {
            request = request.header(header::IF_MODIFIED_SINCE, since);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("Filmliste nicht erreichbar")?;
        if response.status() == StatusCode::NOT_MODIFIED {
            self.meta.lock().expect("status lock").status.loaded_at = Some(jiff::Timestamp::now());
            return Ok(());
        }
        if !response.status().is_success() {
            bail!("Filmliste: Server antwortet mit {}", response.status());
        }
        let last_modified = response
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        // The packed list (about 77 MB) goes to disk, not into memory.
        let file = TempFile::new();
        let mut out = tokio::fs::File::create(&file.0)
            .await
            .context("Filmliste: Zwischendatei nicht schreibbar")?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| e.without_url())
            .context("Filmliste: Abruf abgebrochen")?
        {
            out.write_all(&chunk)
                .await
                .context("Filmliste: Zwischendatei nicht schreibbar")?;
        }
        out.flush()
            .await
            .context("Filmliste: Zwischendatei nicht schreibbar")?;
        drop(out);

        let path = file.0.clone();
        let (index, created) = tokio::task::spawn_blocking(move || build(&path))
            .await
            .context("Filmliste: Aufbau abgebrochen")??;
        drop(file);

        let entries = index.len();
        *self.current.write().expect("index lock") = Some(Arc::new(index));
        let mut meta = self.meta.lock().expect("status lock");
        meta.last_modified = last_modified;
        meta.status.loaded_at = Some(jiff::Timestamp::now());
        meta.status.list_created = Some(created);
        meta.status.entries = entries;
        Ok(())
    }
}

/// Reads the packed list at `path` into a new index. CPU heavy: runs on a
/// blocking thread.
fn build(path: &std::path::Path) -> anyhow::Result<(MediathekIndex, String)> {
    let file = File::open(path).context("Filmliste: Zwischendatei nicht lesbar")?;
    let mut builder = IndexBuilder::default();
    let meta = read_filmliste(open_xz(file), |e| builder.push(e))?;
    Ok((builder.finish(), meta.created))
}

/// A download file that is removed when dropped.
struct TempFile(PathBuf);

impl TempFile {
    fn new() -> TempFile {
        TempFile(std::env::temp_dir().join(format!("tivio-filmliste-{}.xz", uuid::Uuid::new_v4())))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The client for the film list: a fixed public host, so no private-address
/// policy, but timeouts (the list is large, so the whole transfer may take
/// long while a stalled connection may not).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(30 * 60))
        .build()
        .expect("reqwest client")
}

/// The waits of [`run_refresh_loop_with`].
#[derive(Debug, Clone)]
pub struct RefreshTimes {
    /// Between two refreshes while an index exists.
    pub every: Duration,
    /// After a failed refresh while no index exists yet, one after the
    /// other; the last one repeats. Never longer than `every`.
    pub retries: Vec<Duration>,
}

impl Default for RefreshTimes {
    fn default() -> Self {
        RefreshTimes {
            every: REFRESH_EVERY,
            retries: [5 * 60, 15 * 60, 30 * 60, 3600]
                .map(Duration::from_secs)
                .to_vec(),
        }
    }
}

/// Refreshes `cache` at once and then every [`REFRESH_EVERY`] or on
/// [`MediathekIndexCache::wake`], but only while `has_source` says a source
/// of type `mediathek` exists; otherwise nothing is downloaded and an index
/// that exists is dropped. While no index could be built yet, a failed load
/// is retried after 5, 15 and 30 minutes, then hourly
/// ([`RefreshTimes::default`]).
pub async fn run_refresh_loop(
    cache: Arc<MediathekIndexCache>,
    client: reqwest::Client,
    url: Url,
    has_source: impl Fn() -> BoxFuture<'static, bool> + Send + 'static,
) {
    run_refresh_loop_with(cache, client, url, has_source, RefreshTimes::default()).await;
}

/// [`run_refresh_loop`] with the waits of `times`.
pub async fn run_refresh_loop_with(
    cache: Arc<MediathekIndexCache>,
    client: reqwest::Client,
    url: Url,
    has_source: impl Fn() -> BoxFuture<'static, bool> + Send + 'static,
    times: RefreshTimes,
) {
    // Failed loads in a row while no index exists.
    let mut failed = 0usize;
    loop {
        let wait = if has_source().await {
            match cache.refresh(&client, &url).await {
                Ok(()) => {
                    failed = 0;
                    let status = cache.status();
                    tracing::info!(entries = status.entries, "Mediathek: Filmliste aktuell");
                    times.every
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Mediathek: Filmliste nicht aufgefrischt");
                    if cache.current().is_some() {
                        failed = 0;
                        times.every
                    } else {
                        // No index at all: try again soon, then less often.
                        let wait = times
                            .retries
                            .get(failed)
                            .or(times.retries.last())
                            .map_or(times.every, |w| (*w).min(times.every));
                        failed += 1;
                        wait
                    }
                }
            }
        } else {
            // The source is gone: its index (about 84 MB) goes too.
            failed = 0;
            cache.clear();
            times.every
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = cache.wake.notified() => {}
        }
    }
}
