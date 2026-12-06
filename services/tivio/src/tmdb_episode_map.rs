//! The TMDB numbers of a TVDB episode (spec "TVDB Schritt B", "Xtream-IPTV
//! mit VOD"): Xtream providers usually number episodes like TMDB, so a
//! request by fixed TVDB id finds its episode there through TMDB's season
//! list, with Root's central TMDB key only.
//!
//! The TVDB episode maps to the TMDB episode of the same season aired the
//! same day, else a day either way (time zones); see [`pick`]. A pilot TMDB
//! holds as one episode takes both TVDB parts (they aired the same day).
//! Only without TMDB to compare ([`Mapping::NoMapping`]) the caller uses
//! the aired numbers; an unclear match ([`Mapping::Unclear`]) or a TMDB
//! failure ([`Mapping::Failed`]) gives none.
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

/// What the TMDB mapping of an episode gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mapping {
    /// TMDB's `(season, episode)`.
    Mapped((u32, u32)),
    /// TMDB cannot be asked or has nothing to compare: no central key, no
    /// TMDB series, or TMDB has no such season. The aired numbers count.
    NoMapping,
    /// TMDB answered but the episode is not clearly one of its own (no or
    /// several on its day, no air date): no numbers at all (a missing
    /// stream beats a wrong episode).
    Unclear,
    /// TMDB failed or was too slow: no numbers either, and whoever caches
    /// the outcome keeps it only briefly.
    Failed,
}

/// The TMDB `(season, episode)` of the TVDB episode `ep` (an aired-order
/// record, or one of another order by its own air date; `aired_list` is
/// the whole aired list) in the TMDB series `tmdb_series`, with Root's
/// central TMDB key ([`Mapping::NoMapping`] without one).
pub async fn tmdb_episode(
    state: &AppState,
    tmdb_series: u64,
    ep: &Episode,
    aired_list: &[Episode],
) -> Mapping {
    match central_tmdb(state).await {
        Some(tmdb) => map_with(&tmdb, tmdb_series, ep, aired_list).await,
        None => Mapping::NoMapping,
    }
}

/// [`tmdb_episode`] with `tmdb`'s key.
pub async fn map_with(
    tmdb: &ScopedTmdb,
    tmdb_series: u64,
    ep: &Episode,
    aired_list: &[Episode],
) -> Mapping {
    let Some(season) = season_list(tmdb, tmdb_series, ep.season).await else {
        return if tmdb.enabled() {
            Mapping::Failed
        } else {
            Mapping::NoMapping
        };
    };
    if season.is_empty() {
        return Mapping::NoMapping;
    }
    match pick(ep, aired_list, &season) {
        Some(number) => Mapping::Mapped((ep.season, number)),
        None => Mapping::Unclear,
    }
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

/// The other way round: the TVDB episodes (aired order, `aired_list`) that
/// [`pick`] maps to TMDB's episode `number` of `season` (`tmdb_season`, its
/// whole list). One id is a clear partner; none (TMDB's own episode) or
/// several (TMDB merged parts) is no clear one.
pub fn tvdb_partners(
    season: u32,
    number: u32,
    aired_list: &[Episode],
    tmdb_season: &[SeasonEpisode],
) -> Vec<u64> {
    aired_list
        .iter()
        .filter(|e| e.season == season)
        .filter(|e| pick(e, aired_list, tmdb_season) == Some(number))
        .map(|e| e.id)
        .collect()
}

/// The TMDB episode number of `ep` in its TMDB `season` (see the module
/// documentation); `None` without a clear match.
///
/// The episodes around `ep` form a cluster: every TVDB episode of the
/// season (aired list, plus `ep`) and every TMDB episode whose day lies
/// within a day of the cluster, grown until nothing more joins. `ep` alone
/// in it on TVDB's side: the one TMDB episode of its day, else the one
/// within a day. Several TVDB episodes, all on one day, and one TMDB
/// episode: TMDB merged the parts, it takes them all. Else TMDB must hold
/// exactly as many episodes there, in the same order, each on its TVDB
/// partner's day, or a day off only where one side has several episodes
/// on that day (parts TMDB spreads over two days); the position decides.
/// Anything else is unclear, e.g. a daily show TMDB dates a day off (its
/// days could also mean an episode missing at one end and one extra at
/// the other).
pub fn pick(ep: &Episode, aired_list: &[Episode], season: &[SeasonEpisode]) -> Option<u32> {
    use jiff::civil::Date;
    let aired = ep.aired.as_deref().and_then(day)?;
    let tmdb: Vec<(Date, u32)> = season
        .iter()
        .filter_map(|e| Some((e.air_date.as_deref().and_then(day)?, e.number)))
        .collect();
    let mut tvdb: Vec<(Date, u32, u64)> = aired_list
        .iter()
        .filter(|e| e.season == ep.season && e.id != ep.id)
        .filter_map(|e| Some((e.aired.as_deref().and_then(day)?, e.number, e.id)))
        .collect();
    tvdb.push((aired, ep.number, ep.id));
    // The cluster's days: grown a day at either end while episodes join.
    let (mut first, mut last) = (aired, aired);
    loop {
        let near =
            |d: Date| within_a_day(d, first) || within_a_day(d, last) || (d >= first && d <= last);
        let days = tvdb
            .iter()
            .map(|(d, _, _)| *d)
            .chain(tmdb.iter().map(|(d, _)| *d));
        let (lo, hi) = days
            .filter(|d| near(*d))
            .fold((first, last), |(lo, hi), d| (lo.min(d), hi.max(d)));
        if (lo, hi) == (first, last) {
            break;
        }
        (first, last) = (lo, hi);
    }
    let inside = |d: Date| d >= first && d <= last;
    let mut tv: Vec<(Date, u32, u64)> = tvdb.into_iter().filter(|(d, _, _)| inside(*d)).collect();
    tv.sort_unstable();
    let mut tm: Vec<(Date, u32)> = tmdb.iter().copied().filter(|(d, _)| inside(*d)).collect();
    tm.sort_unstable();
    tm.dedup_by_key(|(_, n)| *n);
    if tv.len() == 1 {
        let exact: Vec<u32> = tm
            .iter()
            .filter(|(d, _)| *d == aired)
            .map(|(_, n)| *n)
            .collect();
        let window: Vec<u32> = tm
            .iter()
            .filter(|(d, _)| within_a_day(*d, aired))
            .map(|(_, n)| *n)
            .collect();
        return match (exact.as_slice(), window.as_slice()) {
            ([one], _) | ([], [one]) => Some(*one),
            _ => None,
        };
    }
    if let [(_, one)] = tm.as_slice()
        && tv.iter().all(|(d, _, _)| *d == aired)
    {
        return Some(*one);
    }
    let on_tvdb = |day: Date| tv.iter().filter(|(d, _, _)| *d == day).count();
    let on_tmdb = |day: Date| tm.iter().filter(|(d, _)| *d == day).count();
    let fits = tm.len() == tv.len()
        && tm.windows(2).all(|w| w[0].1 < w[1].1)
        && tm.iter().zip(&tv).all(|((t, _), (v, _, _))| {
            t == v || (within_a_day(*t, *v) && (on_tvdb(*v) > 1 || on_tmdb(*t) > 1))
        });
    if !fits {
        return None;
    }
    let position = tv.iter().position(|(_, _, id)| *id == ep.id)?;
    Some(tm[position].1)
}
