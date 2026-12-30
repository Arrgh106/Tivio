//! The Mediathek (ARD, ZDF, 3sat, ARTE, ...) as a stream source: the
//! requested movie or episode is matched against the film list index
//! ([`crate::mediathek`]) by what TMDB and TVDB know of it. A wrong match is
//! worse than none, so every doubt gives no stream.
//!
//! Nothing is fetched on construction and nothing waits for the film list:
//! while no index is built the source answers at once with no streams
//! ("answered, nothing found": the request entries stay as without it).
//! The streams are the broadcasters' own addresses; they never go through
//! Tivio (no play links). Each carries its geo restriction
//! ([`StreamCandidate::geo`]); the add-on drops it for a device in another
//! country ([`drop_blocked`]).

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use super::index_cache::Warmth;
use super::{MediaRef, StreamCandidate, StreamProvider};
use crate::AppState;
use crate::geo::GeoScope;
use crate::mediathek::facts::{self, EpisodeRequest};
use crate::mediathek::filmliste::{Entry, Variant};
use crate::mediathek::index::MediathekIndex;
use crate::mediathek::matcher::{match_episode_explained, match_movie};
use crate::mediathek::normalize::key;
use crate::tmdb::{MediaKind, ScopedTmdb};
use crate::tvdb::Credentials;

/// How long the Mediathek may look a title up (TMDB, TVDB): past it, it
/// answers "nothing found", so it never holds up the other sources' answer
/// or turns it into "no answer" (well within [`crate::addon::SOURCE_TIMEOUT`]).
/// An episode's facts cut off here are still fetched to the end
/// ([`FinishFacts`]).
pub const LOOKUP_BUDGET: Duration = Duration::from_millis(1500);
/// How many series' facts are fetched in the background at once; a further one
/// is left to a later request.
const MAX_BACKGROUND_FETCHES: usize = 4;
/// How long one background fetch may take altogether.
const BACKGROUND_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Mediathek {
    /// The film list index ([`AppState::mediathek_index`]), the server's
    /// content language and Tivio's TVDB access are read per request.
    pub state: AppState,
    /// TMDB with the key of the requesting profile.
    pub tmdb: ScopedTmdb,
}

#[async_trait]
impl StreamProvider for Mediathek {
    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>> {
        let Some(index) = self.state.mediathek_index.current() else {
            return Ok(Vec::new());
        };
        let find = async {
            let lang = crate::locale::content_language(&self.state).await;
            match m {
                MediaRef::Movie { imdb, tmdb } => {
                    self.movie(&index, imdb.as_deref(), *tmdb, &lang).await
                }
                MediaRef::Episode { .. } => self.episode(&index, m, &lang).await,
            }
        };
        let found = tokio::time::timeout(LOOKUP_BUDGET, find)
            .await
            .unwrap_or_else(|_| {
                crate::addon::note_cut_off();
                Err("Zeitlimit")
            });
        match found {
            Ok(entries) => Ok(candidates(&entries)),
            Err(reason) => {
                tracing::debug!(media = %media_id(m), reason, "Mediathek: nichts gefunden");
                Ok(Vec::new())
            }
        }
    }

    /// Asks the refresh loop for the film list while there is none; never
    /// waits for it.
    async fn warm(&self) -> anyhow::Result<()> {
        if self.state.mediathek_index.current().is_none() {
            self.state.mediathek_index.wake();
        }
        Ok(())
    }

    fn warmth(&self) -> Warmth {
        match self.state.mediathek_index.current() {
            Some(_) => Warmth::Ready,
            None => Warmth::Cold,
        }
    }
}

