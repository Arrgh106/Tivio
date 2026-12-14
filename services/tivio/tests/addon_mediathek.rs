//! The Mediathek as a stream source of the add-on: matched by TMDB, its
//! streams after the other sources, labelled with channel, quality and geo
//! restriction, dropped for a device outside the allowed countries.
//!
//! There is one Mediathek source per database, and `sources_db.rs` deletes
//! it: every test that needs it runs inside [`mediathek_streams_in_the_addon`].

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

fn jellyfin_fixture(name: &str) -> String {
    let p = format!(
        "{}/tests/fixtures/jellyfin/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    // The Matrix of the fixtures becomes 8 Mile.
    std::fs::read_to_string(p)
        .unwrap()
        .replace("tt0133093", EIGHT_MILE)
        .replace(
            "\"Tmdb\": \"603\"",
            &format!("\"Tmdb\": \"{EIGHT_MILE_TMDB}\""),
        )
}

/// A Jellyfin server that knows 8 Mile in two versions for `token`.
async fn jellyfin_server(token: &str) -> MockServer {
    let server = MockServer::start().await;
    let json = |name: &str| serde_json::from_str::<Value>(&jellyfin_fixture(name)).unwrap();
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
    server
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
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(format!("/addon/{key}/stream/movie/{id}.json"));
    if let Some(d) = device {
        req = req.header("x-forwarded-for", format!("{d}, 172.17.0.1"));
    }
    let mut req = req.body(Body::empty()).unwrap();
    if device.is_some() {
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["streams"].as_array().unwrap().clone()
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

    // A device in France: the DACH-only stream is left out.
    let list = streams(&app, &both, Some(FRENCH_DEVICE)).await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(mediathek_streams(&list).is_empty(), "{list:?}");
    // The Mediathek alone, blocked: nothing playable, so the request entry.
    let list = streams(&app, &alone, Some(FRENCH_DEVICE)).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert!(is_request_entry(&list[0]), "{list:?}");

    // A country the database does not know: kept (the label names the limit).
    let list = streams(&app, &both, Some("8.8.8.8")).await;
    assert_eq!(mediathek_streams(&list).len(), 1, "{list:?}");

    // A device at home is in the server's country (`DE` without a setting).
    let server = tivio::locale::country(&state).await;
    let at_home = GeoScope::Only(vec!["DE".into(), "AT".into(), "CH".into()]).allows(&server);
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

    // Without any TMDB key the Mediathek gives nothing (and no TMDB call).
    let (user, _) = common::create_user(&url).await;
    assign_mediathek(&pool, user).await;
    let key = addon_key(&pool, profile(user)).await;
    let before = tmdb.received_requests().await.unwrap().len();
    assert!(streams(&app, &key, None).await.is_empty());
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
