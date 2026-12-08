//! Seasonal collections: the window rule (`MM-DD`, over the year change),
//! the folder catalogs `tivio-coll-<folder id>` in the manifest (only for
//! active collections) and the folder pages (included titles first, then the
//! rule's result without excluded and duplicate titles).
//!
//! The collections and the switches are global rows, so the tests run one at
//! a time ([`LOCK`]).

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
    state: tivio::AppState,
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
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(&pool)
        .await
        .unwrap();
    set_central_language(&pool, None).await;
    reset_rows(&pool).await;
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb BETWEEN 7000000 AND 7999999")
        .execute(&pool)
        .await
        .unwrap();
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
        app: tivio::app(state.clone(), Router::new()),
        state,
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

fn d(y: i16, m: i8, day: i8) -> jiff::civil::Date {
    jiff::civil::date(y, m, day)
}

#[test]
fn in_window_cases() {
    use tivio::central_collections::in_window;
    // Over the year change, both ends inclusive.
    let winter = (Some("12-01"), Some("01-06"));
    for (m, day, want) in [
        (11, 30, false),
        (12, 1, true),
        (12, 31, true),
        (1, 1, true),
        (1, 6, true),
        (1, 7, false),
        (6, 15, false),
    ] {
        assert_eq!(
            in_window(winter.0, winter.1, d(2027, m, day)),
            want,
            "{m:02}-{day:02}"
        );
    }
    // Inside one year.
    for (m, day, want) in [
        (9, 30, false),
        (10, 1, true),
        (10, 31, true),
        (11, 1, false),
    ] {
        assert_eq!(
            in_window(Some("10-01"), Some("10-31"), d(2026, m, day)),
            want,
            "{m:02}-{day:02}"
        );
    }
    // No window: always. Half a window or garbage never matches by accident.
    assert!(in_window(None, None, d(2026, 7, 4)));
    assert!(!in_window(Some("12-01"), None, d(2026, 12, 2)));
    assert!(!in_window(Some("13-45"), Some("01-06"), d(2026, 1, 2)));
    // 29 February exists only in leap years but is a valid `MM-DD`.
    assert!(in_window(Some("02-28"), Some("02-29"), d(2028, 2, 29)));
}

/// Today as the server counts it (the configured zone).
fn today() -> jiff::civil::Date {
    let zone = tivio::time::zone(tivio::time::DEFAULT_TIMEZONE).unwrap();
    jiff::Timestamp::now().to_zoned(zone).date()
}

fn mmdd(date: jiff::civil::Date) -> String {
    format!("{:02}-{:02}", date.month(), date.day())
}

/// A collection (one movie folder) and its folder id.
/// Leaves no collection behind (other tests count the manifest's catalogs).
async fn clear(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(pool)
        .await
        .unwrap();
}

async fn collection(
    pool: &PgPool,
    title: &str,
    window: Option<(String, String)>,
    rule: Value,
    include: &[&str],
    exclude: &[&str],
) -> uuid::Uuid {
    let (start, end) = window.unzip();
    let id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collections (title, window_start, window_end)
         VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(title)
    .bind(start)
    .bind(end)
    .fetch_one(pool)
    .await
    .unwrap();
    let folder: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_folders (collection_id, title)
         VALUES ($1, $2) RETURNING id",
    )
    .bind(id)
    .bind(format!("Ordner {title}"))
    .fetch_one(pool)
    .await
    .unwrap();
    add_row(
        pool,
        folder,
        &format!("Ordner {title}"),
        "movie",
        rule,
        include,
        exclude,
        0,
    )
    .await;
    folder
}

