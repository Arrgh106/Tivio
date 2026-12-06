//! The add-on's home-screen catalog rows (`tivio-row-<id>`): the manifest in
//! `position` order, pages of 100 with `tt...` ids, the genre extra and the
//! last good state when TMDB fails.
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
use wiremock::matchers::{method, path, path_regex, query_param};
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

/// The ten builtin rows, all on, in their order; no other rows.
async fn reset_rows(pool: &PgPool) {
    // Collection folders are catalogs of the manifest too.
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.catalog_rows WHERE NOT builtin")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tivio.catalog_rows SET enabled = true")
        .execute(pool)
        .await
        .unwrap();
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
    reset_rows(&pool).await;
    // The lists are cached process-wide: every test starts cold.
    for row in tivio::catalog::rows(&pool).await.unwrap() {
        tivio::catalog::forget_row(&row.id);
    }
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb BETWEEN 7000000 AND 7999999")
        .execute(&pool)
        .await
        .unwrap();
    set_switch(&pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
    set_switch(&pool, tivio::tivio_settings::SERVE_CATALOGS, true).await;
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

async fn manifest(s: &Setup) -> Value {
    let (status, body) = get(&s.app, format!("/addon/{}/manifest.json", s.key)).await;
    assert_eq!(status, StatusCode::OK);
    body
}

fn imdb_of(tmdb: u64) -> String {
    format!("tt{tmdb:07}")
}

/// Twenty titles with the ids `base + 1 + 20 * (page - 1) ..` on a page.
fn results(base: u64, page: u64, series: bool) -> Value {
    let name = if series { "name" } else { "title" };
    let items: Vec<Value> = (0..20)
        .map(|i| {
            let id = base + 20 * (page - 1) + i + 1;
            json!({"id": id, name: format!("Titel {id}"), "poster_path": "/p.jpg"})
        })
        .collect();
    json!({"results": items})
}

/// `external_ids` of every title in 7000001..7000999 (`tt` + the id).
async fn mount_ids(tmdb: &MockServer, series: bool) {
    let kind = if series { "tv" } else { "movie" };
    Mock::given(method("GET"))
        .and(path_regex(format!(r"^/3/{kind}/7\d{{6}}/external_ids$")))
        .respond_with(|req: &wiremock::Request| {
            let id: u64 = req.url.path().split('/').nth(3).unwrap().parse().unwrap();
            ResponseTemplate::new(200).set_body_json(json!({"id": id, "imdb_id": imdb_of(id)}))
        })
        .mount(tmdb)
        .await;
}

async fn mount_pages(tmdb: &MockServer, path_: &str, pages: std::ops::RangeInclusive<u64>) {
    for page in pages {
        Mock::given(method("GET"))
            .and(path(path_))
            .and(query_param("page", page.to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(results(7_000_000, page, false)))
            .mount(tmdb)
            .await;
    }
}

fn row_uri(s: &Setup, row: &str, extra: &str) -> String {
    if extra.is_empty() {
        format!("/addon/{}/catalog/movie/tivio-row-{row}.json", s.key)
    } else {
        format!(
            "/addon/{}/catalog/movie/tivio-row-{row}/{extra}.json",
            s.key
        )
    }
}

#[tokio::test]
async fn default_rows_in_manifest_in_order() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/genre/movie/list"))
        .and(query_param("language", "de-DE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"genres": [{"id": 28, "name": "Action"}, {"id": 878, "name": "Science Fiction"}]}),
        ))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/genre/tv/list"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"genres": [{"id": 18, "name": "Drama"}]})),
        )
        .mount(&tmdb)
        .await;
    let Some(s) = setup("default_rows_in_manifest_in_order", &tmdb).await else {
        return;
    };
    let m = manifest(&s).await;
    let catalogs = m["catalogs"].as_array().unwrap();
    let rows: Vec<(&str, &str, &str)> = catalogs
        .iter()
        .filter(|c| c["id"] != "tivio-search")
        .map(|c| {
            (
                c["type"].as_str().unwrap(),
                c["id"].as_str().unwrap(),
                c["name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("movie", "tivio-row-movie-trending", "Im Trend"),
            ("movie", "tivio-row-movie-popular", "Beliebte Filme"),
            ("movie", "tivio-row-movie-now-playing", "Neu im Kino"),
            ("movie", "tivio-row-movie-upcoming", "Demnächst"),
            ("movie", "tivio-row-movie-top-rated", "Bestbewertete Filme"),
            ("series", "tivio-row-series-trending", "Serien im Trend"),
            ("series", "tivio-row-series-popular", "Beliebte Serien"),
            (
                "series",
                "tivio-row-series-on-the-air",
                "Neue und laufende Serien"
            ),
            ("series", "tivio-row-series-airing-today", "Heute im TV"),
            (
                "series",
                "tivio-row-series-top-rated",
                "Bestbewertete Serien"
            ),
        ]
    );
    assert_eq!(
        catalogs[0]["extra"],
        json!([
            {"name": "skip"},
            {"name": "genre", "options": ["Action", "Science Fiction"]}
        ])
    );
    // The date-window rows offer no genre.
    for i in [2, 3, 7, 8] {
        assert_eq!(catalogs[i]["extra"], json!([{"name": "skip"}]), "{i}");
    }
    assert_eq!(catalogs[5]["extra"][1]["options"], json!(["Drama"]));
    // The searches stay (two of them, after the rows).
    assert_eq!(
        catalogs
            .iter()
            .filter(|c| c["id"] == "tivio-search")
            .count(),
        2
    );
}

#[tokio::test]
async fn disabled_row_not_in_manifest() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let Some(s) = setup("disabled_row_not_in_manifest", &tmdb).await else {
        return;
    };
    sqlx::query("UPDATE tivio.catalog_rows SET enabled = false WHERE id = 'movie-popular'")
        .execute(&s.pool)
        .await
        .unwrap();
    let m = manifest(&s).await;
    let ids: Vec<&str> = m["catalogs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"tivio-row-movie-popular"), "{ids:?}");
    assert!(ids.contains(&"tivio-row-movie-trending"));
    // A disabled row answers the empty list, TMDB is not asked.
    let (status, body) = get(&s.app, row_uri(&s, "movie-popular", "")).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    assert!(
        !tmdb
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.url.path().contains("popular"))
    );
    // Catalogs off: no rows at all.
    set_switch(&s.pool, tivio::tivio_settings::SERVE_CATALOGS, false).await;
    assert_eq!(manifest(&s).await["catalogs"], json!([]));
    let (_, body) = get(&s.app, row_uri(&s, "movie-trending", "")).await;
    assert_eq!(body, json!({"metas": []}));
}

#[tokio::test]
async fn row_page_has_100_tt_ids_skip_100_next() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/trending/movie/week", 1..=10).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("row_page_has_100_tt_ids_skip_100_next", &tmdb).await else {
        return;
    };
    let (status, first) = get(&s.app, row_uri(&s, "movie-trending", "")).await;
    assert_eq!(status, StatusCode::OK);
    let metas = first["metas"].as_array().unwrap();
    assert_eq!(metas.len(), 100, "{first}");
    assert_eq!(metas[0]["id"], "tt7000001");
    assert_eq!(metas[0]["type"], "movie");
    assert_eq!(metas[0]["name"], "Titel 7000001");
    assert_eq!(metas[99]["id"], "tt7000100");
    let (_, next) = get(&s.app, row_uri(&s, "movie-trending", "skip=100")).await;
    let metas = next["metas"].as_array().unwrap();
    assert_eq!(metas.len(), 100);
    assert_eq!(metas[0]["id"], "tt7000101");
    assert_eq!(metas[99]["id"], "tt7000200");
    // A row of another type, an unknown row and an unknown key are empty.
    for uri in [
        format!(
            "/addon/{}/catalog/series/tivio-row-movie-trending.json",
            s.key
        ),
        row_uri(&s, "nonsense", ""),
        "/addon/unknown/catalog/movie/tivio-row-movie-trending.json".to_owned(),
    ] {
        let (status, body) = get(&s.app, uri).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    }
}

