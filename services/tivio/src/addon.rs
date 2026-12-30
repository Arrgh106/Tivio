//! Stremio add-on endpoints (spec 7.5), called by the Nuvio apps:
//!
//! - `GET /addon/{key}/manifest.json`
//! - `GET /addon/{key}/stream/{type}/{id}.json`; `503` with `Retry-After`
//!   when the list would be empty while some lookup or source was cut off
//!   by its time limit (it goes on in the background) or the database could
//!   not be read; a source that is down or misconfigured is no reason
//! - `GET /addon/{key}/meta/movie/{id}.json` (TMDB's details, see
//!   [`crate::movie_meta`]) and `GET /addon/{key}/meta/series/{id}.json`
//!   (TVDB's episode list in the library's order, see
//!   [`crate::series_meta`], else TMDB's, see [`crate::series_meta_tmdb`]);
//!   404 when there is none, and always while
//!   Root's switch "Infos liefern"
//!   ([`crate::tivio_settings::SERVE_SERIES_META`]) is off
//! - `GET`/`HEAD /addon/{key}/play/{blob}` (play links of home network
//!   accounts, see [`play_link`])
//! - `GET`/`HEAD /addon/{key}/anfrage/{blob}.mp4` (request links), `POST
//!   /addon/{key}/anfrage/{blob}` and `GET /addon/{key}/anfrage-stand/{blob}`
//!   (the app contract's `requestUrl` and `statusUrl`), see
//!   [`crate::requests::web`]
//!
//! `catalog`, `meta` and `subtitles` are limited per add-on key (after the
//! key is checked; [`crate::addon_limit`], `429` with `Retry-After`); streams
//! never are.
//!
//! The add-on key in the path is the only authentication (it is looked up by
//! its SHA-256 hash). Unknown keys, removed profiles, locked accounts and
//! unusable ids all get the same answer (manifest, or an empty stream list),
//! so nothing is revealed about why. Keys, request paths and stream URLs
//! (which carry the profile's credentials) are never logged; logs name the
//! source id and an error class only.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::FutureExt;
use futures_util::future::join_all;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::AppState;
use crate::db::requests::RequestService;
use crate::db::{AccessCredential, Assignment, ProfileRef, Source, SourceType};
use crate::net::{self, NetPolicy};
use crate::providers::index_cache::Warmth;
use crate::providers::jellyfin::Jellyfin;
use crate::providers::mediathek::Mediathek;
use crate::providers::plex::Plex;
use crate::providers::xtream::Xtream;
use crate::providers::{ById, MediaRef, StreamCandidate, StreamProvider, label};
use crate::requests::arr::ServiceKind;
use crate::requests::entries::{EntryContext, entries};
use crate::requests::lang::{entry_lang, tmdb_code};
use crate::requests::status::{RequestStatus, STATUS_TIMEOUT, TitleRef, current_status};
use crate::session;
use crate::tivio_keys::{self, KeyState, TVDB_APIKEY, TVDB_PIN};
use crate::tmdb::{MediaKind, ScopedTmdb, TitleId};
use crate::tvdb::Credentials;
use crate::tvdb_match::{self, SeriesIds};

/// The add-on's id in its manifest (also in the collections Tivio delivers).
pub const ADDON_ID: &str = "org.tivio.sources";

/// Hard limit for one source's whole lookup (index build, TMDB mapping,
/// detail requests). A first index build keeps running in the background.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long one source may take while its library index is still being built
/// for the first time (right after a start or a new assignment, see
/// [`warm_indexes`]); a source whose first build just failed or has been
/// running for longer keeps [`SOURCE_TIMEOUT`].
pub const COLD_SOURCE_TIMEOUT: Duration = crate::providers::index_cache::COLD_FOR;
/// How long a search for an episode waits for TVDB at most, all steps
/// together (series, episode list); past it the sources match by numbers.
pub const TVDB_LOOKUP_BUDGET: Duration = Duration::from_secs(2);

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
        .route(
            "/addon/{key}/meta/{kind}/{id}",
            get(meta).options(preflight),
        )
        .route(
            "/addon/{key}/catalog/{kind}/{id}",
            get(catalog).options(preflight),
        )
        .route(
            "/addon/{key}/catalog/{kind}/{id}/{extra}",
            get(catalog).options(preflight),
        )
        .route(
            "/addon/{key}/subtitles/{kind}/{id}",
            get(subtitles).options(preflight),
        )
        .route(
            "/addon/{key}/subtitles/{kind}/{id}/{extra}",
            get(subtitles).options(preflight),
        )
        .route("/addon/{key}/play/{blob}", get(play))
        .route(
            "/addon/{key}/anfrage/{blob}",
            get(crate::requests::web::trigger)
                .post(crate::requests::web::request_now)
                .options(preflight),
        )
        .route(
            "/addon/{key}/anfrage-stand/{blob}",
            get(crate::requests::web::status_now).options(preflight),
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
        HeaderValue::from_static("GET, POST, OPTIONS"),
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

/// The limit per add-on key ([`crate::addon_limit`]): `Some(429)` with
/// `Retry-After` when the bucket has not `cost` units left. `known`: the key
/// belongs to a profile (its own bucket); any other key uses the shared
/// bucket, so random keys cannot fill the table or reset a key's bucket.
fn limited(key: &str, known: bool, cost: u32) -> Option<Response> {
    let now = Instant::now();
    let checked = if known {
        crate::addon_limit::check_at(&crate::addon_limit::key_hash(key), cost, now)
    } else {
        crate::addon_limit::check_unknown_at(cost, now)
    };
    let wait = checked.err()?;
    let mut response = StatusCode::TOO_MANY_REQUESTS.into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(wait));
    Some(response)
}

/// The same manifest for every key: no information about its validity,
/// and none about the TVDB access either (apps cache the manifest; without
/// TVDB, `meta` answers 404). The `meta` resource only while Root's switch
/// [`crate::tivio_settings::SERVE_SERIES_META`] is on (default off: apps
/// not yet updated keep their own episode lists); the stream ids `tvdb:…`
/// are accepted either way. With it come the `catalog` resource and the
/// catalogs (rows, search, collections). `behaviorHints.tivio.only_tivio`:
/// whether the apps get Tivio's add-on only, also exactly while that switch
/// is on (see [`crate::tivio_settings::SERVE_SERIES_META`]).
async fn manifest(State(state): State<AppState>) -> Json<Value> {
    let mut resources = vec![json!("stream")];
    let mut catalogs = Vec::new();
    // "Nur das Tivio-Add-on": the same rule as `tivio.only_tivio_addon()`
    // (migration 36), so apps hide their add-on management exactly while
    // they see no other add-on.
    let only_tivio = serve_meta(&state).await;
    if only_tivio {
        resources.push(json!({
            "name": "meta",
            "types": ["movie", "series"],
            "idPrefixes": ["tt", "tmdb:", "tvdb:"],
        }));
        resources.push(json!("catalog"));
        let lang = crate::tmdb_discover::central_language(&state).await;
        catalogs = crate::catalog::manifest_catalogs(&state, &lang).await;
    }
    if serve_subtitles(&state).await {
        resources.push(json!({
            "name": "subtitles",
            "types": ["movie", "series"],
            "idPrefixes": ["tt", "tmdb:", "tvdb:"],
        }));
    }
    Json(json!({
        "id": ADDON_ID,
        "version": env!("CARGO_PKG_VERSION"),
        "name": "Tivio",
        "description": "Filme und Serien aus deinen Medienquellen",
        "resources": resources,
        "types": ["movie", "series"],
        "idPrefixes": ["tt", "tmdb:", "tvdb:"],
        "catalogs": catalogs,
        "behaviorHints": {"tivio": {"only_tivio": only_tivio}},
    }))
}

/// Root's switch "Untertitel liefern" (independent of the others).
async fn serve_subtitles(state: &AppState) -> bool {
    crate::tivio_settings::enabled(&state.db, crate::tivio_settings::SERVE_SUBTITLES).await
}

/// `subtitles` (`/subtitles/{type}/{id}.json` or `.../{extra}.json`, extra
/// as Stremio writes it: `videoHash=...&videoSize=...`). Always `200` with
/// `{"subtitles": [...]}`: a switch that is off, an unknown key or locked
/// account, another type, an id without an IMDb number and any upstream
/// failure all give the empty list ([`crate::subtitles`]).
async fn subtitles(
    State(state): State<AppState>,
    params: axum::extract::RawPathParams,
) -> Response {
    let segment = |name: &str| {
        params
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.to_owned())
    };
    let (Some(key), Some(kind), Some(id)) = (segment("key"), segment("kind"), segment("id")) else {
        return Json(crate::subtitles::empty()).into_response();
    };
    let (id, extra) = match segment("extra") {
        Some(extra) => (Some(id), extra.strip_suffix(".json").map(str::to_owned)),
        None => (
            id.strip_suffix(".json").map(str::to_owned),
            Some(String::new()),
        ),
    };
    let (Some(id), Some(extra)) = (id, extra) else {
        return Json(crate::subtitles::empty()).into_response();
    };
    // Ids come with their colons, sometimes percent-encoded.
    let id = id.replace("%3A", ":").replace("%3a", ":");
    if !serve_subtitles(&state).await {
        return Json(crate::subtitles::empty()).into_response();
    }
    let known = match profile_for_key(&state.db, &key).await {
        Ok(found) => found.is_some(),
        Err(_) => {
            tracing::warn!(error = "database", "Add-on: Schlüssel nicht prüfbar");
            false
        }
    };
    if let Some(limited) = limited(&key, known, crate::addon_limit::COST_SUBTITLES) {
        return limited;
    }
    if !known {
        return Json(crate::subtitles::empty()).into_response();
    }
    let Some(upstream) = crate::subtitles::upstream_id(&state, &kind, &id).await else {
        return Json(crate::subtitles::empty()).into_response();
    };
    let langs = crate::tivio_settings::subtitle_languages(&state.db).await;
    Json(crate::subtitles::list(&state, &kind, &upstream, &extra, &langs).await).into_response()
}