/// A row of `folder` and its id.
#[allow(clippy::too_many_arguments)]
async fn add_row(
    pool: &PgPool,
    folder: uuid::Uuid,
    title: &str,
    kind: &str,
    rule: Value,
    include: &[&str],
    exclude: &[&str],
    position: i32,
) -> uuid::Uuid {
    sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_rows
             (folder_id, title, kind, rule, include, exclude, position)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(folder)
    .bind(title)
    .bind(kind)
    .bind(rule)
    .bind(include.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    .bind(exclude.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    .bind(position)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn folder_uri(s: &Setup, folder: uuid::Uuid, extra: &str) -> String {
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!("/{extra}")
    };
    format!(
        "/addon/{}/catalog/movie/tivio-coll-{folder}{extra}.json",
        s.key
    )
}

fn ids_of(page: &Value) -> Vec<&str> {
    page["metas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn inactive_collection_not_in_manifest() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    let Some(s) = setup("inactive_collection_not_in_manifest", &tmdb).await else {
        return;
    };
    let now = today();
    let around = |days: i64| {
        let day = now.checked_add(jiff::Span::new().days(days)).unwrap();
        mmdd(day)
    };
    let always = collection(&s.pool, "Immer", None, json!({}), &[], &[]).await;
    let current = collection(
        &s.pool,
        "Jetzt",
        Some((around(-2), around(2))),
        json!({}),
        &[],
        &[],
    )
    .await;
    let later = collection(
        &s.pool,
        "Spaeter",
        Some((around(100), around(110))),
        json!({}),
        &[],
        &[],
    )
    .await;
    let off = collection(&s.pool, "Aus", None, json!({}), &[], &[]).await;
    sqlx::query("UPDATE tivio.central_collections SET enabled = false WHERE title = 'Aus'")
        .execute(&s.pool)
        .await
        .unwrap();
    let ids = |m: &Value| -> Vec<String> {
        m["catalogs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let m = manifest(&s).await;
    let listed = ids(&m);
    assert!(
        listed.contains(&format!("tivio-coll-{always}")),
        "{listed:?}"
    );
    assert!(listed.contains(&format!("tivio-coll-{current}")));
    assert!(!listed.contains(&format!("tivio-coll-{later}")));
    assert!(!listed.contains(&format!("tivio-coll-{off}")));
    let entry = m["catalogs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == format!("tivio-coll-{always}"))
        .unwrap();
    assert_eq!(entry["type"], "movie");
    assert_eq!(entry["name"], "Ordner Immer");
    assert_eq!(entry["extra"], json!([{"name": "skip"}]));
    // An inactive folder answers the empty list, TMDB is not asked.
    let asked = tmdb.received_requests().await.unwrap().len();
    let (status, body) = get(&s.app, folder_uri(&s, later, "")).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    assert_eq!(tmdb.received_requests().await.unwrap().len(), asked);
    // With "Infos liefern" off no folder is listed.
    set_switch(&s.pool, tivio::tivio_settings::SERVE_SERIES_META, false).await;
    let m = manifest(&s).await;
    assert!(
        !ids(&m).iter().any(|id| id.starts_with("tivio-coll-")),
        "{m}"
    );
    clear(&s.pool).await;
}

/// A row of an inactive collection (switched off, or outside its window)
/// serves nothing, nor does any row while "Infos liefern" is off; TMDB is
/// not asked.
#[tokio::test]
async fn collrow_of_inactive_collection_is_empty() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_folder_tmdb(&tmdb).await;
    let Some(s) = setup("collrow_of_inactive_collection_is_empty", &tmdb).await else {
        return;
    };
    let now = today();
    let around = |days: i64| {
        let day = now.checked_add(jiff::Span::new().days(days)).unwrap();
        mmdd(day)
    };
    let row_of = |folder: uuid::Uuid| {
        let pool = s.pool.clone();
        async move {
            sqlx::query_scalar::<_, uuid::Uuid>(
                "SELECT id FROM tivio.central_collection_rows WHERE folder_id = $1",
            )
            .bind(folder)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let always = collection(&s.pool, "Immer", None, json!({}), &["tt7000500"], &[]).await;
    let later = collection(
        &s.pool,
        "Spaeter",
        Some((around(100), around(110))),
        json!({}),
        &["tt7000500"],
        &[],
    )
    .await;
    let off = collection(&s.pool, "Aus", None, json!({}), &["tt7000500"], &[]).await;
    sqlx::query("UPDATE tivio.central_collections SET enabled = false WHERE title = 'Aus'")
        .execute(&s.pool)
        .await
        .unwrap();
    let (always, later, off) = (row_of(always).await, row_of(later).await, row_of(off).await);
    let empty = json!({"metas": []});
    let asked = tmdb.received_requests().await.unwrap().len();
    for row in [later, off] {
        let (status, body) = get(
            &s.app,
            catalog_uri(&s, "movie", &format!("tivio-collrow-{row}")),
        )
        .await;
        assert_eq!((status, &body), (StatusCode::OK, &empty), "{row}");
    }
    assert_eq!(tmdb.received_requests().await.unwrap().len(), asked);
    // The active one serves (its included title first) ...
    let (_, page) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-collrow-{always}")),
    )
    .await;
    assert_eq!(ids_of(&page)[0], "tt7000500");
    // ... but not while "Infos liefern" is off.
    set_switch(&s.pool, tivio::tivio_settings::SERVE_SERIES_META, false).await;
    let (status, body) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-collrow-{always}")),
    )
    .await;
    assert_eq!((status, body), (StatusCode::OK, empty));
    set_switch(&s.pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
    clear(&s.pool).await;
}

/// Discover pages 1..=5 (ids 7000001..7000100) and the lookups of the
/// included titles: `find` for `tt7000500`, `details` for `7000003`.
async fn mount_folder_tmdb(tmdb: &MockServer) {
    mount_pages(tmdb, "/3/discover/movie", 1..=5).await;
    mount_ids(tmdb, false).await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt7000500"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 7000500, "title": "Eigener Titel", "poster_path": "/e.jpg"}],
            "tv_results": []
        })))
        .mount(tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/7000003"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"id": 7000003, "title": "Titel 7000003", "poster_path": "/p.jpg"}),
        ))
        .mount(tmdb)
        .await;
}

