//! Stremio add-on endpoints (`/addon/{key}/…`).

mod common;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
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

fn actor(user_id: UserId) -> Actor {
    Actor::User(user_id)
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
    mount_plex_index(server, token, delay).await;
    mount_plex_detail(server, token, detail, delay).await;
}

/// The three answers the library index of `token` is built from (sections,
/// movies, shows), each `delay` late.
async fn mount_plex_index(server: &MockServer, token: &str, delay: Duration) {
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
}

/// The detail of ratingKey 501, `delay` late.
async fn mount_plex_detail(server: &MockServer, token: &str, detail: Value, delay: Duration) {
    plex_api("/library/metadata/501", token)
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(detail)
                .set_delay(delay),
        )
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
    plex_source_at(pool, owner, name, server.uri()).await
}

/// [`plex_source`] at `url`.
async fn plex_source_at(pool: &PgPool, owner: UserId, name: &str, url: String) -> Source {
    db::create_source(
        pool,
        &KEY,
        &actor(owner),
        Some(owner),
        NewSource {
            kind: SourceType::Plex,
            name: name.to_owned(),
            internal_url: Some(url),
            home_url: None,
            public_url: format!("https://{name}.example"),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
}

/// Gives profile `p` (of the source's owner) its own access with `token`,
/// at position `sort_order`.
async fn assign(pool: &PgPool, source: &Source, p: ProfileRef, token: &str, sort_order: i32) {
    let owner = owner_of(source);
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
    sqlx::query(
        "UPDATE tivio.profile_sources SET sort_order = $4
          WHERE source_id = $1 AND user_id = $2 AND profile_index = $3",
    )
    .bind(source.id)
    .bind(p.user_id)
    .bind(p.profile_index)
    .bind(sort_order)
    .execute(pool)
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

/// The stream list of `id` is `503` with `Retry-After: 5` and no body: some
/// source gave no answer in time and none had anything.
async fn assert_retry_later(app: &Router, key: &str, kind: &str, id: &str) {
    let (status, headers, body) = request(
        app,
        Method::GET,
        &format!("/addon/{key}/stream/{kind}/{id}.json"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body:?}");
    assert_eq!(headers[header::RETRY_AFTER], "5");
    assert_addon_headers(&headers);
    assert!(body.is_empty(), "{body:?}");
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
    assert_eq!(body["types"], json!(["movie", "series"]));
    assert_eq!(body["catalogs"], json!([]));
}

/// Streams also by `tvdb:` ids (the fixed episode ids); `meta` only while
/// Root's switch is on (default off; here the database cannot be read, so
/// it counts as off). The same for every key, with or without TVDB.
#[tokio::test]
async fn manifest_lists_meta_for_series() {
    let app = tivio::app(common::lazy_state("http://127.0.0.1:9"), Router::new());
    let (status, _, body) = get_json(&app, "/addon/unknown-key/manifest.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["resources"], json!(["stream"]));
    assert_eq!(body["idPrefixes"], json!(["tt", "tmdb:", "tvdb:"]));
    assert!(body["types"].as_array().unwrap().contains(&json!("series")));
}

#[tokio::test]
async fn options_preflight_has_cors() {
    let app = tivio::app(common::lazy_state("http://127.0.0.1:9"), Router::new());
    for uri in [
        "/addon/k/manifest.json",
        "/addon/k/stream/movie/tt0133093.json",
        "/addon/k/meta/series/tt0118480.json",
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

/// Sources of accounts must not reach private addresses (R33): with the
/// production default the stream lookup sends nothing to a loopback server;
/// a source of Root on the same server works.
#[tokio::test]
async fn private_source_of_account_is_not_queried() {
    let Some(url) = common::db_url("private_source_of_account_is_not_queried") else {
        return;
    };
    let pool = common::pool(&url).await;
    let mut config = common::config(&url, "http://127.0.0.1:9");
    config.allow_private_sources = false;
    let app = tivio::app(
        common::set_up(tivio::AppState::new(config, common::pool(&url).await)),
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
    assign(&pool, &s, p, "TOK-A", 0).await;
    let key = addon_key(&pool, p).await;

    // The blocked source gives no answer: an empty list, no `503` (the
    // blocked address stays blocked, a retry would not help).
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "a blocked source reached the server"
    );

    // The same server as a source of Root, granted to the account.
    let root_source = db::create_source(
        &pool,
        &KEY,
        &Actor::Root,
        None,
        NewSource {
            kind: SourceType::Plex,
            name: "root".to_owned(),
            internal_url: Some(server.uri()),
            home_url: None,
            public_url: "https://root.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let access = plex_access(&pool, &root_source, "gast", "TOK-A").await;
    db::grant_access(&pool, &Actor::Root, access, a)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(a), p, access)
        .await
        .unwrap();
    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(
        list.iter()
            .all(|s| s["title"].as_str().unwrap().starts_with("root · ")),
        "{list:?}"
    );
}

/// Without an internal address the server queries a Root source over its
/// home network address (not the public one); the devices of a public
/// account still get public stream URLs.
#[tokio::test]
async fn root_source_without_internal_url_is_queried_at_home_url() {
    let Some((url, pool, app)) =
        setup("root_source_without_internal_url_is_queried_at_home_url").await
    else {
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
    let source = db::create_source(
        &pool,
        &KEY,
        &Actor::Root,
        None,
        NewSource {
            kind: SourceType::Plex,
            name: "heim".to_owned(),
            internal_url: None,
            home_url: Some(server.uri()),
            // Unresolvable: a query here would fail and give no streams.
            public_url: "https://heim.invalid".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let access = plex_access(&pool, &source, "gast", "TOK-A").await;
    db::grant_access(&pool, &Actor::Root, access, a)
        .await
        .unwrap();
    let p = profile(a, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(a), p, access)
        .await
        .unwrap();
    let key = addon_key(&pool, p).await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(!server.received_requests().await.unwrap().is_empty());
    for url in urls(&list) {
        assert!(url.starts_with("https://heim.invalid/"), "{url}");
    }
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
    assign(&pool, &s, p, "TOK-A", 0).await;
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
    assign(&pool, &s, p, "TOK-M", 0).await;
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
    assign(&pool, &s, p, "TOK-D", 0).await;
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
    assign(&pool, &s, p, "TOK-B", 0).await;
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
    assign(&pool, &s, p, "TOK-X", 0).await;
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
async fn slow_source_does_not_block() {
    let Some((url, pool, app)) = setup("slow_source_does_not_block").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    // The index is quick, the title itself is slow: the 3 s cap applies.
    let slow = MockServer::start().await;
    mount_plex_index(&slow, "TOK-S", Duration::ZERO).await;
    mount_plex_detail(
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
    assign(&pool, &s_slow, p, "TOK-S", 0).await;
    assign(&pool, &s_fast, p, "TOK-F", 1).await;
    let key = addon_key(&pool, p).await;
    // An unknown title builds both indexes without asking for a detail.
    assert!(streams(&app, &key, "movie", "tt0000001").await.is_empty());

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

/// The only source is too slow and nothing else answers: `503` with
/// `Retry-After` (not an empty list the app would take for "nothing"); once
/// it answers in time, its streams.
#[tokio::test]
async fn slow_only_source_answers_retry_later() {
    let Some((url, pool, app)) = setup("slow_only_source_answers_retry_later").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let slow = MockServer::start().await;
    mount_plex_index(&slow, "TOK-L", Duration::ZERO).await;
    plex_api("/library/metadata/501", "TOK-L")
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture("movie_detail.json"))
                .set_delay(Duration::from_secs(10)),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&slow)
        .await;
    mount_plex_detail(&slow, "TOK-L", fixture("movie_detail.json"), Duration::ZERO).await;
    let source = plex_source(&pool, a, "langsam", &slow).await;
    let p = profile(a, 1);
    assign(&pool, &source, p, "TOK-L", 0).await;
    let key = addon_key(&pool, p).await;
    // Builds the index; every source answered, nobody has it: a real "nothing".
    assert!(streams(&app, &key, "movie", "tt0000001").await.is_empty());

    assert_retry_later(&app, &key, "movie", "tt0133093").await;
    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2, "{list:?}");
}

/// A source that is offline (nothing listens on its port) answers with an
/// error before its time limit: an empty list (`200`), never `503` (a retry
/// would not help).
#[tokio::test]
async fn offline_source_answers_an_empty_list_quickly() {
    let Some((url, pool, app)) = setup("offline_source_answers_an_empty_list_quickly").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    // A port nothing listens on any more.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let source = plex_source_at(&pool, a, "offline", format!("http://127.0.0.1:{port}")).await;
    let p = profile(a, 1);
    assign(&pool, &source, p, "TOK-O", 0).await;
    let key = addon_key(&pool, p).await;
    for _ in 0..2 {
        let started = Instant::now();
        assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
        let elapsed = started.elapsed();
        // Before the 3 s time limit (a refused connection takes about 2 s
        // on Windows, none on Linux): an answer, not a cut-off.
        assert!(elapsed < Duration::from_millis(2800), "{elapsed:?}");
    }
}

/// An access sealed under another server secret cannot be opened: that
/// stays so, so the empty list (`200`), no `503`.
#[tokio::test]
async fn unreadable_access_answers_an_empty_list() {
    let Some((url, pool, app)) = setup("unreadable_access_answers_an_empty_list").await else {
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
    let source = plex_source(&pool, a, "fremdschluessel", &server).await;
    let p = profile(a, 1);
    let owner = owner_of(&source);
    let access = db::create_access(
        &pool,
        &[9u8; 32],
        &owner,
        source.id,
        "Profil 1",
        &AccessCredential::Plex {
            token: "TOK-X".to_owned(),
        },
    )
    .await
    .unwrap();
    db::grant_access(&pool, &owner, access, p.user_id)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &owner, p, access)
        .await
        .unwrap();
    let key = addon_key(&pool, p).await;
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// The database cannot be read (for a moment): `503` with `Retry-After`,
/// not an empty list. An invalid id still gets the empty list.
#[tokio::test]
async fn unreadable_database_answers_retry_later() {
    let db = "postgres://nobody:nothing@127.0.0.1:9/none";
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy(db)
        .unwrap();
    let state = common::set_up(tivio::AppState::new(
        common::config(db, "http://127.0.0.1:9"),
        pool,
    ));
    let app = tivio::app(state, Router::new());
    assert_retry_later(&app, "some-key", "movie", "tt0133093").await;
    let (status, _, body) = get_json(&app, "/addon/some-key/stream/movie/nonsense.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"streams": []}));
}

/// Right after a start or a new assignment the index may still be building;
/// the first request then waits for it instead of giving up after 3 s.
#[tokio::test]
async fn cold_index_is_awaited() {
    let Some((url, pool, app)) = setup("cold_index_is_awaited").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    // three index answers of 1.5 s each: 4.5 s in all
    mount_plex_index(&server, "TOK", Duration::from_millis(1500)).await;
    mount_plex_detail(&server, "TOK", fixture("movie_detail.json"), Duration::ZERO).await;
    let source = plex_source(&pool, a, "kalt", &server).await;
    let p = profile(a, 1);
    assign(&pool, &source, p, "TOK", 0).await;
    let key = addon_key(&pool, p).await;

    let started = Instant::now();
    let list = streams(&app, &key, "movie", "tt0133093").await;
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(4400), "{elapsed:?}");
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(
        urls(&list)
            .iter()
            .all(|u| u.starts_with("https://kalt.example/"))
    );
    // now warm: the next request is quick
    let started = Instant::now();
    assert_eq!(streams(&app, &key, "movie", "tt0133093").await.len(), 2);
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// A source whose first index build just failed keeps the 3 s cap: an
/// unreachable server must not slow every request down to 10 s.
#[tokio::test]
async fn failing_index_keeps_short_timeout() {
    let Some((url, pool, app)) = setup("failing_index_keeps_short_timeout").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    plex_api("/library/sections", "TOK")
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    mount_plex_index(&server, "TOK", Duration::from_secs(10)).await;
    let source = plex_source(&pool, a, "kaputt", &server).await;
    let p = profile(a, 1);
    assign(&pool, &source, p, "TOK", 0).await;
    let key = addon_key(&pool, p).await;

    // First build fails at once; then the source is known to be down: an
    // empty list each time, no `503` (a retry would not help).
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
    let started = Instant::now();
    assert!(streams(&app, &key, "movie", "tt0133093").await.is_empty());
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(2900), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(3600), "{elapsed:?}");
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
    assign(&pool, &s_second, p, "TOK-2", 5).await;
    assign(&pool, &s_first, p, "TOK-1", 1).await;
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
    assign(&pool, &s, p1, "TOKEN-ONE", 0).await;
    assign(&pool, &s, p2, "TOKEN-TWO", 0).await;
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

/// The actor owning `source`: its account, or Root.
fn owner_of(source: &Source) -> Actor {
    match source.owner_user_id {
        Some(user) => actor(user),
        None => Actor::Root,
    }
}

async fn plex_access(pool: &PgPool, source: &Source, label: &str, token: &str) -> uuid::Uuid {
    db::create_access(
        pool,
        &KEY,
        &owner_of(source),
        source.id,
        label,
        &AccessCredential::Plex {
            token: token.to_owned(),
        },
    )
    .await
    .unwrap()
}

const MATRIX: &str = "tt0133093";

/// Asserts that `list` is exactly the two versions of The Matrix served by
/// source `name` (title and public address) with `token` (stream URL), and
/// no other token.
fn assert_served(list: &[Value], name: &str, token: &str, forbidden: &[&str]) {
    assert_eq!(list.len(), 2, "streams: {list:?}");
    for s in list {
        let title = s["title"].as_str().unwrap();
        let url = s["url"].as_str().unwrap();
        assert!(title.starts_with(&format!("{name} · ")), "title {title}");
        assert!(
            url.starts_with(&format!("https://{name}.example/")),
            "{url}"
        );
        assert!(url.contains(&format!("X-Plex-Token={token}")), "{url}");
        for f in forbidden {
            assert!(!url.contains(f), "{url} leaks {f}");
        }
    }
}

/// An accepted source `name` of `owner` with one access (`token`) granted to
/// `other` and assigned to `other`'s profile 1.
struct Shared {
    source: Source,
    access: uuid::Uuid,
    key: String,
}

async fn granted_to_other(
    pool: &PgPool,
    people: (UserId, UserId, UserId),
    name: &str,
    token: &str,
    server: &MockServer,
) -> Shared {
    let (owner, other, _) = people;
    let source = plex_source(pool, owner, name, server).await;
    let access = plex_access(pool, &source, "zugang-fremd", token).await;
    db::submit_source(pool, PUBLIC_URL, &actor(owner), source.id)
        .await
        .unwrap();
    db::accept_source(pool, PUBLIC_URL, &Actor::Root, source.id)
        .await
        .unwrap();
    db::grant_access(pool, &Actor::Root, access, other)
        .await
        .unwrap();
    let px = profile(other, 1);
    db::assign_profile(pool, PUBLIC_URL, &Actor::Root, px, access)
        .await
        .unwrap();
    let key = addon_key(pool, px).await;
    Shared {
        source,
        access,
        key,
    }
}

async fn three_users(url: &str) -> (UserId, UserId, UserId) {
    let (owner, _) = common::create_user(url).await;
    let (other, _) = common::create_user(url).await;
    let (third, _) = common::create_user(url).await;
    (owner, other, third)
}

/// A Plex server that serves The Matrix for each of `tokens`.
async fn plex_for(tokens: &[&str]) -> MockServer {
    let server = MockServer::start().await;
    for t in tokens {
        mount_plex(&server, t, fixture("movie_detail.json"), Duration::ZERO).await;
    }
    server
}

#[tokio::test]
async fn streams_only_via_assignment_with_access() {
    let Some((url, pool, app)) = setup("streams_only_via_assignment_with_access").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let used = plex_for(&["TOK-U"]).await;
    let unused = plex_for(&["TOK-N"]).await;
    let s_used = plex_source(&pool, a, "benutzt", &used).await;
    let s_unused = plex_source(&pool, a, "frei", &unused).await;
    let p = profile(a, 1);
    assign(&pool, &s_used, p, "TOK-U", 0).await;
    // Access exists and is even granted to the account, but not assigned.
    let access = plex_access(&pool, &s_unused, "ungenutzt", "TOK-N").await;
    db::grant_access(&pool, &actor(a), access, a).await.unwrap();
    let key = addon_key(&pool, p).await;

    let list = streams(&app, &key, "movie", MATRIX).await;
    assert_served(&list, "benutzt", "TOK-U", &["TOK-N"]);
    assert!(
        unused.received_requests().await.unwrap().is_empty(),
        "a source without assignment was queried"
    );
}

/// The state "foreign assignment on a source that is only submitted" cannot
/// be reached through the db layer (every status change drops it in the same
/// transaction); it is forced here with a raw UPDATE. This is defence in
/// depth for the status clause of `assignments_for_profile`: the add-on must
/// refuse it even then, while the owner keeps being served.
#[tokio::test]
async fn submitted_source_serves_owner_only() {
    let Some((url, pool, app)) = setup("submitted_source_serves_owner_only").await else {
        return;
    };
    let people = three_users(&url).await;
    let (owner, other, _) = people;
    let server = plex_for(&["TOK-OWN", "TOK-OTHER"]).await;
    let sh = granted_to_other(&pool, people, "eingereicht", "TOK-OTHER", &server).await;
    let own = plex_access(&pool, &sh.source, "eigener", "TOK-OWN").await;
    db::grant_access(&pool, &actor(owner), own, owner)
        .await
        .unwrap();
    let po = profile(owner, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(owner), po, own)
        .await
        .unwrap();
    let ko = addon_key(&pool, po).await;
    let list = streams(&app, &ko, "movie", MATRIX).await;
    assert_served(&list, "eingereicht", "TOK-OWN", &["TOK-OTHER"]);
    let list = streams(&app, &sh.key, "movie", MATRIX).await;
    assert_served(&list, "eingereicht", "TOK-OTHER", &["TOK-OWN"]);
    let _ = other;

    sqlx::query("UPDATE tivio.sources SET status = 'submitted' WHERE id = $1")
        .bind(sh.source.id)
        .execute(&pool)
        .await
        .unwrap();
    let list = streams(&app, &ko, "movie", MATRIX).await;
    assert_served(&list, "eingereicht", "TOK-OWN", &["TOK-OTHER"]);
    assert!(streams(&app, &sh.key, "movie", MATRIX).await.is_empty());
}

/// End to end through the db layer: granted while accepted, then the owner
/// withdraws the source to private. The other account gets nothing, the owner
/// keeps streaming with the own access.
#[tokio::test]
async fn withdrawn_source_gives_other_account_nothing() {
    let Some((url, pool, app)) = setup("withdrawn_source_gives_other_account_nothing").await else {
        return;
    };
    let people = three_users(&url).await;
    let owner = people.0;
    let server = plex_for(&["TOK-OWN", "TOK-OTHER"]).await;
    let sh = granted_to_other(&pool, people, "zurueck", "TOK-OTHER", &server).await;
    let own = plex_access(&pool, &sh.source, "eigener", "TOK-OWN").await;
    db::grant_access(&pool, &actor(owner), own, owner)
        .await
        .unwrap();
    let po = profile(owner, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(owner), po, own)
        .await
        .unwrap();
    let ko = addon_key(&pool, po).await;
    let list = streams(&app, &sh.key, "movie", MATRIX).await;
    assert_served(&list, "zurueck", "TOK-OTHER", &["TOK-OWN"]);

    db::withdraw_source(&pool, PUBLIC_URL, &actor(owner), sh.source.id)
        .await
        .unwrap();
    assert!(streams(&app, &sh.key, "movie", MATRIX).await.is_empty());
    let list = streams(&app, &ko, "movie", MATRIX).await;
    assert_served(&list, "zurueck", "TOK-OWN", &["TOK-OTHER"]);
}

#[tokio::test]
async fn rejected_source_gives_other_accounts_nothing() {
    let Some((url, pool, app)) = setup("rejected_source_gives_other_accounts_nothing").await else {
        return;
    };
    let people = three_users(&url).await;
    let owner = people.0;
    let server = plex_for(&["TOK-OWN", "TOK-OTHER"]).await;
    let sh = granted_to_other(&pool, people, "abgelehnt", "TOK-OTHER", &server).await;
    let own = plex_access(&pool, &sh.source, "eigener", "TOK-OWN").await;
    db::grant_access(&pool, &actor(owner), own, owner)
        .await
        .unwrap();
    let po = profile(owner, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(owner), po, own)
        .await
        .unwrap();
    let ko = addon_key(&pool, po).await;
    let list = streams(&app, &sh.key, "movie", MATRIX).await;
    assert_served(&list, "abgelehnt", "TOK-OTHER", &["TOK-OWN"]);

    db::reject_source(&pool, PUBLIC_URL, &Actor::Root, sh.source.id)
        .await
        .unwrap();
    assert!(streams(&app, &sh.key, "movie", MATRIX).await.is_empty());
    // The owner's own grant stays and keeps streaming.
    let list = streams(&app, &ko, "movie", MATRIX).await;
    assert_served(&list, "abgelehnt", "TOK-OWN", &["TOK-OTHER"]);
}

/// An assignment whose access is granted to another account cannot exist
/// (composite FK); the reachable cases are revoking the grant and deleting
/// the access: the other account's profile must stop streaming, the owner's
/// own access (other token) keeps working.
#[tokio::test]
async fn revoked_or_deleted_access_stops_streams() {
    let Some((url, pool, app)) = setup("revoked_or_deleted_access_stops_streams").await else {
        return;
    };
    let people = three_users(&url).await;
    let (owner, other, _) = people;
    let server = plex_for(&["TOK-OWN", "TOK-R", "TOK-D"]).await;
    let revoked = granted_to_other(&pool, people, "widerrufen", "TOK-R", &server).await;
    let own = plex_access(&pool, &revoked.source, "eigener", "TOK-OWN").await;
    db::grant_access(&pool, &actor(owner), own, owner)
        .await
        .unwrap();
    let po = profile(owner, 1);
    db::assign_profile(&pool, PUBLIC_URL, &actor(owner), po, own)
        .await
        .unwrap();
    let ko = addon_key(&pool, po).await;

    // The composite FK forbids granting an assigned access to someone else.
    let moved = sqlx::query("UPDATE tivio.source_accesses SET granted_to = $2 WHERE id = $1")
        .bind(revoked.access)
        .bind(owner)
        .execute(&pool)
        .await;
    assert!(moved.is_err(), "assignment with foreign access allowed");

    let list = streams(&app, &revoked.key, "movie", MATRIX).await;
    assert_served(&list, "widerrufen", "TOK-R", &["TOK-OWN", "TOK-D"]);
    db::revoke_grant(&pool, PUBLIC_URL, &Actor::Root, revoked.access)
        .await
        .unwrap();
    assert!(
        streams(&app, &revoked.key, "movie", MATRIX)
            .await
            .is_empty()
    );
    let list = streams(&app, &ko, "movie", MATRIX).await;
    assert_served(&list, "widerrufen", "TOK-OWN", &["TOK-R"]);

    // Second account, deletion of the access by the owner.
    let (third, _) = common::create_user(&url).await;
    let s2 = plex_source(&pool, owner, "geloescht", &server).await;
    let acc = plex_access(&pool, &s2, "zugang-d", "TOK-D").await;
    db::submit_source(&pool, PUBLIC_URL, &actor(owner), s2.id)
        .await
        .unwrap();
    db::accept_source(&pool, PUBLIC_URL, &Actor::Root, s2.id)
        .await
        .unwrap();
    db::grant_access(&pool, &Actor::Root, acc, third)
        .await
        .unwrap();
    let p3 = profile(third, 1);
    db::assign_profile(&pool, PUBLIC_URL, &Actor::Root, p3, acc)
        .await
        .unwrap();
    let k3 = addon_key(&pool, p3).await;
    let list = streams(&app, &k3, "movie", MATRIX).await;
    assert_served(&list, "geloescht", "TOK-D", &["TOK-R", "TOK-OWN"]);
    db::delete_access(&pool, PUBLIC_URL, &actor(owner), acc)
        .await
        .unwrap();
    assert!(streams(&app, &k3, "movie", MATRIX).await.is_empty());
    let _ = other;
}

#[tokio::test]
async fn two_profiles_share_one_access() {
    let Some((url, pool, app)) = setup("two_profiles_share_one_access").await else {
        return;
    };
    let (a, _) = common::create_user(&url).await;
    let server = plex_for(&["TOK", "TOK-ANDERS"]).await;
    let s = plex_source(&pool, a, "geteilt", &server).await;
    let access = plex_access(&pool, &s, "gemeinsam", "TOK").await;
    let other_access = plex_access(&pool, &s, "anders", "TOK-ANDERS").await;
    db::grant_access(&pool, &actor(a), access, a).await.unwrap();
    db::grant_access(&pool, &actor(a), other_access, a)
        .await
        .unwrap();
    let (p1, p2) = (profile(a, 1), profile(a, 2));
    for p in [p1, p2] {
        db::assign_profile(&pool, PUBLIC_URL, &actor(a), p, access)
            .await
            .unwrap();
    }
    for p in [p1, p2] {
        let key = addon_key(&pool, p).await;
        let list = streams(&app, &key, "movie", MATRIX).await;
        assert_served(&list, "geteilt", "TOK", &["TOK-ANDERS"]);
    }
}

/// An Xtream source finds a title by IMDb id through TMDB, with the TMDB key
/// of the profile behind the add-on key (no `TMDB_API_KEY`).
#[tokio::test]
async fn xtream_lookup_uses_the_profiles_tmdb_key() {
    let Some(url) = common::db_url("xtream_lookup_uses_the_profiles_tmdb_key") else {
        return;
    };
    let pool = common::pool(&url).await;
    let tmdb = MockServer::start().await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = std::sync::Arc::new(tivio::tmdb::Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    let app = tivio::app(state, Router::new());
    let (a, _) = common::create_user(&url).await;
    common::set_tmdb_key(&url, a, 1, "key-profil-1").await;
    common::set_tmdb_key(&url, a, 2, "key-profil-2").await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .and(query_param("external_source", "imdb_id"))
        .and(query_param("api_key", "key-profil-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 603, "title": "The Matrix"}]
        })))
        .expect(1)
        .mount(&tmdb)
        .await;

    let xtream = MockServer::start().await;
    for (action, list) in [
        (
            "get_vod_streams",
            json!([{"stream_id": 11, "name": "Matrix", "tmdb": "603", "container_extension": "mkv"}]),
        ),
        ("get_series", json!([])),
    ] {
        Mock::given(method("GET"))
            .and(path("/player_api.php"))
            .and(query_param("action", action))
            .respond_with(ResponseTemplate::new(200).set_body_json(list))
            .mount(&xtream)
            .await;
    }
    let source = db::create_source(
        &pool,
        &KEY,
        &actor(a),
        Some(a),
        NewSource {
            kind: SourceType::Xtream,
            name: "iptv".to_owned(),
            internal_url: Some(xtream.uri()),
            home_url: None,
            public_url: "https://iptv.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let credential = AccessCredential::Xtream {
        username: "uschi".to_owned(),
        password: "p4ss".to_owned(),
    };
    let access = db::create_access(&pool, &KEY, &actor(a), source.id, "Profil 2", &credential)
        .await
        .unwrap();
    db::grant_access(&pool, &actor(a), access, a).await.unwrap();
    let p = profile(a, 2);
    db::assign_profile(&pool, PUBLIC_URL, &actor(a), p, access)
        .await
        .unwrap();
    let key = addon_key(&pool, p).await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(
        urls(&list),
        ["https://iptv.example/movie/uschi/p4ss/11.mkv"]
    );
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

// --- Heimnetz: Abspiel-Links ------------------------------------------------

const JELLY_PUBLIC: &str = "https://jelly.example";
const HOME_URL: &str = "http://192.168.3.28:8096";
const MOVIE_ID: &str = "bbbbbbbb000000000000000000000002";
const MONTH: i64 = 30 * 24 * 60 * 60;

/// The stream URL of the 4K version for `token`, as the Jellyfin provider
/// builds it, on `base`.
fn jelly_stream(base: &str, token: &str) -> String {
    format!("{base}/Videos/{MOVIE_ID}/stream?static=true&mediaSourceId=ms4k&api_key={token}")
}

fn jellyfin_fixture(name: &str) -> Value {
    let p = format!(
        "{}/tests/fixtures/jellyfin/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// A Jellyfin server that knows The Matrix (two versions) for `token`.
async fn jellyfin_server(token: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(jellyfin_fixture("library_page.json")),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", MOVIE_ID))
        .and(header_is(
            "authorization",
            format!("MediaBrowser Token=\"{token}\"").as_str(),
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(jellyfin_fixture("movie_detail.json")),
        )
        .mount(&server)
        .await;
    server
}

/// A service behind two proxies (`TIVIO_PROXY_HOPS=2`), with its state (for
/// the own public IPs).
async fn home_setup(test: &str) -> Option<(String, PgPool, tivio::AppState, Router)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut config = common::config(&url, "http://127.0.0.1:9");
    config.proxy_hops = 2;
    let state = common::set_up(tivio::AppState::new(config, common::pool(&url).await));
    let app = tivio::app(state.clone(), Router::new());
    Some((url, pool, state, app))
}

async fn root_jellyfin(
    pool: &PgPool,
    name: &str,
    server: &MockServer,
    home: Option<&str>,
) -> Source {
    db::create_source(
        pool,
        &KEY,
        &Actor::Root,
        None,
        NewSource {
            kind: SourceType::Jellyfin,
            name: name.to_owned(),
            internal_url: Some(server.uri()),
            home_url: home.map(str::to_owned),
            public_url: JELLY_PUBLIC.to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
}

async fn set_home_url(pool: &PgPool, source: &Source, home: Option<&str>) {
    db::update_source(
        pool,
        db::Instance {
            key: &KEY,
            public_url: PUBLIC_URL,
        },
        &Actor::Root,
        source.id,
        db::UpdateSource {
            name: source.name.clone(),
            internal_url: source.internal_url.clone(),
            home_url: home.map(str::to_owned),
            public_url: source.public_url.clone(),
            config: source.config.clone(),
            secret: db::SecretChange::Keep,
        },
    )
    .await
    .unwrap();
}

async fn set_home_network(pool: &PgPool, user: UserId, on: bool) {
    let mut tx = pool.begin().await.unwrap();
    db::set_account_home_network_in(&mut tx, &Actor::Root, user, on)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Gives profile 1 of `user` an access of Root's `source` with `token`;
/// returns the profile and the access.
async fn assign_root(
    pool: &PgPool,
    source: &Source,
    user: UserId,
    token: &str,
) -> (ProfileRef, uuid::Uuid) {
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
    db::grant_access(pool, &Actor::Root, access, user)
        .await
        .unwrap();
    let p = profile(user, 1);
    db::assign_profile(pool, PUBLIC_URL, &actor(user), p, access)
        .await
        .unwrap();
    (p, access)
}

/// The access profile `p` uses for `source`.
async fn access_of(pool: &PgPool, p: ProfileRef, source: &Source) -> uuid::Uuid {
    sqlx::query_scalar(
        "SELECT access_id FROM tivio.profile_sources
          WHERE source_id = $1 AND user_id = $2 AND profile_index = $3",
    )
    .bind(source.id)
    .bind(p.user_id)
    .bind(p.profile_index)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A new account (home network or public) whose profile 1 uses `source`
/// with `token`; returns the account, its profile and its add-on key.
async fn account_for(
    url: &str,
    pool: &PgPool,
    source: &Source,
    token: &str,
    home_network: bool,
) -> (UserId, ProfileRef, String) {
    let (user, _) = common::create_user(url).await;
    let (p, _) = assign_root(pool, source, user, token).await;
    if home_network {
        set_home_network(pool, user, true).await;
    }
    (user, p, addon_key(pool, p).await)
}

/// A request through both proxies from `device`, i.e. with
/// `X-Forwarded-For: {device}, 172.17.0.1` (none when `None`); the peer is
/// the inner proxy on loopback.
async fn from_device(
    app: &Router,
    method: Method,
    uri: &str,
    device: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let forwarded = device.map(|d| format!("{d}, 172.17.0.1"));
    with_forwarded(app, method, uri, forwarded.as_deref()).await
}

async fn with_forwarded(
    app: &Router,
    method: Method,
    uri: &str,
    forwarded: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(f) = forwarded {
        req = req.header("x-forwarded-for", f);
    }
    let mut req = req.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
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

async fn home_streams(app: &Router, key: &str, device: &str) -> Vec<Value> {
    let (status, headers, body) = from_device(
        app,
        Method::GET,
        &format!("/addon/{key}/stream/movie/{MATRIX}.json"),
        Some(device),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_addon_headers(&headers);
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["streams"].as_array().unwrap().clone()
}

/// The play link of the 4K version (the first stream), listed from home.
async fn play_link(app: &Router, key: &str) -> String {
    let list = home_streams(app, key, "192.168.1.5").await;
    let link = list[0]["url"].as_str().unwrap().to_owned();
    assert!(
        link.starts_with(&format!("{PUBLIC_URL}/addon/{key}/play/")),
        "{link}"
    );
    link
}

/// Follows a play link (absolute or a path) from `device`: status and
/// `Location`.
async fn play(app: &Router, link: &str, device: Option<&str>) -> (StatusCode, Option<String>) {
    let uri = link.strip_prefix(PUBLIC_URL).unwrap_or(link);
    let (status, headers, _) = from_device(app, Method::GET, uri, device).await;
    let location = headers
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_owned());
    (status, location)
}

fn found(location: String) -> (StatusCode, Option<String>) {
    (StatusCode::FOUND, Some(location))
}

fn not_found() -> (StatusCode, Option<String>) {
    (StatusCode::NOT_FOUND, None)
}

#[tokio::test]
async fn stream_urls_of_home_sources_are_play_links() {
    let Some((url, pool, _, app)) = home_setup("stream_urls_of_home_sources_are_play_links").await
    else {
        return;
    };
    let server = jellyfin_server("TOK-H").await;
    let with_home = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let without = root_jellyfin(&pool, "ohne", &server, None).await;
    let (user, _, key) = account_for(&url, &pool, &with_home, "TOK-H", true).await;
    assign_root(&pool, &without, user, "TOK-H").await;

    let list = home_streams(&app, &key, "192.168.1.5").await;
    assert_eq!(list.len(), 4, "{list:?}");
    for s in &list {
        let title = s["title"].as_str().unwrap();
        let u = s["url"].as_str().unwrap();
        if title.starts_with("daheim · ") {
            assert!(
                u.starts_with(&format!("{PUBLIC_URL}/addon/{key}/play/")),
                "{u}"
            );
            for leak in ["api_key=", "TOK-H", "192.168.3.28", "jelly.example"] {
                assert!(!u.contains(leak), "{u} contains {leak}");
            }
        } else {
            assert!(title.starts_with("ohne · "), "{title}");
            assert!(u.starts_with(&format!("{JELLY_PUBLIC}/Videos/")), "{u}");
        }
    }
    assert!(
        list.iter()
            .any(|s| s["url"] == jelly_stream(JELLY_PUBLIC, "TOK-H")),
        "{list:?}"
    );
}

#[tokio::test]
async fn play_redirect_follows_the_device_not_the_listing() {
    let Some((url, pool, state, app)) =
        home_setup("play_redirect_follows_the_device_not_the_listing").await
    else {
        return;
    };
    let server = jellyfin_server("TOK-D").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, _, key) = account_for(&url, &pool, &source, "TOK-D", true).await;
    let link = play_link(&app, &key).await;

    assert_eq!(
        play(&app, &link, Some("8.8.8.8")).await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-D"))
    );
    assert_eq!(
        play(&app, &link, Some("192.168.1.5")).await,
        found(jelly_stream(HOME_URL, "TOK-D"))
    );
    // A device at home coming through the router: the own public IP.
    assert_eq!(
        play(&app, &link, Some("203.0.113.7")).await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-D"))
    );
    state.home.set_own_ips(vec!["203.0.113.7".parse().unwrap()]);
    assert_eq!(
        play(&app, &link, Some("203.0.113.7")).await,
        found(jelly_stream(HOME_URL, "TOK-D"))
    );
    // HEAD answers like GET.
    let uri = link.strip_prefix(PUBLIC_URL).unwrap();
    let (status, headers, _) = from_device(&app, Method::HEAD, uri, Some("8.8.8.8")).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers[header::LOCATION],
        jelly_stream(JELLY_PUBLIC, "TOK-D").as_str()
    );
}

#[tokio::test]
async fn public_account_never_gets_play_links() {
    let Some((url, pool, _, app)) = home_setup("public_account_never_gets_play_links").await else {
        return;
    };
    let server = jellyfin_server("TOK-P").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, _, key) = account_for(&url, &pool, &source, "TOK-P", false).await;
    let uri = format!("/addon/{key}/stream/movie/{MATRIX}.json");

    let (status, _, with_home) = from_device(&app, Method::GET, &uri, Some("192.168.1.5")).await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(with_home.clone()).unwrap();
    assert!(!text.contains("192.168.3.28"), "{text}");
    assert!(!text.contains("/play/"), "{text}");
    let body: Value = serde_json::from_slice(&with_home).unwrap();
    let list = body["streams"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["url"], jelly_stream(JELLY_PUBLIC, "TOK-P"));

    set_home_url(&pool, &source, None).await;
    let (_, _, without_home) = from_device(&app, Method::GET, &uri, Some("192.168.1.5")).await;
    assert_eq!(with_home, without_home);
}

#[tokio::test]
async fn play_after_account_set_public_goes_public() {
    let Some((url, pool, _, app)) = home_setup("play_after_account_set_public_goes_public").await
    else {
        return;
    };
    let server = jellyfin_server("TOK-S").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (user, _, key) = account_for(&url, &pool, &source, "TOK-S", true).await;
    let link = play_link(&app, &key).await;
    set_home_network(&pool, user, false).await;
    assert_eq!(
        play(&app, &link, Some("192.168.1.5")).await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-S"))
    );
}

#[tokio::test]
async fn play_without_device_ip_goes_public() {
    let Some((url, pool, _, app)) = home_setup("play_without_device_ip_goes_public").await else {
        return;
    };
    let server = jellyfin_server("TOK-N").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, _, key) = account_for(&url, &pool, &source, "TOK-N", true).await;
    let link = play_link(&app, &key).await;
    // Straight to the LAN port: no proxy entries; the internal peer must not
    // stand in for the device.
    assert_eq!(
        play(&app, &link, None).await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-N"))
    );
    // One entry where two proxies would have written two.
    let uri = link.strip_prefix(PUBLIC_URL).unwrap();
    let (status, headers, _) = with_forwarded(&app, Method::GET, uri, Some("192.168.1.5")).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers[header::LOCATION],
        jelly_stream(JELLY_PUBLIC, "TOK-N").as_str()
    );
}

#[tokio::test]
async fn play_uses_current_home_url() {
    let Some((url, pool, _, app)) = home_setup("play_uses_current_home_url").await else {
        return;
    };
    let server = jellyfin_server("TOK-C").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, _, key) = account_for(&url, &pool, &source, "TOK-C", true).await;
    let link = play_link(&app, &key).await;

    set_home_url(&pool, &source, Some("http://10.0.0.9:8096")).await;
    assert_eq!(
        play(&app, &link, Some("192.168.1.5")).await,
        found(jelly_stream("http://10.0.0.9:8096", "TOK-C"))
    );
    set_home_url(&pool, &source, None).await;
    assert_eq!(
        play(&app, &link, Some("192.168.1.5")).await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-C"))
    );
}

#[tokio::test]
async fn play_after_revoked_assignment_is_404() {
    let Some((url, pool, _, app)) = home_setup("play_after_revoked_assignment_is_404").await else {
        return;
    };
    let server = jellyfin_server("TOK-R").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (user, _) = common::create_user(&url).await;
    let (p, access) = assign_root(&pool, &source, user, "TOK-R").await;
    // A second source keeps the profile's add-on (and its key) while the
    // first one is unassigned.
    let other = root_jellyfin(&pool, "zweit", &server, None).await;
    assign_root(&pool, &other, user, "TOK-R").await;
    set_home_network(&pool, user, true).await;
    let key = addon_key(&pool, p).await;
    let link = play_link(&app, &key).await;

    db::unassign_profile(&pool, PUBLIC_URL, &actor(user), p, source.id)
        .await
        .unwrap();
    assert_eq!(play(&app, &link, Some("192.168.1.5")).await, not_found());
    assert_eq!(play(&app, &link, Some("8.8.8.8")).await, not_found());

    // Assigned again: the link works again.
    db::assign_profile(&pool, PUBLIC_URL, &actor(user), p, access)
        .await
        .unwrap();
    assert_eq!(
        play(&app, &link, Some("192.168.1.5")).await,
        found(jelly_stream(HOME_URL, "TOK-R"))
    );

    // Assigned to another access of the same source: the link named the
    // old access and stops working; the new listing works.
    let second = db::create_access(
        &pool,
        &KEY,
        &Actor::Root,
        source.id,
        "zweiter-zugang",
        &AccessCredential::Jellyfin {
            user_id: "u2".to_owned(),
            token: "TOK-R".to_owned(),
        },
    )
    .await
    .unwrap();
    db::grant_access(&pool, &Actor::Root, second, user)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor(user), p, second)
        .await
        .unwrap();
    assert_eq!(play(&app, &link, Some("192.168.1.5")).await, not_found());
    assert_eq!(play(&app, &link, Some("8.8.8.8")).await, not_found());
    let new_link = play_link(&app, &key).await;
    assert_eq!(
        play(&app, &new_link, Some("192.168.1.5")).await,
        found(jelly_stream(HOME_URL, "TOK-R"))
    );
    // Back to the first access: the old link works again.
    db::assign_profile(&pool, PUBLIC_URL, &actor(user), p, access)
        .await
        .unwrap();
    assert_eq!(
        play(&app, &link, Some("8.8.8.8")).await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-R"))
    );

    let mut tx = pool.begin().await.unwrap();
    db::set_account_disabled_in(&mut tx, &Actor::Root, user, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(play(&app, &link, Some("192.168.1.5")).await, not_found());
    assert_eq!(play(&app, &link, Some("8.8.8.8")).await, not_found());
}

#[tokio::test]
async fn play_link_is_bound_to_key_and_untamperable() {
    let Some((url, pool, _, app)) = home_setup("play_link_is_bound_to_key_and_untamperable").await
    else {
        return;
    };
    let server = jellyfin_server("TOK-K").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, p_a, key_a) = account_for(&url, &pool, &source, "TOK-K", true).await;
    let access_a = access_of(&pool, p_a, &source).await;
    // A second home network account with the same source: the assignment
    // check alone would let A's link through under B's key.
    let (_, _, key_b) = account_for(&url, &pool, &source, "TOK-K", true).await;
    let link = play_link(&app, &key_a).await;
    let blob = link.rsplit('/').next().unwrap().to_owned();
    let path = format!("/Videos/{MOVIE_ID}/stream?static=true&mediaSourceId=ms4k&api_key=TOK-K");

    assert_eq!(
        play(
            &app,
            &format!("/addon/{key_b}/play/{blob}"),
            Some("192.168.1.5")
        )
        .await,
        not_found()
    );
    assert_eq!(
        play(
            &app,
            &format!("/addon/no-such-key/play/{blob}"),
            Some("8.8.8.8")
        )
        .await,
        not_found()
    );

    // One character of the blob changed: in the nonce, the ciphertext, the tag.
    for i in [0, blob.len() / 2, blob.len() - 2] {
        let mut bytes = blob.clone().into_bytes();
        bytes[i] = if bytes[i] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();
        assert_eq!(
            play(
                &app,
                &format!("/addon/{key_a}/play/{tampered}"),
                Some("192.168.1.5")
            )
            .await,
            not_found(),
            "position {i}"
        );
    }
    for junk in ["x", "AAAA", "%2F%2Fevil"] {
        assert_eq!(
            play(
                &app,
                &format!("/addon/{key_a}/play/{junk}"),
                Some("8.8.8.8")
            )
            .await,
            not_found()
        );
    }

    // Age through the sealing hook: 29 days are fine, 31 days are not.
    let now = common::now();
    let fresh = tivio::addon::seal_play(
        &KEY,
        &key_a,
        source.id,
        access_a,
        &path,
        now - MONTH + 86_400,
    );
    assert_eq!(
        play(
            &app,
            &format!("/addon/{key_a}/play/{fresh}"),
            Some("8.8.8.8")
        )
        .await,
        found(jelly_stream(JELLY_PUBLIC, "TOK-K"))
    );
    let old = tivio::addon::seal_play(
        &KEY,
        &key_a,
        source.id,
        access_a,
        &path,
        now - MONTH - 86_400,
    );
    assert_eq!(
        play(
            &app,
            &format!("/addon/{key_a}/play/{old}"),
            Some("192.168.1.5")
        )
        .await,
        not_found()
    );
    // Sealed with another instance key.
    let foreign = tivio::addon::seal_play(&[9u8; 32], &key_a, source.id, access_a, &path, now);
    assert_eq!(
        play(
            &app,
            &format!("/addon/{key_a}/play/{foreign}"),
            Some("8.8.8.8")
        )
        .await,
        not_found()
    );
}

/// Even a correctly sealed path never moves the redirect to another host.
#[tokio::test]
async fn play_path_cannot_change_the_host() {
    let Some((url, pool, _, app)) = home_setup("play_path_cannot_change_the_host").await else {
        return;
    };
    let server = jellyfin_server("TOK-O").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, p, key) = account_for(&url, &pool, &source, "TOK-O", true).await;
    let access = access_of(&pool, p, &source).await;
    let now = common::now();
    for p in [
        "//evil.example/x",
        "@evil.example/x",
        "https://evil.example/x",
        "/\\evil.example/x",
        ".evil.example/x",
        "",
    ] {
        for (device, host) in [
            ("8.8.8.8", "jelly.example"),
            ("192.168.1.5", "192.168.3.28"),
        ] {
            let blob = tivio::addon::seal_play(&KEY, &key, source.id, access, p, now);
            let (status, location) =
                play(&app, &format!("/addon/{key}/play/{blob}"), Some(device)).await;
            match location {
                Some(l) => {
                    let u: reqwest::Url = l.parse().unwrap();
                    assert_eq!(u.host_str(), Some(host), "{p} -> {l}");
                }
                None => assert_eq!(status, StatusCode::NOT_FOUND, "{p}"),
            }
        }
    }
}

#[tokio::test]
async fn play_response_headers() {
    let Some((url, pool, _, app)) = home_setup("play_response_headers").await else {
        return;
    };
    let server = jellyfin_server("TOK-X").await;
    let source = root_jellyfin(&pool, "daheim", &server, Some(HOME_URL)).await;
    let (_, _, key) = account_for(&url, &pool, &source, "TOK-X", true).await;
    let link = play_link(&app, &key).await;
    let uri = link.strip_prefix(PUBLIC_URL).unwrap().to_owned();
    for (uri, device, status) in [
        (uri.clone(), "192.168.1.5", StatusCode::FOUND),
        (uri.clone(), "8.8.8.8", StatusCode::FOUND),
        (format!("{uri}x"), "192.168.1.5", StatusCode::NOT_FOUND),
    ] {
        let (s, h, body) = from_device(&app, Method::GET, &uri, Some(device)).await;
        assert_eq!(s, status, "{uri}");
        assert_eq!(h[header::CACHE_CONTROL], "no-store");
        assert_eq!(h["referrer-policy"], "no-referrer");
        let text = String::from_utf8_lossy(&body);
        for leak in ["192.168", "jelly.example", "TOK-X"] {
            assert!(!text.contains(leak), "{text}");
        }
    }
}

// --- Folgen über die TVDB-Folgen-Id ------------------------------------------
//
// The TVDB access is one global row per key (`tivio.tivio_keys`), shared by
// every test of this binary: the tests that store or need its absence run
// one at a time. Every other test's state points TVDB at nothing (see
// `common::set_up`).

static TVDB_KEYS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Stores (`Some`) or removes the TVDB API key, sealed with `secret`; the
/// PIN is always removed.
async fn set_tvdb_key(pool: &PgPool, secret: &[u8; 32], apikey: Option<&str>) {
    use tivio::tivio_keys::{self, TVDB_APIKEY, TVDB_PIN};
    let mut conn = pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, secret, TVDB_APIKEY, apikey)
        .await
        .unwrap();
    tivio_keys::set_in(&mut conn, secret, TVDB_PIN, None)
        .await
        .unwrap();
}

/// A TVDB that knows Breaking Test (tt0903747 → 81189) with the aired S2E4
/// as episode 3004; `delay` slows down the login.
async fn tvdb_server(delay: Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"token": "tvdb-token"}}))
                .set_delay(delay),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0903747"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"series": {"id": 81189}}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/81189/episodes/default/eng"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"episodes": [
                {"id": 3004, "seasonNumber": 2, "number": 4},
                {"id": 3005, "seasonNumber": 2, "number": 5}
            ]},
            "links": {"next": null}
        })))
        .mount(&server)
        .await;
    server
}

/// A Plex server that numbers Breaking Test in DVD order: its S2E5 (805)
/// is the aired S2E4 (`tvdb://3004`), its S2E4 (804) the aired S2E5.
async fn plex_dvd_order(token: &str) -> MockServer {
    let server = MockServer::start().await;
    mount_plex_index(&server, token, Duration::ZERO).await;
    plex_api("/library/metadata/700/allLeaves", token)
        .and(query_param("includeGuids", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("all_leaves_guids.json")))
        .with_priority(1)
        .mount(&server)
        .await;
    plex_api("/library/metadata/700/allLeaves", token)
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("all_leaves.json")))
        .mount(&server)
        .await;
    plex_api("/library/metadata/805", token)
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("episode_detail.json")))
        .mount(&server)
        .await;
    let mut ep4 = fixture("episode_detail.json");
    let item = &mut ep4["MediaContainer"]["Metadata"][0];
    item["ratingKey"] = "804".into();
    item["index"] = 4.into();
    item["Media"][0]["Part"][0]["key"] = "/library/parts/2804/1700000004/ep4.mkv".into();
    plex_api("/library/metadata/804", token)
        .respond_with(ResponseTemplate::new(200).set_body_json(ep4))
        .mount(&server)
        .await;
    server
}

