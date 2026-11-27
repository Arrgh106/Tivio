//! Stremio add-on endpoints (spec 7.5), called by the Nuvio apps:
//!
//! - `GET /addon/{key}/manifest.json`
//! - `GET /addon/{key}/stream/{type}/{id}.json`
//!
//! The add-on key in the path is the only authentication (it is looked up by
//! its SHA-256 hash). Unknown keys, removed profiles, locked accounts and
//! unusable ids all get the same answer (manifest, or an empty stream list),
//! so nothing is revealed about why. Keys, request paths and stream URLs
//! (which carry the profile's credentials) are never logged; logs name the
//! source id and an error class only.

use std::time::Duration;

use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::future::join_all;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::AppState;
use crate::db::{AccessCredential, Assignment, Credential, ProfileRef, Source};
use crate::net::{self, NetPolicy};
use crate::providers::jellyfin::Jellyfin;
use crate::providers::plex::Plex;
use crate::providers::xtream::Xtream;
use crate::providers::{MediaRef, StreamCandidate, StreamProvider, label};

/// Hard limit for one source's whole lookup (index build, TMDB mapping,
/// detail requests). A first index build keeps running in the background.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(3);

/// The add-on routes, with `Cache-Control: no-store` and open CORS on every
/// answer. Not behind the session/CSRF middleware.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/addon/{key}/manifest.json",
            get(manifest).options(preflight),
        )
        .route(
            "/addon/{key}/stream/{kind}/{id}",
            get(stream).options(preflight),
        )
        .route_layer(middleware::from_fn(addon_headers))
}

async fn addon_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
    response
}

async fn preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// The same manifest for every key: no information about its validity.
async fn manifest() -> Json<Value> {
    Json(json!({
        "id": "org.tivio.sources",
        "version": env!("CARGO_PKG_VERSION"),
        "name": "Tivio",
        "description": "Filme und Serien aus den Medienquellen deines Haushalts",
        "resources": ["stream"],
        "types": ["movie", "series"],
        "idPrefixes": ["tt", "tmdb:"],
        "catalogs": [],
    }))
}

async fn stream(
    State(state): State<AppState>,
    Path((key, kind, id)): Path<(String, String, String)>,
) -> Json<Value> {
    let streams = match id.strip_suffix(".json").and_then(|id| parse_id(&kind, id)) {
        Some(media) => streams_for_key(&state, &key, &media).await,
        None => Vec::new(),
    };
    Json(json!({ "streams": streams }))
}

/// Parses a Stremio id: `tt123` / `tmdb:603` for `movie`,
/// `tt123:1:2` / `tmdb:1399:1:2` for `series`; anything else is `None`.
pub fn parse_id(kind: &str, id: &str) -> Option<MediaRef> {
    let mut parts = id.split(':');
    let (imdb, tmdb) = match parts.next()? {
        "tmdb" => (None, Some(digits(parts.next()?)?).filter(|&t| t > 0)),
        tt if tt.strip_prefix("tt").is_some_and(|n| digits(n).is_some()) => {
            (Some(tt.to_owned()), None)
        }
        _ => return None,
    };
    if imdb.is_none() && tmdb.is_none() {
        return None;
    }
    let rest: Vec<&str> = parts.collect();
    match (kind, rest.as_slice()) {
        ("movie", []) => Some(MediaRef::Movie { imdb, tmdb }),
        ("series", [season, episode]) => Some(MediaRef::Episode {
            imdb,
            tmdb,
            season: u32::try_from(digits(season)?).ok()?,
            episode: u32::try_from(digits(episode)?).ok()?,
        }),
        _ => None,
    }
}

/// Non-empty ASCII digits only (no sign, no whitespace).
fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

async fn streams_for_key(state: &AppState, key: &str, media: &MediaRef) -> Vec<Value> {
    let profile = match profile_for_key(&state.db, key).await {
        Ok(Some(p)) => p,
        Ok(None) => return Vec::new(),
        Err(_) => {
            tracing::warn!(error = "database", "Add-on: Schlüssel nicht prüfbar");
            return Vec::new();
        }
    };
    let assignments = match crate::db::assignments_for_profile(
        &state.db,
        &state.config.secret_key,
        profile,
    )
    .await
    {
        Ok(a) => a,
        Err(_) => {
            tracing::warn!(error = "database", "Add-on: Quellen nicht ladbar");
            return Vec::new();
        }
    };
    let lookups = assignments.iter().map(|a| lookup(state, a, media));
    let results = join_all(lookups).await;
    // Assignments come in profile order; within a source, best quality first.
    assignments
        .iter()
        .zip(results)
        .flat_map(|(a, candidates)| {
            candidates
                .into_iter()
                .map(move |c| stream_json(&a.source, c))
        })
        .collect()
}

/// The profile of an add-on key, unless the account is deleted, banned or
/// disabled.
async fn profile_for_key(db: &PgPool, key: &str) -> sqlx::Result<Option<ProfileRef>> {
    let row: Option<(uuid::Uuid, i16)> = sqlx::query_as(
        "SELECT k.user_id, k.profile_index
           FROM tivio.profile_addon_keys k
           JOIN auth.users u ON u.id = k.user_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = k.user_id
          WHERE k.key_hash = $1
            AND u.deleted_at IS NULL
            AND (u.banned_until IS NULL OR u.banned_until <= now())
            AND m.disabled_at IS NULL",
    )
    .bind(crate::crypto::hash_addon_key(key))
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(user_id, profile_index)| ProfileRef {
        user_id,
        profile_index,
    }))
}

