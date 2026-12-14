//! Stream providers: look up a requested movie/episode on a media server
//! and return direct-play stream candidates.

pub mod index_cache;
pub mod jellyfin;
pub mod mediathek;
pub mod plex;
pub mod xtream;

use async_trait::async_trait;

/// Outcome of a connection test from the web UI. Deliberately coarse: it
/// never carries a server's response, an address or a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Connected,
    /// No connection, timeout, TLS failure or a redirect.
    Unreachable,
    /// The server rejected the credential (401/403, Xtream `auth: 0`).
    AuthFailed,
    /// Something answered, but not like this server type does.
    Unexpected,
    /// The address is not allowed for this source (see [`crate::net`]).
    Blocked,
    /// No credential is stored to test with.
    NoCredential,
}

impl Probe {
    /// Classifies a response; for a success, `check` decides on the parsed body.
    pub(crate) async fn from_response<T: serde::de::DeserializeOwned>(
        result: reqwest::Result<reqwest::Response>,
        check: impl FnOnce(T) -> Probe,
    ) -> Probe {
        let resp = match result {
            Ok(resp) => resp,
            Err(e) if crate::net::is_blocked_error(&e) => return Probe::Blocked,
            Err(_) => return Probe::Unreachable,
        };
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Probe::AuthFailed;
        }
        if status.is_redirection() {
            return Probe::Unreachable;
        }
        if !status.is_success() {
            return Probe::Unexpected;
        }
        match resp.json::<T>().await {
            Ok(body) => check(body),
            Err(_) => Probe::Unexpected,
        }
    }
}

/// What the add-on was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaRef {
    Movie {
        imdb: Option<String>,
        tmdb: Option<u64>,
    },
    Episode {
        imdb: Option<String>,
        tmdb: Option<u64>,
        season: u32,
        episode: u32,
        /// TVDB's id of the series, when the search could resolve it (part
        /// of a request id only as `tvdb:<series>:tvdb:<episode>`, see
        /// [`crate::addon::search_sources`]).
        tvdb_series: Option<u64>,
        /// TVDB's id of the episode `season`/`episode` in aired order, when
        /// the search could resolve it, or the requested one of a request
        /// by fixed id ([`ById`]): Jellyfin and Plex prefer the episode with
        /// this id over the numbers.
        tvdb_episode: Option<u64>,
        /// TVDB's air date (`YYYY-MM-DD`) of that episode, when known:
        /// without an episode carrying the id, Jellyfin and Plex look for
        /// the one episode of the series aired that day (a double episode
        /// holding both parts). Without `tvdb_episode` it is TMDB's date of
        /// an episode asked by TMDB's numbers (see [`date_fits`]).
        tvdb_aired: Option<String>,
        /// TVDB's id of the episode just before it when both aired the same
        /// day (see [`crate::tvdb_match::TvdbIds::previous`]): a double
        /// episode of the source carries this id.
        tvdb_previous: Option<u64>,
        /// The ids of all episodes of the series in aired order, sorted
        /// (see [`crate::tvdb_match::TvdbIds::aired_ids`]).
        tvdb_aired_ids: Option<std::sync::Arc<[u64]>>,
        /// A request by the fixed episode id of Tivio's `meta`
        /// (`<series>:tvdb:<episode>`, see [`ById`]); `None` for numbers.
        by_id: Option<ById>,
    },
}

/// A request by the fixed episode id `<series>:tvdb:<episode>`
/// (`tvdb_episode`): the episode carrying that TVDB id wins; without one
/// the numbers count in the order of the source asked (the add-on sets
/// `season`/`episode` per source, see [`crate::addon::search_sources`]),
/// then Step A's double-episode rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ById {
    /// `season`/`episode` hold the episode's numbers in the order this
    /// source counts in; `false` while unresolved or when that order does
    /// not list the episode (then the numbers never decide).
    pub numbered: bool,
    /// The TVDB ids of all episodes of the series (aired order and the
    /// source's order), sorted; `None` when unknown: then any other TVDB
    /// id at the numbers counts as another episode's.
    pub series_ids: Option<std::sync::Arc<[u64]>>,
    /// The source's order comes from its own detection (a per-source entry
    /// of [`crate::series_order::Effective`]), not from the series' shown
    /// order: only then may Jellyfin go by the numbers after its TVDB step
    /// failed.
    pub own_order: bool,
}

