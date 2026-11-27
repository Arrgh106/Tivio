//! Stremio add-on endpoints (`/addon/{key}/…`).

mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType, UserId};
use tivio::redact::redact_url;
use tower::ServiceExt;
use wiremock::matchers::{header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
const INSTANCE: db::Instance = db::Instance {
    key: &KEY,
    public_url: PUBLIC_URL,
};

fn actor(user_id: UserId) -> Actor {
    Actor {
        user_id,
        is_admin: false,
    }
}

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

/// Movie detail of ratingKey 501 with the two versions in reversed order
/// (1080p first, then 2160p).
fn reversed_detail() -> Value {
    let mut d = fixture("movie_detail.json");
    d["MediaContainer"]["Metadata"][0]["Media"]
        .as_array_mut()
        .unwrap()
        .reverse();
    d
}

fn plex_api(p: &str, token: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(p.to_string()))
        .and(header_is("x-plex-token", token))
}

/// A Plex server that knows "The Matrix" (tt0133093 / tmdb 603) as ratingKey
/// 501 for `token`; `delay` slows down every answer.
async fn mount_plex(server: &MockServer, token: &str, detail: Value, delay: Duration) {
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v).set_delay(delay);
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
        .respond_with(ok(detail))
        .mount(server)
        .await;
}

async fn setup(test: &str) -> Option<(String, PgPool, Router)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let state = common::state(&url, "http://127.0.0.1:9").await;
    Some((url, pool, tivio::app(state, Router::new())))
}

