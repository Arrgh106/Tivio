//! Matching film list entries to the movies and episodes Tivio knows by ID.
//!
//! A wrong match is worse than none, so every ambiguity yields an empty list.

use std::collections::HashSet;

use super::facts::{EpisodeFacts, MovieFacts};
use super::filmliste::{Entry, Variant};
use super::index::MediathekIndex;
use super::normalize::{
    counter_numbers, entry_episode_candidates, episode_name_candidates, head_names_series,
    is_generic_episode, key, part_counter, strip_suffixes, topic_season,
};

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
///
/// A match is *strict* when the entry's topic is a series title and its
/// episode key one of the episode's names, as written; it needs nothing
/// more, unless TVDB lists another episode of that name
/// ([`EpisodeFacts::ambiguous_names`]): then only its numbers confirm it. Any other match (a topic with a suffix, `Tatort aus Österreich`, or
/// only a core name in common, `Eisner & Fellner - 63 - Dann sind wir Helden`
/// against `Dann sind wir Helden`) needs one confirmation (see [`relaxed`]).
/// The year is checked for both. Entries left that share no core name, or
/// that are different parts (`(1/2)`, `(2/2)`), make the match ambiguous:
/// nothing.
pub fn match_episode(idx: &MediathekIndex, f: &EpisodeFacts) -> Vec<Entry> {
    match_episode_explained(idx, f).0
}

/// [`match_episode`], and why it found nothing (`None` with entries), for the
/// log.
pub fn match_episode_explained(
    idx: &MediathekIndex,
    f: &EpisodeFacts,
) -> (Vec<Entry>, Option<&'static str>) {
    let nothing = |reason| (Vec::new(), Some(reason));
    let mut episodes = keys(&f.episode_titles);
    episodes.retain(|k| !is_generic_episode(k));
    let names: Vec<Name> = f
        .episode_titles
        .iter()
        .map(|n| Name {
            candidates: episode_name_candidates(n),
            part: part_counter(n),
        })
        .filter(|n| !n.candidates.is_empty())
        .collect();
    let series = keys(&f.series_titles);
    if series.is_empty() || f.episode_titles.is_empty() {
        return nothing("keine Daten");
    }
    if episodes.is_empty() && names.is_empty() {
        return nothing("kein Name passt");
    }
    let mut hits: Vec<Hit> = Vec::new();
    for s in &series {
        for (e, _) in idx.by_series(s) {
            let year_ok = match e.year {
                Some(ey) if !f.years.is_empty() => f.years.iter().any(|&fy| years_close(ey, fy)),
                _ => true,
            };
            if !year_ok {
                continue;
            }
            let title = strip_suffixes(&e.title);
            let candidates = entry_episode_candidates(&title, &e.topic, &series);
            let strict = series.contains(&e.key_topic)
                && !is_generic_episode(&e.key_episode)
                && episodes.contains(&e.key_episode);
            let (shared, by_unique_name) = if strict {
                let mut shared = shared_names(&candidates, names.iter());
                if !shared.contains(&e.key_episode) {
                    shared.push(e.key_episode.clone());
                }
                // Another episode of the series carries the name (an old and a
                // new Tatort `X`): only numbers tell which one this is.
                if shared.iter().all(|c| f.ambiguous_names.contains(c))
                    && !counter_numbers(&title, &e.topic).is_some_and(|n| f.numbers.contains(&n))
                {
                    continue;
                }
                (shared, false)
            } else {
                match relaxed(&e, &title, &candidates, &names, f, &series) {
                    Some(found) => found,
                    None => continue,
                }
            };
            let part = part_counter(&title).map(|(n, _)| n);
            hits.push(Hit {
                entry: e,
                shared,
                strict,
                part,
                by_unique_name,
            });
        }
    }
    if hits.is_empty() {
        return nothing(why_no_hit(idx, &series, &episodes, &names));
    }
    if hits.iter().all(|h| h.strict) {
        // Only strict matches: as ever, one episode key.
        let distinct: HashSet<&str> = hits.iter().map(|h| h.entry.key_episode.as_str()).collect();
        if distinct.len() > 1 {
            return nothing("mehrdeutig");
        }
    } else if !hits[0]
        .shared
        .iter()
        .any(|c| hits.iter().all(|h| h.shared.contains(c)))
    {
        // No name that every entry left has in common.
        return nothing("mehrdeutig");
    }
    let parts: HashSet<u32> = hits.iter().filter_map(|h| h.part).collect();
    if parts.len() > 1 {
        return nothing("mehrdeutig");
    }
    if hits.iter().any(|h| h.by_unique_name)
        && !alone_with_name(idx, &series, &episodes, &names, &hits)
    {
        return nothing("mehrdeutig");
    }
    (finish(hits.into_iter().map(|h| h.entry).collect()), None)
}

