//! Source and filters of a home-screen row or collection row
//! (`source` and `filters` of `tivio.catalog_rows`, migration 38, and
//! `tivio.central_collection_rows`, migration 40; before it they were a
//! collection folder's).
//!
//! A [`Source`] is either a TMDB template with its parameters (as before:
//! a row's `template`/`params`, a folder's discover rule under the template
//! [`FOLDER_TEMPLATE`]) or a list kept elsewhere (MDBList, Trakt, TMDB), named
//! by the address Root pasted ([`parse_list_url`]). [`Filters`] narrow the
//! titles of either; the default (stored as `{}`) filters nothing, so stored
//! rows and folders behave exactly as before.
//!
//! This module only describes and checks; building the lists lives in
//! [`crate::catalog`] and [`crate::central_collections`].

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The template of a folder's TMDB source: its params are the folder's
/// discover rule.
pub const FOLDER_TEMPLATE: &str = "discover";

/// The German age ratings (FSK).
pub const FSK_VALUES: [u8; 5] = [0, 6, 12, 16, 18];

/// The highest age rating a row or folder shows: a certification of
/// `country`'s system ([`crate::certifications`]). A title passes only with
/// a known rating of the same country at most this high; a limit of
/// another country than the server's hides every title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaxRating {
    /// ISO 3166-1, two upper-case letters.
    pub country: String,
    /// As TMDB writes it (`12`, `PG-13`).
    pub certification: String,
}

impl MaxRating {
    pub fn new(country: &str, certification: &str) -> MaxRating {
        MaxRating {
            country: country.to_owned(),
            certification: certification.to_owned(),
        }
    }

    /// A German limit (FSK `fsk`).
    pub fn fsk(fsk: u8) -> MaxRating {
        MaxRating::new(crate::certifications::GERMANY, &fsk.to_string())
    }

    /// Whether the country's code and the certification are well formed
    /// (and a German one is an FSK value).
    pub fn is_valid(&self) -> bool {
        crate::locale::valid_country(&self.country)
            && crate::certifications::valid_certification(&self.certification)
            && (self.country != crate::certifications::GERMANY
                || self
                    .certification
                    .parse::<u8>()
                    .is_ok_and(|f| FSK_VALUES.contains(&f) && f.to_string() == self.certification))
    }
}

/// Earliest and latest year a filter accepts.
const YEAR_MIN: u16 = 1870;
const YEAR_MAX: u16 = 2100;
/// Most titles a row can be limited to (the longest row).
const LIMIT_MAX: u32 = 500;

/// Where the titles of a row or folder come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    /// A TMDB template (`trending`, `popular`, ..., `year`, `language`,
    /// `provider`, `genre`; [`FOLDER_TEMPLATE`] for a folder's rule) with its
    /// parameters (a JSON object; anything else is refused when read).
    Tmdb {
        template: String,
        #[serde(default = "empty_object", deserialize_with = "object")]
        params: Value,
    },
    /// A list kept at `provider`: `id` as [`parse_list_url`] gives it, `url`
    /// the address Root pasted, `name` the list's name at the provider.
    List {
        provider: ListProvider,
        id: String,
        url: String,
        #[serde(default)]
        name: String,
    },
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// A JSON object, nothing else.
fn object<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
    Map::<String, Value>::deserialize(deserializer).map(Value::Object)
}

impl Source {
    /// The TMDB source of a row's `template` and `params`.
    pub fn of_row(template: &str, params: &Value) -> Source {
        Source::Tmdb {
            template: template.to_owned(),
            params: params.clone(),
        }
    }

    /// The TMDB source of a folder's discover `rule`.
    pub fn of_folder(rule: &Value) -> Source {
        Source::Tmdb {
            template: FOLDER_TEMPLATE.to_owned(),
            params: rule.clone(),
        }
    }

    /// The source as stored in the `source` column.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).expect("a source is always JSON")
    }
}

/// The services whose lists a row can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListProvider {
    Mdblist,
    Trakt,
    Tmdb,
}

impl ListProvider {
    /// The name in the stored JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            ListProvider::Mdblist => "mdblist",
            ListProvider::Trakt => "trakt",
            ListProvider::Tmdb => "tmdb",
        }
    }
}

