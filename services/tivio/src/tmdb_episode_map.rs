//! The TMDB numbers of a TVDB episode (spec "TVDB Schritt B", "Xtream-IPTV
//! mit VOD"): Xtream providers usually number episodes like TMDB, so a
//! request by fixed TVDB id finds its episode there through TMDB's season
//! list, with Root's central TMDB key only.
//!
//! The TVDB episode (aired order) maps to the TMDB episode of the same
//! season aired the same day, else a day either way (time zones). Several
//! of them on that day: the position of the episode among TVDB's episodes
//! of that day decides, as long as both have as many. A pilot TMDB holds as
//! one episode takes both TVDB parts (they aired the same day). Without a
//! clear match there is no mapping; the caller uses the aired numbers.
//!
//! Season lists are kept for a day, a failure for [`FAILURE_TTL`]. The key
//! is part of TMDB's request URL only and never reaches logs.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::AppState;
use crate::providers::{day, within_a_day};
use crate::tmdb::{ScopedTmdb, SeasonEpisode, TtlCache};
use crate::tvdb::Episode;

/// A season list is kept this long.
pub const SEASON_TTL: Duration = Duration::from_secs(24 * 3600);
/// A failed season list is not asked again for this long.
pub const FAILURE_TTL: Duration = Duration::from_secs(120);
/// Season lists kept in memory at most.
const MAX_CACHED: usize = 2_000;

/// `(TMDB series, season)` → its episodes (`None`: the request failed).
type Seasons = TtlCache<(u64, u32), Option<Arc<[SeasonEpisode]>>>;

static SEASONS: Mutex<Option<Seasons>> = Mutex::new(None);

/// TMDB with Root's central key; `None` without one (or when it cannot be
/// read).
pub async fn central_tmdb(state: &AppState) -> Option<ScopedTmdb> {
    let key = crate::integrations::store::tmdb_key(&state.db, &state.config.secret_key)
        .await
        .inspect_err(|_| tracing::warn!(error = "database", "TMDB-Schlüssel nicht lesbar"))
        .ok()??;
    Some(state.tmdb.scoped(Some(key)))
}

/// The TMDB `(season, episode)` of the TVDB episode `ep` (aired order,
/// `aired_list` its whole list) in the TMDB series `tmdb_series`, with
/// Root's central TMDB key; `None` without key or clear match.
pub async fn tmdb_episode(
    state: &AppState,
    tmdb_series: u64,
    ep: &Episode,
    aired_list: &[Episode],
) -> Option<(u32, u32)> {
    let tmdb = central_tmdb(state).await?;
    map_with(&tmdb, tmdb_series, ep, aired_list).await
}

/// [`tmdb_episode`] with `tmdb`'s key.
pub async fn map_with(
    tmdb: &ScopedTmdb,
    tmdb_series: u64,
    ep: &Episode,
    aired_list: &[Episode],
) -> Option<(u32, u32)> {
    // Without a date there is nothing to match: no request.
    ep.aired.as_deref().and_then(day)?;
    let season = season_list(tmdb, tmdb_series, ep.season).await?;
    pick(ep, aired_list, &season).map(|number| (ep.season, number))
}

/// TMDB's season list, cached; `None` on failure.
async fn season_list(tmdb: &ScopedTmdb, series: u64, season: u32) -> Option<Arc<[SeasonEpisode]>> {
    let key = (series, season);
    let cached = with_cache(|c| c.get(&key, Instant::now()));
    if let Some(hit) = cached {
        return hit;
    }
    if !tmdb.enabled() {
        return None;
    }
    let list: Option<Arc<[SeasonEpisode]>> =
        tmdb.season_episodes(series, season).await.map(Arc::from);
    let ttl = if list.is_some() {
        SEASON_TTL
    } else {
        FAILURE_TTL
    };
    with_cache(|c| c.insert(key, list.clone(), ttl, Instant::now()));
    list
}

fn with_cache<R>(f: impl FnOnce(&mut Seasons) -> R) -> R {
    let mut guard = SEASONS.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(|| TtlCache::new(MAX_CACHED)))
}

/// The TMDB episode number of `ep` in its TMDB `season` (see the module
/// documentation); `None` without a clear match.
pub fn pick(ep: &Episode, aired_list: &[Episode], season: &[SeasonEpisode]) -> Option<u32> {
    let aired = ep.aired.as_deref().and_then(day)?;
    let dated: Vec<(u32, jiff::civil::Date)> = season
        .iter()
        .filter_map(|e| Some((e.number, e.air_date.as_deref().and_then(day)?)))
        .collect();
    let mut near: Vec<u32> = dated
        .iter()
        .filter(|(_, d)| *d == aired)
        .map(|(n, _)| *n)
        .collect();
    if near.is_empty() {
        near = dated
            .iter()
            .filter(|(_, d)| within_a_day(*d, aired))
            .map(|(n, _)| *n)
            .collect();
    }
    near.sort_unstable();
    near.dedup();
    match near.as_slice() {
        [] => None,
        [one] => Some(*one),
        several => {
            let mut same_day: Vec<&Episode> = aired_list
                .iter()
                .filter(|e| {
                    e.season == ep.season && e.aired.as_deref().and_then(day) == Some(aired)
                })
                .collect();
            same_day.sort_by_key(|e| e.number);
            let position = same_day.iter().position(|e| e.id == ep.id)?;
            (same_day.len() == several.len()).then(|| several[position])
        }
    }
}
