//! The request and status entries in the add-on's stream list and their
//! links (`/addon/{key}/anfrage/{blob}.mp4`), against Radarr, Sonarr and
//! TMDB as wiremock servers.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType, UserId};
use tivio::i18n::Lang;
use tivio::net::NetPolicy;
use tivio::requests::Requests;
use tivio::requests::arr::ServiceKind;
use tivio::requests::clips::{self, Clip};
use tivio::requests::guard::{AUTOPLAY_GUARD, Guard};
use tivio::requests::link::{RequestKind, RequestTarget, open_request, seal_request};
use tivio::requests::live::{self, Live, LiveTiming};
use tivio::tmdb::Tmdb;
use tower::ServiceExt;
use wiremock::matchers::{any, body_partial_json, header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
/// No source has it; TMDB knows it as movie 603 and as series 1399.
const UNKNOWN: &str = "tt999";
const MOVIE_TMDB: u64 = 603;
const SERIES_TMDB: u64 = 1399;
const SERIES_TVDB: u64 = 121361;
const RADARR_KEY: &str = "radarr-key";
const SONARR_KEY: &str = "sonarr-key";

fn profile(user_id: UserId, profile_index: i16) -> ProfileRef {
    ProfileRef {
        user_id,
        profile_index,
    }
}

fn fixture(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/plex/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn plex_api(p: &str, token: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(p.to_string()))
        .and(header_is("x-plex-token", token))
}

/// A Plex server whose library (sections, movies, shows) knows "The Matrix"
/// (tt0133093) as ratingKey 501 for `token`, with its detail.
async fn mount_plex(server: &MockServer, token: &str) {
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    plex_api("/library/sections", token)
        .respond_with(ok(fixture("sections.json")))
        .mount(server)
        .await;
    plex_api("/library/sections/1/all", token)
        .and(query_param("includeGuids", "1"))
        .respond_with(ok(fixture("movies_section.json")))
        .mount(server)
        .await;
    plex_api("/library/sections/2/all", token)
        .and(query_param("includeGuids", "1"))
        .respond_with(ok(fixture("shows_section.json")))
        .mount(server)
        .await;
    plex_api("/library/metadata/501", token)
        .respond_with(ok(fixture("movie_detail.json")))
        .mount(server)
        .await;
}

/// TMDB: [`UNKNOWN`] is the movie "The Matrix" ([`MOVIE_TMDB`]) and the
/// series "Game of Thrones" ([`SERIES_TMDB`], TVDB [`SERIES_TVDB`]).
async fn mount_tmdb(server: &MockServer) {
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{UNKNOWN}")))
        .respond_with(ok(json!({
            "movie_results": [{"id": MOVIE_TMDB, "title": "The Matrix"}],
            "tv_results": [{"id": SERIES_TMDB, "name": "Game of Thrones"}],
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{MOVIE_TMDB}")))
        .respond_with(ok(json!({"id": MOVIE_TMDB, "title": "The Matrix"})))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{SERIES_TMDB}")))
        .respond_with(ok(json!({"id": SERIES_TMDB, "name": "Game of Thrones"})))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{SERIES_TMDB}/external_ids")))
        .respond_with(ok(json!({"id": SERIES_TMDB, "tvdb_id": SERIES_TVDB})))
        .mount(server)
        .await;
}

/// Database, pool and app with TMDB at a mock (keep the server alive).
async fn setup(test: &str) -> Option<(String, PgPool, Router, MockServer)> {
    let tmdb = MockServer::start().await;
    mount_tmdb(&tmdb).await;
    setup_with_tmdb(test, tmdb).await
}

/// [`setup`] with TMDB at `tmdb`, as the test mounted it.
async fn setup_with_tmdb(
    test: &str,
    tmdb: MockServer,
) -> Option<(String, PgPool, Router, MockServer)> {
    setup_with(test, tmdb, Guard::default()).await
}

/// [`setup`] with TMDB at `tmdb` and the request guard `guard`.
async fn setup_with(
    test: &str,
    tmdb: MockServer,
    guard: Guard,
) -> Option<(String, PgPool, Router, MockServer)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.requests = Arc::new(Requests {
        guard,
        ..Requests::default()
    });
    Some((url, pool, tivio::app(state, Router::new()), tmdb))
}

async fn plex_source(pool: &PgPool, owner: UserId, name: &str, server: &MockServer) -> Source {
    db::create_source(
        pool,
        &KEY,
        &Actor::User(owner),
        Some(owner),
        NewSource {
            kind: SourceType::Plex,
            name: name.to_owned(),
            internal_url: Some(server.uri()),
            home_url: None,
            public_url: format!("https://{name}.example"),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
}

/// Gives profile `p` (of the source's owner) its own access with `token`.
async fn assign(pool: &PgPool, source: &Source, p: ProfileRef, token: &str) {
    let owner = Actor::User(source.owner_user_id.unwrap());
    let credential = AccessCredential::Plex {
        token: token.to_owned(),
    };
    let label = format!("Profil {}", p.profile_index);
    let access = db::create_access(pool, &KEY, &owner, source.id, &label, &credential)
        .await
        .unwrap();
    db::grant_access(pool, &owner, access, p.user_id)
        .await
        .unwrap();
    db::assign_profile(pool, PUBLIC_URL, &owner, p, access)
        .await
        .unwrap();
}

/// The add-on key of a profile, read from its managed add-on row.
async fn addon_key(pool: &PgPool, p: ProfileRef) -> String {
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .fetch_one(pool)
    .await
    .unwrap();
    url.strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned()
}

async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(header::HeaderName, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(name, *value);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

async fn streams_with(
    app: &Router,
    key: &str,
    kind: &str,
    id: &str,
    headers: &[(header::HeaderName, &str)],
) -> Vec<Value> {
    let (status, _, body) = request(
        app,
        Method::GET,
        &format!("/addon/{key}/stream/{kind}/{id}.json"),
        headers,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["streams"].as_array().unwrap().clone()
}

async fn streams(app: &Router, key: &str, kind: &str, id: &str) -> Vec<Value> {
    streams_with(app, key, kind, id, &[]).await
}

/// The path of a request link (without the host).
fn link_path(entry: &Value) -> String {
    entry["url"]
        .as_str()
        .unwrap()
        .strip_prefix(PUBLIC_URL)
        .unwrap()
        .to_owned()
}

/// The target sealed into an entry's link.
fn target_of(entry: &Value, key: &str) -> RequestTarget {
    let link = entry["url"].as_str().unwrap();
    let blob = link
        .rsplit('/')
        .next()
        .unwrap()
        .strip_suffix(".mp4")
        .unwrap();
    open_request(&KEY, key, blob, common::now()).unwrap()
}

fn marker(entry: &Value) -> &Value {
    &entry["behaviorHints"]["tivioRequest"]
}

/// The marker without its links (`requestUrl`, `statusUrl`) and without
/// `live` (always `true`).
fn marker_fields(entry: &Value) -> Value {
    let mut m = marker(entry).clone();
    let fields = m.as_object_mut().unwrap();
    fields.remove("requestUrl");
    fields.remove("statusUrl");
    assert_eq!(fields.remove("live"), Some(json!(true)), "{entry}");
    m
}

/// The services are one row per kind for the whole database: the tests
/// that change them run one at a time.
static SERVICE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn clear_services(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.request_services")
        .execute(pool)
        .await
        .unwrap();
}

/// Stores the service `kind` at `url`, `complete` or without its quality
/// profile.
async fn save_service(pool: &PgPool, kind: ServiceKind, url: &str, complete: bool) {
    let (api_key, root) = match kind {
        ServiceKind::Radarr => (RADARR_KEY, "/movies"),
        ServiceKind::Sonarr => (SONARR_KEY, "/tv"),
    };
    db::requests::save_request_service(
        pool,
        &KEY,
        PUBLIC_URL,
        &Actor::Root,
        kind,
        db::requests::ServiceUpdate {
            url: url.to_owned(),
            api_key: Some(api_key.to_owned()),
            quality_profile_id: complete.then_some(4),
            quality_profile_name: Some("HD".to_owned()),
            root_folder_path: Some(root.to_owned()),
            minimum_availability: (kind == ServiceKind::Radarr).then(|| "released".to_owned()),
        },
    )
    .await
    .unwrap();
}

/// Only Radarr, at `server`.
async fn only_radarr(pool: &PgPool, server: &MockServer, complete: bool) {
    clear_services(pool).await;
    save_service(pool, ServiceKind::Radarr, &server.uri(), complete).await;
}

/// Only Sonarr, at `server`.
async fn only_sonarr(pool: &PgPool, server: &MockServer) {
    clear_services(pool).await;
    save_service(pool, ServiceKind::Sonarr, &server.uri(), true).await;
}

fn api(kind: ServiceKind, verb: &str, p: &str) -> wiremock::MockBuilder {
    let key = match kind {
        ServiceKind::Radarr => RADARR_KEY,
        ServiceKind::Sonarr => SONARR_KEY,
    };
    Mock::given(method(verb))
        .and(path(format!("/api/v3/{p}")))
        .and(header_is("x-api-key", key))
}

fn ok(v: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(v)
}

async fn tags(kind: ServiceKind, server: &MockServer) {
    api(kind, "GET", "tag")
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
    api(kind, "POST", "tag")
        .respond_with(ok(json!({"id": 5, "label": "tivio"})))
        .mount(server)
        .await;
}

/// Radarr without the movie: the state lookup finds nothing.
async fn radarr_without_movie(server: &MockServer) {
    api(ServiceKind::Radarr, "GET", "movie")
        .and(query_param("tmdbId", MOVIE_TMDB.to_string()))
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
}

/// What adding the movie needs (tag, lookup); `POST /movie` answers after
/// `delay` and is expected `times` times.
async fn radarr_adds(server: &MockServer, delay: Duration, times: u64) {
    tags(ServiceKind::Radarr, server).await;
    api(ServiceKind::Radarr, "GET", "movie/lookup/tmdb")
        .and(query_param("tmdbId", MOVIE_TMDB.to_string()))
        .respond_with(ok(json!({"title": "The Matrix", "tmdbId": MOVIE_TMDB})))
        .mount(server)
        .await;
    api(ServiceKind::Radarr, "POST", "movie")
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({"id": 1}))
                .set_delay(delay),
        )
        .expect(times)
        .mount(server)
        .await;
}

/// A Radarr that has nothing and adds the movie once.
async fn radarr_requesting_once() -> MockServer {
    let server = MockServer::start().await;
    radarr_without_movie(&server).await;
    radarr_adds(&server, Duration::ZERO, 1).await;
    server
}

/// A Radarr that has nothing and must never add.
async fn radarr_never_adding() -> MockServer {
    let server = MockServer::start().await;
    radarr_without_movie(&server).await;
    radarr_adds(&server, Duration::ZERO, 0).await;
    server
}

/// Sonarr without the series, adding it (as series 3) `adds` times, each
/// after `delay`. Once added, season 1 has the unmonitored episodes 1 and 2
/// without files; monitoring, the queue (empty) and searches are accepted.
async fn sonarr_without_series(server: &MockServer, adds: u64, delay: Duration) {
    api(ServiceKind::Sonarr, "GET", "series")
        .and(query_param("tvdbId", SERIES_TVDB.to_string()))
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
    tags(ServiceKind::Sonarr, server).await;
    api(ServiceKind::Sonarr, "GET", "series/lookup")
        .and(query_param("term", format!("tvdb:{SERIES_TVDB}")))
        .respond_with(ok(json!([{
            "title": "Game of Thrones", "tvdbId": SERIES_TVDB,
            "seasons": [{"seasonNumber": 0}, {"seasonNumber": 1}, {"seasonNumber": 2}]
        }])))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "POST", "series")
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({"id": 3}))
                .set_delay(delay),
        )
        .expect(adds)
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "GET", "episode")
        .and(query_param("seriesId", "3"))
        .and(query_param("seasonNumber", "1"))
        .respond_with(ok(json!([
            {"id": 10, "seasonNumber": 1, "episodeNumber": 1, "hasFile": false,
             "monitored": false, "airDateUtc": "2011-04-17T01:00:00Z"},
            {"id": 11, "seasonNumber": 1, "episodeNumber": 2, "hasFile": false,
             "monitored": false, "airDateUtc": "2011-04-24T01:00:00Z"}
        ])))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "PUT", "episode/monitor")
        .respond_with(ResponseTemplate::new(202))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "GET", "queue/details")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "POST", "command")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 9})))
        .mount(server)
        .await;
    // The refresh after the add is done.
    api(ServiceKind::Sonarr, "GET", "command")
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
}

