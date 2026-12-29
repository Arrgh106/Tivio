//! Streaming reader for the MediathekView film list (`Filmliste-akt`), a JSON
//! object whose key `"X"` repeats once per entry, and the filter that keeps
//! only entries that can be a film or an episode.

use std::fmt;
use std::io::{BufReader, Read};
use std::sync::Arc;

use anyhow::{Context, bail};
use serde::de::{IgnoredAny, MapAccess, Visitor};

use super::normalize::{self, is_genre, parse_year, split_genre_suffix, split_year_paren};
use crate::geo::GeoScope;

/// Shortest entry kept: shorter ones are reports, clips and trailers.
const MIN_SECS: u32 = 18 * 60;

/// Channels kept. The film list's names, compared without regard to case.
const CHANNELS: &[&str] = &[
    "ARD", "BR", "HR", "MDR", "NDR", "RBB", "SR", "SWR", "WDR", "ONE", "ZDF", "ZDFneo", "ZDFinfo",
    "3Sat", "ARTE.DE", "ARTE.FR", "ORF", "SRF", "KiKA", "PHOENIX",
];

/// News and magazine topics (as [`normalize::key`]) that are never a film or
/// an episode.
const EXCLUDED_TOPICS: &[&str] = &[
    "tagesschau",
    "tagesthemen",
    "heute",
    "heute journal",
    "zdf spezial",
    "brennpunkt",
    "morgenmagazin",
    "mittagsmagazin",
    "nachtmagazin",
    "sportschau",
    "wetter",
];

/// Column positions in an `"X"` row.
mod col {
    pub const CHANNEL: usize = 0;
    pub const TOPIC: usize = 1;
    pub const TITLE: usize = 2;
    pub const DATE: usize = 3;
    pub const DURATION: usize = 5;
    pub const DESCRIPTION: usize = 7;
    pub const URL: usize = 8;
    pub const SUBTITLE: usize = 10;
    pub const URL_LOW: usize = 12;
    pub const URL_HD: usize = 14;
    pub const GEO: usize = 18;
    /// Rows with fewer columns are skipped.
    pub const MIN_LEN: usize = GEO + 1;
}

/// Which cut of a programme an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Normal,
    AudioDescription,
    PlainLanguage,
    SignLanguage,
    Original,
}

/// One kept film list entry.
#[derive(Debug, Clone)]
pub struct Entry {
    pub channel: Arc<str>,
    pub topic: Arc<str>,
    /// The title as listed, suffixes included.
    pub title: String,
    /// [`normalize::key`] of the title without suffixes.
    pub key_title: String,
    /// [`normalize::key`] of the topic.
    pub key_topic: String,
    /// Like `key_title`, but without a leading `<Topic>: ` too (the ORF lists
    /// `Tatort: Lucys Geburtstag` where the others list `Lucys Geburtstag`).
    pub key_episode: String,
    pub year: Option<u16>,
    /// The broadcast date (column `Datum`).
    pub aired: Option<jiff::civil::Date>,
    pub duration_secs: u32,
    pub geo: GeoScope,
    pub variant: Variant,
    pub url: String,
    pub url_hd: Option<String>,
    pub url_low: Option<String>,
    pub subtitle: Option<String>,
}

/// What the list says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListMeta {
    /// When the list was made, as written in its first header row
    /// (`13.12.2026, 21:11`).
    pub created: String,
}

/// Reads the film list from `r` entry by entry and hands each [`is_candidate`]
/// entry to `keep`; the list is never held in memory. An empty `Sender` or
/// `Thema` inherits the entry before it, `Url Klein`/`Url HD` of the form
/// `<n>|<rest>` are resolved against `Url`. Rows with too few columns or no
/// address are skipped.
pub fn read_filmliste<R: Read>(r: R, keep: impl FnMut(Entry)) -> anyhow::Result<ListMeta> {
    let mut de = serde_json::Deserializer::from_reader(BufReader::with_capacity(1 << 16, r));
    let meta = serde::Deserializer::deserialize_map(&mut de, ListVisitor { keep })
        .context("Filmliste nicht lesbar")?;
    de.end().context("Filmliste: Text nach dem Ende")?;
    match meta {
        Some(created) => Ok(ListMeta { created }),
        None => bail!("Filmliste ohne Kopfzeile"),
    }
}

/// Walks the top-level object; every `"X"` value is handled and dropped as it
/// arrives. Yields the first header row's date.
struct ListVisitor<F> {
    keep: F,
}

