//! Facts of a title for the home-screen filters (release dates, rating,
//! votes, genres, language, poster, year) and its age rating in the
//! server's country ([`crate::locale::country`]).
//!
//! The facts come from TMDB's details (`movie/{id}?append_to_response=
//! release_dates`, `tv/{id}?append_to_response=content_ratings`) through the
//! shared client's bulk lane and pacer, with the instance-wide key. They are
//! kept in `tivio.title_facts` (migration 38) and asked again after
//! [`REFRESH_AFTER_DAYS`] days, or after [`UNSETTLED_REFRESH_DAYS`] days
//! while they may still change soon (no age rating known yet, a movie not
//! released or released within [`RECENT_RELEASE_DAYS`] days); while TMDB
//! fails, the stored facts are used however old they are.
//!
//! The age rating ([`rating_checked`]) comes, in this order, from Root's own
//! rating (`tivio.title_ratings`, one per kind and TMDB id, stored under the
//! id `tmdb:<id>` with its country; one of another country does not count),
//! TMDB's rating of the country, and, only in Germany, Wikidata's FSK
//! rating (P1981) of the item with the title's IMDb id (P345). Germany
//! behaves exactly as before migration 39 (TMDB's German rating as an FSK
//! value, [`Facts::fsk_de`]). Wikidata's answer, also "no
//! rating", is kept in the title's `title_facts` row next to the TMDB facts
//! and asked again after [`REFRESH_AFTER_DAYS`] days (a rating) or
//! [`UNSETTLED_REFRESH_DAYS`] days (none); a failed query is not kept, and
//! Wikidata is not asked for [`WIKIDATA_PAUSE`] (or its `Retry-After`, if
//! longer) after one.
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
use crate::certifications::{self, GERMANY};
use crate::home_source::{FSK_VALUES, ReleaseStatus};
use crate::net::NetPolicy;
use crate::tmdb::Lane;
use crate::tmdb_discover::{self as discover, Kind, TmdbError};

/// Facts (TMDB and Wikidata) are asked again after this many days.
pub const REFRESH_AFTER_DAYS: i32 = 30;
/// Facts that may still change soon are asked again after this many days.
pub const UNSETTLED_REFRESH_DAYS: i32 = 3;
/// A movie released within this many days counts as unsettled.
pub const RECENT_RELEASE_DAYS: i32 = 90;
/// A movie whose last cinema start is this many days ago counts as released
/// (its cinema run has ended), also without a digital, disc or TV date.
pub const CINEMA_RUN_DAYS: i32 = 365;
/// How long Wikidata is not asked after a failed query (at least).
pub const WIKIDATA_PAUSE: Duration = Duration::from_secs(60);
/// Longest `Retry-After` of Wikidata honoured.
const WIKIDATA_MAX_PAUSE: Duration = Duration::from_secs(3600);
/// Longest wait for Wikidata's single slot; past it the query fails (the
/// title stays without a rating for now, nothing is stored or paused).
pub const WIKIDATA_QUEUE_WAIT: Duration = Duration::from_secs(2);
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
    /// TMDB's age ratings per country (ISO 3166-1, upper case), as TMDB
    /// writes them (for movies those of every release, without empty
    /// ones). `None`: facts stored before migration 39 (asked again for a
    /// server outside Germany).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certifications: Option<BTreeMap<String, Vec<String>>>,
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

