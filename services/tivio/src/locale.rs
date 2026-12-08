//! The server's country and content language ("Land und Sprache", Root's
//! page Integrationen → Einstellungen), stored in `tivio.tivio_settings`
//! ([`tivio_settings::COUNTRY`], [`tivio_settings::CONTENT_LANGUAGE`]).
//!
//! Without a stored value (every server before the setting existed) the
//! country is `DE` and the language `de-DE`: such a server asks TMDB exactly
//! what it asked before. The country is TMDB's region (cinema lists,
//! streaming providers) and decides the release status (the country, then
//! the USA, then any, [`release_countries`]); the language is the TMDB
//! language where a fixed `de-DE` was used before (an app that sends its own
//! language keeps it, and Root's TMDB language standard still comes first,
//! see [`crate::tmdb_discover::central_language`]).
//!
//! Both values are read once and kept for [`TTL`]; saving them on the page
//! drops the copy at once ([`forget`]). The choice lists of the page come
//! from TMDB (`configuration/countries`, `configuration/primary_translations`,
//! cached for a day) and fall back to a short fixed list while TMDB cannot
//! be asked ([`choices`]; a code TMDB's list would hold is then accepted
//! when it is well formed).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::AppState;
use crate::i18n::Lang;
use crate::tivio_settings::{self, CONTENT_LANGUAGE, COUNTRY};
use crate::tmdb::{Lane, TtlCache};
use crate::tmdb_discover::{self as discover, TmdbError};

/// The country without a stored setting.
pub const DEFAULT_COUNTRY: &str = "DE";
/// The content language without a stored setting.
pub const DEFAULT_LANGUAGE: &str = "de-DE";
/// How long the stored values are reused (saving drops them at once).
const TTL: Duration = Duration::from_secs(60);
/// How long TMDB's choice lists are reused.
const CHOICES_TTL: Duration = Duration::from_secs(24 * 3600);
/// How long TMDB is not asked again for the choice lists after a failure.
const CHOICES_FAILURE_TTL: Duration = Duration::from_secs(120);
/// Longest wait of the page for TMDB's choice lists.
const CHOICES_WAIT: Duration = Duration::from_secs(3);

/// The server's country and content language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locale {
    /// ISO 3166-1, two upper-case letters (`DE`).
    pub country: String,
    /// TMDB's `xx-XX` (`de-DE`).
    pub language: String,
}

impl Default for Locale {
    fn default() -> Self {
        Locale {
            country: DEFAULT_COUNTRY.to_owned(),
            language: DEFAULT_LANGUAGE.to_owned(),
        }
    }
}

struct Cached {
    until: Instant,
    locale: Locale,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
/// Bumped by [`forget`]: a read that began before stores nothing.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Bumped by every read of [`current`] that failed (see [`read_failures`]).
static READ_FAILURES: AtomicU64 = AtomicU64::new(0);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The stored country and language (each its default when missing or not
/// valid; both defaults when the database cannot be read: logged, not kept,
/// and counted in [`read_failures`], so a catalog list built meanwhile with
/// the defaults is not stored).
pub async fn current(state: &AppState) -> Locale {
    let now = Instant::now();
    if let Some(cached) = locked(&CACHE).as_ref().filter(|c| c.until > now) {
        return cached.locale.clone();
    }
    let generation = GENERATION.load(Ordering::SeqCst);
    let Ok(locale) = read(state).await else {
        READ_FAILURES.fetch_add(1, Ordering::SeqCst);
        return Locale::default();
    };
    let mut cache = locked(&CACHE);
    if GENERATION.load(Ordering::SeqCst) == generation {
        *cache = Some(Cached {
            until: now + TTL,
            locale: locale.clone(),
        });
    }
    locale
}

/// The stored country and language as [`current`] gives them, read now
/// (not kept); both defaults when the database cannot be read (logged).
pub async fn stored(state: &AppState) -> Locale {
    read(state).await.unwrap_or_default()
}

async fn read(state: &AppState) -> Result<Locale, ()> {
    let rows = match tivio_settings::texts(&state.db, &[COUNTRY, CONTENT_LANGUAGE]).await {
        Ok(rows) => rows,
        Err(_) => {
            tracing::warn!(error = "database", "Land und Sprache nicht lesbar");
            return Err(());
        }
    };
    let mut locale = Locale::default();
    for (name, value) in rows {
        if name == COUNTRY && valid_country(&value) {
            locale.country = value;
        } else if name == CONTENT_LANGUAGE && valid_language(&value) {
            locale.language = value;
        }
    }
    Ok(locale)
}

/// How many reads of [`current`] failed so far: a work that used the
/// country or language and sees this number change meanwhile may have used
/// the defaults instead of the stored values (the catalog lists are then
/// not kept).
pub fn read_failures() -> u64 {
    READ_FAILURES.load(Ordering::SeqCst)
}

/// The server's country (`DE` by default).
pub async fn country(state: &AppState) -> String {
    current(state).await.country
}

/// The server's content language (`de-DE` by default).
pub async fn content_language(state: &AppState) -> String {
    current(state).await.language
}

/// Drops the kept values: called after Root saved them (and by tests that
/// write them directly).
pub fn forget() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    *locked(&CACHE) = None;
}

/// Two upper-case ASCII letters.
pub fn valid_country(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())
}