impl<'de, F: FnMut(Entry)> Visitor<'de> for ListVisitor<F> {
    type Value = Option<String>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("das Filmlisten-Objekt")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut created = None;
        let mut inherit = Inherit::default();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "Filmliste" => {
                    // First: date and metadata; second: the column names.
                    let row: Vec<String> = map.next_value()?;
                    if created.is_none() {
                        created = Some(row.into_iter().next().unwrap_or_default());
                    }
                }
                "X" => {
                    let row: Vec<String> = map.next_value()?;
                    if let Some(entry) = inherit.entry(&row) {
                        (self.keep)(entry);
                    }
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(created)
    }
}

/// The last channel and topic seen, for rows that leave them empty. Equal
/// values share one allocation.
struct Inherit {
    channel: Arc<str>,
    topic: Arc<str>,
}

impl Default for Inherit {
    fn default() -> Self {
        Inherit {
            channel: Arc::from(""),
            topic: Arc::from(""),
        }
    }
}

impl Inherit {
    /// Takes the row's channel and topic if it has them, then builds its entry
    /// if it is a candidate.
    fn entry(&mut self, f: &[String]) -> Option<Entry> {
        if f.len() < col::MIN_LEN {
            return None;
        }
        if !f[col::CHANNEL].is_empty() && *self.channel != *f[col::CHANNEL] {
            self.channel = Arc::from(f[col::CHANNEL].as_str());
        }
        if !f[col::TOPIC].is_empty() && *self.topic != *f[col::TOPIC] {
            self.topic = Arc::from(f[col::TOPIC].as_str());
        }
        let duration_secs = parse_duration(&f[col::DURATION])?;
        let title = &f[col::TITLE];
        if f[col::URL].is_empty() || !is_candidate(&self.channel, &self.topic, title, duration_secs)
        {
            return None;
        }
        let base = normalize::strip_suffixes(title);
        let key_title = normalize::key(&base);
        let key_topic = normalize::key(&self.topic);
        let variant = match variant_of(title).0 {
            Variant::Normal => topic_variant(&key_topic),
            marked => marked,
        };
        let key_episode = episode_key(&base, &key_topic, &key_title);
        let url = f[col::URL].clone();
        Some(Entry {
            url_hd: resolve(&url, &f[col::URL_HD]),
            url_low: resolve(&url, &f[col::URL_LOW]),
            subtitle: Some(f[col::SUBTITLE].clone()).filter(|s| !s.is_empty()),
            geo: GeoScope::parse(&f[col::GEO], &self.channel),
            year: year_of(title, &f[col::DESCRIPTION]),
            aired: parse_date(&f[col::DATE]),
            channel: self.channel.clone(),
            topic: self.topic.clone(),
            title: title.clone(),
            key_title,
            key_topic,
            key_episode,
            duration_secs,
            variant,
            url,
        })
    }
}

/// `key_title` without a leading `<topic>: `.
fn episode_key(base: &str, key_topic: &str, key_title: &str) -> String {
    if !key_topic.is_empty()
        && let Some((head, tail)) = base.split_once(':')
        && normalize::key(head) == key_topic
    {
        return normalize::key(tail);
    }
    key_title.to_owned()
}

/// `DD.MM.YYYY` as a date.
fn parse_date(s: &str) -> Option<jiff::civil::Date> {
    let (day, rest) = s.split_once('.')?;
    let (month, year) = rest.split_once('.')?;
    jiff::civil::Date::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?).ok()
}

/// `HH:MM:SS` as seconds.
fn parse_duration(s: &str) -> Option<u32> {
    let mut parts = s.split(':');
    let (h, m, sec) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    Some(h.parse::<u32>().ok()? * 3600 + m.parse::<u32>().ok()? * 60 + sec.parse::<u32>().ok()?)
}

/// Resolves a `Url Klein`/`Url HD` field against `url`: `<n>|<rest>` is the
/// first `n` characters of `url` plus `rest`, anything else stands for itself.
fn resolve(url: &str, field: &str) -> Option<String> {
    if field.is_empty() {
        return None;
    }
    match field.split_once('|') {
        Some((n, rest)) => match n.parse::<usize>() {
            Ok(n) => {
                let mut out: String = url.chars().take(n).collect();
                out.push_str(rest);
                Some(out)
            }
            Err(_) => Some(field.to_owned()),
        },
        None => Some(field.to_owned()),
    }
}

/// Whether an entry can be a film or an episode: at least 18 minutes, from one
/// of the listed channels, not a news or magazine topic, not a trailer, teaser
/// or Hörfassung.
pub fn is_candidate(channel: &str, topic: &str, title: &str, duration_secs: u32) -> bool {
    if duration_secs < MIN_SECS || !CHANNELS.iter().any(|c| c.eq_ignore_ascii_case(channel)) {
        return false;
    }
    if EXCLUDED_TOPICS.contains(&normalize::key(topic).as_str()) {
        return false;
    }
    let title = normalize::key(title);
    !["trailer", "teaser", "horfassung"]
        .iter()
        .any(|w| title.contains(w))
}

