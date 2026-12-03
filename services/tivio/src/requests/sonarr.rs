//! Series in Sonarr: state and request of one season or one episode.
//!
//! A series that is already there goes back whole (`PUT /series` with the
//! object as read): the profile tag is added and, for a season request, the
//! series itself and that season are switched on. Its quality profile,
//! folder and other seasons stay as they are. An episode request switches
//! on that one episode only (`PUT /episode/monitor`) and never the series:
//! an unmonitored (paused) series stays paused.

use std::time::Duration;

use jiff::Timestamp;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::arr::{Arr, ArrError, QueueItem, READ_TIMEOUT, RequestResult, WRITE_TIMEOUT};
use crate::db::requests::RequestService;

/// A series as Sonarr has it; `raw` is the whole object for `PUT /series`.
#[derive(Debug, Clone)]
pub struct Series {
    pub id: i64,
    pub raw: Value,
    /// Whether the series itself is monitored (Sonarr searches nothing of
    /// an unmonitored series, whatever its seasons say). Missing counts as
    /// monitored.
    pub monitored: bool,
    /// Season number and whether it is monitored.
    pub seasons: Vec<(u32, bool)>,
}

impl Series {
    fn from_raw(raw: Value) -> Option<Series> {
        let id = raw.get("id")?.as_i64()?;
        let monitored = raw
            .get("monitored")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let seasons = season_list(&raw);
        Some(Series {
            id,
            raw,
            monitored,
            seasons,
        })
    }
}