impl ById {
    /// Whether an episode carrying `id` may be taken by the numbers: no
    /// TVDB id, the requested one, or one that is no episode of the series
    /// (when the series' ids are known).
    pub(crate) fn may_take(&self, wanted: u64, id: Option<u64>) -> bool {
        no_other_id(self.series_ids.as_deref(), wanted, id)
    }
}

/// Whether `id` is no other TVDB id of the series than `wanted` (any other
/// id counts when the series' ids are unknown).
fn no_other_id(series_ids: Option<&[u64]>, wanted: u64, id: Option<u64>) -> bool {
    match id {
        None => true,
        Some(id) => id == wanted || series_ids.is_some_and(|ids| ids.binary_search(&id).is_err()),
    }
}

/// One playable version of an item on a media server.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamCandidate {
    pub url: String,
    pub height: Option<u32>,
    /// `"HDR"` or `"DV"`.
    pub hdr: Option<&'static str>,
    /// Lower-case ISO 639-1 codes where known.
    pub languages: Vec<String>,
    pub size_bytes: Option<u64>,
    pub filename: Option<String>,
    /// The broadcaster within the source (the Mediathek's `3sat`), named
    /// right after the source in the label; `None` for every other source.
    pub channel: Option<String>,
    /// Further label parts, appended last (the Mediathek's cut such as `AD`
    /// and its geo note such as `nur DACH`); empty for every other source.
    pub notes: Vec<String>,
    /// Where the stream may be played (the add-on drops it for a device
    /// elsewhere); `None`: no restriction known (every other source).
    pub geo: Option<crate::geo::GeoScope>,
}

impl std::fmt::Debug for StreamCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamCandidate")
            .field("url", &redact_url(&self.url))
            .field("height", &self.height)
            .field("hdr", &self.hdr)
            .field("languages", &self.languages)
            .field("size_bytes", &self.size_bytes)
            .field("filename", &self.filename)
            .field("channel", &self.channel)
            .field("notes", &self.notes)
            .field("geo", &self.geo)
            .finish()
    }
}

/// Masks secrets in a URL for logs and `Debug` output: the values of the
/// `api_key` / `X-Plex-Token` / `token` / `username` / `password` query parameters and the
/// two path segments (user, password) following `/movie/`, `/series/`, `/live/`
/// (Xtream stream URLs).
pub fn redact_url(url: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (url, None),
    };
    let mut out = redact_path(base);
    if let Some(query) = query {
        let parts: Vec<String> = query
            .split('&')
            .map(|p| match p.split_once('=') {
                Some((k, _)) if SECRET_PARAMS.iter().any(|s| k.eq_ignore_ascii_case(s)) => {
                    format!("{k}=***")
                }
                _ => p.to_string(),
            })
            .collect();
        out.push('?');
        out.push_str(&parts.join("&"));
    }
    out
}

const SECRET_PARAMS: [&str; 5] = ["api_key", "x-plex-token", "token", "username", "password"];