/// The facts of a title: from `tivio.title_facts` while they are fresh
/// ([`REFRESH_AFTER_DAYS`] or, unsettled, [`UNSETTLED_REFRESH_DAYS`] days),
/// else from TMDB (and stored), else (TMDB failing, no key) the stored facts
/// of any age. `NotFound`: TMDB does not know the title (or `tmdb` is no id).
pub async fn facts(state: &AppState, kind: Kind, tmdb: u64) -> Result<Facts, TmdbError> {
    let id = db_id(tmdb).ok_or(TmdbError::NotFound)?;
    let today = crate::central_collections::today(state);
    let country = crate::locale::country(state).await;
    if let Some((Some(facts), true)) = load_tmdb(state, kind, id, today, &country).await {
        return Ok(facts);
    }
    let _flight =
        crate::flight::single_flight(format!("title-facts:{}:{tmdb}", kind.as_stremio())).await;
    // The request we waited for may have stored them.
    let stored = load_tmdb(state, kind, id, today, &country).await;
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

/// A stored row.
struct Row {
    facts: Value,
    /// The TMDB part is younger than [`REFRESH_AFTER_DAYS`] days.
    fresh: bool,
    /// The TMDB part is younger than [`UNSETTLED_REFRESH_DAYS`] days.
    fresh_unsettled: bool,
}

async fn load_row(db: &PgPool, kind: Kind, id: i64) -> Option<Row> {
    let row: Result<Option<(Value, bool, bool)>, sqlx::Error> = sqlx::query_as(
        "SELECT facts,
                fetched_at > now() - make_interval(days => $3),
                fetched_at > now() - make_interval(days => $4)
           FROM tivio.title_facts WHERE kind = $1 AND tmdb = $2",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .bind(REFRESH_AFTER_DAYS)
    .bind(UNSETTLED_REFRESH_DAYS)
    .fetch_optional(db)
    .await;
    let row = row.unwrap_or_else(|_| {
        tracing::warn!(error = "database", "Titel-Fakten nicht lesbar");
        None
    })?;
    Some(Row {
        facts: row.0,
        fresh: row.1,
        fresh_unsettled: row.2,
    })
}

/// The stored TMDB facts (`None` when missing or unreadable) and whether
/// they are fresh on `today` in `country`; `None` without a row. Facts
/// stored before migration 39 lack the ratings of other countries than
/// Germany: outside Germany they are never fresh.
async fn load_tmdb(
    state: &AppState,
    kind: Kind,
    id: i64,
    today: Date,
    country: &str,
) -> Option<(Option<Facts>, bool)> {
    let row = load_row(&state.db, kind, id).await?;
    let tmdb = row
        .facts
        .get("tmdb")
        .and_then(|v| serde_json::from_value::<Facts>(v.clone()).ok());
    let wikidata_fsk = row
        .facts
        .get("wikidata")
        .and_then(|v| serde_json::from_value::<WikidataEntry>(v.clone()).ok())
        .and_then(|e| e.fsk);
    let fresh = match &tmdb {
        Some(facts) if country != GERMANY && facts.certifications.is_none() => false,
        Some(facts) => {
            // Placeholders of the country's list (best effort: the fixed
            // names still count when the list is unknown).
            let no_ratings = if country == GERMANY {
                Vec::new()
            } else {
                certifications::no_ratings(state, kind, country)
                    .await
                    .unwrap_or_default()
            };
            if settled(kind, facts, wikidata_fsk, today, country, &no_ratings) {
                row.fresh
            } else {
                row.fresh_unsettled
            }
        }
        None => false,
    };
    Some((tmdb, fresh))
}

/// Whether facts are unlikely to change soon: an age rating of `country`
/// is known (from TMDB, in Germany also from Wikidata) and a movie has been
/// released (in `country`'s view, [`release_status`]) for more than
/// [`RECENT_RELEASE_DAYS`] days (no release date of any country since).
pub fn settled(
    kind: Kind,
    facts: &Facts,
    wikidata_fsk: Option<u8>,
    today: Date,
    country: &str,
    no_ratings: &[String],
) -> bool {
    let rated = if country == GERMANY {
        facts.fsk_de.is_some() || wikidata_fsk.is_some()
    } else {
        facts
            .certifications
            .as_ref()
            .and_then(|c| c.get(country))
            .is_some_and(|c| {
                c.iter()
                    .any(|c| !certifications::is_placeholder(c, "") && !no_ratings.contains(c))
            })
    };
    if !rated {
        return false;
    }
    match kind {
        Kind::Series => true,
        Kind::Movie => {
            let since = today
                .checked_sub(jiff::Span::new().days(RECENT_RELEASE_DAYS))
                .unwrap_or(today);
            release_status(facts, today, country) == ReleaseState::Released
                && !facts
                    .release
                    .values()
                    .flatten()
                    .filter(|r| (2..=6).contains(&r.kind))
                    .filter_map(|r| day(&r.date))
                    .any(|d| d > since)
        }
    }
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
/// the next [`facts`] and [`rating_checked`] ask again.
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
    let mut certifications: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut keep_certification = |code: &str, value: Option<&str>| {
        let Some(value) = value.map(str::trim) else {
            return;
        };
        if !certifications::valid_certification(value) {
            return;
        }
        let list = certifications.entry(code.to_owned()).or_default();
        // All of them (deduplicated): cutting could lose the highest.
        if !list.iter().any(|c| c == value) {
            list.push(value.to_owned());
        }
    };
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
                for d in &dates {
                    keep_certification(&code, d.certification.as_deref());
                }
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
            let ratings = raw
                .content_ratings
                .and_then(|r| r.results)
                .unwrap_or_default();
            for r in &ratings {
                if let Some(code) = r.iso_3166_1.as_deref().and_then(country_code) {
                    keep_certification(&code, r.rating.as_deref());
                }
            }
            fsk_de = ratings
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
        certifications: Some(certifications),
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

/// The dates of the release types `kinds`: the ones of `country`; without
/// any, the American ones; without those, the ones of every country
/// together ([`crate::locale::release_countries`]).
fn dates_of(facts: &Facts, kinds: &[u8], country: &str) -> Vec<Date> {
    let of = |releases: &[Release]| -> Vec<Date> {
        releases
            .iter()
            .filter(|r| kinds.contains(&r.kind))
            .filter_map(|r| day(&r.date))
            .collect()
    };
    crate::locale::release_countries(country)
        .into_iter()
        .filter_map(|c| facts.release.get(c))
        .map(|r| of(r))
        .find(|dates| !dates.is_empty())
        .unwrap_or_else(|| facts.release.values().flat_map(|r| of(r)).collect())
}

/// A movie's state on `today` in `country` (the server's,
/// [`crate::locale::country`]). The country of the dates is chosen per kind
/// of release ([`dates_of`]: `country`, else the USA, else any): digital (4), disc (5)
/// or TV (6) on or before `today` is released; else a cinema start (2, 3)
/// on or before `today` is cinema, or released when the last cinema start
/// on or before `today` is [`CINEMA_RUN_DAYS`] days or more ago (the run has
/// ended; a future re-release does not count). Premieres (1)
/// do not count. Without any such date the year decides: before last year
/// released, else upcoming.
pub fn release_status(facts: &Facts, today: Date, country: &str) -> ReleaseState {
    let released = dates_of(facts, &[4, 5, 6], country);
    if released.iter().any(|d| *d <= today) {
        return ReleaseState::Released;
    }
    let cinema = dates_of(facts, &[2, 3], country);
    if !cinema.is_empty() {
        // The last start on or before today: a re-release still to come
        // does not reopen (or prolong) a run.
        let Some(last) = cinema.iter().filter(|d| **d <= today).max() else {
            return ReleaseState::Upcoming;
        };
        let run_end = last
            .checked_add(jiff::Span::new().days(CINEMA_RUN_DAYS))
            .unwrap_or(Date::MAX);
        return if run_end <= today {
            ReleaseState::Released
        } else {
            ReleaseState::Cinema
        };
    }
    if !released.is_empty() {
        // Only future digital, disc or TV dates.
        return ReleaseState::Upcoming;
    }
    match facts.year {
        Some(year) if i32::from(year) < i32::from(today.year()) - 1 => ReleaseState::Released,
        _ => ReleaseState::Upcoming,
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
pub enum RatingSource {
    /// Set by Root (`tivio.title_ratings`) for the server's country.
    Manual,
    /// TMDB's rating of the country.
    Tmdb,
    /// Wikidata's FSK rating (P1981), Germany only.
    Wikidata,
}

/// A source of the age rating could not be asked (the database, TMDB, the
/// IMDb id lookup, the country's ladder or Wikidata failed): the rating may
/// be known later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RatingUnknown;

/// The age rating of a title in `country` (the server's,
/// [`crate::locale::country`]) as a certification of the country's system
/// ([`crate::certifications`]): `Ok(None)` when no source has one, `Err`
/// when a source could not be asked. A title without a known rating is
/// hidden by an age filter. `stremio_id` is the title's id in the apps
/// (`tt…` or `tmdb:…`); for a `tmdb:` id the IMDb id Wikidata needs is
/// looked up ([`discover`]'s stored mapping, else TMDB's external ids).
///
/// The sources in order: Root's rating when set for `country` (one of
/// another country does not count); TMDB's rating of `country` (for a
/// movie the highest over its releases; in Germany the FSK value as
/// before); in Germany only, Wikidata. Outside Germany a rating TMDB gives
/// that is not on the country's ladder is returned as it is (an age filter
/// cannot place it, so the title stays hidden).
pub async fn rating_checked(
    state: &AppState,
    kind: Kind,
    stremio_id: &str,
    tmdb: u64,
    country: &str,
) -> Result<Option<(String, RatingSource)>, RatingUnknown> {
    match manual_rating(&state.db, kind, tmdb).await {
        Ok(Some(manual)) if manual.country == country => {
            return Ok(Some((manual.certification, RatingSource::Manual)));
        }
        // None, or one of another country (not applied).
        Ok(_) => {}
        Err(_) => {
            tracing::warn!(error = "database", "Altersfreigaben nicht lesbar");
            return Err(RatingUnknown);
        }
    }
    match facts(state, kind, tmdb).await {
        Ok(facts) => {
            if let Some(rating) = tmdb_rating(state, kind, &facts, country).await? {
                return Ok(Some((rating, RatingSource::Tmdb)));
            }
        }
        // TMDB does not know the title, or there is no TMDB at all: Wikidata
        // is the next source.
        Err(TmdbError::NotFound | TmdbError::NoKey) => {}
        // TMDB may have a rating it cannot tell now: none rather than one
        // from a later source.
        Err(_) => return Err(RatingUnknown),
    }
    if country != GERMANY || db_id(tmdb).is_none() {
        return Ok(None);
    }
    let imdb = match imdb_id(stremio_id) {
        Some(imdb) => imdb,
        None => {
            let (id, conclusive) =
                discover::stremio_id_checked(state, Lane::Bulk, kind, tmdb).await;
            match imdb_id(&id) {
                Some(imdb) => imdb,
                // The IMDb id may be known once TMDB answers.
                None if !conclusive => return Err(RatingUnknown),
                None => return Ok(None),
            }
        }
    };
    Ok(wikidata_fsk(state, kind, tmdb, &imdb)
        .await?
        .map(|fsk| (fsk.to_string(), RatingSource::Wikidata)))
}

/// [`rating_checked`] without telling "unknown" from "none".
pub async fn rating(
    state: &AppState,
    kind: Kind,
    stremio_id: &str,
    tmdb: u64,
    country: &str,
) -> Option<(String, RatingSource)> {
    rating_checked(state, kind, stremio_id, tmdb, country)
        .await
        .ok()
        .flatten()
}

/// TMDB's rating of `country` in `facts`: in Germany [`Facts::fsk_de`];
/// elsewhere the highest of the country's ratings on its ladder (one not on
/// it wins, see [`certifications::highest`]). Entries that are no rating
/// ("NR", "Unrated", "Exempt", ..., [`certifications::is_placeholder`] and
/// the placeholders of the country's list) are left out: a title with only
/// those has no rating. `Err` when facts stored before migration 39 lack
/// the ratings or the ladder is not known.
async fn tmdb_rating(
    state: &AppState,
    kind: Kind,
    facts: &Facts,
    country: &str,
) -> Result<Option<String>, RatingUnknown> {
    if country == GERMANY {
        return Ok(facts.fsk_de.map(|f| f.to_string()));
    }
    let Some(all) = &facts.certifications else {
        // Old facts kept while TMDB fails.
        return Err(RatingUnknown);
    };
    let found = all.get(country).map(Vec::as_slice).unwrap_or_default();
    if found.is_empty() {
        return Ok(None);
    }
    // No system known for the country: no placeholders of its list either
    // (an age filter hides every title anyway).
    let (ladder, no_ratings) = match tokio::try_join!(
        certifications::ladder(state, kind, country),
        certifications::no_ratings(state, kind, country)
    ) {
        Ok(both) => both,
        Err(TmdbError::NotFound) => (Vec::new(), Vec::new()),
        Err(_) => return Err(RatingUnknown),
    };
    let rated: Vec<String> = found
        .iter()
        .filter(|c| !certifications::is_placeholder(c, "") && !no_ratings.contains(c))
        .cloned()
        .collect();
    Ok(certifications::highest(&ladder, &rated).map(str::to_owned))
}

/// An IMDb title id (`tt` and 1-12 digits), lower case.
fn imdb_id(stremio_id: &str) -> Option<String> {
    let id = stremio_id.trim().to_ascii_lowercase();
    let digits = id.strip_prefix("tt")?;
    (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(id)
}

/// The key of Root's rating of a title in `tivio.title_ratings`: its TMDB id
/// as `tmdb:<id>`, whichever id the apps use for it (one rating per title).
fn rating_id(tmdb: u64) -> Option<String> {
    (tmdb > 0 && tmdb < 1_000_000_000_000).then(|| format!("tmdb:{tmdb}"))
}

/// Root's rating of a title: a certification of `country`'s system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualRating {
    pub country: String,
    pub certification: String,
}

impl ManualRating {
    pub fn new(country: &str, certification: &str) -> ManualRating {
        ManualRating {
            country: country.to_owned(),
            certification: certification.to_owned(),
        }
    }
}

/// Root's rating of a title (of whichever country it was set for).
pub async fn manual_rating(
    db: &PgPool,
    kind: Kind,
    tmdb: u64,
) -> Result<Option<ManualRating>, sqlx::Error> {
    let Some(id) = rating_id(tmdb) else {
        return Ok(None);
    };
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT country, certification FROM tivio.title_ratings
          WHERE kind = $1 AND stremio_id = $2",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(country, certification)| ManualRating {
        country,
        certification,
    }))
}

#[derive(Debug)]
pub enum RatingError {
    /// Not a TMDB id, not a country code or certification (in Germany not
    /// an FSK value), or no name of who set it.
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
/// [`rating_checked`] reads it on every call), replacing one of any
/// country. Only the form is checked here (Root's page offers the
/// country's ladder). `set_by` names who set it. `db` may be a transaction
/// (Root's page writes the audit entry in the same one).
pub async fn set_rating<'e>(
    db: impl sqlx::PgExecutor<'e>,
    kind: Kind,
    tmdb: u64,
    rating: &ManualRating,
    set_by: &str,
) -> Result<(), RatingError> {
    let id = rating_id(tmdb).ok_or(RatingError::Invalid)?;
    let set_by = set_by.trim();
    let valid =
        crate::home_source::MaxRating::new(&rating.country, &rating.certification).is_valid();
    if !valid || set_by.is_empty() || set_by.chars().count() > 100 {
        return Err(RatingError::Invalid);
    }
    sqlx::query(
        "INSERT INTO tivio.title_ratings (kind, stremio_id, country, certification, set_by, set_at)
         VALUES ($1, $2, $3, $4, $5, now())
         ON CONFLICT (kind, stremio_id) DO UPDATE
            SET country = EXCLUDED.country, certification = EXCLUDED.certification,
                set_by = EXCLUDED.set_by, set_at = now()",
    )
    .bind(kind.as_stremio())
    .bind(id)
    .bind(&rating.country)
    .bind(&rating.certification)
    .bind(set_by)
    .execute(db)
    .await
    .map_err(RatingError::Database)?;
    Ok(())
}

/// Removes Root's rating of a title; `true` when there was one.
pub async fn clear_rating<'e>(
    db: impl sqlx::PgExecutor<'e>,
    kind: Kind,
    tmdb: u64,
) -> Result<bool, sqlx::Error> {
    let Some(id) = rating_id(tmdb) else {
        return Ok(false);
    };
    let done = sqlx::query("DELETE FROM tivio.title_ratings WHERE kind = $1 AND stremio_id = $2")
        .bind(kind.as_stremio())
        .bind(id)
        .execute(db)
        .await?;
    Ok(done.rows_affected() > 0)
}

// --- Titles without a rating --------------------------------------------------

/// Titles remembered as seen without any rating (the most recent first).
pub const UNRATED_MAX: usize = 200;

/// A title an age-filtered row or folder left out because no source has a
/// rating for it, or only one the country's ladder does not hold (Root's
/// page "Ohne Freigabe" lists them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrated {
    pub kind: Kind,
    pub tmdb: u64,
    pub name: String,
    pub year: Option<String>,
    pub poster: Option<String>,
    /// The rating it has that is not on the country's ladder (`None`: no
    /// rating at all).
    pub found: Option<String>,
}

