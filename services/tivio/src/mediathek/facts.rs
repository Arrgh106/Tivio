//! What TMDB and TVDB know about a title (names in the server's language and
//! the original, year, runtime, episode names): the facts the matcher
//! compares Mediathek entries with. A wrong match is worse than none, so
//! each service is only asked with its own ids and numbers, and a fact that
//! cannot be found is left out rather than guessed.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::normalize::{episode_name_candidates, key};
use crate::series_meta::tvdb_language;
use crate::series_order::Order;
use crate::tmdb::{Details, MediaKind, ScopedTmdb, SeasonEpisode, TtlCache};
use crate::tvdb::{Credentials, Episode, EpisodeList, Tvdb};

/// How long an answer is kept.
const TTL: Duration = Duration::from_secs(24 * 3600);
const MAX_CACHED: usize = 2_000;
/// How long TVDB may take for one lookup.
const TVDB_WAIT: Duration = Duration::from_secs(10);
/// TMDB's English, the second language of episode names.
const ENGLISH: &str = "en-US";

/// A movie as TMDB knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieFacts {
    /// Title in the server's language and the original title, without
    /// duplicates.
    pub titles: Vec<String>,
    pub year: Option<u16>,
    pub runtime_min: Option<u32>,
}

/// What identifies an episode at TMDB and at TVDB; each service gets only its
/// own fields.
#[derive(Debug, Clone, Default)]
pub struct EpisodeRequest {
    pub tmdb_series: Option<u64>,
    /// `(season, episode)` in TMDB's numbering.
    pub tmdb_numbers: Option<(u32, u32)>,
    pub tvdb_series: Option<u64>,
    pub tvdb_episode: Option<u64>,
    /// `(season, episode)` in TVDB's aired order.
    pub tvdb_aired_numbers: Option<(u32, u32)>,
    /// The server's language (`de-DE`).
    pub lang: String,
}

/// A series and one of its episodes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpisodeFacts {
    pub series_titles: Vec<String>,
    pub episode_titles: Vec<String>,
    /// The years the episode first aired in: TMDB's (by its numbers) and
    /// TVDB's (by its episode), each once. Never the series' first year
    /// (a Tatort of 2024 is no series of 1970). Empty when neither service
    /// knows the episode's date: then no year is checked. Two years that
    /// disagree are both kept, and an entry's year must fit one of them
    /// (a check that stays, rather than none).
    pub years: Vec<u16>,
    /// What confirms a match the names alone do not make sure of (see
    /// [`super::matcher::match_episode`]), each from the service that found
    /// the episode by its own ids or numbers, without duplicates: the
    /// episode's runtimes in minutes,
    pub runtime_min: Vec<u32>,
    /// its first air dates,
    pub first_aired: Vec<jiff::civil::Date>,
    /// and its `(season, episode)` numbers (TMDB's, TVDB's aired order).
    pub numbers: Vec<(u32, u32)>,
    /// The [`episode_name_candidates`] of the episode's TVDB names that no
    /// other episode in TVDB's full episode list of the series shares (in
    /// that language's list): what lets the runtime confirm a rerun that
    /// carries no year (see [`super::matcher::match_episode`]). A name one of
    /// whose candidates another episode has is left out whole. Empty when
    /// TVDB was not asked or did not find the episode. Only claimed from a
    /// sound list (all pages, the episode's own name in the language, at most
    /// 5 % of the episodes unnamed), and not at all when the list in the
    /// server's language is not sound.
    pub unique_names: Vec<String>,
    /// The candidates of the episode's TVDB names that another episode of
    /// the series carries too: a name that alone says nothing (an old and a
    /// new Tatort `X`), so neither a date nor the runtime confirms it.
    pub ambiguous_names: Vec<String>,
    /// The last air date in TVDB's episode list of the series: a name is
    /// only unique up to then (a new episode of that name may be missing).
    pub list_aired_until: Option<jiff::civil::Date>,
    /// TVDB has the series as ended: no new episode of a name can come.
    pub series_ended: bool,
}

type Cached<K, V> = Mutex<Option<TtlCache<K, Option<V>>>>;

static DETAILS: Cached<(MediaKind, u64, String), Details> = Mutex::new(None);
static SEASONS: Cached<(u64, u32, String), Vec<SeasonEpisode>> = Mutex::new(None);
static SEARCHES: Cached<(String, String), usize> = Mutex::new(None);

