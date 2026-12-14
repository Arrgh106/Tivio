//! Normalised search keys for titles and the suffixes the film list appends to
//! them (`- Spielfilm, USA 2002`, `(2014)`, `(Audiodeskription)`).

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use super::filmliste::variant_of;

/// Words that open a `- <Genre>, <Country> <Year>` title suffix or a
/// description (`Fernsehfilm Deutschland 2014`), lower case.
const GENRES: &[&str] = &[
    "spielfilm",
    "fernsehfilm",
    "kinofilm",
    "dokumentarfilm",
    "film",
    "komödie",
    "krimi",
    "drama",
    "thriller",
];

/// Lower case, accents folded (`é` to `e`, `ä` to `a`, `ß` to `ss`),
/// punctuation and dashes to one space, runs of spaces collapsed. Articles
/// stay. `key("Amélie") == key("Amelie")`.
pub fn key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = true;
    for c in s.to_lowercase().chars() {
        if c == 'ß' {
            out.push_str("ss");
            gap = false;
            continue;
        }
        for c in std::iter::once(c).nfkd().filter(|c| !is_combining_mark(*c)) {
            if c.is_alphanumeric() {
                out.push(c);
                gap = false;
            } else if !gap {
                out.push(' ');
                gap = true;
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Words that make an episode name a mere number (`Folge 1`, `Episode 3`,
/// `Teil 2`, `Part 2`).
const NUMBER_WORDS: &[&str] = &["folge", "episode", "teil", "part"];

/// Whether the normalised episode name `key` (see [`key`]) only counts
/// (`folge 1`, `folge1`, `episode 3`, `teil 2`, `part 2`, `4`): such names
/// recur in every season and series, so they never identify an episode.
pub fn is_generic_episode(key: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(key) {
        return true;
    }
    NUMBER_WORDS.iter().any(|w| {
        key.strip_prefix(w)
            .is_some_and(|rest| digits(rest.strip_prefix(' ').unwrap_or(rest)))
    })
}

/// The title without what the film list appends: the cut version
/// (`(Audiodeskription)`, `(klare Sprache)`, ...), `- Spielfilm, <Land> <Jahr>`
/// and `(<Jahr>)`. A dash inside the title stays.
pub fn strip_suffixes(title: &str) -> String {
    let (_, mut t) = variant_of(title);
    while let Some((rest, _)) = split_genre_suffix(&t).or_else(|| split_year_paren(&t)) {
        t = rest.to_owned();
    }
    t
}

/// Whether `word` (case ignored, a trailing comma allowed) names a genre.
pub(crate) fn is_genre(word: &str) -> bool {
    let w = word.trim_end_matches(',').to_lowercase();
    GENRES.contains(&w.as_str())
}

/// Splits a trailing ` - <Genre>, <Country> <Year>`; returns the title before
/// it and the year.
pub(crate) fn split_genre_suffix(title: &str) -> Option<(&str, u16)> {
    let title = title.trim_end();
    let at = title.rfind(" - ")?;
    let tail = &title[at + 3..];
    let mut words = tail.split_whitespace();
    let first = words.next()?;
    if !first.ends_with(',') || !is_genre(first) {
        return None;
    }
    let year = parse_year(words.next_back()?)?;
    Some((title[..at].trim_end(), year))
}

/// Splits a trailing ` (<Year>)`; returns the title before it and the year.
pub(crate) fn split_year_paren(title: &str) -> Option<(&str, u16)> {
    let title = title.trim_end();
    let inner = title.strip_suffix(')')?;
    let open = inner.rfind('(')?;
    let year = parse_year(&inner[open + 1..])?;
    let rest = title[..open].trim_end();
    (!rest.is_empty()).then_some((rest, year))
}

/// A four digit year from 1800 to 2199; anything else (episode numbers like
/// `4433`) is not one.
pub(crate) fn parse_year(s: &str) -> Option<u16> {
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|y| (1800..=2199).contains(y))
}
