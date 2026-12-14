//! Xtream Codes provider (IPTV VOD / series).
//!
//! `player_api.php?action=get_vod_streams` and `get_series` list the whole
//! catalogue, so one pass per source builds an in-memory index (TMDB id ->
//! items), cached by [`XtreamIndexCache`] (keyed by internal URL and a hash of
//! the credentials). The 6 h TTL with stale-while-refresh gives "refresh on
//! first access, then every 6 h in the background"; titles without a usable
//! TMDB id (a positive integer) are left out. A movie lookup is then free;
//! an episode lookup is one `get_series_info` request per matching series.
//! A request by fixed episode id ([`super::ById`]) comes with the
//! provider's numbers already set by the add-on (TMDB's, else aired, see
//! [`crate::tmdb_episode_map`]); without them Xtream gives nothing.
//!
//! Queries go to `internal`; stream URLs are built on `public`:
//! `{public}/movie/{user}/{pass}/{stream_id}.{ext}` and
//! `{public}/series/{user}/{pass}/{episode_id}.{ext}`. The credentials sit in
//! request URLs (path and query), so errors are stripped of the URL
//! (`without_url`), redirects are not followed and URLs are only logged through
//! [`super::redact_url`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::index_cache::{IndexCache, Warmth};
use super::jellyfin::endpoint;
use super::{MediaRef, StreamCandidate, StreamProvider};
use crate::net::{self, NetPolicy};
use crate::tmdb::{MediaKind, ScopedTmdb};

/// Refresh interval of the catalogue index.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(6 * 3600);

pub struct Xtream {
    pub internal: Url,
    pub public: Url,
    pub user: String,
    pub pass: String,
    /// TMDB with the key of the requesting profile (IMDb ids to TMDB ids).
    pub tmdb: ScopedTmdb,
    pub cache: Arc<XtreamIndexCache>,
    /// Which addresses `internal` may resolve to (see [`crate::net`]).
    pub policy: NetPolicy,
}

/// TMDB id -> playable items of one Xtream account.
#[derive(Default)]
pub struct XtreamIndex {
    /// (stream_id, container_extension)
    movies: HashMap<u64, Vec<(u64, String)>>,
    /// series_id
    series: HashMap<u64, Vec<u64>>,
}

/// Shared index cache; hold one in the application state.
pub struct XtreamIndexCache(IndexCache<XtreamIndex>);

impl Default for XtreamIndexCache {
    fn default() -> Self {
        Self::with_ttl(REFRESH_INTERVAL)
    }
}

impl XtreamIndexCache {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self(IndexCache::with_ttl(ttl))
    }

    fn warmth(&self, x: &Xtream) -> Warmth {
        self.0.warmth(&x.internal, &cache_token(x))
    }

    async fn index(&self, x: &Xtream) -> anyhow::Result<Arc<XtreamIndex>> {
        let creds = cache_token(x);
        let (user, pass, policy) = (x.user.clone(), x.pass.clone(), x.policy);
        self.0
            .get(
                "Xtream",
                &x.internal,
                &creds,
                move |internal, _| async move {
                    XtreamIndex::refresh(&internal, &user, &pass, policy).await
                },
            )
            .await
    }
}

/// The cache key part of an Xtream account (hashed by the cache).
fn cache_token(x: &Xtream) -> String {
    format!("{}:{}", x.user, x.pass)
}