async fn plex_source(pool: &PgPool, owner: UserId, name: &str, server: &MockServer) -> Source {
    db::create_source(
        pool,
        &KEY,
        &actor(owner),
        owner,
        NewSource {
            kind: SourceType::Plex,
            name: name.to_owned(),
            internal_url: Some(server.uri()),
            public_url: format!("https://{name}.example"),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
}

async fn assign(
    pool: &PgPool,
    source: &Source,
    p: ProfileRef,
    token: Option<&str>,
    sort_order: i32,
) {
    let cred = token.map(|t| {
        AccessCredential::Plex {
            token: t.to_owned(),
        }
        .to_json()
    });
    db::assign(
        pool,
        INSTANCE,
        &actor(source.owner_user_id),
        source.id,
        p,
        cred.as_deref(),
        sort_order,
    )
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

async fn request(app: &Router, method: Method, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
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

async fn get_json(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Value) {
    let (s, h, b) = request(app, Method::GET, uri).await;
    (s, h, serde_json::from_slice(&b).unwrap())
}

async fn streams(app: &Router, key: &str, kind: &str, id: &str) -> Vec<Value> {
    let (status, headers, body) =
        get_json(app, &format!("/addon/{key}/stream/{kind}/{id}.json")).await;
    assert_eq!(status, StatusCode::OK);
    assert_addon_headers(&headers);
    body["streams"].as_array().unwrap().clone()
}

fn assert_addon_headers(h: &HeaderMap) {
    assert_eq!(h[header::CACHE_CONTROL], "no-store");
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
}

fn urls(streams: &[Value]) -> Vec<String> {
    streams
        .iter()
        .map(|s| s["url"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn manifest_for_any_key() {
    let app = tivio::app(common::lazy_state("http://127.0.0.1:9"), Router::new());
    let (status, headers, body) = get_json(&app, "/addon/unknown-key/manifest.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_addon_headers(&headers);
    assert_eq!(body["id"], "org.tivio.sources");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["name"], "Tivio");
    assert!(body["description"].as_str().is_some_and(|d| !d.is_empty()));
    assert_eq!(body["resources"], json!(["stream"]));
    assert_eq!(body["types"], json!(["movie", "series"]));
    assert_eq!(body["idPrefixes"], json!(["tt", "tmdb:"]));
    assert_eq!(body["catalogs"], json!([]));
}

#[tokio::test]
async fn options_preflight_has_cors() {
    let app = tivio::app(common::lazy_state("http://127.0.0.1:9"), Router::new());
    for uri in [
        "/addon/k/manifest.json",
        "/addon/k/stream/movie/tt0133093.json",
    ] {
        let (status, headers, _) = request(&app, Method::OPTIONS, uri).await;
        assert!(status.is_success(), "{status}");
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert!(headers.contains_key(header::ACCESS_CONTROL_ALLOW_METHODS));
    }
}

#[tokio::test]
async fn unknown_key_empty_streams() {
    let Some((_, _, app)) = setup("unknown_key_empty_streams").await else {
        return;
    };
    assert!(
        streams(&app, "no-such-key", "movie", "tt0133093")
            .await
            .is_empty()
    );
}

/// Sources of non-admins must not reach private addresses (R33): with the
/// production default the stream lookup sends nothing to a loopback server;
/// once the owner is an admin the same source works.
#[tokio::test]
async fn private_source_of_non_admin_is_not_queried() {
    let Some(url) = common::db_url("private_source_of_non_admin_is_not_queried") else {
        return;
    };
    let pool = common::pool(&url).await;
    let mut config = common::config(&url, "http://127.0.0.1:9");
    config.allow_private_sources = false;
    let app = tivio::app(
        tivio::AppState::new(config, common::pool(&url).await),
        Router::new(),
    );
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOK-A",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "privat", &server).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, Some("TOK-A"), 0).await;
    let key = addon_key(&pool, p).await;

    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "a blocked source reached the server"
    );

    sqlx::query("INSERT INTO tivio.instance_admins (user_id) VALUES ($1)")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(streams(&app, &key, "movie", "tt0133093").await.len(), 2);
}

#[tokio::test]
async fn stream_object_shape() {
    let Some((url, pool, app)) = setup("stream_object_shape").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOK-A",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "keller", &server).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, Some("TOK-A"), 0).await;
    let key = addon_key(&pool, p).await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2);
    let first = &list[0];
    assert_eq!(first["name"], "Tivio");
    assert_eq!(first["title"], "keller · 2160p DV · DE, EN");
    assert!(
        first["url"]
            .as_str()
            .unwrap()
            .starts_with("https://keller.example/library/parts/2001/")
    );
    assert_eq!(first["behaviorHints"]["notWebReady"], true);
    assert_eq!(
        first["behaviorHints"]["bingeGroup"],
        format!("tivio-{}", s.id)
    );
    assert_eq!(first["behaviorHints"]["filename"], "Wanted.2160p.mkv");
    assert_eq!(first["behaviorHints"]["videoSize"], 52428800000u64);

    // the same title by TMDB id
    assert_eq!(streams(&app, &key, "movie", "tmdb:603").await.len(), 2);
}

#[tokio::test]
async fn malformed_ids_and_wrong_types_give_empty_lists() {
    let Some((url, pool, app)) = setup("malformed_ids_and_wrong_types_give_empty_lists").await
    else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOK-M",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "malformed", &server).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, Some("TOK-M"), 0).await;
    let key = addon_key(&pool, p).await;
    assert_eq!(streams(&app, &key, "movie", "tt0133093").await.len(), 2);

    for (kind, id) in [
        ("series", "tt0133093"),
        ("movie", "tt0133093:1:2"),
        ("movie", "abc"),
        ("movie", "tt"),
        ("movie", "tmdb:"),
        ("movie", "tmdb:x"),
        ("series", "tt0903747:1"),
        ("series", "tt0903747:a:2"),
        ("channel", "tt0133093"),
    ] {
        assert!(
            streams(&app, &key, kind, id).await.is_empty(),
            "{kind}/{id}"
        );
    }
    // without the .json suffix
    let (status, headers, body) =
        get_json(&app, &format!("/addon/{key}/stream/movie/tt0133093")).await;
    assert_eq!(status, StatusCode::OK);
    assert_addon_headers(&headers);
    assert_eq!(body, json!({"streams": []}));
}

#[tokio::test]
async fn deleted_profile_empty_streams() {
    let Some((url, pool, app)) = setup("deleted_profile_empty_streams").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let p = profile(a, 2);
    sqlx::query(
        "INSERT INTO public.profiles (user_id, profile_index, name) VALUES ($1, $2, 'Kind')",
    )
    .bind(a)
    .bind(2i32)
    .execute(&pool)
    .await
    .unwrap();
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOK-D",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "deleted", &server).await;
    assign(&pool, &s, p, Some("TOK-D"), 0).await;
    let key = addon_key(&pool, p).await;
    assert_eq!(streams(&app, &key, "movie", "tt0133093").await.len(), 2);

    sqlx::query("DELETE FROM public.profiles WHERE user_id = $1 AND profile_index = 2")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
}

#[tokio::test]
async fn banned_account_empty_streams() {
    let Some((url, pool, app)) = setup("banned_account_empty_streams").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOK-B",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "banned", &server).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, Some("TOK-B"), 0).await;
    let key = addon_key(&pool, p).await;
    assert_eq!(streams(&app, &key, "movie", "tt0133093").await.len(), 2);

    common::ban_user(&url, a).await;
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
}

#[tokio::test]
async fn disabled_account_empty_streams() {
    let Some((url, pool, app)) = setup("disabled_account_empty_streams").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOK-X",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "disabled", &server).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, Some("TOK-X"), 0).await;
    let key = addon_key(&pool, p).await;
    assert_eq!(streams(&app, &key, "movie", "tt0133093").await.len(), 2);

    sqlx::query("INSERT INTO tivio.accounts_meta (user_id, disabled_at) VALUES ($1, now())")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
}

#[tokio::test]
async fn source_without_credential_is_skipped() {
    let Some((url, pool, app)) = setup("source_without_credential_is_skipped").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let with = MockServer::start().await;
    mount_plex(&with, "TOK-W", fixture("movie_detail.json"), Duration::ZERO).await;
    let without = MockServer::start().await;
    let s_with = plex_source(&pool, a, "mit", &with).await;
    let s_without = plex_source(&pool, a, "ohne", &without).await;
    let p = profile(a, 1);
    assign(&pool, &s_without, p, None, 0).await;
    assign(&pool, &s_with, p, Some("TOK-W"), 1).await;
    let key = addon_key(&pool, p).await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2);
    assert!(
        urls(&list)
            .iter()
            .all(|u| u.starts_with("https://mit.example/"))
    );
    assert!(without.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn slow_source_does_not_block() {
    let Some((url, pool, app)) = setup("slow_source_does_not_block").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let slow = MockServer::start().await;
    mount_plex(
        &slow,
        "TOK-S",
        fixture("movie_detail.json"),
        Duration::from_secs(10),
    )
    .await;
    let fast = MockServer::start().await;
    mount_plex(&fast, "TOK-F", fixture("movie_detail.json"), Duration::ZERO).await;
    let s_slow = plex_source(&pool, a, "langsam", &slow).await;
    let s_fast = plex_source(&pool, a, "schnell", &fast).await;
    let p = profile(a, 1);
    assign(&pool, &s_slow, p, Some("TOK-S"), 0).await;
    assign(&pool, &s_fast, p, Some("TOK-F"), 1).await;
    let key = addon_key(&pool, p).await;

    let started = Instant::now();
    let list = streams(&app, &key, "movie", "tt0133093").await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(3600), "{elapsed:?}");
    // the slow source was asked and waited for up to the 3 s cap
    assert!(elapsed >= Duration::from_millis(2900), "{elapsed:?}");
    assert!(!slow.received_requests().await.unwrap().is_empty());
    assert_eq!(list.len(), 2);
    assert!(
        urls(&list)
            .iter()
            .all(|u| u.starts_with("https://schnell.example/"))
    );
}

#[tokio::test]
async fn streams_sorted_by_assignment_then_quality() {
    let Some((url, pool, app)) = setup("streams_sorted_by_assignment_then_quality").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    // "a-zweit" sorts first by name but second by assignment order.
    let second = MockServer::start().await;
    mount_plex(
        &second,
        "TOK-2",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let first = MockServer::start().await;
    mount_plex(&first, "TOK-1", reversed_detail(), Duration::ZERO).await;
    let s_second = plex_source(&pool, a, "a-zweit", &second).await;
    let s_first = plex_source(&pool, a, "b-erst", &first).await;
    let p = profile(a, 1);
    assign(&pool, &s_second, p, Some("TOK-2"), 5).await;
    assign(&pool, &s_first, p, Some("TOK-1"), 1).await;
    let key = addon_key(&pool, p).await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    let titles: Vec<&str> = list.iter().map(|s| s["title"].as_str().unwrap()).collect();
    assert_eq!(
        titles,
        vec![
            "b-erst · 2160p DV · DE, EN",
            "b-erst · 1080p · EN",
            "a-zweit · 2160p DV · DE, EN",
            "a-zweit · 1080p · EN",
        ]
    );
}

#[tokio::test]
async fn other_profile_credentials_never_returned() {
    let Some((url, pool, app)) = setup("other_profile_credentials_never_returned").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(
        &server,
        "TOKEN-ONE",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    mount_plex(
        &server,
        "TOKEN-TWO",
        fixture("movie_detail.json"),
        Duration::ZERO,
    )
    .await;
    let s = plex_source(&pool, a, "geteilt", &server).await;
    let (p1, p2) = (profile(a, 1), profile(a, 2));
    assign(&pool, &s, p1, Some("TOKEN-ONE"), 0).await;
    assign(&pool, &s, p2, Some("TOKEN-TWO"), 0).await;
    let key2 = addon_key(&pool, p2).await;

    let (status, _, body) = request(
        &app,
        Method::GET,
        &format!("/addon/{key2}/stream/movie/tt0133093.json"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("TOKEN-TWO"));
    assert!(!text.contains("TOKEN-ONE"));
}

#[test]
fn redact_examples() {
    let r = redact_url("https://x/Videos/1/stream?static=true&api_key=abc");
    assert!(!r.contains("abc"), "{r}");
    assert_eq!(
        redact_url("http://p/movie/u/pw/5.mkv"),
        "http://p/movie/***/***/5.mkv"
    );
    for q in ["token=geheim", "password=geheim", "X-Plex-Token=geheim"] {
        let r = redact_url(&format!("https://x/a?{q}&b=1"));
        assert!(!r.contains("geheim"), "{r}");
        assert!(r.ends_with("&b=1"), "{r}");
    }
}