#[tokio::test]
async fn folder_page_includes_first_excludes_removed() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_folder_tmdb(&tmdb).await;
    let Some(s) = setup("folder_page_includes_first_excludes_removed", &tmdb).await else {
        return;
    };
    let folder = collection(
        &s.pool,
        "Weihnachten",
        None,
        json!({"keywords": [207317], "genres": [10751], "sort": "popularity.desc"}),
        &["tt7000500", "tmdb:7000003"],
        &["tt7000002"],
    )
    .await;
    let (status, page) = get(&s.app, folder_uri(&s, folder, "")).await;
    assert_eq!(status, StatusCode::OK);
    let ids = ids_of(&page);
    // Included first, in their order; the excluded title is gone; the
    // included 7000003 is not repeated where the rule found it.
    assert_eq!(
        &ids[..4],
        ["tt7000500", "tt7000003", "tt7000001", "tt7000004"]
    );
    assert!(!ids.contains(&"tt7000002"));
    assert_eq!(ids.iter().filter(|i| **i == "tt7000003").count(), 1);
    assert_eq!(ids.len(), 100);
    assert_eq!(page["metas"][0]["name"], "Eigener Titel");
    assert_eq!(page["metas"][0]["type"], "movie");
    // The rule reached TMDB as a discover query.
    let requests = tmdb.received_requests().await.unwrap();
    let discover = requests
        .iter()
        .find(|r| r.url.path() == "/3/discover/movie")
        .unwrap();
    let query: std::collections::HashMap<_, _> = discover.url.query_pairs().collect();
    assert_eq!(query["with_keywords"], "207317");
    assert_eq!(query["with_genres"], "10751");
    assert_eq!(query["sort_by"], "popularity.desc");
    assert_eq!(query["language"], "de-DE");
    // Cached: a second request does not ask TMDB again.
    let before = tmdb.received_requests().await.unwrap().len();
    let (_, again) = get(&s.app, folder_uri(&s, folder, "")).await;
    assert_eq!(again, page);
    assert_eq!(tmdb.received_requests().await.unwrap().len(), before);
    clear(&s.pool).await;
}

