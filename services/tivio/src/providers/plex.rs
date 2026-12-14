//! Plex Media Server provider.
//!
//! Lookup strategy: a per-(internal URL, sha256(token)) index built in one pass
//! over all movie and show sections the token can see
//! (`GET /library/sections`, then `GET /library/sections/{key}/all?includeGuids=1`,
//! paged with `X-Plex-Container-Start/Size`), mapping the external `Guid` tags
//! (`imdb://tt...`, `tmdb://...`) to `ratingKey`. `includeGuids=1` is the
//! documented way to expose external ids in list responses; filtering `/all` by
//! an external guid (`?guid=imdb://...`) is not dependable (it targets PMS's own
//! `plex://` primary guid), so it is not used. The index uses the same TTL /
//! stale-while-refresh / single-flight cache as the Jellyfin provider
//! ([`IndexCache`]).
//!
//! A movie lookup is `GET /library/metadata/{ratingKey}` (full `Stream` info);
//! an episode lookup is `GET /library/metadata/{showKey}/allLeaves`, matched on
//! `parentIndex`/`index`, followed by the detail request of the episode. When
//! the search resolved the episode's TVDB id, the same `allLeaves` request
//! asks for the episodes' external ids (`includeGuids=1`) and the episode
//! with `tvdb://<id>` (any season) comes first. Without one, a double
//! episode holding both parts is recognised by TVDB's air date
//! (`originallyAvailableAt`, a day either way) and its length
//! (`duration`); when that is not clear either and the episode at the
//! numbers carries the aired-order TVDB id of another episode, the copy
//! gives nothing ([`super::pick_by_tvdb`]). Without TVDB ids,
//! when the detail fails or runs past [`super::TVDB_STEP_TIMEOUT`], the
//! numbers decide as before. A request by fixed episode id
//! ([`super::ById`]) goes by the id, else the numbers in this source's
//! order, else the double episode; its numbers stand in after an error
//! only when this source's order lists the episode.
//!
//! All API calls go to `internal` with the profile's own restricted token in the
//! `X-Plex-Token` header (a shared user's token only sees shared sections);
//! stream URLs use `public` and carry `X-Plex-Token=` as a query parameter
//! because playback devices need it there. Redirects are never followed (the
//! custom token header would be forwarded to the target) and URLs with tokens
//! are never logged or put into errors.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Client, Url};
use serde::Deserialize;

use super::index_cache::{IndexCache, KindIndex, Warmth};
use super::jellyfin::{endpoint, lang};
use super::{MediaRef, StreamCandidate, StreamProvider};
use crate::net::{self, NetPolicy};

const PAGE_SIZE: usize = 500;
const MAX_PAGES: usize = 100;

pub struct Plex {
    pub internal: Url,
    pub public: Url,
    pub token: String,
    pub cache: Arc<PlexIndexCache>,
    /// Which addresses `internal` may resolve to (see [`crate::net`]).
    pub policy: NetPolicy,
}

/// External-id to ratingKey maps of everything one token can see.
#[derive(Default)]
struct Index {
    movies: KindIndex,
    shows: KindIndex,
}

/// In-memory library indexes, keyed by (internal URL, sha256 of the token).
/// Hold one in the application state and share it between all `Plex` values.
#[derive(Default)]
pub struct PlexIndexCache(IndexCache<Index>);

impl PlexIndexCache {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self(IndexCache::with_ttl(ttl))
    }

    fn warmth(&self, internal: &Url, token: &str) -> Warmth {
        self.0.warmth(internal, token)
    }

    async fn index(
        &self,
        internal: &Url,
        token: &str,
        policy: NetPolicy,
    ) -> anyhow::Result<Arc<Index>> {
        self.0
            .get("Plex", internal, token, move |u, t| async move {
                build_index(&u, &t, policy).await
            })
            .await
    }
}