/// The bodies of the commands Sonarr received.
async fn sonarr_commands(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path().ends_with("/api/v3/command"))
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

async fn set_right(pool: &PgPool, p: ProfileRef, on: bool) {
    db::requests::set_may_request(pool, PUBLIC_URL, &Actor::Root, p, on)
        .await
        .unwrap();
}

/// A new account whose profile 1 may request and has a TMDB key (no source).
async fn requesting_profile(url: &str, pool: &PgPool) -> (ProfileRef, String) {
    let (a, _) = common::create_user(url).await;
    let p = profile(a, 1);
    common::set_tmdb_key(url, a, 1, "tmdb-key").await;
    set_right(pool, p, true).await;
    let key = addon_key(pool, p).await;
    (p, key)
}

/// A new account whose profile 1 has a TMDB key and a Plex source (which
/// lacks [`UNKNOWN`]), and may request if `right`: its add-on key stays
/// when the right or the service goes. Keep the server alive.
async fn profile_with_source(
    url: &str,
    pool: &PgPool,
    name: &str,
    right: bool,
) -> (ProfileRef, String, MockServer) {
    let (a, _) = common::create_user(url).await;
    common::set_tmdb_key(url, a, 1, "tmdb-key").await;
    let server = MockServer::start().await;
    mount_plex(&server, "TOK").await;
    let source = plex_source(pool, a, name, &server).await;
    let p = profile(a, 1);
    assign(pool, &source, p, "TOK").await;
    set_right(pool, p, right).await;
    let key = addon_key(pool, p).await;
    (p, key, server)
}

/// Audit entries `request.*` of the account of `p`: action, target, details.
async fn request_audits(pool: &PgPool, p: ProfileRef) -> Vec<(String, String, Value)> {
    sqlx::query_as(
        "SELECT action, target, details FROM tivio.audit_log
          WHERE action LIKE 'request.%' AND actor_user_id = $1 ORDER BY id",
    )
    .bind(p.user_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn movie_not_in_radarr_gives_request_entry() {
    let Some((url, pool, app, _tmdb)) = setup("movie_not_in_radarr_gives_request_entry").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    let list = streams(&app, &key, "movie", UNKNOWN).await;
    assert_eq!(list.len(), 1, "{list:?}");
    let entry = &list[0];
    assert_eq!(entry["name"], "Tivio");
    assert_eq!(entry["title"], "Request movie\nThe Matrix");
    let link = entry["url"].as_str().unwrap();
    assert!(
        link.starts_with(&format!("{PUBLIC_URL}/addon/{key}/anfrage/")),
        "{link}"
    );
    assert!(link.ends_with(".mp4"), "{link}");
    assert_eq!(
        entry["behaviorHints"].as_object().unwrap().len(),
        1,
        "only the marker"
    );
    assert_eq!(
        marker_fields(entry),
        json!({"version": 1, "kind": "movie", "state": "requestable", "label": "Request movie"})
    );
    let target = target_of(entry, &key);
    assert_eq!(target.k, RequestKind::Movie);
    assert_eq!(target.i, format!("movie/{UNKNOWN}"));
    assert_eq!((target.m, target.s), (Some(MOVIE_TMDB), None));
    assert_eq!((target.u, target.p), (p.user_id, p.profile_index));
    assert_eq!(target.l, "en");

    // A `tmdb:` id needs no mapping.
    let list = streams(&app, &key, "movie", &format!("tmdb:{MOVIE_TMDB}")).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["title"], "Request movie\nThe Matrix");
}

#[tokio::test]
async fn no_entries_without_right() {
    let Some((url, pool, app, _tmdb)) = setup("no_entries_without_right").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key, _plex) = profile_with_source(&url, &pool, "ohne-recht", false).await;
    assert_eq!(
        streams(&app, &key, "movie", UNKNOWN).await,
        Vec::<Value>::new()
    );
    set_right(&pool, p, true).await;
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);
}

#[tokio::test]
async fn no_entries_with_incomplete_service() {
    let Some((url, pool, app, _tmdb)) = setup("no_entries_with_incomplete_service").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key, _plex) = profile_with_source(&url, &pool, "unvollstaendig", true).await;
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);
    only_radarr(&pool, &radarr, false).await;
    assert_eq!(
        streams(&app, &key, "movie", UNKNOWN).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn series_needs_sonarr() {
    let Some((url, pool, app, _tmdb)) = setup("series_needs_sonarr").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    assert_eq!(
        streams(&app, &key, "series", &format!("{UNKNOWN}:1:2")).await,
        Vec::<Value>::new()
    );
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);
}

#[tokio::test]
async fn no_entries_when_a_source_fails() {
    let Some((url, pool, app, _tmdb)) = setup("no_entries_when_a_source_fails").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (a, _) = common::create_user(&url).await;
    common::set_tmdb_key(&url, a, 1, "tmdb-key").await;
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let source = plex_source(&pool, a, "defekt", &server).await;
    let p = profile(a, 1);
    assign(&pool, &source, p, "TOK").await;
    set_right(&pool, p, true).await;
    let key = addon_key(&pool, p).await;
    // No request entries; with nothing to show, "try again" (`503`), not
    // "nothing".
    let (status, headers, body) = request(
        &app,
        Method::GET,
        &format!("/addon/{key}/stream/movie/{UNKNOWN}.json"),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers[header::RETRY_AFTER], "5");
    assert!(body.is_empty(), "{body:?}");
}

#[tokio::test]
async fn no_entries_when_streams_found() {
    let Some((url, pool, app, _tmdb)) = setup("no_entries_when_streams_found").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key, _plex) = profile_with_source(&url, &pool, "voll", true).await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(
        list.iter()
            .all(|s| !s["url"].as_str().unwrap().contains("/anfrage/"))
    );
    // The same source without the title: the entry.
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);
}

#[tokio::test]
async fn old_test_links_are_404() {
    let Some((url, pool, app, _tmdb)) = setup("old_test_links_are_404").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let plain = json!({
        "k": "test", "i": format!("movie/{UNKNOWN}"), "m": null, "s": null,
        "u": p.user_id, "p": p.profile_index, "l": "en", "t": common::now(),
    });
    let aad = format!("tivio-request:{}", tivio::crypto::hash_addon_key(&key));
    let sealed = tivio::crypto::seal(&KEY, &aad, plain.to_string().as_bytes());
    let link = format!(
        "/addon/{key}/anfrage/{}.mp4",
        URL_SAFE_NO_PAD.encode(sealed)
    );
    for verb in [Method::GET, Method::HEAD] {
        assert_eq!(
            request(&app, verb, &link, &[]).await.0,
            StatusCode::NOT_FOUND
        );
    }
}

#[tokio::test]
async fn head_and_late_range_never_trigger() {
    let Some((url, pool, app, _tmdb)) = setup("head_and_late_range_never_trigger").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let link = link_path(&entry);
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let (status, headers, body) = request(&app, Method::HEAD, &link, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(body.is_empty());

    let (status, headers, body) =
        request(&app, Method::GET, &link, &[(header::RANGE, "bytes=100-")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    // Without an action: the status clip.
    assert_eq!(body, &clips::bytes(Clip::Status, Lang::En)[100..]);

    assert!(request_audits(&pool, p).await.is_empty());
}

/// Right after the list: whatever the machine's load, the open lands in
/// the window (widened to a minute here, so a slow database cannot push
/// it past [`AUTOPLAY_GUARD`]; `deliberate_get_requests_once` covers the
/// end of the real window).
#[tokio::test]
async fn get_right_after_the_list_is_autoplay() {
    let tmdb = MockServer::start().await;
    mount_tmdb(&tmdb).await;
    let Some((url, pool, app, _tmdb)) = setup_with(
        "get_right_after_the_list_is_autoplay",
        tmdb,
        Guard::with_autoplay_window(Duration::from_secs(60)),
    )
    .await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let list = streams(&app, &key, "movie", UNKNOWN).await;
    assert_eq!(list.len(), 1, "{list:?}");
    let entry = &list[0];

    let (status, _, body) = request(&app, Method::GET, &link_path(entry), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, clips::bytes(Clip::ChooseToRequest, Lang::En));
    // The player's follow-up ranges get the same clip.
    let (status, _, body) = request(
        &app,
        Method::GET,
        &link_path(entry),
        &[(header::RANGE, "bytes=1000-")],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, &clips::bytes(Clip::ChooseToRequest, Lang::En)[1000..]);
    assert!(request_audits(&pool, p).await.is_empty());
}

/// A player that autoplays the clip and then replays or re-buffers it
/// (HEAD, ranges, a new GET from the start) never acts; the window ends
/// only after quiet.
#[tokio::test]
async fn replays_inside_the_autoplay_window_stay_choose() {
    let Some((url, pool, app, _tmdb)) =
        setup("replays_inside_the_autoplay_window_stay_choose").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_requesting_once().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let link = link_path(&streams(&app, &key, "movie", UNKNOWN).await.remove(0));
    let choose = clips::bytes(Clip::ChooseToRequest, Lang::En);
    let start = tokio::time::Instant::now();

    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, choose);
    tokio::time::sleep_until(start + AUTOPLAY_GUARD * 2 / 3).await;
    let (status, _, _) = request(&app, Method::HEAD, &link, &[]).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep_until(start + AUTOPLAY_GUARD * 4 / 3).await;
    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, choose);
    assert!(request_audits(&pool, p).await.is_empty());

    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::En));
    assert_eq!(request_audits(&pool, p).await.len(), 1);
}