impl Mediathek {
    /// The entries of a movie: TMDB's titles, year and runtime (spec
    /// "Zuordnung", Film). Nothing without TMDB.
    async fn movie(
        &self,
        index: &MediathekIndex,
        imdb: Option<&str>,
        tmdb: Option<u64>,
        lang: &str,
    ) -> Result<Vec<Entry>, &'static str> {
        if !self.tmdb.enabled() {
            return Err("keine Daten");
        }
        let id = match (tmdb, imdb) {
            (Some(id), _) => Some(id),
            (None, Some(imdb)) => self.tmdb.imdb_to_tmdb(imdb, MediaKind::Movie).await,
            (None, None) => None,
        };
        let Some(id) = id else {
            return Err("keine Daten");
        };
        let Some(facts) = facts::movie_facts(&self.tmdb, id, lang).await else {
            return Err("keine Daten");
        };
        // TMDB's search is only asked when the year cannot decide: TMDB
        // has no year, or some entry with the title has none.
        let needs_unique = facts.year.is_none()
            || facts
                .titles
                .iter()
                .any(|t| index.by_title(&key(t)).any(|e| e.year.is_none()));
        let mut title_unique = needs_unique;
        if needs_unique {
            for title in &facts.titles {
                if facts::tmdb_same_title_movies(&self.tmdb, title, lang).await != Some(1) {
                    title_unique = false;
                    break;
                }
            }
        }
        let found = match_movie(index, &facts, title_unique);
        if !found.is_empty() {
            return Ok(found);
        }
        let titled = facts
            .titles
            .iter()
            .any(|t| index.by_title(&key(t)).next().is_some());
        Err(if titled {
            "ohne Bestätigung"
        } else {
            "kein Name passt"
        })
    }

    /// The entries of an episode: series and episode names from TMDB (by
    /// TMDB's numbers) and TVDB (by its ids), each asked with its own ids
    /// only ([`episode_request`]). Nothing when neither can be asked.
    async fn episode(
        &self,
        index: &MediathekIndex,
        m: &MediaRef,
        lang: &str,
    ) -> Result<Vec<Entry>, &'static str> {
        let MediaRef::Episode { imdb, tmdb, .. } = m else {
            return Err("keine Daten");
        };
        let tmdb_series = match (self.tmdb.enabled(), tmdb, imdb) {
            (false, _, _) => None,
            (true, Some(id), _) => Some(*id),
            (true, None, Some(imdb)) => self.tmdb.imdb_to_tmdb(imdb, MediaKind::Series).await,
            (true, None, None) => None,
        };
        let mut req = episode_request(m, tmdb_series, lang);
        let creds = match req.tvdb_series {
            Some(_) => crate::addon::tvdb_credentials(&self.state).await,
            None => None,
        };
        if creds.is_none() {
            req.tvdb_series = None;
        }
        if req.tmdb_series.is_none() && req.tvdb_series.is_none() {
            return Err("keine Daten");
        }
        let tvdb = creds.as_ref().map(|c| (&*self.state.tvdb, c));
        let unfinished = FinishFacts(Some((self, creds.as_ref(), &req)));
        let facts = facts::episode_facts(&self.tmdb, tvdb, &req).await;
        unfinished.done();
        let Some(facts) = facts else {
            return Err("keine Daten");
        };
        match match_episode_explained(index, &facts) {
            (_, Some(reason)) => Err(reason),
            (found, None) => Ok(found),
        }
    }
}

/// The series (TMDB's and TVDB's id, language) whose facts are being fetched
/// in the background.
type Series = (Option<u64>, Option<u64>, String);

static FETCHING: Mutex<Option<HashSet<Series>>> = Mutex::new(None);

/// One series' place in [`FETCHING`], given back on drop (also when the task
/// ends any other way than by finishing).
struct Fetching(Series);

impl Fetching {
    /// `None` while the series is being fetched already, and while
    /// [`MAX_BACKGROUND_FETCHES`] others are.
    fn start(series: Series) -> Option<Self> {
        let mut running = FETCHING.lock().unwrap_or_else(|e| e.into_inner());
        let running = running.get_or_insert_default();
        if running.contains(&series) {
            return None;
        }
        if running.len() >= MAX_BACKGROUND_FETCHES {
            tracing::debug!("Mediathek: zu viele Abrufe im Hintergrund, keiner mehr gestartet");
            return None;
        }
        running.insert(series.clone());
        Some(Self(series))
    }
}

