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
    assign(&pool, &s_slow, p, "TOK-S", 0).await;
    assign(&pool, &s_fast, p, "TOK-F", 1).await;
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