static UNRATED: Mutex<std::collections::VecDeque<Unrated>> =
    Mutex::new(std::collections::VecDeque::new());

/// Remembers a title left out for want of any rating (in memory, at most
/// [`UNRATED_MAX`], the most recent first; after a restart the list fills
/// again as the filtered rows are built).
pub fn note_unrated(title: Unrated) {
    let mut list = locked(&UNRATED);
    list.retain(|u| (u.kind, u.tmdb) != (title.kind, title.tmdb));
    list.push_front(title);
    list.truncate(UNRATED_MAX);
}

/// The remembered titles without a rating, the most recent first.
pub fn unrated() -> Vec<Unrated> {
    locked(&UNRATED).iter().cloned().collect()
}

/// Forgets every remembered title (the server's country changed).
pub fn forget_all_unrated() {
    locked(&UNRATED).clear();
}

/// Forgets a remembered title (Root rated it).
pub fn forget_unrated(kind: Kind, tmdb: u64) {
    locked(&UNRATED).retain(|u| (u.kind, u.tmdb) != (kind, tmdb));
}

/// Root's ratings, newest first: (kind, TMDB id, rating, who, when as
/// Unix seconds); at most `limit`.
pub async fn manual_ratings(
    db: &PgPool,
    limit: i64,
) -> Result<Vec<(Kind, u64, ManualRating, String, i64)>, sqlx::Error> {
    let rows: Vec<(String, String, String, String, String, i64)> = sqlx::query_as(
        "SELECT kind, stremio_id, country, certification, set_by,
                extract(epoch FROM set_at)::bigint
           FROM tivio.title_ratings ORDER BY set_at DESC, stremio_id LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(kind, id, country, certification, by, at)| {
            let kind = match kind.as_str() {
                "movie" => Kind::Movie,
                "series" => Kind::Series,
                _ => return None,
            };
            let tmdb = id.strip_prefix("tmdb:")?.parse().ok()?;
            let rating = ManualRating {
                country,
                certification,
            };
            Some((kind, tmdb, rating, by, at))
        })
        .collect())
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
/// younger than [`REFRESH_AFTER_DAYS`] days (a rating) or
/// [`UNSETTLED_REFRESH_DAYS`] days (none), else asked (and stored). `Err`
/// when Wikidata cannot be asked (nothing stored then).
async fn wikidata_fsk(
    state: &AppState,
    kind: Kind,
    tmdb: u64,
    imdb: &str,
) -> Result<Option<u8>, RatingUnknown> {
    let Some(id) = db_id(tmdb) else {
        return Ok(None);
    };
    let fresh = |entry: &WikidataEntry| {
        let age = jiff::Timestamp::now().as_second() - entry.checked_at;
        let days = if entry.fsk.is_some() {
            REFRESH_AFTER_DAYS
        } else {
            UNSETTLED_REFRESH_DAYS
        };
        entry.imdb == imdb && (0..i64::from(days) * 86_400).contains(&age)
    };
    if let Some(entry) = load_wikidata(&state.db, kind, id).await.filter(fresh) {
        return Ok(entry.fsk);
    }
    let _flight = crate::flight::single_flight(format!("wikidata:{imdb}")).await;
    if let Some(entry) = load_wikidata(&state.db, kind, id).await.filter(fresh) {
        return Ok(entry.fsk);
    }
    let fsk = state.wikidata.fsk(imdb).await.map_err(|_| RatingUnknown)?;
    let entry = WikidataEntry {
        imdb: imdb.to_owned(),
        fsk,
        checked_at: jiff::Timestamp::now().as_second(),
    };
    store_part(&state.db, kind, id, "wikidata", &entry, false).await;
    Ok(fsk)
}

