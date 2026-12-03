//! Movies in Radarr: state and request.
//!
//! A request never changes the quality profile or folder of a movie that is
//! already there, and only adds the profile tag to its tags.

use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::arr::{Arr, ArrError, QueueItem, READ_TIMEOUT, RequestResult, WRITE_TIMEOUT};
use crate::db::requests::RequestService;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Movie {
    pub id: i64,
    pub title: String,
    pub has_file: bool,
    pub monitored: bool,
    pub is_available: bool,
    pub minimum_availability: String,
    pub in_cinemas: Option<String>,
    pub digital_release: Option<String>,
    pub physical_release: Option<String>,
}

/// The movie with this TMDB id, if Radarr has it.
pub async fn movie(arr: &Arr, tmdb: u64, timeout: Duration) -> Result<Option<Movie>, ArrError> {
    let movies: Vec<Movie> = arr
        .get("movie", &[("tmdbId", tmdb.to_string())], timeout)
        .await?;
    Ok(movies.into_iter().next())
}

pub async fn queue(
    arr: &Arr,
    movie_id: i64,
    timeout: Duration,
) -> Result<Vec<QueueItem>, ArrError> {
    arr.get(
        "queue/details",
        &[("movieId", movie_id.to_string())],
        timeout,
    )
    .await
}

/// The day (`YYYY-MM-DD`) from which Radarr searches the movie, after its
/// minimum availability: `released` → the earlier of the digital and
/// physical release, `inCinemas` → the cinema start, otherwise `None`.
pub fn release_date(m: &Movie) -> Option<String> {
    let day = |d: &Option<String>| d.as_deref().and_then(|d| d.get(..10)).map(str::to_owned);
    match m.minimum_availability.as_str() {
        "released" => [day(&m.digital_release), day(&m.physical_release)]
            .into_iter()
            .flatten()
            .min(),
        "inCinemas" => day(&m.in_cinemas),
        _ => None,
    }
}

/// Requests the movie: adds it, or monitors it and adds `tag`.
pub async fn request_movie(
    arr: &Arr,
    svc: &RequestService,
    tmdb: u64,
    tag: &str,
) -> Result<RequestResult, ArrError> {
    match movie(arr, tmdb, READ_TIMEOUT).await? {
        Some(m) if m.has_file => Ok(RequestResult::AlreadyAvailable),
        Some(m) => request_existing(arr, &m, tag).await,
        None => add(arr, svc, tmdb, tag).await,
    }
}

async fn request_existing(arr: &Arr, m: &Movie, tag: &str) -> Result<RequestResult, ArrError> {
    let tag_id = arr.ensure_tag(tag).await?;
    let edit = json!({
        "movieIds": [m.id],
        "monitored": true,
        "tags": [tag_id],
        "applyTags": "add",
    });
    arr.send_ignoring_body(Method::PUT, "movie/editor", &edit, WRITE_TIMEOUT)
        .await?;
    if m.is_available {
        arr.command(json!({"name": "MoviesSearch", "movieIds": [m.id]}))
            .await?;
    }
    if queue(arr, m.id, READ_TIMEOUT).await?.is_empty() {
        Ok(RequestResult::Requested)
    } else {
        Ok(RequestResult::AlreadyDownloading)
    }
}

async fn add(
    arr: &Arr,
    svc: &RequestService,
    tmdb: u64,
    tag: &str,
) -> Result<RequestResult, ArrError> {
    // Only complete services take requests (`RequestService::is_complete`).
    let (Some(profile), Some(root), Some(availability)) = (
        svc.quality_profile_id,
        svc.root_folder_path.as_deref(),
        svc.minimum_availability.as_deref(),
    ) else {
        return Err(ArrError::Unexpected);
    };
    let tag_id = arr.ensure_tag(tag).await?;
    let mut body: Value = arr
        .get(
            "movie/lookup/tmdb",
            &[("tmdbId", tmdb.to_string())],
            READ_TIMEOUT,
        )
        .await?;
    let Some(fields) = body.as_object_mut() else {
        return Err(ArrError::Unexpected);
    };
    fields.insert("qualityProfileId".into(), json!(profile));
    fields.insert("rootFolderPath".into(), json!(root));
    fields.insert("minimumAvailability".into(), json!(availability));
    fields.insert("monitored".into(), json!(true));
    fields.insert("tags".into(), json!([tag_id]));
    fields.insert(
        "addOptions".into(),
        json!({"monitor": "movieOnly", "searchForMovie": true}),
    );
    match arr
        .send_ignoring_body(Method::POST, "movie", &body, WRITE_TIMEOUT)
        .await
    {
        Ok(()) => Ok(RequestResult::Requested),
        // Added at the same moment by someone else.
        Err(ArrError::Validation(failures))
            if failures
                .iter()
                .any(|f| f.error_code.as_deref() == Some("MovieExistsValidator")) =>
        {
            Ok(RequestResult::AlreadyDownloading)
        }
        Err(e) => Err(e),
    }
}