/// Clients per address policy (and runtime, see [`net::Clients`]);
/// redirects are never followed (the custom token header would be forwarded
/// to the target).
fn client(policy: NetPolicy) -> Client {
    static CLIENTS: net::Clients = net::Clients::new(Duration::from_secs(10));
    CLIENTS.get(policy)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Envelope {
    #[serde(rename = "MediaContainer")]
    container: Container,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Container {
    #[serde(rename = "totalSize")]
    total_size: Option<usize>,
    #[serde(rename = "Directory")]
    directories: Vec<Directory>,
    #[serde(rename = "Metadata")]
    metadata: Vec<Metadata>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Directory {
    key: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Metadata {
    #[serde(rename = "ratingKey")]
    rating_key: String,
    #[serde(rename = "parentIndex")]
    parent_index: Option<u32>,
    index: Option<u32>,
    /// Air date (`1997-07-27`).
    #[serde(rename = "originallyAvailableAt")]
    originally_available_at: Option<String>,
    /// Running time in milliseconds.
    duration: Option<u64>,
    #[serde(rename = "Guid")]
    guids: Vec<Guid>,
    #[serde(rename = "Media")]
    media: Vec<Media>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Guid {
    id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Media {
    width: Option<u32>,
    height: Option<u32>,
    #[serde(rename = "videoResolution")]
    video_resolution: Option<String>,
    #[serde(rename = "Part")]
    parts: Vec<Part>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Part {
    key: String,
    file: Option<String>,
    size: Option<u64>,
    #[serde(rename = "Stream")]
    streams: Vec<Stream>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Stream {
    #[serde(rename = "streamType")]
    stream_type: u8,
    #[serde(rename = "languageCode")]
    language_code: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    #[serde(rename = "DOVIPresent")]
    dovi_present: bool,
    #[serde(rename = "colorTrc")]
    color_trc: Option<String>,
}

/// `GET internal/{segments}?query` with the token in the header; redirects and
/// non-2xx answers are errors that carry no URL.
async fn get(
    internal: &Url,
    token: &str,
    policy: NetPolicy,
    segments: &[&str],
    query: &[(&str, &str)],
) -> anyhow::Result<Container> {
    net::check_url(internal, policy)?;
    let mut url = endpoint(internal, segments);
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let resp = client(policy)
        .get(url)
        .header("X-Plex-Token", token)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("Plex nicht erreichbar")?;
    let status = resp.status();
    if !status.is_success() {
        bail!("Plex antwortete mit {status}");
    }
    let env: Envelope = resp
        .json()
        .await
        .map_err(|e| e.without_url())
        .context("Plex-Antwort nicht lesbar")?;
    Ok(env.container)
}

/// One pass over all movie and show sections; covers IMDb and TMDB ids.
async fn build_index(internal: &Url, token: &str, policy: NetPolicy) -> anyhow::Result<Index> {
    let mut index = Index::default();
    let sections = get(internal, token, policy, &["library", "sections"], &[]).await?;
    let (mut ok, mut failed_count) = (0usize, 0usize);
    for dir in sections.directories {
        if dir.kind != "movie" && dir.kind != "show" {
            continue;
        }
        let kind = if dir.kind == "movie" {
            &mut index.movies
        } else {
            &mut index.shows
        };
        let mut failed = false;
        for page in 0..MAX_PAGES {
            let start = page * PAGE_SIZE;
            let (start_s, size_s) = (start.to_string(), PAGE_SIZE.to_string());
            let c = match get(
                internal,
                token,
                policy,
                &["library", "sections", &dir.key, "all"],
                &[
                    ("includeGuids", "1"),
                    ("X-Plex-Container-Start", &start_s),
                    ("X-Plex-Container-Size", &size_s),
                ],
            )
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    // the error text carries no URL or token
                    tracing::warn!(section = %dir.key, error = %e, "Plex-Bibliothek uebersprungen");
                    failed = true;
                    break;
                }
            };
            let n = c.metadata.len();
            for it in c.metadata {
                for g in &it.guids {
                    let Some((scheme, value)) = g.id.split_once("://") else {
                        continue;
                    };
                    kind.add(scheme, value, &it.rating_key);
                }
            }
            let done = match c.total_size {
                Some(total) => start + n >= total,
                None => n < PAGE_SIZE,
            };
            if n == 0 || done {
                break;
            }
        }
        if failed {
            failed_count += 1;
        } else {
            ok += 1;
        }
    }
    if ok == 0 && failed_count > 0 {
        bail!("Plex: keine Bibliothek lesbar");
    }
    Ok(index)
}

impl Plex {
    async fn get(&self, segments: &[&str], query: &[(&str, &str)]) -> anyhow::Result<Container> {
        get(&self.internal, &self.token, self.policy, segments, query).await
    }

    async fn find_keys(
        &self,
        show: bool,
        imdb: Option<&str>,
        tmdb: Option<u64>,
        tvdb: Option<u64>,
    ) -> anyhow::Result<Vec<String>> {
        let index = self
            .cache
            .index(&self.internal, &self.token, self.policy)
            .await?;
        let kind = if show { &index.shows } else { &index.movies };
        Ok(kind.find(imdb, tmdb, tvdb))
    }

    /// Full item (with streams) by ratingKey, as candidates.
    async fn item_candidates(&self, rating_key: &str) -> anyhow::Result<Vec<StreamCandidate>> {
        let c = self.get(&["library", "metadata", rating_key], &[]).await?;
        Ok(c.metadata
            .iter()
            .filter(|m| m.rating_key == rating_key)
            .flat_map(|m| &m.media)
            .flat_map(|media| media.parts.iter().map(move |p| self.candidate(media, p)))
            .flatten()
            .collect())
    }

    fn candidate(&self, media: &Media, part: &Part) -> Option<StreamCandidate> {
        if !part.key.starts_with('/') || part.key.contains(['?', '#']) {
            return None;
        }
        // part.key is already a percent-encoded server path.
        let mut url = self.public.clone();
        url.set_query(None);
        url.set_fragment(None);
        url.set_path(&format!(
            "{}{}",
            self.public.path().trim_end_matches('/'),
            part.key
        ));
        url.query_pairs_mut()
            .append_pair("X-Plex-Token", &self.token);
        let video = part.streams.iter().find(|s| s.stream_type == 1);
        let mut languages: Vec<String> = Vec::new();
        for s in part.streams.iter().filter(|s| s.stream_type == 2) {
            if let Some(l) = s.language_code.as_deref().and_then(lang)
                && !languages.contains(&l)
            {
                languages.push(l);
            }
        }
        Some(StreamCandidate {
            url: url.into(),
            height: height(media, video),
            hdr: video.and_then(hdr),
            languages,
            size_bytes: part.size,
            filename: part
                .file
                .as_deref()
                .and_then(|p| p.rsplit(['/', '\\']).next())
                .filter(|f| !f.is_empty())
                .map(str::to_string),
            channel: None,
            notes: Vec::new(),
            geo: None,
        })
    }
}

/// The TVDB id among an item's external ids (`tvdb://<id>`).
fn tvdb_guid(guids: &[Guid]) -> Option<u64> {
    guids.iter().find_map(|g| {
        let (scheme, id) = g.id.split_once("://")?;
        if scheme.eq_ignore_ascii_case("tvdb") {
            id.trim().parse().ok()
        } else {
            None
        }
    })
}

/// Height as a 16:9 picture would have it: a 1920x800 scope film is 1080p.
fn height(media: &Media, video: Option<&Stream>) -> Option<u32> {
    let w = media.width.or(video.and_then(|v| v.width));
    let h = media.height.or(video.and_then(|v| v.height)).or_else(|| {
        match media
            .video_resolution
            .as_deref()?
            .to_ascii_lowercase()
            .as_str()
        {
            "4k" => Some(2160),
            "sd" => Some(480),
            r => r.trim_end_matches('p').parse().ok(),
        }
    });
    h.max(w.map(|w| w * 9 / 16))
}

fn hdr(v: &Stream) -> Option<&'static str> {
    if v.dovi_present {
        return Some("DV");
    }
    match v.color_trc.as_deref()?.to_ascii_lowercase().as_str() {
        "smpte2084" | "arib-std-b67" => Some("HDR"),
        _ => None,
    }
}

#[async_trait::async_trait]
impl StreamProvider for Plex {
    async fn warm(&self) -> anyhow::Result<()> {
        self.cache
            .index(&self.internal, &self.token, self.policy)
            .await
            .map(|_| ())
    }

    fn warmth(&self) -> Warmth {
        self.cache.warmth(&self.internal, &self.token)
    }

    async fn series_episodes_with_tvdb(
        &self,
        imdb: Option<&str>,
        tvdb_series: u64,
    ) -> anyhow::Result<Vec<super::LibraryEpisode>> {
        let mut out: Vec<super::LibraryEpisode> = Vec::new();
        for show in self.find_keys(true, imdb, None, Some(tvdb_series)).await? {
            let leaves = self
                .get(
                    &["library", "metadata", &show, "allLeaves"],
                    &[("includeGuids", "1")],
                )
                .await?;
            for e in &leaves.metadata {
                if let (Some(season), Some(episode)) = (e.parent_index, e.index) {
                    let entry = (season, episode, tvdb_guid(&e.guids));
                    if !out.contains(&entry) {
                        out.push(entry);
                    }
                }
            }
        }
        Ok(out)
    }

    async fn series_episodes_dated(
        &self,
        imdb: Option<&str>,
        tmdb: Option<u64>,
        tvdb: Option<u64>,
    ) -> anyhow::Result<Vec<super::DatedEpisode>> {
        let mut out = Vec::new();
        for show in self.find_keys(true, imdb, tmdb, tvdb).await? {
            let leaves = self
                .get(&["library", "metadata", &show, "allLeaves"], &[])
                .await?;
            for e in leaves.metadata {
                if let (Some(season), Some(episode)) = (e.parent_index, e.index) {
                    out.push((season, episode, e.originally_available_at));
                }
            }
        }
        Ok(out)
    }

    async fn refresh_index(&self) {
        if self.cache.0.mark_stale(&self.internal, &self.token) {
            // The index exists, so this serves it and only starts the refresh.
            let _ = self
                .cache
                .index(&self.internal, &self.token, self.policy)
                .await;
        }
    }

    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>> {
        match m {
            MediaRef::Movie { imdb, tmdb } => {
                let mut out = Vec::new();
                for key in self.find_keys(false, imdb.as_deref(), *tmdb, None).await? {
                    out.extend(self.item_candidates(&key).await?);
                }
                Ok(out)
            }
            MediaRef::Episode {
                imdb,
                tmdb,
                season,
                episode,
                tvdb_series,
                tvdb_episode,
                tvdb_aired,
                tvdb_previous,
                tvdb_aired_ids,
                by_id,
            } => {
                // The external ids only when there is a TVDB id to look for.
                let query: &[(&str, &str)] = match tvdb_episode {
                    Some(_) => &[("includeGuids", "1")],
                    None => &[],
                };
                // One limit for the TVDB details of all library copies.
                let tvdb_deadline = tokio::time::Instant::now() + super::TVDB_STEP_TIMEOUT;
                let mut out = Vec::new();
                for show in self
                    .find_keys(true, imdb.as_deref(), *tmdb, *tvdb_series)
                    .await?
                {
                    let leaves = self
                        .get(&["library", "metadata", &show, "allLeaves"], query)
                        .await?;
                    if let Some(tvdb) = *tvdb_episode {
                        let wanted = super::TvdbWanted {
                            tvdb,
                            aired: tvdb_aired.as_deref(),
                            previous: *tvdb_previous,
                            aired_ids: tvdb_aired_ids.as_deref(),
                            requested: (*season, *episode),
                            by_id: by_id
                                .as_ref()
                                .map(|b| super::IdRules::of(b, (*season, *episode))),
                        };
                        let listed: Vec<super::ListedEpisode> = leaves
                            .metadata
                            .iter()
                            .map(|e| super::ListedEpisode {
                                key: &e.rating_key,
                                season: e.parent_index,
                                episode: e.index,
                                tvdb: tvdb_guid(&e.guids),
                                aired: e.originally_available_at.as_deref(),
                                duration: e.duration,
                            })
                            .collect();
                        let step = super::pick_by_tvdb(&listed, &wanted, |key| async move {
                            self.item_candidates(&key).await
                        });
                        let step = tokio::time::timeout_at(tvdb_deadline, step).await;
                        if let Some(found) = super::settle_tvdb("Plex", wanted.requested, step) {
                            out.extend(found);
                            continue;
                        }
                    }
                    // A request by fixed id without numbers in this
                    // source's order: the numbers cannot stand in; with
                    // them, never an episode carrying another id of the
                    // series (the guids are loaded).
                    if by_id.as_ref().is_some_and(|b| !b.numbered) {
                        continue;
                    }
                    let may_take = |e: &Metadata| match (by_id, *tvdb_episode) {
                        (Some(b), Some(wanted)) => b.may_take(wanted, tvdb_guid(&e.guids)),
                        _ => true,
                    };
                    for ep in leaves.metadata.iter().filter(|e| {
                        e.parent_index == Some(*season)
                            && e.index == Some(*episode)
                            && may_take(e)
                            && super::date_fits(
                                *tvdb_episode,
                                tvdb_aired.as_deref(),
                                e.originally_available_at.as_deref(),
                            )
                    }) {
                        out.extend(self.item_candidates(&ep.rating_key).await?);
                    }
                }
                Ok(out)
            }
        }
    }
}

/// Connection test without a token (Plex sources have none; tokens are per
/// profile): `GET /identity` must name the server's machine identifier.
pub async fn probe(internal: &Url, policy: NetPolicy) -> super::Probe {
    #[derive(Deserialize)]
    struct Identity {
        #[serde(rename = "MediaContainer")]
        container: IdentityContainer,
    }
    #[derive(Deserialize)]
    struct IdentityContainer {
        #[serde(rename = "machineIdentifier", default)]
        machine_identifier: String,
    }
    if net::check_url(internal, policy).is_err() {
        return super::Probe::Blocked;
    }
    let result = client(policy)
        .get(endpoint(internal, &["identity"]))
        .header("Accept", "application/json")
        .send()
        .await;
    super::Probe::from_response(result, |id: Identity| {
        if id.container.machine_identifier.is_empty() {
            super::Probe::Unexpected
        } else {
            super::Probe::Connected
        }
    })
    .await
}

/// Result of [`owner_check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerCheck {
    Owner,
    NotOwner,
    /// The server could not be asked (no answer, timeout, blocked address,
    /// redirect or an error status): the UI warns as for an owner token.
    Unknown,
}

/// Whether `token` is the token of the server owner (for the UI warning: a
/// profile should use a restricted shared-user token). Local PMS-only check:
/// `GET /myplex/account` answers 200 to the admin/owner token; shared and
/// managed users get 401/403. But IP-allowlisted or unclaimed servers may
/// answer 200 to any token, so when the body carries `MyPlex.authToken` it must
/// equal `token` (constant-time compare); without that field the status alone
/// decides. 401/403 mean not the owner; any other failure is
/// [`OwnerCheck::Unknown`]. The body is never logged or returned.
pub async fn owner_check(internal: &Url, token: &str, policy: NetPolicy) -> OwnerCheck {
    use sha2::{Digest, Sha256};
    if net::check_url(internal, policy).is_err() {
        return OwnerCheck::Unknown;
    }
    let Ok(resp) = client(policy)
        .get(endpoint(internal, &["myplex", "account"]))
        .header("X-Plex-Token", token)
        .header("Accept", "application/json")
        .send()
        .await
    else {
        return OwnerCheck::Unknown;
    };
    match resp.status() {
        reqwest::StatusCode::OK => {}
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            return OwnerCheck::NotOwner;
        }
        _ => return OwnerCheck::Unknown,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Account {
        #[serde(rename = "MyPlex")]
        my_plex: MyPlex,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct MyPlex {
        #[serde(rename = "authToken")]
        auth_token: Option<String>,
    }
    let acct: Account = resp.json().await.unwrap_or_default();
    let owner = match acct.my_plex.auth_token.filter(|t| !t.is_empty()) {
        // compare fixed-length digests without early exit
        Some(t) => {
            let (a, b) = (Sha256::digest(t), Sha256::digest(token));
            a.iter().zip(b.iter()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
        }
        None => true,
    };
    if owner {
        OwnerCheck::Owner
    } else {
        OwnerCheck::NotOwner
    }
}

/// [`owner_check`] as a yes/no: only a confirmed owner token is `true`.
pub async fn is_owner_token(internal: &Url, token: &str, policy: NetPolicy) -> bool {
    owner_check(internal, token, policy).await == OwnerCheck::Owner
}
