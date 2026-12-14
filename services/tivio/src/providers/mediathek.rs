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

use std::net::IpAddr;

use async_trait::async_trait;

use super::index_cache::Warmth;
use super::{MediaRef, StreamCandidate, StreamProvider};
use crate::AppState;
use crate::mediathek::facts::{self, EpisodeRequest};
use crate::mediathek::filmliste::{Entry, Variant};
use crate::mediathek::index::MediathekIndex;
use crate::mediathek::matcher::{match_episode, match_movie};
use crate::mediathek::normalize::key;
use crate::tmdb::{MediaKind, ScopedTmdb};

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
        let lang = crate::locale::content_language(&self.state).await;
        let entries = match m {
            MediaRef::Movie { imdb, tmdb } => {
                self.movie(&index, imdb.as_deref(), *tmdb, &lang).await
            }
            MediaRef::Episode { .. } => self.episode(&index, m, &lang).await,
        };
        Ok(candidates(&entries))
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
    ) -> Vec<Entry> {
        if !self.tmdb.enabled() {
            return Vec::new();
        }
        let id = match (tmdb, imdb) {
            (Some(id), _) => Some(id),
            (None, Some(imdb)) => self.tmdb.imdb_to_tmdb(imdb, MediaKind::Movie).await,
            (None, None) => None,
        };
        let Some(id) = id else {
            return Vec::new();
        };
        let Some(facts) = facts::movie_facts(&self.tmdb, id, lang).await else {
            return Vec::new();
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
        match_movie(index, &facts, title_unique)
    }

    /// The entries of an episode: series and episode names from TMDB (by
    /// TMDB's numbers) and TVDB (by its ids), each asked with its own ids
    /// only ([`episode_request`]). Nothing when neither can be asked.
    async fn episode(&self, index: &MediathekIndex, m: &MediaRef, lang: &str) -> Vec<Entry> {
        let MediaRef::Episode { imdb, tmdb, .. } = m else {
            return Vec::new();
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
            return Vec::new();
        }
        let tvdb = creds.as_ref().map(|c| (&*self.state.tvdb, c));
        match facts::episode_facts(&self.tmdb, tvdb, &req).await {
            Some(facts) => match_episode(index, &facts),
            None => Vec::new(),
        }
    }
}

/// What TMDB and TVDB are asked for the episode `m` (`tmdb_series`: TMDB's
/// id of the series, if known). TMDB gets the numbers as Xtream takes them:
/// a request by fixed id only with the numbers the add-on resolved to
/// TMDB's ([`super::ById::numbered`]), any other request with its own.
/// TVDB gets its series and episode id, and the aired numbers only of a
/// request whose TVDB ids the add-on looked up by them (never TMDB's).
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
    let numbers = (*season, *episode);
    let numbered = match by_id {
        Some(b) => b.numbered,
        None => true,
    } && *episode > 0;
    let tmdb_numbers = numbered.then_some(numbers);
    let tvdb_aired_numbers =
        (by_id.is_none() && tvdb_series.is_some() && *episode > 0).then_some(numbers);
    EpisodeRequest {
        tmdb_series,
        tmdb_numbers: tmdb_numbers.filter(|_| tmdb_series.is_some()),
        tvdb_series: *tvdb_series,
        tvdb_episode: *tvdb_episode,
        tvdb_aired_numbers,
        lang: lang.to_owned(),
    }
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
/// source) are never touched.
pub(crate) async fn drop_blocked<'a>(
    state: &AppState,
    device: Option<IpAddr>,
    lists: impl IntoIterator<Item = &'a mut Vec<StreamCandidate>>,
) {
    let mut lists: Vec<&mut Vec<StreamCandidate>> = lists.into_iter().collect();
    let restricted = lists.iter().flat_map(|l| l.iter()).any(|c| c.geo.is_some());
    if !restricted {
        return;
    }
    let Some(country) = crate::geo::device_country(state, device).await else {
        return;
    };
    for list in &mut lists {
        list.retain(|c| c.geo.as_ref().is_none_or(|g| g.allows(&country)));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::geo::GeoScope;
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
        // By numbers with TVDB's ids looked up by them: both.
        let r = episode_request(&episode(3, 4, None, Some((10, 20))), Some(7), "de-DE");
        assert_eq!(r.tmdb_series, Some(7));
        assert_eq!(r.tmdb_numbers, Some((3, 4)));
        assert_eq!((r.tvdb_series, r.tvdb_episode), (Some(10), Some(20)));
        assert_eq!(r.tvdb_aired_numbers, Some((3, 4)));
        assert_eq!(r.lang, "de-DE");
        // By TMDB's numbers (no TVDB ids): TMDB only.
        let r = episode_request(&episode(3, 4, None, None), Some(7), "de-DE");
        assert_eq!(r.tmdb_numbers, Some((3, 4)));
        assert_eq!((r.tvdb_series, r.tvdb_aired_numbers), (None, None));
        // By fixed id, TMDB's numbers resolved: TMDB by them, TVDB by id only.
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
            &episode(0, 0, Some(ById::default()), Some((10, 20))),
            Some(7),
            "de-DE",
        );
        assert_eq!(r.tmdb_numbers, None);
        assert_eq!((r.tvdb_episode, r.tvdb_aired_numbers), (Some(20), None));
        // Without TMDB's series no TMDB numbers.
        let r = episode_request(&episode(3, 4, None, None), None, "de-DE");
        assert_eq!((r.tmdb_series, r.tmdb_numbers), (None, None));
    }
}
