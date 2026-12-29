//! The add-on's `meta` for movies (`/addon/{key}/meta/movie/{id}.json`,
//! `tivio::movie_meta`): TMDB's details, `available` from the profile's own
//! sources, the last good state when TMDB fails.
//!
//! The switch and the language standard are global rows, so the tests run
//! one at a time ([`LOCK`]).

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tower::ServiceExt;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
const MATRIX_IMDB: &str = "tt0133093";
const MATRIX: u64 = 603;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn matrix_details() -> Value {
    json!({
        "id": MATRIX, "imdb_id": MATRIX_IMDB, "title": "Matrix",
        "overview": "Neo wacht auf.", "poster_path": "/p.jpg", "backdrop_path": "/b.jpg",
        "release_date": "1999-03-30", "runtime": 136, "vote_average": 8.2,
        "genres": [{"id": 28, "name": "Action"}, {"id": 878, "name": "Science Fiction"}],
        "credits": {
            "cast": (0..12).map(|i| json!({"name": format!("Darsteller {i}"), "order": i})).collect::<Vec<_>>(),
            "crew": [{"name": "Lana Wachowski", "job": "Director"},
                     {"name": "Jemand", "job": "Producer"}]
        },
        "videos": {"results": [
            {"key": "clip1", "site": "YouTube", "type": "Clip"},
            {"key": "vimeo1", "site": "Vimeo", "type": "Trailer"},
            {"key": "trailerKey", "site": "YouTube", "type": "Trailer"}
        ]},
        "images": {"logos": [
            {"file_path": "/en.png", "iso_639_1": "en"},
            {"file_path": "/de.png", "iso_639_1": "de"}
        ]}
    })
}

async fn tmdb_matrix() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{MATRIX}")))
        .and(query_param("language", "de-DE"))
        .and(query_param(
            "append_to_response",
            "credits,videos,images,external_ids",
        ))
        .and(query_param("include_image_language", "de,null"))
        .and(query_param("api_key", "tmdb-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(matrix_details()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{MATRIX_IMDB}")))
        .and(query_param("external_source", "imdb_id"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": MATRIX}], "tv_results": []
        })))
        .mount(&server)
        .await;
    server
}

/// A Jellyfin holding the Matrix.
async fn jellyfin() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "m1", "Type": "Movie",
             "ProviderIds": {"Imdb": MATRIX_IMDB, "Tmdb": MATRIX.to_string()}}
        ], "TotalRecordCount": 1})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", "m1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [{
            "Id": "m1", "Type": "Movie",
            "ProviderIds": {"Imdb": MATRIX_IMDB, "Tmdb": MATRIX.to_string()},
            "MediaSources": [{
                "Protocol": "File", "Id": "ms1", "Path": "/data/Matrix.mkv", "Type": "Default",
                "Container": "mkv", "Size": 8589934592u64, "Name": "Matrix 1080p",
                "SupportsDirectPlay": true, "SupportsDirectStream": true,
                "MediaStreams": [
                    {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 800,
                     "VideoRange": "SDR", "VideoRangeType": "SDR", "Index": 0, "IsDefault": true},
                    {"Type": "Audio", "Codec": "ac3", "Language": "ger", "Index": 1, "IsDefault": true}
                ]
            }]
        }], "TotalRecordCount": 1})))
        .mount(&server)
        .await;
    server
}

async fn set_serve_meta(pool: &PgPool, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, on)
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

