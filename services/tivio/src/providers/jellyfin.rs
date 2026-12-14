//! Jellyfin provider.
//!
//! API notes (OpenAPI 12.4.0, <https://api.jellyfin.org/>): `GET /Items` has no
//! documented filter that matches a provider-id *value*, so one paged pass over
//! `IncludeItemTypes=Movie,Series` with `Fields=ProviderIds` builds an in-memory
//! index (provider id -> item id) per user, cached by [`JellyfinIndexCache`]
//! (TTL, stale-while-refresh, single-flight). A movie lookup is then one `ids=`
//! request (with `MediaSources`/`MediaStreams`); an episode lookup is
//! `GET /Shows/{seriesId}/Episodes?season=N`, matched on `IndexNumber`. When
//! the search resolved the episode's TVDB id, the episode carrying it
//! (`ProviderIds.Tvdb`, any season) comes first: a light list of all
//! episodes, then the detail request of the match. Without one, a double
//! episode holding both parts is recognised by TVDB's air date
//! (`PremiereDate`, a day either way) and its length (`RunTimeTicks`);
//! when that is not clear either and the episode at the numbers carries
//! the aired-order TVDB id of another episode, the copy gives nothing ([`super::pick_by_tvdb`]). Without TVDB ids in
//! the library, on an error or past [`super::TVDB_STEP_TIMEOUT`] the
//! numbers decide as before. A request by fixed episode id
//! ([`super::ById`]) always reads the light list: the id, else the numbers
//! in this source's order, else the double episode; its numbers stand in
//! after an error only when this source's order lists the episode.
//!
//! All API calls go to `internal` with the profile's own user token in the
//! `Authorization` header; stream URLs use `public` and carry `api_key=` because
//! playback devices need it in the URL. URLs with tokens are never logged.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Client, Url};
use serde::Deserialize;

use super::index_cache::{IndexCache, KindIndex, Warmth};
use super::{MediaRef, StreamCandidate, StreamProvider};
use crate::net::{self, NetPolicy};

const PAGE_SIZE: usize = 500;
const MAX_PAGES: usize = 100;
/// The fields of a detail request (streams of the item).
const DETAIL_FIELDS: &str = "MediaSources,MediaStreams,ProviderIds";

pub struct Jellyfin {
    pub internal: Url,
    pub public: Url,
    pub token: String,
    pub cache: Arc<JellyfinIndexCache>,
    /// Which addresses `internal` may resolve to (see [`crate::net`]).
    pub policy: NetPolicy,
}

/// Provider-id to item-id maps of one user's library.
#[derive(Default)]
struct Index {
    movies: KindIndex,
    series: KindIndex,
}

/// In-memory library indexes, keyed by (internal URL, sha256 of the user token);
/// the clear token is never a key. Hold one in the application state and share
/// it between all `Jellyfin` values.
#[derive(Default)]
pub struct JellyfinIndexCache(IndexCache<Index>);

impl JellyfinIndexCache {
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
            .get("Jellyfin", internal, token, move |u, t| async move {
                build_index(&u, &t, policy).await
            })
            .await
    }
}

/// One paged pass over movies and series; covers IMDb and TMDB ids.
async fn build_index(internal: &Url, token: &str, policy: NetPolicy) -> anyhow::Result<Index> {
    let mut index = Index::default();
    for page in 0..MAX_PAGES {
        let start = (page * PAGE_SIZE).to_string();
        let limit = PAGE_SIZE.to_string();
        let r = get_items(
            internal,
            token,
            policy,
            &["Items"],
            &[
                ("includeItemTypes", "Movie,Series"),
                ("recursive", "true"),
                ("fields", "ProviderIds"),
                ("sortBy", "SortName,ProductionYear"),
                ("sortOrder", "Ascending"),
                ("enableUserData", "false"),
                ("enableImages", "false"),
                ("startIndex", &start),
                ("limit", &limit),
            ],
        )
        .await?;
        let n = r.items.len();
        for it in r.items {
            let kind = match it.kind.as_str() {
                "Movie" => &mut index.movies,
                "Series" => &mut index.series,
                _ => continue,
            };
            for (k, v) in &it.provider_ids {
                kind.add(k, v, &it.id);
            }
        }
        if n < PAGE_SIZE {
            break;
        }
    }
    Ok(index)
}

