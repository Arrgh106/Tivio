//! The TVDB episode id of a requested episode: the numbers of a stream
//! request (`tt…:S:E`, `tmdb:N:S:E`) count in TVDB's `default` (aired)
//! order, like Cinemeta. With the id, a source that numbers the series in
//! another order (DVD, absolute) can still find the right file.
//!
//! The series comes from TMDB (`external_ids`) when the request has a TMDB
//! id, else from TVDB's remote-id search with the IMDb id. Every failure,
//! an unknown series or episode and a passed deadline give `None`: the
//! caller then matches by number as before.

use std::sync::Arc;
use std::time::Instant;

use crate::tmdb::ScopedTmdb;
use crate::tvdb::{Credentials, Tvdb};

/// The order whose numbers a request uses.
const ORDER: &str = "default";
/// Only ids and numbers are used: the language does not matter.
const LANG: &str = "eng";

/// The ids a request knows of its series.
#[derive(Debug, Clone, Copy, Default)]
pub struct SeriesIds<'a> {
    /// IMDb id (`tt…`).
    pub imdb: Option<&'a str>,
    /// TMDB series id.
    pub tmdb: Option<u64>,
}

/// What TVDB knows of a requested episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvdbIds {
    /// TVDB's id of the series.
    pub series: u64,
    /// TVDB's id of the episode; `None` when TVDB has no such episode or
    /// its list could not be read in time.
    pub episode: Option<u64>,
    /// TVDB's air date of the episode (`YYYY-MM-DD`), when it has one.
    pub aired: Option<String>,
    /// TVDB's id of the episode just before it (same season, number - 1),
    /// only when both aired on the same day: the first part of a pilot or
    /// finale a source may hold as one double episode.
    pub previous: Option<u64>,
    /// The ids of all episodes of the series in aired order, sorted;
    /// `None` when the list could not be read. A source episode with
    /// another id (a DVD-only record) is none of them.
    pub aired_ids: Option<Arc<[u64]>>,
}

/// The TVDB ids of the series and of its episode `season`/`episode` (aired
/// order), or `None` without a TVDB series; all lookups end by `deadline`.
/// The TMDB way is tried first, the IMDb way when it finds no TVDB series.
pub async fn lookup(
    tvdb: &Tvdb,
    creds: &Credentials,
    tmdb: &ScopedTmdb,
    series: SeriesIds<'_>,
    season: u32,
    episode: u32,
    deadline: Instant,
) -> Option<TvdbIds> {
    let series_id = series_id(tvdb, creds, tmdb, series, deadline).await?;
    let episodes = tvdb
        .series_episodes(creds, series_id, ORDER, LANG, deadline)
        .await
        .ok();
    let at = |number: u32| {
        episodes
            .as_deref()?
            .iter()
            .find(|e| e.season == season && e.number == number)
    };
    let found = at(episode);
    let aired = found.and_then(|e| e.aired.clone());
    let previous = episode
        .checked_sub(1)
        .and_then(at)
        .filter(|p| aired.is_some() && p.aired == aired)
        .map(|p| p.id);
    let aired_ids = episodes.as_deref().map(|list| {
        let mut ids: Vec<u64> = list.iter().map(|e| e.id).collect();
        ids.sort_unstable();
        ids.dedup();
        Arc::from(ids)
    });
    Some(TvdbIds {
        series: series_id,
        episode: found.map(|e| e.id),
        aired,
        previous,
        aired_ids,
    })
}

/// The TVDB id of episode `season`/`episode` (aired order) of the series,
/// or `None`; see [`lookup`].
pub async fn episode_id(
    tvdb: &Tvdb,
    creds: &Credentials,
    tmdb: &ScopedTmdb,
    series: SeriesIds<'_>,
    season: u32,
    episode: u32,
    deadline: Instant,
) -> Option<u64> {
    lookup(tvdb, creds, tmdb, series, season, episode, deadline)
        .await?
        .episode
}

/// The TVDB id of the series: through TMDB when `series` has a TMDB id
/// (and `tmdb` a key), else through TVDB's remote-id search with the IMDb
/// id; `None` when neither finds one, on failure and after `deadline`.
pub(crate) async fn series_id(
    tvdb: &Tvdb,
    creds: &Credentials,
    tmdb: &ScopedTmdb,
    series: SeriesIds<'_>,
    deadline: Instant,
) -> Option<u64> {
    if let Some(tmdb_id) = series.tmdb
        && tmdb.enabled()
    {
        // TMDB has its own time limit; the deadline is the shared one.
        match tokio::time::timeout_at(deadline.into(), tmdb.tvdb_id(tmdb_id)).await {
            Ok(Some(id)) => return Some(id),
            Ok(None) => {}
            Err(_) => return None,
        }
    }
    tvdb.series_for_remote_id(creds, series.imdb?, deadline)
        .await
        .ok()
        .flatten()
}