#[tokio::test]
async fn genre_extra_filters() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/genre/movie/list"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"genres": [{"id": 28, "name": "Action"}, {"id": 878, "name": "Science Fiction"}]}),
        ))
        .mount(&tmdb)
        .await;
    for page in 1..=5_u64 {
        Mock::given(method("GET"))
            .and(path("/3/discover/movie"))
            .and(query_param("with_genres", "878"))
            .and(query_param("page", page.to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(results(7_100_000, page, false)))
            .mount(&tmdb)
            .await;
    }
    Mock::given(method("GET"))
        .and(path_regex(r"^/3/movie/71\d{5}/external_ids$"))
        .respond_with(|req: &wiremock::Request| {
            let id: u64 = req.url.path().split('/').nth(3).unwrap().parse().unwrap();
            ResponseTemplate::new(200).set_body_json(json!({"id": id, "imdb_id": imdb_of(id)}))
        })
        .mount(&tmdb)
        .await;
    let Some(s) = setup("genre_extra_filters", &tmdb).await else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb BETWEEN 7100000 AND 7100999")
        .execute(&s.pool)
        .await
        .unwrap();
    let (_, body) = get(
        &s.app,
        row_uri(&s, "movie-popular", "genre=Science%20Fiction"),
    )
    .await;
    let metas = body["metas"].as_array().unwrap();
    assert_eq!(metas.len(), 100, "{body}");
    assert_eq!(metas[0]["id"], "tt7100001");
    // An unknown genre name is the empty list.
    let (status, body) = get(&s.app, row_uri(&s, "movie-popular", "genre=Nope")).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
}