/// The add-on with TVDB at `tvdb` and a Plex source in DVD order for one
/// profile; returns the app, the profile's add-on key and the pool.
async fn tvdb_setup(
    test: &str,
    tvdb: &MockServer,
    plex: &MockServer,
) -> Option<(Router, String, PgPool)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    let app = tivio::app(state, Router::new());
    let (a, _) = common::create_user(&url).await;
    let s = plex_source(&pool, a, "keller", plex).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, "TOK-T", 0).await;
    let key = addon_key(&pool, p).await;
    Some((app, key, pool))
}

/// Requested S2E4 (aired) is Plex's S2E5: with TVDB the right file comes.
#[tokio::test]
async fn episode_found_by_tvdb_id() {
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let plex = plex_dvd_order("TOK-T").await;
    let Some((app, key, pool)) = tvdb_setup("episode_found_by_tvdb_id", &tvdb, &plex).await else {
        return;
    };
    set_tvdb_key(&pool, &KEY, Some("tvdb-key")).await;
    let list = streams(&app, &key, "series", "tt0903747:2:4").await;
    set_tvdb_key(&pool, &KEY, None).await;
    assert_eq!(urls(&list).len(), 1);
    assert!(urls(&list)[0].contains("/ep5.mkv"), "{list:?}");
}

