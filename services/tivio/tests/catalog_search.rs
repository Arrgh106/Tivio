//! The add-on's search catalog (`tivio::catalog`, `catalog/{type}/tivio-search/
//! search=...`): TMDB's search with `tt...` ids, the empty list for every
//! refusal, the manifest's catalogs behind Root's switches.
//!
//! The switches and the language standard are global rows, so the tests
//! run one at a time ([`LOCK`]).

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::tmdb_discover::Kind;
use tower::ServiceExt;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn set_switch(pool: &PgPool, name: &str, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, name, on)
        .await
        .unwrap();
}

async fn set_central_language(pool: &PgPool, lang: Option<&str>) {
    sqlx::query("DELETE FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'")
        .execute(pool)
        .await
        .unwrap();
    if let Some(lang) = lang {
        tivio::integrations::store::save_values(
            pool,
            &[("tmdb_language".to_owned(), Some(json!(lang)))],
        )
        .await
        .unwrap();
    }
}

struct Setup {
    app: Router,
    key: String,
    pool: PgPool,
}

/// The app with TMDB at `tmdb` (fallback key `tmdb-key`) and one profile.
async fn setup(test: &str, tmdb: &MockServer) -> Option<Setup> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(&pool)
        .await
        .unwrap();
    set_central_language(&pool, None).await;
    set_switch(&pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
    for id in [880101_i64, 880102, 880103] {
        sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let (owner, _) = common::create_user(&url).await;
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    let actor = Actor::User(owner);
    // A source (any) creates the add-on key; Jellyfin when wanted.
    let server = tmdb;
    let source = db::create_source(
        &pool,
        &KEY,
        &actor,
        Some(owner),
        NewSource {
            kind: SourceType::Jellyfin,
            name: format!("quelle-{}", uuid::Uuid::new_v4()),
            internal_url: Some(server.uri()),
            home_url: None,
            public_url: "https://media.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let credential = AccessCredential::Jellyfin {
        user_id: "u1".into(),
        token: "JT".into(),
    };
    let access = db::create_access(&pool, &KEY, &actor, source.id, "zugang", &credential)
        .await
        .unwrap();
    db::grant_access(&pool, &actor, access, owner)
        .await
        .unwrap();
    db::assign_profile(&pool, PUBLIC_URL, &actor, profile, access)
        .await
        .unwrap();
    let key: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(profile.user_id)
    .bind(i32::from(profile.profile_index))
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = key
        .strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned();
    Some(Setup {
        app: tivio::app(state, Router::new()),
        key,
        pool,
    })
}

async fn get(app: &Router, uri: String) -> (StatusCode, Value) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// A TMDB with the search for "matrix" (two movies; the second has no
/// IMDb id) and the search for "breaking" (one series).
async fn tmdb_search() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/search/movie"))
        .and(query_param("query", "Matrix Reloaded"))
        .and(query_param("language", "de-DE"))
        .and(query_param("page", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 880101, "title": "Matrix", "poster_path": "/m.jpg",
             "release_date": "1999-03-30", "overview": "Neo."},
            {"id": 880102, "title": "Matrix Ohne IMDb", "release_date": ""}
        ]})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880101/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 880101, "imdb_id": "tt0133093"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880102/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 880102, "imdb_id": null})),
        )
        .mount(&server)
        .await;
    server
}

async fn manifest(s: &Setup) -> Value {
    let (status, body) = get(&s.app, format!("/addon/{}/manifest.json", s.key)).await;
    assert_eq!(status, StatusCode::OK);
    body
}

#[test]
fn extra_is_parsed_and_decoded() {
    let extra = tivio::catalog::parse_extra("search=Matrix%20Reloaded&skip=20&genre=Sci%2BFi&x");
    assert_eq!(extra["search"], "Matrix Reloaded");
    assert_eq!(extra["skip"], "20");
    assert_eq!(extra["genre"], "Sci+Fi");
    assert_eq!(extra["x"], "");
    assert!(tivio::catalog::parse_extra("").is_empty());
}

#[tokio::test]
async fn search_returns_tt_ids() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_search().await;
    let Some(s) = setup("search_returns_tt_ids", &tmdb).await else {
        return;
    };
    let uri = format!(
        "/addon/{}/catalog/movie/tivio-search/search=Matrix%20Reloaded.json",
        s.key
    );
    let (status, body) = get(&s.app, uri.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let metas = body["metas"].as_array().unwrap();
    assert_eq!(metas.len(), 2, "{body}");
    assert_eq!(
        metas[0],
        json!({
            "id": "tt0133093", "type": "movie", "name": "Matrix",
            "poster": "https://image.tmdb.org/t/p/w500/m.jpg",
            "releaseInfo": "1999", "description": "Neo."
        })
    );
    assert_eq!(metas[1]["id"], "tmdb:880102");
    assert_eq!(metas[1]["type"], "movie");
    // Cached: TMDB's search was asked once (`expect(1)`), the answer is the same.
    let (_, again) = get(&s.app, uri).await;
    assert_eq!(again, body);
}

