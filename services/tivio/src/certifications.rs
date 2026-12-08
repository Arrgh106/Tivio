//! The age-rating systems of the countries ("Altersfreigabe nach Land"):
//! the certifications of a country in their order, lowest first, as TMDB
//! lists them (`/3/certification/movie/list`, `/3/certification/tv/list`).
//!
//! Germany's system is built in ([`fsk_ladder`], FSK 0, 6, 12, 16, 18, the
//! same as TMDB's list), so a German server compares ratings exactly as
//! before and never depends on TMDB's list. Every other country's ladder
//! comes from TMDB: one request per kind for all countries, kept for
//! [`FRESH_FOR`]; while TMDB fails, the last list TMDB gave is used however
//! old it is, and a failure is not asked again for [`FAILURE_PAUSE`].
//! Without any list a title cannot be compared: an age filter then hides it
//! (child protection, never let through).
//!
//! TMDB's lists also hold entries that are no rating at all ("NR", "Not
//! Rated", "Unrated", "Exempt", empty ones; some with order 0, below every
//! real rating). They are never on a ladder ([`is_placeholder`]): a limit
//! cannot be one, and a title rated only with them counts as not rated (an
//! age filter hides it). The placeholders a country's list held are kept
//! ([`no_ratings`]), so a title's rating is recognised as one even where
//! only the meaning tells (e.g. the British "E", exempt).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::AppState;
use crate::home_source::FSK_VALUES;
use crate::tmdb::Lane;
use crate::tmdb_discover::{self as discover, Kind, TmdbError};

/// How long TMDB's lists are used without asking again.
pub const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long a failed list is not asked again.
pub const FAILURE_PAUSE: Duration = Duration::from_secs(60);
/// Longest certification kept (TMDB's are a few characters).
pub const MAX_CERTIFICATION_CHARS: usize = 20;
/// Most certifications kept per country.
const MAX_PER_COUNTRY: usize = 30;
/// Longest meaning kept.
const MAX_MEANING_CHARS: usize = 500;
/// The country whose system is built in.
pub const GERMANY: &str = "DE";

/// One certification of a country's system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cert {
    /// As TMDB writes it (`PG-13`, `12`).
    pub certification: String,
    /// TMDB's explanation (English), may be empty.
    pub meaning: String,
    /// Position in the system: a higher order is for older viewers.
    pub order: u32,
}

/// The certifications of every country, lowest first, and the
/// placeholders (no rating) each country's list held.
#[derive(Default)]
struct Ladders {
    ladders: BTreeMap<String, Vec<Cert>>,
    placeholders: BTreeMap<String, Vec<String>>,
}

struct Known {
    fetched: Instant,
    ladders: Arc<Ladders>,
}

/// The last lists TMDB gave, per kind (kept however old while TMDB fails).
static KNOWN: Mutex<Option<HashMap<Kind, Known>>> = Mutex::new(None);
/// Until when a failed kind is not asked again.
static FAILED: Mutex<Option<HashMap<Kind, Instant>>> = Mutex::new(None);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Germany's system (FSK), the same for movies and series.
pub fn fsk_ladder() -> Vec<Cert> {
    let meanings = [
        "ohne Altersbeschränkung",
        "ab 6 Jahren",
        "ab 12 Jahren",
        "ab 16 Jahren",
        "keine Jugendfreigabe",
    ];
    FSK_VALUES
        .iter()
        .zip(meanings)
        .zip(1u32..)
        .map(|((fsk, meaning), order)| Cert {
            certification: fsk.to_string(),
            meaning: meaning.to_owned(),
            order,
        })
        .collect()
}

/// The certifications of `country` for `kind`, lowest first: Germany's
/// built-in system, else TMDB's (fresh for [`FRESH_FOR`], else the last one
/// TMDB gave while it fails). `NotFound`: TMDB lists no system for the
/// country; another error: no list is known.
pub async fn ladder(state: &AppState, kind: Kind, country: &str) -> Result<Vec<Cert>, TmdbError> {
    if country == GERMANY {
        return Ok(fsk_ladder());
    }
    let ladders = ladders(state, kind).await?;
    ladders
        .ladders
        .get(country)
        .filter(|l| !l.is_empty())
        .cloned()
        .ok_or(TmdbError::NotFound)
}

/// The certifications of `country`'s list for `kind` that are no rating
/// (see [`is_placeholder`]); none in Germany. Errors as [`ladder`].
pub async fn no_ratings(
    state: &AppState,
    kind: Kind,
    country: &str,
) -> Result<Vec<String>, TmdbError> {
    if country == GERMANY {
        return Ok(Vec::new());
    }
    let ladders = ladders(state, kind).await?;
    Ok(ladders
        .placeholders
        .get(country)
        .cloned()
        .unwrap_or_default())
}