/// The cached answer of `fetch`; a failed lookup (`None`) is not cached.
async fn cached<K, V, F>(cache: &Cached<K, V>, key: K, fetch: F) -> Option<V>
where
    K: std::hash::Hash + Eq + Clone,
    V: Clone,
    F: std::future::Future<Output = Option<V>>,
{
    let hit = {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get_or_insert_with(|| TtlCache::new(MAX_CACHED))
            .get(&key, Instant::now())
    };
    if let Some(hit) = hit {
        return hit;
    }
    let value = fetch.await;
    // Only answers are kept (public TMDB data, the same for every key). A
    // failure may be down to one profile's key, so it must not reach others.
    if value.is_some() {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get_or_insert_with(|| TtlCache::new(MAX_CACHED))
            .insert(key, value.clone(), TTL, Instant::now());
    }
    value
}

async fn details(tmdb: &ScopedTmdb, kind: MediaKind, id: u64, lang: &str) -> Option<Details> {
    if !tmdb.enabled() {
        return None;
    }
    cached(&DETAILS, (kind, id, lang.to_owned()), async {
        tmdb.details(kind, id, lang).await
    })
    .await
}

async fn season(tmdb: &ScopedTmdb, id: u64, season: u32, lang: &str) -> Option<Vec<SeasonEpisode>> {
    if !tmdb.enabled() {
        return None;
    }
    cached(&SEASONS, (id, season, lang.to_owned()), async {
        tmdb.season_episodes_in(id, season, lang).await
    })
    .await
}

/// Adds `text` unless a title with the same normalized form is there.
fn push_title(list: &mut Vec<String>, text: Option<String>) {
    let Some(text) = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) else {
        return;
    };
    let k = key(&text);
    if !list.iter().any(|t| key(t) == k) {
        list.push(text);
    }
}

/// Title (in `lang` and original), year and runtime of the TMDB movie `tmdb_id`.
/// `None` without TMDB key, for an unknown movie and on failure.
pub async fn movie_facts(tmdb: &ScopedTmdb, tmdb_id: u64, lang: &str) -> Option<MovieFacts> {
    let d = details(tmdb, MediaKind::Movie, tmdb_id, lang).await?;
    let mut titles = Vec::new();
    push_title(&mut titles, d.title);
    push_title(&mut titles, d.original_title);
    if titles.is_empty() {
        return None;
    }
    Some(MovieFacts {
        titles,
        year: d.year,
        runtime_min: d.runtime_min,
    })
}

/// How many TMDB search hits (first page) for `title` have exactly this
/// normalized title, as title or original title: "without a year only when
/// unambiguous". `None` without TMDB key and on failure.
pub async fn tmdb_same_title_movies(tmdb: &ScopedTmdb, title: &str, lang: &str) -> Option<usize> {
    let wanted = key(title);
    if wanted.is_empty() || !tmdb.enabled() {
        return None;
    }
    cached(&SEARCHES, (wanted.clone(), lang.to_owned()), async {
        let hits = tmdb.search_movies(title, lang).await?;
        Some(
            hits.iter()
                .filter(|(t, original)| {
                    key(t) == wanted || original.as_deref().is_some_and(|o| key(o) == wanted)
                })
                .count(),
        )
    })
    .await
}

