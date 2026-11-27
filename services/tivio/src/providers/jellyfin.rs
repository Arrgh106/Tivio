//! Jellyfin provider.
//!
//! API notes (OpenAPI 12.4.0, <https://api.jellyfin.org/>): `GET /Items` has no
//! documented filter that matches a provider-id *value*, so one paged pass over
//! `IncludeItemTypes=Movie,Series` with `Fields=ProviderIds` builds an in-memory
//! index (provider id -> item id) per user, cached by [`JellyfinIndexCache`]
//! (TTL, stale-while-refresh, single-flight). A movie lookup is then one `ids=`
//! request (with `MediaSources`/`MediaStreams`); an episode lookup is
//! `GET /Shows/{seriesId}/Episodes?season=N`, matched on `IndexNumber`.
//!
//! All API calls go to `internal` with the profile's own user token in the
//! `Authorization` header; stream URLs use `public` and carry `api_key=` because
//! playback devices need it in the URL. URLs with tokens are never logged.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Client, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::{MediaRef, StreamCandidate, StreamProvider};

const PAGE_SIZE: usize = 500;
const MAX_PAGES: usize = 100;

pub struct Jellyfin {
    pub internal: Url,
    pub public: Url,
    pub token: String,
    pub cache: Arc<JellyfinIndexCache>,
}

#[derive(Default)]
struct KindIndex {
    imdb: HashMap<String, String>,
    tmdb: HashMap<String, String>,
}

/// Provider-id to item-id maps of one user's library.
#[derive(Default)]
struct Index {
    movies: KindIndex,
    series: KindIndex,
}

/// (internal URL, sha256 of the user token)
type SlotKey = (String, [u8; 32]);

struct Slot {
    current: RwLock<Option<(Instant, Arc<Index>)>>,
    /// Single-flight guard for the first (synchronous) build.
    building: tokio::sync::Mutex<()>,
    refreshing: AtomicBool,
}

impl Slot {
    fn current(&self) -> Option<(Instant, Arc<Index>)> {
        self.current.read().unwrap().clone()
    }

    async fn build_and_store(&self, internal: &Url, token: &str) -> anyhow::Result<Arc<Index>> {
        let idx = Arc::new(build_index(internal, token).await?);
        *self.current.write().unwrap() = Some((Instant::now(), idx.clone()));
        Ok(idx)
    }
}

/// In-memory library indexes, keyed by (internal URL, sha256 of the user token);
/// the clear token is never a key. Hold one in the application state and share
/// it between all `Jellyfin` values.
pub struct JellyfinIndexCache {
    ttl: Duration,
    slots: Mutex<HashMap<SlotKey, Arc<Slot>>>,
}

impl Default for JellyfinIndexCache {
    fn default() -> Self {
        Self::with_ttl(Duration::from_secs(15 * 60))
    }
}

impl JellyfinIndexCache {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            slots: Mutex::new(HashMap::new()),
        }
    }

    /// Fresh index; a stale one is served while a background refresh runs. The
    /// first build runs in its own task so a caller timeout does not abort it.
    async fn index(&self, internal: &Url, token: &str) -> anyhow::Result<Arc<Index>> {
        let key = (
            internal.to_string(),
            <[u8; 32]>::from(Sha256::digest(token)),
        );
        let slot = self
            .slots
            .lock()
            .unwrap()
            .entry(key)
            .or_insert_with(|| {
                Arc::new(Slot {
                    current: RwLock::new(None),
                    building: tokio::sync::Mutex::new(()),
                    refreshing: AtomicBool::new(false),
                })
            })
            .clone();
        if let Some((built, idx)) = slot.current() {
            if built.elapsed() >= self.ttl && !slot.refreshing.swap(true, Ordering::AcqRel) {
                let (slot, internal, token) = (slot.clone(), internal.clone(), token.to_string());
                tokio::spawn(async move {
                    if let Err(e) = slot.build_and_store(&internal, &token).await {
                        tracing::warn!(error = %e, "Jellyfin-Index konnte nicht aktualisiert werden");
                    }
                    slot.refreshing.store(false, Ordering::Release);
                });
            }
            return Ok(idx);
        }
        let (internal, token) = (internal.clone(), token.to_string());
        tokio::spawn(async move {
            let _guard = slot.building.lock().await;
            if let Some((_, idx)) = slot.current() {
                return Ok(idx);
            }
            slot.build_and_store(&internal, &token).await
        })
        .await
        .context("Jellyfin-Index abgebrochen")?
    }
}