#[tokio::test]
async fn template_rows_ask_discover() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("primary_release_date.gte", "1990-01-01"))
        .and(query_param("primary_release_date.lte", "1999-12-31"))
        .and(query_param("with_original_language", "ko"))
        .and(query_param("with_watch_providers", "8|337"))
        .and(query_param("watch_region", "DE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(results(7_200_000, 1, false)))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/3/movie/72\d{5}/external_ids$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 1, "imdb_id": null})))
        .mount(&tmdb)
        .await;
    let Some(s) = setup("template_rows_ask_discover", &tmdb).await else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb BETWEEN 7200000 AND 7200999")
        .execute(&s.pool)
        .await
        .unwrap();
    // One row combining the parameters of the four templates is not what
    // the admin page creates, but the parameters are independent.
    sqlx::query(
        "INSERT INTO tivio.catalog_rows (id, kind, template, params, name, position, builtin)
         VALUES ('t-year', 'movie', 'year', $1, 'Neunziger', 50, false)",
    )
    .bind(json!({"year_from": 1990, "year_to": 1999, "language": "ko", "providers": [8, 337]}))
    .execute(&s.pool)
    .await
    .unwrap();
    let (_, body) = get(&s.app, row_uri(&s, "t-year", "")).await;
    let metas = body["metas"].as_array().unwrap();
    assert_eq!(metas[0]["id"], "tmdb:7200001", "{body}");
    assert!(!metas.is_empty());
}

#[tokio::test]
async fn tmdb_down_serves_last_good_page() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    // Five pages once, then TMDB fails.
    for page in 1..=5_u64 {
        Mock::given(method("GET"))
            .and(path("/3/movie/top_rated"))
            .and(query_param("page", page.to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(results(7_300_000, page, false)))
            .up_to_n_times(1)
            .mount(&tmdb)
            .await;
    }
    // The list ends after page 5 (TMDB answers no titles past its end).
    for page in 6..=10_u64 {
        Mock::given(method("GET"))
            .and(path("/3/movie/top_rated"))
            .and(query_param("page", page.to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": []})))
            .up_to_n_times(1)
            .mount(&tmdb)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/3/movie/top_rated"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/3/movie/73\d{5}/external_ids$"))
        .respond_with(|req: &wiremock::Request| {
            let id: u64 = req.url.path().split('/').nth(3).unwrap().parse().unwrap();
            ResponseTemplate::new(200).set_body_json(json!({"id": id, "imdb_id": imdb_of(id)}))
        })
        .mount(&tmdb)
        .await;
    let Some(s) = setup("tmdb_down_serves_last_good_page", &tmdb).await else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb BETWEEN 7300000 AND 7300999")
        .execute(&s.pool)
        .await
        .unwrap();
    let state = common::state(
        &common::db_url("tmdb_down_serves_last_good_page").unwrap(),
        "http://127.0.0.1:9",
    )
    .await;
    let mut state = state;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    let rows = tivio::catalog::rows(&s.pool).await.unwrap();
    let row = rows.iter().find(|r| r.id == "movie-top-rated").unwrap();
    let now = std::time::Instant::now();
    let good = tivio::catalog::page_at(&state, row, 0, None, "de-DE", now).await;
    assert_eq!(good["metas"].as_array().unwrap().len(), 100, "{good}");
    // Within 3 h: the cache answers. Later: TMDB fails, the last good one
    // is served up to 7 days, then the empty list.
    let hours = |h: u64| now + std::time::Duration::from_secs(h * 3600);
    assert_eq!(
        tivio::catalog::page_at(&state, row, 0, None, "de-DE", hours(2)).await,
        good
    );
    assert_eq!(
        tivio::catalog::page_at(&state, row, 0, None, "de-DE", hours(4)).await,
        good
    );
    assert_eq!(
        tivio::catalog::page_at(&state, row, 0, None, "de-DE", hours(24 * 6)).await,
        good
    );
    assert_eq!(
        tivio::catalog::page_at(&state, row, 0, None, "de-DE", hours(24 * 8)).await,
        json!({"metas": []})
    );
}

#[tokio::test]
async fn tmdb_down_without_last_good_is_empty_200() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let Some(s) = setup("tmdb_down_without_last_good_is_empty_200", &tmdb).await else {
        return;
    };
    sqlx::query(
        "INSERT INTO tivio.catalog_rows (id, kind, template, params, name, position, builtin)
         VALUES ('t-down', 'movie', 'year', '{\"year_from\": 1801}', 'Nie gelaufen', 51, false)",
    )
    .execute(&s.pool)
    .await
    .unwrap();
    let (status, body) = get(&s.app, row_uri(&s, "t-down", "")).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
}

#[tokio::test]
async fn same_title_same_id_as_trakt_form() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/trending/tv/week"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 7400001, "name": "Breaking Bad", "first_air_date": "2008-01-20"}
        ]})))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/7400001/external_ids"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": 7400001, "imdb_id": "tt0903747", "tvdb_id": 81189})),
        )
        .mount(&tmdb)
        .await;
    let Some(s) = setup("same_title_same_id_as_trakt_form", &tmdb).await else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = 7400001")
        .execute(&s.pool)
        .await
        .unwrap();
    let (_, body) = get(
        &s.app,
        format!(
            "/addon/{}/catalog/series/tivio-row-series-trending.json",
            s.key
        ),
    )
    .await;
    let id = body["metas"][0]["id"].as_str().unwrap();
    // The form progress and the sync use for the title: `tt...`.
    assert_eq!(id, "tt0903747");
    assert_eq!(body["metas"][0]["type"], "series");
    let state = common::state(
        &common::db_url("same_title_same_id_as_trakt_form").unwrap(),
        "http://127.0.0.1:9",
    )
    .await;
    let mut state = state;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    assert_eq!(
        tivio::tmdb_discover::stremio_id(&state, Kind::Series, 7400001).await,
        id
    );
}