#[tokio::test]
async fn folder_page_dedups() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_folder_tmdb(&tmdb).await;
    let Some(s) = setup("folder_page_dedups", &tmdb).await else {
        return;
    };
    // The same title three ways: `tt`, `tmdb:` and again in the rule result.
    let folder = collection(
        &s.pool,
        "Doppelt",
        None,
        json!({"genres": [35]}),
        &["tt7000500", "tmdb:7000003", "tmdb:7000003", "tt7000500"],
        &[],
    )
    .await;
    let (_, page) = get(&s.app, folder_uri(&s, folder, "")).await;
    let ids = ids_of(&page);
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
    assert_eq!(&ids[..2], ["tt7000500", "tt7000003"]);
    // 100 rule titles, one of them already included, plus two included: a
    // list of 101, so the second page holds the last one.
    assert_eq!(ids.len(), 100);
    let (_, rest) = get(&s.app, folder_uri(&s, folder, "skip=100")).await;
    assert_eq!(ids_of(&rest), ["tt7000100"]);
    clear(&s.pool).await;
}

#[tokio::test]
async fn folder_page_tmdb_failure_is_empty_200() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let Some(s) = setup("folder_page_tmdb_failure_is_empty_200", &tmdb).await else {
        return;
    };
    let folder = collection(&s.pool, "Kaputt", None, json!({}), &[], &[]).await;
    let (status, body) = get(&s.app, folder_uri(&s, folder, "")).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    clear(&s.pool).await;
}

#[tokio::test]
async fn folder_paging_has_no_repeats_or_gaps() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/discover/movie", 1..=10).await;
    mount_ids(&tmdb, false).await;
    for (find, id) in [("tt7000600", 7000600_u64), ("tt7000601", 7000601)] {
        Mock::given(method("GET"))
            .and(path(format!("/3/find/{find}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "movie_results": [{"id": id, "title": format!("Titel {id}")}], "tv_results": []
            })))
            .mount(&tmdb)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/3/movie/7000003"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": 7000003, "title": "Titel 7000003"})),
        )
        .mount(&tmdb)
        .await;
    let Some(s) = setup("folder_paging_has_no_repeats_or_gaps", &tmdb).await else {
        return;
    };
    let folder = collection(
        &s.pool,
        "Seiten",
        None,
        json!({"genres": [35]}),
        &["tt7000600", "tmdb:7000003", "tt7000601"],
        &["tt7000002", "tt7000010", "tmdb:7000011"],
    )
    .await;
    let mut all: Vec<String> = Vec::new();
    for skip in [0, 100] {
        let extra = if skip == 0 {
            String::new()
        } else {
            format!("skip={skip}")
        };
        let (_, page) = get(&s.app, folder_uri(&s, folder, &extra)).await;
        let ids = ids_of(&page);
        // Whole pages of 100, the last one shorter.
        assert_eq!(ids.len(), [100, 99][skip / 100], "skip {skip}");
        all.extend(ids.iter().map(|i| (*i).to_owned()));
    }
    // 3 included + 200 rule titles - 3 excluded - 1 found twice = 199.
    let mut expected = vec![
        "tt7000600".to_owned(),
        "tt7000003".to_owned(),
        "tt7000601".to_owned(),
    ];
    expected.extend(
        (1..=200_u64)
            .filter(|n| ![2, 3, 10, 11].contains(n))
            .map(|n| format!("tt{:07}", 7_000_000 + n)),
    );
    assert_eq!(all, expected);
    // Past the end: empty.
    let (status, past) = get(&s.app, folder_uri(&s, folder, "skip=199")).await;
    assert_eq!((status, past), (StatusCode::OK, json!({"metas": []})));
    clear(&s.pool).await;
}

fn later(hours: u64) -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(hours * 3600)
}