/// `catalog` (`/catalog/{type}/{id}.json` or `.../{extra}.json`, extra as
/// Stremio writes it: `search=...&skip=...`). Always `200` with
/// `{"metas": [...]}`: an unknown key, a locked account, a switch that is
/// off, another type or catalog, a missing search term and a TMDB failure
/// all give the empty list, so the answer tells nothing about a key.
async fn catalog(State(state): State<AppState>, params: axum::extract::RawPathParams) -> Response {
    // Raw (not yet decoded) segments: the extra is decoded once, by itself.
    let segment = |name: &str| {
        params
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.to_owned())
    };
    let (Some(key), Some(kind), Some(id)) = (segment("key"), segment("kind"), segment("id")) else {
        return Json(crate::catalog::empty()).into_response();
    };
    let (id, extra) = match segment("extra") {
        Some(extra) => (Some(id), extra.strip_suffix(".json").map(str::to_owned)),
        None => (
            id.strip_suffix(".json").map(str::to_owned),
            Some(String::new()),
        ),
    };
    let (Some(id), Some(extra)) = (id, extra) else {
        return Json(crate::catalog::empty()).into_response();
    };
    let kind = match kind.as_str() {
        "movie" => crate::tmdb_discover::Kind::Movie,
        "series" => crate::tmdb_discover::Kind::Series,
        _ => return Json(crate::catalog::empty()).into_response(),
    };
    let row_id = id.strip_prefix(crate::catalog::ROW_PREFIX);
    let folder_id = id
        .strip_prefix(crate::central_collections::FOLDER_PREFIX)
        .and_then(|f| f.parse::<uuid::Uuid>().ok());
    let coll_row_id = id
        .strip_prefix(crate::central_collections::ROW_PREFIX)
        .and_then(|r| r.parse::<uuid::Uuid>().ok());
    if (id != crate::catalog::SEARCH_ID
        && row_id.is_none()
        && folder_id.is_none()
        && coll_row_id.is_none())
        || !serve_meta(&state).await
    {
        return Json(crate::catalog::empty()).into_response();
    }
    let known = match profile_for_key(&state.db, &key).await {
        Ok(found) => found.is_some(),
        Err(_) => {
            tracing::warn!(error = "database", "Add-on: Schlüssel nicht prüfbar");
            false
        }
    };
    if let Some(limited) = limited(&key, known, crate::addon_limit::COST_CATALOG) {
        return limited;
    }
    if !known {
        return Json(crate::catalog::empty()).into_response();
    }
    let extra = crate::catalog::parse_extra(&extra);
    let lang = crate::tmdb_discover::central_language(&state).await;
    // A folder's older catalog serves its first row.
    let coll_row = match (folder_id, coll_row_id) {
        (Some(folder_id), _) => {
            Some(crate::central_collections::active_folder(&state, folder_id, kind).await)
        }
        (None, Some(coll_row_id)) => {
            Some(crate::central_collections::active_row(&state, coll_row_id, kind).await)
        }
        (None, None) => None,
    };
    if let Some(found) = coll_row {
        let coll_row = match found {
            Ok(Some(row)) => row,
            Ok(None) => return Json(crate::catalog::empty()).into_response(),
            Err(_) => {
                tracing::warn!(error = "database", "Add-on: Sammlungen nicht lesbar");
                return Json(crate::catalog::empty()).into_response();
            }
        };
        let skip = extra.get("skip").and_then(|s| s.parse().ok()).unwrap_or(0);
        return Json(crate::central_collections::page(&state, &coll_row, skip, &lang).await)
            .into_response();
    }
    if let Some(row_id) = row_id {
        let rows = match crate::catalog::rows(&state.db).await {
            Ok(rows) => rows,
            Err(_) => {
                tracing::warn!(error = "database", "Add-on: Katalogreihen nicht lesbar");
                return Json(crate::catalog::empty()).into_response();
            }
        };
        let Some(row) = rows
            .iter()
            .find(|r| r.id == row_id && r.enabled && r.serves(kind))
        else {
            return Json(crate::catalog::empty()).into_response();
        };
        let skip = extra.get("skip").and_then(|s| s.parse().ok()).unwrap_or(0);
        let genre = extra.get("genre").map(String::as_str);
        return Json(crate::catalog::page(&state, row, skip, genre, &lang).await).into_response();
    }
    let Some(query) = extra.get("search") else {
        return Json(crate::catalog::empty()).into_response();
    };
    Json(crate::catalog::search(&state, kind, query, &lang).await).into_response()
}

/// Root's switch "Infos liefern".
async fn serve_meta(state: &AppState) -> bool {
    crate::tivio_settings::enabled(&state.db, crate::tivio_settings::SERVE_SERIES_META).await
}