async fn state_for(test: &str, tmdb: &MockServer) -> tivio::AppState {
    let mut state = common::state(&common::db_url(test).unwrap(), "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state
}

fn count(reqs: Vec<wiremock::Request>, p: &str) -> usize {
    reqs.iter().filter(|r| r.url.path() == p).count()
}

#[tokio::test]
async fn genre_on_date_window_row_is_ignored() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/movie/now_playing", 1..=5).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("genre_on_date_window_row_is_ignored", &tmdb).await else {
        return;
    };
    let (_, body) = get(&s.app, row_uri(&s, "movie-now-playing", "genre=Action")).await;
    assert_eq!(body["metas"].as_array().unwrap().len(), 100, "{body}");
    let reqs = tmdb.received_requests().await.unwrap();
    assert!(!reqs.iter().any(|r| r.url.path().contains("discover")));
}

#[tokio::test]
async fn skip_past_list_end_is_empty() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/trending/movie/week", 1..=30).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("skip_past_list_end_is_empty", &tmdb).await else {
        return;
    };
    // A row holds at most 500 titles (25 TMDB pages): page 26 is never asked.
    let (_, last) = get(&s.app, row_uri(&s, "movie-trending", "skip=400")).await;
    let metas = last["metas"].as_array().unwrap();
    assert_eq!(metas.len(), 100, "{last}");
    assert_eq!(metas[0]["id"], "tt7000401");
    assert_eq!(metas[99]["id"], "tt7000500");
    let (_, tail) = get(&s.app, row_uri(&s, "movie-trending", "skip=498")).await;
    assert_eq!(tail["metas"].as_array().unwrap().len(), 2, "{tail}");
    let reqs = tmdb.received_requests().await.unwrap();
    assert!(
        !reqs
            .iter()
            .any(|r| r.url.query().unwrap_or_default().contains("page=26")),
    );
    let before = reqs.len();
    for skip in ["500", "10000", "50000"] {
        let (status, body) = get(
            &s.app,
            row_uri(&s, "movie-trending", &format!("skip={skip}")),
        )
        .await;
        assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    }
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before);
}