/// The app with TMDB at `tmdb` (fallback key `tmdb-key`) and one profile;
/// with `jelly` its Jellyfin source is assigned to the profile.
async fn setup(test: &str, tmdb: &MockServer, jelly: Option<&MockServer>) -> Option<Setup> {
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
    // A mapping another test binary stored for the Matrix (another TMDB id
    // than this mock knows) must not lead the tests elsewhere.
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE kind = 'movie' AND imdb = $1")
        .bind(MATRIX_IMDB)
        .execute(&pool)
        .await
        .unwrap();
    set_central_language(&pool, None).await;
    set_serve_meta(&pool, true).await;
    let (owner, _) = common::create_user(&url).await;
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    let actor = Actor::User(owner);
    // A source (any) creates the add-on key; Jellyfin when wanted.
    let server = jelly.unwrap_or(tmdb);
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

async fn meta(app: &Router, key: &str, id: &str) -> (StatusCode, Value) {
    get(app, format!("/addon/{key}/meta/movie/{id}.json")).await
}

#[tokio::test]
async fn movie_meta_fields() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let Some(s) = setup("movie_meta_fields", &tmdb, None).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    let (status, body) = meta(&s.app, &s.key, MATRIX_IMDB).await;
    assert_eq!(status, StatusCode::OK);
    let m = &body["meta"];
    assert_eq!(m["id"], MATRIX_IMDB);
    assert_eq!(m["type"], "movie");
    assert_eq!(m["name"], "Matrix");
    assert_eq!(m["description"], "Neo wacht auf.");
    assert_eq!(m["poster"], "https://image.tmdb.org/t/p/w500/p.jpg");
    assert_eq!(m["background"], "https://image.tmdb.org/t/p/w1280/b.jpg");
    assert_eq!(m["logo"], "https://image.tmdb.org/t/p/w500/de.png");
    assert_eq!(m["releaseInfo"], "1999");
    assert_eq!(m["released"], "1999-03-30T00:00:00.000Z");
    assert_eq!(m["runtime"], "136 min");
    assert_eq!(m["genres"], json!(["Action", "Science Fiction"]));
    assert_eq!(m["cast"].as_array().unwrap().len(), 10);
    assert_eq!(m["cast"][0], "Darsteller 0");
    assert_eq!(m["director"], json!(["Lana Wachowski"]));
    assert_eq!(
        m["trailers"],
        json!([{"source": "trailerKey", "type": "Trailer"}])
    );
    assert_eq!(m["links"], json!([]));
    let hints = &m["behaviorHints"]["tivio"];
    assert_eq!(hints["rating"], json!({"source": "tmdb", "value": 8.2}));
    assert_eq!(hints["attribution"], "Daten von TMDB");
    assert_eq!(hints["attribution_url"], "https://www.themoviedb.org");
    assert_eq!(hints["available"], false);
    assert!(m.get("imdbRating").is_none(), "{m}");
    // No key in anything the app gets.
    assert!(!body.to_string().contains("tmdb-key"));
}

#[tokio::test]
async fn movie_meta_tmdb_id_form() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let Some(s) = setup("movie_meta_tmdb_id_form", &tmdb, None).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    let (status, body) = meta(&s.app, &s.key, "tmdb:603").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["meta"]["id"], "tmdb:603");
    assert_eq!(body["meta"]["name"], "Matrix");
    assert_eq!(body["meta"]["imdb_id"], MATRIX_IMDB);
    // Unusable ids are 404.
    for bad in ["tmdb:0", "tmdb:x", "tvdb:1", "tt", "foo"] {
        assert_eq!(
            meta(&s.app, &s.key, bad).await.0,
            StatusCode::NOT_FOUND,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn movie_meta_available_from_jellyfin() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let jelly = jellyfin().await;
    let Some(s) = setup("movie_meta_available_from_jellyfin", &tmdb, Some(&jelly)).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    let (status, body) = meta(&s.app, &s.key, MATRIX_IMDB).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["meta"]["behaviorHints"]["tivio"]["available"], true);
    // A title no source holds is not available.
    let mut other = matrix_details();
    other["id"] = json!(604);
    other["imdb_id"] = json!("tt0234215");
    Mock::given(method("GET"))
        .and(path("/3/movie/604"))
        .respond_with(ResponseTemplate::new(200).set_body_json(other))
        .mount(&tmdb)
        .await;
    let (_, body) = meta(&s.app, &s.key, "tmdb:604").await;
    assert_eq!(body["meta"]["behaviorHints"]["tivio"]["available"], false);
}