#[tokio::test]
async fn deliberate_get_requests_once() {
    let Some((url, pool, app, _tmdb)) = setup("deliberate_get_requests_once").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_requesting_once().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let requested = clips::bytes(Clip::Requested, Lang::En);
    let (status, headers, body) = request(&app, Method::GET, &link_path(&entry), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(body, requested);
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    let (action, target, details) = &audits[0];
    assert_eq!(action, "request.movie");
    assert_eq!(target, &format!("profile:{}:1", p.user_id));
    assert_eq!(
        details,
        &json!({
            "service": "radarr", "tmdb_id": MOVIE_TMDB, "title": "The Matrix",
            "scope": "movie", "result": "requested",
        })
    );
    let details = details.to_string();
    assert!(!details.contains(&key) && !details.contains("anfrage"));

    // Tapping again (and the player's ranges) within the lock: same clip,
    // no second request.
    let (_, _, body) = request(&app, Method::GET, &link_path(&entry), &[]).await;
    assert_eq!(body, requested);
    let (status, _, body) = request(
        &app,
        Method::GET,
        &link_path(&entry),
        &[(header::RANGE, "bytes=0-")],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, requested);
    assert_eq!(request_audits(&pool, p).await.len(), 1);

    // The right taken: the link is gone.
    set_right(&pool, p, false).await;
    assert_eq!(
        request(&app, Method::GET, &link_path(&entry), &[]).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn slow_add_finishes_in_background() {
    let Some((url, pool, app, _tmdb)) = setup("slow_add_finishes_in_background").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    radarr_without_movie(&radarr).await;
    radarr_adds(&radarr, Duration::from_secs(7), 1).await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let link = link_path(&streams(&app, &key, "movie", UNKNOWN).await.remove(0));
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let start = tokio::time::Instant::now();
    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert!(
        start.elapsed() <= Duration::from_millis(5500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(body, clips::bytes(Clip::Running, Lang::En));
    // Not done yet: no audit entry.
    assert!(request_audits(&pool, p).await.is_empty());

    tokio::time::sleep_until(start + Duration::from_secs(8)).await;
    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::En));
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].2["result"], "requested");
}

#[tokio::test]
async fn foreign_expired_or_revoked_links_are_404() {
    let Some((url, pool, app, _tmdb)) = setup("foreign_expired_or_revoked_links_are_404").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key, _plex) = profile_with_source(&url, &pool, "widerruf", true).await;
    let (_, other_key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let link = link_path(&entry);
    let blob = link.rsplit('/').next().unwrap().to_owned();
    let get = |uri: String| {
        let app = app.clone();
        async move { request(&app, Method::GET, &uri, &[]).await.0 }
    };

    // Valid as issued (HEAD: no action).
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::OK
    );
    // Another key's path.
    assert_eq!(
        get(format!("/addon/{other_key}/anfrage/{blob}")).await,
        StatusCode::NOT_FOUND
    );
    // Without ".mp4", broken.
    assert_eq!(
        get(format!(
            "/addon/{key}/anfrage/{}",
            blob.trim_end_matches(".mp4")
        ))
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(format!("/addon/{key}/anfrage/AAAA.mp4")).await,
        StatusCode::NOT_FOUND
    );
    // Issued 25 hours ago.
    let old = RequestTarget {
        k: RequestKind::Movie,
        i: format!("movie/{UNKNOWN}"),
        m: Some(MOVIE_TMDB),
        s: None,
        e: None,
        ls: None,
        le: None,
        u: p.user_id,
        p: p.profile_index,
        l: "en".to_owned(),
        t: common::now() - 25 * 60 * 60,
    };
    let old_blob = seal_request(&KEY, &key, &old);
    assert_eq!(
        get(format!("/addon/{key}/anfrage/{old_blob}.mp4")).await,
        StatusCode::NOT_FOUND
    );
    // For another profile, sealed with this key.
    let wrong = RequestTarget {
        p: 2,
        t: common::now(),
        ..old.clone()
    };
    let wrong_blob = seal_request(&KEY, &key, &wrong);
    assert_eq!(
        get(format!("/addon/{key}/anfrage/{wrong_blob}.mp4")).await,
        StatusCode::NOT_FOUND
    );
    // A season link while only Radarr is set up.
    let season = RequestTarget {
        k: RequestKind::Season,
        i: format!("series/{UNKNOWN}:1:2"),
        m: Some(SERIES_TMDB),
        s: Some(1),
        t: common::now(),
        ..old.clone()
    };
    let season_blob = seal_request(&KEY, &key, &season);
    assert_eq!(
        get(format!("/addon/{key}/anfrage/{season_blob}.mp4")).await,
        StatusCode::NOT_FOUND
    );

    // Service gone, incomplete, then back; right taken.
    db::requests::delete_request_service(&pool, PUBLIC_URL, &Actor::Root, ServiceKind::Radarr)
        .await
        .unwrap();
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::NOT_FOUND
    );
    only_radarr(&pool, &radarr, false).await;
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::NOT_FOUND
    );
    only_radarr(&pool, &radarr, true).await;
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::OK
    );
    set_right(&pool, p, false).await;
    assert_eq!(get(link.clone()).await, StatusCode::NOT_FOUND);
    assert!(request_audits(&pool, p).await.is_empty());
}

#[tokio::test]
async fn downloading_movie_shows_progress() {
    let Some((url, pool, app, _tmdb)) = setup("downloading_movie_shows_progress").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    api(ServiceKind::Radarr, "GET", "movie")
        .and(query_param("tmdbId", MOVIE_TMDB.to_string()))
        .respond_with(ok(json!([{
            "id": 7, "title": "The Matrix", "hasFile": false, "monitored": true,
            "isAvailable": true, "minimumAvailability": "released"
        }])))
        .mount(&radarr)
        .await;
    api(ServiceKind::Radarr, "GET", "queue/details")
        .and(query_param("movieId", "7"))
        .respond_with(ok(json!([{
            "size": 1000.0, "sizeleft": 550.0, "timeleft": "00:12:00",
            "estimatedCompletionTime": "2026-12-03T12:12:00Z",
            "trackedDownloadState": "downloading"
        }])))
        .mount(&radarr)
        .await;
    radarr_adds(&radarr, Duration::ZERO, 0).await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    let list = streams(&app, &key, "movie", UNKNOWN).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(
        list[0]["title"],
        "Downloading – 45 % · 12 min left\nThe Matrix"
    );
    assert_eq!(
        marker_fields(&list[0]),
        json!({
            "version": 1, "kind": "movie", "state": "downloading", "progress": 45,
            "eta": "2026-12-03T12:12:00Z", "label": "Downloading – 45 % · 12 min left"
        })
    );
    assert_eq!(target_of(&list[0], &key).k, RequestKind::Status);

    // A status link never acts.
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (status, _, body) = request(&app, Method::GET, &link_path(&list[0]), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, clips::bytes(Clip::Status, Lang::En));
    assert!(request_audits(&pool, p).await.is_empty());
}

#[tokio::test]
async fn series_episode_offers_episode_and_season() {
    let Some((url, pool, app, _tmdb)) = setup("series_episode_offers_episode_and_season").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    sonarr_without_series(&sonarr, 1, Duration::ZERO).await;
    only_sonarr(&pool, &sonarr).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    let list = streams(&app, &key, "series", &format!("{UNKNOWN}:1:2")).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["title"], "Request episode 2\nGame of Thrones");
    assert_eq!(list[1]["title"], "Request season 1\nGame of Thrones");
    let status_url = marker(&list[0])["statusUrl"].clone();
    assert_eq!(
        marker_fields(&list[0]),
        json!({"version": 1, "kind": "episode", "state": "requestable", "label": "Request episode 2"})
    );
    assert_eq!(marker(&list[1])["kind"], "season");
    assert_eq!(marker(&list[1])["statusUrl"], status_url);
    for entry in &list {
        assert!(entry["behaviorHints"].get("bingeGroup").is_none());
    }
    let episode = target_of(&list[0], &key);
    assert_eq!(
        (episode.k, episode.m, episode.s, episode.e),
        (RequestKind::Episode, Some(SERIES_TMDB), Some(1), Some(2))
    );
    let season = target_of(&list[1], &key);
    assert_eq!(
        (season.k, season.m, season.s, season.e),
        (RequestKind::Season, Some(SERIES_TMDB), Some(1), None)
    );
    // Only Sonarr: no movie entries.
    assert_eq!(
        streams(&app, &key, "movie", UNKNOWN).await,
        Vec::<Value>::new()
    );

    // Requesting the episode adds the series once and searches only it.
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (_, _, body) = request(&app, Method::GET, &link_path(&list[0]), &[]).await;
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::En));
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].0, "request.episode");
    assert_eq!(
        audits[0].2,
        json!({
            "service": "sonarr", "tmdb_id": SERIES_TMDB, "title": "Game of Thrones",
            "scope": "episode S1E2", "result": "requested",
        })
    );
    assert_eq!(
        sonarr_commands(&sonarr).await,
        vec![json!({"name": "EpisodeSearch", "episodeIds": [11]})]
    );
}

#[tokio::test]
async fn episode_unaired_shows_release_date() {
    let Some((url, pool, app, _tmdb)) = setup("episode_unaired_shows_release_date").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    api(ServiceKind::Sonarr, "GET", "series")
        .and(query_param("tvdbId", SERIES_TVDB.to_string()))
        .respond_with(ok(json!([{
            "id": 3, "title": "Game of Thrones",
            "seasons": [{"seasonNumber": 1, "monitored": true}, {"seasonNumber": 2, "monitored": false}]
        }])))
        .mount(&sonarr)
        .await;
    api(ServiceKind::Sonarr, "GET", "episode")
        .and(query_param("seriesId", "3"))
        .and(query_param("seasonNumber", "1"))
        .respond_with(ok(json!([
            {"id": 10, "seasonNumber": 1, "episodeNumber": 1, "hasFile": true,
             "monitored": true, "airDateUtc": "2020-01-01T02:00:00Z"},
            {"id": 11, "seasonNumber": 1, "episodeNumber": 2, "hasFile": false,
             "monitored": true, "airDateUtc": "2099-01-15T02:00:00Z"}
        ])))
        .mount(&sonarr)
        .await;
    api(ServiceKind::Sonarr, "GET", "queue/details")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(json!([])))
        .mount(&sonarr)
        .await;
    only_sonarr(&pool, &sonarr).await;
    let (_, key) = requesting_profile(&url, &pool).await;

    let list = streams(&app, &key, "series", &format!("{UNKNOWN}:1:2")).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(
        list[0]["title"],
        "Requested – releases on 2099-01-15\nGame of Thrones"
    );
    assert_eq!(
        marker_fields(&list[0]),
        json!({
            "version": 1, "kind": "season", "state": "waiting_release",
            "availableFrom": "2099-01-15", "label": "Requested – releases on 2099-01-15"
        })
    );
    // The episode before it has its file: the sources will have it soon.
    let list = streams(&app, &key, "series", &format!("{UNKNOWN}:1:1")).await;
    assert_eq!(
        list[0]["title"],
        "Available – shows up shortly\nGame of Thrones"
    );
}

#[tokio::test]
async fn slow_radarr_keeps_the_list_fast() {
    let Some((url, pool, app, _tmdb)) = setup("slow_radarr_keeps_the_list_fast").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    api(ServiceKind::Radarr, "GET", "movie")
        .respond_with(ok(json!([])).set_delay(Duration::from_secs(5)))
        .mount(&radarr)
        .await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;

    // The first list fills the TMDB caches; the second only waits for Radarr.
    streams(&app, &key, "movie", UNKNOWN).await;
    let start = std::time::Instant::now();
    let list = streams(&app, &key, "movie", UNKNOWN).await;
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["title"], "Request movie\nThe Matrix");
}