/// TMDB repeats titles across pages (its lists move while being read): the
/// row is one list without duplicates, and every `skip` is an exact slice
/// of it (no rounding to TMDB's pages of 20).
#[tokio::test]
async fn pages_are_exact_slices_of_one_list() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    // Pages 1..=10; page 2 repeats the first five titles of page 1.
    for page in 1..=10_u64 {
        let mut body = results(7_000_000, page, false);
        if page == 2 {
            let items = body["results"].as_array_mut().unwrap();
            for (i, item) in items.iter_mut().take(5).enumerate() {
                *item =
                    json!({"id": 7_000_001 + i as u64, "title": "Wieder", "poster_path": "/p.jpg"});
            }
        }
        Mock::given(method("GET"))
            .and(path("/3/movie/popular"))
            .and(query_param("page", page.to_string()))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&tmdb)
            .await;
    }
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("pages_are_exact_slices_of_one_list", &tmdb).await else {
        return;
    };
    let ids = |v: &Value| -> Vec<String> {
        v["metas"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, first) = get(&s.app, row_uri(&s, "movie-popular", "")).await;
    let first = ids(&first);
    assert_eq!(first.len(), 100);
    let (_, second) = get(&s.app, row_uri(&s, "movie-popular", "skip=100")).await;
    let second = ids(&second);
    // 200 titles less the 5 repeated ones.
    assert_eq!(second.len(), 95);
    let mut all = first.clone();
    all.extend(second.clone());
    let distinct: std::collections::HashSet<_> = all.iter().collect();
    assert_eq!(distinct.len(), all.len(), "no title twice");
    // An app that pages by the count it got sends skip=98: exactly
    // titles 98.. of the list, nothing repeated.
    let (_, odd) = get(&s.app, row_uri(&s, "movie-popular", "skip=98")).await;
    assert_eq!(ids(&odd), all[98..].to_vec());
}

/// Concurrent requests for a cold row share one build; a failed build is
/// remembered for a minute.
#[tokio::test]
async fn concurrent_requests_share_one_build() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    for page in 1..=5_u64 {
        Mock::given(method("GET"))
            .and(path("/3/tv/popular"))
            .and(query_param("page", page.to_string()))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(results(7_000_000, page, true))
                    .set_delay(std::time::Duration::from_millis(200)),
            )
            .mount(&tmdb)
            .await;
    }
    mount_ids(&tmdb, true).await;
    Mock::given(method("GET"))
        .and(path("/3/tv/top_rated"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let Some(s) = setup("concurrent_requests_share_one_build", &tmdb).await else {
        return;
    };
    let uri = |row: &str| format!("/addon/{}/catalog/series/tivio-row-{row}.json", s.key);
    let answers =
        futures_util::future::join_all((0..5).map(|_| get(&s.app, uri("series-popular")))).await;
    for (_, body) in &answers {
        assert_eq!(body["metas"].as_array().unwrap().len(), 100, "{body}");
    }
    let first_pages = tmdb
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/3/tv/popular"
                && r.url.query_pairs().any(|(k, v)| k == "page" && v == "1")
        })
        .count();
    assert_eq!(first_pages, 1, "one build for five requests");
    // TMDB fails: one build (its first five pages at once), then the
    // failure is remembered.
    for _ in 0..3 {
        let (status, body) = get(&s.app, uri("series-top-rated")).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    }
    assert_eq!(
        count(tmdb.received_requests().await.unwrap(), "/3/tv/top_rated"),
        5
    );
}