async fn load_wikidata(db: &PgPool, kind: Kind, id: i64) -> Option<WikidataEntry> {
    let row = load_row(db, kind, id).await?;
    serde_json::from_value(row.facts.get("wikidata")?.clone()).ok()
}

/// Wikidata's FSK rating items (P1981 values) and their ages.
const FSK_ITEMS: [(&str, u8); 5] = [
    ("Q20644794", 0),
    ("Q20644795", 6),
    ("Q20644796", 12),
    ("Q20644797", 16),
    ("Q20644798", 18),
];

/// Wikidata's SPARQL endpoint: one query at a time, at least
/// [`WIKIDATA_GAP`] apart, none for [`WIKIDATA_PAUSE`] (or a longer
/// `Retry-After`) after a failure; a query that waits for its turn longer
/// than [`WIKIDATA_QUEUE_WAIT`] fails.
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
        !self.pause_left().is_zero()
    }

    /// How long no query is sent any more (zero: not paused).
    pub fn pause_left(&self) -> Duration {
        locked(&self.paused_until)
            .map(|until| until.saturating_duration_since(Instant::now()))
            .unwrap_or_default()
    }

    /// The FSK rating (P1981) of the item with IMDb id `imdb` (P345);
    /// `Ok(None)` when there is no such item, it has no rating, or one of
    /// its ratings is not one Tivio knows. Several known ratings (e.g. after
    /// a new examination): the highest.
    pub async fn fsk(&self, imdb: &str) -> Result<Option<u8>, WikidataFailed> {
        // Checked again: the id goes into the query text.
        let imdb = imdb_id(imdb).ok_or(WikidataFailed)?;
        if self.paused() {
            return Err(WikidataFailed);
        }
        // A long queue (a cold home screen) is not waited out: the title
        // stays without a rating for now and is asked on a later request.
        let _slot = match tokio::time::timeout(WIKIDATA_QUEUE_WAIT, self.slot.acquire()).await {
            Ok(Ok(slot)) => slot,
            _ => return Err(WikidataFailed),
        };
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
        match self.query(&imdb).await {
            Ok(fsk) => Ok(fsk),
            Err(pause) => {
                *locked(&self.paused_until) = Some(Instant::now() + pause);
                Err(WikidataFailed)
            }
        }
    }

    /// One query; an error is the time to pause.
    async fn query(&self, imdb: &str) -> Result<Option<u8>, Duration> {
        let sparql = format!(
            "SELECT ?rating ?ratingLabel WHERE {{ ?item wdt:P345 \"{imdb}\" . \
             ?item wdt:P1981 ?rating . \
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
                WIKIDATA_PAUSE
            })?;
        let status = resp.status();
        if !status.is_success() {
            tracing::warn!(%status, "Wikidata-Abfrage fehlgeschlagen");
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or_default();
            return Err(retry_after.clamp(WIKIDATA_PAUSE, WIKIDATA_MAX_PAUSE));
        }
        let body: Value = resp.json().await.map_err(|e| {
            tracing::warn!(error = %e.without_url(), "Wikidata-Antwort nicht lesbar");
            WIKIDATA_PAUSE
        })?;
        let bindings = body
            .get("results")
            .and_then(|r| r.get("bindings"))
            .and_then(Value::as_array)
            .ok_or(WIKIDATA_PAUSE)?;
        let mut highest = None;
        for binding in bindings {
            let value = |name: &str| binding.get(name)?.get("value")?.as_str();
            // Unknown rating among them: not guessed from the others.
            let fsk = value("rating")
                .and_then(fsk_from_item)
                .or_else(|| value("ratingLabel").and_then(fsk_from_label))
                .map(Some);
            let Some(fsk) = fsk else {
                return Ok(None);
            };
            highest = highest.max(fsk);
        }
        Ok(highest)
    }
}

/// The FSK value of a Wikidata rating item by its address
/// (`http://www.wikidata.org/entity/Q20644796`) or id.
pub fn fsk_from_item(item: &str) -> Option<u8> {
    let id = item.rsplit('/').next()?;
    FSK_ITEMS
        .iter()
        .find(|(q, _)| *q == id)
        .map(|(_, fsk)| *fsk)
}

/// The FSK value of a Wikidata rating item by its label (`FSK 12`,
/// `FSK ab 16`, `Freigegeben ab 6 Jahren`, `keine Jugendfreigabe`,
/// `ohne Altersbeschränkung`); others (`Infoprogramm`) are none. Several
/// ages in one label: the highest.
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
        .filter(|fsk| FSK_VALUES.contains(fsk))
        .max()
}
