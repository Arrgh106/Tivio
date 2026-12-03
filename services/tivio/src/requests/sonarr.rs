//! Series in Sonarr: state and request of one season or the whole series.
//!
//! A series that is already there goes back whole (`PUT /series` with the
//! object as read): only the requested seasons are switched on, the profile
//! tag is added and the series itself is monitored. Its quality profile,
//! folder and other seasons stay as they are.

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

/// What is requested: one season (also 0, the specials, when that episode
/// was opened) or the whole series without specials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeasonScope {
    One(u32),
    AllRegular,
}

impl SeasonScope {
    fn contains(self, season: u32) -> bool {
        match self {
            SeasonScope::One(n) => season == n,
            SeasonScope::AllRegular => season != 0,
        }
    }
}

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

/// Requests the seasons of `scope`: adds the series, or switches them on in
/// the series that is there and adds `tag`.
pub async fn request_seasons(
    arr: &Arr,
    svc: &RequestService,
    tvdb: u64,
    scope: SeasonScope,
    tag: &str,
) -> Result<RequestResult, ArrError> {
    let tag_id = arr.ensure_tag(tag).await?;
    // Read right before it is written back whole (requests of one title run
    // one at a time, see `execute::TitleLocks`).
    if let Some(s) = series(arr, tvdb, READ_TIMEOUT).await? {
        return request_existing(arr, s, scope, tag_id).await;
    }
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
        .map(|(n, _)| json!({"seasonNumber": n, "monitored": scope.contains(n)}))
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
    // No `monitor` here: it would switch off the seasons chosen above.
    fields.insert(
        "addOptions".into(),
        json!({"ignoreEpisodesWithFiles": true, "searchForMissingEpisodes": true}),
    );
    match arr
        .send_ignoring_body(Method::POST, "series", &body, WRITE_TIMEOUT)
        .await
    {
        Ok(()) => Ok(RequestResult::Requested),
        // Added at the same moment by someone else: go on as with one that is there.
        Err(ArrError::Validation(failures))
            if failures
                .iter()
                .any(|f| f.error_code.as_deref() == Some("SeriesExistsValidator")) =>
        {
            match series(arr, tvdb, READ_TIMEOUT).await? {
                Some(s) => request_existing(arr, s, scope, tag_id).await,
                None => Err(ArrError::Unexpected),
            }
        }
        Err(e) => Err(e),
    }
}

async fn request_existing(
    arr: &Arr,
    s: Series,
    scope: SeasonScope,
    tag_id: i32,
) -> Result<RequestResult, ArrError> {
    let mut raw = s.raw;
    raw["monitored"] = json!(true);
    if let Some(seasons) = raw.get_mut("seasons").and_then(Value::as_array_mut) {
        for season in seasons {
            let number = season.get("seasonNumber").and_then(Value::as_u64);
            if number
                .and_then(|n| u32::try_from(n).ok())
                .is_some_and(|n| scope.contains(n))
            {
                season["monitored"] = json!(true);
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
        .await?;

    let now = Timestamp::now();
    let mut aired = 0usize;
    let mut aired_missing = 0usize;
    for (season, _) in s.seasons.iter().filter(|(n, _)| scope.contains(*n)) {
        let eps = episodes(arr, s.id, *season, READ_TIMEOUT).await?;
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

    let search = match scope {
        SeasonScope::One(n) => json!({"name": "SeasonSearch", "seriesId": s.id, "seasonNumber": n}),
        // Only this series (its monitored episodes); `MissingEpisodeSearch`
        // would search the whole library.
        SeasonScope::AllRegular => json!({"name": "SeriesSearch", "seriesId": s.id}),
    };
    arr.command(search).await?;

    if aired > 0 && aired_missing == 0 {
        return Ok(RequestResult::AlreadyAvailable);
    }
    let downloading = queue(arr, s.id, READ_TIMEOUT)
        .await?
        .iter()
        .any(|q| q.season_number.is_some_and(|n| scope.contains(n)));
    Ok(if downloading {
        RequestResult::AlreadyDownloading
    } else {
        RequestResult::Requested
    })
}