/// The provider and the list id of a list address:
///
/// - `mdblist.com/lists/<user>/<list>` → MDBList, `<user>/<list>`;
/// - `trakt.tv/users/<user>/lists/<list>` (also `app.trakt.tv`) → Trakt,
///   `<user>/<list>`;
/// - `themoviedb.org/list/<number>[-<name>]` → TMDB, `<number>`.
///
/// With or without `https://`/`http://` and `www.`; a trailing slash, query
/// and fragment are ignored. User and list names are letters, digits, `-`,
/// `_` and `.` (not only dots); a TMDB id loses its leading zeros and is not
/// 0. Anything else is `None`.
pub fn parse_list_url(url: &str) -> Option<(ListProvider, String)> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    // A scheme is what comes before `://` ahead of the first `/`, `?` or
    // `#` (a `://` further on belongs to the path or query).
    let head_end = url.find(['/', '?', '#']).unwrap_or(url.len());
    let with_scheme = match url.find("://") {
        Some(at) if at < head_end => {
            let scheme = url[..at].to_ascii_lowercase();
            if scheme != "https" && scheme != "http" {
                return None;
            }
            url.to_owned()
        }
        _ => format!("https://{url}"),
    };
    let parsed = url::Url::parse(&with_scheme).ok()?;
    if parsed.port().is_some() || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let mut segments: Vec<&str> = parsed.path_segments()?.collect();
    // A trailing slash leaves one empty segment.
    if segments.last() == Some(&"") {
        segments.pop();
    }
    let name_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && s.bytes().any(|b| b != b'.')
    };
    match (host, segments.as_slice()) {
        ("mdblist.com", ["lists", user, list]) if name_ok(user) && name_ok(list) => {
            Some((ListProvider::Mdblist, format!("{user}/{list}")))
        }
        ("trakt.tv" | "app.trakt.tv", ["users", user, "lists", list])
            if name_ok(user) && name_ok(list) =>
        {
            Some((ListProvider::Trakt, format!("{user}/{list}")))
        }
        ("themoviedb.org", ["list", id]) => {
            let number = id.split_once('-').map_or(*id, |(n, _)| n);
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let number = number.trim_start_matches('0');
            let valid = !number.is_empty() && number.len() <= 12;
            valid.then(|| (ListProvider::Tmdb, number.to_owned()))
        }
        _ => None,
    }
}

/// Which movies count by their release (movies only; series ignore it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStatus {
    /// No filter (also titles still to come).
    #[default]
    Any,
    /// Out digitally, on disc or on TV.
    Released,
    /// Released, or started in the cinema.
    ReleasedOrCinema,
    /// Started in the cinema, not yet out digitally, on disc or on TV.
    CinemaOnly,
}

/// The order of a row's titles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    /// The source's own order (TMDB's list order, the list's ranking).
    #[default]
    Source,
    Popularity,
    Rating,
    ReleaseDate,
}

/// The filters of a row or folder. The default filters nothing and is
/// stored as `{}` (fields at their default are left out). An unknown field
/// is an error, so a misspelled filter never reads as "no filter". The
/// former `max_fsk: n` (before migration 39) is read as the German limit
/// `max_rating: {"country": "DE", "certification": "n"}`; both at once are
/// refused.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(try_from = "StoredFilters")]
pub struct Filters {
    #[serde(skip_serializing_if = "is_default")]
    pub release: ReleaseStatus,
    /// Lowest TMDB rating (0-10). `f64`, so that 7.1 is stored as 7.1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_rating: Option<f64>,
    /// Fewest TMDB votes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_votes: Option<u32>,
    /// Release (first air) year, both ends inclusive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year_from: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year_to: Option<u16>,
    /// Original language (ISO 639-1, two lower-case letters).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// TMDB genre ids: at least one of `genres_in`, none of `genres_out`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres_in: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres_out: Vec<u32>,
    /// Highest age rating ([`MaxRating`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_rating: Option<MaxRating>,
    #[serde(skip_serializing_if = "is_default")]
    pub sort: Sort,
    #[serde(skip_serializing_if = "is_default")]
    pub hide_without_poster: bool,
    /// Most titles of the row (1-500).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// [`Filters`] as stored, also in the form before migration 39
/// (`max_fsk`).
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct StoredFilters {
    release: ReleaseStatus,
    min_rating: Option<f64>,
    min_votes: Option<u32>,
    year_from: Option<u16>,
    year_to: Option<u16>,
    language: Option<String>,
    genres_in: Vec<u32>,
    genres_out: Vec<u32>,
    max_rating: Option<MaxRating>,
    max_fsk: Option<u8>,
    sort: Sort,
    hide_without_poster: bool,
    limit: Option<u32>,
}

impl TryFrom<StoredFilters> for Filters {
    type Error = &'static str;