#[tokio::test]
async fn page_cache_follows_row_template() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    for (p, base) in [
        ("/3/movie/popular", 7_600_000),
        ("/3/movie/top_rated", 7_610_000),
    ] {
        for page in 1..=5_u64 {
            Mock::given(method("GET"))
                .and(path(p))
                .and(query_param("page", page.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(results(base, page, false)))
                .mount(&tmdb)
                .await;
        }
    }
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("page_cache_follows_row_template", &tmdb).await else {
        return;
    };
    let state = state_for("page_cache_follows_row_template", &tmdb).await;
    let rows = tivio::catalog::rows(&s.pool).await.unwrap();
    let mut row = rows
        .iter()
        .find(|r| r.id == "movie-popular")
        .unwrap()
        .clone();
    let now = std::time::Instant::now();
    let a = tivio::catalog::page_at(&state, &row, 0, None, "en-US", now).await;
    row.template = "top_rated".to_owned();
    let b = tivio::catalog::page_at(&state, &row, 0, None, "en-US", now).await;
    assert_eq!(a["metas"][0]["id"], "tt7600001");
    assert_eq!(b["metas"][0]["id"], "tt7610001", "{b}");
}

#[tokio::test]
async fn page_with_failed_id_lookup_is_kept_briefly() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/movie/popular", 1..=5).await;
    Mock::given(method("GET"))
        .and(path("/3/movie/7000001/external_ids"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&tmdb)
        .await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("page_with_failed_id_lookup_is_kept_briefly", &tmdb).await else {
        return;
    };
    let state = state_for("page_with_failed_id_lookup_is_kept_briefly", &tmdb).await;
    let rows = tivio::catalog::rows(&s.pool).await.unwrap();
    let row = rows.iter().find(|r| r.id == "movie-popular").unwrap();
    let now = std::time::Instant::now();
    let at = |secs: u64| now + std::time::Duration::from_secs(secs);
    let first = tivio::catalog::page_at(&state, row, 0, None, "de-DE", now).await;
    assert_eq!(first["metas"][0]["id"], "tmdb:7000001", "{first}");
    let asked = tmdb.received_requests().await.unwrap().len();
    // Kept for a minute (no TMDB request), then built again.
    let again = tivio::catalog::page_at(&state, row, 0, None, "de-DE", at(30)).await;
    assert_eq!(again, first);
    assert_eq!(tmdb.received_requests().await.unwrap().len(), asked);
    let later = tivio::catalog::page_at(&state, row, 0, None, "de-DE", at(61)).await;
    assert_eq!(later["metas"][0]["id"], "tt7000001", "{later}");
    // Complete now: kept for hours.
    let asked = tmdb.received_requests().await.unwrap().len();
    let kept = tivio::catalog::page_at(&state, row, 0, None, "de-DE", at(3600)).await;
    assert_eq!(kept, later);
    assert_eq!(tmdb.received_requests().await.unwrap().len(), asked);
}

/// A cold row asks TMDB only for what its first page needs (five TMDB
/// pages); the next page extends the same list.
#[tokio::test]
async fn first_page_asks_only_five_tmdb_pages() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/movie/popular", 1..=30).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("first_page_asks_only_five_tmdb_pages", &tmdb).await else {
        return;
    };
    let (_, first) = get(&s.app, row_uri(&s, "movie-popular", "")).await;
    assert_eq!(first["metas"].as_array().unwrap().len(), 100);
    let reqs = tmdb.received_requests().await.unwrap();
    assert_eq!(count(reqs.clone(), "/3/movie/popular"), 5);
    let lookups = reqs
        .iter()
        .filter(|r| r.url.path().ends_with("/external_ids"))
        .count();
    assert_eq!(lookups, 100);
    let (_, second) = get(&s.app, row_uri(&s, "movie-popular", "skip=100")).await;
    assert_eq!(second["metas"][0]["id"], "tt7000101");
    assert_eq!(
        count(tmdb.received_requests().await.unwrap(), "/3/movie/popular"),
        10
    );
}