impl Drop for Fetching {
    fn drop(&mut self) {
        let mut running = FETCHING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(running) = running.as_mut() {
            running.remove(&self.0);
        }
    }
}

/// Armed while a request waits for an episode's facts: dropped with the
/// lookup cut off ([`LOOKUP_BUDGET`], or the add-on's own time limit), it
/// fetches them to the end in the background, so the caches have them for the
/// next request. One fetch per series at a time, [`MAX_BACKGROUND_FETCHES`] in
/// all, each [`BACKGROUND_TIMEOUT`] long at most. It takes TMDB's bulk slots,
/// so the requests being answered keep theirs.
struct FinishFacts<'a>(Option<(&'a Mediathek, Option<&'a Credentials>, &'a EpisodeRequest)>);

impl FinishFacts<'_> {
    /// The request got its answer.
    fn done(mut self) {
        self.0 = None;
    }
}

impl Drop for FinishFacts<'_> {
    fn drop(&mut self) {
        let Some((source, creds, req)) = self.0.take() else {
            return;
        };
        // No runtime: it is shutting down.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let series = (req.tmdb_series, req.tvdb_series, req.lang.clone());
        let Some(place) = Fetching::start(series) else {
            return;
        };
        let tmdb = source.tmdb.in_background();
        let tvdb = source.state.tvdb.clone();
        let (creds, req) = (creds.cloned(), req.clone());
        runtime.spawn(async move {
            let _place = place;
            let tvdb = creds.as_ref().map(|c| (&*tvdb, c));
            let fetch = facts::episode_facts(&tmdb, tvdb, &req);
            if !matches!(
                tokio::time::timeout(BACKGROUND_TIMEOUT, fetch).await,
                Ok(Some(_))
            ) {
                tracing::debug!("Mediathek: Folgen-Daten im Hintergrund nicht bekommen");
            }
        });
    }
}

/// The title `m` asks for, for the log: its ids only.
pub(crate) fn media_id(m: &MediaRef) -> String {
    let title = |imdb: &Option<String>, tmdb: &Option<u64>| match (imdb, tmdb) {
        (Some(imdb), _) => imdb.clone(),
        (None, Some(tmdb)) => format!("tmdb:{tmdb}"),
        (None, None) => "?".to_owned(),
    };
    match m {
        MediaRef::Movie { imdb, tmdb } => title(imdb, tmdb),
        MediaRef::Episode {
            imdb,
            tmdb,
            season,
            episode,
            tvdb_series,
            tvdb_episode,
            ..
        } => {
            let series = match (imdb, tmdb, tvdb_series) {
                (None, None, Some(tvdb)) => format!("tvdb:{tvdb}"),
                _ => title(imdb, tmdb),
            };
            match tvdb_episode {
                // A request by fixed id has no numbers.
                Some(id) if *episode == 0 => format!("{series}:tvdb:{id}"),
                _ => format!("{series}:{season}:{episode}"),
            }
        }
    }
}

/// What TMDB and TVDB are asked for the episode `m` (`tmdb_series`: TMDB's
/// id of the series, if known); each service only by its own ids. The
/// add-on hands the Mediathek numbers outside a request by fixed id only
/// when they are TMDB's (an episode of TMDB's list), and a request by fixed
/// id carries TMDB's numbers only when resolved to them
/// ([`super::ById::numbered`]); every other request comes by TVDB id only
/// ([`by_tvdb_id_only`]). So TMDB gets the numbers in exactly those cases,
/// TVDB the episode id; TVDB's aired numbers never reach either.
pub fn episode_request(m: &MediaRef, tmdb_series: Option<u64>, lang: &str) -> EpisodeRequest {
    let MediaRef::Episode {
        season,
        episode,
        tvdb_series,
        tvdb_episode,
        by_id,
        ..
    } = m
    else {
        return EpisodeRequest::default();
    };
    let numbered = by_id.as_ref().is_none_or(|b| b.numbered) && *episode > 0;
    EpisodeRequest {
        tmdb_series,
        tmdb_numbers: (numbered && tmdb_series.is_some()).then_some((*season, *episode)),
        tvdb_series: *tvdb_series,
        tvdb_episode: *tvdb_episode,
        tvdb_aired_numbers: None,
        lang: lang.to_owned(),
    }
}