    fn try_from(s: StoredFilters) -> Result<Self, Self::Error> {
        let max_rating = match (s.max_rating, s.max_fsk) {
            (Some(_), Some(_)) => return Err("both max_rating and max_fsk"),
            (Some(max), None) => Some(max),
            (None, Some(fsk)) => Some(MaxRating::fsk(fsk)),
            (None, None) => None,
        };
        Ok(Filters {
            release: s.release,
            min_rating: s.min_rating,
            min_votes: s.min_votes,
            year_from: s.year_from,
            year_to: s.year_to,
            language: s.language,
            genres_in: s.genres_in,
            genres_out: s.genres_out,
            max_rating,
            sort: s.sort,
            hide_without_poster: s.hide_without_poster,
            limit: s.limit,
        })
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Why [`Filters::validate`] refuses filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FilterError {
    #[error("the year must lie between 1870 and 2100")]
    Year,
    #[error("the first year comes after the last one")]
    YearOrder,
    #[error("the rating must lie between 0 and 10")]
    Rating,
    #[error("the language must be two lower-case letters (ISO 639-1)")]
    Language,
    #[error("a genre is both wanted and excluded")]
    GenreBoth,
    /// Not a country code or certification, or a German one that is no
    /// FSK value (0, 6, 12, 16, 18).
    #[error("the age rating is not valid")]
    Fsk,
    #[error("the limit must lie between 1 and 500")]
    Limit,
}

impl Filters {
    /// Whether the filters filter nothing (stored as `{}`).
    pub fn is_empty(&self) -> bool {
        *self == Filters::default()
    }

    /// The filters as stored in the `filters` column.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).expect("filters are always JSON")
    }

    /// Checks the filters (the first problem found).
    pub fn validate(&self) -> Result<(), FilterError> {
        for year in [self.year_from, self.year_to].into_iter().flatten() {
            if !(YEAR_MIN..=YEAR_MAX).contains(&year) {
                return Err(FilterError::Year);
            }
        }
        if let (Some(from), Some(to)) = (self.year_from, self.year_to)
            && from > to
        {
            return Err(FilterError::YearOrder);
        }
        if let Some(rating) = self.min_rating
            && !(rating.is_finite() && (0.0..=10.0).contains(&rating))
        {
            return Err(FilterError::Rating);
        }
        if let Some(language) = &self.language
            && !(language.len() == 2 && language.bytes().all(|b| b.is_ascii_lowercase()))
        {
            return Err(FilterError::Language);
        }
        if self.genres_in.iter().any(|g| self.genres_out.contains(g)) {
            return Err(FilterError::GenreBoth);
        }
        if let Some(max) = &self.max_rating
            && !max.is_valid()
        {
            return Err(FilterError::Fsk);
        }
        if let Some(limit) = self.limit
            && !(1..=LIMIT_MAX).contains(&limit)
        {
            return Err(FilterError::Limit);
        }
        Ok(())
    }
}

/// The source stored in a `source` column, else (`NULL`, rows written
/// without one) `derived`.
pub fn stored_source(
    stored: Option<&Value>,
    derived: impl FnOnce() -> Source,
) -> Result<Source, serde_json::Error> {
    match stored {
        Some(value) if !value.is_null() => Source::deserialize(value),
        _ => Ok(derived()),
    }
}

/// The filters stored in a `filters` column.
pub fn stored_filters(stored: &Value) -> Result<Filters, serde_json::Error> {
    Filters::deserialize(stored)
}