#[tokio::test]
async fn english_profile_gets_english_entries() {
    let Some((url, pool, app, _tmdb)) = setup("english_profile_gets_english_entries").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let german = [(header::ACCEPT_LANGUAGE, "de-DE,en;q=0.5")];

    // The device's language without one of the profile.
    let list = streams_with(&app, &key, "movie", UNKNOWN, &german).await;
    assert_eq!(list[0]["title"], "Film anfragen\nThe Matrix");
    assert_eq!(target_of(&list[0], &key).l, "de");

    let admin = common::admin_pool(&url).await;
    sqlx::query(
        "INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json)
         VALUES ($1, 1, 'mobile', $2)",
    )
    .bind(p.user_id)
    .bind(json!({"version": 4, "features": {"tmdb_settings": {
        "tmdb_language": {"type": "string", "value": "en-US"}
    }}}))
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;

    // The profile's language wins over the device's, also for the clips.
    let list = streams_with(&app, &key, "movie", UNKNOWN, &german).await;
    assert_eq!(list[0]["title"], "Request movie\nThe Matrix");
    assert_eq!(marker(&list[0])["label"], "Request movie");
    assert_eq!(target_of(&list[0], &key).l, "en");
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (_, _, body) = request(
        &app,
        Method::GET,
        &link_path(&list[0]),
        &[(header::RANGE, "bytes=10-")],
    )
    .await;
    assert_eq!(body, &clips::bytes(Clip::Status, Lang::En)[10..]);
}

/// One deadline for everything the list asks TMDB and Radarr: a cold TMDB
/// that does not answer keeps the list as fast as a slow Radarr.
#[tokio::test]
async fn slow_tmdb_keeps_the_list_fast() {
    let tmdb = MockServer::start().await;
    let slow = || {
        ResponseTemplate::new(200)
            .set_body_json(json!({"movie_results": [{"id": 604}], "id": 604, "title": "Late"}))
            .set_delay(Duration::from_secs(4))
    };
    Mock::given(method("GET"))
        .and(path("/3/find/tt998"))
        .respond_with(slow())
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/604"))
        .respond_with(slow())
        .mount(&tmdb)
        .await;
    // Mapped in time, but late enough that Radarr cannot answer after it.
    Mock::given(method("GET"))
        .and(path("/3/find/tt997"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [{"id": 605}]}))
                .set_delay(Duration::from_millis(1200)),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/605"))
        .respond_with(slow())
        .mount(&tmdb)
        .await;
    let Some((url, pool, app, _tmdb)) =
        setup_with_tmdb("slow_tmdb_keeps_the_list_fast", tmdb).await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    api(ServiceKind::Radarr, "GET", "movie")
        .respond_with(ok(json!([])).set_delay(Duration::from_millis(1500)))
        .mount(&radarr)
        .await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;

    // Without the TMDB id in time: no entries.
    let start = std::time::Instant::now();
    let list = streams(&app, &key, "movie", "tt998").await;
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(list, Vec::<Value>::new());

    // With it: the request entry, without the title's name.
    let start = std::time::Instant::now();
    let list = streams(&app, &key, "movie", "tmdb:604").await;
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["title"], "Request movie");

    // The mapping's time counts against the same deadline: the state lookup
    // after it is cut short, the entry falls back to "requestable".
    let start = std::time::Instant::now();
    let list = streams(&app, &key, "movie", "tt997").await;
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["title"], "Request movie");
    assert_eq!(target_of(&list[0], &key).m, Some(605));
}

#[tokio::test]
async fn season_request_searches_the_season() {
    let Some((url, pool, app, _tmdb)) = setup("season_request_searches_the_season").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    // In Sonarr with season 1 only; season 2 is opened.
    api(ServiceKind::Sonarr, "GET", "series")
        .and(query_param("tvdbId", SERIES_TVDB.to_string()))
        .respond_with(ok(json!([{
            "id": 3, "title": "Game of Thrones", "monitored": true, "tags": [],
            "seasons": [
                {"seasonNumber": 0, "monitored": false},
                {"seasonNumber": 1, "monitored": true},
                {"seasonNumber": 2, "monitored": false}
            ]
        }])))
        .mount(&sonarr)
        .await;
    api(ServiceKind::Sonarr, "GET", "episode")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(json!([])))
        .mount(&sonarr)
        .await;
    api(ServiceKind::Sonarr, "GET", "queue/details")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(json!([])))
        .mount(&sonarr)
        .await;
    tags(ServiceKind::Sonarr, &sonarr).await;
    api(ServiceKind::Sonarr, "PUT", "series")
        .and(body_partial_json(json!({
            "id": 3, "monitored": true, "tags": [5],
            "seasons": [
                {"seasonNumber": 0, "monitored": false},
                {"seasonNumber": 1, "monitored": true},
                {"seasonNumber": 2, "monitored": true}
            ]
        })))
        .respond_with(ok(json!({"id": 3})))
        .expect(1)
        .mount(&sonarr)
        .await;
    api(ServiceKind::Sonarr, "POST", "command")
        .and(body_partial_json(
            json!({"name": "SeasonSearch", "seriesId": 3, "seasonNumber": 2}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 9})))
        .expect(1)
        .mount(&sonarr)
        .await;
    api(ServiceKind::Sonarr, "POST", "series")
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&sonarr)
        .await;
    only_sonarr(&pool, &sonarr).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    let list = streams(&app, &key, "series", &format!("{UNKNOWN}:2:1")).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["title"], "Request episode 1\nGame of Thrones");
    assert_eq!(list[1]["title"], "Request season 2\nGame of Thrones");
    let season = target_of(&list[1], &key);
    assert_eq!((season.k, season.s), (RequestKind::Season, Some(2)));

    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (_, _, body) = request(&app, Method::GET, &link_path(&list[1]), &[]).await;
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::En));
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].0, "request.season");
    assert_eq!(
        audits[0].2,
        json!({
            "service": "sonarr", "tmdb_id": SERIES_TMDB, "title": "Game of Thrones",
            "scope": "season 2", "result": "requested",
        })
    );
}

/// A request Radarr refuses plays the error clip, is logged as an error and
/// does not hold the lock: the next tap asks Radarr again.
#[tokio::test]
async fn failed_request_can_be_tried_again() {
    let Some((url, pool, app, _tmdb)) = setup("failed_request_can_be_tried_again").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    radarr_without_movie(&radarr).await;
    tags(ServiceKind::Radarr, &radarr).await;
    api(ServiceKind::Radarr, "GET", "movie/lookup/tmdb")
        .respond_with(ok(json!({"title": "The Matrix", "tmdbId": MOVIE_TMDB})))
        .mount(&radarr)
        .await;
    api(ServiceKind::Radarr, "POST", "movie")
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&radarr)
        .await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let link = link_path(&streams(&app, &key, "movie", UNKNOWN).await.remove(0));
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let failed = clips::bytes(Clip::Failed, Lang::En);
    let (status, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, failed);
    // The player's follow-up range gets the same clip, without an action.
    let (_, _, body) = request(&app, Method::GET, &link, &[(header::RANGE, "bytes=10-")]).await;
    assert_eq!(body, &failed[10..]);
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].0, "request.movie");
    assert_eq!(audits[0].2["result"], "error");

    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, failed);
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[1].2["result"], "error");
}

// --- App contract: `requestUrl` (POST) and `statusUrl` (GET) ---

/// The path of a contract URL (without the host).
fn url_path(url: &Value) -> String {
    url.as_str()
        .unwrap()
        .strip_prefix(PUBLIC_URL)
        .unwrap()
        .to_owned()
}

/// The target sealed into a contract URL.
fn target_of_url(url: &Value, key: &str) -> RequestTarget {
    let blob = url.as_str().unwrap().rsplit('/').next().unwrap();
    open_request(&KEY, key, blob, common::now()).unwrap()
}

/// `method` on `uri`, answered with JSON (status, `Cache-Control`, body).
async fn contract_call(app: &Router, method: Method, uri: &str) -> (StatusCode, String, Value) {
    let (status, headers, body) = request(app, method, uri, &[]).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    let cache = headers[header::CACHE_CONTROL].to_str().unwrap().to_owned();
    (status, cache, serde_json::from_slice(&body).unwrap())
}

async fn post_json(app: &Router, uri: &str) -> Value {
    contract_call(app, Method::POST, uri).await.2
}

async fn get_json(app: &Router, uri: &str) -> Value {
    let (_, cache, body) = contract_call(app, Method::GET, uri).await;
    assert_eq!(cache, "no-store");
    body
}

/// A Radarr whose movie [`MOVIE_TMDB`] (id 7) is downloading at 45 %.
async fn radarr_downloading(server: &MockServer) {
    api(ServiceKind::Radarr, "GET", "movie")
        .and(query_param("tmdbId", MOVIE_TMDB.to_string()))
        .respond_with(ok(json!([{
            "id": 7, "title": "The Matrix", "hasFile": false, "monitored": true,
            "isAvailable": true, "minimumAvailability": "released"
        }])))
        .mount(server)
        .await;
    api(ServiceKind::Radarr, "GET", "queue/details")
        .and(query_param("movieId", "7"))
        .respond_with(ok(json!([{
            "size": 1000.0, "sizeleft": 550.0, "timeleft": "00:12:00",
            "estimatedCompletionTime": "2026-12-03T12:12:00Z",
            "trackedDownloadState": "downloading"
        }])))
        .mount(server)
        .await;
    radarr_adds(server, Duration::ZERO, 0).await;
}

#[tokio::test]
async fn markers_carry_request_and_status_urls() {
    let Some((url, pool, app, _tmdb)) = setup("markers_carry_request_and_status_urls").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    // A second movie (604) Radarr searches already.
    api(ServiceKind::Radarr, "GET", "movie")
        .and(query_param("tmdbId", "604"))
        .respond_with(ok(json!([{
            "id": 8, "title": "The Matrix Reloaded", "hasFile": false, "monitored": true,
            "isAvailable": true, "minimumAvailability": "released"
        }])))
        .mount(&radarr)
        .await;
    api(ServiceKind::Radarr, "GET", "queue/details")
        .and(query_param("movieId", "8"))
        .respond_with(ok(json!([])))
        .mount(&radarr)
        .await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;

    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let m = marker(&entry);
    let request_url = m["requestUrl"].as_str().unwrap();
    assert!(
        request_url.starts_with(&format!("{PUBLIC_URL}/addon/{key}/anfrage/")),
        "{request_url}"
    );
    assert!(!request_url.ends_with(".mp4"), "{request_url}");
    // The fallback link is the same request, as a clip.
    assert_eq!(entry["url"], format!("{request_url}.mp4"));
    assert_eq!(target_of_url(&m["requestUrl"], &key).k, RequestKind::Movie);
    let status_url = m["statusUrl"].as_str().unwrap();
    assert!(
        status_url.starts_with(&format!("{PUBLIC_URL}/addon/{key}/anfrage-stand/")),
        "{status_url}"
    );
    let status_target = target_of_url(&m["statusUrl"], &key);
    assert_eq!(status_target.k, RequestKind::Status);
    assert_eq!(status_target.i, format!("movie/{UNKNOWN}"));
    assert_eq!(status_target.m, Some(MOVIE_TMDB));

    // A status entry: a status URL, no request URL.
    let entry = streams(&app, &key, "movie", "tmdb:604").await.remove(0);
    let m = marker(&entry);
    assert_eq!(m["state"], "requested");
    assert!(m.get("requestUrl").is_none(), "{m}");
    assert_eq!(target_of_url(&m["statusUrl"], &key).k, RequestKind::Status);
    // `statusUrl` can answer live.
    assert_eq!(m["live"], true);
    assert_eq!(m["version"], 1);
}