/// Series titles, episode names and the episode's air years from TMDB (by `tmdb_series` and
/// `tmdb_numbers`) and from TVDB (by `tvdb_series` and `tvdb_episode`, else
/// `tvdb_aired_numbers`), united without duplicates. `None` when neither
/// service gave a title or name.
pub async fn episode_facts(
    tmdb: &ScopedTmdb,
    tvdb: Option<(&Tvdb, &Credentials)>,
    req: &EpisodeRequest,
) -> Option<EpisodeFacts> {
    // Both services at once (a cold lookup of either can take long), each
    // into its own facts; merged in a fixed order, TMDB first. TMDB's
    // episode is kept apart from its series names until TVDB's names
    // confirm it.
    let (mut facts, mut tmdb_episode, mut from_tvdb) = (
        EpisodeFacts::default(),
        EpisodeFacts::default(),
        EpisodeFacts::default(),
    );
    let ((), tvdb_episode) = tokio::join!(
        async {
            if let Some(series) = req.tmdb_series {
                tmdb_part(tmdb, series, req, &mut facts, &mut tmdb_episode).await;
            }
        },
        async {
            match (tvdb, req.tvdb_series) {
                (Some((tvdb, creds)), Some(series)) => {
                    tvdb_part(tvdb, creds, series, req, &mut from_tvdb).await
                }
                _ => None,
            }
        },
    );
    // Without TMDB's own numbers (TVDB counts Tatort's seasons by year, TMDB
    // otherwise): TMDB's episode of the TVDB episode's day, if one is clear.
    if let (None, Some(series), Some((episode, list))) =
        (req.tmdb_numbers, req.tmdb_series, &tvdb_episode)
        && let Some(numbers) = tmdb_numbers_by_date(tmdb, series, episode, list, &req.lang).await
    {
        tmdb_episode_part(tmdb, series, numbers, &req.lang, &mut tmdb_episode).await;
    }
    if contradicts(&tmdb_episode, &from_tvdb.episode_titles) {
        tracing::debug!(
            tmdb_series = req.tmdb_series,
            tvdb_series = req.tvdb_series,
            "TMDB-Folge widerspricht TVDB"
        );
    } else {
        merge(&mut facts, tmdb_episode);
    }
    merge(&mut facts, from_tvdb);
    (!facts.series_titles.is_empty() || !facts.episode_titles.is_empty()).then_some(facts)
}

/// Adds `more` to `out`, without duplicates.
fn merge(out: &mut EpisodeFacts, more: EpisodeFacts) {
    for title in more.series_titles {
        push_title(&mut out.series_titles, Some(title));
    }
    for title in more.episode_titles {
        push_title(&mut out.episode_titles, Some(title));
    }
    push_new(&mut out.years, more.years);
    push_new(&mut out.runtime_min, more.runtime_min);
    push_new(&mut out.first_aired, more.first_aired);
    push_new(&mut out.numbers, more.numbers);
    push_new(&mut out.unique_names, more.unique_names);
    push_new(&mut out.ambiguous_names, more.ambiguous_names);
    out.list_aired_until = out.list_aired_until.max(more.list_aired_until);
    out.series_ended |= more.series_ended;
}

/// Adds each of `items` unless it is there.
fn push_new<T: PartialEq>(list: &mut Vec<T>, items: impl IntoIterator<Item = T>) {
    for item in items {
        if !list.contains(&item) {
            list.push(item);
        }
    }
}

/// TMDB's part of [`episode_facts`]: the series' names into `out`, the
/// facts of its episode by `tmdb_numbers` into `episode`.
async fn tmdb_part(
    tmdb: &ScopedTmdb,
    series: u64,
    req: &EpisodeRequest,
    out: &mut EpisodeFacts,
    episode: &mut EpisodeFacts,
) {
    if let Some(d) = details(tmdb, MediaKind::Series, series, &req.lang).await {
        push_title(&mut out.series_titles, d.title);
        push_title(&mut out.series_titles, d.original_title);
    }
    if let Some(numbers) = req.tmdb_numbers {
        tmdb_episode_part(tmdb, series, numbers, &req.lang, episode).await;
    }
}

/// Whether TMDB's episode `tmdb` contradicts TVDB's names `tvdb`: TMDB
/// found an episode, TVDB named its own (a name that is no mere number, see
/// [`episode_name_candidates`]), and no name of TMDB's shares a candidate
/// with one of TVDB's (TMDB's date or numbers point at another episode; a
/// TMDB episode without a name of its own confirms nothing either). Then
/// none of TMDB's facts of the episode count; without a TVDB name they all
/// do.
fn contradicts(tmdb: &EpisodeFacts, tvdb: &[String]) -> bool {
    let theirs: Vec<String> = tvdb
        .iter()
        .flat_map(|n| episode_name_candidates(n))
        .collect();
    if tmdb.numbers.is_empty() || theirs.is_empty() {
        return false;
    }
    !tmdb
        .episode_titles
        .iter()
        .flat_map(|n| episode_name_candidates(n))
        .any(|c| theirs.contains(&c))
}

