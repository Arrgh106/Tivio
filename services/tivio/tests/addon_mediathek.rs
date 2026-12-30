//! The Mediathek as a stream source of the add-on: matched by TMDB, its
//! streams after the other sources, labelled with channel, quality and geo
//! restriction, dropped for a device outside the allowed countries.
//!
//! There is one Mediathek source per database, and `sources_db.rs` deletes
//! it: the tests that need it hold [`LOCK`].

mod common;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType, UserId};
use tivio::geo::{CountryDb, CountryLookup, GeoScope};
use tivio::mediathek::filmliste::read_filmliste;
use tivio::mediathek::index::MediathekIndex;
use tivio::net::NetPolicy;
use tivio::providers::{StreamCandidate, label};
use tivio::requests::arr::ServiceKind;
use tivio::tmdb::Tmdb;
use tower::ServiceExt;
use wiremock::matchers::{header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
const EIGHT_MILE: &str = "tt0298203";
const EIGHT_MILE_TMDB: u64 = 65;
/// A movie TMDB calls "8 Mile" too, without a year.
const NO_YEAR_TMDB: u64 = 66;
const MOVIE_ID: &str = "bbbbbbbb000000000000000000000002";
const JELLY_PUBLIC: &str = "https://jelly.example";
const HOME_URL: &str = "http://192.168.3.28:8096";
const RADARR_KEY: &str = "radarr-key";
/// The 3sat entry of 8 Mile in the fixture, its HD address.
const EIGHT_MILE_HD: &str = "https://nrodlzdf-a.akamaihd.net/dach/3sat/26/10/261004_8_mile_spielfilm/1/261004_8_mile_spielfilm_6660k_p37v17.mp4";
const EIGHT_MILE_LABEL: &str = "Mediathek · 3sat · 1080p · nur DACH";
/// A device address the fake country database places in France.
const FRENCH_DEVICE: &str = "2.2.2.2";

const SAMPLE: &str = include_str!("fixtures/mediathek/filmliste-sample.json");

/// The Mediathek source, the request services and Tivio's TVDB and TMDB
/// keys are one per database: one test at a time.
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn sample_index() -> MediathekIndex {
    let mut entries = Vec::new();
    read_filmliste(SAMPLE.as_bytes(), |e| entries.push(e)).unwrap();
    MediathekIndex::new(entries)
}

/// [`FRENCH_DEVICE`] is in France, everything else unknown.
struct FakeCountries;

impl CountryDb for FakeCountries {
    fn country(&self, ip: IpAddr) -> Option<String> {
        (ip == FRENCH_DEVICE.parse::<IpAddr>().unwrap()).then(|| "FR".to_owned())
    }
}

fn profile(user_id: UserId) -> ProfileRef {
    ProfileRef {
        user_id,
        profile_index: 1,
    }
}

fn raw_jellyfin_fixture(name: &str) -> String {
    let p = format!(
        "{}/tests/fixtures/jellyfin/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(p).unwrap()
}

fn jellyfin_fixture(name: &str) -> String {
    // The Matrix of the fixtures becomes 8 Mile.
    raw_jellyfin_fixture(name)
        .replace("tt0133093", EIGHT_MILE)
        .replace(
            "\"Tmdb\": \"603\"",
            &format!("\"Tmdb\": \"{EIGHT_MILE_TMDB}\""),
        )
}

/// A Jellyfin server that knows 8 Mile in two versions for `token`.
async fn jellyfin_server(token: &str) -> MockServer {
    jellyfin_server_of(token, jellyfin_fixture).await
}

/// A Jellyfin server with the movie of `fixture` in two versions.
async fn jellyfin_server_of(token: &str, fixture: fn(&str) -> String) -> MockServer {
    let server = MockServer::start().await;
    let json = |name: &str| serde_json::from_str::<Value>(&fixture(name)).unwrap();
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json("library_page.json")))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", MOVIE_ID))
        .and(header_is(
            "authorization",
            format!("MediaBrowser Token=\"{token}\"").as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json("movie_detail.json")))
        .mount(&server)
        .await;
    server
}

/// TMDB knows 8 Mile (2002, 110 min).
async fn tmdb_server() -> MockServer {
    let server = MockServer::start().await;
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{EIGHT_MILE}")))
        .respond_with(ok(json!({
            "movie_results": [{"id": EIGHT_MILE_TMDB, "title": "8 Mile"}],
            "tv_results": [],
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{EIGHT_MILE_TMDB}")))
        .respond_with(ok(json!({
            "id": EIGHT_MILE_TMDB,
            "title": "8 Mile",
            "original_title": "8 Mile",
            "release_date": "2002-11-08",
            "runtime": 110,
        })))
        .mount(&server)
        .await;
    // Another "8 Mile" without a year, and TMDB's search knowing two.
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{NO_YEAR_TMDB}")))
        .respond_with(ok(json!({
            "id": NO_YEAR_TMDB,
            "title": "8 Mile",
            "original_title": "8 Mile",
            "runtime": 110,
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/search/movie"))
        .respond_with(ok(json!({"results": [
            {"id": EIGHT_MILE_TMDB, "title": "8 Mile", "original_title": "8 Mile"},
            {"id": NO_YEAR_TMDB, "title": "8 Mile", "original_title": "8 Mile"},
        ]})))
        .mount(&server)
        .await;
    server
}

/// How many times TMDB's movie search was asked.
async fn searches(tmdb: &MockServer) -> usize {
    tmdb.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/3/search/movie")
        .count()
}

/// Radarr without 8 Mile (the request entries' state lookup).
async fn radarr_server() -> MockServer {
    let server = MockServer::start().await;
    let api = |verb: &str, p: &str| {
        Mock::given(method(verb))
            .and(path(format!("/api/v3/{p}")))
            .and(header_is("x-api-key", RADARR_KEY))
    };
    api("GET", "movie")
        .and(query_param("tmdbId", EIGHT_MILE_TMDB.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    api("GET", "tag")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    api("POST", "tag")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 5, "label": "tivio"})))
        .mount(&server)
        .await;
    api("GET", "movie/lookup/tmdb")
        .and(query_param("tmdbId", EIGHT_MILE_TMDB.to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"title": "8 Mile", "tmdbId": EIGHT_MILE_TMDB})),
        )
        .mount(&server)
        .await;
    api("POST", "movie")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 1})))
        .mount(&server)
        .await;
    server
}

