//! Logos for the folder tiles: TMDB's TV networks (wide lettering on a
//! transparent ground) first, the streaming providers' app icons of the
//! server's country ([`crate::tmdb_discover::provider_logos`]) as the
//! fallback; and the brand colors suggested with them ([`brand_color`]).
//!
//! The network list is TMDB's daily export
//! (`tv_network_ids_MM_DD_YYYY.json.gz`, no key, one `{"id","name"}` per
//! line): loaded at most once a day (today's file, else yesterday's), kept
//! in memory; when loading fails the last good list stays (and the next try
//! waits [`RETRY_AFTER`]). A network's details (`/3/network/{id}`: name,
//! logo, country) are asked only for search hits, at most
//! [`MAX_DETAILS`] per search, and kept [`DETAILS_TTL`].
//!
//! No logo is shipped with Tivio: they are the providers' marks.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use jiff::civil::Date;
use serde::Deserialize;
use url::Url;

use crate::AppState;
use crate::net::NetPolicy;
use crate::tmdb::{Lane, TtlCache};
use crate::tmdb_discover::{self as discover, LOGO_BASE, TmdbError, is_logo_path};

/// Where TMDB's daily exports are.
pub const EXPORT_BASE: &str = "https://files.tmdb.org/p/exports/";
/// Network details asked at most per search.
pub const MAX_DETAILS: usize = 40;
/// How long a network's details are kept.
pub const DETAILS_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long after a failed load of the export the next one is tried.
pub const RETRY_AFTER: Duration = Duration::from_secs(600);
const EXPORT_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest export accepted, packed and unpacked.
const MAX_EXPORT_PACKED: usize = 4 * 1024 * 1024;
const MAX_EXPORT_UNPACKED: u64 = 32 * 1024 * 1024;
/// Details asked at the same time.
const CONCURRENT_DETAILS: usize = 8;
/// Longest search term looked at (characters).
const MAX_QUERY_CHARS: usize = 100;

/// One entry of the export.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Network {
    pub id: u64,
    pub name: String,
}

/// What `/3/network/{id}` says about a network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkDetails {
    pub id: u64,
    pub name: String,
    /// TMDB's logo path, only a plain file path.
    pub logo_path: Option<String>,
    /// ISO 3166-1 code, `None` when TMDB gives none.
    pub origin_country: Option<String>,
}

/// Where a logo comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoOrigin {
    Network,
    Provider,
}

/// One logo to pick for a tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoChoice {
    pub name: String,
    /// The logo's address on TMDB's image server (original size).
    pub url: String,
    pub origin: LogoOrigin,
    /// A network's country (ISO 3166-1); `None` for providers and merged
    /// networks of several countries.
    pub country: Option<String>,
    /// The brand's color `#RRGGBB` ([`brand_color`]).
    pub suggested_color: Option<String>,
}

#[derive(Default)]
struct ExportState {
    /// The last good list and the day (UTC) it was loaded for.
    list: Option<(Date, Arc<Vec<Network>>)>,
    /// When loading last failed.
    failed: Option<Instant>,
}

/// The export and the details of the networks.
pub struct NetworkLogos {
    client: reqwest::Client,
    export_base: Url,
    export: tokio::sync::Mutex<ExportState>,
    details: Mutex<TtlCache<u64, Option<NetworkDetails>>>,
}

impl std::fmt::Debug for NetworkLogos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkLogos")
            .field("export_base", &self.export_base.as_str())
            .finish_non_exhaustive()
    }
}

impl NetworkLogos {
    pub fn standard() -> NetworkLogos {
        NetworkLogos::new(
            EXPORT_BASE.parse().expect("static TMDB export URL"),
            NetPolicy::Public,
        )
    }

    /// The exports at `export_base` (tests: a mock with `AllowPrivate`).
    pub fn new(export_base: Url, policy: NetPolicy) -> NetworkLogos {
        NetworkLogos {
            client: crate::net::client(policy, EXPORT_TIMEOUT),
            export_base,
            export: tokio::sync::Mutex::default(),
            details: Mutex::new(TtlCache::new(4096)),
        }
    }

    /// The network list for `today` (UTC): loaded once a day, today's file,
    /// else yesterday's; on failure the last good list (empty without one).
    pub async fn networks_at(&self, today: Date, now: Instant) -> Arc<Vec<Network>> {
        let mut export = self.export.lock().await;
        if let Some((day, list)) = &export.list
            && *day == today
        {
            return list.clone();
        }
        let waiting = export
            .failed
            .is_some_and(|at| now.saturating_duration_since(at) < RETRY_AFTER);
        if !waiting {
            let yesterday = today.yesterday().unwrap_or(today);
            let mut loaded = None;
            for day in [today, yesterday] {
                match self.load(day).await {
                    Ok(list) => {
                        loaded = Some(list);
                        break;
                    }
                    Err(e) => tracing::info!(error = e, %day, "TMDB-Netzwerkliste nicht geladen"),
                }
            }
            match loaded {
                Some(list) => {
                    let list = Arc::new(list);
                    export.list = Some((today, list.clone()));
                    export.failed = None;
                    return list;
                }
                None => {
                    tracing::warn!("TMDB-Netzwerkliste nicht erreichbar; letzter Stand bleibt");
                    export.failed = Some(now);
                }
            }
        }
        export
            .list
            .as_ref()
            .map(|(_, list)| list.clone())
            .unwrap_or_default()
    }