/// Whether a list entry is no rating: by its name (empty, `NR`, `N/A`,
/// `Unrated`, `Not Rated`, `UR`, `Exempt`, `TBC`, `RP`, ..., case, blanks,
/// dots and dashes ignored) or by TMDB's meaning ("not rated", "unrated",
/// "no rating", "exempt", "not yet rated", "rating pending", ...).
pub fn is_placeholder(certification: &str, meaning: &str) -> bool {
    const NAMES: [&str; 14] = [
        "",
        "nr",
        "tvnr",
        "na",
        "nonrated",
        "notrated",
        "unrated",
        "ur",
        "exempt",
        "tbc",
        "tba",
        "rp",
        "ratingpending",
        "pending",
    ];
    const MEANINGS: [&str; 9] = [
        "not rated",
        "unrated",
        "no rating",
        "not yet rated",
        "not been rated",
        "exempt",
        "rating pending",
        "pending classification",
        "not classified",
    ];
    let name: String = certification
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let meaning = meaning.to_lowercase();
    NAMES.contains(&name.as_str()) || MEANINGS.iter().any(|m| meaning.contains(m))
}

async fn ladders(state: &AppState, kind: Kind) -> Result<Arc<Ladders>, TmdbError> {
    if let Some(known) = cached(kind, Instant::now()) {
        return known;
    }
    let _flight = crate::flight::single_flight(format!("certifications:{kind:?}")).await;
    // The request this one waited for may have answered meanwhile.
    if let Some(known) = cached(kind, Instant::now()) {
        return known;
    }
    match fetch(state, kind).await {
        Ok(ladders) => {
            let ladders = Arc::new(ladders);
            locked(&KNOWN).get_or_insert_with(HashMap::new).insert(
                kind,
                Known {
                    fetched: Instant::now(),
                    ladders: ladders.clone(),
                },
            );
            if let Some(failed) = locked(&FAILED).as_mut() {
                failed.remove(&kind);
            }
            Ok(ladders)
        }
        Err(e) => {
            tracing::warn!(error = %e, kind = kind.as_stremio(), "Freigabestufen nicht abrufbar");
            locked(&FAILED)
                .get_or_insert_with(HashMap::new)
                .insert(kind, Instant::now() + FAILURE_PAUSE);
            last_good(kind).ok_or(e)
        }
    }
}

/// The fresh list; while a failure is remembered the last one (or the
/// failure); `None`: ask TMDB.
fn cached(kind: Kind, now: Instant) -> Option<Result<Arc<Ladders>, TmdbError>> {
    let fresh = locked(&KNOWN)
        .as_ref()
        .and_then(|k| k.get(&kind))
        .filter(|k| now.saturating_duration_since(k.fetched) < FRESH_FOR)
        .map(|k| k.ladders.clone());
    if let Some(fresh) = fresh {
        return Some(Ok(fresh));
    }
    let paused = locked(&FAILED)
        .as_ref()
        .and_then(|f| f.get(&kind))
        .is_some_and(|until| now < *until);
    paused.then(|| last_good(kind).ok_or(TmdbError::Unreachable))
}

fn last_good(kind: Kind) -> Option<Arc<Ladders>> {
    locked(&KNOWN)
        .as_ref()
        .and_then(|k| k.get(&kind))
        .map(|k| k.ladders.clone())
}

/// Forgets the lists and failures. For tests (the cache is process-wide).
#[doc(hidden)]
pub fn forget() {
    *locked(&KNOWN) = None;
    *locked(&FAILED) = None;
}

/// Makes the kept lists old (the last good ones stay) and forgets the
/// failures. For tests.
#[doc(hidden)]
pub fn expire() {
    if let Some(known) = locked(&KNOWN).as_mut() {
        for k in known.values_mut() {
            k.fetched = Instant::now()
                .checked_sub(FRESH_FOR + Duration::from_secs(1))
                .unwrap_or(k.fetched);
        }
    }
    *locked(&FAILED) = None;
}

async fn fetch(state: &AppState, kind: Kind) -> Result<Ladders, TmdbError> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Body {
        certifications: BTreeMap<String, Vec<RawCert>>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawCert {
        certification: Option<String>,
        meaning: Option<String>,
        order: Option<u32>,
    }
    let key = discover::api_key(state).await?;
    let body: Body = state
        .tmdb
        .get_json_in(
            Lane::Interactive,
            &["3", "certification", kind.tmdb_path(), "list"],
            &[],
            &key,
        )
        .await?
        // NotFound is kept for "no system of the country".
        .ok_or(TmdbError::Unreachable)?;
    let mut ladders = Ladders::default();
    for (country, raw) in body.certifications {
        if !crate::locale::valid_country(&country) {
            continue;
        }
        let mut certs: Vec<Cert> = Vec::new();
        let mut placeholders: Vec<String> = Vec::new();
        for c in raw {
            let certification = c.certification.unwrap_or_default().trim().to_owned();
            // No rating: never on the ladder (it would sort below the real
            // ones and let unrated titles through).
            if is_placeholder(&certification, c.meaning.as_deref().unwrap_or_default()) {
                if valid_certification(&certification) && !placeholders.contains(&certification) {
                    placeholders.push(certification);
                }
                continue;
            }
            let Some(order) = c.order else {
                continue;
            };
            if !valid_certification(&certification)
                || certs.iter().any(|k| k.certification == certification)
            {
                continue;
            }
            certs.push(Cert {
                certification,
                meaning: c
                    .meaning
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .take(MAX_MEANING_CHARS)
                    .collect(),
                order,
            });
        }
        // Stable: equal orders keep TMDB's order.
        certs.sort_by_key(|c| c.order);
        certs.truncate(MAX_PER_COUNTRY);
        if !placeholders.is_empty() {
            ladders.placeholders.insert(country.clone(), placeholders);
        }
        if !certs.is_empty() {
            ladders.ladders.insert(country, certs);
        }
    }
    if ladders.ladders.is_empty() {
        return Err(TmdbError::Unreachable);
    }
    Ok(ladders)
}

