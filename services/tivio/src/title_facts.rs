//! Facts of a title for the home-screen filters (release dates, rating,
//! votes, genres, language, poster, year) and its German age rating (FSK).
//!
//! The facts come from TMDB's details (`movie/{id}?append_to_response=
//! release_dates`, `tv/{id}?append_to_response=content_ratings`) through the
//! shared client's bulk lane and pacer, with the instance-wide key. They are
//! kept in `tivio.title_facts` (migration 38) and asked again after
//! [`REFRESH_AFTER_DAYS`] days; while TMDB fails, the stored facts are used
//! however old they are.
//!
//! The age rating ([`fsk`]) comes, in this order, from Root's own rating
//! (`tivio.title_ratings`), TMDB's German rating, and Wikidata's FSK rating
//! (P1981) of the item with the title's IMDb id (P345). Wikidata's answer,
//! also "no rating", is kept in the title's `title_facts` row next to the
//! TMDB facts and asked again after [`REFRESH_AFTER_DAYS`] days; a failed
//! query is not kept, and Wikidata is not asked for [`WIKIDATA_PAUSE`] after
//! one.
//!
//! Stored row: `facts = {"tmdb": <Facts>, "wikidata": <WikidataEntry>}`,
//! either part may be missing; `fetched_at` is the time of the TMDB part.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use jiff::civil::Date;
use reqwest::header::{ACCEPT, HeaderValue, USER_AGENT};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::AppState;
use crate::home_source::{FSK_VALUES, ReleaseStatus};
use crate::net::NetPolicy;
use crate::tmdb::Lane;
use crate::tmdb_discover::{self as discover, Kind, TmdbError};

/// Facts (TMDB and Wikidata) are asked again after this many days.
pub const REFRESH_AFTER_DAYS: i32 = 30;
/// How long Wikidata is not asked after a failed query.
pub const WIKIDATA_PAUSE: Duration = Duration::from_secs(60);
/// Least time between two Wikidata queries.
const WIKIDATA_GAP: Duration = Duration::from_millis(500);
/// One Wikidata query.
const WIKIDATA_TIMEOUT: Duration = Duration::from_secs(5);
/// Most release dates kept per country.
const MAX_DATES_PER_COUNTRY: usize = 20;
/// Most genres kept.
const MAX_GENRES: usize = 20;

pub const WIKIDATA_BASE: &str = "https://query.wikidata.org/sparql";
pub const WIKIDATA_USER_AGENT: &str = "Tivio (+https://github.com/Arrgh106/Tivio)";

// --- Facts -----------------------------------------------------------------------

/// A movie's release of one type in one country.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// TMDB's release type: 1 premiere, 2 theatrical (limited),
    /// 3 theatrical, 4 digital, 5 physical, 6 TV.
    #[serde(rename = "type")]
    pub kind: u8,
    /// `YYYY-MM-DD`.
    pub date: String,
}

/// A movie's releases per country (ISO 3166-1, upper case). Empty for
/// series.
pub type ReleaseDates = BTreeMap<String, Vec<Release>>;

/// What the filters need to know of a title.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub release: ReleaseDates,
    /// TMDB's German age rating (the highest one given, for movies over all
    /// German releases).
    pub fsk_de: Option<u8>,
    /// TMDB's average rating (0-10).
    pub rating: Option<f64>,
    pub votes: u32,
    /// TMDB genre ids.
    pub genres: Vec<u32>,
    /// ISO 639-1, lower case.
    pub original_language: Option<String>,
    /// Whether TMDB has a poster.
    pub poster: bool,
    /// Year of the (primary) release, of a series its first air date.
    pub year: Option<u16>,
}

/// The facts of a title: from `tivio.title_facts` while they are younger
/// than [`REFRESH_AFTER_DAYS`] days, else from TMDB (and stored), else
/// (TMDB failing, no key) the stored facts of any age. `NotFound`: TMDB
/// does not know the title (or `tmdb` is no id).
pub async fn facts(state: &AppState, kind: Kind, tmdb: u64) -> Result<Facts, TmdbError> {
    let id = db_id(tmdb).ok_or(TmdbError::NotFound)?;
    if let Some((Some(facts), true)) = load_tmdb(&state.db, kind, id).await {
        return Ok(facts);
    }
    let _flight =
        crate::flight::single_flight(format!("title-facts:{}:{tmdb}", kind.as_stremio())).await;
    // The request we waited for may have stored them.
    let stored = load_tmdb(&state.db, kind, id).await;
    if let Some((Some(facts), true)) = &stored {
        return Ok(facts.clone());
    }
    match fetch_facts(state, kind, tmdb).await {
        Ok(facts) => {
            store_part(&state.db, kind, id, "tmdb", &facts, true).await;
            Ok(facts)
        }
        Err(TmdbError::NotFound) => Err(TmdbError::NotFound),
        Err(error) => stored.and_then(|(facts, _)| facts).ok_or(error),
    }
}