/// Whether every entry under the series' topics that has a name of the
/// episode (any year, cut or counter) is one of `hits`: a name unique in the
/// series only confirms by runtime when no other entry carries it (another
/// programme, a production of another year, the other part).
fn alone_with_name(
    idx: &MediathekIndex,
    series: &[String],
    episodes: &[String],
    names: &[Name],
    hits: &[Hit],
) -> bool {
    let urls: HashSet<&str> = hits.iter().map(|h| h.entry.url.as_str()).collect();
    series.iter().all(|s| {
        idx.by_series(s).all(|(e, _)| {
            let title = strip_suffixes(&e.title);
            let candidates = entry_episode_candidates(&title, &e.topic, series);
            let named = episodes.contains(&e.key_episode)
                || !shared_names(&candidates, names.iter()).is_empty();
            !named || urls.contains(e.url.as_str())
        })
    })
}

/// Why no entry passed: the index has none under the series' topics, none of
/// those carries a name of the episode, or one does and was not confirmed
/// (year, runtime, numbers, date).
fn why_no_hit(
    idx: &MediathekIndex,
    series: &[String],
    episodes: &[String],
    names: &[Name],
) -> &'static str {
    let mut topic = false;
    for s in series {
        for (e, _) in idx.by_series(s) {
            topic = true;
            let title = strip_suffixes(&e.title);
            let candidates = entry_episode_candidates(&title, &e.topic, series);
            if episodes.contains(&e.key_episode)
                || !shared_names(&candidates, names.iter()).is_empty()
            {
                return "ohne Bestätigung";
            }
        }
    }
    if topic {
        "kein Name passt"
    } else {
        "kein Thema"
    }
}

/// Largest relative deviation of an entry's duration from an episode's
/// runtime (schedules and credits vary more than with movies).
const EPISODE_RUNTIME_TOLERANCE: f64 = 0.15;
/// A duration further than this from every known runtime of the episode is
/// another programme, whatever its date or numbers say.
const EPISODE_RUNTIME_VETO: f64 = 0.35;
/// How many days after the episode's first airing a broadcast still confirms
/// it (the film list keeps recent broadcasts).
const AIRED_WINDOW_DAYS: i64 = 14;
/// How many days before the episode's first airing a release still confirms
/// it (ZDF and ARD put episodes online weeks before they air).
const PRE_RELEASE_DAYS: i64 = 30;
/// Up to this many parts (`(2/2)`, `(3/3)`) an entry is a part of a
/// multi-part episode rather than a place in its season.
const MAX_PARTS: u32 = 3;

/// One of the episode's names as the matcher compares it.
struct Name {
    /// [`episode_name_candidates`] of the name.
    candidates: Vec<String>,
    /// Its `(<n>/<m>)` counter, see [`part_counter`].
    part: Option<(u32, u32)>,
}

/// An entry that passed, with the names it shares with the episode.
struct Hit {
    entry: Entry,
    shared: Vec<String>,
    strict: bool,
    /// `n` of the entry's `(<n>/<m>)` counter.
    part: Option<u32>,
    /// Confirmed only by its runtime and a name unique in the series (see
    /// [`relaxed`]).
    by_unique_name: bool,
}

/// The entry `candidates` that one of `names` has too, without duplicates.
fn shared_names<'a>(candidates: &[String], names: impl Iterator<Item = &'a Name>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        for c in candidates.iter().filter(|c| name.candidates.contains(c)) {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
    }
    out
}

