//! Warm-up of the library indexes (`tivio::addon::warm_indexes` and the
//! warm-up task). A test binary of its own: the warm-up covers every
//! assignment in the (shared) test database, so it must not run next to the
//! timing tests in `addon.rs`. The one test runs its steps in order and only
//! counts requests carrying its own tokens.

mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType, UserId};
use tower::ServiceExt;
use wiremock::matchers::{header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";

fn fixture(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/plex/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn plex_api(p: &str, token: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(p.to_string()))
        .and(header_is("x-plex-token", token))
}

/// A Plex server that knows "The Matrix" (tt0133093) for `token`; the three
/// index answers are each `index_delay` late.
async fn mount_plex(server: &MockServer, token: &str, index_delay: Duration) {
    let ok = |v: Value| {
        ResponseTemplate::new(200)
            .set_body_json(v)
            .set_delay(index_delay)
    };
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
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("movie_detail.json")))
        .mount(server)
        .await;
}

/// Index builds (requests for the sections list) `server` received with `token`.
async fn index_requests(server: &MockServer, token: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/library/sections"
                && r.headers
                    .get("x-plex-token")
                    .is_some_and(|v| v.as_bytes() == token.as_bytes())
        })
        .count()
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

/// The number of streams for The Matrix through add-on key `key`.
async fn matrix_streams(app: &Router, key: &str) -> usize {
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/addon/{key}/stream/movie/tt0133093.json"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["streams"].as_array().unwrap().len()
}

fn token(name: &str) -> String {
    format!("TOK-{name}-{}", uuid::Uuid::new_v4())
}

#[tokio::test]
async fn warm_up_builds_indexes_before_the_first_request() {
    let Some(db_url) = common::db_url("warm_up_builds_indexes_before_the_first_request") else {
        return;
    };
    let pool = common::pool(&db_url).await;

    // 1. One round builds the index of every assigned access once (two
    //    accesses with the same token share it) and skips unassigned
    //    sources; the first stream request is then quick.
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let app = tivio::app(state.clone(), Router::new());
    let (a, _) = common::create_user(&db_url).await;
    let (tok, tok_unused) = (token("warm"), token("ungenutzt"));
    let server = MockServer::start().await;
    mount_plex(&server, &tok, Duration::from_millis(1500)).await;
    let unused = MockServer::start().await;
    mount_plex(&unused, &tok_unused, Duration::ZERO).await;
    let source = plex_source(&pool, a, "warm", &server).await;
    plex_source(&pool, a, "ungenutzt", &unused).await;
    let p1 = ProfileRef {
        user_id: a,
        profile_index: 1,
    };
    assign(&pool, &source, p1, &tok).await;
    assign(
        &pool,
        &source,
        ProfileRef {
            user_id: a,
            profile_index: 2,
        },
        &tok,
    )
    .await;
    let key = addon_key(&pool, p1).await;

    for build in tivio::addon::warm_indexes(&state).await.unwrap() {
        build.await.unwrap();
    }
    assert_eq!(index_requests(&server, &tok).await, 1);
    assert_eq!(index_requests(&unused, &tok_unused).await, 0);
    let started = Instant::now();
    assert_eq!(matrix_streams(&app, &key).await, 2);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(index_requests(&server, &tok).await, 1);

    // 2. The warm-up task runs again on request (the web handlers for
    //    assignments, sources and accesses ask for it): a fresh state, its
    //    first round over before the new assignment.
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let (b, _) = common::create_user(&db_url).await;
    let tok_new = token("neu");
    let server = MockServer::start().await;
    mount_plex(&server, &tok_new, Duration::ZERO).await;
    let source = plex_source(&pool, b, "neu", &server).await;
    state.spawn_index_warm_up();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assign(
        &pool,
        &source,
        ProfileRef {
            user_id: b,
            profile_index: 1,
        },
        &tok_new,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(index_requests(&server, &tok_new).await, 0);

    state.request_index_warm_up();
    let deadline = Instant::now() + Duration::from_secs(5);
    while index_requests(&server, &tok_new).await == 0 {
        assert!(Instant::now() < deadline, "warm-up did not run");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