/// A list cut short by a TMDB failure is kept as far as it got, and the
/// failure is remembered: the next requests do not ask TMDB again.
#[tokio::test]
async fn cut_short_list_is_recorded() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/movie/top_rated", 1..=5).await;
    Mock::given(method("GET"))
        .and(path("/3/movie/top_rated"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("cut_short_list_is_recorded", &tmdb).await else {
        return;
    };
    let (_, first) = get(&s.app, row_uri(&s, "movie-top-rated", "")).await;
    assert_eq!(first["metas"].as_array().unwrap().len(), 100);
    for _ in 0..3 {
        let (status, body) = get(&s.app, row_uri(&s, "movie-top-rated", "skip=100")).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    }
    // Pages 1-5, then one failed chunk (pages 6-10 at once), and no more.
    assert_eq!(
        count(
            tmdb.received_requests().await.unwrap(),
            "/3/movie/top_rated"
        ),
        10
    );
    let (_, again) = get(&s.app, row_uri(&s, "movie-top-rated", "")).await;
    assert_eq!(again, first);
}

/// Switching the catalogs on warms every enabled row up: afterwards the
/// first pages are answered without asking TMDB.
#[tokio::test]
async fn warm_up_builds_first_pages() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    for p in [
        "/3/trending/movie/week",
        "/3/movie/popular",
        "/3/movie/now_playing",
        "/3/movie/upcoming",
        "/3/movie/top_rated",
    ] {
        mount_pages(&tmdb, p, 1..=5).await;
    }
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("warm_up_builds_first_pages", &tmdb).await else {
        return;
    };
    sqlx::query("UPDATE tivio.catalog_rows SET enabled = (kind = 'movie')")
        .execute(&s.pool)
        .await
        .unwrap();
    let state = state_for("warm_up_builds_first_pages", &tmdb).await;
    tivio::catalog::warm_up(state).await;
    let before = tmdb.received_requests().await.unwrap().len();
    assert!(before >= 25, "{before}");
    for row in ["movie-trending", "movie-popular", "movie-top-rated"] {
        let (_, body) = get(&s.app, row_uri(&s, row, "")).await;
        assert_eq!(body["metas"].as_array().unwrap().len(), 100, "{row}");
    }
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before);
}

/// After the server's start the first pages are prepared only while the
/// catalogs are served.
#[tokio::test]
async fn warm_up_at_start_only_while_catalogs_are_served() {
    let _lock = LOCK.lock().await;
    let test = "warm_up_at_start_only_while_catalogs_are_served";
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/movie/popular", 1..=5).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup(test, &tmdb).await else {
        return;
    };
    sqlx::query("UPDATE tivio.catalog_rows SET enabled = (id = 'movie-popular')")
        .execute(&s.pool)
        .await
        .unwrap();
    set_switch(&s.pool, tivio::tivio_settings::SERVE_CATALOGS, false).await;
    let state = state_for(test, &tmdb).await;
    assert!(!tivio::catalog::warm_up_at_start(state.clone()).await);
    assert!(tmdb.received_requests().await.unwrap().is_empty());
    set_switch(&s.pool, tivio::tivio_settings::SERVE_CATALOGS, true).await;
    assert!(tivio::catalog::warm_up_at_start(state).await);
    let reqs = tmdb.received_requests().await.unwrap();
    assert_eq!(count(reqs.clone(), "/3/movie/popular"), 5);
    let before = reqs.len();
    let (_, body) = get(&s.app, row_uri(&s, "movie-popular", "")).await;
    assert_eq!(body["metas"].as_array().unwrap().len(), 100);
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before);
}

/// TMDB slow: the manifest waits at most about two seconds for the genre
/// options, leaves them out while never known, and has them once the slow
/// answer is in.
#[tokio::test]
async fn manifest_waits_briefly_for_genres() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    for kind in ["movie", "tv"] {
        Mock::given(method("GET"))
            .and(path(format!("/3/genre/{kind}/list")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"genres": [{"id": 18, "name": "Drama"}]}))
                    .set_delay(std::time::Duration::from_secs(3)),
            )
            .mount(&tmdb)
            .await;
    }
    let Some(s) = setup("manifest_waits_briefly_for_genres", &tmdb).await else {
        return;
    };
    set_central_language(&s.pool, Some("fr-SLOW")).await;
    let start = std::time::Instant::now();
    let m = manifest(&s).await;
    assert!(
        start.elapsed() < std::time::Duration::from_millis(2800),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        m["catalogs"][0]["extra"],
        json!([{"name": "skip"}, {"name": "genre"}])
    );
    // The slow answer has arrived meanwhile and is used.
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let m = manifest(&s).await;
    assert_eq!(m["catalogs"][0]["extra"][1]["options"], json!(["Drama"]));
    set_central_language(&s.pool, None).await;
}