/// `meta` of a movie or series (`tt…`, `tmdb:…`, for a series also
/// `tvdb:…`) for a valid key. 503 with `Retry-After` when the details are
/// unavailable for now: for a series a TVDB failure or the time limit
/// ([`crate::series_meta`], the lookup goes on in the background), for a
/// movie or TMDB's list a TMDB failure, each without a last good state
/// ([`crate::movie_meta`], [`crate::series_meta_tmdb`]). 404 without
/// details for anything else: Root's switch off, another type, an unusable
/// id, an unknown key or locked account, no access, a title TVDB and TMDB
/// do not know (without TVDB access or for a series TVDB does not know,
/// TMDB's list).
async fn meta(
    State(state): State<AppState>,
    Path((key, kind, id)): Path<(String, String, String)>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Response {
    let peer = connect.map(|Extension(ConnectInfo(peer))| peer);
    if !serve_meta(&state).await {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(id) = id.strip_suffix(".json") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let series = (kind == "series")
        .then(|| crate::series_meta::SeriesKey::parse(id))
        .flatten();
    if series.is_none() && kind != "movie" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let profile = match profile_for_key(&state.db, &key).await {
        Ok(found) => found.map(|account| account.profile),
        Err(_) => {
            tracing::warn!(error = "database", "Add-on: Schlüssel nicht prüfbar");
            None
        }
    };
    if let Some(limited) = limited(&key, profile.is_some(), crate::addon_limit::COST_META) {
        return limited;
    }
    let Some(profile) = profile else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // `available` counts only the sources of this key's profile. The error
    // with whether it is "unavailable" (TVDB or TMDB failed or too slow).
    let built = match &series {
        Some(series) => crate::series_meta::build(&state, series, profile)
            .await
            .map_err(|e| {
                (
                    e == crate::series_meta::MetaError::Unavailable,
                    e.to_string(),
                )
            }),
        None => {
            crate::movie_meta::build(&state, id, profile, device_address(&state, &headers, peer))
                .await
                .map_err(|e| {
                    (
                        e == crate::movie_meta::MetaError::Unavailable,
                        e.to_string(),
                    )
                })
        }
    };
    match built {
        Ok(meta) => Json(meta).into_response(),
        Err((true, e)) => {
            tracing::info!(kind = %kind, id = %id, error = %e, "Add-on: keine Meta, 503");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(
                    header::RETRY_AFTER,
                    HeaderValue::from_static(META_RETRY_AFTER),
                )],
            )
                .into_response()
        }
        Err((false, e)) => {
            tracing::debug!(error = %e, "Add-on: keine Meta");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// `Retry-After` (seconds) of a `meta` that is unavailable for now: the
/// lookup goes on in the background ([`crate::series_meta`]).
const META_RETRY_AFTER: &str = "5";

async fn stream(
    State(state): State<AppState>,
    Path((key, kind, id)): Path<(String, String, String)>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Response {
    let peer = connect.map(|Extension(ConnectInfo(peer))| peer);
    let page = id.strip_suffix(".json").and_then(|id| {
        let wanted = match crate::series_meta_tmdb::parse_video_id(id) {
            Some((series, episode)) if kind == "series" => Wanted::TmdbEpisode(series, episode),
            _ => Wanted::Media(parse_id(&kind, id)?),
        };
        Some((format!("{kind}/{id}"), wanted))
    });
    let Some((title, wanted)) = page else {
        return Json(json!({ "streams": [] })).into_response();
    };
    // Some lookup ran past its time limit (or the database could not be
    // read): an empty list then means "not known yet", not "nothing".
    let (streams, cut_off) = CUT_OFF
        .scope(std::cell::Cell::new(false), async {
            let streams = streams_for_key(&state, &key, &title, wanted, (&headers, peer)).await;
            (streams, CUT_OFF.with(std::cell::Cell::get))
        })
        .await;
    if streams.is_empty() && cut_off {
        tracing::info!(media = %title, "Add-on: keine Streams, Antwort unvollständig, 503");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(
                header::RETRY_AFTER,
                HeaderValue::from_static(STREAM_RETRY_AFTER),
            )],
        )
            .into_response();
    }
    Json(json!({ "streams": streams })).into_response()
}

/// `Retry-After` (seconds) of a stream list that came out empty because some
/// lookup or source was cut off by its time limit (or the database could not
/// be read). Lookups at TVDB, TMDB (the `tmdb:` lists) and the Mediathek's
/// facts go on in the background, so the next request often has them; a
/// source that was too slow and the database are simply asked again. As
/// [`META_RETRY_AFTER`].
const STREAM_RETRY_AFTER: &str = META_RETRY_AFTER;

tokio::task_local! {
    /// Set while a stream list is built ([`stream`]): `true` once some step
    /// was cut off by its time limit or the database could not be read
    /// ([`note_cut_off`]). Never for a source that is down or misconfigured
    /// (a retry would not help).
    static CUT_OFF: std::cell::Cell<bool>;
}

/// Notes that the stream list being built is incomplete for now: a lookup
/// ran past its time limit, or the database could not be read. Does nothing
/// outside a stream request (meta, availability checks, background work).
pub(crate) fn note_cut_off() {
    let _ = CUT_OFF.try_with(|c| c.set(true));
}

/// The device behind an add-on request from `peer` (through
/// `TIVIO_PROXY_HOPS` proxies); `None` without a peer address.
pub(crate) fn device_address(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Option<IpAddr> {
    peer.and_then(|p| session::device_ip(headers, p, state.config.proxy_hops))
}

/// What a stream request names.
enum Wanted {
    /// A title or an episode ([`parse_id`]).
    Media(MediaRef),
    /// An episode of TMDB's list, `<series>:tmdb:<episode>`
    /// ([`crate::series_meta_tmdb::episode_request`]).
    TmdbEpisode(crate::series_meta::SeriesKey, u64),
}

/// Parses a Stremio id: `tt123` / `tmdb:603` for `movie`,
/// `tt123:1:2` / `tmdb:1399:1:2` for `series` (aired numbers), and the
/// fixed episode ids of Tivio's `meta` `tt123:tvdb:<episode>` /
/// `tvdb:<series>:tvdb:<episode>` / `tmdb:<series>:tvdb:<episode>` for
/// `series` (numbers 0 until [`search_sources`] resolves them per source);
/// anything else is `None`. The ids of TMDB's lists
/// (`<series>:tmdb:<episode>`) need TMDB's list to be understood, see
/// [`crate::series_meta_tmdb::parse_video_id`].
pub fn parse_id(kind: &str, id: &str) -> Option<MediaRef> {
    let mut parts = id.split(':');
    let (imdb, tmdb, tvdb_series) = match parts.next()? {
        "tmdb" => (None, Some(digits(parts.next()?)?).filter(|&t| t > 0), None),
        "tvdb" => (None, None, Some(digits(parts.next()?)?).filter(|&t| t > 0)),
        tt if tt.strip_prefix("tt").is_some_and(|n| digits(n).is_some()) => {
            (Some(tt.to_owned()), None, None)
        }
        _ => return None,
    };
    if imdb.is_none() && tmdb.is_none() && tvdb_series.is_none() {
        return None;
    }
    let rest: Vec<&str> = parts.collect();
    if let ("series", ["tvdb", episode]) = (kind, rest.as_slice()) {
        let episode = digits(episode).filter(|&e| e > 0)?;
        return Some(MediaRef::Episode {
            imdb,
            // A `tmdb:` series finds its TVDB series through TMDB.
            tmdb,
            season: 0,
            episode: 0,
            tvdb_series,
            tvdb_episode: Some(episode),
            tvdb_aired: None,
            tvdb_previous: None,
            tvdb_aired_ids: None,
            by_id: Some(ById::default()),
        });
    }
    if tvdb_series.is_some() {
        return None;
    }
    match (kind, rest.as_slice()) {
        ("movie", []) => Some(MediaRef::Movie { imdb, tmdb }),
        ("series", [season, episode]) => Some(MediaRef::Episode {
            imdb,
            tmdb,
            season: u32::try_from(digits(season)?).ok()?,
            episode: u32::try_from(digits(episode)?).ok()?,
            tvdb_series: None,
            tvdb_episode: None,
            tvdb_aired: None,
            tvdb_previous: None,
            tvdb_aired_ids: None,
            by_id: None,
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

/// The streams of `wanted` for the profile of `key`; `title` is the page's
/// Stremio type and id (`movie/tt123`). When every source answered and none
/// has the title, a profile that may request also gets the request or status
/// entries ([`request_entries`]). An episode of TMDB's list is resolved only
/// for a valid key; by TMDB's numbers it gets no request entries (Sonarr
/// counts like TVDB). `peer` is the address the request came from: streams
/// with a geo restriction (the Mediathek's) the device may not play are
/// dropped before anything counts as found.
async fn streams_for_key(
    state: &AppState,
    key: &str,
    title: &str,
    wanted: Wanted,
    (headers, peer): (&HeaderMap, Option<SocketAddr>),
) -> Vec<Value> {
    let KeyProfile {
        profile,
        home_network,
    } = match profile_for_key(&state.db, key).await {
        Ok(Some(p)) => p,
        Ok(None) => return Vec::new(),
        Err(_) => {
            // The database may be back by the next request.
            note_cut_off();
            tracing::warn!(error = "database", "Add-on: Schlüssel nicht prüfbar");
            return Vec::new();
        }
    };
    let (media, libraries, by_tmdb_numbers) = match wanted {
        Wanted::Media(media) => (media, true, false),
        Wanted::TmdbEpisode(series, episode) => {
            match crate::series_meta_tmdb::episode_request(state, &series, episode).await {
                Some(r) => (r.media, r.libraries, true),
                None => return Vec::new(),
            }
        }
    };
    let media = &media;
    // TMDB's numbers are no aired numbers: no TVDB lookup by them.
    let episodes = if by_tmdb_numbers {
        EpisodeMatch::TmdbNumbers
    } else {
        EpisodeMatch::Tvdb
    };
    let keep = |a: &Assignment| libraries || counts_by_tmdb(a);
    let mut search = match search_sources_in(state, profile, media, episodes, keep).await {
        Ok(search) => search,
        // The database may be back by the next request.
        Err(crate::db::Error::Db(_)) => {
            note_cut_off();
            tracing::warn!(error = "database", "Add-on: Quellen nicht ladbar");
            return Vec::new();
        }
        // An access that cannot be opened (another server secret) stays so:
        // the empty list, no `503`.
        Err(crate::db::Error::Crypto(_)) => {
            tracing::warn!(error = "credential", "Add-on: Quellen nicht ladbar");
            return Vec::new();
        }
        Err(_) => {
            tracing::warn!(error = "other", "Add-on: Quellen nicht ladbar");
            return Vec::new();
        }
    };
    // A request by fixed id gets the request entries of its aired numbers
    // (`tt…:S:E`, as the request links and their status re-read them),
    // labelled with the numbers the app shows (the series' order); none
    // for an id TVDB's aired list does not hold.
    let request_page = match media {
        MediaRef::Episode { by_id: Some(_), .. } => search.aired_page(),
        _ if by_tmdb_numbers => None,
        _ => Some(RequestPage {
            title: title.to_owned(),
            media: media.clone(),
            shown: None,
        }),
    };
    search
        .drop_blocked(state, device_address(state, headers, peer))
        .await;
    let nothing_found = search.all_answered && !search.found();
    // Assignments come in profile order; within a source, best quality first.
    let mut streams: Vec<Value> = search
        .hits
        .iter()
        .flat_map(|(a, candidates)| {
            candidates.iter().cloned().map(move |mut c| {
                // Only home network accounts ever get play links; everyone
                // else keeps the provider's URL unchanged.
                if home_network
                    && let Some(link) = play_link(state, key, &a.source, a.access_id, &c.url)
                {
                    c.url = link;
                }
                stream_json(&a.source, c)
            })
        })
        .collect();
    if nothing_found && let Some(page) = &request_page {
        let (title, media, shown) = (page.title.as_str(), &page.media, page.shown);
        let kind = match media {
            MediaRef::Movie { .. } => ServiceKind::Radarr,
            MediaRef::Episode { .. } => ServiceKind::Sonarr,
        };
        if let Some(svc) = crate::requests::web::service_for(state, profile, kind).await {
            let (entries, status) =
                request_entries(state, key, profile, (title, shown), media, headers, &svc).await;
            // Radarr/Sonarr has the file, the sources' indexes do not know it yet.
            if status == Some(RequestStatus::AvailableSoon) {
                search.refresh_indexes(state).await;
            }
            if !entries.is_empty() {
                streams.extend(entries);
                state.requests.guard.list_served(
                    &crate::crypto::hash_addon_key(key),
                    title,
                    Instant::now(),
                );
            }
        }
    }
    streams
}

/// The request or status entries of `media` for `profile` (`svc` is the
/// service that would get the request). None without a TMDB id (and, for a
/// series, a TVDB id). Everything TMDB and the service are asked (IMDb
/// mapping, TVDB id, state, title name) shares one deadline of
/// [`STATUS_TIMEOUT`]: past it, request entries when the TMDB id is known,
/// none when it is not. `page` is the page's Stremio type and id and, when
/// the app shows the episode under other numbers than `media`'s (DVD or
/// absolute order), those numbers for the labels. Also returns the state
/// the entries show, if any.
async fn request_entries(
    state: &AppState,
    key: &str,
    profile: ProfileRef,
    (title, shown): (&str, Option<(u32, u32)>),
    media: &MediaRef,
    headers: &HeaderMap,
    svc: &RequestService,
) -> (Vec<Value>, Option<RequestStatus>) {
    let (imdb, tmdb, kind, season, episode) = match media {
        MediaRef::Movie { imdb, tmdb } => (imdb, *tmdb, MediaKind::Movie, None, None),
        MediaRef::Episode {
            imdb,
            tmdb,
            season,
            episode,
            ..
        } => (
            imdb,
            *tmdb,
            MediaKind::Series,
            Some(*season),
            Some(*episode),
        ),
    };
    let deadline = tokio::time::Instant::now() + STATUS_TIMEOUT;
    let lang = entry_lang(&state.db, profile, headers).await;
    let scoped = state
        .tmdb
        .for_profile(
            &state.db,
            &state.config.secret_key,
            profile.user_id,
            profile.profile_index,
        )
        .await;
    let tmdb = match (tmdb, imdb) {
        (Some(tmdb), _) => Some(tmdb),
        (None, Some(imdb)) => tokio::time::timeout_at(deadline, scoped.imdb_to_tmdb(imdb, kind))
            .await
            .ok()
            .flatten(),
        (None, None) => None,
    };
    let Some(tmdb) = tmdb else {
        return (Vec::new(), None);
    };
    // `None`: a series without TVDB id (Sonarr cannot take it).
    let status = async {
        let tvdb = match kind {
            MediaKind::Movie => None,
            MediaKind::Series => Some(scoped.tvdb_id(tmdb).await?),
        };
        let title_ref = TitleRef {
            tmdb,
            tvdb,
            season,
            episode,
        };
        Some(current_status(state, svc, &title_ref).await)
    };
    let title_id = TitleId::Tmdb(tmdb);
    let name = scoped.meta(&title_id, kind, tmdb_code(lang));
    let (status, name) = tokio::join!(
        tokio::time::timeout_at(deadline, status),
        tokio::time::timeout_at(deadline, name),
    );
    let status = match status {
        Ok(Some(status)) => status,
        Ok(None) => return (Vec::new(), None),
        Err(_) => RequestStatus::Requestable,
    };
    let status =
        crate::requests::web::unless_requesting(state, profile, tmdb, season, episode, status);
    let name = name.ok().flatten().map(|meta| meta.title);
    let ctx = EntryContext {
        public_url: &state.config.public_url,
        key,
        secret: &state.config.secret_key,
        profile,
        lang,
        stremio_id: title,
        tmdb,
        season,
        episode,
        shown,
        title_name: name.as_deref(),
        now: unix_now(),
    };
    (entries(&ctx, &status), Some(status))
}

/// The page whose request entries a stream list gets.
struct RequestPage {
    /// Stremio type and id (`series/tt…:S:E`).
    title: String,
    /// What is requested (aired numbers for an episode).
    media: MediaRef,
    /// The numbers the app shows the episode under, when they differ (the
    /// labels).
    shown: Option<(u32, u32)>,
}

/// The answer of one source.
pub(crate) enum SourceAnswer {
    /// Its candidates, highest first (empty: it does not have the title).
    Streams(Vec<StreamCandidate>),
    /// Unusable stored data, an error or no answer in time.
    Failed,
}

/// Every source of a profile asked for one title.
pub(crate) struct SourceSearch {
    /// The title searched for, for the log.
    media: String,
    /// Per assignment, in profile order: its candidates (empty when it does
    /// not have the title or failed).
    pub hits: Vec<(Assignment, Vec<StreamCandidate>)>,
    /// Every source answered (none failed).
    pub all_answered: bool,
    /// A request by fixed id: the series' IMDb id and the episode's aired
    /// numbers, when TVDB's aired list holds it ([`resolve_by_id`]).
    pub aired: Option<(String, u32, u32)>,
    /// A request by fixed id: the episode's numbers in the order the
    /// series is shown in (`meta`), when that list holds it.
    pub shown: Option<(u32, u32)>,
}

impl SourceSearch {
    /// The page `series/tt…:S:E` and its request of the aired numbers of a
    /// request by fixed id ([`SourceSearch::aired`]), with the numbers the
    /// app shows ([`SourceSearch::shown`]) for the labels.
    fn aired_page(&self) -> Option<RequestPage> {
        let (imdb, season, episode) = self.aired.clone()?;
        let title = format!("series/{imdb}:{season}:{episode}");
        let media = MediaRef::Episode {
            imdb: Some(imdb),
            tmdb: None,
            season,
            episode,
            tvdb_series: None,
            tvdb_episode: None,
            tvdb_aired: None,
            tvdb_previous: None,
            tvdb_aired_ids: None,
            by_id: None,
        };
        Some(RequestPage {
            title,
            media,
            shown: self.shown,
        })
    }

    /// Drops the streams the device at `device` may not play (geo
    /// restrictions, see [`crate::providers::mediathek::drop_blocked`]);
    /// called before anything counts as found, wherever a device asks.
    pub async fn drop_blocked(&mut self, state: &AppState, device: Option<IpAddr>) {
        crate::providers::mediathek::drop_blocked(
            state,
            &self.media,
            device,
            self.hits.iter_mut().map(|(_, candidates)| candidates),
        )
        .await;
    }

    /// Whether some source has the title.
    pub fn found(&self) -> bool {
        self.hits
            .iter()
            .any(|(_, candidates)| !candidates.is_empty())
    }

    /// Marks the library indexes of the searched sources stale and starts
    /// their refresh in the background ([`StreamProvider::refresh_index`]:
    /// Jellyfin and Plex, each index at most once a minute); never waits
    /// for it. For a title Radarr/Sonarr has but no source found: the next
    /// search after the refresh finds it.
    pub async fn refresh_indexes(&self, state: &AppState) {
        let providers: Vec<Box<dyn StreamProvider>> = self
            .hits
            .iter()
            // Refreshing an index needs no IMDb mapping, so no profile key.
            .filter_map(|(a, _)| {
                provider_for(state, a, state.tmdb.scoped(None))
                    .ok()
                    .flatten()
            })
            .collect();
        join_all(providers.iter().map(|p| p.refresh_index())).await;
    }
}

/// How a search matches episodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EpisodeMatch {
    /// By numbers only (availability checks of requests: their timing stays
    /// as it was).
    Numbers,
    /// Jellyfin and Plex by TVDB id where it can be resolved
    /// ([`with_tvdb_ids`]), else by numbers (stream lists).
    Tvdb,
    /// By numbers that are TMDB's (an episode of TMDB's list): as
    /// [`EpisodeMatch::Numbers`], and the Mediathek may ask TMDB by them.
    TmdbNumbers,
}

/// Asks every source assigned to `profile` for `media` at once (with the
/// profile's TMDB key). With [`EpisodeMatch::Tvdb`], Jellyfin and Plex wait
/// for the TVDB ids within their own time limit ([`lookup`]): the TVDB step
/// never makes a source's answer later than without it; the other sources
/// do not wait at all. A request by fixed id ([`ById`]) is resolved first
/// for every source, within the same limits ([`resolve_by_id`]).
pub(crate) async fn search_sources(
    state: &AppState,
    profile: ProfileRef,
    media: &MediaRef,
    episodes: EpisodeMatch,
) -> Result<SourceSearch, crate::db::Error> {
    search_sources_in(state, profile, media, episodes, |_| true).await
}

/// [`search_sources`] over the assignments `keep` accepts only.
async fn search_sources_in(
    state: &AppState,
    profile: ProfileRef,
    media: &MediaRef,
    episodes: EpisodeMatch,
    keep: impl Fn(&Assignment) -> bool,
) -> Result<SourceSearch, crate::db::Error> {
    let mut assignments =
        crate::db::assignments_for_profile(&state.db, &state.config.secret_key, profile).await?;
    assignments.retain(|a| keep(a));
    // Once per request: the profile's TMDB key (Xtream maps IMDb ids with it).
    let tmdb = state
        .tmdb
        .for_profile(
            &state.db,
            &state.config.secret_key,
            profile.user_id,
            profile.profile_index,
        )
        .await;
    let (mut aired, mut shown) = (None, None);
    let answers = if matches!(media, MediaRef::Episode { by_id: Some(_), .. }) {
        // Resolved once (TVDB, episode order, Xtream's TMDB mapping); every
        // source waits for it and gets the episode in its own counting. The
        // Mediathek's TMDB mapping follows on top of it, awaited by the
        // Mediathek alone: the other sources never wait for it.
        let resolved = resolve_by_id(state, &assignments, &tmdb, media).shared();
        let for_mediathek = with_tmdb_mapping(state, &tmdb, resolved.clone()).shared();
        let answers = join_all(assignments.iter().map(|a| {
            let resolved = resolved.clone();
            let for_mediathek = for_mediathek.clone();
            lookup(state, a, &tmdb, async move {
                if a.source.kind == SourceType::Mediathek {
                    for_mediathek.await.for_source(a)
                } else {
                    resolved.await.for_source(a)
                }
            })
        }))
        .await;
        let resolved = resolved.await;
        (aired, shown) = (resolved.aired.clone(), resolved.shown);
        answers
    } else {
        // Looked up once, shared by the sources that match by TVDB.
        let enriched = with_tvdb_ids(state, &assignments, &tmdb, media).shared();
        join_all(assignments.iter().map(|a| {
            let enriched = enriched.clone();
            let by_tvdb = episodes == EpisodeMatch::Tvdb && wants_tvdb_ids(state, a);
            // Only numbers that are TMDB's may reach TMDB (the Mediathek's
            // episode names); any other request it gets by TVDB id only.
            let tvdb_only =
                a.source.kind == SourceType::Mediathek && episodes != EpisodeMatch::TmdbNumbers;
            lookup(state, a, &tmdb, async move {
                let media = if by_tvdb {
                    enriched.await
                } else {
                    media.clone()
                };
                if tvdb_only {
                    crate::providers::mediathek::by_tvdb_id_only(media)
                } else {
                    media
                }
            })
        }))
        .await
    };
    let all_answered = answers
        .iter()
        .all(|answer| matches!(answer, SourceAnswer::Streams(_)));
    let hits = assignments
        .into_iter()
        .zip(answers)
        .map(|(a, answer)| match answer {
            SourceAnswer::Streams(candidates) => (a, candidates),
            SourceAnswer::Failed => (a, Vec::new()),
        })
        .collect();
    Ok(SourceSearch {
        media: crate::providers::mediathek::media_id(media),
        hits,
        all_answered,
        aired,
        shown,
    })
}

/// `media` with the TVDB ids of its series and episode (aired order, see
/// [`tvdb_match::lookup`]) when it is an episode, some source wants them
/// ([`wants_tvdb_ids`]) and Tivio's TVDB access is stored and
/// readable; else, and for every failure, `media` unchanged (the sources
/// match by numbers). Waits for TVDB [`TVDB_LOOKUP_BUDGET`] at most.
async fn with_tvdb_ids(
    state: &AppState,
    assignments: &[Assignment],
    tmdb: &ScopedTmdb,
    media: &MediaRef,
) -> MediaRef {
    let MediaRef::Episode {
        imdb,
        tmdb: tmdb_id,
        season,
        episode,
        ..
    } = media
    else {
        return media.clone();
    };
    if !assignments.iter().any(|a| wants_tvdb_ids(state, a)) {
        return media.clone();
    }
    let Some(creds) = tvdb_credentials(state).await else {
        return media.clone();
    };
    let deadline = Instant::now() + TVDB_LOOKUP_BUDGET;
    let series = SeriesIds {
        imdb: imdb.as_deref(),
        tmdb: *tmdb_id,
    };
    let found = tokio::time::timeout_at(
        deadline.into(),
        tvdb_match::lookup(
            &state.tvdb,
            &creds,
            tmdb,
            series,
            *season,
            *episode,
            deadline,
        ),
    )
    .await
    .unwrap_or_else(|_| {
        note_cut_off();
        None
    });
    let Some(found) = found else {
        return media.clone();
    };
    MediaRef::Episode {
        imdb: imdb.clone(),
        tmdb: *tmdb_id,
        season: *season,
        episode: *episode,
        tvdb_series: Some(found.series),
        tvdb_episode: found.episode,
        tvdb_aired: found.aired,
        tvdb_previous: found.previous,
        tvdb_aired_ids: found.aired_ids,
        by_id: None,
    }
}

/// What a search knows of a request by fixed id ([`ById`]) for each of its
/// sources ([`resolve_by_id`]).
#[derive(Clone)]
struct ByIdLookup {
    /// The request with the series' TVDB id and the episode's aired-order
    /// data (Step A's fields), numbers still 0.
    base: MediaRef,
    /// Per Jellyfin/Plex source: the episode's numbers in the order that
    /// source counts in, and the TVDB ids of the series.
    library: HashMap<uuid::Uuid, SourceNumbers>,
    /// Xtream's numbers: TMDB's, else the aired ones.
    xtream: Option<(u32, u32)>,
    /// `xtream` holds TMDB's numbers (the request's own or mapped), not the
    /// aired ones: only then the Mediathek asks TMDB by them.
    xtream_is_tmdb: bool,
    /// The TMDB id of the series (looked up for Xtream only).
    tmdb_series: Option<u64>,
    /// The series' IMDb id and the episode's aired numbers (request entries).
    aired: Option<(String, u32, u32)>,
    /// The episode's numbers in the order the series is shown in (the
    /// labels of the request entries).
    shown: Option<(u32, u32)>,
    /// What the TMDB mapping needs when it was left out (no Xtream): the
    /// Mediathek's own step ([`with_tmdb_mapping`]).
    unmapped: Option<Arc<MappingInput>>,
}

/// What [`tmdb_mapping`] works from: what [`by_id_numbers`] found.
struct MappingInput {
    creds: Credentials,
    series: u64,
    wanted: u64,
    /// TVDB's aired list and the wanted episode in it.
    aired: Option<Vec<crate::tvdb::Episode>>,
    found: Option<crate::tvdb::Episode>,
    /// The series' IMDb id, and whether it was looked up already.
    imdb: Option<String>,
    imdb_asked: bool,
    /// The request's TMDB series, and with its numbers (`<series>:tmdb:…`).
    request_tmdb: Option<u64>,
    tmdb_numbers: Option<(u64, (u32, u32))>,
    /// The end of the single steps, and of the whole resolution.
    steps_until: Instant,
    until: Instant,
}

#[derive(Clone)]
struct SourceNumbers {
    at: Option<(u32, u32)>,
    series_ids: Option<Arc<[u64]>>,
    /// The order was detected on this source (see [`ById::own_order`]).
    own_order: bool,
}

impl ByIdLookup {
    /// Nothing resolved: only the episode's own TVDB id counts.
    fn unresolved(media: &MediaRef) -> Self {
        ByIdLookup {
            base: media.clone(),
            library: HashMap::new(),
            xtream: None,
            xtream_is_tmdb: false,
            tmdb_series: None,
            aired: None,
            shown: None,
            unmapped: None,
        }
    }

    /// The request as the source of `a` gets it: the numbers in its
    /// counting (0 and [`ById::numbered`] `false` without).
    fn for_source(&self, a: &Assignment) -> MediaRef {
        let (at, series_ids, tmdb_series, own_order) = match a.source.kind {
            SourceType::Jellyfin | SourceType::Plex => self
                .library
                .get(&a.source.id)
                .map_or((None, None, None, false), |n| {
                    (n.at, n.series_ids.clone(), None, n.own_order)
                }),
            SourceType::Xtream => (self.xtream, None, self.tmdb_series, false),
            // The Mediathek asks TMDB by TMDB's numbers only, never by the
            // aired ones (then it goes by the TVDB id alone).
            SourceType::Mediathek => (
                self.xtream.filter(|_| self.xtream_is_tmdb),
                None,
                self.tmdb_series,
                false,
            ),
            SourceType::M3u => (None, None, None, false),
        };
        let mut media = self.base.clone();
        if let MediaRef::Episode {
            tmdb,
            season,
            episode,
            by_id,
            ..
        } = &mut media
        {
            (*season, *episode) = at.unwrap_or((0, 0));
            if tmdb_series.is_some() {
                *tmdb = tmdb_series;
            }
            *by_id = Some(ById {
                numbered: at.is_some(),
                series_ids,
                own_order,
            });
        }
        media
    }
}

/// How much earlier than [`TVDB_LOOKUP_BUDGET`] the single steps of
/// [`resolve_by_id`] end, so what they found is kept.
const BY_ID_MARGIN: Duration = Duration::from_millis(250);

/// Resolves a request by fixed id for the sources in `assignments` (spec
/// "TVDB Schritt B", "Stream-Anfragen"): the series (from the request, else
/// TVDB's IMDb search), TVDB's aired list (Step A's double-episode data),
/// for every Jellyfin/Plex source the episode's numbers in the order it
/// counts in ([`series_order::known`]: per source, else the series'
/// order; no detection) and for Xtream TMDB's numbers
/// ([`crate::tmdb_episode_map`], else the aired ones). Without TVDB
/// access, on failure and past [`TVDB_LOOKUP_BUDGET`] it is unresolved:
/// only an episode carrying the TVDB id is found.
async fn resolve_by_id(
    state: &AppState,
    assignments: &[Assignment],
    tmdb: &ScopedTmdb,
    media: &MediaRef,
) -> Arc<ByIdLookup> {
    let started = Instant::now();
    let Some(creds) = tvdb_credentials(state).await else {
        return Arc::new(ByIdLookup::unresolved(media));
    };
    let deadline = started + TVDB_LOOKUP_BUDGET;
    let steps = by_id_numbers(
        state,
        assignments,
        tmdb,
        &creds,
        media,
        (deadline - BY_ID_MARGIN, deadline),
    );
    let resolved = tokio::time::timeout_at(deadline.into(), steps)
        .await
        .unwrap_or_else(|_| {
            note_cut_off();
            tracing::debug!("Folgen-Kennung: Auflösung zu langsam");
            ByIdLookup::unresolved(media)
        });
    Arc::new(resolved)
}

/// The steps of [`resolve_by_id`], each ending by `deadline` (the whole
/// resolution by `until`). Xtream's TMDB mapping is part of it only with an
/// Xtream source; else what it needs is kept for the Mediathek
/// ([`with_tmdb_mapping`]).
async fn by_id_numbers(
    state: &AppState,
    assignments: &[Assignment],
    tmdb: &ScopedTmdb,
    creds: &Credentials,
    media: &MediaRef,
    (deadline, until): (Instant, Instant),
) -> ByIdLookup {
    use crate::series_order::{self, Order};
    let mut out = ByIdLookup::unresolved(media);
    let MediaRef::Episode {
        imdb,
        tmdb: request_tmdb,
        season,
        episode,
        tvdb_series,
        tvdb_episode: Some(wanted),
        ..
    } = media
    else {
        return out;
    };
    let wanted = *wanted;
    // A `<series>:tmdb:<episode>` resolved to its TVDB episode carries
    // TMDB's series and numbers (a fixed id parsed from the request has
    // numbers 0): Xtream takes them as they are.
    let tmdb_numbers = request_tmdb
        .filter(|_| *episode > 0)
        .map(|t| (t, (*season, *episode)));
    let series = match (tvdb_series, request_tmdb) {
        (Some(id), _) => Some(*id),
        // A `tmdb:` series: TVDB's id from TMDB's `external_ids`.
        (None, Some(t)) => crate::tmdb_discover::tvdb_for_tmdb_series(state, *t).await,
        (None, None) => {
            let ids = SeriesIds {
                imdb: imdb.as_deref(),
                tmdb: None,
            };
            tvdb_match::series_id(&state.tvdb, creds, tmdb, ids, deadline).await
        }
    };
    let Some(series) = series else {
        return out;
    };
    let list = |order: Order| async move {
        state
            .tvdb
            .series_episodes(creds, series, order.as_tvdb(), "eng", deadline)
            .await
            .ok()
    };
    let aired = list(Order::Aired).await;
    let found = aired
        .as_deref()
        .and_then(|l| l.iter().find(|e| e.id == wanted));
    if let MediaRef::Episode {
        tvdb_series,
        tvdb_aired,
        tvdb_previous,
        tvdb_aired_ids,
        ..
    } = &mut out.base
    {
        *tvdb_series = Some(series);
        *tvdb_aired = found.and_then(|e| e.aired.clone());
        *tvdb_previous = found.and_then(|e| {
            let before = aired
                .as_deref()?
                .iter()
                .find(|p| p.season == e.season && Some(p.number) == e.number.checked_sub(1))?;
            (e.aired.is_some() && before.aired == e.aired).then_some(before.id)
        });
        *tvdb_aired_ids = aired.as_deref().map(|l| sorted_ids(l, &[]));
    }

    // No detection here (too little time, and it would read every library
    // source): only what is stored or remembered; else the fallback
    // without per-source orders (`own_order` false).
    let order = series_order::known(state, series).await;
    let mut lists: HashMap<Order, Option<Vec<crate::tvdb::Episode>>> = HashMap::new();
    lists.insert(Order::Aired, aired.clone());
    let library: Vec<&Assignment> = assignments.iter().filter(|a| matches_by_tvdb(a)).collect();
    if !library.is_empty() {
        for a in library {
            let o = crate::series_meta::source_order(&order, a.source.id);
            if let std::collections::hash_map::Entry::Vacant(slot) = lists.entry(o) {
                slot.insert(list(o).await);
            }
            let in_order = lists[&o].as_deref();
            let at = in_order
                .and_then(|l| l.iter().find(|e| e.id == wanted))
                .map(|e| (e.season, e.number));
            let series_ids = match (aired.as_deref(), in_order) {
                (Some(aired), Some(l)) => Some(sorted_ids(aired, l)),
                _ => None,
            };
            out.library.insert(
                a.source.id,
                SourceNumbers {
                    at,
                    series_ids,
                    own_order: order.per_source.contains_key(&a.source.id),
                },
            );
        }
    }

    let has_xtream = assignments
        .iter()
        .any(|a| a.source.kind == SourceType::Xtream);
    // The series' IMDb id: the request's, else TVDB's (request entries of
    // the aired numbers, Xtream's TMDB mapping).
    let imdb_asked = imdb.is_some() || found.is_some() || has_xtream;
    let imdb = match imdb {
        Some(imdb) => Some(imdb.clone()),
        None if found.is_some() || has_xtream => state
            .tvdb
            .series_info(creds, series, "eng", deadline)
            .await
            .ok()
            .and_then(|info| info.imdb),
        None => None,
    };
    if let (Some(imdb), Some(e)) = (&imdb, found) {
        out.aired = Some((imdb.clone(), e.season, e.number));
        // The labels name the numbers the app shows: those of the series'
        // order (Teil C: DVD S1E2 is "episode 2", not aired S1E3).
        if let std::collections::hash_map::Entry::Vacant(slot) = lists.entry(order.order) {
            slot.insert(list(order.order).await);
        }
        out.shown = lists[&order.order]
            .as_deref()
            .and_then(|l| l.iter().find(|e| e.id == wanted))
            .map(|e| (e.season, e.number));
    }
    let input = MappingInput {
        creds: creds.clone(),
        series,
        wanted,
        found: found.cloned(),
        aired,
        imdb,
        imdb_asked,
        request_tmdb: *request_tmdb,
        tmdb_numbers,
        steps_until: deadline,
        until,
    };
    if has_xtream {
        tmdb_mapping(state, tmdb, &input, &mut out).await;
    } else {
        out.unmapped = Some(Arc::new(input));
    }
    out
}

/// `resolved` with the TMDB mapping ([`tmdb_mapping`]) the Mediathek asks
/// TMDB by, when it was left out (no Xtream source) and a loaded Mediathek
/// is assigned; within the same time limit as `resolved`
/// ([`TVDB_LOOKUP_BUDGET`]), past it `resolved` as it is. Only the
/// Mediathek waits for this.
async fn with_tmdb_mapping(
    state: &AppState,
    tmdb: &ScopedTmdb,
    resolved: impl Future<Output = Arc<ByIdLookup>>,
) -> Arc<ByIdLookup> {
    let resolved = resolved.await;
    let Some(input) = resolved.unmapped.clone() else {
        return resolved;
    };
    if state.mediathek_index.current().is_none() {
        return resolved;
    }
    let mut out = (*resolved).clone();
    let steps = async {
        tmdb_mapping(state, tmdb, &input, &mut out).await;
        out
    };
    match tokio::time::timeout_at(input.until.into(), steps).await {
        Ok(out) => Arc::new(out),
        Err(_) => {
            note_cut_off();
            tracing::debug!("Folgen-Kennung: TMDB-Zuordnung zu langsam");
            resolved
        }
    }
}

/// The episode's TMDB numbers for Xtream and the Mediathek: the request's
/// own (`<series>:tmdb:…`), else mapped by air date
/// ([`crate::tmdb_episode_map`]), else the aired ones (Xtream only).
async fn tmdb_mapping(
    state: &AppState,
    tmdb: &ScopedTmdb,
    input: &MappingInput,
    out: &mut ByIdLookup,
) {
    use crate::series_order::Order;
    let MappingInput {
        creds,
        series,
        wanted,
        aired,
        found,
        request_tmdb,
        tmdb_numbers,
        steps_until: deadline,
        ..
    } = input;
    let (series, wanted, deadline) = (*series, *wanted, *deadline);
    let imdb = match (&input.imdb, input.imdb_asked) {
        (Some(imdb), _) => Some(imdb.clone()),
        (None, true) => None,
        (None, false) => state
            .tvdb
            .series_info(creds, series, "eng", deadline)
            .await
            .ok()
            .and_then(|info| info.imdb),
    };
    let found = found.as_ref();
    let list = |order: Order| async move {
        state
            .tvdb
            .series_episodes(creds, series, order.as_tvdb(), "eng", deadline)
            .await
            .ok()
    };
    if let Some((t, numbers)) = *tmdb_numbers {
        out.tmdb_series = Some(t);
        out.xtream = Some(numbers);
        out.xtream_is_tmdb = true;
    } else if let Some(aired) = aired.as_deref() {
        // A record of another order only (DVD, absolute) maps by its own
        // air date there.
        let own = match found {
            Some(e) => Some(e.clone()),
            None => {
                let mut own = None;
                for o in [Order::Dvd, Order::Absolute] {
                    own = list(o)
                        .await
                        .and_then(|l| l.into_iter().find(|e| e.id == wanted));
                    if own.is_some() {
                        break;
                    }
                }
                own
            }
        };
        use crate::tmdb_episode_map::Mapping;
        // `Err`: TMDB failed or too slow, `Ok(None)`: no TMDB series.
        let tmdb_series = match (&imdb, &own) {
            // A `tmdb:` series names it.
            (_, Some(_)) if request_tmdb.is_some() => Ok(*request_tmdb),
            (Some(imdb), Some(_)) => tokio::time::timeout_at(
                deadline.into(),
                tmdb.imdb_to_tmdb_checked(imdb, crate::tmdb::MediaKind::Series),
            )
            .await
            .map_err(|_| ())
            .and_then(|found| found.map_err(|_| ())),
            _ => Ok(None),
        };
        let mapping = match (tmdb_series, &own) {
            (Err(()), _) => Mapping::Failed,
            (Ok(Some(t)), Some(e)) => tokio::time::timeout_at(
                deadline.into(),
                crate::tmdb_episode_map::tmdb_episode(state, t, e, aired),
            )
            .await
            .unwrap_or(Mapping::Failed),
            _ => Mapping::NoMapping,
        };
        out.tmdb_series = tmdb_series.ok().flatten();
        // The aired numbers only without TMDB to compare, and only for an
        // aired-order episode; an unclear match or a failure gives none.
        out.xtream_is_tmdb = matches!(mapping, Mapping::Mapped(_));
        out.xtream = match mapping {
            Mapping::Mapped(numbers) => Some(numbers),
            Mapping::NoMapping => found.map(|e| (e.season, e.number)),
            Mapping::Unclear | Mapping::Failed => None,
        };
    }
}

/// The ids of the episodes of `a` and `b`, sorted, each once.
fn sorted_ids(a: &[crate::tvdb::Episode], b: &[crate::tvdb::Episode]) -> Arc<[u64]> {
    let mut ids: Vec<u64> = a.iter().chain(b).map(|e| e.id).collect();
    ids.sort_unstable();
    ids.dedup();
    Arc::from(ids)
}

/// Whether the source of `a` prefers an episode's TVDB id over its numbers.
fn matches_by_tvdb(a: &Assignment) -> bool {
    matches!(a.source.kind, SourceType::Jellyfin | SourceType::Plex)
}

/// Whether the source of `a` gets the request's TVDB ids looked up by its
/// numbers ([`with_tvdb_ids`]): Jellyfin and Plex, and the Mediathek while
/// its film list is loaded (episode names from TVDB).
fn wants_tvdb_ids(state: &AppState, a: &Assignment) -> bool {
    matches_by_tvdb(a) || mediathek_ready(state, a)
}

/// Whether `a` is the Mediathek with its film list loaded (a cold one
/// answers at once, so nothing is looked up for it).
fn mediathek_ready(state: &AppState, a: &Assignment) -> bool {
    a.source.kind == SourceType::Mediathek && state.mediathek_index.current().is_some()
}

/// Whether the source of `a` counts episodes by TMDB's numbers (Xtream) or
/// asks TMDB by them (the Mediathek's episode names).
fn counts_by_tmdb(a: &Assignment) -> bool {
    matches!(a.source.kind, SourceType::Xtream | SourceType::Mediathek)
}

/// Tivio's TVDB access from [`tivio_keys`]: `None` when the API key is not
/// stored, or key or PIN do not open (then TVDB is not asked at all), and
/// when the database fails (see [`tvdb_access`] to tell that apart).
pub(crate) async fn tvdb_credentials(state: &AppState) -> Option<Credentials> {
    tvdb_access(state).await.ok().flatten()
}

/// The database failed while reading Tivio's TVDB access: whether there is
/// access is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AccessUnknown;

/// Tivio's TVDB access like [`tvdb_credentials`], but a database failure is
/// `Err` (no answer), never "no access": a caller that would take another
/// way without access (TMDB's list) must not take it on a failure.
pub(crate) async fn tvdb_access(state: &AppState) -> Result<Option<Credentials>, AccessUnknown> {
    let (db, secret) = (&state.db, &state.config.secret_key);
    let read = |name| async move {
        match tivio_keys::get(db, secret, name).await {
            Ok(KeyState::Present(value)) => Ok(Some(Some(value))),
            Ok(KeyState::Missing) => Ok(Some(None)),
            Ok(KeyState::Unreadable) => Ok(None),
            Err(_) => {
                tracing::warn!(error = "database", "Add-on: TVDB-Zugang nicht lesbar");
                Err(AccessUnknown)
            }
        }
    };
    let Some(Some(apikey)) = read(TVDB_APIKEY).await? else {
        return Ok(None);
    };
    let Some(pin) = read(TVDB_PIN).await? else {
        return Ok(None);
    };
    Ok(Some(Credentials { apikey, pin }))
}

/// The profile behind an add-on key and whether its account is a home
/// network account (as of the query).
pub(crate) struct KeyProfile {
    pub profile: ProfileRef,
    pub home_network: bool,
}

/// The profile of an add-on key, unless the account is deleted, banned or
/// disabled.
pub(crate) async fn profile_for_key(db: &PgPool, key: &str) -> sqlx::Result<Option<KeyProfile>> {
    let row: Option<(uuid::Uuid, i16, bool)> = sqlx::query_as(
        "SELECT k.user_id, k.profile_index, coalesce(m.home_network, false)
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
    Ok(
        row.map(|(user_id, profile_index, home_network)| KeyProfile {
            profile: ProfileRef {
                user_id,
                profile_index,
            },
            home_network,
        }),
    )
}

/// Candidates of one source, highest first; [`SourceAnswer::Failed`] on any
/// failure or after [`SOURCE_TIMEOUT`] ([`COLD_SOURCE_TIMEOUT`] while its
/// index is cold). The time limit includes waiting for `media` (the TVDB
/// step, see [`search_sources`]).
async fn lookup(
    state: &AppState,
    a: &Assignment,
    tmdb: &ScopedTmdb,
    media: impl Future<Output = MediaRef>,
) -> SourceAnswer {
    let source_id = a.source.id;
    let provider = match provider_for(state, a, tmdb.clone()) {
        Ok(Some(p)) => p,
        Ok(None) => return SourceAnswer::Streams(Vec::new()),
        Err(class) => {
            tracing::warn!(%source_id, error = class, "Add-on: Quelle übersprungen");
            return SourceAnswer::Failed;
        }
    };
    let warmth = provider.warmth();
    let limit = match warmth {
        Warmth::Cold => COLD_SOURCE_TIMEOUT,
        Warmth::Ready | Warmth::Failing => SOURCE_TIMEOUT,
    };
    let streams = async {
        let media = media.await;
        provider.streams(&media).await
    };
    match tokio::time::timeout(limit, streams).await {
        Ok(Ok(mut candidates)) => {
            // Stable; `Reverse(None)` sorts after every `Reverse(Some(_))`.
            // The Mediathek keeps its own order (the normal cut first).
            if a.source.kind != SourceType::Mediathek {
                candidates.sort_by_key(|c| std::cmp::Reverse(c.height));
            }
            SourceAnswer::Streams(candidates)
        }
        Ok(Err(_)) => {
            tracing::warn!(%source_id, error = "provider", "Add-on: Quelle übersprungen");
            SourceAnswer::Failed
        }
        // The Mediathek only ever finds what TMDB/TVDB confirm in time
        // ([`crate::providers::mediathek::LOOKUP_BUDGET`]): too slow is
        // "nothing found", never "no answer" (that would hide the request
        // entries and another source's hit).
        Err(_) if a.source.kind == SourceType::Mediathek => {
            note_cut_off();
            tracing::debug!(%source_id, "Add-on: Mediathek zu langsam, nichts gefunden");
            SourceAnswer::Streams(Vec::new())
        }
        Err(_) => {
            // Too slow may answer next time; a source known to be down
            // ([`Warmth::Failing`]) will not.
            if warmth != Warmth::Failing {
                note_cut_off();
            }
            tracing::warn!(%source_id, error = "timeout", "Add-on: Quelle übersprungen");
            SourceAnswer::Failed
        }
    }
}

/// Starts building the library indexes of every access some profile streams
/// through, each in its own task, so the first stream request does not wait
/// for them; returns once they are started, with their handles (a slow
/// source holds up nothing). Indexes that exist are left alone (they refresh
/// on use); a build already running is joined, not repeated. Failures are
/// logged per source, without address or credential. `Err` when the
/// assignments could not be read.
pub async fn warm_indexes(
    state: &AppState,
) -> Result<Vec<tokio::task::JoinHandle<()>>, crate::db::Error> {
    let assignments = crate::db::active_assignments(&state.db, &state.config.secret_key).await?;
    Ok(assignments
        .iter()
        .filter_map(|a| {
            let source_id = a.source.id;
            // Building an index needs no IMDb mapping, so no profile key.
            match provider_for(state, a, state.tmdb.scoped(None)) {
                Ok(Some(provider)) => Some(tokio::spawn(async move {
                    if provider.warm().await.is_err() {
                        tracing::warn!(%source_id, "Add-on: Index konnte nicht vorab aufgebaut werden");
                    }
                })),
                Ok(None) => None,
                Err(class) => {
                    tracing::warn!(%source_id, error = class, "Add-on: Index nicht vorab aufgebaut");
                    None
                }
            }
        })
        .collect())
}

/// The provider for an assignment (with the access it points to): `Ok(None)`
/// when the type has no provider; `Err(class)` for unusable stored data.
/// `tmdb` carries the key of the requesting profile.
pub(crate) fn provider_for(
    state: &AppState,
    a: &Assignment,
    tmdb: ScopedTmdb,
) -> Result<Option<Box<dyn StreamProvider>>, &'static str> {
    // Before credential parsing and URL checks: no credential, and the
    // film list is no address of the source.
    if a.source.kind == SourceType::Mediathek {
        return Ok(Some(Box::new(Mediathek {
            state: state.clone(),
            tmdb,
        })));
    }
    let credential =
        AccessCredential::parse(a.source.kind, &a.credential.0).map_err(|_| "credential")?;
    let public: Url = a.source.public_url.parse().map_err(|_| "url")?;
    // Internal, else home network, else public address.
    let internal: Url = a.source.query_base().parse().map_err(|_| "url")?;
    let policy = NetPolicy::for_owner(a.root_source, state.config.allow_private_sources);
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
            tmdb,
            cache: state.xtream_index.clone(),
            policy,
        }),
        // Handled before the credential is parsed.
        AccessCredential::Mediathek => return Ok(None),
    }))
}

// --- Play links (home network) ----------------------------------------------
//
// For home network accounts, stream URLs of sources with a home address are
// play links on Tivio: `{TIVIO_PUBLIC_URL}/addon/{key}/play/{blob}`. The blob
// is a [`PlayTarget`] sealed with the instance key and bound to the add-on key
// (AAD); it names source and access and carries the path relative to the
// source's base, never a host.
// At play time the endpoint checks everything again against the database and
// redirects to the home address (device at home) or the public one.

/// How long a play link stays valid.
const PLAY_MAX_AGE_SECS: i64 = 30 * 24 * 60 * 60;
/// Accepted clock skew for links issued "in the future" (clock steps back).
const PLAY_CLOCK_SKEW_SECS: i64 = 5 * 60;
/// At most one warning about undeterminable device addresses per this time.
const DEVICE_WARNING_EVERY_SECS: i64 = 60 * 60;

/// The play link for `candidate_url` of `source` (served through
/// `access_id`), or `None` when the URL stays as it is: the source has no
/// home address, or the URL does not lie below the source's public base.
/// Only called for home network accounts.
pub fn play_link(
    state: &AppState,
    key: &str,
    source: &Source,
    access_id: uuid::Uuid,
    candidate_url: &str,
) -> Option<String> {
    source.home_url.as_deref().filter(|u| !u.is_empty())?;
    let base = base_url(&source.public_url)?;
    let rest = candidate_url.strip_prefix(base_prefix(&base))?;
    if !is_relative_path(rest) {
        return None;
    }
    let blob = seal_play(
        &state.config.secret_key,
        key,
        source.id,
        access_id,
        rest,
        unix_now(),
    );
    Some(format!(
        "{}/addon/{key}/play/{blob}",
        state.config.public_url.trim_end_matches('/')
    ))
}

/// A source address as a base: parsed, without query and fragment.
fn base_url(raw: &str) -> Option<Url> {
    let mut url: Url = raw.parse().ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

/// The base as a string prefix, without trailing `/`.
fn base_prefix(base: &Url) -> &str {
    base.as_str().trim_end_matches('/')
}

/// A path (with query) that can only extend a base: starts with one `/`,
/// no backslashes (special schemes read them as `/`).
fn is_relative_path(p: &str) -> bool {
    p.starts_with('/') && !p.starts_with("//") && !p.contains('\\')
}

/// `base` + `path`, as long as the result stays on the base's origin and
/// below its path; `None` otherwise.
fn redirect_target(base: &str, path: &str) -> Option<HeaderValue> {
    if !is_relative_path(path) {
        return None;
    }
    let base = base_url(base)?;
    let prefix = base_prefix(&base);
    let joined: Url = format!("{prefix}{path}").parse().ok()?;
    let below = joined
        .as_str()
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('/'));
    if joined.origin() != base.origin() || !below {
        return None;
    }
    HeaderValue::from_str(joined.as_str()).ok()
}

/// Whether a link issued at `issued_at` is still valid at `now`.
fn play_link_is_fresh(issued_at: i64, now: i64) -> bool {
    issued_at <= now.saturating_add(PLAY_CLOCK_SKEW_SECS)
        && now.saturating_sub(issued_at) <= PLAY_MAX_AGE_SECS
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// `GET`/`HEAD /addon/{key}/play/{blob}`: 302 to the source, 404 without
/// details for anything invalid. Never cached, never sends a referrer on.
async fn play(
    State(state): State<AppState>,
    Path((key, blob)): Path<(String, String)>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Response {
    let peer = connect.map(|Extension(ConnectInfo(peer))| peer);
    let device = || {
        let ip = peer.and_then(|p| session::device_ip(&headers, p, state.config.proxy_hops));
        if ip.is_none() && take_warning_slot(&LAST_DEVICE_WARNING, unix_now()) {
            tracing::warn!(
                "Heimnetz-Erkennung: Geräte-Adresse nicht bestimmbar – TIVIO_PROXY_HOPS prüfen"
            );
        }
        ip
    };
    let mut response = match play_location(&state, &key, &blob, device).await {
        Some(location) => (StatusCode::FOUND, [(header::LOCATION, location)]).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    };
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// Where a play link leads now; `None` for a broken, foreign or expired
/// blob, an unknown key or locked account, or a source no longer assigned
/// to the profile through the access the link names.
/// `device` is only asked when the home address is a choice at all.
async fn play_location(
    state: &AppState,
    key: &str,
    blob: &str,
    device: impl FnOnce() -> Option<IpAddr>,
) -> Option<HeaderValue> {
    let sealed = URL_SAFE_NO_PAD.decode(blob).ok()?;
    let plain = crate::crypto::open(&state.config.secret_key, &play_aad(key), &sealed).ok()?;
    let target: PlayTarget = serde_json::from_slice(&plain).ok()?;
    if !play_link_is_fresh(target.t, unix_now()) {
        return None;
    }
    let account = match profile_for_key(&state.db, key).await {
        Ok(account) => account?,
        Err(_) => {
            tracing::warn!(error = "database", "Add-on: Schlüssel nicht prüfbar");
            return None;
        }
    };
    let source =
        match crate::db::assigned_source(&state.db, account.profile, target.s, target.a).await {
            Ok(source) => source?,
            Err(_) => {
                tracing::warn!(error = "database", "Add-on: Quelle nicht ladbar");
                return None;
            }
        };
    let home_url = source
        .home_url
        .as_deref()
        .filter(|u| account.home_network && !u.is_empty());
    let base = match home_url {
        Some(home) if state.home.is_home(device()) => home,
        _ => &source.public_url,
    };
    redirect_target(base, &target.p)
}

/// Unix seconds of the last warning about an undeterminable device address.
static LAST_DEVICE_WARNING: AtomicI64 = AtomicI64::new(i64::MIN);

/// Whether a warning may be written at `now` (none within the last
/// [`DEVICE_WARNING_EVERY_SECS`]); claims the slot if so.
fn take_warning_slot(last: &AtomicI64, now: i64) -> bool {
    let before = last.load(Ordering::Relaxed);
    now.saturating_sub(before) >= DEVICE_WARNING_EVERY_SECS
        && last
            .compare_exchange(before, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

/// What a play link points to: source `s` through access `a`, path and
/// query `p` relative to the source's base, issued at `t` (unix seconds).
#[derive(serde::Serialize, serde::Deserialize)]
struct PlayTarget {
    s: uuid::Uuid,
    a: uuid::Uuid,
    p: String,
    t: i64,
}

/// AAD of a play link: binds it to the add-on key it was issued for.
fn play_aad(key: &str) -> String {
    format!("tivio-play:{}", crate::crypto::hash_addon_key(key))
}

/// The blob of a play link (base64url of the sealed [`PlayTarget`]).
/// Public so that tests can issue links with another age.
pub fn seal_play(
    secret: &[u8; 32],
    key: &str,
    source_id: uuid::Uuid,
    access_id: uuid::Uuid,
    path: &str,
    issued_at: i64,
) -> String {
    let plain = serde_json::to_vec(&PlayTarget {
        s: source_id,
        a: access_id,
        p: path.to_owned(),
        t: issued_at,
    })
    .expect("a play target always serialises");
    URL_SAFE_NO_PAD.encode(crate::crypto::seal(secret, &play_aad(key), &plain))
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
            tvdb_series: None,
            tvdb_episode: None,
            tvdb_aired: None,
            tvdb_previous: None,
            tvdb_aired_ids: None,
            by_id: None,
        })
    }

    #[test]
    fn play_links_live_thirty_days() {
        let now = 1_800_000_000;
        assert!(play_link_is_fresh(now, now));
        assert!(play_link_is_fresh(now - PLAY_MAX_AGE_SECS, now));
        assert!(!play_link_is_fresh(now - PLAY_MAX_AGE_SECS - 1, now));
        assert!(play_link_is_fresh(now + PLAY_CLOCK_SKEW_SECS, now));
        assert!(!play_link_is_fresh(now + PLAY_CLOCK_SKEW_SECS + 1, now));
        assert!(!play_link_is_fresh(i64::MIN, now));
        assert!(!play_link_is_fresh(i64::MAX, now));
    }

    #[test]
    fn device_warning_at_most_hourly() {
        let last = AtomicI64::new(i64::MIN);
        assert!(take_warning_slot(&last, 1000));
        assert!(!take_warning_slot(&last, 1000));
        assert!(!take_warning_slot(
            &last,
            1000 + DEVICE_WARNING_EVERY_SECS - 1
        ));
        assert!(take_warning_slot(&last, 1000 + DEVICE_WARNING_EVERY_SECS));
        assert!(!take_warning_slot(
            &last,
            1000 + DEVICE_WARNING_EVERY_SECS + 1
        ));
    }

    #[test]
    fn redirects_stay_on_the_base() {
        let to = |base: &str, path: &str| {
            redirect_target(base, path).map(|v| v.to_str().unwrap().to_owned())
        };
        assert_eq!(
            to("https://jelly.example", "/Videos/1/stream?api_key=a").as_deref(),
            Some("https://jelly.example/Videos/1/stream?api_key=a")
        );
        assert_eq!(
            to("http://192.168.3.28:8096/jf/", "/Videos/1").as_deref(),
            Some("http://192.168.3.28:8096/jf/Videos/1")
        );
        for path in [
            "",
            "Videos/1",
            "//evil.example/x",
            "/\\evil.example/x",
            "\\\\evil.example/x",
            "@evil.example/x",
            ":8443/x",
            ".evil.example/x",
            "https://evil.example/x",
            "?x=1",
            "#x",
        ] {
            assert_eq!(to("https://jelly.example", path), None, "{path:?}");
            assert_eq!(to("http://192.168.3.28:8096/jf", path), None, "{path:?}");
        }
        // `..` cannot climb out of the base path.
        assert_eq!(to("http://192.168.3.28:8096/jf", "/../admin"), None);
        assert_eq!(to("not a url", "/x"), None);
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

    /// The fixed episode id of Tivio's `meta` (`<series>:tvdb:<episode>`):
    /// the numbers stay 0 until the search resolves them per source.
    #[test]
    fn parse_tvdb_episode_id() {
        let by_id_tmdb =
            |imdb: Option<&str>, tmdb: Option<u64>, tvdb_series: Option<u64>, tvdb: u64| {
                Some(MediaRef::Episode {
                    imdb: imdb.map(str::to_owned),
                    tmdb,
                    season: 0,
                    episode: 0,
                    tvdb_series,
                    tvdb_episode: Some(tvdb),
                    tvdb_aired: None,
                    tvdb_previous: None,
                    tvdb_aired_ids: None,
                    by_id: Some(crate::providers::ById::default()),
                })
            };
        let by_id = |imdb: Option<&str>, tvdb_series: Option<u64>, tvdb: u64| {
            by_id_tmdb(imdb, None, tvdb_series, tvdb)
        };
        assert_eq!(
            parse_id("series", "tt0118480:tvdb:7497869"),
            by_id(Some("tt0118480"), None, 7497869)
        );
        assert_eq!(
            parse_id("series", "tvdb:72449:tvdb:7497869"),
            by_id(None, Some(72449), 7497869)
        );
        // A `tmdb:` series with TVDB (its list is TVDB's).
        assert_eq!(
            parse_id("series", "tmdb:4629:tvdb:7497869"),
            by_id_tmdb(None, Some(4629), None, 7497869)
        );
        for (kind, id) in [
            ("movie", "tt0118480:tvdb:7497869"),
            ("movie", "tvdb:72449"),
            ("series", "tvdb:72449"),
            ("series", "tvdb:72449:1:2"),
            ("series", "tvdb:0:tvdb:7497869"),
            ("series", "tvdb:72449:tvdb:0"),
            ("series", "tvdb:72449:tvdb:"),
            ("series", "tvdb::tvdb:1"),
            ("series", "tt0118480:tvdb:x1"),
            ("series", "tt0118480:tvdb:+1"),
            ("series", "tt0118480:tvdb:1:2"),
            ("series", "tt0118480:tmdb:1"),
            ("series", "tt0118480:tvdb"),
            ("series", "tmdb:0:tvdb:1"),
            ("series", "tmdb:1399:tvdb:0"),
            ("movie", "tmdb:1399:tvdb:1"),
            ("series", "tt0118480:tvdb:99999999999999999999999"),
        ] {
            assert_eq!(parse_id(kind, id), None, "{kind}/{id}");
        }
    }
}
