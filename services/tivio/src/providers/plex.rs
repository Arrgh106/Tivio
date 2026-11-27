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
//! `parentIndex`/`index`, followed by the detail request of the episode.
//!
//! All API calls go to `internal` with the profile's own restricted token in the
//! `X-Plex-Token` header (a shared user's token only sees shared sections);
//! stream URLs use `public` and carry `X-Plex-Token=` as a query parameter
//! because playback devices need it there. Redirects are never followed (the
//! custom token header would be forwarded to the target) and URLs with tokens
//! are never logged or put into errors.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Client, Url, redirect};
use serde::Deserialize;

use super::index_cache::IndexCache;
use super::jellyfin::{endpoint, lang};
use super::{MediaRef, StreamCandidate, StreamProvider};

const PAGE_SIZE: usize = 500;
const MAX_PAGES: usize = 100;

pub struct Plex {
    pub internal: Url,
    pub public: Url,
    pub token: String,
    pub cache: Arc<PlexIndexCache>,
}

#[derive(Default)]
struct KindIndex {
    imdb: HashMap<String, String>,
    tmdb: HashMap<String, String>,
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

    async fn index(&self, internal: &Url, token: &str) -> anyhow::Result<Arc<Index>> {
        self.0
            .get("Plex", internal, token, |u, t| async move {
                build_index(&u, &t).await
            })
            .await
    }
}

fn client() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(redirect::Policy::none())
            .build()
            .expect("reqwest client")
    })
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
    segments: &[&str],
    query: &[(&str, &str)],
) -> anyhow::Result<Container> {
    let mut url = endpoint(internal, segments);
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let resp = client()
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
async fn build_index(internal: &Url, token: &str) -> anyhow::Result<Index> {
    let mut index = Index::default();
    let sections = get(internal, token, &["library", "sections"], &[]).await?;
    for dir in sections.directories {
        if dir.kind != "movie" && dir.kind != "show" {
            continue;
        }
        let kind = if dir.kind == "movie" {
            &mut index.movies
        } else {
            &mut index.shows
        };
        for page in 0..MAX_PAGES {
            let start = page * PAGE_SIZE;
            let (start_s, size_s) = (start.to_string(), PAGE_SIZE.to_string());
            let c = get(
                internal,
                token,
                &["library", "sections", &dir.key, "all"],
                &[
                    ("includeGuids", "1"),
                    ("X-Plex-Container-Start", &start_s),
                    ("X-Plex-Container-Size", &size_s),
                ],
            )
            .await?;
            let n = c.metadata.len();
            for it in c.metadata {
                for g in &it.guids {
                    let Some((scheme, value)) = g.id.split_once("://") else {
                        continue;
                    };
                    let map = match scheme.to_ascii_lowercase().as_str() {
                        "imdb" => &mut kind.imdb,
                        "tmdb" => &mut kind.tmdb,
                        _ => continue,
                    };
                    map.entry(value.to_ascii_lowercase())
                        .or_insert_with(|| it.rating_key.clone());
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
    }
    Ok(index)
}

impl Plex {
    async fn get(&self, segments: &[&str]) -> anyhow::Result<Container> {
        get(&self.internal, &self.token, segments, &[]).await
    }

    async fn find_key(
        &self,
        show: bool,
        imdb: Option<&str>,
        tmdb: Option<u64>,
    ) -> anyhow::Result<Option<String>> {
        let index = self.cache.index(&self.internal, &self.token).await?;
        let kind = if show { &index.shows } else { &index.movies };
        if let Some(imdb) = imdb
            && let Some(k) = kind.imdb.get(&imdb.to_ascii_lowercase())
        {
            return Ok(Some(k.clone()));
        }
        Ok(tmdb.and_then(|t| kind.tmdb.get(&t.to_string()).cloned()))
    }

    /// Full item (with streams) by ratingKey, as candidates.
    async fn item_candidates(&self, rating_key: &str) -> anyhow::Result<Vec<StreamCandidate>> {
        let c = self.get(&["library", "metadata", rating_key]).await?;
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
        })
    }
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
    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>> {
        match m {
            MediaRef::Movie { imdb, tmdb } => {
                let Some(key) = self.find_key(false, imdb.as_deref(), *tmdb).await? else {
                    return Ok(vec![]);
                };
                self.item_candidates(&key).await
            }
            MediaRef::Episode {
                imdb,
                tmdb,
                season,
                episode,
            } => {
                let Some(show) = self.find_key(true, imdb.as_deref(), *tmdb).await? else {
                    return Ok(vec![]);
                };
                let leaves = self
                    .get(&["library", "metadata", &show, "allLeaves"])
                    .await?;
                let mut out = Vec::new();
                for ep in leaves
                    .metadata
                    .iter()
                    .filter(|e| e.parent_index == Some(*season) && e.index == Some(*episode))
                {
                    out.extend(self.item_candidates(&ep.rating_key).await?);
                }
                Ok(out)
            }
        }
    }
}

/// Whether `token` is the server owner's token (for the UI warning: a profile
/// should use a restricted shared-user token). Local PMS-only check:
/// `GET /myplex/account` answers 200 only to the admin/owner token; shared and
/// managed users get 401/403. Any error (unreachable, redirect, other status)
/// counts as "not proven owner" and returns `false`; the body is not read.
pub async fn is_owner_token(internal: &Url, token: &str) -> bool {
    let resp = client()
        .get(endpoint(internal, &["myplex", "account"]))
        .header("X-Plex-Token", token)
        .header("Accept", "application/json")
        .send()
        .await;
    matches!(resp, Ok(r) if r.status() == reqwest::StatusCode::OK)
}