#[tokio::test]
async fn post_requests_without_autoplay_guard() {
    let Some((url, pool, app, _tmdb)) = setup("post_requests_without_autoplay_guard").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_requesting_once().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let request_url = url_path(&marker(&entry)["requestUrl"]);

    // Right after the list: no autoplay guard for a POST.
    let requested = json!({"state": "requested", "label": "Requested – searching"});
    assert_eq!(post_json(&app, &request_url).await, requested);
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].2["result"], "requested");

    // Again (also with ".mp4"): the first outcome, no second request.
    assert_eq!(post_json(&app, &request_url).await, requested);
    assert_eq!(
        post_json(&app, &format!("{request_url}.mp4")).await,
        requested
    );
    assert_eq!(request_audits(&pool, p).await.len(), 1);
}

#[tokio::test]
async fn post_rate_limited_after_twenty() {
    let Some((url, pool, app, _tmdb)) = setup("post_rate_limited_after_twenty").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    api(ServiceKind::Radarr, "GET", "movie")
        .respond_with(ok(json!([])))
        .mount(&radarr)
        .await;
    tags(ServiceKind::Radarr, &radarr).await;
    api(ServiceKind::Radarr, "GET", "movie/lookup/tmdb")
        .respond_with(ok(json!({"title": "Some movie", "tmdbId": 1})))
        .mount(&radarr)
        .await;
    api(ServiceKind::Radarr, "POST", "movie")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 1})))
        .expect(20)
        .mount(&radarr)
        .await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    let mut last = Value::Null;
    for tmdb in 1..=21u64 {
        let target = RequestTarget {
            k: RequestKind::Movie,
            i: format!("movie/tmdb:{tmdb}"),
            m: Some(tmdb),
            s: None,
            e: None,
            ls: None,
            le: None,
            u: p.user_id,
            p: p.profile_index,
            l: "en".to_owned(),
            t: common::now(),
        };
        let blob = seal_request(&KEY, &key, &target);
        last = post_json(&app, &format!("/addon/{key}/anfrage/{blob}")).await;
        if tmdb <= 20 {
            assert_eq!(last["state"], "requested", "{tmdb}: {last}");
        }
    }
    assert_eq!(
        last,
        json!({"state": "rate_limited", "label": "Too many requests – please try again later"})
    );
    assert_eq!(request_audits(&pool, p).await.len(), 20);
}

#[tokio::test]
async fn status_reports_downloading_then_available() {
    let Some((url, pool, app, tmdb)) = setup("status_reports_downloading_then_available").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    // The page of the movie the Plex fixture knows.
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(ok(
            json!({"movie_results": [{"id": MOVIE_TMDB, "title": "The Matrix"}]}),
        ))
        .mount(&tmdb)
        .await;
    let radarr = MockServer::start().await;
    radarr_downloading(&radarr).await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    let entry = streams(&app, &key, "movie", "tt0133093").await.remove(0);
    let status_url = url_path(&marker(&entry)["statusUrl"]);
    assert_eq!(
        get_json(&app, &status_url).await,
        json!({
            "state": "downloading", "progress": 45, "eta": "2026-12-03T12:12:00Z",
            "label": "Downloading – 45 % · 12 min left"
        })
    );

    // Now a source of the profile has it.
    let plex = MockServer::start().await;
    mount_plex(&plex, "TOK").await;
    let source = plex_source(&pool, p.user_id, "jetzt-da", &plex).await;
    assign(&pool, &source, p, "TOK").await;
    assert_eq!(addon_key(&pool, p).await, key);
    assert_eq!(
        get_json(&app, &status_url).await,
        json!({"state": "available", "label": "Available now"})
    );
}

#[tokio::test]
async fn post_on_status_blob_is_404() {
    let Some((url, pool, app, _tmdb)) = setup("post_on_status_blob_is_404").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    radarr_downloading(&radarr).await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let status_url = marker(&entry)["statusUrl"].as_str().unwrap().to_owned();
    let blob = status_url.rsplit('/').next().unwrap();

    for uri in [
        format!("/addon/{key}/anfrage/{blob}"),
        format!("/addon/{key}/anfrage/{blob}.mp4"),
    ] {
        let (status, _, body) = request(&app, Method::POST, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(body.is_empty());
    }
    assert!(request_audits(&pool, p).await.is_empty());
}

#[tokio::test]
async fn revoked_right_is_404_for_post_and_status() {
    let Some((url, pool, app, _tmdb)) = setup("revoked_right_is_404_for_post_and_status").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let (_, other_key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let request_url = url_path(&marker(&entry)["requestUrl"]);
    let status_url = url_path(&marker(&entry)["statusUrl"]);
    assert_eq!(
        get_json(&app, &status_url).await,
        json!({"state": "requestable", "label": "Request movie"})
    );

    let not_found = |method: Method, uri: String| {
        let app = app.clone();
        async move {
            let (status, _, body) = request(&app, method, &uri, &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
            assert!(body.is_empty(), "{uri}");
        }
    };
    // Another key's path, a broken blob.
    let blob = status_url.rsplit('/').next().unwrap();
    not_found(
        Method::GET,
        format!("/addon/{other_key}/anfrage-stand/{blob}"),
    )
    .await;
    not_found(Method::GET, format!("/addon/{key}/anfrage-stand/AAAA")).await;
    not_found(Method::POST, format!("/addon/{key}/anfrage/AAAA")).await;

    set_right(&pool, p, false).await;
    not_found(Method::POST, request_url).await;
    not_found(Method::GET, status_url).await;
    assert!(request_audits(&pool, p).await.is_empty());
}

#[tokio::test]
async fn preflight_allows_post() {
    let app = tivio::app(common::lazy_state("http://127.0.0.1:9"), Router::new());
    for uri in ["/addon/k/anfrage/blob", "/addon/k/anfrage-stand/blob"] {
        let (status, headers, _) = request(&app, Method::OPTIONS, uri, &[]).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{uri}");
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        let methods = headers[header::ACCESS_CONTROL_ALLOW_METHODS]
            .to_str()
            .unwrap();
        assert!(methods.contains("POST"), "{methods}");
    }
}

#[tokio::test]
async fn get_on_request_url_still_plays_the_fallback_clip() {
    let Some((url, pool, app, _tmdb)) =
        setup("get_on_request_url_still_plays_the_fallback_clip").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_requesting_once().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let clip = format!("{}.mp4", url_path(&marker(&entry)["requestUrl"]));
    let (status, headers, body) = request(&app, Method::GET, &clip, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::En));
}

#[tokio::test]
async fn running_request_reports_requested_not_requestable() {
    let Some((url, pool, app, _tmdb)) =
        setup("running_request_reports_requested_not_requestable").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    radarr_without_movie(&radarr).await;
    radarr_adds(&radarr, Duration::from_secs(7), 1).await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let request_url = url_path(&marker(&entry)["requestUrl"]);
    let status_url = url_path(&marker(&entry)["statusUrl"]);

    let start = tokio::time::Instant::now();
    let requested = json!({"state": "requested", "label": "Requested – searching"});
    assert_eq!(post_json(&app, &request_url).await, requested);
    assert!(
        start.elapsed() < Duration::from_millis(6500),
        "{:?}",
        start.elapsed()
    );
    // Radarr does not have it yet, the request still runs: requested.
    assert!(request_audits(&pool, p).await.is_empty());
    assert_eq!(get_json(&app, &status_url).await, requested);
    let list = streams(&app, &key, "movie", UNKNOWN).await;
    assert_eq!(list.len(), 1);
    assert_eq!(marker(&list[0])["state"], "requested");
    assert!(marker(&list[0]).get("requestUrl").is_none());

    // Done (Radarr's mock still lists nothing): still requested.
    tokio::time::sleep_until(start + Duration::from_secs(8)).await;
    assert_eq!(request_audits(&pool, p).await.len(), 1);
    assert_eq!(get_json(&app, &status_url).await, requested);
}

/// An episode request that still runs (Sonarr adds slowly) makes the page
/// report `requested`, in the stream list and at `statusUrl`.
#[tokio::test]
async fn running_episode_request_reports_requested() {
    let Some((url, pool, app, _tmdb)) = setup("running_episode_request_reports_requested").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    sonarr_without_series(&sonarr, 1, Duration::from_secs(7)).await;
    only_sonarr(&pool, &sonarr).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let id = format!("{UNKNOWN}:1:2");
    let list = streams(&app, &key, "series", &id).await;
    assert_eq!(marker(&list[0])["kind"], "episode");
    let request_url = url_path(&marker(&list[0])["requestUrl"]);
    let status_url = url_path(&marker(&list[0])["statusUrl"]);

    let start = tokio::time::Instant::now();
    let requested = json!({"state": "requested", "label": "Requested – searching"});
    assert_eq!(post_json(&app, &request_url).await, requested);
    assert!(request_audits(&pool, p).await.is_empty());
    assert_eq!(get_json(&app, &status_url).await, requested);
    let list = streams(&app, &key, "series", &id).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(marker(&list[0])["state"], "requested");
    assert!(marker(&list[0]).get("requestUrl").is_none());
    // Another episode of the season is not covered by it.
    let other = streams(&app, &key, "series", &format!("{UNKNOWN}:1:1")).await;
    assert_eq!(other.len(), 2, "{other:?}");
    assert_eq!(marker(&other[0])["state"], "requestable");

    tokio::time::sleep_until(start + Duration::from_secs(8)).await;
    let audits = request_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].0, "request.episode");
    assert_eq!(audits[0].2["result"], "requested");
}

// --- Sonarr series that exist ---

/// A Sonarr that keeps series 3 ([`SERIES_TVDB`]) and its tags as the last
/// write left them: `GET /series` answers after `read_delay`, `PUT
/// /series` stores the body, `POST /tag` adds a tag. Episodes are none,
/// the queue is empty and searches are accepted. Returns the series.
async fn sonarr_keeping(
    server: &MockServer,
    series: Value,
    read_delay: Duration,
) -> Arc<std::sync::Mutex<Value>> {
    let stored = Arc::new(std::sync::Mutex::new(series));
    let tags = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let read = Arc::clone(&stored);
    api(ServiceKind::Sonarr, "GET", "series")
        .and(query_param("tvdbId", SERIES_TVDB.to_string()))
        .respond_with(move |_: &wiremock::Request| {
            ok(json!([read.lock().unwrap().clone()])).set_delay(read_delay)
        })
        .mount(server)
        .await;
    let write = Arc::clone(&stored);
    api(ServiceKind::Sonarr, "PUT", "series")
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            *write.lock().unwrap() = body.clone();
            ResponseTemplate::new(202).set_body_json(body)
        })
        .mount(server)
        .await;
    let listed = Arc::clone(&tags);
    api(ServiceKind::Sonarr, "GET", "tag")
        .respond_with(move |_: &wiremock::Request| ok(json!(*listed.lock().unwrap())))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "POST", "tag")
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let mut tags = tags.lock().unwrap();
            let tag = json!({"id": tags.len() + 1, "label": body["label"]});
            tags.push(tag.clone());
            ok(tag)
        })
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "GET", "episode")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "GET", "queue/details")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
    api(ServiceKind::Sonarr, "POST", "command")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 9})))
        .mount(server)
        .await;
    stored
}