/// The core names `e` (its `title` without suffixes, `candidates` from
/// [`entry_episode_candidates`]) shares with the episode, when that is
/// confirmed: by the entry's duration (within [`EPISODE_RUNTIME_TOLERANCE`]
/// of a known runtime; only where the year could be compared or is known
/// nowhere, and under a topic with a suffix only when the title's head names
/// the series), by its counters (`(S26/E13)`, or `Staffel S` and `(E/N)`,
/// see [`counter_numbers`]; only under the series' own topic, with the
/// series as the title's head, or under a topic of seasons) being the
/// episode's numbers, or by a broadcast from [`PRE_RELEASE_DAYS`] before
/// (only under the own topic or head) to [`AIRED_WINDOW_DAYS`] after a
/// first airing. Where every shared name is one of
/// [`EpisodeFacts::ambiguous_names`], only the numbers confirm. A rerun
/// without a year (`Siebenschläfer` under `Tatort`) is confirmed by its
/// duration too when its topic is exactly the series', every shared name is
/// one of [`EpisodeFacts::unique_names`] and TVDB's list reaches the
/// broadcast ([`EpisodeFacts::list_aired_until`]) or the series has ended
/// ([`EpisodeFacts::series_ended`]); then the second value is
/// `true`, and no other entry may carry the name (see [`alone_with_name`]). `None` without confirmation, and whatever else
/// confirms when the duration is outside [`EPISODE_RUNTIME_VETO`] of every
/// known runtime.
///
/// Two-parters: a name and an entry counting different parts never match,
/// and a part (`(2/2)`) only matches a name without counter by its numbers.
fn relaxed(
    e: &Entry,
    title: &str,
    candidates: &[String],
    names: &[Name],
    f: &EpisodeFacts,
    series: &[String],
) -> Option<(Vec<String>, bool)> {
    let duration = f64::from(e.duration_secs);
    let runs_within = |tolerance: f64| {
        f.runtime_min.iter().any(|&m| {
            let runtime = f64::from(m) * 60.0;
            (duration - runtime).abs() <= runtime * tolerance
        })
    };
    if !f.runtime_min.is_empty() && !runs_within(EPISODE_RUNTIME_VETO) {
        return None;
    }
    // Numbers only count under the series' own topic (or with the series as
    // the title's head) or a topic of seasons: `Tatort Syrien` counts its
    // documentaries by year like TVDB counts Tatort (`(S2025/E02)`).
    let exact_topic = series.contains(&e.key_topic);
    let own_series = exact_topic || head_names_series(title, series);
    let numbers_count = own_series || topic_season(&e.topic).is_some();
    let by_numbers =
        numbers_count && counter_numbers(title, &e.topic).is_some_and(|n| f.numbers.contains(&n));
    let entry_part = part_counter(title);
    let fitting = names.iter().filter(|name| match (name.part, entry_part) {
        (Some((a, _)), Some((b, _))) => a == b,
        (None, Some((_, parts))) => parts > MAX_PARTS || by_numbers,
        _ => true,
    });
    let shared = shared_names(candidates, fitting);
    if shared.is_empty() {
        return None;
    }
    // Episodes of one series run alike (every Tatort about 88 minutes), so the
    // runtime only confirms where the year could be compared or is known
    // nowhere, and under a topic with a suffix only when the title's head
    // names the series (`Tatort: X` under `Tatort aus Österreich`, never a
    // `Tatort Syrien` documentary).
    // A rerun carries no year, but where the series has no other episode of
    // that name and the entry is listed under the series' own topic, its
    // duration identifies it as well.
    if by_numbers {
        return Some((shared, false));
    }
    // A name another episode of the series carries too (an old and a new
    // Tatort `X`) says nothing by itself: then only numbers confirm.
    if shared.iter().all(|c| f.ambiguous_names.contains(c)) {
        return None;
    }
    let year_compared = e.year.is_some() || f.years.is_empty();
    let runtime_fits = runs_within(EPISODE_RUNTIME_TOLERANCE);
    let by_runtime = year_compared && own_series && runtime_fits;
    // Before the first airing no runtime may be known to veto, so a release
    // that early only counts under the series' own topic.
    let by_date = e.aired.is_some_and(|day| {
        f.first_aired.iter().any(|&first| {
            let from = first.saturating_sub(jiff::Span::new().days(PRE_RELEASE_DAYS));
            let last = first.saturating_add(jiff::Span::new().days(AIRED_WINDOW_DAYS));
            from <= day && day <= last && (day >= first || own_series)
        })
    });
    if by_runtime || by_date {
        return Some((shared, false));
    }
    // A rerun: the name is unique in a TVDB list that reaches the broadcast
    // (else a new episode of that name may be missing from it).
    let name_unique = shared.iter().all(|c| f.unique_names.contains(c));
    let list_reaches = e
        .aired
        .zip(f.list_aired_until)
        .is_some_and(|(day, until)| until >= day)
        || f.series_ended;
    (exact_topic && name_unique && list_reaches && runtime_fits).then_some((shared, true))
}