    /// The network list for the current UTC day.
    pub async fn networks(&self) -> Arc<Vec<Network>> {
        let today = jiff::Timestamp::now()
            .to_zoned(jiff::tz::TimeZone::UTC)
            .date();
        self.networks_at(today, Instant::now()).await
    }

    /// The export of `day`.
    async fn load(&self, day: Date) -> Result<Vec<Network>, &'static str> {
        let name = format!(
            "tv_network_ids_{:02}_{:02}_{:04}.json.gz",
            day.month(),
            day.day(),
            day.year()
        );
        let url = self.export_base.join(&name).map_err(|_| "address")?;
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| "unreachable")?;
        if !resp.status().is_success() {
            return Err("status");
        }
        let mut resp = resp;
        let mut packed = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| "unreachable")? {
            if packed.len() + chunk.len() > MAX_EXPORT_PACKED {
                return Err("too large");
            }
            packed.extend_from_slice(&chunk);
        }
        tokio::task::spawn_blocking(move || parse_export(&packed))
            .await
            .map_err(|_| "parse")?
    }

    fn cached_details(&self, id: u64) -> Option<Option<NetworkDetails>> {
        self.details
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id, Instant::now())
    }

    fn keep_details(&self, id: u64, details: Option<NetworkDetails>) {
        self.details
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, details, DETAILS_TTL, Instant::now());
    }
}

/// Unpacks the export (gzip, one JSON object per line); lines that are not
/// a network are skipped. An empty list is an error.
fn parse_export(packed: &[u8]) -> Result<Vec<Network>, &'static str> {
    use std::io::{BufRead, BufReader, Read};
    let unpacked = flate2::read::GzDecoder::new(packed).take(MAX_EXPORT_UNPACKED);
    let mut list = Vec::new();
    for line in BufReader::new(unpacked).lines() {
        let line = line.map_err(|_| "unpack")?;
        if let Ok(network) = serde_json::from_str::<Network>(line.trim()) {
            let name = network.name.trim();
            if !name.is_empty() {
                list.push(Network {
                    id: network.id,
                    name: name.chars().take(200).collect(),
                });
            }
        }
    }
    if list.is_empty() {
        return Err("empty");
    }
    Ok(list)
}

/// The details of network `id`, cached ([`DETAILS_TTL`]; a network TMDB
/// does not know is kept as `None`).
pub async fn network_details(
    state: &AppState,
    id: u64,
) -> Result<Option<NetworkDetails>, TmdbError> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Raw {
        id: u64,
        name: String,
        logo_path: Option<String>,
        origin_country: Option<String>,
    }
    if let Some(known) = state.network_logos.cached_details(id) {
        return Ok(known);
    }
    let key = discover::api_key(state).await?;
    let id_text = id.to_string();
    let raw: Option<Raw> = state
        .tmdb
        .get_json_in(Lane::Interactive, &["3", "network", &id_text], &[], &key)
        .await?;
    let details = raw.map(|r| NetworkDetails {
        id,
        name: r.name.trim().chars().take(200).collect(),
        logo_path: r.logo_path.filter(|p| is_logo_path(p)),
        origin_country: r
            .origin_country
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| crate::locale::valid_country(c)),
    });
    state.network_logos.keep_details(id, details.clone());
    Ok(details)
}

/// The details of `ids` (at most [`MAX_DETAILS`]), those with a logo, in
/// the order of `ids`. Fails only when every lookup failed.
async fn details_with_logo(
    state: &AppState,
    ids: &[u64],
) -> Result<Vec<NetworkDetails>, TmdbError> {
    let ids = &ids[..ids.len().min(MAX_DETAILS)];
    let results: Vec<Result<Option<NetworkDetails>, TmdbError>> =
        futures_util::stream::iter(ids.to_vec())
            .map(|id| network_details(state, id))
            .buffered(CONCURRENT_DETAILS)
            .collect()
            .await;
    if let Some(Err(e)) = results.first()
        && results.iter().all(Result::is_err)
    {
        return Err(*e);
    }
    Ok(results
        .into_iter()
        .filter_map(|r| r.ok().flatten())
        .filter(|d| d.logo_path.is_some() && !d.name.is_empty())
        .collect())
}