fn redact_path(base: &str) -> String {
    // "https://host/a/b" splits into ["https:", "", "host", "a", "b"]; the host
    // (index 2 with a scheme) is never a path marker.
    let first_path = if base.contains("://") { 3 } else { 1 };
    let mut segs: Vec<String> = base.split('/').map(str::to_string).collect();
    let mut i = first_path;
    while i < segs.len() {
        if matches!(segs[i].as_str(), "movie" | "series" | "live") {
            for s in segs.iter_mut().skip(i + 1).take(2) {
                *s = "***".to_string();
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    segs.join("/")
}

/// The requests a source makes only for the match by TVDB id (Jellyfin's
/// episode lists and details, Plex's details of the matched episodes) take
/// this long at most together, per stream lookup and over all library copies
/// of the series; past it, or on any error, the source matches by numbers as
/// without TVDB.
pub(crate) const TVDB_STEP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// The info line for an episode Jellyfin or Plex found by its TVDB id under
/// other numbers than the request's (`found`: season, episode as the source
/// numbers it). Numbers only: no title, path or id of the source.
pub(crate) fn log_tvdb_match(
    provider: &str,
    requested: (u32, u32),
    found: (Option<u32>, Option<u32>),
) {
    let (season, episode) = requested;
    if found == (Some(season), Some(episode)) {
        return;
    }
    let number = |n: Option<u32>| n.map_or_else(|| "?".to_owned(), |n| n.to_string());
    tracing::info!(
        provider,
        "Folge über TVDB zugeordnet: S{season}E{episode} → S{}E{}",
        number(found.0),
        number(found.1)
    );
}

/// The info line for an episode Jellyfin or Plex found by TVDB's air date
/// of the requested episode (a double episode holding both parts): numbers
/// only, as [`log_tvdb_match`].
pub(crate) fn log_tvdb_date_match(
    provider: &str,
    requested: (u32, u32),
    found: (Option<u32>, Option<u32>),
) {
    let (season, episode) = requested;
    if found == (Some(season), Some(episode)) {
        return;
    }
    let number = |n: Option<u32>| n.map_or_else(|| "?".to_owned(), |n| n.to_string());
    tracing::info!(
        provider,
        "Folge über TVDB-Ausstrahlungsdatum zugeordnet: S{season}E{episode} → S{}E{}",
        number(found.0),
        number(found.1)
    );
}

/// The requested episode as the TVDB step looks for it in a source.
pub(crate) struct TvdbWanted<'a> {
    /// TVDB's id of the episode.
    pub tvdb: u64,
    /// TVDB's air date of the episode (aired order), if known.
    pub aired: Option<&'a str>,
    /// TVDB's id of the episode before it, aired the same day.
    pub previous: Option<u64>,
    /// TVDB's ids of all episodes in aired order, sorted (if known).
    pub aired_ids: Option<&'a [u64]>,
    /// Season and episode of the request.
    pub requested: (u32, u32),
    /// The rules of a request by fixed id ([`ById`]); `None` for numbers.
    pub by_id: Option<IdRules<'a>>,
}

/// What a request by fixed id knows for one source ([`ById`]).
pub(crate) struct IdRules<'a> {
    /// The episode's numbers in the order of the source, if listed there.
    pub at: Option<(u32, u32)>,
    /// All TVDB ids of the series, sorted (if known).
    pub series_ids: Option<&'a [u64]>,
}

impl<'a> IdRules<'a> {
    /// The rules of `by_id` for a request at `requested` (the source's numbers).
    pub(crate) fn of(by_id: &'a ById, requested: (u32, u32)) -> Self {
        IdRules {
            at: by_id.numbered.then_some(requested),
            series_ids: by_id.series_ids.as_deref(),
        }
    }
}

/// One episode of a series as a source lists it (all seasons).
pub(crate) struct ListedEpisode<'a> {
    /// The source's id of the episode (for its detail request).
    pub key: &'a str,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// The TVDB id the source gives the episode.
    pub tvdb: Option<u64>,
    /// Its air date as the source gives it (date first: `YYYY-MM-DD…`).
    pub aired: Option<&'a str>,
    /// Its running time in the source's unit (the same for the whole list).
    pub duration: Option<u64>,
}

/// What the TVDB step decided for one library copy of a series.
pub(crate) enum TvdbPick {
    /// The episodes carrying the TVDB id, with the source's numbers of
    /// those that had candidates.
    ById(Vec<StreamCandidate>, Vec<(Option<u32>, Option<u32>)>),
    /// The one episode aired on TVDB's date of the requested episode.
    ByDate(Vec<StreamCandidate>, (Option<u32>, Option<u32>)),
    /// Match by the numbers as without TVDB.
    Numbers,
    /// Neither id nor double episode decide, and the episode at the
    /// requested numbers carries the aired-order TVDB id of another
    /// episode: this copy delivers nothing (a missing stream beats a wrong
    /// episode).
    Nothing,
}