/// Names, year, runtime, date and numbers of TMDB's episode `numbers` of
/// `series`, in `lang` and English.
async fn tmdb_episode_part(
    tmdb: &ScopedTmdb,
    series: u64,
    (season_no, number): (u32, u32),
    lang: &str,
    out: &mut EpisodeFacts,
) {
    for lang in [lang, ENGLISH] {
        let found = season(tmdb, series, season_no, lang)
            .await
            .and_then(|list| list.into_iter().find(|e| e.number == number));
        if let Some(e) = found {
            push_year(&mut out.years, e.air_date.as_deref());
            push_confirmations(out, e.runtime, e.air_date.as_deref(), (season_no, number));
            push_title(&mut out.episode_titles, e.name);
        }
    }
}

/// Adds the year of the date `date` (`2024-03-10`) unless it is there.
fn push_year(years: &mut Vec<u16>, date: Option<&str>) {
    let year = date
        .and_then(|d| d.trim().get(..4))
        .and_then(super::normalize::parse_year);
    push_new(years, year);
}

/// Adds the runtime (minutes), the first air date (`2024-03-10`) and the
/// numbers of an episode one service found, each unless it is there.
fn push_confirmations(
    out: &mut EpisodeFacts,
    runtime: Option<u32>,
    date: Option<&str>,
    numbers: (u32, u32),
) {
    push_new(&mut out.runtime_min, runtime.filter(|m| *m > 0));
    push_new(&mut out.first_aired, date_of(date));
    push_new(&mut out.numbers, [numbers]);
}

/// TVDB's part of [`episode_facts`]; returns the episode found and the list
/// (aired order) it was found in, the first language's where possible.
async fn tvdb_part(
    tvdb: &Tvdb,
    creds: &Credentials,
    series: u64,
    req: &EpisodeRequest,
    out: &mut EpisodeFacts,
) -> Option<(Episode, Vec<Episode>)> {
    if req.tvdb_episode.is_none() && req.tvdb_aired_numbers.is_none() {
        return None;
    }
    let mut first_found: Option<(Episode, Vec<Episode>)> = None;
    let mut langs = vec!["eng"];
    if let Some(own) = tvdb_language(&req.lang) {
        langs.insert(0, own);
    }
    langs.dedup();
    // Uniqueness is only claimed from sound lists (see `sound_list`), and
    // not at all when the list in the server's language (the first) is not
    // sound or lacks the episode's name: the name the film list carries.
    let mut claims = true;
    let (mut unique, mut taken_names, mut ambiguous) = (Vec::new(), Vec::new(), Vec::new());
    for (i, lang) in langs.into_iter().enumerate() {
        let first = i == 0;
        let deadline = Instant::now() + TVDB_WAIT;
        let Ok(list) = tvdb
            .series_episode_list(creds, series, Order::Aired.as_tvdb(), lang, deadline)
            .await
        else {
            claims &= !first;
            continue;
        };
        let last = list
            .episodes
            .iter()
            .filter_map(|e| date_of(e.aired.as_deref()))
            .max();
        out.list_aired_until = out.list_aired_until.max(last);
        let episodes = &list.episodes;
        let found = match (req.tvdb_episode, req.tvdb_aired_numbers) {
            (Some(id), _) => episodes.iter().find(|e| e.id == id),
            (None, Some((s, n))) => episodes.iter().find(|e| e.season == s && e.number == n),
            (None, None) => None,
        };
        let Some(e) = found else {
            claims &= !first;
            continue;
        };
        push_year(&mut out.years, e.aired.as_deref());
        push_confirmations(out, e.runtime, e.aired.as_deref(), (e.season, e.number));
        push_title(&mut out.episode_titles, e.name.clone());
        if first_found.is_none() {
            first_found = Some((e.clone(), list.episodes.clone()));
        }
        let sound = sound_list(&list, e);
        claims &= !first || sound;
        let Some(name) = e.name.as_deref() else {
            continue;
        };
        let candidates = episode_name_candidates(name);
        let taken = taken_candidates(episodes, e, &candidates);
        if taken.is_empty() {
            if sound {
                push_new(&mut unique, candidates);
            }
        } else {
            push_new(&mut ambiguous, taken);
            push_new(&mut taken_names, candidates);
        }
    }
    // A name another episode carries in one language's list is not unique,
    // whatever another list says.
    unique.retain(|c| claims && !taken_names.contains(c));
    out.unique_names = unique;
    out.ambiguous_names = ambiguous;
    let own = tvdb_language(&req.lang).unwrap_or("eng");
    for lang in [own, "eng"] {
        let deadline = Instant::now() + TVDB_WAIT;
        if let Ok(info) = tvdb.series_info(creds, series, lang, deadline).await {
            out.series_ended |= info.ended;
            push_title(&mut out.series_titles, Some(info.name));
        }
    }
    first_found
}