/// Case-insensitive sort key.
fn sort_key(name: &str) -> String {
    name.to_lowercase()
}

/// The choices of the networks `details`: A–Z, the same name with the same
/// logo once (the country only when all of them share it).
fn network_choices(details: Vec<NetworkDetails>) -> Vec<LogoChoice> {
    let mut choices: Vec<LogoChoice> = Vec::new();
    for d in details {
        let Some(path) = d.logo_path else { continue };
        let url = format!("{LOGO_BASE}{path}");
        if let Some(known) = choices
            .iter_mut()
            .find(|c| c.url == url && sort_key(&c.name) == sort_key(&d.name))
        {
            if known.country != d.origin_country {
                known.country = None;
            }
            continue;
        }
        choices.push(LogoChoice {
            suggested_color: brand_color(&d.name).map(str::to_owned),
            name: d.name,
            url,
            origin: LogoOrigin::Network,
            country: d.origin_country,
        });
    }
    choices.sort_by(|a, b| {
        (sort_key(&a.name), &a.country, &a.url).cmp(&(sort_key(&b.name), &b.country, &b.url))
    });
    choices
}

/// The logos to pick from. Without `query`: the providers of the server's
/// country A–Z, each after the logo of a network with the same name, when
/// one has a logo. With `query`: the networks, then the providers whose name
/// contains it (case ignored), each A–Z. At most [`MAX_DETAILS`] network
/// details per call. Fails only when nothing could be asked.
pub async fn search_logos(
    state: &AppState,
    query: Option<&str>,
) -> Result<Vec<LogoChoice>, TmdbError> {
    let query: Option<String> = query
        .map(|q| q.trim().chars().take(MAX_QUERY_CHARS).collect::<String>())
        .filter(|q| !q.is_empty());
    let networks = state.network_logos.networks().await;
    let providers = discover::provider_logos(state).await;
    match query {
        Some(query) => search(state, &networks, providers, &query).await,
        None => overview(state, &networks, providers).await,
    }
}

fn provider_choice(provider: &discover::WatchProvider) -> Option<LogoChoice> {
    Some(LogoChoice {
        name: provider.name.clone(),
        url: provider.logo_url()?,
        origin: LogoOrigin::Provider,
        country: None,
        suggested_color: brand_color(&provider.name).map(str::to_owned),
    })
}

async fn search(
    state: &AppState,
    networks: &[Network],
    providers: Result<Vec<discover::WatchProvider>, TmdbError>,
    query: &str,
) -> Result<Vec<LogoChoice>, TmdbError> {
    let needle = sort_key(query);
    // The best hits are asked first: same name, then the name starting
    // with the term, then shorter names.
    let mut hits: Vec<&Network> = networks
        .iter()
        .filter(|n| sort_key(&n.name).contains(&needle))
        .collect();
    hits.sort_by_key(|n| {
        let name = sort_key(&n.name);
        (name != needle, !name.starts_with(&needle), name.len(), n.id)
    });
    let ids: Vec<u64> = hits.iter().map(|n| n.id).collect();
    let details = if ids.is_empty() {
        Ok(Vec::new())
    } else {
        details_with_logo(state, &ids).await
    };
    let mut provider_hits: Vec<LogoChoice> = match &providers {
        Ok(list) => list
            .iter()
            .filter(|p| sort_key(&p.name).contains(&needle))
            .filter_map(provider_choice)
            .collect(),
        Err(_) => Vec::new(),
    };
    provider_hits.sort_by_key(|c| sort_key(&c.name));
    match (details, providers) {
        (Err(e), Err(_)) => Err(e),
        (details, _) => {
            let mut choices = network_choices(details.unwrap_or_default());
            choices.extend(provider_hits);
            Ok(choices)
        }
    }
}

async fn overview(
    state: &AppState,
    networks: &[Network],
    providers: Result<Vec<discover::WatchProvider>, TmdbError>,
) -> Result<Vec<LogoChoice>, TmdbError> {
    let providers = providers?;
    let country = crate::locale::country(state).await;
    // Networks named like a provider; the most important providers first,
    // so the limit of details leaves out the least important ones.
    let ids: Vec<u64> = providers
        .iter()
        .flat_map(|p| {
            let name = sort_key(&p.name);
            networks
                .iter()
                .filter(move |n| sort_key(&n.name) == name)
                .map(|n| n.id)
        })
        .collect();
    let details = if ids.is_empty() {
        Vec::new()
    } else {
        details_with_logo(state, &ids).await.unwrap_or_default()
    };
    let mut sorted: Vec<&discover::WatchProvider> = providers.iter().collect();
    sorted.sort_by_key(|p| sort_key(&p.name));
    let mut choices = Vec::new();
    for provider in sorted {
        let name = sort_key(&provider.name);
        // One network per provider: the one of the server's country, else
        // the first with a logo.
        let same: Vec<&NetworkDetails> = details
            .iter()
            .filter(|d| sort_key(&d.name) == name)
            .collect();
        let network = same
            .iter()
            .find(|d| d.origin_country.as_deref() == Some(country.as_str()))
            .or(same.first());
        if let Some(network) = network
            && let Some(path) = &network.logo_path
        {
            choices.push(LogoChoice {
                name: network.name.clone(),
                url: format!("{LOGO_BASE}{path}"),
                origin: LogoOrigin::Network,
                country: network.origin_country.clone(),
                suggested_color: brand_color(&network.name).map(str::to_owned),
            });
        }
        choices.extend(provider_choice(provider));
    }
    Ok(choices)
}