/// An id lookup that failed (`external_ids` 500) gives `tmdb:<id>` for that
/// answer, which is not kept: the next request asks again and gets `tt…`.
#[tokio::test]
async fn search_with_failed_id_lookup_is_not_cached() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/search/movie"))
        .and(query_param("query", "Nur einmal kaputt"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 880103, "title": "Kaputt", "release_date": "2001-01-01"}
        ]})))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880103/external_ids"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880103/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 880103, "imdb_id": "tt0880103"})),
        )
        .mount(&tmdb)
        .await;
    let Some(s) = setup("search_with_failed_id_lookup_is_not_cached", &tmdb).await else {
        return;
    };
    let uri = format!(
        "/addon/{}/catalog/movie/tivio-search/search=Nur%20einmal%20kaputt.json",
        s.key
    );
    let (status, first) = get(&s.app, uri.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["metas"][0]["id"], "tmdb:880103", "{first}");
    let (_, second) = get(&s.app, uri.clone()).await;
    assert_eq!(second["metas"][0]["id"], "tt0880103", "{second}");
    // A complete answer is kept: no further search at TMDB.
    let searches = |reqs: Vec<wiremock::Request>| {
        reqs.iter()
            .filter(|r| r.url.path() == "/3/search/movie")
            .count()
    };
    let before = searches(tmdb.received_requests().await.unwrap());
    let (_, third) = get(&s.app, uri).await;
    assert_eq!(third, second);
    assert_eq!(searches(tmdb.received_requests().await.unwrap()), before);
}

#[tokio::test]
async fn search_empty_query_is_empty_list() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let Some(s) = setup("search_empty_query_is_empty_list", &tmdb).await else {
        return;
    };
    // Asking TMDB for nothing at all: any request would show up here.
    let state = common::state(
        &common::db_url("search_empty_query_is_empty_list").unwrap(),
        "http://127.0.0.1:9",
    )
    .await;
    for q in ["", "   "] {
        assert_eq!(
            tivio::catalog::search(&state, Kind::Movie, q, "de-DE").await,
            json!({"metas": []})
        );
    }
    for uri in [
        format!("/addon/{}/catalog/movie/tivio-search/search=.json", s.key),
        format!("/addon/{}/catalog/movie/tivio-search.json", s.key),
        format!("/addon/{}/catalog/movie/tivio-search/skip=20.json", s.key),
    ] {
        let (status, body) = get(&s.app, uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"metas": []}));
    }
    assert!(tmdb.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn catalogs_off_manifest_has_no_catalogs() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let Some(s) = setup("catalogs_off_manifest_has_no_catalogs", &tmdb).await else {
        return;
    };
    // Info on, catalogs on: one search per type.
    let on = manifest(&s).await;
    // The home-screen rows come first (tests/catalog_rows.rs).
    let searches: Vec<Value> = on["catalogs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"] == "tivio-search")
        .cloned()
        .collect();
    assert_eq!(
        Value::Array(searches),
        json!([
            {"type": "movie", "id": "tivio-search", "name": "Suche",
             "extra": [{"name": "search", "isRequired": true}]},
            {"type": "series", "id": "tivio-search", "name": "Suche",
             "extra": [{"name": "search", "isRequired": true}]}
        ])
    );
    assert!(
        on["resources"]
            .as_array()
            .unwrap()
            .contains(&json!("catalog"))
    );
    // "Infos liefern" off: no catalogs, and the catalog route is empty. From here on not
    // a single TMDB request (the manifest above may have asked for genres).
    let before = tmdb.received_requests().await.unwrap().len();
    set_switch(&s.pool, tivio::tivio_settings::SERVE_SERIES_META, false).await;
    let off = manifest(&s).await;
    assert_eq!(off["catalogs"], json!([]));
    assert!(
        !off["resources"]
            .as_array()
            .unwrap()
            .contains(&json!("catalog"))
    );
    let (status, body) = get(
        &s.app,
        format!(
            "/addon/{}/catalog/movie/tivio-search/search=matrix.json",
            s.key
        ),
    )
    .await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    // A leftover row of the former switch "Kataloge und Suche liefern"
    // changes nothing (migration 36 deletes it).
    sqlx::query(
        "INSERT INTO tivio.tivio_settings (name, value) VALUES ('serve_catalogs', 'true')
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .execute(&s.pool)
    .await
    .unwrap();
    assert_eq!(manifest(&s).await["catalogs"], json!([]));
    let (_, body) = get(
        &s.app,
        format!(
            "/addon/{}/catalog/movie/tivio-search/search=matrix.json",
            s.key
        ),
    )
    .await;
    assert_eq!(body, json!({"metas": []}));
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before);
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = 'serve_catalogs'")
        .execute(&s.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn unknown_key_gets_empty_list_not_error() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let Some(s) = setup("unknown_key_gets_empty_list_not_error", &tmdb).await else {
        return;
    };
    for uri in [
        "/addon/gibt-es-nicht/catalog/movie/tivio-search/search=matrix.json",
        "/addon/gibt-es-nicht/catalog/series/tivio-search/search=matrix.json",
        "/addon/gibt-es-nicht/catalog/movie/anderer-katalog.json",
        "/addon/gibt-es-nicht/catalog/tv/tivio-search/search=matrix.json",
    ] {
        let (status, body) = get(&s.app, uri.to_owned()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(body, json!({"metas": []}), "{uri}");
    }
    // A valid key with another type or catalog: empty as well.
    for uri in [
        format!(
            "/addon/{}/catalog/tv/tivio-search/search=matrix.json",
            s.key
        ),
        format!("/addon/{}/catalog/movie/other/search=matrix.json", s.key),
    ] {
        let (status, body) = get(&s.app, uri).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    }
    // No TMDB request for any of them.
    assert!(tmdb.received_requests().await.unwrap().is_empty());
}