/// No TVDB key stored, or one that does not open: TVDB is never asked and
/// the numbers decide as before.
#[tokio::test]
async fn without_tvdb_access_no_tvdb_call() {
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let plex = plex_dvd_order("TOK-T").await;
    let Some((app, key, pool)) = tvdb_setup("without_tvdb_access_no_tvdb_call", &tvdb, &plex).await
    else {
        return;
    };
    set_tvdb_key(&pool, &KEY, None).await;
    let list = streams(&app, &key, "series", "tt0903747:2:4").await;
    assert_eq!(urls(&list).len(), 1);
    assert!(urls(&list)[0].contains("/ep4.mkv"), "{list:?}");
    // Sealed with another server secret: unreadable.
    set_tvdb_key(&pool, &[9u8; 32], Some("tvdb-key")).await;
    let list = streams(&app, &key, "series", "tt0903747:2:4").await;
    set_tvdb_key(&pool, &KEY, None).await;
    assert!(urls(&list)[0].contains("/ep4.mkv"), "{list:?}");
    assert!(tvdb.received_requests().await.unwrap().is_empty());
}

/// TVDB answers too slowly: the stream list comes after the budget of 2 s
/// (not the 5 s TVDB would take), matched by numbers.
#[tokio::test]
async fn slow_tvdb_falls_back_within_budget() {
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(Duration::from_secs(10)).await;
    let plex = plex_dvd_order("TOK-T").await;
    let Some((app, key, pool)) =
        tvdb_setup("slow_tvdb_falls_back_within_budget", &tvdb, &plex).await
    else {
        return;
    };
    // Builds the index first, so only TVDB's time counts below.
    assert!(streams(&app, &key, "movie", "tt0000001").await.is_empty());
    set_tvdb_key(&pool, &KEY, Some("tvdb-key")).await;
    let started = Instant::now();
    let list = streams(&app, &key, "series", "tt0903747:2:4").await;
    let elapsed = started.elapsed();
    set_tvdb_key(&pool, &KEY, None).await;
    assert!(elapsed < Duration::from_millis(3500), "{elapsed:?}");
    assert!(elapsed >= Duration::from_millis(1900), "{elapsed:?}");
    assert!(!tvdb.received_requests().await.unwrap().is_empty());
    assert_eq!(urls(&list).len(), 1);
    assert!(urls(&list)[0].contains("/ep4.mkv"), "{list:?}");
}