/// Brand colors of well-known services, worldwide brands only (the
/// normalized name, see [`brand_key`]).
const BRAND_COLORS: &[(&str, &str)] = &[
    ("netflix", "#000000"),
    ("primevideo", "#1A242F"),
    ("amazonprimevideo", "#1A242F"),
    ("amazonprime", "#1A242F"),
    ("disney+", "#0E0B4D"),
    ("appletv+", "#000000"),
    ("appletv", "#000000"),
    ("paramount+", "#0064FF"),
    ("max", "#002BE7"),
    ("hbomax", "#002BE7"),
    ("rtl+", "#000000"),
    ("joyn", "#000000"),
    ("wow", "#000000"),
    ("crunchyroll", "#F47521"),
    ("hulu", "#1CE783"),
    ("peacock", "#000000"),
    ("peacockpremium", "#000000"),
    ("magentatv", "#E20074"),
    ("ard", "#003480"),
    ("ardmediathek", "#003480"),
    ("zdf", "#FA7D19"),
    ("zdfmediathek", "#FA7D19"),
];

/// Lower case, ` plus` as `+`, only letters, digits and `+`.
fn brand_key(name: &str) -> String {
    let lower = name.to_lowercase();
    let lower = lower.trim();
    let lower = lower
        .strip_suffix(" plus")
        .map_or_else(|| lower.to_owned(), |stem| format!("{stem}+"));
    lower
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '+')
        .collect()
}

/// The brand color `#RRGGBB` of a well-known service named `name`.
pub fn brand_color(name: &str) -> Option<&'static str> {
    let key = brand_key(name);
    BRAND_COLORS
        .iter()
        .find(|(brand, _)| *brand == key)
        .map(|(_, color)| *color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_colors() {
        for (name, color) in [
            ("Netflix", "#000000"),
            ("Amazon Prime Video", "#1A242F"),
            ("Disney Plus", "#0E0B4D"),
            ("Disney+", "#0E0B4D"),
            ("Apple TV+", "#000000"),
            ("Paramount Plus", "#0064FF"),
            ("HBO Max", "#002BE7"),
            ("Max", "#002BE7"),
            ("RTL+", "#000000"),
            ("Crunchyroll", "#F47521"),
            ("MagentaTV", "#E20074"),
            ("ZDF", "#FA7D19"),
        ] {
            assert_eq!(brand_color(name), Some(color), "{name}");
        }
        for unknown in ["Arte", "Netflix Kids", "", "Maxdome"] {
            assert_eq!(brand_color(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn export_lines() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"{\"id\":213,\"name\":\"Netflix\"}\nkaputt\n{\"id\":1,\"name\":\"  \"}\n{\"id\":49,\"name\":\"HBO\"}\n")
            .unwrap();
        let list = parse_export(&gz.finish().unwrap()).unwrap();
        assert_eq!(
            list,
            vec![
                Network {
                    id: 213,
                    name: "Netflix".into()
                },
                Network {
                    id: 49,
                    name: "HBO".into()
                }
            ]
        );
        assert!(parse_export(b"not gzip").is_err());
    }

    #[test]
    fn merged_networks() {
        let d = |id, name: &str, logo: &str, country: &str| NetworkDetails {
            id,
            name: name.into(),
            logo_path: Some(logo.into()),
            origin_country: Some(country.into()),
        };
        let choices = network_choices(vec![
            d(1, "ZDF", "/z.png", "DE"),
            d(2, "arte", "/a.png", "FR"),
            d(3, "Arte", "/a.png", "DE"),
            d(4, "ZDF", "/z2.png", "DE"),
        ]);
        let names: Vec<(&str, Option<&str>)> = choices
            .iter()
            .map(|c| (c.url.as_str(), c.country.as_deref()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("https://image.tmdb.org/t/p/original/a.png", None),
                ("https://image.tmdb.org/t/p/original/z.png", Some("DE")),
                ("https://image.tmdb.org/t/p/original/z2.png", Some("DE")),
            ]
        );
        assert_eq!(choices[1].suggested_color.as_deref(), Some("#FA7D19"));
    }
}