/// The `requestUrl` path of a request of `season` by `p`, sealed for `key`.
fn season_request_path(p: ProfileRef, key: &str, season: u32) -> String {
    let target = RequestTarget {
        k: RequestKind::Season,
        i: format!("series/{UNKNOWN}:{season}:1"),
        m: Some(SERIES_TMDB),
        s: Some(season),
        e: None,
        ls: None,
        le: None,
        u: p.user_id,
        p: p.profile_index,
        l: "en".to_owned(),
        t: common::now(),
    };
    format!("/addon/{key}/anfrage/{}", seal_request(&KEY, key, &target))
}

/// The series is in Sonarr, its season and episode monitored, but the
/// series itself is not: Sonarr searches nothing, so the page offers the
/// request (not "requested"). The episode request leaves the series
/// paused, the season request monitors it.
#[tokio::test]
async fn unmonitored_series_offers_request_entries() {
    let Some((url, pool, app, _tmdb)) = setup("unmonitored_series_offers_request_entries").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    let series = sonarr_keeping(
        &sonarr,
        json!({
            "id": 3, "title": "Game of Thrones", "monitored": false, "tags": [],
            "seasons": [
                {"seasonNumber": 1, "monitored": true},
                {"seasonNumber": 2, "monitored": false}
            ]
        }),
        Duration::ZERO,
    )
    .await;
    // The opened episode: aired, monitored, no file (would be "requested").
    api(ServiceKind::Sonarr, "GET", "episode")
        .and(query_param("seriesId", "3"))
        .and(query_param("seasonNumber", "1"))
        .respond_with(ok(json!([
            {"id": 11, "seasonNumber": 1, "episodeNumber": 2, "hasFile": false,
             "monitored": true, "airDateUtc": "2020-01-01T02:00:00Z"}
        ])))
        .with_priority(1)
        .mount(&sonarr)
        .await;
    only_sonarr(&pool, &sonarr).await;
    let (_, key) = requesting_profile(&url, &pool).await;

    let list = streams(&app, &key, "series", &format!("{UNKNOWN}:1:2")).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["title"], "Request episode 2\nGame of Thrones");
    assert_eq!(list[1]["title"], "Request season 1\nGame of Thrones");
    assert_eq!(marker(&list[0])["state"], "requestable");

    let requested = json!({"state": "requested", "label": "Requested – searching"});
    // The episode request leaves the paused series paused (only its tag).
    assert_eq!(
        post_json(&app, &url_path(&marker(&list[0])["requestUrl"])).await,
        requested
    );
    let after = series.lock().unwrap().clone();
    assert_eq!(after["monitored"], false, "{after}");
    assert_eq!(after["tags"], json!([1]), "{after}");
    // The season request switches it on.
    assert_eq!(
        post_json(&app, &url_path(&marker(&list[1])["requestUrl"])).await,
        requested
    );
    let after = series.lock().unwrap().clone();
    assert_eq!(after["monitored"], true, "{after}");
    assert_eq!(after["seasons"][0]["monitored"], true, "{after}");
}

/// Two requests of one series at once (two profiles, two seasons): Sonarr's `GET /series` is slow, so done at
/// the same time both would read the old series and the second write would
/// undo the first. One after the other, both seasons and both tags stay.
#[tokio::test]
async fn concurrent_requests_of_one_series_keep_both() {
    let Some((url, pool, app, _tmdb)) = setup("concurrent_requests_of_one_series_keep_both").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    let series = sonarr_keeping(
        &sonarr,
        json!({
            "id": 3, "title": "Game of Thrones", "monitored": false, "tags": [],
            "seasons": [
                {"seasonNumber": 0, "monitored": false},
                {"seasonNumber": 1, "monitored": false},
                {"seasonNumber": 2, "monitored": false},
                {"seasonNumber": 3, "monitored": false}
            ]
        }),
        Duration::from_millis(400),
    )
    .await;
    only_sonarr(&pool, &sonarr).await;
    let (a, key_a) = requesting_profile(&url, &pool).await;
    let (b, key_b) = requesting_profile(&url, &pool).await;

    let requested = json!({"state": "requested", "label": "Requested – searching"});
    let (path_a, path_b) = (
        season_request_path(a, &key_a, 1),
        season_request_path(b, &key_b, 2),
    );
    let (first, second) = tokio::join!(post_json(&app, &path_a), post_json(&app, &path_b));
    assert_eq!((first, second), (requested.clone(), requested));
    let after = series.lock().unwrap().clone();
    assert_eq!(after["monitored"], true, "{after}");
    let monitored: Vec<bool> = after["seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["monitored"].as_bool().unwrap())
        .collect();
    assert_eq!(monitored, [false, true, true, false], "{after}");
    let mut tags: Vec<i64> = after["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_i64().unwrap())
        .collect();
    tags.sort_unstable();
    assert_eq!(tags, [1, 2], "{after}");
}

// --- Index refresh once Radarr has the file ----------------------------------

/// The Jellyfin item of "The Matrix" ([`MOVIE_TMDB`]) in the fixtures.
const JELLY_MOVIE: &str = "bbbbbbbb000000000000000000000002";
/// Another movie Radarr has but no source knows.
const OTHER_TMDB: u64 = 604;

fn jellyfin_fixture(name: &str) -> Value {
    let p = format!(
        "{}/tests/fixtures/jellyfin/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// The index pass over the library (`GET /Items` of movies and series).
fn jellyfin_index() -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
}

/// A Jellyfin whose library is empty for the first index build and knows
/// "The Matrix" from then on (Radarr imported it in between).
async fn jellyfin_importing_later() -> MockServer {
    let server = MockServer::start().await;
    jellyfin_index()
        .respond_with(ok(json!({"Items": [], "TotalRecordCount": 0})))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    jellyfin_index()
        .respond_with(ok(jellyfin_fixture("library_page.json")))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", JELLY_MOVIE))
        .respond_with(ok(jellyfin_fixture("movie_detail.json")))
        .mount(&server)
        .await;
    server
}

/// How many index passes `server` has answered.
async fn index_builds(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/Items"
                && r.url
                    .query_pairs()
                    .any(|(k, v)| k == "includeItemTypes" && v == "Movie,Series")
        })
        .count()
}

/// A Radarr that has the files of [`MOVIE_TMDB`] and [`OTHER_TMDB`].
async fn radarr_with_files() -> MockServer {
    let server = MockServer::start().await;
    for (id, tmdb) in [(7, MOVIE_TMDB), (8, OTHER_TMDB)] {
        api(ServiceKind::Radarr, "GET", "movie")
            .and(query_param("tmdbId", tmdb.to_string()))
            .respond_with(ok(json!([{
                "id": id, "title": "The Matrix", "hasFile": true, "monitored": true,
                "isAvailable": true, "minimumAvailability": "released"
            }])))
            .mount(&server)
            .await;
        api(ServiceKind::Radarr, "GET", "queue/details")
            .and(query_param("movieId", id.to_string()))
            .respond_with(ok(json!([])))
            .mount(&server)
            .await;
    }
    radarr_adds(&server, Duration::ZERO, 0).await;
    server
}

/// A requesting profile whose only source is a Jellyfin at `server`.
async fn profile_with_jellyfin(
    url: &str,
    pool: &PgPool,
    name: &str,
    server: &MockServer,
) -> (ProfileRef, String) {
    let (p, key) = requesting_profile(url, pool).await;
    let owner = Actor::User(p.user_id);
    let source = db::create_source(
        pool,
        &KEY,
        &owner,
        Some(p.user_id),
        NewSource {
            kind: SourceType::Jellyfin,
            name: name.to_owned(),
            internal_url: Some(server.uri()),
            home_url: None,
            public_url: format!("https://{name}.example"),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let credential = AccessCredential::Jellyfin {
        user_id: "u1".to_owned(),
        token: "JTOK".to_owned(),
    };
    let access = db::create_access(pool, &KEY, &owner, source.id, "Profil 1", &credential)
        .await
        .unwrap();
    db::grant_access(pool, &owner, access, p.user_id)
        .await
        .unwrap();
    db::assign_profile(pool, PUBLIC_URL, &owner, p, access)
        .await
        .unwrap();
    assert_eq!(addon_key(pool, p).await, key);
    (p, key)
}

/// Asks `list` again (every 50 ms, at most 5 s) until it holds no request
/// entry; returns that answer.
async fn list_until_found(app: &Router, key: &str, id: &str) -> Vec<Value> {
    for _ in 0..100 {
        let list = streams(app, key, "movie", id).await;
        if !list.is_empty() && list.iter().all(|e| marker(e).is_null()) {
            return list;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("der Titel erschien nicht nach dem Auffrischen des Index");
}

/// Radarr has the file, the Jellyfin index is older: the list shows
/// "available soon" once and refreshes the index in the background; the
/// next list has the stream. Another "available soon" within the minute
/// builds no further index.
#[tokio::test]
async fn available_soon_refreshes_the_index_once_a_minute() {
    let Some((url, pool, app, _tmdb)) =
        setup("available_soon_refreshes_the_index_once_a_minute").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_with_files().await;
    only_radarr(&pool, &radarr, true).await;
    let jellyfin = jellyfin_importing_later().await;
    let (_, key) = profile_with_jellyfin(&url, &pool, "jelly-neu", &jellyfin).await;
    let page = format!("tmdb:{MOVIE_TMDB}");

    let list = streams(&app, &key, "movie", &page).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(marker(&list[0])["state"], "available_soon");

    let list = list_until_found(&app, &key, &page).await;
    assert_eq!(list.len(), 2, "both versions: {list:?}");
    assert_eq!(
        list[0]["url"],
        format!(
            "https://jelly-neu.example/Videos/{JELLY_MOVIE}/stream?static=true&mediaSourceId=ms4k&api_key=JTOK"
        )
    );
    assert_eq!(
        index_builds(&jellyfin).await,
        2,
        "first build and one refresh"
    );

    // Another title Radarr has and Jellyfin does not: within the minute,
    // neither the list nor the status URL builds the index again.
    let other = format!("tmdb:{OTHER_TMDB}");
    let list = streams(&app, &key, "movie", &other).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(marker(&list[0])["state"], "available_soon");
    let status_url = url_path(&marker(&list[0])["statusUrl"]);
    assert_eq!(get_json(&app, &status_url).await["state"], "available_soon");
    assert_eq!(streams(&app, &key, "movie", &other).await.len(), 1);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(index_builds(&jellyfin).await, 2, "throttled");
}

/// The status URL refreshes the index too: "available soon" first, then
/// "available" once the refresh is through.
#[tokio::test]
async fn status_url_refreshes_the_index() {
    let Some((url, pool, app, _tmdb)) = setup("status_url_refreshes_the_index").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_with_files().await;
    only_radarr(&pool, &radarr, true).await;
    let jellyfin = jellyfin_importing_later().await;
    let (p, key) = profile_with_jellyfin(&url, &pool, "jelly-stand", &jellyfin).await;
    let target = RequestTarget {
        k: RequestKind::Status,
        i: format!("movie/tmdb:{MOVIE_TMDB}"),
        m: Some(MOVIE_TMDB),
        s: None,
        e: None,
        ls: None,
        le: None,
        u: p.user_id,
        p: p.profile_index,
        l: "en".to_owned(),
        t: common::now(),
    };
    let status_url = format!(
        "/addon/{key}/anfrage-stand/{}",
        seal_request(&KEY, &key, &target)
    );

    assert_eq!(get_json(&app, &status_url).await["state"], "available_soon");
    let mut state = Value::Null;
    for _ in 0..100 {
        state = get_json(&app, &status_url).await["state"].clone();
        if state == "available" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "available");
    assert_eq!(index_builds(&jellyfin).await, 2);
}

// --- Live status: `statusUrl` with `Accept: text/event-stream` ---

/// Short times for the live tests: a poll every 100 ms, pings and the
/// maximum duration far off.
fn quick_live() -> LiveTiming {
    LiveTiming {
        tick_downloading: Duration::from_millis(100),
        tick: Duration::from_millis(100),
        search_every: Duration::from_millis(100),
        ping: Duration::from_secs(600),
        max_duration: Duration::from_secs(600),
        per_profile: 5,
    }
}

/// [`setup`] with the live status timed by `timing`; also the app's request
/// state.
async fn setup_live(
    test: &str,
    timing: LiveTiming,
) -> Option<(String, PgPool, Router, MockServer, Arc<Requests>)> {
    let tmdb = MockServer::start().await;
    mount_tmdb(&tmdb).await;
    // The page of the movie the Plex fixture knows.
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(ok(
            json!({"movie_results": [{"id": MOVIE_TMDB, "title": "The Matrix"}]}),
        ))
        .mount(&tmdb)
        .await;
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let requests = Arc::new(Requests {
        live: Live::with_timing(timing),
        ..Requests::default()
    });
    state.requests = requests.clone();
    Some((url, pool, tivio::app(state, Router::new()), tmdb, requests))
}

/// How long a test waits for something the live status must send.
const LIVE_WAIT: Duration = Duration::from_secs(5);

/// An open live connection: its blocks (events and comments), one at a time.
struct LiveStream {
    body: Body,
    buf: String,
}

impl LiveStream {
    /// The next block (without its blank line); `Ok(None)` when the stream
    /// ended, `Err` when nothing came within `wait`.
    async fn block(&mut self, wait: Duration) -> Result<Option<String>, ()> {
        let until = tokio::time::Instant::now() + wait;
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let block = self.buf[..end].to_owned();
                self.buf.drain(..end + 2);
                return Ok(Some(block));
            }
            match tokio::time::timeout_at(until, self.body.frame()).await {
                Err(_) => return Err(()),
                Ok(None) => return Ok(None),
                Ok(Some(frame)) => {
                    if let Ok(data) = frame.unwrap().into_data() {
                        self.buf.push_str(std::str::from_utf8(&data).unwrap());
                    }
                }
            }
        }
    }

    /// The next `status` event's data, skipping pings; `None` when the
    /// stream ended. Fails when nothing comes within [`LIVE_WAIT`].
    async fn event(&mut self) -> Option<Value> {
        loop {
            let block = self.block(LIVE_WAIT).await.expect("no event in time")?;
            if block == ": ping" {
                continue;
            }
            let data = block
                .strip_prefix("event: status\ndata: ")
                .unwrap_or_else(|| panic!("not a status event: {block:?}"));
            return Some(serde_json::from_str(data).unwrap());
        }
    }

    /// Asserts the stream ends (no more event) within [`LIVE_WAIT`].
    async fn ends(&mut self) {
        loop {
            match self.block(LIVE_WAIT).await.expect("the stream did not end") {
                None => return,
                Some(block) if block == ": ping" => {}
                Some(block) => panic!("unexpected block {block:?}"),
            }
        }
    }

    /// Asserts nothing but pings comes within `wait`.
    async fn quiet(&mut self, wait: Duration) {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            match self.block(left).await {
                Err(()) => return,
                Ok(Some(block)) if block == ": ping" => {}
                other => panic!("expected nothing, got {other:?}"),
            }
        }
    }
}

/// `GET uri` with `Accept: text/event-stream`: the status and headers, and
/// the stream when it is one.
async fn open_live(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Option<LiveStream>) {
    let req = Request::builder()
        .uri(uri)
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    if status != StatusCode::OK {
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(body.is_empty(), "{uri}: {body:?}");
        return (status, headers, None);
    }
    let stream = LiveStream {
        body: resp.into_body(),
        buf: String::new(),
    };
    (status, headers, Some(stream))
}

/// A live connection that must open.
async fn live(app: &Router, uri: &str) -> LiveStream {
    let (status, headers, stream) = open_live(app, uri).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    assert_eq!(headers[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers["x-accel-buffering"], "no");
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    stream.unwrap()
}

/// A Radarr whose movie [`MOVIE_TMDB`] (id 7) downloads with the
/// `sizeleft` of 1000 that `left` holds (changeable while it runs) and 12
/// minutes to go.
async fn radarr_downloading_left(server: &MockServer, left: Arc<AtomicU64>) {
    struct Queue(Arc<AtomicU64>);
    impl wiremock::Respond for Queue {
        fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
            ok(json!([{
                "size": 1000.0, "sizeleft": self.0.load(Ordering::SeqCst) as f64,
                "timeleft": "00:12:00",
                "estimatedCompletionTime": "2026-12-03T12:12:00Z",
                "trackedDownloadState": "downloading"
            }]))
        }
    }
    api(ServiceKind::Radarr, "GET", "movie")
        .and(query_param("tmdbId", MOVIE_TMDB.to_string()))
        .respond_with(ok(json!([{
            "id": 7, "title": "The Matrix", "hasFile": false, "monitored": true,
            "isAvailable": true, "minimumAvailability": "released"
        }])))
        .mount(server)
        .await;
    api(ServiceKind::Radarr, "GET", "queue/details")
        .and(query_param("movieId", "7"))
        .respond_with(Queue(left))
        .mount(server)
        .await;
}

/// How often Radarr was asked for the movie.
async fn radarr_movie_lookups(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "GET" && r.url.path() == "/api/v3/movie")
        .count()
}

/// The status URL (path) of the page `id` for `key`.
async fn live_status_url(app: &Router, key: &str, id: &str) -> String {
    let entry = streams(app, key, "movie", id).await.remove(0);
    assert_eq!(marker(&entry)["live"], true);
    url_path(&marker(&entry)["statusUrl"])
}

#[tokio::test]
async fn live_status_follows_the_download_until_available() {
    let Some((url, pool, app, _tmdb, _requests)) = setup_live(
        "live_status_follows_the_download_until_available",
        quick_live(),
    )
    .await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    let left = Arc::new(AtomicU64::new(550));
    radarr_downloading_left(&radarr, left.clone()).await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, "tt0133093").await;

    // Without the header: the JSON answer as before.
    assert_eq!(get_json(&app, &status_url).await["progress"], 45);

    let mut stream = live(&app, &status_url).await;
    // The current state at once.
    assert_eq!(
        stream.event().await,
        Some(json!({
            "state": "downloading", "progress": 45, "eta": "2026-12-03T12:12:00Z",
            "label": "Downloading – 45 % · 12 min left"
        }))
    );
    // Many polls, no change: no event.
    stream.quiet(Duration::from_millis(600)).await;
    assert!(radarr_movie_lookups(&radarr).await >= 4);

    // Progress moves: an event (fresh past the 5-s cache).
    left.store(400, Ordering::SeqCst);
    assert_eq!(
        stream.event().await,
        Some(json!({
            "state": "downloading", "progress": 60, "eta": "2026-12-03T12:12:00Z",
            "label": "Downloading – 60 % · 12 min left"
        }))
    );

    // A source of the profile has it now: `available`, then the end.
    let plex = MockServer::start().await;
    mount_plex(&plex, "TOK").await;
    let source = plex_source(&pool, p.user_id, "live-da", &plex).await;
    assign(&pool, &source, p, "TOK").await;
    assert_eq!(
        stream.event().await,
        Some(json!({"state": "available", "label": "Available now"}))
    );
    stream.ends().await;
}