/// `media` as the Mediathek gets an episode whose numbers are not TMDB's
/// (aired ones, or a request's own): a request by its TVDB id alone, the
/// numbers never used ([`super::ById::numbered`] `false`). Anything else
/// unchanged.
pub(crate) fn by_tvdb_id_only(mut media: MediaRef) -> MediaRef {
    if let MediaRef::Episode { by_id, .. } = &mut media
        && by_id.is_none()
    {
        *by_id = Some(super::ById::default());
    }
    media
}

/// One stream per entry, the normal cut first, then by quality (the add-on
/// keeps this order).
fn candidates(entries: &[Entry]) -> Vec<StreamCandidate> {
    let mut out: Vec<(bool, StreamCandidate)> = entries
        .iter()
        .map(|e| (e.variant != Variant::Normal, candidate(e)))
        .collect();
    out.sort_by_key(|(cut, c)| (*cut, std::cmp::Reverse(c.height)));
    out.into_iter().map(|(_, c)| c).collect()
}

/// The stream of an entry: its best address (HD, normal, small), the height
/// that address names, the channel, the cut and the geo note.
pub fn candidate(e: &Entry) -> StreamCandidate {
    let url = [
        e.url_hd.as_deref(),
        Some(e.url.as_str()),
        e.url_low.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|u| !u.is_empty())
    .unwrap_or_default()
    .to_owned();
    let mut notes: Vec<String> = cut_note(e.variant).map(str::to_owned).into_iter().collect();
    notes.extend(e.geo.hint());
    StreamCandidate {
        height: height_of(&url),
        url,
        hdr: None,
        languages: Vec::new(),
        size_bytes: None,
        filename: None,
        channel: Some(channel_name(&e.channel)),
        notes,
        geo: Some(e.geo.clone()),
    }
}

/// The label note of a cut; none for the normal one.
fn cut_note(v: Variant) -> Option<&'static str> {
    match v {
        Variant::Normal => None,
        Variant::AudioDescription => Some("AD"),
        Variant::PlainLanguage => Some("Klare Sprache"),
        Variant::SignLanguage => Some("DGS"),
        Variant::Original => Some("OV"),
    }
}

/// The channel as the broadcaster writes it (`3Sat` → `3sat`, `ARTE.DE` →
/// `ARTE`); others as the film list has them.
fn channel_name(channel: &str) -> String {
    match channel {
        c if c.eq_ignore_ascii_case("3sat") => "3sat".to_owned(),
        c if c.eq_ignore_ascii_case("ARTE.DE") || c.eq_ignore_ascii_case("ARTE.FR") => {
            "ARTE".to_owned()
        }
        c => c.to_owned(),
    }
}

/// The picture height an address names, if it names one: `1280x720`,
/// ZDF's/3sat's bit rate (`_6660k_p37` → 1080, `_3360k_p36` → 720,
/// `_2360k_p35` → 540, lower → 360) or a height token (`_1080p`, `-720`).
pub fn height_of(url: &str) -> Option<u32> {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let tokens: Vec<&str> = name.split(['_', '-', '.']).collect();
    for t in &tokens {
        if let Some((w, h)) = t.split_once('x')
            && number(w).is_some()
            && let Some(h) = number(h).filter(|h| (144..=4320).contains(h))
        {
            return Some(h);
        }
    }
    for pair in tokens.windows(2) {
        let profile = pair[1]
            .strip_prefix('p')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        if let (Some(kbit), true) = (pair[0].strip_suffix('k').and_then(number), profile) {
            return Some(match kbit {
                6000.. => 1080,
                3000.. => 720,
                2000.. => 540,
                _ => 360,
            });
        }
    }
    tokens
        .iter()
        .filter_map(|t| number(t.strip_suffix('p').unwrap_or(t)))
        .find(|h| matches!(h, 2160 | 1080 | 720 | 576 | 540 | 480 | 360))
}