/// The TVDB step runs inside a source's own time limit: TVDB slow (2 s
/// budget) and the source half a second for its answer still make it, and
/// a source too slow for the rest is cut at the usual 3 s – never later
/// than without TVDB.
#[tokio::test]
async fn tvdb_step_counts_into_the_source_limit() {
    let _keys = TVDB_KEYS.lock().await;
    for (case, detail_delay, served) in [
        ("Quelle rechtzeitig", Duration::from_millis(500), 1),
        ("Quelle zu langsam", Duration::from_secs(2), 0),
    ] {
        let tvdb = tvdb_server(Duration::from_secs(10)).await;
        let plex = MockServer::start().await;
        mount_plex_index(&plex, "TOK-T", Duration::ZERO).await;
        plex_api("/library/metadata/700/allLeaves", "TOK-T")
            .respond_with(ResponseTemplate::new(200).set_body_json(fixture("all_leaves.json")))
            .mount(&plex)
            .await;
        plex_api("/library/metadata/805", "TOK-T")
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(fixture("episode_detail.json"))
                    .set_delay(detail_delay),
            )
            .mount(&plex)
            .await;
        let Some((app, key, pool)) =
            tvdb_setup("tvdb_step_counts_into_the_source_limit", &tvdb, &plex).await
        else {
            return;
        };
        // Builds the index first, so only TVDB's and the detail's time count.
        assert!(streams(&app, &key, "movie", "tt0000001").await.is_empty());
        set_tvdb_key(&pool, &KEY, Some("tvdb-key")).await;
        let started = Instant::now();
        let (status, _, body) = request(
            &app,
            Method::GET,
            &format!("/addon/{key}/stream/series/tt0903747:2:5.json"),
        )
        .await;
        let elapsed = started.elapsed();
        // Too slow and nothing else: `503`, "try again".
        let list = match status {
            StatusCode::SERVICE_UNAVAILABLE => Vec::new(),
            _ => serde_json::from_slice::<Value>(&body).unwrap()["streams"]
                .as_array()
                .unwrap()
                .clone(),
        };
        let expected = if served == 0 {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::OK
        };
        assert_eq!(status, expected, "{case}");
        set_tvdb_key(&pool, &KEY, None).await;
        assert!(elapsed < Duration::from_millis(3300), "{case}: {elapsed:?}");
        assert!(
            elapsed >= Duration::from_millis(2400),
            "{case}: {elapsed:?}"
        );
        assert_eq!(urls(&list).len(), served, "{case}: {list:?}");
    }
}