/// `xx-XX`: two lower-case letters, `-`, two upper-case letters.
pub fn valid_language(code: &str) -> bool {
    let b = code.as_bytes();
    b.len() == 5
        && b[..2].iter().all(u8::is_ascii_lowercase)
        && b[2] == b'-'
        && b[3..].iter().all(u8::is_ascii_uppercase)
}

/// The countries whose release dates decide a movie's release status, in
/// this order (then any country): `country`, then the USA (once).
pub fn release_countries(country: &str) -> Vec<&str> {
    if country == "US" {
        vec!["US"]
    } else {
        vec![country, "US"]
    }
}

// --- Choice lists ------------------------------------------------------------------

/// What Root can choose: countries (code, name) and languages (code,
/// label), each sorted by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    pub countries: Vec<(String, String)>,
    pub languages: Vec<(String, String)>,
    /// From TMDB (else the fixed list).
    pub from_tmdb: bool,
}

impl Choices {
    pub fn has_country(&self, code: &str) -> bool {
        self.countries.iter().any(|(c, _)| c == code)
    }

    pub fn has_language(&self, code: &str) -> bool {
        self.languages.iter().any(|(c, _)| c == code)
    }
}

/// Country names of the fixed list: code, German, English.
const FALLBACK_COUNTRIES: &[(&str, &str, &str)] = &[
    ("DE", "Deutschland", "Germany"),
    ("AT", "Österreich", "Austria"),
    ("CH", "Schweiz", "Switzerland"),
    ("US", "Vereinigte Staaten", "United States"),
    ("GB", "Vereinigtes Königreich", "United Kingdom"),
    ("FR", "Frankreich", "France"),
    ("ES", "Spanien", "Spain"),
    ("IT", "Italien", "Italy"),
    ("NL", "Niederlande", "Netherlands"),
];

const FALLBACK_LANGUAGES: &[&str] = &[
    "de-DE", "de-AT", "de-CH", "en-US", "en-GB", "fr-FR", "es-ES", "it-IT", "nl-NL",
];

static CHOICES: Mutex<Option<TtlCache<Lang, Choices>>> = Mutex::new(None);
static CHOICE_FAILURES: Mutex<Option<TtlCache<Lang, ()>>> = Mutex::new(None);

/// The fixed lists, named in `ui`.
pub fn fallback_choices(ui: Lang) -> Choices {
    let countries: Vec<(String, String)> = FALLBACK_COUNTRIES
        .iter()
        .map(|(code, de, en)| {
            let name = match ui {
                Lang::De => de,
                Lang::En => en,
            };
            ((*code).to_owned(), (*name).to_owned())
        })
        .collect();
    let languages = FALLBACK_LANGUAGES.iter().map(|c| (*c).to_owned()).collect();
    build(countries, languages, false)
}