/// `(seasonNumber, monitored)` of the `seasons` of a series object.
fn season_list(raw: &Value) -> Vec<(u32, bool)> {
    raw.get("seasons")
        .and_then(Value::as_array)
        .map(|seasons| {
            seasons
                .iter()
                .filter_map(|s| {
                    let number = u32::try_from(s.get("seasonNumber")?.as_u64()?).ok()?;
                    let monitored = s.get("monitored").and_then(Value::as_bool);
                    Some((number, monitored.unwrap_or(false)))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize)]
pub struct Episode {
    pub id: i64,
    #[serde(rename = "seasonNumber")]
    pub season: u32,
    #[serde(rename = "episodeNumber")]
    pub number: u32,
    #[serde(rename = "hasFile")]
    pub has_file: bool,
    pub monitored: bool,
    #[serde(rename = "airDateUtc")]
    pub air_date_utc: Option<String>,
}

impl Episode {
    pub(crate) fn aired(&self, now: Timestamp) -> bool {
        self.air_date_utc
            .as_deref()
            .and_then(|d| d.parse::<Timestamp>().ok())
            .is_some_and(|t| t <= now)
    }
}

/// How often, and how far apart, a series just added is looked at: Sonarr
/// refreshes it (fills its episodes, then applies the add options) in a
/// `RefreshSeries` command in the background after the add.
const EPISODE_WAIT_TRIES: u32 = 20;
const EPISODE_WAIT_STEP: Duration = Duration::from_millis(1500);

/// The series with this TVDB id, if Sonarr has it.
pub async fn series(arr: &Arr, tvdb: u64, timeout: Duration) -> Result<Option<Series>, ArrError> {
    let found: Vec<Value> = arr
        .get("series", &[("tvdbId", tvdb.to_string())], timeout)
        .await?;
    match found.into_iter().next() {
        Some(raw) => Series::from_raw(raw).map(Some).ok_or(ArrError::Unexpected),
        None => Ok(None),
    }
}

pub async fn episodes(
    arr: &Arr,
    series_id: i64,
    season: u32,
    timeout: Duration,
) -> Result<Vec<Episode>, ArrError> {
    arr.get(
        "episode",
        &[
            ("seriesId", series_id.to_string()),
            ("seasonNumber", season.to_string()),
        ],
        timeout,
    )
    .await
}

pub async fn queue(
    arr: &Arr,
    series_id: i64,
    timeout: Duration,
) -> Result<Vec<QueueItem>, ArrError> {
    arr.get(
        "queue/details",
        &[
            ("seriesId", series_id.to_string()),
            ("includeEpisode", "false".to_owned()),
        ],
        timeout,
    )
    .await
}

/// Requests `season`: adds the series with only that season monitored and
/// searched, or switches it on in the series that is there and adds `tag`.
pub async fn request_season(
    arr: &Arr,
    svc: &RequestService,
    tvdb: u64,
    season: u32,
    tag: &str,
) -> Result<RequestResult, ArrError> {
    let tag_id = arr.ensure_tag(tag).await?;
    // Read right before it is written back whole (requests of one title run
    // one at a time, see `execute::TitleLocks`).
    if let Some(s) = series(arr, tvdb, READ_TIMEOUT).await? {
        return season_existing(arr, s, season, tag_id).await;
    }
    match add_series(arr, svc, tvdb, tag_id, Some(season)).await? {
        Added::New(_) => Ok(RequestResult::Requested),
        Added::Exists(s) => season_existing(arr, s, season, tag_id).await,
    }
}

/// Requests episode `number` of `season` alone: adds the series with every
/// season off and no search, waits for its episodes and switches on and
/// searches only that one; in a series that is there, leaves the seasons
/// as they are. Adds `tag` either way.
pub async fn request_episode(
    arr: &Arr,
    svc: &RequestService,
    tvdb: u64,
    season: u32,
    number: u32,
    tag: &str,
) -> Result<RequestResult, ArrError> {
    let tag_id = arr.ensure_tag(tag).await?;
    if let Some(s) = series(arr, tvdb, READ_TIMEOUT).await? {
        return episode_existing(arr, s, season, number, tag_id).await;
    }
    match add_series(arr, svc, tvdb, tag_id, None).await? {
        Added::New(id) => {
            // The add options, applied at the end of the refresh, set the
            // episodes' monitoring: switching one on before would be undone.
            wait_for_refresh(arr, id).await?;
            let ep = wait_for_episode(arr, id, season, number).await?;
            episode_request(arr, id, &ep, true).await
        }
        Added::Exists(s) => episode_existing(arr, s, season, number, tag_id).await,
    }
}

/// What [`add_series`] did.
enum Added {
    /// Added; the new series' id.
    New(i64),
    /// Added at the same moment by someone else: the series as it is now.
    Exists(Series),
}

/// Adds the series with only `season` monitored and its missing episodes
/// searched; with `None` every season stays off and nothing is searched.
async fn add_series(
    arr: &Arr,
    svc: &RequestService,
    tvdb: u64,
    tag_id: i32,
    season: Option<u32>,
) -> Result<Added, ArrError> {
    // Only complete services take requests (`RequestService::is_complete`).
    let (Some(profile), Some(root)) = (svc.quality_profile_id, svc.root_folder_path.as_deref())
    else {
        return Err(ArrError::Unexpected);
    };
    let found: Vec<Value> = arr
        .get(
            "series/lookup",
            &[("term", format!("tvdb:{tvdb}"))],
            READ_TIMEOUT,
        )
        .await?;
    let Some(mut body) = found.into_iter().next() else {
        return Err(ArrError::Unexpected);
    };
    let seasons: Vec<Value> = season_list(&body)
        .into_iter()
        .map(|(n, _)| json!({"seasonNumber": n, "monitored": season == Some(n)}))
        .collect();
    let Some(fields) = body.as_object_mut() else {
        return Err(ArrError::Unexpected);
    };
    fields.insert("seasons".into(), Value::Array(seasons));
    fields.insert("monitored".into(), json!(true));
    fields.insert("qualityProfileId".into(), json!(profile));
    fields.insert("rootFolderPath".into(), json!(root));
    fields.insert("seasonFolder".into(), json!(true));
    fields.insert("seriesType".into(), json!("standard"));
    fields.insert("tags".into(), json!([tag_id]));
    // Later seasons are not taken on by themselves: only what was asked.
    fields.insert("monitorNewItems".into(), json!("none"));
    // No `monitor` here: it would override the seasons chosen above.
    fields.insert(
        "addOptions".into(),
        json!({"ignoreEpisodesWithFiles": true, "searchForMissingEpisodes": season.is_some()}),
    );
    match arr
        .send::<Value>(Method::POST, "series", &body, WRITE_TIMEOUT)
        .await
    {
        Ok(created) => created
            .get("id")
            .and_then(Value::as_i64)
            .map(Added::New)
            .ok_or(ArrError::Unexpected),
        // Added at the same moment by someone else: go on as with one that is there.
        Err(ArrError::Validation(failures))
            if failures
                .iter()
                .any(|f| f.error_code.as_deref() == Some("SeriesExistsValidator")) =>
        {
            match series(arr, tvdb, READ_TIMEOUT).await? {
                Some(s) => Ok(Added::Exists(s)),
                None => Err(ArrError::Unexpected),
            }
        }
        Err(e) => Err(e),
    }
}

/// Writes the series back whole with `tag_id` added to its tags and, if
/// `season` is given, the series and that season switched on. Nothing else
/// changes. Without `season` and with the tag already there nothing is
/// written.
async fn put_series(
    arr: &Arr,
    mut raw: Value,
    tag_id: i32,
    season: Option<u32>,
) -> Result<(), ArrError> {
    let has_tag = raw
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|t| t.as_i64() == Some(i64::from(tag_id))));
    if season.is_none() && has_tag {
        return Ok(());
    }
    if season.is_some() {
        raw["monitored"] = json!(true);
    }
    if let Some(seasons) = raw.get_mut("seasons").and_then(Value::as_array_mut) {
        for s in seasons {
            let number = s.get("seasonNumber").and_then(Value::as_u64);
            if season.is_some_and(|n| number == Some(u64::from(n))) {
                s["monitored"] = json!(true);
            }
        }
    }
    let mut tags: Vec<Value> = raw
        .get("tags")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !tags.iter().any(|t| t.as_i64() == Some(i64::from(tag_id))) {
        tags.push(json!(tag_id));
    }
    raw["tags"] = Value::Array(tags);
    arr.send_ignoring_body(Method::PUT, "series", &raw, WRITE_TIMEOUT)
        .await
}

async fn season_existing(
    arr: &Arr,
    s: Series,
    season: u32,
    tag_id: i32,
) -> Result<RequestResult, ArrError> {
    put_series(arr, s.raw, tag_id, Some(season)).await?;

    let now = Timestamp::now();
    let mut aired = 0usize;
    let mut aired_missing = 0usize;
    if s.seasons.iter().any(|(n, _)| *n == season) {
        let eps = episodes(arr, s.id, season, READ_TIMEOUT).await?;
        let unmonitored: Vec<i64> = eps.iter().filter(|e| !e.monitored).map(|e| e.id).collect();
        if !unmonitored.is_empty() {
            arr.send_ignoring_body(
                Method::PUT,
                "episode/monitor",
                &json!({"episodeIds": unmonitored, "monitored": true}),
                WRITE_TIMEOUT,
            )
            .await?;
        }
        for e in eps.iter().filter(|e| e.aired(now)) {
            aired += 1;
            if !e.has_file {
                aired_missing += 1;
            }
        }
    }

    arr.command(json!({"name": "SeasonSearch", "seriesId": s.id, "seasonNumber": season}))
        .await?;

    if aired > 0 && aired_missing == 0 {
        return Ok(RequestResult::AlreadyAvailable);
    }
    let downloading = queue(arr, s.id, READ_TIMEOUT)
        .await?
        .iter()
        .any(|q| q.season_number == Some(season));
    Ok(if downloading {
        RequestResult::AlreadyDownloading
    } else {
        RequestResult::Requested
    })
}

async fn episode_existing(
    arr: &Arr,
    s: Series,
    season: u32,
    number: u32,
    tag_id: i32,
) -> Result<RequestResult, ArrError> {
    put_series(arr, s.raw, tag_id, None).await?;
    let ep = episodes(arr, s.id, season, READ_TIMEOUT)
        .await?
        .into_iter()
        .find(|e| e.number == number)
        .ok_or(ArrError::Unexpected)?;
    episode_request(arr, s.id, &ep, false).await
}

/// Whether `command` (an entry of `GET /command`) is a refresh of series
/// `series_id` that is waiting or running. Sonarr v3 names one series in
/// `body.seriesId`, v4 a list in `body.seriesIds`.
fn refreshing(command: &Value, series_id: i64) -> bool {
    let name = command.get("name").and_then(Value::as_str);
    let status = command.get("status").and_then(Value::as_str);
    let body = command.get("body");
    let this_series = body.and_then(|b| b.get("seriesId")).and_then(Value::as_i64)
        == Some(series_id)
        || body
            .and_then(|b| b.get("seriesIds"))
            .and_then(Value::as_array)
            .is_some_and(|ids| ids.iter().any(|i| i.as_i64() == Some(series_id)));
    name == Some("RefreshSeries") && matches!(status, Some("queued" | "started")) && this_series
}

/// Waits until no refresh of the series just added is waiting or running
/// (at most [`EPISODE_WAIT_TRIES`] reads, [`EPISODE_WAIT_STEP`] apart).
/// Past that it goes on: the episode is checked again after it is switched
/// on ([`episode_request`]).
async fn wait_for_refresh(arr: &Arr, series_id: i64) -> Result<(), ArrError> {
    for attempt in 0..EPISODE_WAIT_TRIES {
        if attempt > 0 {
            tokio::time::sleep(EPISODE_WAIT_STEP).await;
        }
        let commands: Vec<Value> = arr.get("command", &[], READ_TIMEOUT).await?;
        if !commands.iter().any(|c| refreshing(c, series_id)) {
            return Ok(());
        }
    }
    Ok(())
}

async fn monitor_episode(arr: &Arr, id: i64) -> Result<(), ArrError> {
    arr.send_ignoring_body(
        Method::PUT,
        "episode/monitor",
        &json!({"episodeIds": [id], "monitored": true}),
        WRITE_TIMEOUT,
    )
    .await
}

/// The episode of a series just added, once Sonarr has filled its episodes
/// (at most [`EPISODE_WAIT_TRIES`] reads, [`EPISODE_WAIT_STEP`] apart).
async fn wait_for_episode(
    arr: &Arr,
    series_id: i64,
    season: u32,
    number: u32,
) -> Result<Episode, ArrError> {
    for attempt in 0..EPISODE_WAIT_TRIES {
        if attempt > 0 {
            tokio::time::sleep(EPISODE_WAIT_STEP).await;
        }
        let eps = episodes(arr, series_id, season, READ_TIMEOUT).await?;
        if let Some(ep) = eps.into_iter().find(|e| e.number == number) {
            return Ok(ep);
        }
    }
    Err(ArrError::Timeout)
}

/// Switches on and searches the one episode `ep` (nothing when it has its
/// file; no search while it is in the queue). `recheck` (a series just
/// added): reads the episode again after switching it on and switches it on
/// once more if Sonarr's add options reset it meanwhile.
async fn episode_request(
    arr: &Arr,
    series_id: i64,
    ep: &Episode,
    recheck: bool,
) -> Result<RequestResult, ArrError> {
    if ep.has_file {
        return Ok(RequestResult::AlreadyAvailable);
    }
    if !ep.monitored {
        monitor_episode(arr, ep.id).await?;
        if recheck {
            let reset = episodes(arr, series_id, ep.season, READ_TIMEOUT)
                .await?
                .iter()
                .any(|e| e.id == ep.id && !e.monitored);
            if reset {
                monitor_episode(arr, ep.id).await?;
            }
        }
    }
    let downloading = queue(arr, series_id, READ_TIMEOUT)
        .await?
        .iter()
        .any(|q| q.episode_id == Some(ep.id));
    if downloading {
        return Ok(RequestResult::AlreadyDownloading);
    }
    arr.command(json!({"name": "EpisodeSearch", "episodeIds": [ep.id]}))
        .await?;
    Ok(RequestResult::Requested)
}