/// Cut variant a title names, and the title without that addition. Recognised
/// are `(Audiodeskription)`, `(klare Sprache)`, `(mit Gebärdensprache)`,
/// `(DGS)`, `(OV)`, `(Originalversion)`, `(OmU)` and ` - Audiodeskription`;
/// other parentheses stay. With several, audio description wins over sign language over plain
/// language over original; all of them are removed.
pub fn variant_of(title: &str) -> (Variant, String) {
    let mut variant = Variant::Normal;
    let mut out = String::with_capacity(title.len());
    let mut rest = title;
    let mut removed = false;
    while let Some(open) = rest.find('(') {
        let Some(len) = rest[open + 1..].find(')') else {
            break;
        };
        let inner = &rest[open + 1..open + 1 + len];
        let end = open + 1 + len + 1;
        match marker(inner) {
            Some(v) => {
                variant = stronger(variant, v);
                out.push_str(&rest[..open]);
                removed = true;
            }
            None => out.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    if removed {
        out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let out = out.trim();
    if let Some(head) = out.strip_suffix(" - Audiodeskription") {
        variant = stronger(variant, Variant::AudioDescription);
        return (variant, head.trim_end().to_owned());
    }
    (variant, out.to_owned())
}

/// The cut a topic (as [`normalize::key`]) names, for entries whose title
/// carries no marker: `Rundschau in Gebärdensprache`, `SRFglobal mit
/// gesprochenen Untertiteln`. Spoken subtitles are an extra soundtrack for
/// people who cannot read them, so they count as audio description, the
/// closest of the variants.
fn topic_variant(key_topic: &str) -> Variant {
    let mut variant = Variant::Normal;
    let mut before = "";
    for word in key_topic.split(' ') {
        let named = match word {
            "gebardensprache" => Variant::SignLanguage,
            "audiodeskription" | "horfilm" | "horfilme" | "horfassung" => Variant::AudioDescription,
            "untertitel" | "untertiteln" if before.starts_with("gesprochen") => {
                Variant::AudioDescription
            }
            "sprache"
                if ["klar", "einfach", "leicht"]
                    .iter()
                    .any(|w| before.starts_with(w)) =>
            {
                Variant::PlainLanguage
            }
            _ => Variant::Normal,
        };
        variant = stronger(variant, named);
        before = word;
    }
    variant
}

/// Of two variants named in one title or topic the one that sets the stream furthest
/// from the normal cut: audio description, sign language, plain language,
/// original. A combined cut must never pass as the plain one.
fn stronger(a: Variant, b: Variant) -> Variant {
    let rank = |v: Variant| match v {
        Variant::Normal => 0,
        Variant::Original => 1,
        Variant::PlainLanguage => 2,
        Variant::SignLanguage => 3,
        Variant::AudioDescription => 4,
    };
    if rank(b) > rank(a) { b } else { a }
}

/// The variant a parenthesised addition stands for.
fn marker(inner: &str) -> Option<Variant> {
    match inner.trim().to_lowercase().as_str() {
        "audiodeskription" | "ad" => Some(Variant::AudioDescription),
        "klare sprache" => Some(Variant::PlainLanguage),
        "mit gebärdensprache" | "gebärdensprache" | "dgs" => Some(Variant::SignLanguage),
        "ov" | "originalversion" | "originalfassung" | "omu" => Some(Variant::Original),
        _ => None,
    }
}

/// Production year from the title (`- Spielfilm, USA 2002`, `(2014)`) or else
/// from the description's first words (`Fernsehfilm Deutschland 2014`,
/// `Spielfilm, Österreich 2013`). Only 1900 to next year count.
pub fn year_of(title: &str, description: &str) -> Option<u16> {
    let max = current_year() + 1;
    let plausible = |y: u16| (1900..=max).contains(&y);
    let (_, mut t) = variant_of(title);
    while let Some((rest, year)) = split_genre_suffix(&t).or_else(|| split_year_paren(&t)) {
        if plausible(year) {
            return Some(year);
        }
        t = rest.to_owned();
    }
    year_from_description(description).filter(|y| plausible(*y))
}

/// A genre word first, then within a few words a four digit year.
fn year_from_description(description: &str) -> Option<u16> {
    let mut words = description.split_whitespace().take(8);
    if !is_genre(words.next()?) {
        return None;
    }
    for w in words {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        if let Some(year) = parse_year(w) {
            return Some(year);
        }
    }
    None
}

fn current_year() -> u16 {
    let year = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .year();
    u16::try_from(year).unwrap_or(u16::MAX)
}