#[tokio::test]
async fn live_status_available_soon_refreshes_the_index() {
    let Some((url, pool, app, _tmdb, _requests)) = setup_live(
        "live_status_available_soon_refreshes_the_index",
        quick_live(),
    )
    .await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_with_files().await;
    only_radarr(&pool, &radarr, true).await;
    let jellyfin = jellyfin_importing_later().await;
    let (p, key) = profile_with_jellyfin(&url, &pool, "jelly-live", &jellyfin).await;
    let target = RequestTarget {
        k: RequestKind::Status,
        i: format!("movie/tmdb:{MOVIE_TMDB}"),
        m: Some(MOVIE_TMDB),
        s: None,
        e: None,
        ls: None,
        le: None,
        u: p.user_id,
        p: p.profile_index,
        l: "en".to_owned(),
        t: common::now(),
    };
    let status_url = format!(
        "/addon/{key}/anfrage-stand/{}",
        seal_request(&KEY, &key, &target)
    );

    let mut stream = live(&app, &status_url).await;
    assert_eq!(stream.event().await.unwrap()["state"], "available_soon");
    assert_eq!(stream.event().await.unwrap()["state"], "available");
    stream.ends().await;
    assert_eq!(index_builds(&jellyfin).await, 2);
}

#[tokio::test]
async fn live_status_pings() {
    let timing = LiveTiming {
        ping: Duration::from_millis(200),
        tick: Duration::from_secs(3600),
        ..quick_live()
    };
    let Some((url, pool, app, _tmdb, _requests)) = setup_live("live_status_pings", timing).await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, UNKNOWN).await;

    let mut stream = live(&app, &status_url).await;
    assert_eq!(
        stream.event().await,
        Some(json!({"state": "requestable", "label": "Request movie"}))
    );
    for _ in 0..2 {
        assert_eq!(
            stream.block(LIVE_WAIT).await.unwrap().as_deref(),
            Some(": ping")
        );
    }
}

#[tokio::test]
async fn live_status_is_404_for_bad_links_and_429_past_five() {
    let Some((url, pool, app, _tmdb, requests)) = setup_live(
        "live_status_is_404_for_bad_links_and_429_past_five",
        quick_live(),
    )
    .await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, UNKNOWN).await;

    // An invalid link: 404, no stream.
    let (status, _, _) = open_live(&app, &format!("/addon/{key}/anfrage-stand/AAAA")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let mut open = Vec::new();
    for _ in 0..5 {
        let mut stream = live(&app, &status_url).await;
        assert_eq!(stream.event().await.unwrap()["state"], "requestable");
        open.push(stream);
    }
    assert_eq!(requests.live.open_connections(p), 5);
    // The sixth: 429 without a stream; plain polling still answers.
    let (status, headers, _) = open_live(&app, &status_url).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(get_json(&app, &status_url).await["state"], "requestable");

    // One closes: room for another.
    drop(open.pop());
    assert_eq!(requests.live.open_connections(p), 4);
    let mut stream = live(&app, &status_url).await;
    assert_eq!(stream.event().await.unwrap()["state"], "requestable");
    drop(stream);
    drop(open);
    assert_eq!(requests.live.open_connections(p), 0);

    // The poller ends with its last listener.
    for _ in 0..50 {
        if requests.live.pollers() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(requests.live.pollers(), 0);
}

#[tokio::test]
async fn live_connections_on_one_page_share_one_poller() {
    // One poll only (the next would be in an hour).
    let timing = LiveTiming {
        tick: Duration::from_secs(3600),
        tick_downloading: Duration::from_secs(3600),
        ..quick_live()
    };
    let Some((url, pool, app, _tmdb, requests)) =
        setup_live("live_connections_on_one_page_share_one_poller", timing).await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = MockServer::start().await;
    let left = Arc::new(AtomicU64::new(550));
    radarr_downloading_left(&radarr, left.clone()).await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, "tt0133093").await;
    let before = radarr_movie_lookups(&radarr).await;

    let mut first = live(&app, &status_url).await;
    let mut second = live(&app, &status_url).await;
    let a = first.event().await.unwrap();
    let b = second.event().await.unwrap();
    assert_eq!(a["progress"], 45);
    assert_eq!(a, b);
    assert_eq!(radarr_movie_lookups(&radarr).await, before + 1);
    assert_eq!(requests.live.pollers(), 1);
}