async fn get_items(
    internal: &Url,
    token: &str,
    policy: NetPolicy,
    segments: &[&str],
    query: &[(&str, &str)],
) -> anyhow::Result<ItemsResult> {
    net::check_url(internal, policy)?;
    let mut url = endpoint(internal, segments);
    url.query_pairs_mut().extend_pairs(query);
    let resp = client(policy)
        .get(url)
        .header("Authorization", auth_header(token))
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("Jellyfin nicht erreichbar")?;
    let status = resp.status();
    if !status.is_success() {
        bail!("Jellyfin antwortete mit {status}");
    }
    resp.json()
        .await
        .map_err(|e| e.without_url())
        .context("Jellyfin-Antwort nicht lesbar")
}

/// Clients per address policy (and runtime, see [`net::Clients`]);
/// redirects are never followed (the token header would travel along).
fn client(policy: NetPolicy) -> Client {
    static CLIENTS: net::Clients = net::Clients::new(Duration::from_secs(10));
    CLIENTS.get(policy)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct ItemsResult {
    items: Vec<Item>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Item {
    id: String,
    #[serde(rename = "Type")]
    kind: String,
    index_number: Option<u32>,
    parent_index_number: Option<u32>,
    provider_ids: std::collections::HashMap<String, String>,
    /// Air date (`1997-07-27T00:00:00.0000000Z`); part of every item, no
    /// `fields` value needed.
    premiere_date: Option<String>,
    /// Running time in ticks of 100 ns; part of every item as well.
    run_time_ticks: Option<u64>,
    media_sources: Vec<MediaSource>,
}

impl Item {
    /// The TVDB id in the item's provider ids.
    fn tvdb(&self) -> Option<u64> {
        self.provider_ids
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("tvdb"))
            .and_then(|(_, v)| v.trim().parse().ok())
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct MediaSource {
    id: String,
    path: Option<String>,
    size: Option<u64>,
    media_streams: Vec<MediaStream>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct MediaStream {
    #[serde(rename = "Type")]
    kind: String,
    language: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    video_range_type: Option<String>,
}

pub(super) fn endpoint(base: &Url, segments: &[&str]) -> Url {
    let mut u = base.clone();
    u.set_query(None);
    if let Ok(mut s) = u.path_segments_mut() {
        s.pop_if_empty().extend(segments);
    }
    u
}

fn auth_header(token: &str) -> String {
    format!("MediaBrowser Token=\"{token}\"")
}

impl Jellyfin {
    async fn get(&self, segments: &[&str], query: &[(&str, &str)]) -> anyhow::Result<ItemsResult> {
        get_items(&self.internal, &self.token, self.policy, segments, query).await
    }

    /// Looks all item ids (one per library copy) up in the (cached) index.
    async fn find_ids(
        &self,
        series: bool,
        imdb: Option<&str>,
        tmdb: Option<u64>,
        tvdb: Option<u64>,
    ) -> anyhow::Result<Vec<String>> {
        let index = self
            .cache
            .index(&self.internal, &self.token, self.policy)
            .await?;
        let kind = if series { &index.series } else { &index.movies };
        Ok(kind.find(imdb, tmdb, tvdb))
    }

    /// The candidates of the items with id `id`.
    async fn detail_candidates(&self, id: &str) -> anyhow::Result<Vec<StreamCandidate>> {
        let r = self
            .get(&["Items"], &[("ids", id), ("fields", DETAIL_FIELDS)])
            .await?;
        Ok(r.items
            .iter()
            .filter(|i| i.id == id)
            .flat_map(|i| self.candidates(i))
            .collect())
    }

    /// The light list of all episodes of the library copy `series` (with
    /// provider ids, without images and user data).
    async fn episode_list(&self, series: &str) -> anyhow::Result<ItemsResult> {
        self.get(
            &["Shows", series, "Episodes"],
            &[
                ("fields", "ProviderIds"),
                ("enableImages", "false"),
                ("enableUserData", "false"),
            ],
        )
        .await
    }

    /// The TVDB step for one library copy `series` of the show (see
    /// [`super::pick_by_tvdb`]): a light list of all its episodes, then the
    /// detail of the match. `None` when the numbers decide, also on any
    /// error and after `deadline`.
    async fn episodes_by_tvdb(
        &self,
        series: &str,
        wanted: &super::TvdbWanted<'_>,
        deadline: tokio::time::Instant,
    ) -> Option<Vec<StreamCandidate>> {
        let step = async {
            let list = self.episode_list(series).await?;
            let listed: Vec<super::ListedEpisode> = list
                .items
                .iter()
                .map(|i| super::ListedEpisode {
                    key: &i.id,
                    season: i.parent_index_number,
                    episode: i.index_number,
                    tvdb: i.tvdb(),
                    aired: i.premiere_date.as_deref(),
                    duration: i.run_time_ticks,
                })
                .collect();
            super::pick_by_tvdb(&listed, wanted, |id| async move {
                self.detail_candidates(&id).await
            })
            .await
        };
        let step = tokio::time::timeout_at(deadline, step).await;
        super::settle_tvdb("Jellyfin", wanted.requested, step)
    }

    fn candidates(&self, item: &Item) -> Vec<StreamCandidate> {
        item.media_sources
            .iter()
            .map(|ms| {
                let mut url = endpoint(&self.public, &["Videos", &item.id, "stream"]);
                url.query_pairs_mut()
                    .append_pair("static", "true")
                    .append_pair("mediaSourceId", &ms.id)
                    .append_pair("api_key", &self.token);
                let video = ms.media_streams.iter().find(|s| s.kind == "Video");
                let mut languages: Vec<String> = Vec::new();
                for s in ms.media_streams.iter().filter(|s| s.kind == "Audio") {
                    if let Some(l) = s.language.as_deref().and_then(lang)
                        && !languages.contains(&l)
                    {
                        languages.push(l);
                    }
                }
                StreamCandidate {
                    url: url.into(),
                    height: video.and_then(effective_height),
                    hdr: video.and_then(|v| hdr(v.video_range_type.as_deref()?)),
                    languages,
                    size_bytes: ms.size,
                    filename: ms
                        .path
                        .as_deref()
                        .and_then(|p| p.rsplit(['/', '\\']).next())
                        .filter(|f| !f.is_empty())
                        .map(str::to_string),
                    channel: None,
                    notes: Vec::new(),
                    geo: None,
                }
            })
            .collect()
    }
}

/// Height as a 16:9 picture would have it: a 1920x800 scope film is 1080p.
fn effective_height(v: &MediaStream) -> Option<u32> {
    let by_width = v.width.map(|w| w * 9 / 16);
    v.height.max(by_width)
}

fn hdr(range_type: &str) -> Option<&'static str> {
    match range_type {
        t if t.starts_with("DOVI") => Some("DV"),
        "HDR10" | "HDR10Plus" | "HLG" => Some("HDR"),
        _ => None,
    }
}

/// ISO 639-2 (or -1) to lower-case two-letter code where known.
pub(super) fn lang(code: &str) -> Option<String> {
    let c = code.to_ascii_lowercase();
    let mapped = match c.as_str() {
        "" | "und" | "zxx" | "mul" => return None,
        "ger" | "deu" => "de",
        "eng" => "en",
        "fre" | "fra" => "fr",
        "spa" => "es",
        "ita" => "it",
        "jpn" => "ja",
        "dut" | "nld" => "nl",
        "por" => "pt",
        "rus" => "ru",
        "tur" => "tr",
        "pol" => "pl",
        "kor" => "ko",
        "chi" | "zho" => "zh",
        _ => return Some(c),
    };
    Some(mapped.to_string())
}

#[async_trait::async_trait]
impl StreamProvider for Jellyfin {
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
        for series in self.find_ids(true, imdb, None, Some(tvdb_series)).await? {
            for i in self.episode_list(&series).await?.items {
                if let (Some(season), Some(episode)) = (i.parent_index_number, i.index_number) {
                    let entry = (season, episode, i.tvdb());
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
        for series in self.find_ids(true, imdb, tmdb, tvdb).await? {
            for i in self.episode_list(&series).await?.items {
                if let (Some(season), Some(episode)) = (i.parent_index_number, i.index_number) {
                    out.push((season, episode, i.premiere_date.clone()));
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
                for id in self.find_ids(false, imdb.as_deref(), *tmdb, None).await? {
                    out.extend(self.detail_candidates(&id).await?);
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
                let requested = (*season, *episode);
                // One limit for the TVDB requests of all library copies.
                let tvdb_deadline = tokio::time::Instant::now() + super::TVDB_STEP_TIMEOUT;
                let season = season.to_string();
                let mut out = Vec::new();
                for series in self
                    .find_ids(true, imdb.as_deref(), *tmdb, *tvdb_series)
                    .await?
                {
                    if let Some(tvdb) = *tvdb_episode {
                        let wanted = super::TvdbWanted {
                            tvdb,
                            aired: tvdb_aired.as_deref(),
                            previous: *tvdb_previous,
                            aired_ids: tvdb_aired_ids.as_deref(),
                            requested,
                            by_id: by_id.as_ref().map(|b| super::IdRules::of(b, requested)),
                        };
                        if let Some(found) =
                            self.episodes_by_tvdb(&series, &wanted, tvdb_deadline).await
                        {
                            out.extend(found);
                            continue;
                        }
                    }
                    // A request by fixed id goes by the numbers after a
                    // failed TVDB step only when they are this source's
                    // own (its order detected on it), and never to an
                    // episode carrying another id of the series.
                    if by_id.as_ref().is_some_and(|b| !b.numbered || !b.own_order) {
                        continue;
                    }
                    let r = self
                        .get(
                            &["Shows", &series, "Episodes"],
                            &[("season", &season), ("fields", DETAIL_FIELDS)],
                        )
                        .await?;
                    let may_take = |i: &Item| match (by_id, *tvdb_episode) {
                        (Some(b), Some(wanted)) => b.may_take(wanted, i.tvdb()),
                        _ => true,
                    };
                    out.extend(
                        r.items
                            .iter()
                            .filter(|i| {
                                i.index_number == Some(*episode)
                                    && may_take(i)
                                    && super::date_fits(
                                        *tvdb_episode,
                                        tvdb_aired.as_deref(),
                                        i.premiere_date.as_deref(),
                                    )
                            })
                            .flat_map(|i| self.candidates(i)),
                    );
                }
                Ok(out)
            }
        }
    }
}

/// Connection test with the admin key: `GET /Users` must answer with a list.
pub async fn probe(internal: &Url, admin_key: &str, policy: NetPolicy) -> super::Probe {
    #[derive(Deserialize)]
    struct AnyUser {}
    if net::check_url(internal, policy).is_err() {
        return super::Probe::Blocked;
    }
    let result = client(policy)
        .get(endpoint(internal, &["Users"]))
        .header("Authorization", auth_header(admin_key))
        .send()
        .await;
    super::Probe::from_response(result, |_: Vec<AnyUser>| super::Probe::Connected).await
}

/// All users of the server (admin key). Returns `(id, name)`.
pub async fn list_users(
    internal: &Url,
    admin_key: &str,
    policy: NetPolicy,
) -> anyhow::Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct User {
        id: String,
        name: String,
    }
    net::check_url(internal, policy)?;
    let resp = client(policy)
        .get(endpoint(internal, &["Users"]))
        .header("Authorization", auth_header(admin_key))
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("Jellyfin nicht erreichbar")?;
    let status = resp.status();
    if !status.is_success() {
        bail!("Jellyfin antwortete mit {status}");
    }
    let users: Vec<User> = resp
        .json()
        .await
        .map_err(|e| e.without_url())
        .context("Jellyfin-Antwort nicht lesbar")?;
    Ok(users.into_iter().map(|u| (u.id, u.name)).collect())
}

/// Logs in by name and returns the user's access token. The password is not kept.
pub async fn user_token(
    internal: &Url,
    username: &str,
    password: &str,
    policy: NetPolicy,
) -> anyhow::Result<String> {
    Ok(login(internal, username, password, policy).await?.1)
}

/// Logs in by name and returns `(user id, access token)`. The password is
/// not kept.
pub async fn login(
    internal: &Url,
    username: &str,
    password: &str,
    policy: NetPolicy,
) -> anyhow::Result<(String, String)> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Auth {
        user: AuthUser,
        access_token: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct AuthUser {
        id: String,
    }
    net::check_url(internal, policy)?;
    let resp = client(policy)
        .post(endpoint(internal, &["Users", "AuthenticateByName"]))
        .header(
            "Authorization",
            "MediaBrowser Client=\"Tivio\", Device=\"Tivio\", DeviceId=\"tivio\", Version=\"0.1\"",
        )
        .json(&serde_json::json!({"Username": username, "Pw": password}))
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("Jellyfin nicht erreichbar")?;
    let status = resp.status();
    if !status.is_success() {
        bail!("Jellyfin-Anmeldung fehlgeschlagen ({status})");
    }
    let a: Auth = resp
        .json()
        .await
        .map_err(|e| e.without_url())
        .context("Jellyfin-Antwort nicht lesbar")?;
    Ok((a.user.id, a.access_token))
}