/// TMDB fails after the genre lists were known once: the manifest keeps the
/// last known options (its content stays stable).
#[tokio::test]
async fn manifest_keeps_last_known_genre_options() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    for kind in ["movie", "tv"] {
        Mock::given(method("GET"))
            .and(path(format!("/3/genre/{kind}/list")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"genres": [{"id": 35, "name": "Komödie"}]})),
            )
            .up_to_n_times(1)
            .mount(&tmdb)
            .await;
    }
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let Some(s) = setup("manifest_keeps_last_known_genre_options", &tmdb).await else {
        return;
    };
    set_central_language(&s.pool, Some("pt-LAST")).await;
    let first = manifest(&s).await;
    assert_eq!(
        first["catalogs"][0]["extra"][1]["options"],
        json!(["Komödie"])
    );
    // The day's cache runs out; TMDB now fails.
    tivio::tmdb_discover::expire_list_caches();
    let second = manifest(&s).await;
    assert_eq!(second["catalogs"], first["catalogs"]);
    assert!(
        tmdb.received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/3/genre/movie/list")
            .count()
            >= 2
    );
    set_central_language(&s.pool, None).await;
}

/// Catalogs off (info on): the manifest and every catalog route answer
/// without a single TMDB request.
#[tokio::test]
async fn catalogs_off_asks_tmdb_nothing() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let Some(s) = setup("catalogs_off_asks_tmdb_nothing", &tmdb).await else {
        return;
    };
    set_switch(&s.pool, tivio::tivio_settings::SERVE_CATALOGS, false).await;
    let m = manifest(&s).await;
    assert_eq!(m["catalogs"], json!([]));
    for uri in [
        row_uri(&s, "movie-trending", ""),
        row_uri(&s, "movie-popular", "genre=Action"),
        format!(
            "/addon/{}/catalog/movie/tivio-search/search=matrix.json",
            s.key
        ),
        format!(
            "/addon/{}/catalog/movie/tivio-coll-{}.json",
            s.key,
            uuid::Uuid::new_v4()
        ),
    ] {
        let (status, body) = get(&s.app, uri).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    }
    assert!(tmdb.received_requests().await.unwrap().is_empty());
}

/// A row past its 3 hours is served at once from the stale list; one
/// rebuild runs in the background and its list is served once it is ready.
#[tokio::test]
async fn stale_row_is_served_at_once_and_rebuilt_in_the_background() {
    let _lock = LOCK.lock().await;
    let test = "stale_row_is_served_at_once_and_rebuilt_in_the_background";
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/movie/popular", 1..=5).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup(test, &tmdb).await else {
        return;
    };
    let state = state_for(test, &tmdb).await;
    let rows = tivio::catalog::rows(&s.pool).await.unwrap();
    let row = rows.iter().find(|r| r.id == "movie-popular").unwrap();
    let now = std::time::Instant::now();
    let old = tivio::catalog::page_at(&state, row, 0, None, "de-DE", now).await;
    assert_eq!(old["metas"][0]["id"], "tt7000001", "{old}");

    // TMDB has other titles now, and answers slowly (a client of its own:
    // the first one cached its pages).
    let slow = MockServer::start().await;
    for page in 1..=5 {
        Mock::given(method("GET"))
            .and(path("/3/movie/popular"))
            .and(query_param("page", page.to_string()))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(results(7_100_000, page, false))
                    .set_delay(std::time::Duration::from_millis(1500)),
            )
            .mount(&slow)
            .await;
    }
    mount_ids(&slow, false).await;
    let state = state_for(test, &slow).await;
    let later = now + std::time::Duration::from_secs(4 * 3600);
    let started = std::time::Instant::now();
    let stale = tivio::catalog::page_at(&state, row, 0, None, "de-DE", later).await;
    let waited = started.elapsed();
    assert_eq!(stale, old);
    assert!(
        waited < std::time::Duration::from_millis(1000),
        "{waited:?}"
    );
    // Meanwhile: the stale list again, no second rebuild.
    assert_eq!(
        tivio::catalog::page_at(&state, row, 0, None, "de-DE", later).await,
        old
    );
    let mut new = old.clone();
    for _ in 0..150 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        new = tivio::catalog::page_at(&state, row, 0, None, "de-DE", later).await;
        if new != old {
            break;
        }
    }
    assert_eq!(new["metas"][0]["id"], "tt7100001", "{new}");
    assert_eq!(new["metas"].as_array().unwrap().len(), 100);
    assert_eq!(
        count(slow.received_requests().await.unwrap(), "/3/movie/popular"),
        5
    );
}