/// Days into a year (or before its end) in which an episode may still
/// belong to TMDB's season of the year before (or after).
const YEAR_EDGE_DAYS: i8 = 14;

static BY_DATE: Cached<(u64, u64, String), Option<(u32, u32)>> = Mutex::new(None);

/// TMDB's `(season, episode)` of the TVDB `episode` (of the aired-order
/// `list`) in `series`, by its air date: among TMDB's seasons that started
/// in its year (and in the year before or after when it aired within
/// [`YEAR_EDGE_DAYS`] of the turn of the year), the one episode
/// [`crate::tmdb_episode_map::pick`] finds; `None` when there is none, or
/// one in several seasons. Seasons are read in `lang` (cached like
/// [`season`]); a clear answer, and the answer that there is none, is
/// cached, a failure not.
async fn tmdb_numbers_by_date(
    tmdb: &ScopedTmdb,
    series: u64,
    episode: &Episode,
    list: &[Episode],
    lang: &str,
) -> Option<(u32, u32)> {
    let aired = date_of(episode.aired.as_deref())?;
    let key = (series, episode.id, format!("{aired}|{lang}"));
    cached(&BY_DATE, key, async {
        let d = details(tmdb, MediaKind::Series, series, lang).await?;
        let mut years = vec![aired.year()];
        if aired.month() == 1 && aired.day() <= YEAR_EDGE_DAYS {
            years.push(aired.year() - 1);
        }
        if aired.month() == 12 && aired.day() > 31 - YEAR_EDGE_DAYS {
            years.push(aired.year() + 1);
        }
        let mut found = Vec::new();
        for (number, start) in &d.seasons {
            let starts_then = date_of(start.as_deref()).is_some_and(|s| years.contains(&s.year()));
            if *number == 0 || !starts_then {
                continue;
            }
            let episodes = season(tmdb, series, *number, lang).await?;
            if let Some(n) = crate::tmdb_episode_map::pick(episode, list, &episodes) {
                found.push((*number, n));
            }
        }
        Some(match found.as_slice() {
            [one] => Some(*one),
            _ => None,
        })
    })
    .await
    .flatten()
}

/// Of the episodes of a list, this many in a hundred may have no name of
/// their own (none, or the English one) for the list to show which names
/// are unique.
const MAX_UNNAMED_PERCENT: usize = 5;

/// Whether `list` can show that `episode`'s name is unique in the series:
/// all pages read, the English fallback not failed, the episode's own name
/// in the list's language, and at most [`MAX_UNNAMED_PERCENT`] of the other
/// episodes without one.
fn sound_list(list: &EpisodeList, episode: &Episode) -> bool {
    let unnamed = |e: &Episode| e.name.is_none() || list.named_from_english.contains(&e.id);
    let others = list.episodes.iter().filter(|e| e.id != episode.id);
    let unknown = others.clone().filter(|e| unnamed(e)).count();
    !list.truncated
        && !list.degraded
        && !unnamed(episode)
        && unknown * 100 <= others.count() * MAX_UNNAMED_PERCENT
}

/// The `candidates` of `episode`'s name that another episode of `list` has
/// among its [`episode_name_candidates`].
fn taken_candidates(list: &[Episode], episode: &Episode, candidates: &[String]) -> Vec<String> {
    let mut taken = Vec::new();
    for name in list
        .iter()
        .filter(|other| other.id != episode.id)
        .filter_map(|other| other.name.as_deref())
    {
        let theirs = episode_name_candidates(name);
        push_new(
            &mut taken,
            candidates.iter().filter(|c| theirs.contains(c)).cloned(),
        );
    }
    taken
}

/// The date `2024-03-10`.
fn date_of(date: Option<&str>) -> Option<jiff::civil::Date> {
    date.and_then(|d| d.trim().parse().ok())
}