/// Sorts the countries and labels the languages ("Deutsch (Österreich) –
/// de-AT"; the code alone for a language without a known name).
fn build(mut countries: Vec<(String, String)>, codes: Vec<String>, from_tmdb: bool) -> Choices {
    countries.sort_by_cached_key(|(code, name)| (fold(name), code.clone()));
    let mut languages: Vec<(String, String)> = codes
        .into_iter()
        .map(|code| {
            let (base, region) = code.split_at(2);
            let name = crate::subtitles::LANGUAGES
                .iter()
                .find(|(iso, _, _)| *iso == base)
                .map(|(_, name, _)| *name);
            let country = countries
                .iter()
                .find(|(c, _)| *c == region[1..])
                .map(|(_, n)| n.as_str());
            let label = match (name, country) {
                (Some(name), Some(country)) => format!("{name} ({country}) – {code}"),
                (Some(name), None) => format!("{name} – {code}"),
                _ => code.clone(),
            };
            (code, label)
        })
        .collect();
    languages.sort_by_cached_key(|(code, label)| (fold(label), code.clone()));
    languages.dedup_by(|a, b| a.0 == b.0);
    Choices {
        countries,
        languages,
        from_tmdb,
    }
}

/// A sort key that puts umlauts next to their letters.
fn fold(text: &str) -> String {
    text.to_lowercase()
        .replace('ä', "a")
        .replace('ö', "o")
        .replace('ü', "u")
        .replace('ß', "ss")
}

/// The choice lists, named in `ui`: TMDB's (cached for a day), else the
/// fixed ones (without a key, while TMDB fails or does not answer within
/// [`CHOICES_WAIT`]; after any failure TMDB is not asked again for
/// [`CHOICES_FAILURE_TTL`]).
pub async fn choices(state: &AppState, ui: Lang) -> Choices {
    let now = Instant::now();
    if let Some(hit) = locked(&CHOICES).as_mut().and_then(|c| c.get(&ui, now)) {
        return hit;
    }
    if locked(&CHOICE_FAILURES)
        .as_mut()
        .and_then(|c| c.get(&ui, now))
        .is_some()
    {
        return fallback_choices(ui);
    }
    let fetched = match tokio::time::timeout(CHOICES_WAIT, fetch_choices(state, ui)).await {
        Ok(result) => result,
        Err(_) => Err(TmdbError::Unreachable),
    };
    match fetched {
        Ok(choices) => {
            locked(&CHOICES)
                .get_or_insert_with(|| TtlCache::new(4))
                .insert(ui, choices.clone(), CHOICES_TTL, Instant::now());
            choices
        }
        Err(_) => {
            // Any failure (also no key or a refused key): the page does not
            // wait for TMDB again meanwhile.
            locked(&CHOICE_FAILURES)
                .get_or_insert_with(|| TtlCache::new(4))
                .insert(ui, (), CHOICES_FAILURE_TTL, Instant::now());
            fallback_choices(ui)
        }
    }
}

/// Forgets the cached choice lists and failures. For tests (the caches
/// are process-wide).
#[doc(hidden)]
pub fn forget_choices() {
    *locked(&CHOICES) = None;
    *locked(&CHOICE_FAILURES) = None;
}

async fn fetch_choices(state: &AppState, ui: Lang) -> Result<Choices, TmdbError> {
    #[derive(Deserialize)]
    struct RawCountry {
        iso_3166_1: String,
        #[serde(default)]
        english_name: Option<String>,
        #[serde(default)]
        native_name: Option<String>,
    }
    let key = discover::api_key(state).await?;
    let language = match ui {
        Lang::De => "de-DE",
        Lang::En => "en-US",
    };
    let countries: Vec<RawCountry> = state
        .tmdb
        .get_json_in(
            Lane::Interactive,
            &["3", "configuration", "countries"],
            &[("language", language)],
            &key,
        )
        .await?
        .ok_or(TmdbError::NotFound)?;
    let languages: Vec<String> = state
        .tmdb
        .get_json_in(
            Lane::Interactive,
            &["3", "configuration", "primary_translations"],
            &[],
            &key,
        )
        .await?
        .ok_or(TmdbError::NotFound)?;
    let countries: Vec<(String, String)> = countries
        .into_iter()
        .filter(|c| valid_country(&c.iso_3166_1))
        .map(|c| {
            let name = [c.native_name, c.english_name]
                .into_iter()
                .flatten()
                .map(|n| n.trim().chars().take(100).collect::<String>())
                .find(|n| !n.is_empty())
                .unwrap_or_else(|| c.iso_3166_1.clone());
            (c.iso_3166_1, name)
        })
        .collect();
    let languages: Vec<String> = languages
        .into_iter()
        .filter(|l| valid_language(l))
        .collect();
    if countries.is_empty() || languages.is_empty() {
        return Err(TmdbError::NotFound);
    }
    Ok(build(countries, languages, true))
}