/// Non-empty ASCII digits.
fn number(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// Drops the streams of `lists` the device at `device` may not play (spec
/// "Geosperre"). The device's country is only looked up when some stream
/// has a restriction, once; when it cannot be told every stream stays (its
/// label names the restriction). Streams without restriction (every other
/// source) are never touched. The stream list and every "is it available"
/// answer go by this rule ([`Reach`]).
pub(crate) async fn drop_blocked<'a>(
    state: &AppState,
    media: &str,
    device: Option<IpAddr>,
    lists: impl IntoIterator<Item = &'a mut Vec<StreamCandidate>>,
) {
    let mut lists: Vec<&mut Vec<StreamCandidate>> = lists.into_iter().collect();
    let restricted = lists
        .iter()
        .flat_map(|l| l.iter())
        .any(|c| matches!(c.geo, Some(GeoScope::Only(_))));
    if !restricted {
        return;
    }
    let country = crate::geo::device_country(state, device).await;
    let mut dropped = false;
    for list in &mut lists {
        let before = list.len();
        list.retain(|c| keeps(c.geo.as_ref(), country.as_deref()));
        dropped |= list.len() < before;
    }
    // Only the Mediathek's streams carry a restriction.
    if dropped {
        tracing::debug!(media, reason = "Geosperre", "Mediathek: Streams entfernt");
    }
}

/// Whether a stream restricted to `geo` (`None`: no restriction) is offered
/// to a device in `country` (`None`: unknown, then it is).
fn keeps(geo: Option<&GeoScope>, country: Option<&str>) -> bool {
    match (geo, country) {
        (Some(geo), Some(country)) => geo.allows(country),
        _ => true,
    }
}

/// Where the streams a search found may be played, without the streams:
/// what a cached availability keeps, so the device decides later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reach {
    /// Some stream has no restriction.
    anywhere: bool,
    /// The restrictions of the other streams.
    only: Vec<GeoScope>,
}

