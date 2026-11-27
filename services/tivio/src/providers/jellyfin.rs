//! Jellyfin provider.
//!
//! API notes (OpenAPI 12.4.0, <https://api.jellyfin.org/>): `GET /Items` has no
//! documented filter that matches a provider-id *value* (only `hasImdbId` /
//! `hasTmdbId`), so the library is paged with `hasImdbId=true` (or
//! `hasTmdbId=true`) plus `Fields=ProviderIds` and matched client-side. Only the
//! matching item is then fetched again (`ids=`) with `MediaSources`/`MediaStreams`.
//! Episodes: `GET /Shows/{seriesId}/Episodes?season=N`, matched on `IndexNumber`.
//!
//! All API calls go to `internal` with the profile's own user token in the
//! `Authorization` header; stream URLs use `public` and carry `api_key=` because
//! playback devices need it in the URL. URLs with tokens are never logged.

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Client, Url};
use serde::Deserialize;

use super::{MediaRef, StreamCandidate, StreamProvider};

const PAGE_SIZE: usize = 500;
const MAX_PAGES: usize = 100;

pub struct Jellyfin {
    pub internal: Url,
    pub public: Url,
    pub token: String,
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
        let mut url = endpoint(&self.internal, segments);
        url.query_pairs_mut().extend_pairs(query);
        let resp = client()
            .get(url)
            .header("Authorization", auth_header(&self.token))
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

    /// Finds the item id of `kind` (`Movie`/`Series`) by provider id.
    async fn find_id(
        &self,
        kind: &str,
        imdb: Option<&str>,
        tmdb: Option<u64>,
    ) -> anyhow::Result<Option<String>> {
        if let Some(imdb) = imdb
            && let Some(id) = self.scan(kind, "hasImdbId", "Imdb", imdb).await?
        {
            return Ok(Some(id));
        }
        if let Some(tmdb) = tmdb {
            return self
                .scan(kind, "hasTmdbId", "Tmdb", &tmdb.to_string())
                .await;
        }
        Ok(None)
    }

    async fn scan(
        &self,
        kind: &str,
        has_param: &str,
        key: &str,
        value: &str,
    ) -> anyhow::Result<Option<String>> {
        for page in 0..MAX_PAGES {
            let start = (page * PAGE_SIZE).to_string();
            let limit = PAGE_SIZE.to_string();
            let r = self
                .get(
                    &["Items"],
                    &[
                        ("includeItemTypes", kind),
                        ("recursive", "true"),
                        (has_param, "true"),
                        ("fields", "ProviderIds"),
                        ("enableUserData", "false"),
                        ("enableImages", "false"),
                        ("startIndex", &start),
                        ("limit", &limit),
                    ],
                )
                .await?;
            let n = r.items.len();
            if let Some(i) = r.items.iter().find(|i| {
                i.provider_ids
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case(key) && v.eq_ignore_ascii_case(value))
            }) {
                return Ok(Some(i.id.clone()));
            }
            if n < PAGE_SIZE {
                break;
            }
        }
        Ok(None)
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
                let Some(id) = self.find_id("Movie", imdb.as_deref(), *tmdb).await? else {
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
                let Some(series) = self.find_id("Series", imdb.as_deref(), *tmdb).await? else {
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