fn db_id(tmdb: u64) -> Option<i64> {
    i64::try_from(tmdb).ok().filter(|id| *id > 0)
}

/// The stored row's `facts` and whether its TMDB part is fresh.
async fn load_row(db: &PgPool, kind: Kind, id: i64) -> Option<(Value, bool)> {
    let row: Result<Option<(Value, bool)>, sqlx::Error> = sqlx::query_as(
        "SELECT facts, fetched_at > now() - make_interval(days => $3)
           FROM tivio.title_facts WHERE kind = $1 AND tmdb = $2",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .bind(REFRESH_AFTER_DAYS)
    .fetch_optional(db)
    .await;
    row.unwrap_or_else(|_| {
        tracing::warn!(error = "database", "Titel-Fakten nicht lesbar");
        None
    })
}

/// The stored TMDB facts (`None` when missing or unreadable) and whether
/// they are fresh; `None` without a row.
async fn load_tmdb(db: &PgPool, kind: Kind, id: i64) -> Option<(Option<Facts>, bool)> {
    let (facts, fresh) = load_row(db, kind, id).await?;
    let tmdb = facts
        .get("tmdb")
        .and_then(|v| serde_json::from_value::<Facts>(v.clone()).ok());
    Some((tmdb, fresh))
}

/// Stores `value` as the part `part` of the row (the other part stays).
/// `fetched` also sets the row's `fetched_at` (the TMDB part); a row created
/// for another part counts as never fetched.
async fn store_part<T: Serialize>(
    db: &PgPool,
    kind: Kind,
    id: i64,
    part: &str,
    value: &T,
    fetched: bool,
) {
    let Ok(value) = serde_json::to_value(value) else {
        return;
    };
    let done = sqlx::query(
        "INSERT INTO tivio.title_facts (kind, tmdb, facts, fetched_at)
         VALUES ($1, $2, jsonb_build_object($3::text, $4::jsonb),
                 CASE WHEN $5 THEN now() ELSE '-infinity'::timestamptz END)
         ON CONFLICT (kind, tmdb) DO UPDATE
            SET facts = tivio.title_facts.facts || EXCLUDED.facts,
                fetched_at = CASE WHEN $5 THEN now() ELSE tivio.title_facts.fetched_at END",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .bind(part)
    .bind(value)
    .bind(fetched)
    .execute(db)
    .await;
    if done.is_err() {
        tracing::warn!(error = "database", "Titel-Fakten nicht gespeichert");
    }
}

/// Drops what is stored of a title (TMDB facts and Wikidata's answer), so
/// the next [`facts`] and [`fsk`] ask again.
pub async fn forget(db: &PgPool, kind: Kind, tmdb: u64) -> Result<(), sqlx::Error> {
    let Some(id) = db_id(tmdb) else {
        return Ok(());
    };
    sqlx::query("DELETE FROM tivio.title_facts WHERE kind = $1 AND tmdb = $2")
        .bind(kind.as_stremio())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawDetails {
    vote_average: Option<f64>,
    vote_count: Option<u64>,
    genres: Option<Vec<RawGenre>>,
    original_language: Option<String>,
    poster_path: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    release_dates: Option<RawResults<RawCountryDates>>,
    content_ratings: Option<RawResults<RawRating>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawGenre {
    id: Option<u32>,
}

#[derive(Deserialize)]
#[serde(default)]
struct RawResults<T> {
    results: Option<Vec<T>>,
}

impl<T> Default for RawResults<T> {
    fn default() -> Self {
        Self { results: None }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawCountryDates {
    iso_3166_1: Option<String>,
    release_dates: Option<Vec<RawDate>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawDate {
    certification: Option<String>,
    release_date: Option<String>,
    #[serde(rename = "type")]
    kind: Option<u8>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawRating {
    iso_3166_1: Option<String>,
    rating: Option<String>,
}

async fn fetch_facts(state: &AppState, kind: Kind, tmdb: u64) -> Result<Facts, TmdbError> {
    let key = discover::api_key(state).await?;
    let id = tmdb.to_string();
    let append = match kind {
        Kind::Movie => "release_dates",
        Kind::Series => "content_ratings",
    };
    let raw: RawDetails = state
        .tmdb
        .get_json_in(
            Lane::Bulk,
            &["3", kind.tmdb_path(), &id],
            &[("append_to_response", append)],
            &key,
        )
        .await?
        .ok_or(TmdbError::NotFound)?;
    Ok(facts_of(kind, raw))
}

fn facts_of(kind: Kind, raw: RawDetails) -> Facts {
    let mut release = ReleaseDates::new();
    let mut fsk_de = None;
    match kind {
        Kind::Movie => {
            for country in raw
                .release_dates
                .and_then(|r| r.results)
                .unwrap_or_default()
            {
                let Some(code) = country.iso_3166_1.as_deref().and_then(country_code) else {
                    continue;
                };
                let dates = country.release_dates.unwrap_or_default();
                if code == "DE" {
                    fsk_de = dates
                        .iter()
                        .filter_map(|d| d.certification.as_deref().and_then(parse_fsk))
                        .max();
                }
                let mut kept: Vec<Release> = dates
                    .iter()
                    .filter_map(|d| {
                        let kind = d.kind.filter(|k| (1..=6).contains(k))?;
                        let date = d.release_date.as_deref().and_then(day)?;
                        Some(Release {
                            kind,
                            date: date.to_string(),
                        })
                    })
                    .take(MAX_DATES_PER_COUNTRY)
                    .collect();
                if kept.is_empty() {
                    continue;
                }
                kept.sort_by(|a, b| (a.kind, &a.date).cmp(&(b.kind, &b.date)));
                kept.dedup();
                release.entry(code).or_default().extend(kept);
            }
        }
        Kind::Series => {
            fsk_de = raw
                .content_ratings
                .and_then(|r| r.results)
                .unwrap_or_default()
                .iter()
                .filter(|r| r.iso_3166_1.as_deref().and_then(country_code).as_deref() == Some("DE"))
                .filter_map(|r| r.rating.as_deref().and_then(parse_fsk))
                .max();
        }
    }
    let first = match kind {
        Kind::Movie => raw.release_date,
        Kind::Series => raw.first_air_date,
    };
    let votes = raw.vote_count.unwrap_or(0);
    Facts {
        release,
        fsk_de,
        rating: raw
            .vote_average
            .filter(|r| r.is_finite() && (0.0..=10.0).contains(r)),
        votes: u32::try_from(votes).unwrap_or(u32::MAX),
        genres: raw
            .genres
            .unwrap_or_default()
            .iter()
            .filter_map(|g| g.id)
            .take(MAX_GENRES)
            .collect(),
        original_language: raw
            .original_language
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| l.len() == 2 && l.bytes().all(|b| b.is_ascii_lowercase())),
        poster: raw.poster_path.is_some_and(|p| !p.trim().is_empty()),
        year: first
            .as_deref()
            .and_then(day)
            .map(|d| d.year())
            .and_then(|y| u16::try_from(y).ok()),
    }
}

/// An ISO 3166-1 code, upper case.
fn country_code(code: &str) -> Option<String> {
    let code = code.trim().to_ascii_uppercase();
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())).then_some(code)
}

/// The day of a TMDB date or time (`2020-01-31`, `2020-01-31T00:00:00.000Z`).
fn day(value: &str) -> Option<Date> {
    value.trim().get(..10)?.parse().ok()
}

/// A German age rating as TMDB writes it (`12`, `FSK 12`); others (`BPjM`,
/// empty) are none.
pub fn parse_fsk(value: &str) -> Option<u8> {
    let value = value.trim();
    let digits = value
        .strip_prefix("FSK")
        .or_else(|| value.strip_prefix("fsk"))
        .unwrap_or(value)
        .trim();
    let fsk: u8 = digits.parse().ok()?;
    FSK_VALUES.contains(&fsk).then_some(fsk)
}

// --- Release status --------------------------------------------------------------

/// Where a movie stands, by the dates [`release_status`] chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseState {
    /// Out digitally, on disc or on TV (type 4, 5 or 6).
    Released,
    /// Started in the cinema (type 2 or 3), not yet released.
    Cinema,
    /// Neither (also: no dates known).
    Upcoming,
}

/// A movie's state on `today`, by its German releases; without any, by the
/// American ones; without those, by the earliest of every country (all
/// countries together). Only theatrical (2, 3), digital (4), physical (5)
/// and TV (6) releases count; premieres (1) do not.
pub fn release_status(facts: &Facts, today: Date) -> ReleaseState {
    let usable = |releases: &[Release]| -> Vec<(u8, Date)> {
        releases
            .iter()
            .filter(|r| (2..=6).contains(&r.kind))
            .filter_map(|r| Some((r.kind, day(&r.date)?)))
            .collect()
    };
    let chosen = ["DE", "US"]
        .iter()
        .filter_map(|c| facts.release.get(*c))
        .map(|r| usable(r))
        .find(|dates| !dates.is_empty())
        .unwrap_or_else(|| facts.release.values().flat_map(|r| usable(r)).collect());
    let started = |kinds: &[u8]| {
        chosen
            .iter()
            .any(|(kind, date)| kinds.contains(kind) && *date <= today)
    };
    if started(&[4, 5, 6]) {
        ReleaseState::Released
    } else if started(&[2, 3]) {
        ReleaseState::Cinema
    } else {
        ReleaseState::Upcoming
    }
}

/// Whether a movie in `state` passes the release filter `filter`.
pub fn release_matches(filter: ReleaseStatus, state: ReleaseState) -> bool {
    match filter {
        ReleaseStatus::Any => true,
        ReleaseStatus::Released => state == ReleaseState::Released,
        ReleaseStatus::ReleasedOrCinema => state != ReleaseState::Upcoming,
        ReleaseStatus::CinemaOnly => state == ReleaseState::Cinema,
    }
}

// --- Age rating ------------------------------------------------------------------

/// Where an age rating came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FskSource {
    /// Set by Root (`tivio.title_ratings`).
    Manual,
    /// TMDB's German rating.
    Tmdb,
    /// Wikidata's FSK rating (P1981).
    Wikidata,
}

/// The German age rating of a title, `None` when no source has one (or
/// Root's ratings cannot be read, or TMDB cannot be asked): such a title is
/// hidden by an FSK filter. `stremio_id` is the title's id in the apps
/// (`tt…` or `tmdb:…`); Wikidata is only asked with an IMDb id.
pub async fn fsk(state: &AppState, kind: Kind, stremio_id: &str, tmdb: u64) -> Option<u8> {
    fsk_with_source(state, kind, stremio_id, tmdb)
        .await
        .map(|(fsk, _)| fsk)
}

/// [`fsk`] with the source of the rating.
pub async fn fsk_with_source(
    state: &AppState,
    kind: Kind,
    stremio_id: &str,
    tmdb: u64,
) -> Option<(u8, FskSource)> {
    match manual_rating(&state.db, kind, stremio_id).await {
        Ok(Some(fsk)) => return Some((fsk, FskSource::Manual)),
        Ok(None) => {}
        Err(_) => {
            tracing::warn!(error = "database", "Altersfreigaben nicht lesbar");
            return None;
        }
    }
    match facts(state, kind, tmdb).await {
        Ok(facts) => {
            if let Some(fsk) = facts.fsk_de {
                return Some((fsk, FskSource::Tmdb));
            }
        }
        // TMDB does not know the title, or there is no TMDB at all: Wikidata
        // is the next source.
        Err(TmdbError::NotFound | TmdbError::NoKey) => {}
        // TMDB may have a rating it cannot tell now: none rather than one
        // from a later source.
        Err(_) => return None,
    }
    let imdb = imdb_id(stremio_id)?;
    wikidata_fsk(state, kind, tmdb, &imdb)
        .await
        .map(|fsk| (fsk, FskSource::Wikidata))
}

/// An IMDb title id (`tt` and 1-12 digits), lower case.
fn imdb_id(stremio_id: &str) -> Option<String> {
    let id = stremio_id.trim().to_ascii_lowercase();
    let digits = id.strip_prefix("tt")?;
    (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(id)
}

/// A valid id of `tivio.title_ratings`: `tt…` or `tmdb:…`, 1-12 digits.
fn rating_id(stremio_id: &str) -> Option<String> {
    let id = stremio_id.trim().to_ascii_lowercase();
    let digits = id.strip_prefix("tt").or_else(|| id.strip_prefix("tmdb:"))?;
    (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(id)
}

/// Root's rating of a title.
pub async fn manual_rating(
    db: &PgPool,
    kind: Kind,
    stremio_id: &str,
) -> Result<Option<u8>, sqlx::Error> {
    let Some(id) = rating_id(stremio_id) else {
        return Ok(None);
    };
    let fsk: Option<i16> = sqlx::query_scalar(
        "SELECT fsk FROM tivio.title_ratings WHERE kind = $1 AND stremio_id = $2",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(fsk.and_then(|f| u8::try_from(f).ok()))
}

#[derive(Debug)]
pub enum RatingError {
    /// Not a title id, not an FSK value, or no name of who set it.
    Invalid,
    Database(sqlx::Error),
}

impl std::fmt::Display for RatingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RatingError::Invalid => f.write_str("ungültige Altersfreigabe"),
            RatingError::Database(_) => f.write_str("Datenbankfehler"),
        }
    }
}

impl std::error::Error for RatingError {}

/// Sets Root's rating of a title (it wins over TMDB and Wikidata at once:
/// [`fsk`] reads it on every call). `set_by` names who set it.
pub async fn set_rating(
    db: &PgPool,
    kind: Kind,
    stremio_id: &str,
    fsk: u8,
    set_by: &str,
) -> Result<(), RatingError> {
    let id = rating_id(stremio_id).ok_or(RatingError::Invalid)?;
    let set_by = set_by.trim();
    if !FSK_VALUES.contains(&fsk) || set_by.is_empty() || set_by.chars().count() > 100 {
        return Err(RatingError::Invalid);
    }
    sqlx::query(
        "INSERT INTO tivio.title_ratings (kind, stremio_id, fsk, set_by, set_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (kind, stremio_id) DO UPDATE
            SET fsk = EXCLUDED.fsk, set_by = EXCLUDED.set_by, set_at = now()",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .bind(i16::from(fsk))
    .bind(set_by)
    .execute(db)
    .await
    .map_err(RatingError::Database)?;
    Ok(())
}

/// Removes Root's rating of a title; `true` when there was one.
pub async fn clear_rating(db: &PgPool, kind: Kind, stremio_id: &str) -> Result<bool, sqlx::Error> {
    let Some(id) = rating_id(stremio_id) else {
        return Ok(false);
    };
    let done = sqlx::query("DELETE FROM tivio.title_ratings WHERE kind = $1 AND stremio_id = $2")
        .bind(kind.as_stremio())
        .bind(id)
        .execute(db)
        .await?;
    Ok(done.rows_affected() > 0)
}

// --- Wikidata --------------------------------------------------------------------

/// Wikidata's answer for a title, kept in its `title_facts` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WikidataEntry {
    /// The IMDb id asked with.
    imdb: String,
    /// The rating found; `None`: none.
    fsk: Option<u8>,
    /// When it was asked (Unix seconds).
    checked_at: i64,
}

/// Wikidata's rating of the title, from the stored answer while it is
/// younger than [`REFRESH_AFTER_DAYS`] days, else asked (and stored). `None`
/// also when Wikidata cannot be asked (nothing stored then).
async fn wikidata_fsk(state: &AppState, kind: Kind, tmdb: u64, imdb: &str) -> Option<u8> {
    let id = db_id(tmdb)?;
    let fresh = |entry: &WikidataEntry| {
        let age = jiff::Timestamp::now().as_second() - entry.checked_at;
        entry.imdb == imdb && (0..i64::from(REFRESH_AFTER_DAYS) * 86_400).contains(&age)
    };
    if let Some(entry) = load_wikidata(&state.db, kind, id).await.filter(fresh) {
        return entry.fsk;
    }
    let _flight = crate::flight::single_flight(format!("wikidata:{imdb}")).await;
    if let Some(entry) = load_wikidata(&state.db, kind, id).await.filter(fresh) {
        return entry.fsk;
    }
    let fsk = state.wikidata.fsk(imdb).await.ok()?;
    let entry = WikidataEntry {
        imdb: imdb.to_owned(),
        fsk,
        checked_at: jiff::Timestamp::now().as_second(),
    };
    store_part(&state.db, kind, id, "wikidata", &entry, false).await;
    fsk
}

async fn load_wikidata(db: &PgPool, kind: Kind, id: i64) -> Option<WikidataEntry> {
    let (facts, _) = load_row(db, kind, id).await?;
    serde_json::from_value(facts.get("wikidata")?.clone()).ok()
}

/// Wikidata's SPARQL endpoint: one query at a time, at least
/// [`WIKIDATA_GAP`] apart, none for [`WIKIDATA_PAUSE`] after a failure.
pub struct Wikidata {
    base: Url,
    client: Client,
    slot: tokio::sync::Semaphore,
    /// When the next query may start.
    next: Mutex<Instant>,
    /// No query before this (after a failure).
    paused_until: Mutex<Option<Instant>>,
}

impl std::fmt::Debug for Wikidata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wikidata")
            .field("base", &self.base.as_str())
            .finish()
    }
}

/// Wikidata could not be asked (unreachable, an error status, an
/// unreadable answer, or paused after such a failure).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WikidataFailed;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Wikidata {
    /// The public endpoint, public addresses only.
    pub fn standard() -> Self {
        Self::new(
            WIKIDATA_BASE.parse().expect("static Wikidata URL"),
            NetPolicy::Public,
        )
    }

    /// Another endpoint; tests pass a local mock with `AllowPrivate`.
    pub fn new(base: Url, policy: NetPolicy) -> Self {
        Self {
            base,
            client: crate::net::client(policy, WIKIDATA_TIMEOUT),
            slot: tokio::sync::Semaphore::new(1),
            next: Mutex::new(Instant::now()),
            paused_until: Mutex::new(None),
        }
    }

    fn paused(&self) -> bool {
        locked(&self.paused_until).is_some_and(|until| Instant::now() < until)
    }

    /// The FSK rating (P1981) of the item with IMDb id `imdb` (P345);
    /// `Ok(None)` when there is no such item or it has no rating. Several
    /// ratings (e.g. after a new examination): the highest.
    pub async fn fsk(&self, imdb: &str) -> Result<Option<u8>, WikidataFailed> {
        // Checked again: the id goes into the query text.
        let imdb = imdb_id(imdb).ok_or(WikidataFailed)?;
        if self.paused() {
            return Err(WikidataFailed);
        }
        let _slot = self.slot.acquire().await.map_err(|_| WikidataFailed)?;
        if self.paused() {
            return Err(WikidataFailed);
        }
        let wait = {
            let mut next = locked(&self.next);
            let now = Instant::now();
            let at = (*next).max(now);
            *next = at + WIKIDATA_GAP;
            at - now
        };
        tokio::time::sleep(wait).await;
        let result = self.query(&imdb).await;
        if result.is_err() {
            *locked(&self.paused_until) = Some(Instant::now() + WIKIDATA_PAUSE);
        }
        result
    }

    async fn query(&self, imdb: &str) -> Result<Option<u8>, WikidataFailed> {
        let sparql = format!(
            "SELECT ?ratingLabel WHERE {{ ?item wdt:P345 \"{imdb}\" . ?item wdt:P1981 ?rating . \
             SERVICE wikibase:label {{ bd:serviceParam wikibase:language \"de,en\". }} }}"
        );
        let mut url = self.base.clone();
        url.set_query(None);
        url.query_pairs_mut()
            .append_pair("query", &sparql)
            .append_pair("format", "json");
        let resp = self
            .client
            .get(url)
            .header(USER_AGENT, HeaderValue::from_static(WIKIDATA_USER_AGENT))
            .header(
                ACCEPT,
                HeaderValue::from_static("application/sparql-results+json"),
            )
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(error = %e.without_url(), "Wikidata nicht erreichbar");
                WikidataFailed
            })?;
        let status = resp.status();
        if !status.is_success() {
            tracing::warn!(%status, "Wikidata-Abfrage fehlgeschlagen");
            return Err(WikidataFailed);
        }
        let body: Value = resp.json().await.map_err(|e| {
            tracing::warn!(error = %e.without_url(), "Wikidata-Antwort nicht lesbar");
            WikidataFailed
        })?;
        let bindings = body
            .get("results")
            .and_then(|r| r.get("bindings"))
            .and_then(Value::as_array)
            .ok_or(WikidataFailed)?;
        Ok(bindings
            .iter()
            .filter_map(|b| b.get("ratingLabel")?.get("value")?.as_str())
            .filter_map(fsk_from_label)
            .max())
    }
}

/// The FSK value of a Wikidata rating item by its label (`FSK 12`,
/// `FSK ab 16`, `Freigegeben ab 6 Jahren`, `keine Jugendfreigabe`,
/// `ohne Altersbeschränkung`); others (`Infoprogramm`) are none.
pub fn fsk_from_label(label: &str) -> Option<u8> {
    let label = label.trim().to_lowercase();
    if label.contains("keine jugendfreigabe") {
        return Some(18);
    }
    if label.contains("ohne altersbeschränkung") {
        return Some(0);
    }
    if !label.contains("fsk") && !label.contains("freigegeben") && !label.contains("ab ") {
        return None;
    }
    label
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u8>().ok())
        .find(|fsk| FSK_VALUES.contains(fsk))
}