/// Picks the requested episode from the episode list of one library copy
/// of the series; `details` gives the candidates of an episode by its key.
///
/// 1. Episodes carrying the TVDB id: their candidates; with none, the
///    numbers (as before air dates were used).
/// 2. A series without any TVDB id in the source: the numbers.
/// 3. A double episode holding both parts: exactly one episode of the
///    series aired within a day of TVDB's date of the requested episode
///    (sources shift dates by their time zone), the episode before aired
///    the same day, the double carries that episode's TVDB id or one that
///    is no aired-order id (a DVD-only record), and it runs at least
///    [`DOUBLE_LENGTH`] times the median of the other episodes of its
///    season: its candidates.
/// 4. Else the numbers, unless the episode at the requested numbers
///    carries the aired-order TVDB id of another episode (any id when the
///    aired ids are unknown): then [`TvdbPick::Nothing`].
///
/// A request by fixed id ([`TvdbWanted::by_id`]) goes by [`pick_by_id`].
pub(crate) async fn pick_by_tvdb<F, Fut>(
    list: &[ListedEpisode<'_>],
    wanted: &TvdbWanted<'_>,
    details: F,
) -> anyhow::Result<TvdbPick>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<StreamCandidate>>>,
{
    if let Some(rules) = &wanted.by_id {
        return pick_by_id(list, wanted, rules, details).await;
    }
    let by_id: Vec<&ListedEpisode> = list
        .iter()
        .filter(|e| e.tvdb == Some(wanted.tvdb))
        .collect();
    if !by_id.is_empty() {
        let (mut out, mut numbers) = (Vec::new(), Vec::new());
        for e in by_id {
            let candidates = details(e.key.to_owned()).await?;
            if !candidates.is_empty() {
                numbers.push((e.season, e.episode));
            }
            out.extend(candidates);
        }
        return Ok(if out.is_empty() {
            TvdbPick::Numbers
        } else {
            TvdbPick::ById(out, numbers)
        });
    }
    if !list.iter().any(|e| e.tvdb.is_some()) {
        return Ok(TvdbPick::Numbers);
    }
    if let Some(pick) = double_by_date(list, wanted, &details).await? {
        return Ok(pick);
    }
    let (season, episode) = wanted.requested;
    let other_id = list.iter().any(|e| {
        e.season == Some(season)
            && e.episode == Some(episode)
            && e.tvdb.is_some_and(|id| is_aired_id(wanted, id))
    });
    Ok(if other_id {
        TvdbPick::Nothing
    } else {
        TvdbPick::Numbers
    })
}

/// Whether `id` is an aired-order id of the series (any id when the aired
/// ids are unknown).
fn is_aired_id(wanted: &TvdbWanted, id: u64) -> bool {
    wanted
        .aired_ids
        .is_none_or(|ids| ids.binary_search(&id).is_ok())
}

/// Step 3 of [`pick_by_tvdb`]: the double episode holding both parts, by
/// TVDB's air date and its length; `None` when it is not clear.
async fn double_by_date<F, Fut>(
    list: &[ListedEpisode<'_>],
    wanted: &TvdbWanted<'_>,
    details: &F,
) -> anyhow::Result<Option<TvdbPick>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<StreamCandidate>>>,
{
    let (Some(day), Some(previous)) = (wanted.aired.and_then(day), wanted.previous) else {
        return Ok(None);
    };
    let mut near_day = list.iter().filter(|e| {
        e.aired
            .and_then(self::day)
            .is_some_and(|d| within_a_day(d, day))
    });
    if let (Some(e), None) = (near_day.next(), near_day.next())
        && e.tvdb
            .is_some_and(|id| id == previous || !is_aired_id(wanted, id))
        && is_double_length(e, list)
    {
        let candidates = details(e.key.to_owned()).await?;
        if !candidates.is_empty() {
            return Ok(Some(TvdbPick::ByDate(candidates, (e.season, e.episode))));
        }
    }
    Ok(None)
}

/// Picks the episode of a request by fixed id ([`ById`], spec "Festlegungen
/// nach Builder-Check" 1) from the episode list of one library copy:
///
/// (a) Episodes carrying the TVDB id: their candidates (several for broken
///     metadata, all of them).
/// (b) Else the episode at the numbers of the source's order
///     ([`IdRules::at`]), unless it carries another TVDB id of the series
///     (any other id when the series' ids are unknown).
/// (c) Else the double episode of [`pick_by_tvdb`]'s step 3; else
///     [`TvdbPick::Nothing`] (never [`TvdbPick::Numbers`]: a missing stream
///     beats a wrong episode).
async fn pick_by_id<F, Fut>(
    list: &[ListedEpisode<'_>],
    wanted: &TvdbWanted<'_>,
    rules: &IdRules<'_>,
    details: F,
) -> anyhow::Result<TvdbPick>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<StreamCandidate>>>,
{
    let (mut out, mut numbers) = (Vec::new(), Vec::new());
    for e in list.iter().filter(|e| e.tvdb == Some(wanted.tvdb)) {
        let candidates = details(e.key.to_owned()).await?;
        if !candidates.is_empty() {
            numbers.push((e.season, e.episode));
        }
        out.extend(candidates);
    }
    if !out.is_empty() {
        return Ok(TvdbPick::ById(out, numbers));
    }
    if let Some((season, episode)) = rules.at {
        let free = |id: Option<u64>| no_other_id(rules.series_ids, wanted.tvdb, id);
        let at_numbers = list
            .iter()
            .filter(|e| e.season == Some(season) && e.episode == Some(episode) && free(e.tvdb));
        for e in at_numbers {
            let candidates = details(e.key.to_owned()).await?;
            if !candidates.is_empty() {
                numbers.push((e.season, e.episode));
            }
            out.extend(candidates);
        }
        if !out.is_empty() {
            return Ok(TvdbPick::ById(out, numbers));
        }
    }
    Ok(double_by_date(list, wanted, &details)
        .await?
        .unwrap_or(TvdbPick::Nothing))
}

/// The outcome of the TVDB step of one library copy (`step`: within the
/// time limit or not): `Some` candidates (possibly none) when it decided,
/// `None` when the numbers decide (also after an error or the limit).
/// Logs the match; never a URL, key or token.
pub(crate) fn settle_tvdb(
    provider: &str,
    requested: (u32, u32),
    step: Result<anyhow::Result<TvdbPick>, tokio::time::error::Elapsed>,
) -> Option<Vec<StreamCandidate>> {
    match step {
        Ok(Ok(TvdbPick::ById(candidates, numbers))) => {
            for found in numbers {
                log_tvdb_match(provider, requested, found);
            }
            Some(candidates)
        }
        Ok(Ok(TvdbPick::ByDate(candidates, found))) => {
            log_tvdb_date_match(provider, requested, found);
            Some(candidates)
        }
        Ok(Ok(TvdbPick::Numbers)) => None,
        Ok(Ok(TvdbPick::Nothing)) => {
            let (season, episode) = requested;
            tracing::debug!(
                provider,
                "Folge S{season}E{episode} über TVDB nicht eindeutig zuzuordnen, \
                 die Folge mit dieser Nummer ist eine andere oder fehlt: kein Stream aus dieser Quelle"
            );
            Some(Vec::new())
        }
        Ok(Err(e)) => {
            // The error text carries no URL or token.
            tracing::debug!(provider, error = %e, "Zuordnung über TVDB fehlgeschlagen");
            None
        }
        Err(_) => {
            tracing::debug!(provider, "Zuordnung über TVDB zu langsam");
            None
        }
    }
}

/// How much longer than the median episode of its season a double episode
/// runs at least.
const DOUBLE_LENGTH: f64 = 1.5;

/// Whether `e` runs at least [`DOUBLE_LENGTH`] times the median of the
/// other episodes of its season in `list`; `false` without a running time
/// of `e` or of any other episode.
fn is_double_length(e: &ListedEpisode, list: &[ListedEpisode]) -> bool {
    let others: Vec<u64> = list
        .iter()
        .filter(|o| o.season == e.season && !std::ptr::eq(*o, e))
        .filter_map(|o| o.duration)
        .collect();
    match (e.duration, median(others)) {
        (Some(d), Some(m)) => d as f64 >= DOUBLE_LENGTH * m,
        _ => false,
    }
}

fn median(mut values: Vec<u64>) -> Option<f64> {
    values.sort_unstable();
    let n = values.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(values[n / 2] as f64),
        _ => Some((values[n / 2 - 1] as f64 + values[n / 2] as f64) / 2.0),
    }
}

/// The date part (`YYYY-MM-DD`) of an air date such as `1997-07-27` or
/// `1997-07-26T22:00:00.0000000Z` (the time is ignored).
pub(crate) fn day(date: &str) -> Option<jiff::civil::Date> {
    let day = date.trim().get(..10)?;
    let b = day.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if !(digits(0..4) && b[4] == b'-' && digits(5..7) && b[7] == b'-' && digits(8..10)) {
        return None;
    }
    day.parse().ok()
}

/// Whether `a` is `b` or a day before or after it (a source storing local
/// midnight as UTC shows the day before).
pub(crate) fn within_a_day(a: jiff::civil::Date, b: jiff::civil::Date) -> bool {
    let after = b.yesterday().map_or(true, |y| a >= y);
    let before = b.tomorrow().map_or(true, |t| a <= t);
    after && before
}

/// Whether a library episode aired `aired` may be taken by the numbers of
/// a request without TVDB id that carries a date (TMDB's, of a
/// `<series>:tmdb:<episode>` id by TMDB's numbers): only when both dates
/// are known and lie within a day (the numbering may be another's, so the
/// numbers alone are a guess). A request without date (any other request
/// by numbers) is not affected.
pub(crate) fn date_fits(
    tvdb_episode: Option<u64>,
    wanted: Option<&str>,
    aired: Option<&str>,
) -> bool {
    if tvdb_episode.is_some() {
        return true;
    }
    let Some(wanted) = wanted else {
        return true;
    };
    match (day(wanted), aired.and_then(day)) {
        (Some(wanted), Some(aired)) => within_a_day(aired, wanted),
        _ => false,
    }
}

#[async_trait]
pub trait StreamProvider: Send + Sync {
    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>>;
    /// Builds the library index of this access now unless it exists (warm-up
    /// before the first stream request).
    async fn warm(&self) -> anyhow::Result<()>;
    /// The state of the library index of this access; never starts a build.
    fn warmth(&self) -> index_cache::Warmth;
    /// Marks the built library index of this access stale and starts its
    /// refresh in the background, at most once per
    /// [`index_cache::STALE_EVERY`]; never waits for the refresh. For a title
    /// Radarr/Sonarr has but the index does not know yet. Does nothing for
    /// providers whose library does not come from Radarr/Sonarr.
    async fn refresh_index(&self) {}
    /// The episodes of a series of this library as `(season, episode, TVDB
    /// id)`, found through the library index by the IMDb id or the TVDB
    /// series id (all library copies, each episode once). Empty when the
    /// library does not have the series, and for providers whose episodes
    /// carry no TVDB ids. Serves the episode order detection
    /// ([`crate::series_order`]).
    async fn series_episodes_with_tvdb(
        &self,
        _imdb: Option<&str>,
        _tvdb_series: u64,
    ) -> anyhow::Result<Vec<LibraryEpisode>> {
        Ok(Vec::new())
    }
    /// The `(season, episode)` numbers of the playable episodes of a
    /// series in the provider's own counting, found by the IMDb or TMDB id
    /// (all copies, each number once). Empty when the source does not have
    /// the series, and for providers that are not counted this way (only
    /// Xtream is: its numbers usually are TMDB's). Serves `available` in
    /// the meta ([`crate::series_meta`]).
    async fn episode_numbers(
        &self,
        _imdb: Option<&str>,
        _tmdb: Option<u64>,
    ) -> anyhow::Result<Vec<(u32, u32)>> {
        Ok(Vec::new())
    }
    /// The episodes of a series of this library as `(season, episode, air
    /// date)`, found through the library index by the IMDb, TMDB or TVDB
    /// id (all library copies). Empty when the library does not have the
    /// series, and for providers that are no library (Xtream, M3U). Serves
    /// `available` of TMDB's lists ([`crate::series_meta_tmdb`]), which
    /// takes an episode by numbers only on its air date ([`date_fits`]).
    async fn series_episodes_dated(
        &self,
        _imdb: Option<&str>,
        _tmdb: Option<u64>,
        _tvdb: Option<u64>,
    ) -> anyhow::Result<Vec<DatedEpisode>> {
        Ok(Vec::new())
    }
}

/// An episode of a library: season, episode number, air date as the
/// source gives it (date first: `YYYY-MM-DD…`).
pub type DatedEpisode = (u32, u32, Option<String>);

/// An episode of a library: season, episode number, TVDB id when it has one.
pub type LibraryEpisode = (u32, u32, Option<u64>);

/// `"<Quelle> · <Sender> · <2160p|1080p|720p|SD> <HDR|DV> · <DE, EN> · <Hinweise>"`;
/// empty parts are omitted (only the Mediathek has a channel and notes).
pub fn label(source_name: &str, c: &StreamCandidate) -> String {
    let mut out = source_name.to_string();
    if let Some(channel) = &c.channel {
        out.push_str(" · ");
        out.push_str(channel);
    }
    let mut quality = Vec::new();
    if let Some(h) = c.height {
        quality.push(match h {
            1700.. => "2160p",
            1000.. => "1080p",
            700.. => "720p",
            _ => "SD",
        });
    }
    if let Some(h) = c.hdr {
        quality.push(h);
    }
    if !quality.is_empty() {
        out.push_str(" · ");
        out.push_str(&quality.join(" "));
    }
    if !c.languages.is_empty() {
        out.push_str(" · ");
        let langs: Vec<String> = c.languages.iter().map(|l| l.to_uppercase()).collect();
        out.push_str(&langs.join(", "));
    }
    for note in &c.notes {
        out.push_str(" · ");
        out.push_str(note);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{ListedEpisode, day, is_double_length, median, redact_url, within_a_day};

    fn ep(season: u32, duration: Option<u64>) -> ListedEpisode<'static> {
        ListedEpisode {
            key: "k",
            season: Some(season),
            episode: None,
            tvdb: None,
            aired: None,
            duration,
        }
    }

    #[test]
    fn median_of_running_times() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![44, 10, 50]), Some(44.0));
        assert_eq!(median(vec![40, 44, 50, 10]), Some(42.0));
    }

    #[test]
    fn double_length_against_the_season_median() {
        // The double episode is the first of the list.
        let list = [
            ep(1, Some(97)),
            ep(1, Some(44)),
            ep(1, Some(43)),
            ep(2, Some(20)),
        ];
        assert!(is_double_length(&list[0], &list));
        assert!(!is_double_length(&list[1], &list));
        // 1.5 x 44 = 66: exactly enough, a bit less is not.
        let edge = [ep(1, Some(66)), ep(1, Some(44))];
        assert!(is_double_length(&edge[0], &edge));
        let short = [ep(1, Some(65)), ep(1, Some(44))];
        assert!(!is_double_length(&short[0], &short));
        // Without a running time, or without others in the season: no.
        let unknown = [ep(1, None), ep(1, Some(44))];
        assert!(!is_double_length(&unknown[0], &unknown));
        let alone = [ep(1, Some(97)), ep(2, Some(44))];
        assert!(!is_double_length(&alone[0], &alone));
    }

    #[test]
    fn day_takes_the_date_part() {
        let date = |s: &str| s.parse::<jiff::civil::Date>().unwrap();
        assert_eq!(day("1997-07-27"), Some(date("1997-07-27")));
        assert_eq!(
            day("1997-07-26T22:00:00.0000000Z"),
            Some(date("1997-07-26"))
        );
        assert_eq!(day("1997-7-27"), None);
        assert_eq!(day(""), None);
        assert_eq!(day("27.07.1997"), None);
        assert_eq!(day("1997-02-30"), None);
    }

    #[test]
    fn one_day_either_way() {
        let date = |s: &str| s.parse::<jiff::civil::Date>().unwrap();
        let aired = date("1997-07-27");
        assert!(within_a_day(date("1997-07-26"), aired));
        assert!(within_a_day(date("1997-07-27"), aired));
        assert!(within_a_day(date("1997-07-28"), aired));
        assert!(!within_a_day(date("1997-07-25"), aired));
        assert!(!within_a_day(date("1997-07-29"), aired));
        assert!(within_a_day(date("1998-01-01"), date("1997-12-31")));
    }

    #[test]
    fn redacts_existing_query_params() {
        assert_eq!(
            redact_url("https://j/x?static=true&api_key=S&X-Plex-Token=T"),
            "https://j/x?static=true&api_key=***&X-Plex-Token=***"
        );
        assert_eq!(redact_url("https://j/x"), "https://j/x");
    }

    #[test]
    fn redacts_xtream_path_segments() {
        assert_eq!(
            redact_url("https://tv.example/movie/U/P/11.mkv"),
            "https://tv.example/movie/***/***/11.mkv"
        );
        assert_eq!(
            redact_url("http://h:8080/sub/series/U/P/9.mp4"),
            "http://h:8080/sub/series/***/***/9.mp4"
        );
        assert_eq!(
            redact_url("http://h/live/U/P/1.ts"),
            "http://h/live/***/***/1.ts"
        );
    }

    #[test]
    fn redacts_xtream_query_params() {
        assert_eq!(
            redact_url("http://h/player_api.php?username=U&password=P&action=get_series"),
            "http://h/player_api.php?username=***&password=***&action=get_series"
        );
    }

    #[test]
    fn host_named_movie_is_untouched() {
        assert_eq!(redact_url("https://movie/a/b"), "https://movie/a/b");
    }
}