/// Answers with `body` and notes when it was first asked.
struct Stamped {
    body: Value,
    at: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
}

impl wiremock::Respond for Stamped {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        self.at.lock().unwrap().get_or_insert_with(Instant::now);
        ResponseTemplate::new(200).set_body_json(self.body.clone())
    }
}

/// A request by fixed id with Plex and a loaded Mediathek: Plex does not
/// wait for the Mediathek's TMDB mapping (TMDB never answers in time, the
/// mapping gives up after 1.75 s); it asks for its episode at once.
#[tokio::test]
async fn library_does_not_wait_for_the_mediathek_mapping() {
    let _keys = TVDB_KEYS.lock().await;
    let Some(url) = common::db_url("library_does_not_wait_for_the_mediathek_mapping") else {
        return;
    };
    let pool = common::pool(&url).await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": 1396}]}))
                .set_delay(Duration::from_secs(10)),
        )
        .mount(&tmdb)
        .await;
    let plex = MockServer::start().await;
    mount_plex_index(&plex, "TOK-T", Duration::ZERO).await;
    plex_api("/library/metadata/700/allLeaves", "TOK-T")
        .and(query_param("includeGuids", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("all_leaves_guids.json")))
        .with_priority(1)
        .mount(&plex)
        .await;
    plex_api("/library/metadata/700/allLeaves", "TOK-T")
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("all_leaves.json")))
        .mount(&plex)
        .await;
    let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
    plex_api("/library/metadata/805", "TOK-T")
        .respond_with(Stamped {
            body: fixture("episode_detail.json"),
            at: asked.clone(),
        })
        .mount(&plex)
        .await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.tmdb = std::sync::Arc::new(tivio::tmdb::Tmdb::with_base_url(
        None,
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state
        .mediathek_index
        .set_for_test(tivio::mediathek::index::MediathekIndex::default());
    let app = tivio::app(state, Router::new());
    let (a, _) = common::create_user(&url).await;
    common::set_tmdb_key(&url, a, 1, "tmdb-key").await;
    let s = plex_source(&pool, a, "keller", &plex).await;
    let p = profile(a, 1);
    assign(&pool, &s, p, "TOK-T", 0).await;
    // One Mediathek per database; `addon_mediathek.rs` and `sources_db.rs`
    // run in other binaries.
    sqlx::query("DELETE FROM tivio.sources WHERE type = 'mediathek'")
        .execute(&pool)
        .await
        .unwrap();
    db::create_mediathek_source(&pool, &KEY, &Actor::Root)
        .await
        .unwrap();
    let access = db::create_mediathek_access(&pool, &KEY, &Actor::Root, "Mediathek-Test")
        .await
        .unwrap();
    db::grant_access(&pool, &Actor::Root, access, a)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &Actor::User(a), p, access)
        .await
        .unwrap();
    let key = addon_key(&pool, p).await;
    // Builds the index first, so only the by-id step and the detail count.
    // (The Mediathek asks the slow TMDB: cut off, so "try again".)
    assert_retry_later(&app, &key, "movie", "tt0000001").await;
    set_tvdb_key(&pool, &KEY, Some("tvdb-key")).await;
    let started = Instant::now();
    let list = streams(&app, &key, "series", "tt0903747:tvdb:3004").await;
    set_tvdb_key(&pool, &KEY, None).await;
    sqlx::query("DELETE FROM tivio.sources WHERE type = 'mediathek'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(urls(&list).len(), 1, "{list:?}");
    let waited = asked.lock().unwrap().expect("Plex asked") - started;
    assert!(waited < Duration::from_millis(1000), "{waited:?}");
}

/// A movie never asks TVDB, even with the access stored.
#[tokio::test]
async fn movie_never_asks_tvdb() {
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let plex = plex_dvd_order("TOK-T").await;
    mount_plex_detail(&plex, "TOK-T", fixture("movie_detail.json"), Duration::ZERO).await;
    let Some((app, key, pool)) = tvdb_setup("movie_never_asks_tvdb", &tvdb, &plex).await else {
        return;
    };
    set_tvdb_key(&pool, &KEY, Some("tvdb-key")).await;
    let list = streams(&app, &key, "movie", "tt0133093").await;
    set_tvdb_key(&pool, &KEY, None).await;
    assert_eq!(list.len(), 2);
    assert!(tvdb.received_requests().await.unwrap().is_empty());
}