/// How many movies Radarr was asked to add.
async fn radarr_adds(radarr: &MockServer) -> usize {
    radarr
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/api/v3/movie")
        .count()
}

async fn only_radarr(pool: &PgPool, server: &MockServer) {
    sqlx::query("DELETE FROM tivio.request_services")
        .execute(pool)
        .await
        .unwrap();
    db::requests::save_request_service(
        pool,
        &KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        db::requests::ServiceUpdate {
            url: server.uri(),
            api_key: Some(RADARR_KEY.to_owned()),
            quality_profile_id: Some(4),
            quality_profile_name: Some("HD".to_owned()),
            root_folder_path: Some("/movies".to_owned()),
            minimum_availability: Some("released".to_owned()),
        },
    )
    .await
    .unwrap();
}

async fn root_jellyfin(pool: &PgPool, server: &MockServer) -> Source {
    db::create_source(
        pool,
        &KEY,
        &Actor::Root,
        None,
        NewSource {
            kind: SourceType::Jellyfin,
            name: format!("Jellyfin-{}", uuid::Uuid::new_v4()),
            internal_url: Some(server.uri()),
            home_url: Some(HOME_URL.to_owned()),
            public_url: JELLY_PUBLIC.to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
}

/// Gives profile 1 of `user` a new access of Root's Jellyfin `source`.
async fn assign_jellyfin(pool: &PgPool, source: &Source, user: UserId, token: &str) {
    let access = db::create_access(
        pool,
        &KEY,
        &Actor::Root,
        source.id,
        &format!("gast-{}", uuid::Uuid::new_v4()),
        &AccessCredential::Jellyfin {
            user_id: "u1".to_owned(),
            token: token.to_owned(),
        },
    )
    .await
    .unwrap();
    grant_and_assign(pool, user, access).await;
}

/// Gives profile 1 of `user` a new Mediathek access (assigned last).
async fn assign_mediathek(pool: &PgPool, user: UserId) {
    let access = db::create_mediathek_access(
        pool,
        &KEY,
        &Actor::Root,
        &format!("Mediathek-{}", uuid::Uuid::new_v4()),
    )
    .await
    .unwrap();
    grant_and_assign(pool, user, access).await;
}

async fn grant_and_assign(pool: &PgPool, user: UserId, access: uuid::Uuid) {
    db::grant_access(pool, &Actor::Root, access, user)
        .await
        .unwrap();
    db::assign_profile(pool, PUBLIC_URL, &Actor::User(user), profile(user), access)
        .await
        .unwrap();
}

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

/// A new account whose profile 1 has a TMDB key, may request, and uses
/// Root's Jellyfin `jellyfin` (if any), then the Mediathek.
async fn account(url: &str, pool: &PgPool, jellyfin: Option<&Source>) -> (UserId, String) {
    let (user, _) = common::create_user(url).await;
    common::set_tmdb_key(url, user, 1, "tmdb-key").await;
    if let Some(source) = jellyfin {
        assign_jellyfin(pool, source, user, "TOK").await;
    }
    assign_mediathek(pool, user).await;
    db::requests::set_may_request(pool, PUBLIC_URL, &Actor::Root, profile(user), true)
        .await
        .unwrap();
    (user, addon_key(pool, profile(user)).await)
}

/// The streams of 8 Mile; `device` is the device address the outer proxy
/// saw (two proxies), `None` for a request without any peer address.
async fn streams(app: &Router, key: &str, device: Option<&str>) -> Vec<Value> {
    movie_streams(app, key, EIGHT_MILE, device).await
}

async fn movie_streams(app: &Router, key: &str, id: &str, device: Option<&str>) -> Vec<Value> {
    stream_list(app, key, &format!("movie/{id}"), device).await
}

async fn stream_list(app: &Router, key: &str, page: &str, device: Option<&str>) -> Vec<Value> {
    let (status, body) = call(
        app,
        Method::GET,
        &format!("/addon/{key}/stream/{page}.json"),
        device,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["streams"].as_array().unwrap().clone()
}

/// The stream list of a request cut off by a time limit: `503` with
/// `Retry-After: 5` and no body (an empty list), else the list.
async fn cut_off_list(app: &Router, key: &str, page: &str) -> Vec<Value> {
    let (status, retry, body) = stream_answer(app, key, page).await;
    if status == StatusCode::SERVICE_UNAVAILABLE {
        assert_eq!(retry.as_deref(), Some("5"));
        assert!(body.is_empty(), "{body:?}");
        return Vec::new();
    }
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["streams"].as_array().unwrap().clone()
}

/// The stream answer of `page` as it is: status, `Retry-After`, body.
async fn stream_answer(
    app: &Router,
    key: &str,
    page: &str,
) -> (StatusCode, Option<String>, Vec<u8>) {
    let req = Request::builder()
        .uri(format!("/addon/{key}/stream/{page}.json"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let retry = resp
        .headers()
        .get(axum::http::header::RETRY_AFTER)
        .map(|v| v.to_str().unwrap().to_owned());
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, retry, body)
}

/// `uri` (absolute on [`PUBLIC_URL`] or a path) from `device` (through two
/// proxies; `None`: no peer address at all), the JSON answer.
async fn call(app: &Router, verb: Method, uri: &str, device: Option<&str>) -> (StatusCode, Value) {
    let uri = uri.strip_prefix(PUBLIC_URL).unwrap_or(uri);
    let mut req = Request::builder().method(verb).uri(uri);
    if let Some(d) = device {
        req = req.header("x-forwarded-for", format!("{d}, 172.17.0.1"));
    }
    let mut req = req.body(Body::empty()).unwrap();
    if device.is_some() {
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// `statusUrl` and `requestUrl` of a request entry.
fn request_links(entry: &Value) -> (String, String) {
    let marker = &entry["behaviorHints"]["tivioRequest"];
    (
        marker["statusUrl"].as_str().unwrap().to_owned(),
        marker["requestUrl"].as_str().unwrap().to_owned(),
    )
}

async fn set_serve_meta(pool: &PgPool, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, on)
        .await
        .unwrap();
}

fn titles(list: &[Value]) -> Vec<String> {
    list.iter()
        .map(|s| s["title"].as_str().unwrap().to_owned())
        .collect()
}

fn is_request_entry(s: &Value) -> bool {
    s["url"].as_str().unwrap().contains("/anfrage/")
}

fn mediathek_streams(list: &[Value]) -> Vec<&Value> {
    list.iter()
        .filter(|s| s["title"].as_str().unwrap().starts_with("Mediathek"))
        .collect()
}

async fn delete_mediathek(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.sources WHERE type = 'mediathek'")
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn mediathek_streams_in_the_addon() {
    let Some(url) = common::db_url("mediathek_streams_in_the_addon") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let mut config = common::config(&url, "http://127.0.0.1:9");
    config.proxy_hops = 2;
    let mut state = common::set_up(tivio::AppState::new(config, common::pool(&url).await));
    let tmdb = tmdb_server().await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.geo = Arc::new(CountryLookup::with_db(Box::new(FakeCountries)));
    let app = tivio::app(state.clone(), Router::new());

    // Shared test database: no Mediathek source of an earlier run.
    delete_mediathek(&pool).await;
    db::create_mediathek_source(&pool, &KEY, &Actor::Root)
        .await
        .unwrap();
    let radarr = radarr_server().await;
    only_radarr(&pool, &radarr).await;
    let jelly = jellyfin_server("TOK").await;
    let jellyfin = root_jellyfin(&pool, &jelly).await;
    // Jellyfin and the Mediathek.
    let (both_user, both) = account(&url, &pool, Some(&jellyfin)).await;
    // The Mediathek alone.
    let (_, alone) = account(&url, &pool, None).await;

    // Cold index: no wait, and the request entries as without the Mediathek.
    let started = Instant::now();
    let list = streams(&app, &alone, None).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "waited for the index"
    );
    assert_eq!(list.len(), 1, "{list:?}");
    assert!(is_request_entry(&list[0]), "{list:?}");
    let list = streams(&app, &both, None).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(mediathek_streams(&list).is_empty(), "{list:?}");

    state.mediathek_index.set_for_test(sample_index());

    // Jellyfin first, then the Mediathek's HD address; nothing to request.
    let list = streams(&app, &both, None).await;
    let t = titles(&list);
    assert_eq!(t.len(), 3, "{t:?}");
    assert!(
        t[0].starts_with(&jellyfin.name) && t[1].starts_with(&jellyfin.name),
        "{t:?}"
    );
    assert_eq!(t[2], EIGHT_MILE_LABEL);
    assert_eq!(list[2]["url"], EIGHT_MILE_HD);
    assert!(!list.iter().any(is_request_entry), "{list:?}");
    // TMDB's year and the entry's decided: no search.
    assert_eq!(searches(&tmdb).await, 0);

    // Without TMDB's year only a unique title counts; TMDB knows two.
    let list = movie_streams(&app, &alone, &format!("tmdb:{NO_YEAR_TMDB}"), None).await;
    assert!(mediathek_streams(&list).is_empty(), "{list:?}");
    assert_eq!(searches(&tmdb).await, 1);

    // The Mediathek alone has it: no request entries either.
    let list = streams(&app, &alone, None).await;
    assert_eq!(titles(&list), [EIGHT_MILE_LABEL]);

    let server = tivio::locale::country(&state).await;
    let at_home = GeoScope::Only(vec!["DE".into(), "AT".into(), "CH".into()]).allows(&server);

    // A device in France: the DACH-only stream is left out.
    let list = streams(&app, &both, Some(FRENCH_DEVICE)).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(mediathek_streams(&list).is_empty(), "{list:?}");
    // The Mediathek alone, blocked: nothing playable, so the request entry.
    let list = streams(&app, &alone, Some(FRENCH_DEVICE)).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert!(is_request_entry(&list[0]), "{list:?}");

    // Its state for that device is no "available", and the request is a
    // real one; for a device that may play the stream it is "available".
    let (status_url, request_url) = request_links(&list[0]);
    let (status, body) = call(&app, Method::GET, &status_url, Some(FRENCH_DEVICE)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "requestable", "{body}");
    let (_, body) = call(&app, Method::GET, &status_url, None).await;
    assert_eq!(body["state"], "available", "{body}");
    let (_, body) = call(&app, Method::GET, &status_url, Some("192.168.1.5")).await;
    assert_eq!(body["state"] == "available", at_home, "{body}");
    assert_eq!(radarr_adds(&radarr).await, 0);
    let (status, body) = call(&app, Method::POST, &request_url, Some(FRENCH_DEVICE)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "requested", "{body}");
    assert_eq!(radarr_adds(&radarr).await, 1);

    // The movie's meta: available only where the stream plays.
    let serve_meta =
        tivio::tivio_settings::enabled(&pool, tivio::tivio_settings::SERVE_SERIES_META).await;
    let central = tivio::integrations::store::tmdb_key(&pool, &KEY)
        .await
        .unwrap();
    set_central_tmdb_key(&pool, Some("central-key")).await;
    set_serve_meta(&pool, true).await;
    let meta_uri = format!("/addon/{alone}/meta/movie/{EIGHT_MILE}.json");
    let (status, from_fr) = call(&app, Method::GET, &meta_uri, Some(FRENCH_DEVICE)).await;
    let (_, unknown) = call(&app, Method::GET, &meta_uri, None).await;
    set_serve_meta(&pool, serve_meta).await;
    set_central_tmdb_key(&pool, central.as_deref()).await;
    assert_eq!(status, StatusCode::OK, "{from_fr}");
    assert_eq!(
        from_fr["meta"]["behaviorHints"]["tivio"]["available"],
        false
    );
    assert_eq!(unknown["meta"]["behaviorHints"]["tivio"]["available"], true);

    // A country the database does not know: kept (the label names the limit).
    let list = streams(&app, &both, Some("8.8.8.8")).await;
    assert_eq!(mediathek_streams(&list).len(), 1, "{list:?}");

    // A device at home is in the server's country (`DE` without a setting).
    let list = streams(&app, &both, Some("192.168.1.5")).await;
    assert_eq!(
        mediathek_streams(&list).len(),
        usize::from(at_home),
        "{list:?}"
    );

    // A home network account: Jellyfin's addresses become play links, the
    // Mediathek's stays the broadcaster's.
    let mut tx = pool.begin().await.unwrap();
    db::set_account_home_network_in(&mut tx, &Actor::Root, both_user, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let list = streams(&app, &both, None).await;
    assert_eq!(list.len(), 3, "{list:?}");
    for s in &list[..2] {
        let u = s["url"].as_str().unwrap();
        assert!(
            u.starts_with(&format!("{PUBLIC_URL}/addon/{both}/play/")),
            "{u}"
        );
    }
    assert_eq!(list[2]["url"], EIGHT_MILE_HD);

    // Without any TMDB key the Mediathek gives nothing (and no TMDB call);
    // Root's standard key of the shared database is put back after.
    let (user, _) = common::create_user(&url).await;
    assign_mediathek(&pool, user).await;
    let key = addon_key(&pool, profile(user)).await;
    let central = tivio::integrations::store::tmdb_key(&pool, &KEY)
        .await
        .unwrap();
    set_central_tmdb_key(&pool, None).await;
    let before = tmdb.received_requests().await.unwrap().len();
    let list = streams(&app, &key, None).await;
    set_central_tmdb_key(&pool, central.as_deref()).await;
    assert!(list.is_empty(), "{list:?}");
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before);

    delete_mediathek(&pool).await;
}

/// The label of every other source keeps its bytes; the Mediathek's names
/// the channel after the source and its notes last.
#[test]
fn labels_with_and_without_channel() {
    let jellyfin = StreamCandidate {
        url: String::new(),
        height: Some(2160),
        hdr: Some("DV"),
        languages: vec!["de".into(), "en".into()],
        size_bytes: None,
        filename: None,
        channel: None,
        notes: Vec::new(),
        geo: None,
    };
    assert_eq!(label("Jellyfin", &jellyfin), "Jellyfin · 2160p DV · DE, EN");
    let mediathek = StreamCandidate {
        height: Some(1080),
        hdr: None,
        languages: Vec::new(),
        channel: Some("3sat".into()),
        notes: vec!["AD".into(), "nur DACH".into()],
        geo: Some(GeoScope::Only(vec!["DE".into(), "AT".into(), "CH".into()])),
        ..jellyfin.clone()
    };
    assert_eq!(
        label("Mediathek", &mediathek),
        "Mediathek · 3sat · 1080p · AD · nur DACH"
    );
    let unknown_height = StreamCandidate {
        height: None,
        notes: vec!["nur DACH".into()],
        ..mediathek
    };
    assert_eq!(
        label("Mediathek", &unknown_height),
        "Mediathek · 3sat · nur DACH"
    );
}

/// The movie of the raw Jellyfin fixture.
const MATRIX: &str = "tt0133093";
const MATRIX_TMDB: u64 = 603;
/// A movie no source has.
const UNKNOWN_TMDB: u64 = 7777;

/// TMDB that answers the profile key (the Mediathek's facts) only after
/// `slow` and every other key at once.
async fn slow_tmdb_for_profiles(slow: Duration) -> MockServer {
    let server = MockServer::start().await;
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    for id in [MATRIX_TMDB, UNKNOWN_TMDB] {
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{id}")))
            .and(query_param("api_key", "tmdb-key"))
            .respond_with(ok(json!({"id": id, "title": "Matrix", "runtime": 136})).set_delay(slow))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{MATRIX}")))
        .respond_with(ok(json!({
            "movie_results": [{"id": MATRIX_TMDB, "title": "Matrix"}],
            "tv_results": [],
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{MATRIX_TMDB}")))
        .respond_with(ok(json!({
            "id": MATRIX_TMDB,
            "imdb_id": MATRIX,
            "title": "Matrix",
            "original_title": "The Matrix",
            "release_date": "1999-03-30",
            "runtime": 136,
        })))
        .mount(&server)
        .await;
    server
}

/// Radarr without the unknown movie.
async fn radarr_without_unknown(server: &MockServer) {
    let api = |verb: &str, p: &str| {
        Mock::given(method(verb))
            .and(path(format!("/api/v3/{p}")))
            .and(header_is("x-api-key", RADARR_KEY))
    };
    api("GET", "movie")
        .and(query_param("tmdbId", UNKNOWN_TMDB.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(server)
        .await;
    api("GET", "movie/lookup/tmdb")
        .and(query_param("tmdbId", UNKNOWN_TMDB.to_string()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"title": "Unbekannt", "tmdbId": UNKNOWN_TMDB})),
        )
        .mount(server)
        .await;
}

/// A slow TMDB makes the Mediathek answer "nothing found" in time: the
/// request entries stay, and another source's hit stays available.
#[tokio::test]
async fn slow_mediathek_answers_nothing_found() {
    let Some(url) = common::db_url("slow_mediathek_answers_nothing_found") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    let tmdb = slow_tmdb_for_profiles(Duration::from_secs(8)).await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.mediathek_index.set_for_test(sample_index());
    let app = tivio::app(state, Router::new());
    delete_mediathek(&pool).await;
    db::create_mediathek_source(&pool, &KEY, &Actor::Root)
        .await
        .unwrap();
    let radarr = radarr_server().await;
    radarr_without_unknown(&radarr).await;
    only_radarr(&pool, &radarr).await;
    let jelly = jellyfin_server_of("TOK", raw_jellyfin_fixture).await;
    let jellyfin = root_jellyfin(&pool, &jelly).await;
    let (_, both) = account(&url, &pool, Some(&jellyfin)).await;

    // Nobody has it, the Mediathek is slow: still the request entry (the
    // Mediathek counts as answered, nothing found).
    let list = movie_streams(&app, &both, &format!("tmdb:{UNKNOWN_TMDB}"), None).await;
    assert!(list.iter().any(is_request_entry), "{list:?}");
    assert!(mediathek_streams(&list).is_empty(), "{list:?}");

    // Jellyfin has it, the Mediathek is slow: Jellyfin's streams (`200`).
    let list = movie_streams(&app, &both, MATRIX, None).await;
    assert!(!list.is_empty(), "{list:?}");
    assert!(mediathek_streams(&list).is_empty(), "{list:?}");

    // Jellyfin has it, the Mediathek is slow: available, and in time (the
    // sources are given 3 s; the Mediathek gives up well before).
    let serve_meta =
        tivio::tivio_settings::enabled(&pool, tivio::tivio_settings::SERVE_SERIES_META).await;
    let central = tivio::integrations::store::tmdb_key(&pool, &KEY)
        .await
        .unwrap();
    set_central_tmdb_key(&pool, Some("central-key")).await;
    set_serve_meta(&pool, true).await;
    let started = Instant::now();
    let (status, meta) = call(
        &app,
        Method::GET,
        &format!("/addon/{both}/meta/movie/{MATRIX}.json"),
        None,
    )
    .await;
    let took = started.elapsed();
    set_serve_meta(&pool, serve_meta).await;
    set_central_tmdb_key(&pool, central.as_deref()).await;
    delete_mediathek(&pool).await;
    assert_eq!(status, StatusCode::OK, "{meta}");
    assert_eq!(
        meta["meta"]["behaviorHints"]["tivio"]["available"], true,
        "{meta}"
    );
    assert!(took < Duration::from_millis(2700), "{took:?}");
}

// --- Episodes ----------------------------------------------------------------

/// Tatort as TMDB series 7701 (TVDB 9701, TMDB's numbers unknown) and 7702
/// (TVDB 9702, TMDB counting TVDB's S1E2 as S1E5), and the TMDB-only 7703.
const TATORT_A: &str = "tt7770001";
const TATORT_B: &str = "tt7770002";

async fn tmdb_tatort() -> MockServer {
    let server = MockServer::start().await;
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    for (imdb, tmdb, tvdb) in [(TATORT_A, 7701, 9701), (TATORT_B, 7702, 9702)] {
        Mock::given(method("GET"))
            .and(path(format!("/3/find/{imdb}")))
            .respond_with(ok(
                json!({"movie_results": [], "tv_results": [{"id": tmdb}]}),
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/3/tv/{tmdb}")))
            .respond_with(ok(json!({"id": tmdb, "name": "Tatort",
                                    "external_ids": {"tvdb_id": tvdb}})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/3/tv/{tmdb}/external_ids")))
            .respond_with(ok(json!({"tvdb_id": tvdb})))
            .mount(&server)
            .await;
    }
    // TVDB's aired numbers S1E2 are another episode at TMDB: never asked.
    Mock::given(method("GET"))
        .and(path("/3/tv/7701/season/1"))
        .respond_with(ok(json!({"episodes": [
            {"episode_number": 2, "name": "Das fleißige Lieschen", "air_date": "2022-06-25"}
        ]})))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/7702/season/1"))
        .respond_with(ok(json!({"episodes": [
            {"id": 770205, "season_number": 1, "episode_number": 5,
             "name": "Lucys Geburtstag", "air_date": "2022-06-25"}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/7703"))
        .respond_with(ok(json!({"id": 7703, "name": "Tatort",
                                "seasons": [{"season_number": 1}],
                                "external_ids": {"imdb_id": null, "tvdb_id": null}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/7703/season/1"))
        .respond_with(ok(json!({"episodes": [
            {"id": 770305, "season_number": 1, "episode_number": 5,
             "name": "Lucys Geburtstag", "air_date": "2022-06-25"}
        ]})))
        .mount(&server)
        .await;
    server
}

/// TVDB: 9701's S1E2 (5102) is "Lucys Geburtstag"; 9702's S1E2 (5202) has
/// a name no entry carries.
async fn tvdb_tatort() -> MockServer {
    let server = MockServer::start().await;
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ok(json!({"data": {"token": "tvdb-token"}})))
        .mount(&server)
        .await;
    for (imdb, tvdb) in [(TATORT_A, 9701), (TATORT_B, 9702)] {
        Mock::given(method("GET"))
            .and(path(format!("/search/remoteid/{imdb}")))
            .respond_with(ok(json!({"data": [{"series": {"id": tvdb}}]})))
            .mount(&server)
            .await;
    }
    let list = |eps: Value| ok(json!({"data": {"episodes": eps}, "links": {"next": null}}));
    for (lang, name) in [("deu", "Lucys Geburtstag"), ("eng", "Lucy's Birthday")] {
        Mock::given(method("GET"))
            .and(path(format!("/series/9701/episodes/default/{lang}")))
            .respond_with(list(json!([
                {"id": 5101, "seasonNumber": 1, "number": 1, "aired": "2022-06-18", "name": "Eins"},
                {"id": 5102, "seasonNumber": 1, "number": 2, "aired": "2022-06-25", "name": name}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/series/9702/episodes/default/{lang}")))
            .respond_with(list(json!([
                {"id": 5201, "seasonNumber": 1, "number": 1, "aired": "2022-06-18", "name": "Eins"},
                {"id": 5202, "seasonNumber": 1, "number": 2, "aired": "2022-06-25", "name": "Irgendwas"}
            ])))
            .mount(&server)
            .await;
    }
    server
}

/// The addresses the Mediathek offers for Tatort "Lucys Geburtstag".
fn lucys_geburtstag() -> Vec<String> {
    let mut urls = Vec::new();
    read_filmliste(SAMPLE.as_bytes(), |e| {
        if e.key_topic == "tatort" && e.key_episode == "lucys geburtstag" {
            urls.push(tivio::providers::mediathek::candidate(&e).url);
        }
    })
    .unwrap();
    urls.sort();
    urls.dedup();
    urls
}

fn sorted_urls(list: &[Value]) -> Vec<String> {
    let mut urls: Vec<String> = mediathek_streams(list)
        .iter()
        .map(|s| s["url"].as_str().unwrap().to_owned())
        .collect();
    urls.sort();
    urls
}

async fn set_tvdb_key(pool: &PgPool, apikey: Option<&str>) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_keys::set_in(&mut conn, &KEY, tivio::tivio_keys::TVDB_APIKEY, apikey)
        .await
        .unwrap();
    tivio::tivio_keys::set_in(&mut conn, &KEY, tivio::tivio_keys::TVDB_PIN, None)
        .await
        .unwrap();
}

async fn set_central_tmdb_key(pool: &PgPool, key: Option<&str>) {
    tivio::integrations::store::save_key(pool, &KEY, "tmdb", "api_key", key)
        .await
        .unwrap();
}

/// Episodes: TMDB is asked only by TMDB's own numbers (an episode of TMDB's
/// list, or numbers mapped by Root's TMDB key); aired numbers never reach
/// it, and TVDB's name alone decides then.
#[tokio::test]
async fn mediathek_episodes_ask_tmdb_only_by_its_numbers() {
    let Some(url) = common::db_url("mediathek_episodes_ask_tmdb_only_by_its_numbers") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    let tmdb = tmdb_tatort().await;
    let tvdb = tvdb_tatort().await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.mediathek_index.set_for_test(sample_index());
    let app = tivio::app(state, Router::new());
    delete_mediathek(&pool).await;
    db::create_mediathek_source(&pool, &KEY, &Actor::Root)
        .await
        .unwrap();
    let central = tivio::integrations::store::tmdb_key(&pool, &KEY)
        .await
        .unwrap();
    set_central_tmdb_key(&pool, None).await;
    set_tvdb_key(&pool, Some("tvdb-key")).await;
    let (_, key) = account(&url, &pool, None).await;
    let want = lucys_geburtstag();
    assert!(!want.is_empty());

    // Aired numbers (`tt…:S:E`): TVDB's name decides, TMDB gets no numbers.
    let plain = stream_list(&app, &key, &format!("series/{TATORT_A}:1:2"), None).await;
    // By fixed id without Root's TMDB key (no mapping): the same.
    let by_id = stream_list(&app, &key, &format!("series/{TATORT_A}:tvdb:5102"), None).await;
    // By fixed id, mapped to TMDB's S1E5: TMDB is asked, but its name
    // contradicts TVDB's ("Irgendwas"), so none of TMDB's facts count and
    // nothing is found (a wrong match is worse than none).
    set_central_tmdb_key(&pool, Some("central-key")).await;
    let mapped = stream_list(&app, &key, &format!("series/{TATORT_B}:tvdb:5202"), None).await;
    set_central_tmdb_key(&pool, None).await;
    // An episode of TMDB's list: TMDB's numbers.
    let tmdb_list = stream_list(&app, &key, "series/tmdb:7703:tmdb:770305", None).await;

    set_tvdb_key(&pool, None).await;
    set_central_tmdb_key(&pool, central.as_deref()).await;
    delete_mediathek(&pool).await;

    assert_eq!(sorted_urls(&plain), want, "{plain:?}");
    assert_eq!(sorted_urls(&by_id), want, "{by_id:?}");
    assert!(mediathek_streams(&mapped).is_empty(), "{mapped:?}");
    assert_eq!(sorted_urls(&tmdb_list), want, "{tmdb_list:?}");
    let asked = tmdb.received_requests().await.unwrap();
    let seasons = |p: &str| asked.iter().filter(|r| r.url.path() == p).count();
    assert!(seasons("/3/tv/7702/season/1") > 0);
    assert!(seasons("/3/tv/7703/season/1") > 0);
    // `.expect(0)` on 7701's season.
    tmdb.verify().await;
}

// --- Slow facts ---------------------------------------------------------------

/// A Tatort of its own (ids per test: TMDB's answers are cached for the whole
/// test binary): TMDB's series details come after `details_delay`, TVDB's
/// German episode list after `list_delay`, everything else at once. The
/// series' names come from TMDB alone, so an episode is found only with both.
async fn slow_tatort(
    imdb: &str,
    tmdb_id: u64,
    tvdb_id: u64,
    details_delay: Duration,
    list_delay: Duration,
) -> (MockServer, MockServer) {
    let (tmdb, tvdb) = (MockServer::start().await, MockServer::start().await);
    mount_slow_tatort(
        (&tmdb, &tvdb),
        imdb,
        (tmdb_id, tvdb_id),
        (details_delay, list_delay),
    )
    .await;
    (tmdb, tvdb)
}

/// [`slow_tatort`] on servers that may hold several of them.
async fn mount_slow_tatort(
    (tmdb, tvdb): (&MockServer, &MockServer),
    imdb: &str,
    (tmdb_id, tvdb_id): (u64, u64),
    (details_delay, list_delay): (Duration, Duration),
) {
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{imdb}")))
        .respond_with(ok(
            json!({"movie_results": [], "tv_results": [{"id": tmdb_id}]}),
        ))
        .mount(tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb_id}")))
        .respond_with(ok(json!({"id": tmdb_id, "name": "Tatort"})).set_delay(details_delay))
        .mount(tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb_id}/external_ids")))
        .respond_with(ok(json!({"tvdb_id": tvdb_id})))
        .mount(tmdb)
        .await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ok(json!({"data": {"token": "tvdb-token"}})))
        .mount(tvdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{imdb}")))
        .respond_with(ok(json!({"data": [{"series": {"id": tvdb_id}}]})))
        .mount(tvdb)
        .await;
    for (lang, name, delay) in [
        ("deu", "Lucys Geburtstag", list_delay),
        ("eng", "Lucy's Birthday", Duration::ZERO),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/series/{tvdb_id}/episodes/default/{lang}")))
            .respond_with(
                ok(json!({"data": {"episodes": [
                    {"id": 2, "seasonNumber": 1, "number": 2, "aired": "2022-06-25", "name": name}
                ]}, "links": {"next": null}}))
                .set_delay(delay),
            )
            .mount(tvdb)
            .await;
    }
}

/// The add-on over `tmdb` and `tvdb` with the sample film list and one
/// account using the Mediathek; the TMDB key to put back.
async fn episode_setup(
    url: &str,
    pool: &PgPool,
    tmdb: &MockServer,
    tvdb: &MockServer,
) -> (Router, String, Option<String>) {
    let mut state = common::state(url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.mediathek_index.set_for_test(sample_index());
    let app = tivio::app(state, Router::new());
    // Shared test database: no request service another binary or run left
    // (its request entries, and the wait for their status, are no part of
    // these tests).
    sqlx::query("DELETE FROM tivio.request_services")
        .execute(pool)
        .await
        .unwrap();
    delete_mediathek(pool).await;
    db::create_mediathek_source(pool, &KEY, &Actor::Root)
        .await
        .unwrap();
    let central = tivio::integrations::store::tmdb_key(pool, &KEY)
        .await
        .unwrap();
    set_central_tmdb_key(pool, None).await;
    set_tvdb_key(pool, Some("tvdb-key")).await;
    let (_, key) = account(url, pool, None).await;
    (app, key, central)
}

async fn episode_teardown(pool: &PgPool, central: Option<String>) {
    set_tvdb_key(pool, None).await;
    set_central_tmdb_key(pool, central.as_deref()).await;
    delete_mediathek(pool).await;
}

async fn requests_to(server: &MockServer, p: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == p)
        .count()
}

/// The stream list of `page`, asked again until it has a Mediathek stream (at
/// most 40 s: generous, for a loaded machine; it returns as soon as it has
/// one).
async fn poll_for_streams(app: &Router, key: &str, page: &str) -> Vec<Value> {
    let started = Instant::now();
    loop {
        // `503` while the lookup still runs in the background.
        let (status, _, body) = stream_answer(app, key, page).await;
        let list = match status {
            StatusCode::SERVICE_UNAVAILABLE => Vec::new(),
            _ => {
                assert_eq!(status, StatusCode::OK);
                let body: Value = serde_json::from_slice(&body).unwrap();
                body["streams"].as_array().unwrap().clone()
            }
        };
        if !mediathek_streams(&list).is_empty() || started.elapsed() > Duration::from_secs(40) {
            return list;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// TMDB and TVDB are asked at the same time: 0.8 s each still fits the time
/// limit, one after the other they would not.
#[tokio::test]
async fn mediathek_asks_tmdb_and_tvdb_at_once() {
    let Some(url) = common::db_url("mediathek_asks_tmdb_and_tvdb_at_once") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    // Each within the time limit, both together past it.
    let slow = Duration::from_millis(800);
    let (tmdb, tvdb) = slow_tatort("tt7780001", 8801, 9801, slow, slow).await;
    let (app, key, central) = episode_setup(&url, &pool, &tmdb, &tvdb).await;
    let list = stream_list(&app, &key, "series/tt7780001:1:2", None).await;
    episode_teardown(&pool, central).await;
    assert_eq!(sorted_urls(&list), lucys_geburtstag(), "{list:?}");
}

/// Log output of a test.
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Facts slower than the time limit: nothing for this request, but they are
/// fetched to the end and the next one has the stream.
#[tokio::test]
async fn mediathek_finishes_slow_facts_in_the_background() {
    let Some(url) = common::db_url("mediathek_finishes_slow_facts_in_the_background") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    // Well past the Mediathek's budget (1.5 s), within TMDB's request limit
    // (5 s).
    let slow = Duration::from_secs(4);
    let (tmdb, tvdb) = slow_tatort("tt7780002", 8802, 9802, slow, slow).await;
    let (app, key, central) = episode_setup(&url, &pool, &tmdb, &tvdb).await;

    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("tivio=debug")
        .with_ansi(false)
        .with_writer({
            let captured = captured.clone();
            move || captured.clone()
        })
        .finish();
    let log = tracing::subscriber::set_default(subscriber);
    // See `nothing_secret_in_error_text` in `tvdb.rs`.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    tracing::callsite::rebuild_interest_cache();

    let started = Instant::now();
    let first = cut_off_list(&app, &key, "series/tt7780002:1:2").await;
    let took = started.elapsed();
    drop(log);

    let later = poll_for_streams(&app, &key, "series/tt7780002:1:2").await;
    episode_teardown(&pool, central).await;

    assert!(mediathek_streams(&first).is_empty(), "{first:?}");
    // Cut off by the budget (1.5 s), with more than twice that as headroom,
    // and still well before the facts (4 s).
    assert!(took < Duration::from_millis(3200), "{took:?}");
    assert_eq!(sorted_urls(&later), lucys_geburtstag(), "{later:?}");
    let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let line = logged
        .lines()
        .find(|l| l.contains("Zeitlimit"))
        .unwrap_or_else(|| panic!("{logged}"));
    assert!(
        line.contains("DEBUG") && line.contains("tt7780002:1:2"),
        "{line}"
    );
    assert!(
        !line.contains("tmdb-key") && !line.contains("http"),
        "{line}"
    );
}

/// Facts past the time limit and nothing else to show: `503` with
/// `Retry-After` (the app asks again), by numbers and by TVDB id; once the
/// background fetch is done, the streams.
#[tokio::test]
async fn slow_lookup_answers_retry_later_then_streams() {
    let Some(url) = common::db_url("slow_lookup_answers_retry_later_then_streams") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let slow = Duration::from_secs(3);
    let (tmdb, tvdb) = (MockServer::start().await, MockServer::start().await);
    for (n, imdb) in [(4, "tt7780004"), (6, "tt7780006")] {
        mount_slow_tatort((&tmdb, &tvdb), imdb, (8800 + n, 9800 + n), (slow, slow)).await;
    }
    let (app, key, central) = episode_setup(&url, &pool, &tmdb, &tvdb).await;
    let mut seen = Vec::new();
    for page in ["series/tt7780004:1:2", "series/tt7780006:tvdb:2"] {
        let first = stream_answer(&app, &key, page).await;
        let later = poll_for_streams(&app, &key, page).await;
        seen.push((page, first, later));
    }
    episode_teardown(&pool, central).await;
    for (page, (status, retry, body), later) in seen {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{page}: {body:?}");
        assert_eq!(retry.as_deref(), Some("5"), "{page}");
        assert!(body.is_empty(), "{page}: {body:?}");
        assert_eq!(sorted_urls(&later), lucys_geburtstag(), "{page}: {later:?}");
    }
}

/// Every source answered in time and nobody has the episode: an empty list
/// (`200`), not "try again".
#[tokio::test]
async fn nothing_found_in_time_is_an_empty_list() {
    let Some(url) = common::db_url("nothing_found_in_time_is_an_empty_list") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let (tmdb, tvdb) = slow_tatort("tt7780005", 8805, 9805, Duration::ZERO, Duration::ZERO).await;
    let (app, key, central) = episode_setup(&url, &pool, &tmdb, &tvdb).await;
    // Found first (on a loaded machine the cold first lookup may be cut off
    // and asked again); the series' facts are then cached, so the episode
    // nobody has is answered in time.
    let found = poll_for_streams(&app, &key, "series/tt7780005:1:2").await;
    let (status, retry, body) = stream_answer(&app, &key, "series/tt7780005:1:9").await;
    episode_teardown(&pool, central).await;
    assert_eq!(sorted_urls(&found), lucys_geburtstag(), "{found:?}");
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(retry, None);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body, json!({"streams": []}));
}

/// Two requests for one series at once: one background fetch, not two.
#[tokio::test]
async fn mediathek_fetches_a_series_in_the_background_once() {
    let Some(url) = common::db_url("mediathek_fetches_a_series_in_the_background_once") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let slow = Duration::from_secs(3);
    let (tmdb, tvdb) = slow_tatort("tt7780003", 8803, 9803, slow, slow).await;
    let (app, key, central) = episode_setup(&url, &pool, &tmdb, &tvdb).await;

    let page = "series/tt7780003:1:2";
    let (one, two) = tokio::join!(
        cut_off_list(&app, &key, page),
        cut_off_list(&app, &key, page)
    );
    // The background fetch asks as it starts.
    let started = Instant::now();
    while requests_to(&tmdb, "/3/tv/8803").await < 3 && started.elapsed() < Duration::from_secs(20)
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Time for a second one to show up, well before the first one ends.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let details = requests_to(&tmdb, "/3/tv/8803").await;
    let after = poll_for_streams(&app, &key, page).await;
    let lists = requests_to(&tvdb, "/series/9803/episodes/default/deu").await;
    episode_teardown(&pool, central).await;

    assert!(mediathek_streams(&one).is_empty(), "{one:?}");
    assert!(mediathek_streams(&two).is_empty(), "{two:?}");
    // One per request (cut off), one in the background.
    assert_eq!(details, 3);
    assert_eq!(lists, 1);
    assert_eq!(sorted_urls(&after), lucys_geburtstag(), "{after:?}");
}

/// Only so many series are fetched in the background at once: a further one is
/// left to a later request, when a place is free again.
#[tokio::test]
async fn mediathek_caps_the_background_fetches() {
    let Some(url) = common::db_url("mediathek_caps_the_background_fetches") else {
        return;
    };
    let _turn = LOCK.lock().await;
    let pool = common::pool(&url).await;
    let (tmdb, tvdb) = (MockServer::start().await, MockServer::start().await);
    // All wait for TMDB, which has only four slots for the requests of
    // lookups: the background fetches must leave them free.
    for n in 1..=5 {
        let slow = Duration::from_secs(if n < 5 { 4 } else { 3 });
        mount_slow_tatort(
            (&tmdb, &tvdb),
            &format!("tt779000{n}"),
            (8810 + n, 9810 + n),
            (slow, Duration::ZERO),
        )
        .await;
    }
    let (app, key, central) = episode_setup(&url, &pool, &tmdb, &tvdb).await;

    let page = |n: u32| format!("series/tt779000{n}:1:2");
    let pages = [page(1), page(2), page(3), page(4)];
    tokio::join!(
        cut_off_list(&app, &key, &pages[0]),
        cut_off_list(&app, &key, &pages[1]),
        cut_off_list(&app, &key, &pages[2]),
        cut_off_list(&app, &key, &pages[3]),
    );
    let fifth = cut_off_list(&app, &key, &page(5)).await;
    // A background fetch asks as it starts.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = requests_to(&tmdb, "/3/tv/8815").await;
    // The first four end, and the fifth gets a place.
    let later = poll_for_streams(&app, &key, &page(5)).await;
    episode_teardown(&pool, central).await;

    assert!(mediathek_streams(&fifth).is_empty(), "{fifth:?}");
    // The request got a slot (none is held by the four in the background);
    // no background fetch for it.
    assert_eq!(asked, 1);
    assert_eq!(sorted_urls(&later), lucys_geburtstag(), "{later:?}");
}