/// One paged pass over movies and series; covers IMDb and TMDB ids.
async fn build_index(internal: &Url, token: &str) -> anyhow::Result<Index> {
    let mut index = Index::default();
    for page in 0..MAX_PAGES {
        let start = (page * PAGE_SIZE).to_string();
        let limit = PAGE_SIZE.to_string();
        let r = get_items(
            internal,
            token,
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
                let map = match k.to_ascii_lowercase().as_str() {
                    "imdb" => &mut kind.imdb,
                    "tmdb" => &mut kind.tmdb,
                    _ => continue,
                };
                map.entry(v.to_ascii_lowercase())
                    .or_insert_with(|| it.id.clone());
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
    segments: &[&str],
    query: &[(&str, &str)],
) -> anyhow::Result<ItemsResult> {
    let mut url = endpoint(internal, segments);
    url.query_pairs_mut().extend_pairs(query);
    let resp = client()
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

fn client() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client")
    })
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
    provider_ids: std::collections::HashMap<String, String>,
    media_sources: Vec<MediaSource>,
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

fn endpoint(base: &Url, segments: &[&str]) -> Url {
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
        get_items(&self.internal, &self.token, segments, query).await
    }

    /// Looks the item id up in the (cached) library index.
    async fn find_id(
        &self,
        series: bool,
        imdb: Option<&str>,
        tmdb: Option<u64>,
    ) -> anyhow::Result<Option<String>> {
        let index = self.cache.index(&self.internal, &self.token).await?;
        let kind = if series { &index.series } else { &index.movies };
        if let Some(imdb) = imdb
            && let Some(id) = kind.imdb.get(&imdb.to_ascii_lowercase())
        {
            return Ok(Some(id.clone()));
        }
        Ok(tmdb.and_then(|t| kind.tmdb.get(&t.to_string()).cloned()))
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
fn lang(code: &str) -> Option<String> {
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
    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>> {
        let fields = "MediaSources,MediaStreams,ProviderIds";
        match m {
            MediaRef::Movie { imdb, tmdb } => {
                let Some(id) = self.find_id(false, imdb.as_deref(), *tmdb).await? else {
                    return Ok(vec![]);
                };
                let r = self
                    .get(&["Items"], &[("ids", &id), ("fields", fields)])
                    .await?;
                Ok(r.items
                    .iter()
                    .filter(|i| i.id == id)
                    .flat_map(|i| self.candidates(i))
                    .collect())
            }
            MediaRef::Episode {
                imdb,
                tmdb,
                season,
                episode,
            } => {
                let Some(series) = self.find_id(true, imdb.as_deref(), *tmdb).await? else {
                    return Ok(vec![]);
                };
                let season = season.to_string();
                let r = self
                    .get(
                        &["Shows", &series, "Episodes"],
                        &[("season", &season), ("fields", fields)],
                    )
                    .await?;
                Ok(r.items
                    .iter()
                    .filter(|i| i.index_number == Some(*episode))
                    .flat_map(|i| self.candidates(i))
                    .collect())
            }
        }
    }
}

/// All users of the server (admin key). Returns `(id, name)`.
pub async fn list_users(internal: &Url, admin_key: &str) -> anyhow::Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct User {
        id: String,
        name: String,
    }
    let resp = client()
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
pub async fn user_token(internal: &Url, username: &str, password: &str) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Auth {
        access_token: String,
    }
    let resp = client()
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
    Ok(a.access_token)
}