/// The last good list is served when TMDB fails afterwards (here: much
/// later, so neither the page nor the include details are still fresh).
#[tokio::test]
async fn folder_serves_last_good_when_include_lookup_or_key_fails() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_folder_tmdb(&tmdb).await;
    let Some(s) = setup("folder_serves_last_good_when_include_lookup_fails", &tmdb).await else {
        return;
    };
    let id = collection(
        &s.pool,
        "Gut",
        None,
        json!({"genres": [18]}),
        &["tt7000500"],
        &[],
    )
    .await;
    let folder =
        tivio::central_collections::active_folder(&s.state, id, tivio::tmdb_discover::Kind::Movie)
            .await
            .unwrap()
            .unwrap();
    let good = tivio::central_collections::page_at(&s.state, &folder, 0, "de-DE", later(0)).await;
    assert_eq!(ids_of(&good)[0], "tt7000500");
    // Discover still works, but the included title cannot be looked up:
    // a list without it must not be served.
    tmdb.reset().await;
    mount_pages(&tmdb, "/3/discover/movie", 1..=5).await;
    mount_ids(&tmdb, false).await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt7000500"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let page = tivio::central_collections::page_at(&s.state, &folder, 0, "de-DE", later(30)).await;
    assert_eq!(page, good);
    // TMDB rejects the key: the same.
    tmdb.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&tmdb)
        .await;
    let page = tivio::central_collections::page_at(&s.state, &folder, 0, "de-DE", later(60)).await;
    assert_eq!(page, good);
    // A folder that was never good answers the empty list.
    let fresh = collection(&s.pool, "Neu", None, json!({"genres": [27]}), &[], &[]).await;
    let (status, body) = get(&s.app, folder_uri(&s, fresh, "")).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"metas": []})));
    clear(&s.pool).await;
}

/// A rule with many titles: only the ones that can end up in the folder
/// (300, plus as many as are excluded) are looked up.
#[tokio::test]
async fn folder_looks_up_only_titles_it_can_keep() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_pages(&tmdb, "/3/discover/movie", 1..=30).await;
    mount_ids(&tmdb, false).await;
    let Some(s) = setup("folder_looks_up_only_titles_it_can_keep", &tmdb).await else {
        return;
    };
    let folder = collection(
        &s.pool,
        "Viele",
        None,
        json!({"genres": [99]}),
        &[],
        &["tt7000002", "tt7000004"],
    )
    .await;
    let (_, last) = get(&s.app, folder_uri(&s, folder, "skip=200")).await;
    let ids = ids_of(&last);
    assert_eq!(ids.len(), 100);
    assert_eq!(ids[99], "tt7000302");
    let lookups = tmdb
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().ends_with("/external_ids"))
        .count();
    // 300 titles, plus a few that may give way to the 2 excluded ones in
    // the last chunk (not the ~100 of a whole further chunk).
    assert!((302..=304).contains(&lookups), "{lookups}");
    clear(&s.pool).await;
}

fn catalog_uri(s: &Setup, kind: &str, id: &str) -> String {
    format!("/addon/{}/catalog/{kind}/{id}.json", s.key)
}