impl XtreamIndex {
    /// Loads `get_vod_streams` and `get_series` and builds the index.
    pub async fn refresh(
        internal: &Url,
        user: &str,
        pass: &str,
        policy: NetPolicy,
    ) -> anyhow::Result<Self> {
        let vod: Vec<VodItem> = api(internal, user, pass, policy, "get_vod_streams", &[]).await?;
        let series: Vec<SeriesItem> = api(internal, user, pass, policy, "get_series", &[]).await?;
        let mut index = Self::default();
        for v in vod {
            let (Some(tmdb), Some(id), Some(ext)) = (
                positive_int(&v.tmdb).or_else(|| positive_int(&v.tmdb_id)),
                positive_int(&v.stream_id),
                v.container_extension.filter(|e| valid_extension(e)),
            ) else {
                continue;
            };
            index.movies.entry(tmdb).or_default().push((id, ext));
        }
        for s in series {
            let (Some(tmdb), Some(id)) = (
                positive_int(&s.tmdb).or_else(|| positive_int(&s.tmdb_id)),
                positive_int(&s.series_id),
            ) else {
                continue;
            };
            index.series.entry(tmdb).or_default().push(id);
        }
        Ok(index)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct VodItem {
    stream_id: Value,
    tmdb: Value,
    tmdb_id: Value,
    container_extension: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeriesItem {
    series_id: Value,
    tmdb: Value,
    tmdb_id: Value,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SeriesInfo {
    /// Season number (as string) -> episodes; `[]` when empty.
    episodes: Value,
}

/// Providers send ids as numbers, numeric strings, `""`, `"0"` or not at all;
/// only a positive integer counts.
fn positive_int(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n| *n > 0)
}

fn is_dot_segment(s: &str) -> bool {
    matches!(s, "." | "..")
}

fn valid_extension(e: &str) -> bool {
    !e.is_empty() && e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Clients per address policy (and runtime, see [`net::Clients`]).
/// Catalogues can be large (long timeout); the credentials are part of the
/// URL, so redirects are never followed.
fn client(policy: NetPolicy) -> Client {
    static CLIENTS: net::Clients = net::Clients::new(Duration::from_secs(120));
    CLIENTS.get(policy)
}

/// Connection test: `GET player_api.php?username=..&password=..` (no action)
/// answers with `user_info.auth` 1 for a valid login and 0 otherwise. The
/// URL (it holds the credentials) is never logged or returned.
pub async fn probe(internal: &Url, user: &str, pass: &str, policy: NetPolicy) -> super::Probe {
    #[derive(Deserialize)]
    struct Login {
        user_info: UserInfo,
    }
    #[derive(Deserialize)]
    struct UserInfo {
        #[serde(default)]
        auth: Value,
    }
    let mut url = endpoint(internal, &["player_api.php"]);
    url.query_pairs_mut()
        .append_pair("username", user)
        .append_pair("password", pass);
    if net::check_url(internal, policy).is_err() {
        return super::Probe::Blocked;
    }
    let result = client(policy).get(url).send().await;
    super::Probe::from_response(result, |login: Login| match login.user_info.auth {
        Value::Number(n) if n.as_u64() == Some(1) => super::Probe::Connected,
        Value::String(s) if s.trim() == "1" => super::Probe::Connected,
        _ => super::Probe::AuthFailed,
    })
    .await
}

/// `GET player_api.php?username=..&password=..&action=..`. Neither the URL nor
/// the credentials appear in the errors.
async fn api<T: DeserializeOwned>(
    internal: &Url,
    user: &str,
    pass: &str,
    policy: NetPolicy,
    action: &str,
    extra: &[(&str, &str)],
) -> anyhow::Result<T> {
    net::check_url(internal, policy)?;
    let mut url = endpoint(internal, &["player_api.php"]);
    url.query_pairs_mut()
        .append_pair("username", user)
        .append_pair("password", pass)
        .append_pair("action", action)
        .extend_pairs(extra);
    let resp = client(policy)
        .get(url)
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("Xtream nicht erreichbar")?;
    let status = resp.status();
    if !status.is_success() {
        bail!("Xtream antwortete mit {status}");
    }
    resp.json()
        .await
        .map_err(|e| e.without_url())
        .context("Xtream-Antwort nicht lesbar")
}

impl Xtream {
    fn stream_url(&self, kind: &str, id: u64, ext: &str) -> StreamCandidate {
        let url = endpoint(
            &self.public,
            &[kind, &self.user, &self.pass, &format!("{id}.{ext}")],
        );
        StreamCandidate {
            url: url.into(),
            height: None,
            hdr: None,
            languages: Vec::new(),
            size_bytes: None,
            filename: None,
            channel: None,
            notes: Vec::new(),
            geo: None,
        }
    }

    async fn tmdb_id(&self, imdb: Option<&str>, tmdb: Option<u64>, kind: MediaKind) -> Option<u64> {
        match (tmdb, imdb) {
            (Some(t), _) => Some(t),
            (None, Some(i)) => self.tmdb.imdb_to_tmdb(i, kind).await,
            (None, None) => None,
        }
    }
}

#[async_trait::async_trait]
impl StreamProvider for Xtream {
    async fn warm(&self) -> anyhow::Result<()> {
        self.cache.index(self).await.map(|_| ())
    }

    fn warmth(&self) -> Warmth {
        self.cache.warmth(self)
    }

    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>> {
        // "." and ".." as path segments are collapsed by every URL parser (even
        // as %2e), so such credentials cannot form a stream URL.
        if is_dot_segment(&self.user) || is_dot_segment(&self.pass) {
            bail!("Xtream-Zugangsdaten lassen sich nicht in eine Stream-URL einsetzen");
        }
        match m {
            MediaRef::Movie { imdb, tmdb } => {
                let Some(id) = self.tmdb_id(imdb.as_deref(), *tmdb, MediaKind::Movie).await else {
                    return Ok(Vec::new());
                };
                let index = self.cache.index(self).await?;
                Ok(index
                    .movies
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(|(stream_id, ext)| self.stream_url("movie", *stream_id, ext))
                    .collect())
            }
            MediaRef::Episode {
                imdb,
                tmdb,
                season,
                episode,
                by_id,
                ..
            } => {
                // A request by fixed id without the provider's numbers.
                if by_id.as_ref().is_some_and(|b| !b.numbered) {
                    return Ok(Vec::new());
                }
                let mut out = Vec::new();
                for info in self.series_infos(imdb.as_deref(), *tmdb).await? {
                    for ep in playable_episodes(&info) {
                        if (ep.season, ep.number) == (*season, *episode) {
                            out.push(self.stream_url("series", ep.id, ep.ext));
                        }
                    }
                }
                Ok(out)
            }
        }
    }

    async fn episode_numbers(
        &self,
        imdb: Option<&str>,
        tmdb: Option<u64>,
    ) -> anyhow::Result<Vec<(u32, u32)>> {
        let mut out = Vec::new();
        for info in self.series_infos(imdb, tmdb).await? {
            for ep in playable_episodes(&info) {
                if !out.contains(&(ep.season, ep.number)) {
                    out.push((ep.season, ep.number));
                }
            }
        }
        Ok(out)
    }
}

impl Xtream {
    /// `get_series_info` of every catalogue series with the TMDB id of the
    /// series (mapped from the IMDb id when there is none); empty when the
    /// series has none or the catalogue does not hold it. One broken series
    /// is skipped (logged without URL), the others still count.
    async fn series_infos(
        &self,
        imdb: Option<&str>,
        tmdb: Option<u64>,
    ) -> anyhow::Result<Vec<SeriesInfo>> {
        let Some(id) = self.tmdb_id(imdb, tmdb, MediaKind::Series).await else {
            return Ok(Vec::new());
        };
        let index = self.cache.index(self).await?;
        let mut out = Vec::new();
        for series_id in index.series.get(&id).into_iter().flatten() {
            match api(
                &self.internal,
                &self.user,
                &self.pass,
                self.policy,
                "get_series_info",
                &[("series_id", &series_id.to_string())],
            )
            .await
            {
                Ok(info) => out.push(info),
                Err(e) => {
                    // one broken series must not hide the others
                    tracing::warn!(error = %e, "Xtream-Serieninfo nicht verfuegbar");
                }
            }
        }
        Ok(out)
    }
}

/// One playable episode of a `get_series_info` answer.
struct PlayableEpisode<'a> {
    season: u32,
    number: u32,
    id: u64,
    ext: &'a str,
}

/// The episodes of a series info with season (the key of the season's
/// list), number, id and a usable container extension.
fn playable_episodes(info: &SeriesInfo) -> Vec<PlayableEpisode<'_>> {
    let Some(seasons) = info.episodes.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (season, episodes) in seasons {
        let Ok(season) = season.trim().parse::<u32>() else {
            continue;
        };
        for ep in episodes.as_array().into_iter().flatten() {
            let number = ep
                .get("episode_num")
                .and_then(positive_int)
                .and_then(|n| u32::try_from(n).ok());
            let ext = ep
                .get("container_extension")
                .and_then(Value::as_str)
                .filter(|e| valid_extension(e));
            if let (Some(number), Some(id), Some(ext)) =
                (number, ep.get("id").and_then(positive_int), ext)
            {
                out.push(PlayableEpisode {
                    season,
                    number,
                    id,
                    ext,
                });
            }
        }
    }
    out
}