impl Reach {
    pub(crate) fn of<'a>(lists: impl IntoIterator<Item = &'a Vec<StreamCandidate>>) -> Reach {
        let mut reach = Reach::default();
        for c in lists.into_iter().flatten() {
            match &c.geo {
                None | Some(GeoScope::Unrestricted) => reach.anywhere = true,
                Some(geo) if !reach.only.contains(geo) => reach.only.push(geo.clone()),
                Some(_) => {}
            }
        }
        reach
    }

    /// Some stream was found at all.
    pub(crate) fn found(&self) -> bool {
        self.anywhere || !self.only.is_empty()
    }

    /// Whether the device at `device` keeps some stream, by the rule of
    /// [`drop_blocked`]; its country is only looked up when that decides.
    pub(crate) async fn playable_from(&self, state: &AppState, device: Option<IpAddr>) -> bool {
        if self.anywhere {
            return true;
        }
        if self.only.is_empty() {
            return false;
        }
        let country = crate::geo::device_country(state, device).await;
        self.only
            .iter()
            .any(|geo| keeps(Some(geo), country.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::providers::{ById, label};

    fn entry(variant: Variant, url: &str, hd: Option<&str>, geo: GeoScope) -> Entry {
        Entry {
            channel: Arc::from("3Sat"),
            topic: Arc::from("Spielfilm"),
            title: "8 Mile".into(),
            key_title: "8 mile".into(),
            key_topic: "spielfilm".into(),
            key_episode: "8 mile".into(),
            year: Some(2002),
            aired: None,
            duration_secs: 6353,
            geo,
            variant,
            url: url.into(),
            url_hd: hd.map(str::to_owned),
            url_low: None,
            subtitle: None,
        }
    }

    fn dach() -> GeoScope {
        GeoScope::Only(vec!["DE".into(), "AT".into(), "CH".into()])
    }

    #[test]
    fn heights_from_addresses() {
        let zdf = "https://nrodlzdf-a.akamaihd.net/dach/3sat/x/261004_8_mile_spielfilm";
        assert_eq!(height_of(&format!("{zdf}_6660k_p37v17.mp4")), Some(1080));
        assert_eq!(height_of(&format!("{zdf}_3360k_p36v17.mp4")), Some(720));
        assert_eq!(height_of(&format!("{zdf}_2328k_p35v13.mp4")), Some(540));
        assert_eq!(height_of(&format!("{zdf}_808k_p11v17.mp4")), Some(360));
        assert_eq!(
            height_of("https://x/5163_23545_sendeton_1280x720-50p-3200kbit.mp4"),
            Some(720)
        );
        assert_eq!(height_of("https://x/film_1080p.mp4"), Some(1080));
        assert_eq!(height_of("https://x/film-720.mp4?x=1080"), Some(720));
        assert_eq!(
            height_of("https://x/TV-20261208-1603-4400.webxl.h264.mp4"),
            None
        );
        assert_eq!(height_of("https://x/1751869_20433554.mp4"), None);
        assert_eq!(height_of(""), None);
    }

    #[test]
    fn candidate_takes_the_best_address_and_notes() {
        let e = entry(
            Variant::AudioDescription,
            "https://x/a_3360k_p36v17.mp4",
            Some("https://x/a_6660k_p37v17.mp4"),
            dach(),
        );
        let c = candidate(&e);
        assert_eq!(c.url, "https://x/a_6660k_p37v17.mp4");
        assert_eq!(c.height, Some(1080));
        assert_eq!(c.channel.as_deref(), Some("3sat"));
        assert_eq!(c.notes, ["AD", "nur DACH"]);
        assert_eq!(c.geo, Some(dach()));
        assert!(c.languages.is_empty());
        assert_eq!(
            label("Mediathek", &c),
            "Mediathek · 3sat · 1080p · AD · nur DACH"
        );
        let plain = candidate(&entry(
            Variant::Normal,
            "https://x/b.mp4",
            None,
            GeoScope::Unrestricted,
        ));
        assert_eq!(plain.url, "https://x/b.mp4");
        assert_eq!(label("Mediathek", &plain), "Mediathek · 3sat");
        assert_eq!(plain.geo, Some(GeoScope::Unrestricted));
    }

    #[test]
    fn normal_cut_first_then_quality() {
        let entries = [
            entry(Variant::Original, "https://x/o_6660k_p37.mp4", None, dach()),
            entry(Variant::Normal, "https://x/n_3360k_p36.mp4", None, dach()),
            entry(Variant::Normal, "https://x/h_6660k_p37.mp4", None, dach()),
        ];
        let urls: Vec<String> = candidates(&entries).into_iter().map(|c| c.url).collect();
        assert_eq!(
            urls,
            [
                "https://x/h_6660k_p37.mp4",
                "https://x/n_3360k_p36.mp4",
                "https://x/o_6660k_p37.mp4"
            ]
        );
    }

    #[test]
    fn reach_of_found_streams() {
        let restricted = candidate(&entry(Variant::Normal, "https://x/a.mp4", None, dach()));
        let free = candidate(&entry(
            Variant::Normal,
            "https://x/b.mp4",
            None,
            GeoScope::Unrestricted,
        ));
        let mut other = free.clone();
        other.geo = None;
        assert!(Reach::of([&vec![free]]).anywhere);
        assert_eq!(Reach::of([&vec![]]), Reach::default());
        assert!(!Reach::default().found());
        let only = Reach::of([&vec![restricted.clone()], &vec![restricted.clone()]]);
        assert!(only.found() && !only.anywhere);
        assert_eq!(only.only, [dach()]);
        assert!(Reach::of([&vec![restricted, other]]).anywhere);
        assert!(keeps(Some(&GeoScope::Unrestricted), Some("US")));
        assert!(!keeps(Some(&dach()), Some("FR")));
        assert!(keeps(Some(&dach()), None));
        assert!(keeps(None, Some("FR")));
    }

    #[test]
    fn channel_names() {
        assert_eq!(channel_name("3Sat"), "3sat");
        assert_eq!(channel_name("ARTE.DE"), "ARTE");
        assert_eq!(channel_name("ARTE.FR"), "ARTE");
        assert_eq!(channel_name("ZDF"), "ZDF");
    }

    fn episode(
        season: u32,
        number: u32,
        by_id: Option<ById>,
        tvdb: Option<(u64, u64)>,
    ) -> MediaRef {
        MediaRef::Episode {
            imdb: Some("tt1".into()),
            tmdb: None,
            season,
            episode: number,
            tvdb_series: tvdb.map(|t| t.0),
            tvdb_episode: tvdb.map(|t| t.1),
            tvdb_aired: None,
            tvdb_previous: None,
            tvdb_aired_ids: None,
            by_id,
        }
    }

    #[test]
    fn each_service_gets_its_own_ids() {
        // TMDB's numbers (an episode of TMDB's list): TMDB by them.
        let r = episode_request(&episode(3, 4, None, None), Some(7), "de-DE");
        assert_eq!(r.tmdb_series, Some(7));
        assert_eq!(r.tmdb_numbers, Some((3, 4)));
        assert_eq!((r.tvdb_series, r.tvdb_aired_numbers), (None, None));
        assert_eq!(r.lang, "de-DE");
        // Aired numbers with TVDB's ids: TVDB by id only, TMDB not by numbers.
        let aired = by_tvdb_id_only(episode(3, 4, None, Some((10, 20))));
        let r = episode_request(&aired, Some(7), "de-DE");
        assert_eq!(r.tmdb_numbers, None);
        assert_eq!((r.tvdb_series, r.tvdb_episode), (Some(10), Some(20)));
        assert_eq!(r.tvdb_aired_numbers, None);
        // Aired numbers without TVDB: nothing to ask by numbers at all.
        let r = episode_request(
            &by_tvdb_id_only(episode(3, 4, None, None)),
            Some(7),
            "de-DE",
        );
        assert_eq!((r.tmdb_numbers, r.tvdb_episode), (None, None));
        // By fixed id, resolved to TMDB's numbers: TMDB by them, TVDB by id.
        let resolved = ById {
            numbered: true,
            ..ById::default()
        };
        let r = episode_request(
            &episode(2, 5, Some(resolved), Some((10, 20))),
            Some(7),
            "de-DE",
        );
        assert_eq!(r.tmdb_numbers, Some((2, 5)));
        assert_eq!(r.tvdb_episode, Some(20));
        assert_eq!(r.tvdb_aired_numbers, None);
        // By fixed id without TMDB's numbers: TVDB by id only.
        let r = episode_request(
            &episode(1, 2, Some(ById::default()), Some((10, 20))),
            Some(7),
            "de-DE",
        );
        assert_eq!(r.tmdb_numbers, None);
        assert_eq!(r.tvdb_episode, Some(20));
        // Without TMDB's series no TMDB numbers.
        let r = episode_request(&episode(3, 4, None, None), None, "de-DE");
        assert_eq!((r.tmdb_series, r.tmdb_numbers), (None, None));
        // A request by fixed id stays as it is; a movie too.
        let fixed = episode(1, 2, Some(resolved_clone()), Some((10, 20)));
        assert_eq!(by_tvdb_id_only(fixed.clone()), fixed);
    }

    fn resolved_clone() -> ById {
        ById {
            numbered: true,
            ..ById::default()
        }
    }
}