#[tokio::test]
async fn live_status_ends_after_its_maximum_duration() {
    let timing = LiveTiming {
        max_duration: Duration::from_millis(500),
        ..quick_live()
    };
    let Some((url, pool, app, _tmdb, _requests)) =
        setup_live("live_status_ends_after_its_maximum_duration", timing).await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, UNKNOWN).await;

    let mut stream = live(&app, &status_url).await;
    assert_eq!(stream.event().await.unwrap()["state"], "requestable");
    stream.ends().await;
}

#[tokio::test]
async fn live_status_ends_when_the_right_goes() {
    let Some((url, pool, app, _tmdb, _requests)) =
        setup_live("live_status_ends_when_the_right_goes", quick_live()).await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, UNKNOWN).await;

    let mut stream = live(&app, &status_url).await;
    assert_eq!(stream.event().await.unwrap()["state"], "requestable");
    set_right(&pool, p, false).await;
    stream.ends().await;
    // A new connection: 404.
    let (status, _, _) = open_live(&app, &status_url).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn live_status_ends_on_shutdown() {
    let Some((url, pool, app, _tmdb, requests)) =
        setup_live("live_status_ends_on_shutdown", quick_live()).await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    let radarr = radarr_never_adding().await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, UNKNOWN).await;

    let mut stream = live(&app, &status_url).await;
    assert_eq!(stream.event().await.unwrap()["state"], "requestable");
    requests.live.shutdown();
    stream.ends().await;
}

#[tokio::test]
async fn live_status_keeps_the_last_state_through_short_failures() {
    let Some((url, pool, app, _tmdb, _requests)) = setup_live(
        "live_status_keeps_the_last_state_through_short_failures",
        quick_live(),
    )
    .await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    /// The queue at 1000 - `left` of 1000; a 500 while `fail` is set
    /// (counted in `failed`).
    struct Flaky {
        left: Arc<AtomicU64>,
        fail: Arc<std::sync::atomic::AtomicBool>,
        failed: Arc<AtomicU64>,
    }
    impl wiremock::Respond for Flaky {
        fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
            if self.fail.load(Ordering::SeqCst) {
                self.failed.fetch_add(1, Ordering::SeqCst);
                return ResponseTemplate::new(500);
            }
            ok(json!([{
                "size": 1000.0, "sizeleft": self.left.load(Ordering::SeqCst) as f64,
                "timeleft": "00:12:00",
                "estimatedCompletionTime": "2026-12-03T12:12:00Z",
                "trackedDownloadState": "downloading"
            }]))
        }
    }
    let left = Arc::new(AtomicU64::new(550));
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let failed = Arc::new(AtomicU64::new(0));
    let radarr = MockServer::start().await;
    api(ServiceKind::Radarr, "GET", "movie")
        .and(query_param("tmdbId", MOVIE_TMDB.to_string()))
        .respond_with(ok(json!([{
            "id": 7, "title": "The Matrix", "hasFile": false, "monitored": true,
            "isAvailable": true, "minimumAvailability": "released"
        }])))
        .mount(&radarr)
        .await;
    api(ServiceKind::Radarr, "GET", "queue/details")
        .and(query_param("movieId", "7"))
        .respond_with(Flaky {
            left: left.clone(),
            fail: fail.clone(),
            failed: failed.clone(),
        })
        .mount(&radarr)
        .await;
    only_radarr(&pool, &radarr, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let status_url = live_status_url(&app, &key, "tt0133093").await;

    let mut stream = live(&app, &status_url).await;
    assert_eq!(stream.event().await.unwrap()["progress"], 45);

    // Two failed reads in a row: no event (no "requestable").
    fail.store(true, Ordering::SeqCst);
    for _ in 0..100 {
        if failed.load(Ordering::SeqCst) >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    left.store(400, Ordering::SeqCst);
    fail.store(false, Ordering::SeqCst);
    let failures = failed.load(Ordering::SeqCst);
    assert!(
        (2..=live::LIVE_FAILURES_KEPT.into()).contains(&failures),
        "{failures}"
    );
    // Good again: the next event is the new progress.
    assert_eq!(stream.event().await.unwrap()["progress"], 60);

    // Failing for longer: the usual fallback after the kept reads.
    fail.store(true, Ordering::SeqCst);
    assert_eq!(
        stream.event().await,
        Some(json!({"state": "requestable", "label": "Request movie"}))
    );
    assert!(failed.load(Ordering::SeqCst) - failures > live::LIVE_FAILURES_KEPT.into());
}

/// TVDB knowing [`UNKNOWN`] as series 9100: aired S1E1 5001, S1E2 5002.
async fn tvdb_for_unknown() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ok(json!({"data": {"token": "tvdb-token"}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{UNKNOWN}")))
        .respond_with(ok(json!({"data": [{"series": {"id": 9100}}]})))
        .mount(&server)
        .await;
    let list = |eps: Value| ok(json!({"data": {"episodes": eps}, "links": {"next": null}}));
    Mock::given(method("GET"))
        .and(path("/series/9100/episodes/default/eng"))
        .respond_with(list(json!([
            {"id": 5001, "seasonNumber": 1, "number": 1, "aired": "2011-04-17"},
            {"id": 5002, "seasonNumber": 1, "number": 2, "aired": "2011-04-24"}
        ])))
        .mount(&server)
        .await;
    server
}

/// A request by fixed id (Tivio's `meta`) for an episode no source has:
/// the request entries of its aired numbers, as for `tt…:S:E` (the links
/// name that page); an id TVDB's aired list does not hold gets none.
#[tokio::test]
async fn by_id_request_entries_use_aired_numbers() {
    let tmdb = MockServer::start().await;
    mount_tmdb(&tmdb).await;
    let tvdb = tvdb_for_unknown().await;
    let Some(url) = common::db_url("by_id_request_entries_use_aired_numbers") else {
        return;
    };
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let app = tivio::app(state, Router::new());
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    sonarr_without_series(&sonarr, 0, Duration::ZERO).await;
    only_sonarr(&pool, &sonarr).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    let set_tvdb_key = |apikey: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            tivio::tivio_keys::set_in(&mut conn, &KEY, tivio::tivio_keys::TVDB_APIKEY, apikey)
                .await
                .unwrap();
        }
    };
    set_tvdb_key(Some("tvdb-key")).await;
    let list = streams(&app, &key, "series", &format!("{UNKNOWN}:tvdb:5002")).await;
    let dvd_only = streams(&app, &key, "series", &format!("{UNKNOWN}:tvdb:7000")).await;
    set_tvdb_key(None).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["title"], "Request episode 2\nGame of Thrones");
    let episode = target_of(&list[0], &key);
    assert_eq!(
        (episode.k, episode.m, episode.s, episode.e),
        (RequestKind::Episode, Some(SERIES_TMDB), Some(1), Some(2))
    );
    assert_eq!(episode.i, format!("series/{UNKNOWN}:1:2"));
    assert_eq!(target_of(&list[1], &key).k, RequestKind::Season);
    assert!(dvd_only.is_empty(), "{dvd_only:?}");
}

/// TVDB knowing [`UNKNOWN`] as series 9300, shown in DVD order: aired S1E2
/// (5002) is DVD S1E3, aired special S0E7 (5007) is DVD S10E21.
async fn tvdb_in_dvd_order() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ok(json!({"data": {"token": "tvdb-token"}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{UNKNOWN}")))
        .respond_with(ok(json!({"data": [{"series": {"id": 9300}}]})))
        .mount(&server)
        .await;
    let list = |eps: Value| ok(json!({"data": {"episodes": eps}, "links": {"next": null}}));
    Mock::given(method("GET"))
        .and(path("/series/9300/episodes/default/eng"))
        .respond_with(list(json!([
            {"id": 5001, "seasonNumber": 1, "number": 1, "aired": "2011-04-17"},
            {"id": 5002, "seasonNumber": 1, "number": 2, "aired": "2011-04-24"},
            {"id": 5007, "seasonNumber": 0, "number": 7, "aired": "2011-05-01"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/9300/episodes/dvd/eng"))
        .respond_with(list(json!([
            {"id": 5001, "seasonNumber": 1, "number": 1, "aired": "2011-04-17"},
            {"id": 5002, "seasonNumber": 1, "number": 3, "aired": "2011-04-24"},
            {"id": 5007, "seasonNumber": 10, "number": 21, "aired": "2011-05-01"}
        ])))
        .mount(&server)
        .await;
    server
}

/// A request by fixed id of a series shown in DVD order: the entries name
/// the numbers the app shows (DVD), the links keep the aired numbers
/// Sonarr counts in (feedback 3.2: SG-1 S1E2 and the special S10E21, which
/// gets no season entry).
#[tokio::test]
async fn by_id_request_entries_name_the_shown_order() {
    let tmdb = MockServer::start().await;
    mount_tmdb(&tmdb).await;
    let tvdb = tvdb_in_dvd_order().await;
    let Some(url) = common::db_url("by_id_request_entries_name_the_shown_order") else {
        return;
    };
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let app = tivio::app(state, Router::new());
    let _turn = SERVICE_LOCK.lock().await;
    let sonarr = MockServer::start().await;
    sonarr_without_series(&sonarr, 0, Duration::ZERO).await;
    only_sonarr(&pool, &sonarr).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    use tivio::series_order::{Order, set_override};
    set_override(&pool, 9300, Some(Order::Dvd)).await.unwrap();
    let set_tvdb_key = |apikey: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            tivio::tivio_keys::set_in(&mut conn, &KEY, tivio::tivio_keys::TVDB_APIKEY, apikey)
                .await
                .unwrap();
        }
    };
    set_tvdb_key(Some("tvdb-key")).await;
    let regular = streams(&app, &key, "series", &format!("{UNKNOWN}:tvdb:5002")).await;
    let special = streams(&app, &key, "series", &format!("{UNKNOWN}:tvdb:5007")).await;
    set_tvdb_key(None).await;
    set_override(&pool, 9300, None).await.unwrap();

    assert_eq!(regular.len(), 2, "{regular:?}");
    assert_eq!(regular[0]["title"], "Request episode 3\nGame of Thrones");
    assert_eq!(regular[1]["title"], "Request season 1\nGame of Thrones");
    let episode = target_of(&regular[0], &key);
    assert_eq!(
        (episode.k, episode.s, episode.e, episode.ls, episode.le),
        (RequestKind::Episode, Some(1), Some(2), Some(1), Some(3))
    );
    assert_eq!(episode.i, format!("series/{UNKNOWN}:1:2"));

    // Shown in another season than the aired one: no season entry.
    assert_eq!(special.len(), 1, "{special:?}");
    assert_eq!(special[0]["title"], "Request episode 21\nGame of Thrones");
    assert_eq!(
        marker(&special[0])["label"],
        json!("Request episode 21"),
        "{special:?}"
    );
    let episode = target_of(&special[0], &key);
    assert_eq!(
        (episode.s, episode.e, episode.ls, episode.le),
        (Some(0), Some(7), Some(10), Some(21))
    );
    assert_eq!(episode.i, format!("series/{UNKNOWN}:0:7"));
}