/// A certification as stored: 1 to [`MAX_CERTIFICATION_CHARS`] characters,
/// no surrounding blanks, no control characters.
pub fn valid_certification(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= MAX_CERTIFICATION_CHARS
        && !value.chars().any(char::is_control)
}

/// The order of `certification` in `ladder`.
pub fn order_of(ladder: &[Cert], certification: &str) -> Option<u32> {
    ladder
        .iter()
        .find(|c| c.certification == certification)
        .map(|c| c.order)
}

/// Whether a title rated `have` passes the limit `max` of the same
/// country's `ladder`: `None` when either is not on the ladder (unknown:
/// an age filter hides the title).
pub fn allows(ladder: &[Cert], have: &str, max: &str) -> Option<bool> {
    Some(order_of(ladder, have)? <= order_of(ladder, max)?)
}

/// The highest of `certifications` on `ladder`; one not on the ladder
/// wins (it is unknown, so the title cannot pass any limit). `None` when
/// empty.
pub fn highest<'a>(ladder: &[Cert], certifications: &'a [String]) -> Option<&'a str> {
    let mut best: Option<(&str, u32)> = None;
    for c in certifications {
        let Some(order) = order_of(ladder, c) else {
            return Some(c);
        };
        if best.is_none_or(|(_, o)| order > o) {
            best = Some((c, order));
        }
    }
    best.map(|(c, _)| c)
}

/// How a certification of `country` is shown: `FSK 12` in Germany, else as
/// TMDB writes it.
pub fn label(country: &str, certification: &str) -> String {
    if country == GERMANY {
        format!("FSK {certification}")
    } else {
        certification.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us() -> Vec<Cert> {
        ["G", "PG", "PG-13", "R", "NC-17"]
            .iter()
            .zip(1u32..)
            .map(|(c, order)| Cert {
                certification: (*c).to_owned(),
                meaning: String::new(),
                order,
            })
            .collect()
    }

    #[test]
    fn fsk_ladder_in_order() {
        let fsk = fsk_ladder();
        let names: Vec<&str> = fsk.iter().map(|c| c.certification.as_str()).collect();
        assert_eq!(names, ["0", "6", "12", "16", "18"]);
        assert_eq!(allows(&fsk, "12", "12"), Some(true));
        assert_eq!(allows(&fsk, "16", "12"), Some(false));
        assert_eq!(allows(&fsk, "FSK 12", "12"), None);
    }

    #[test]
    fn highest_and_unknown() {
        let us = us();
        let certs = vec!["PG".to_owned(), "R".to_owned(), "G".to_owned()];
        assert_eq!(highest(&us, &certs), Some("R"));
        let odd = vec!["PG".to_owned(), "Unrated".to_owned()];
        assert_eq!(highest(&us, &odd), Some("Unrated"));
        assert_eq!(highest(&us, &[]), None);
        assert_eq!(allows(&us, "PG-13", "R"), Some(true));
        assert_eq!(allows(&us, "Unrated", "R"), None);
        assert_eq!(allows(&us, "PG", "TV-14"), None);
    }

    #[test]
    fn placeholders_are_no_rating() {
        for (c, m) in [
            ("NR", ""),
            ("nr", "No rating information."),
            ("Unrated", ""),
            ("Not Rated", ""),
            ("N/A", ""),
            ("UR", ""),
            ("", ""),
            ("Exempt", ""),
            ("E", "Exempt from classification."),
            ("TV-NR", ""),
            ("X", "This title has not been rated."),
        ] {
            assert!(is_placeholder(c, m), "{c:?} {m:?}");
        }
        for (c, m) in [
            ("G", "All ages admitted."),
            (
                "PG-13",
                "Some material may be inappropriate for children under 13.",
            ),
            ("U", "Universal: suitable for all."),
            ("0", "No age restriction."),
            (
                "TV-Y",
                "This program is designed to be appropriate for all children.",
            ),
            ("E", "Everyone"),
        ] {
            assert!(!is_placeholder(c, m), "{c:?} {m:?}");
        }
    }

    #[test]
    fn certification_format() {
        for good in ["G", "PG-13", "12", "Tous publics"] {
            assert!(valid_certification(good), "{good}");
        }
        for bad in ["", " 12", "12 ", "a\nb", "123456789012345678901"] {
            assert!(!valid_certification(bad), "{bad:?}");
        }
        assert_eq!(label("DE", "12"), "FSK 12");
        assert_eq!(label("US", "PG-13"), "PG-13");
    }
}
