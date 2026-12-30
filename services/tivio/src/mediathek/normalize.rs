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

/// The keys under which the TMDB/TVDB episode `name` may be listed in the film
/// list: the full name and, for a name of several ` - ` parts (TVDB:
/// `<team> - <number> - <name>`), its last part; each with and without
/// counters. Generic names (see [`is_generic_episode`]) are left out.
pub fn episode_name_candidates(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    push_candidate(&mut out, name);
    let spaced = name.replace(" – ", " - ");
    if let Some((_, last)) = spaced.rsplit_once(" - ") {
        push_candidate(&mut out, last);
    }
    out
}

/// The keys of a film list `title` (without suffixes, see [`strip_suffixes`])
/// as an episode name: the full title and, when it starts with `<head>: `
/// naming the `topic` or one of the `series_keys` (`Tatort: X` under `Tatort
/// aus Österreich`, `Die Rosenheim-Cops (24/30): X`), the rest; each with and
/// without counters. A title ending in a promotional tail
/// ([`PROMOTIONAL_TAILS`], `Tod im Tiny House - Neue Folgen (S26/E01)`) also
/// gives the same keys of the title before it. Generic names are left out.
pub fn entry_episode_candidates(title: &str, topic: &str, series_keys: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let without_tail = without_promotional_tail(title);
    for title in std::iter::once(title).chain(without_tail.as_deref()) {
        push_candidate(&mut out, title);
        if let Some((head, tail)) = title.split_once(':') {
            let head = key(&strip_counters(head));
            if !head.is_empty() && (head == key(topic) || series_keys.contains(&head)) {
                push_candidate(&mut out, tail);
            }
        }
    }
    out
}

/// Tails a broadcaster appends to an episode's name after ` - ` to promote
/// it (normalised, see [`key`]); only these exact phrases, any other ` - `
/// tail may be part of the name (`Mord - Teil 2`).
const PROMOTIONAL_TAILS: &[&str] = &[
    "neue folge",
    "neue folgen",
    "staffelfinale",
    "staffelauftakt",
    "finale",
    "doppelfolge",
    "erstausstrahlung",
    "zum ersten mal im tv",
];

/// `title` without a trailing ` - <promotional tail>` (or ` – `), counters
/// and a cut marker after the tail allowed (`Tod im Tiny House - Neue Folgen
/// (S26/E01) (Audiodeskription)` gives `Tod im Tiny House`); `None` without
/// such a tail.
fn without_promotional_tail(title: &str) -> Option<String> {
    let (_, plain) = variant_of(title);
    let spaced = plain.replace(" – ", " - ");
    let (head, tail) = spaced.rsplit_once(" - ")?;
    let head = head.trim();
    let promotional = PROMOTIONAL_TAILS.contains(&key(&strip_counters(tail)).as_str());
    (promotional && !key(head).is_empty()).then(|| head.to_owned())
}

/// Whether the film list `title` starts with `<head>: ` naming one of the
/// `series_keys`, counters ignored (`Tatort: X`, `Die Rosenheim-Cops (24/30):
/// X`).
pub fn head_names_series(title: &str, series_keys: &[String]) -> bool {
    title
        .split_once(':')
        .is_some_and(|(head, _)| series_keys.contains(&key(&strip_counters(head))))
}

/// `(season, episode)` as the film list counts them: a title counter
/// `(S<s>/E<e>)` or `S<s>E<e>` (ZDF), else a topic with `Staffel <S>` and a
/// title with `(<E>/<N>)`. `None` when a title counter names another season
/// than the topic.
pub fn counter_numbers(title: &str, topic: &str) -> Option<(u32, u32)> {
    let topic_season = topic_season(topic);
    if let Some((season, episode)) = season_counter(title) {
        return topic_season
            .is_none_or(|s| s == season)
            .then_some((season, episode));
    }
    let (episode, _) = part_counter(title)?;
    Some((topic_season?, episode))
}

/// The `<S>` of a topic with `Staffel <S>` (`Die Rosenheim-Cops Staffel 4`).
pub fn topic_season(topic: &str) -> Option<u32> {
    let topic = key(topic);
    let mut words = topic.split(' ');
    words.find(|w| *w == "staffel")?;
    number(words.next()?)
}

/// The first `(S<s>/E<e>)` or `S<s>E<e>` counter of `title` as `(s, e)`.
fn season_counter(title: &str) -> Option<(u32, u32)> {
    let in_parens = title.split('(').skip(1).find_map(|part| {
        let (a, b) = part.split_once(')')?.0.split_once('/')?;
        Some((season_or_episode(a, 's')?, season_or_episode(b, 'e')?))
    });
    in_parens.or_else(|| title.split_whitespace().find_map(counter_word_numbers))
}

/// `<letter><digits>` (case and spaces around ignored) as the number.
fn season_or_episode(text: &str, letter: char) -> Option<u32> {
    let t = text.trim().to_ascii_lowercase();
    number(t.strip_prefix(letter)?.trim_start())
}

/// The numbers of a word `S<xx>E<yy>`, punctuation around it allowed.
fn counter_word_numbers(word: &str) -> Option<(u32, u32)> {
    let w = word
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_ascii_lowercase();
    let (s, e) = w.strip_prefix('s')?.split_once('e')?;
    Some((number(s)?, number(e)?))
}

/// The first `(<n>/<m>)` counter of `text` as `(n, m)`: the part of a
/// two-parter (`Der Fall (2/2)`) or the place in a season
/// (`Die Rosenheim-Cops (24/30): ...`).
pub fn part_counter(text: &str) -> Option<(u32, u32)> {
    text.split('(').skip(1).find_map(|part| {
        let (n, m) = part.split_once(')')?.0.split_once('/')?;
        Some((number(n.trim())?, number(m.trim())?))
    })
}

/// Appends the key of `text` and the key of `text` without counters, unless
/// already there. Nothing when only a generic name remains without counters
/// (`Folge 3 (1/2)`).
fn push_candidate(out: &mut Vec<String>, text: &str) {
    let core = key(&strip_counters(text));
    if core.is_empty() || is_generic_episode(&core) {
        return;
    }
    for k in [key(text), core] {
        if !out.contains(&k) {
            out.push(k);
        }
    }
}

/// `text` without counters: `(3/8)`, `(S04/E24)`, `S04E24`, `#7`.
fn strip_counters(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        let Some(len) = rest[open + 1..].find(')') else {
            break;
        };
        let end = open + len + 2;
        if is_counter(&rest[open + 1..end - 1]) {
            plain.push_str(&rest[..open]);
            plain.push(' ');
        } else {
            plain.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    plain.push_str(rest);
    let words: Vec<&str> = plain
        .split_whitespace()
        .filter(|w| !is_counter_word(w))
        .collect();
    words.join(" ")
}

/// The inside of a `(<n>/<m>)` or `(S<xx>/E<yy>)` counter.
fn is_counter(inner: &str) -> bool {
    let Some((a, b)) = inner.split_once('/') else {
        return false;
    };
    let (a, b) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    let plain = number(&a).is_some() && number(&b).is_some();
    let season = a.strip_prefix('s').and_then(number).is_some()
        && b.strip_prefix('e').and_then(number).is_some();
    plain || season
}

/// A word `S<xx>E<yy>` or `#<n>`, punctuation around it allowed.
fn is_counter_word(word: &str) -> bool {
    let w = word
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '#')
        .to_ascii_lowercase();
    if let Some(n) = w.strip_prefix('#') {
        return number(n).is_some();
    }
    counter_word_numbers(&w).is_some()
}

/// `s` as a number if it is digits only.
fn number(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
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