/// Candidates of one source, highest first; empty on any failure or after
/// [`SOURCE_TIMEOUT`].
async fn lookup(state: &AppState, a: &Assignment, media: &MediaRef) -> Vec<StreamCandidate> {
    let source_id = a.source.id;
    let provider = match provider_for(state, a) {
        Ok(Some(p)) => p,
        Ok(None) => return Vec::new(),
        Err(class) => {
            tracing::warn!(%source_id, error = class, "Add-on: Quelle übersprungen");
            return Vec::new();
        }
    };
    match tokio::time::timeout(SOURCE_TIMEOUT, provider.streams(media)).await {
        Ok(Ok(mut candidates)) => {
            // Stable; `Reverse(None)` sorts after every `Reverse(Some(_))`.
            candidates.sort_by_key(|c| std::cmp::Reverse(c.height));
            candidates
        }
        Ok(Err(_)) => {
            tracing::warn!(%source_id, error = "provider", "Add-on: Quelle übersprungen");
            Vec::new()
        }
        Err(_) => {
            tracing::warn!(%source_id, error = "timeout", "Add-on: Quelle übersprungen");
            Vec::new()
        }
    }
}

/// The provider for an assignment: `Ok(None)` when the profile has no access
/// (Jellyfin/Plex never fall back to the source-wide secret) or the type has
/// no provider; `Err(class)` for unusable stored data.
fn provider_for(
    state: &AppState,
    a: &Assignment,
) -> Result<Option<Box<dyn StreamProvider>>, &'static str> {
    let plain = match &a.credential {
        Credential::Profile(b) | Credential::Offer(b) | Credential::SourceWide(b) => b,
        Credential::None => return Ok(None),
    };
    let credential = AccessCredential::parse(a.source.kind, plain).map_err(|_| "credential")?;
    let public: Url = a.source.public_url.parse().map_err(|_| "url")?;
    let internal: Url = match &a.source.internal_url {
        Some(u) if !u.is_empty() => u.parse().map_err(|_| "url")?,
        _ => public.clone(),
    };
    let policy = NetPolicy::for_owner(a.owner_is_admin, state.config.allow_private_sources);
    if net::check_url(&internal, policy).is_err() {
        return Err("blocked");
    }
    Ok(Some(match credential {
        AccessCredential::Jellyfin { token, .. } => Box::new(Jellyfin {
            internal,
            public,
            token,
            cache: state.jellyfin_index.clone(),
            policy,
        }),
        AccessCredential::Plex { token } => Box::new(Plex {
            internal,
            public,
            token,
            cache: state.plex_index.clone(),
            policy,
        }),
        AccessCredential::Xtream { username, password } => Box::new(Xtream {
            internal,
            public,
            user: username,
            pass: password,
            tmdb: state.tmdb.clone(),
            cache: state.xtream_index.clone(),
            policy,
        }),
    }))
}

fn stream_json(source: &Source, c: StreamCandidate) -> Value {
    let mut hints = json!({
        "notWebReady": true,
        "bingeGroup": format!("tivio-{}", source.id),
    });
    if let Some(f) = &c.filename {
        hints["filename"] = json!(f);
    }
    if let Some(size) = c.size_bytes {
        hints["videoSize"] = json!(size);
    }
    json!({
        "name": "Tivio",
        "title": label(&source.name, &c),
        "url": c.url,
        "behaviorHints": hints,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(imdb: Option<&str>, tmdb: Option<u64>) -> Option<MediaRef> {
        Some(MediaRef::Movie {
            imdb: imdb.map(str::to_owned),
            tmdb,
        })
    }

    fn episode(
        imdb: Option<&str>,
        tmdb: Option<u64>,
        season: u32,
        episode: u32,
    ) -> Option<MediaRef> {
        Some(MediaRef::Episode {
            imdb: imdb.map(str::to_owned),
            tmdb,
            season,
            episode,
        })
    }

    #[test]
    fn parses_the_four_id_forms() {
        assert_eq!(parse_id("movie", "tt123"), movie(Some("tt123"), None));
        assert_eq!(parse_id("movie", "tmdb:603"), movie(None, Some(603)));
        assert_eq!(
            parse_id("series", "tt123:1:2"),
            episode(Some("tt123"), None, 1, 2)
        );
        assert_eq!(
            parse_id("series", "tmdb:1399:0:12"),
            episode(None, Some(1399), 0, 12)
        );
    }

    #[test]
    fn rejects_malformed_ids_and_type_mismatches() {
        for (kind, id) in [
            ("movie", "tt123:1:2"),
            ("series", "tt123"),
            ("series", "tmdb:1399"),
            ("series", "tt123:1"),
            ("series", "tt123:1:2:3"),
            ("series", "tt123:x:2"),
            ("series", "tt123:+1:2"),
            ("series", "tt123:1:99999999999"),
            ("movie", "tt"),
            ("movie", "ttabc"),
            ("movie", "123"),
            ("movie", "tmdb:"),
            ("movie", "tmdb:0"),
            ("movie", "tmdb:-1"),
            ("movie", "kitsu:1"),
            ("movie", ""),
            ("tv", "tt123"),
        ] {
            assert_eq!(parse_id(kind, id), None, "{kind}/{id}");
        }
    }
}