#[tokio::test]
async fn movie_meta_switch_off_is_404() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let Some(s) = setup("movie_meta_switch_off_is_404", &tmdb, None).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    set_serve_meta(&s.pool, false).await;
    assert_eq!(
        meta(&s.app, &s.key, MATRIX_IMDB).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, manifest) = get(&s.app, format!("/addon/{}/manifest.json", s.key)).await;
    assert_eq!(manifest["resources"], json!(["stream"]));
    set_serve_meta(&s.pool, true).await;
    let (_, manifest) = get(&s.app, format!("/addon/{}/manifest.json", s.key)).await;
    assert_eq!(
        manifest["resources"][1],
        json!({"name": "meta", "types": ["movie", "series"],
               "idPrefixes": ["tt", "tmdb:", "tvdb:"]})
    );
    // An unknown key learns nothing.
    assert_eq!(
        meta(&s.app, "nope", MATRIX_IMDB).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn movie_meta_tmdb_down_serves_last_good() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let Some(s) = setup("movie_meta_tmdb_down_serves_last_good", &tmdb, None).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    let (status, first) = meta(&s.app, &s.key, "tmdb:603").await;
    assert_eq!(status, StatusCode::OK);
    // TMDB breaks and the 24 h cache is over: the last good content stays.
    tmdb.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    tivio::movie_meta::expire_fresh("tmdb:603");
    let (status, again) = meta(&s.app, &s.key, "tmdb:603").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again, first);
    // Never seen: TMDB failing is no "not found", 503 (try again soon).
    let (status, _) = meta(&s.app, &s.key, "tmdb:999").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn movie_meta_bad_key_serves_last_good() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let Some(s) = setup("movie_meta_bad_key_serves_last_good", &tmdb, None).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    let (status, first) = meta(&s.app, &s.key, "tmdb:603").await;
    assert_eq!(status, StatusCode::OK);
    // The central key becomes invalid (401) once the 24 h cache is over:
    // the last good content stays, no 404.
    tmdb.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&tmdb)
        .await;
    tivio::movie_meta::expire_fresh("tmdb:603");
    let (status, again) = meta(&s.app, &s.key, "tmdb:603").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again, first);
    // Never seen: 404, not 5xx.
    let (status, _) = meta(&s.app, &s.key, "tmdb:999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A movie the search gives as `tt…` (TMDB's `external_ids`) that TMDB's
/// IMDb lookup (`/3/find`) does not find again: the meta follows the
/// mapping the search stored, not 404.
#[tokio::test]
async fn movie_meta_search_imdb_id_resolves_without_find() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let (id, imdb) = (880_301u64, "tt0880301");
    Mock::given(method("GET"))
        .and(path("/3/search/movie"))
        .and(query_param("query", "Nicht auffindbar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": id, "title": "Nicht auffindbar", "release_date": "2001-01-01"}
        ]})))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}/external_ids")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": id, "imdb_id": imdb})))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{imdb}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [], "tv_results": []})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id, "imdb_id": imdb, "title": "Nicht auffindbar", "release_date": "2001-01-01"
        })))
        .mount(&tmdb)
        .await;
    let Some(s) = setup(
        "movie_meta_search_imdb_id_resolves_without_find",
        &tmdb,
        None,
    )
    .await
    else {
        return;
    };
    tivio::movie_meta::forget_all();
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = $1")
        .bind(id as i64)
        .execute(&s.pool)
        .await
        .unwrap();
    let (status, search) = get(
        &s.app,
        format!(
            "/addon/{}/catalog/movie/tivio-search/search=Nicht%20auffindbar.json",
            s.key
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(search["metas"][0]["id"], imdb, "{search}");
    let (status, body) = meta(&s.app, &s.key, imdb).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], imdb);
    assert_eq!(body["meta"]["name"], "Nicht auffindbar");
    assert_eq!(body["meta"]["imdb_id"], imdb);
}

/// The stored mapping names a movie TMDB does not know (404 for its
/// details): TMDB's IMDb lookup (`/3/find`) is the next way, not 404.
#[tokio::test]
async fn movie_meta_stored_tmdb_unknown_asks_find() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_matrix().await;
    let Some(s) = setup("movie_meta_stored_tmdb_unknown_asks_find", &tmdb, None).await else {
        return;
    };
    tivio::movie_meta::forget_all();
    // 880399 is unknown to the mock (404).
    sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, checked_at)
         VALUES ('movie', 880399, $1, now())
         ON CONFLICT (kind, tmdb) DO UPDATE SET imdb = EXCLUDED.imdb, checked_at = now()",
    )
    .bind(MATRIX_IMDB)
    .execute(&s.pool)
    .await
    .unwrap();
    let (status, body) = meta(&s.app, &s.key, MATRIX_IMDB).await;
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = 880399")
        .execute(&s.pool)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], MATRIX_IMDB);
    let found = tmdb
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == format!("/3/find/{MATRIX_IMDB}"))
        .count();
    assert_eq!(found, 1);
}
