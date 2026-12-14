//! Matching film list entries to the movies and episodes Tivio knows by ID.
//!
//! A wrong match is worse than none, so every ambiguity yields an empty list.

use std::collections::HashSet;

use super::facts::{EpisodeFacts, MovieFacts};
use super::filmliste::{Entry, Variant};
use super::index::MediathekIndex;
use super::normalize::{is_generic_episode, key};

/// Largest relative deviation of an entry's duration from TMDB's runtime.
const RUNTIME_TOLERANCE: f64 = 0.12;
/// Largest difference in years that still counts as the same production.
const YEAR_TOLERANCE: u16 = 1;

/// The non-empty normalized keys of `titles`, without duplicates.
fn keys(titles: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in titles.iter().map(|t| key(t)) {
        if !k.is_empty() && !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

fn years_close(a: u16, b: u16) -> bool {
    a.abs_diff(b) <= YEAR_TOLERANCE
}

/// Words that make a topic one of films (`Spielfilm`, `Filme in der ARD`,
/// `Fernsehfilme`, `Kino`), unless a word of [`SERIES_WORDS`] is there too.
const FILM_TOPIC_WORDS: &[&str] = &[
    "film",
    "filme",
    "spielfilm",
    "spielfilme",
    "fernsehfilm",
    "fernsehfilme",
    "kinofilm",
    "kinofilme",
    "kino",
];
const SERIES_WORDS: &[&str] = &["serie", "serien", "reihe"];

/// Whether an entry may be a movie without comparing years (the entry or
/// TMDB has none): its topic is no series.
/// That is a topic of films ([`FILM_TOPIC_WORDS`]), a topic named like the
/// entry, or a topic holding no other title in the index. A series lists
/// its episodes under its own name with bare titles (topic `Tatort`, title
/// `Alles kommt zurück`), so such an entry is never taken for a movie of
/// that title. Where both have a year, the years (and runtime) decide.
fn may_be_movie(idx: &MediathekIndex, e: &Entry) -> bool {
    let words: Vec<&str> = e.key_topic.split(' ').collect();
    let film_topic = words.iter().any(|w| FILM_TOPIC_WORDS.contains(w))
        && !words.iter().any(|w| SERIES_WORDS.contains(w));
    film_topic
        || e.key_topic == e.key_title
        || !idx
            .by_topic(&e.key_topic)
            .any(|other| other.key_episode != e.key_episode)
}

/// Normal first, then the other cuts in a fixed order; one entry per URL.
fn finish(mut found: Vec<Entry>) -> Vec<Entry> {
    let rank = |v: Variant| match v {
        Variant::Normal => 0,
        Variant::AudioDescription => 1,
        Variant::PlainLanguage => 2,
        Variant::SignLanguage => 3,
        Variant::Original => 4,
    };
    found.sort_by_key(|e| rank(e.variant));
    let mut seen = HashSet::new();
    found.retain(|e| seen.insert(e.url.clone()));
    found
}

/// The entries that are this movie, or none if unsure. `title_unique` says no
/// other movie of the library carries one of its titles, which is what allows
/// a match without comparing years, and only for entries whose topic is no
/// series ([`may_be_movie`]).
pub fn match_movie(idx: &MediathekIndex, f: &MovieFacts, title_unique: bool) -> Vec<Entry> {
    let Some(runtime) = f.runtime_min.map(|m| f64::from(m) * 60.0) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for title in keys(&f.titles) {
        for e in idx.by_title(&title) {
            let runtime_ok =
                (f64::from(e.duration_secs) - runtime).abs() <= runtime * RUNTIME_TOLERANCE;
            let year_ok = match (e.year, f.year) {
                (Some(ey), Some(fy)) => years_close(ey, fy),
                (None, _) | (Some(_), None) => title_unique && may_be_movie(idx, &e),
            };
            if runtime_ok && year_ok {
                found.push(e);
            }
        }
    }
    // Remakes: the survivors name years that cannot be one production.
    let years: Vec<u16> = found.iter().filter_map(|e| e.year).collect();
    if let (Some(min), Some(max)) = (years.iter().min(), years.iter().max())
        && !years_close(*min, *max)
    {
        return Vec::new();
    }
    finish(found)
}

/// The entries that are this episode, or none if unsure. Never matches on the
/// broadcast date alone, nor on a name that only counts (`Folge 1`, see
/// [`is_generic_episode`]): neither as the episode's name nor as an entry's.
pub fn match_episode(idx: &MediathekIndex, f: &EpisodeFacts) -> Vec<Entry> {
    let mut episodes = keys(&f.episode_titles);
    episodes.retain(|k| !is_generic_episode(k));
    if episodes.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for series in keys(&f.series_titles) {
        for e in idx.by_topic(&series) {
            if is_generic_episode(&e.key_episode) {
                continue;
            }
            let year_ok = match e.year {
                Some(ey) if !f.years.is_empty() => f.years.iter().any(|&fy| years_close(ey, fy)),
                _ => true,
            };
            if year_ok && episodes.contains(&e.key_episode) {
                found.push(e);
            }
        }
    }
    let distinct: HashSet<&str> = found.iter().map(|e| e.key_episode.as_str()).collect();
    if distinct.len() > 1 {
        return Vec::new();
    }
    finish(found)
}