/// A folder with rows: each row is its own catalog `tivio-collrow-<row>`,
/// the folder's older catalog `tivio-coll-<folder>` serves the first row,
/// a folder without rows serves nothing, and a row id is never taken for a
/// folder id (nor the other way round). The manifest lists both kinds.
#[tokio::test]
async fn rows_are_catalogs_and_the_folder_serves_the_first() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_folder_tmdb(&tmdb).await;
    let Some(s) = setup("rows_are_catalogs_and_the_folder_serves_the_first", &tmdb).await else {
        return;
    };
    // The helper's folder has its row "Ordner Dienste" at position 0.
    let folder = collection(&s.pool, "Dienste", None, json!({}), &["tt7000500"], &[]).await;
    let first: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM tivio.central_collection_rows WHERE folder_id = $1")
            .bind(folder)
            .fetch_one(&s.pool)
            .await
            .unwrap();
    let second = add_row(
        &s.pool,
        folder,
        "Komödien",
        "movie",
        json!({"genres": [35]}),
        &["tmdb:7000003"],
        &[],
        1,
    )
    .await;
    let series = add_row(&s.pool, folder, "Serien", "series", json!({}), &[], &[], 2).await;
    let collection: uuid::Uuid = sqlx::query_scalar(
        "SELECT collection_id FROM tivio.central_collection_folders WHERE id = $1",
    )
    .bind(folder)
    .fetch_one(&s.pool)
    .await
    .unwrap();
    let empty: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_folders (collection_id, title, position)
         VALUES ($1, 'Leer', 1) RETURNING id",
    )
    .bind(collection)
    .fetch_one(&s.pool)
    .await
    .unwrap();

    // Each row is its own catalog.
    let (status, first_page) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-collrow-{first}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&first_page)[0], "tt7000500");
    assert_eq!(ids_of(&first_page).len(), 100);
    let (_, second_page) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-collrow-{second}")),
    )
    .await;
    assert_eq!(ids_of(&second_page)[0], "tt7000003");
    assert!(!ids_of(&second_page).contains(&"tt7000500"));
    // The folder's older catalog is its first row.
    let (status, folder_page) = get(&s.app, folder_uri(&s, folder, "")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(folder_page, first_page);
    // Paging works the same way for a row.
    let (_, rest) = get(
        &s.app,
        format!(
            "/addon/{}/catalog/movie/tivio-collrow-{first}/skip=100.json",
            s.key
        ),
    )
    .await;
    let (_, folder_rest) = get(&s.app, folder_uri(&s, folder, "skip=100")).await;
    assert_eq!(rest, folder_rest);

    let none = json!({"metas": []});
    // Another type than the row's: empty (a series row answers series).
    let (_, page) = get(
        &s.app,
        catalog_uri(&s, "series", &format!("tivio-collrow-{first}")),
    )
    .await;
    assert_eq!(page, none);
    let (status, _) = get(
        &s.app,
        catalog_uri(&s, "series", &format!("tivio-collrow-{series}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // A folder without rows serves nothing.
    let (status, page) = get(&s.app, folder_uri(&s, empty, "")).await;
    assert_eq!((status, page), (StatusCode::OK, none.clone()));
    // A row id is no folder id and a folder id no row id.
    let (_, page) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-coll-{first}")),
    )
    .await;
    assert_eq!(page, none);
    let (_, page) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-collrow-{folder}")),
    )
    .await;
    assert_eq!(page, none);
    let (_, page) = get(
        &s.app,
        catalog_uri(
            &s,
            "movie",
            &format!("tivio-collrow-{}", uuid::Uuid::new_v4()),
        ),
    )
    .await;
    assert_eq!(page, none);

    // The manifest: the folder's catalog, then its rows; none for the empty
    // folder.
    let m = manifest(&s).await;
    let coll: Vec<Value> = m["catalogs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"].as_str().unwrap().starts_with("tivio-coll"))
        .cloned()
        .collect();
    let skip = json!([{"name": "skip"}]);
    assert_eq!(
        coll,
        vec![
            json!({"type": "movie", "id": format!("tivio-coll-{folder}"), "name": "Ordner Dienste", "extra": skip}),
            json!({"type": "movie", "id": format!("tivio-collrow-{first}"), "name": "Ordner Dienste", "extra": skip}),
            json!({"type": "movie", "id": format!("tivio-collrow-{second}"), "name": "Ordner Dienste – Komödien", "extra": skip}),
            json!({"type": "series", "id": format!("tivio-collrow-{series}"), "name": "Ordner Dienste – Serien", "extra": skip}),
        ]
    );
    clear(&s.pool).await;
}

/// A row whose rule names a streaming provider asks TMDB's discover with
/// that provider in the server's country.
#[tokio::test]
async fn provider_rule_asks_discover_with_the_provider() {
    let _lock = LOCK.lock().await;
    let tmdb = MockServer::start().await;
    mount_folder_tmdb(&tmdb).await;
    let Some(s) = setup("provider_rule_asks_discover_with_the_provider", &tmdb).await else {
        return;
    };
    let folder = collection(
        &s.pool,
        "Netflix",
        None,
        json!({"providers": [8]}),
        &[],
        &[],
    )
    .await;
    let row: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM tivio.central_collection_rows WHERE folder_id = $1")
            .bind(folder)
            .fetch_one(&s.pool)
            .await
            .unwrap();
    let (status, page) = get(
        &s.app,
        catalog_uri(&s, "movie", &format!("tivio-collrow-{row}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!ids_of(&page).is_empty(), "{page}");
    let asked = tmdb.received_requests().await.unwrap();
    let discover: Vec<String> = asked
        .iter()
        .filter(|r| r.url.path() == "/3/discover/movie")
        .map(|r| r.url.query().unwrap_or_default().to_owned())
        .collect();
    assert!(!discover.is_empty());
    for query in &discover {
        assert!(query.contains("with_watch_providers=8"), "{query}");
        assert!(query.contains("watch_region=DE"), "{query}");
    }
    clear(&s.pool).await;
}
