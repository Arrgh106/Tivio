//! The episode order per series (`tivio::series_order`): scoring the
//! library against TVDB's orders, Root's override and the display order of
//! several sources.

mod common;

use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType};
use tivio::series_order::{Order, OrderSource, effective, forget, pick, score, set_override};
use tivio::tivio_keys::{self, TVDB_APIKEY, TVDB_PIN};
use tivio::tvdb::Episode;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;

fn ep(id: u64, season: u32, number: u32) -> Episode {
    Episode {
        id,
        season,
        number,
        absolute: None,
        name: None,
        aired: None,
        overview: None,
        image: None,
        runtime: None,
    }
}

/// Stargate SG-1, the start: aired, the pilot is two episodes (100, 101),
/// "Der Feind in mir" (85752) is S1E3; on the DVDs the pilot is one double
/// episode (7497869) and "Der Feind in mir" is S1E2.
fn sg1_aired() -> Vec<Episode> {
    vec![ep(100, 1, 1), ep(101, 1, 2), ep(85752, 1, 3)]
}

fn sg1_dvd() -> Vec<Episode> {
    vec![ep(7497869, 1, 1), ep(85752, 1, 2)]
}

fn scores(lib: &[(u32, u32, Option<u64>)]) -> Vec<(Order, usize)> {
    vec![
        (Order::Aired, score(&sg1_aired(), lib)),
        (Order::Dvd, score(&sg1_dvd(), lib)),
        (Order::Absolute, score(&[], lib)),
    ]
}

#[test]
fn score_and_pick() {
    // A library in DVD numbering: DVD wins.
    let dvd_lib = [(1, 1, Some(7497869)), (1, 2, Some(85752))];
    let s = scores(&dvd_lib);
    assert_eq!(s.iter().map(|(_, n)| *n).collect::<Vec<_>>(), vec![0, 2, 0]);
    assert_eq!(pick(&s), Order::Dvd);

    // A library in aired numbering: aired wins.
    let aired_lib = [(1, 1, Some(100)), (1, 2, Some(101)), (1, 3, Some(85752))];
    let s = scores(&aired_lib);
    assert_eq!(s[0].1, 3);
    assert_eq!(pick(&s), Order::Aired);

    // Episodes without a TVDB id or at another number count for nothing.
    assert_eq!(score(&sg1_dvd(), &[(1, 1, None), (1, 2, Some(100))]), 0);

    // Empty library, a tie and all zeros: aired.
    assert_eq!(pick(&scores(&[])), Order::Aired);
    assert_eq!(
        pick(&[(Order::Aired, 1), (Order::Dvd, 1), (Order::Absolute, 0)]),
        Order::Aired
    );
    assert_eq!(
        pick(&[(Order::Aired, 0), (Order::Dvd, 2), (Order::Absolute, 2)]),
        Order::Aired
    );
    assert_eq!(
        pick(&[(Order::Absolute, 3), (Order::Aired, 1)]),
        Order::Absolute
    );
    assert_eq!(pick(&[]), Order::Aired);
}

#[test]
fn order_names() {
    assert_eq!(Order::Aired.as_tvdb(), "default");
    assert_eq!(Order::Dvd.as_tvdb(), "dvd");
    assert_eq!(Order::Absolute.as_tvdb(), "absolute");
    assert_eq!(Order::Aired.as_str(), "aired");
    assert_eq!(Order::Dvd.as_str(), "dvd");
    assert_eq!(Order::Absolute.as_str(), "absolute");
}

// --- Database and sources -----------------------------------------------

static TVDB_KEYS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn set_tvdb_key(pool: &PgPool, apikey: Option<&str>) {
    let mut conn = pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &KEY, TVDB_APIKEY, apikey)
        .await
        .unwrap();
    tivio_keys::set_in(&mut conn, &KEY, TVDB_PIN, None)
        .await
        .unwrap();
}

async fn reset(pool: &PgPool, series: u64) {
    sqlx::query("DELETE FROM tivio.series_order WHERE tvdb_series = $1")
        .bind(series as i64)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn override_beats_detection() {
    const SERIES: u64 = 9_200_001;
    let Some(url) = common::db_url("override_beats_detection") else {
        return;
    };
    let state = common::state(&url, "http://127.0.0.1:9").await;
    reset(&state.db, SERIES).await;
    forget(SERIES);

    // Nothing known: aired by detection (no TVDB access, no library).
    let e = effective(&state, SERIES, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));

    set_override(&state.db, SERIES, Some(Order::Dvd))
        .await
        .unwrap();
    let e = effective(&state, SERIES, None).await;
    assert_eq!((e.order, e.source), (Order::Dvd, OrderSource::Admin));

    // Changing the override takes effect at once; automatic again after.
    set_override(&state.db, SERIES, Some(Order::Absolute))
        .await
        .unwrap();
    assert_eq!(effective(&state, SERIES, None).await.order, Order::Absolute);
    set_override(&state.db, SERIES, None).await.unwrap();
    let e = effective(&state, SERIES, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));
    reset(&state.db, SERIES).await;
}

#[tokio::test]
async fn back_to_automatic_detects_anew() {
    const SERIES: u64 = 9_200_002;
    let Some(url) = common::db_url("back_to_automatic_detects_anew") else {
        return;
    };
    let state = common::state(&url, "http://127.0.0.1:9").await;
    reset(&state.db, SERIES).await;
    forget(SERIES);
    // A fresh stored detection (DVD), as from metadata fixed since.
    sqlx::query(
        "INSERT INTO tivio.series_order (tvdb_series, detected, detected_at)
         VALUES ($1, 'dvd', now())",
    )
    .bind(SERIES as i64)
    .execute(&state.db)
    .await
    .unwrap();
    assert_eq!(effective(&state, SERIES, None).await.order, Order::Dvd);

    set_override(&state.db, SERIES, Some(Order::Absolute))
        .await
        .unwrap();
    set_override(&state.db, SERIES, None).await.unwrap();
    // While an order is fixed, a late detection does not store over it.
    set_override(&state.db, SERIES, Some(Order::Absolute))
        .await
        .unwrap();
    tivio::series_order::store_detection_for_test(&state.db, SERIES, Order::Dvd).await;
    set_override(&state.db, SERIES, None).await.unwrap();
    // The stored DVD detection is gone: detected anew (no TVDB access,
    // no library: aired), not the old result.
    let e = effective(&state, SERIES, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));
    reset(&state.db, SERIES).await;
}

fn tvdb_list(episodes: &[(u64, u32, u32)]) -> ResponseTemplate {
    let eps: Vec<Value> = episodes
        .iter()
        .map(|(id, s, n)| json!({"id": id, "seasonNumber": s, "number": n}))
        .collect();
    ResponseTemplate::new(200)
        .set_body_json(json!({"data": {"episodes": eps}, "links": {"next": null}}))
}

/// A TVDB that knows `series` in aired (3 episodes) and DVD order (2).
async fn tvdb_server(series: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t"}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{series}/extended")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "id": series, "name": "SG Test",
            "seasonTypes": [{"type": "default"}, {"type": "dvd"}]
        }})))
        .mount(&server)
        .await;
    for (order, list) in [
        ("default", vec![(100, 1, 1), (101, 1, 2), (85752, 1, 3)]),
        ("dvd", vec![(7497869, 1, 1), (85752, 1, 2)]),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/series/{series}/episodes/{order}/eng")))
            .and(query_param("page", "0"))
            .respond_with(tvdb_list(&list))
            .mount(&server)
            .await;
    }
    server
}

/// A Jellyfin that holds the series with `episodes` (season, number, tvdb).
async fn jellyfin(series: u64, episodes: &[(u32, u32, u64)]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "ser1", "Type": "Series", "ProviderIds": {"Tvdb": series.to_string()}}
        ]})))
        .mount(&server)
        .await;
    let items: Vec<Value> = episodes
        .iter()
        .map(|(s, n, id)| {
            json!({"Id": format!("e{s}x{n}"), "Type": "Episode", "ParentIndexNumber": s,
                   "IndexNumber": n, "ProviderIds": {"Tvdb": id.to_string()}})
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/Shows/ser1/Episodes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": items})))
        .mount(&server)
        .await;
    server
}

/// A Plex that holds the series with `episodes` (season, number, tvdb).
async fn plex(series: u64, episodes: &[(u32, u32, u64)]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/library/sections"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"MediaContainer": {
            "Directory": [{"key": "2", "type": "show", "title": "Serien"}]}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/library/sections/2/all"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"MediaContainer": {
            "size": 1, "totalSize": 1, "Metadata": [
                {"ratingKey": "700", "type": "show",
                 "Guid": [{"id": format!("tvdb://{series}")}]}]}})),
        )
        .mount(&server)
        .await;
    let items: Vec<Value> = episodes
        .iter()
        .map(|(s, n, id)| {
            json!({"ratingKey": format!("{s}{n}"), "type": "episode", "parentIndex": s,
                   "index": n, "Guid": [{"id": format!("tvdb://{id}")}]})
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/library/metadata/700/allLeaves"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"MediaContainer": {
            "size": items.len(), "Metadata": items}})),
        )
        .mount(&server)
        .await;
    server
}

async fn add_source(
    pool: &PgPool,
    owner: db::UserId,
    kind: SourceType,
    server: &MockServer,
    credential: AccessCredential,
) -> Source {
    let actor = Actor::User(owner);
    let source = db::create_source(
        pool,
        &KEY,
        &actor,
        Some(owner),
        NewSource {
            kind,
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
    let access = db::create_access(pool, &KEY, &actor, source.id, "zugang", &credential)
        .await
        .unwrap();
    db::grant_access(pool, &actor, access, owner).await.unwrap();
    db::assign_profile(
        pool,
        "https://tivio.example",
        &actor,
        ProfileRef {
            user_id: owner,
            profile_index: 1,
        },
        access,
    )
    .await
    .unwrap();
    source
}

/// Jellyfin numbers the series in aired order (3 episodes), Plex in DVD
/// order (2): each source is detected on its own, the display order is
/// that of the source with more episodes.
#[tokio::test]
async fn two_sources_different_orders_display_uses_bigger() {
    const SERIES: u64 = 9_200_002;
    let Some(url) = common::db_url("two_sources_different_orders_display_uses_bigger") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let jelly = jellyfin(SERIES, &[(1, 1, 100), (1, 2, 101), (1, 3, 85752)]).await;
    let plex = plex(SERIES, &[(1, 1, 7497869), (1, 2, 85752)]).await;

    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    reset(&state.db, SERIES).await;
    forget(SERIES);
    set_tvdb_key(&state.db, Some("tvdb-key")).await;
    clear_assignments(&state.db).await;

    let (owner, _) = common::create_user(&url).await;
    let sj = add_source(
        &state.db,
        owner,
        SourceType::Jellyfin,
        &jelly,
        AccessCredential::Jellyfin {
            user_id: "u1".into(),
            token: "JT".into(),
        },
    )
    .await;
    let sp = add_source(
        &state.db,
        owner,
        SourceType::Plex,
        &plex,
        AccessCredential::Plex { token: "PT".into() },
    )
    .await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));
    assert_eq!(e.per_source.get(&sj.id), Some(&Order::Aired));
    assert_eq!(e.per_source.get(&sp.id), Some(&Order::Dvd));

    // The result is stored with its time.
    let (detected, stamped): (Option<String>, bool) = sqlx::query_as(
        "SELECT detected, detected_at IS NOT NULL FROM tivio.series_order WHERE tvdb_series = $1",
    )
    .bind(SERIES as i64)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(detected.as_deref(), Some("aired"));
    assert!(stamped);

    // A second ask within the day reads the cache: TVDB sees nothing new.
    let before = tvdb.received_requests().await.unwrap().len();
    let again = effective(&state, SERIES, None).await;
    assert_eq!(again.order, Order::Aired);
    assert_eq!(tvdb.received_requests().await.unwrap().len(), before);

    // Root's override wins over both sources.
    set_override(&state.db, SERIES, Some(Order::Dvd))
        .await
        .unwrap();
    let e = effective(&state, SERIES, None).await;
    assert_eq!((e.order, e.source), (Order::Dvd, OrderSource::Admin));
    reset(&state.db, SERIES).await;
}

/// Sources other tests left in the shared database would be read, too (and
/// fail): the tests that detect start without any.
async fn clear_assignments(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(pool)
        .await
        .unwrap();
}

/// A stored detection `days` old.
async fn store_detected(pool: &PgPool, series: u64, order: Order, days: i32) {
    sqlx::query(
        "INSERT INTO tivio.series_order (tvdb_series, detected, detected_at)
         VALUES ($1, $2, now() - make_interval(days => $3))
         ON CONFLICT (tvdb_series) DO UPDATE
         SET detected = excluded.detected, detected_at = excluded.detected_at",
    )
    .bind(series as i64)
    .bind(order.as_str())
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
}

async fn detected_row(pool: &PgPool, series: u64) -> (Option<String>, String) {
    sqlx::query_as(
        "SELECT detected, detected_at::text FROM tivio.series_order WHERE tvdb_series = $1",
    )
    .bind(series as i64)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn detection_setup(url: &str, series: u64, tvdb: &MockServer) -> tivio::AppState {
    let mut state = common::state(url, "http://127.0.0.1:9").await;
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    reset(&state.db, series).await;
    forget(series);
    set_tvdb_key(&state.db, Some("tvdb-key")).await;
    clear_assignments(&state.db).await;
    state
}

/// A source that answers too late makes the detection incomplete: the
/// stored (old) order stays, in the row and as the answer.
#[tokio::test]
async fn slow_source_keeps_the_stored_order() {
    const SERIES: u64 = 9_200_003;
    let Some(url) = common::db_url("slow_source_keeps_the_stored_order") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    store_detected(&state.db, SERIES, Order::Dvd, 2).await;
    let before = detected_row(&state.db, SERIES).await;

    let slow = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(5)))
        .mount(&slow)
        .await;
    let (owner, _) = common::create_user(&url).await;
    add_source(
        &state.db,
        owner,
        SourceType::Plex,
        &slow,
        AccessCredential::Plex { token: "PT".into() },
    )
    .await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let e = tivio::series_order::effective_until(&state, SERIES, None, deadline).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Dvd, OrderSource::Auto));
    assert_eq!(detected_row(&state.db, SERIES).await, before);
    reset(&state.db, SERIES).await;
}

/// TVDB cannot be reached: the stored order is returned, the row untouched.
#[tokio::test]
async fn unreachable_tvdb_keeps_the_stored_order() {
    const SERIES: u64 = 9_200_004;
    let Some(url) = common::db_url("unreachable_tvdb_keeps_the_stored_order") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    // Nothing listens where `common::state` points TVDB.
    let state = common::state(&url, "http://127.0.0.1:9").await;
    reset(&state.db, SERIES).await;
    forget(SERIES);
    set_tvdb_key(&state.db, Some("tvdb-key")).await;
    clear_assignments(&state.db).await;
    store_detected(&state.db, SERIES, Order::Absolute, 3).await;
    let before = detected_row(&state.db, SERIES).await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Absolute, OrderSource::Auto));
    assert_eq!(detected_row(&state.db, SERIES).await, before);
    reset(&state.db, SERIES).await;
}

/// A stored detection of the last day is used as it is: no request to TVDB
/// or a source.
#[tokio::test]
async fn fresh_stored_detection_needs_no_requests() {
    const SERIES: u64 = 9_200_005;
    let Some(url) = common::db_url("fresh_stored_detection_needs_no_requests") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let jelly = jellyfin(SERIES, &[(1, 1, 100)]).await;
    let (owner, _) = common::create_user(&url).await;
    add_source(
        &state.db,
        owner,
        SourceType::Jellyfin,
        &jelly,
        AccessCredential::Jellyfin {
            user_id: "u1".into(),
            token: "JT".into(),
        },
    )
    .await;
    store_detected(&state.db, SERIES, Order::Dvd, 0).await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Dvd, OrderSource::Auto));
    assert!(e.per_source.is_empty());
    assert!(tvdb.received_requests().await.unwrap().is_empty());
    assert!(jelly.received_requests().await.unwrap().is_empty());
    reset(&state.db, SERIES).await;
}

/// A server that answers every request with an error.
async fn dead_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    server
}

async fn add_plex(pool: &PgPool, owner: db::UserId, server: &MockServer) -> Source {
    add_source(
        pool,
        owner,
        SourceType::Plex,
        server,
        AccessCredential::Plex { token: "PT".into() },
    )
    .await
}

async fn add_jellyfin(pool: &PgPool, owner: db::UserId, server: &MockServer) -> Source {
    add_source(
        pool,
        owner,
        SourceType::Jellyfin,
        server,
        AccessCredential::Jellyfin {
            user_id: "u1".into(),
            token: "JT".into(),
        },
    )
    .await
}

/// A dead source makes the detection incomplete even with nothing stored:
/// the healthy DVD source's result (part of the library) is neither stored
/// nor kept for the day; the fallback (aired) is remembered for minutes
/// only, without asking TVDB again meanwhile.
#[tokio::test]
async fn dead_source_with_nothing_stored_persists_nothing() {
    const SERIES: u64 = 9_200_006;
    let Some(url) = common::db_url("dead_source_with_nothing_stored_persists_nothing") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let (owner, _) = common::create_user(&url).await;
    let dead = dead_server().await;
    add_plex(&state.db, owner, &dead).await;
    let healthy = plex(SERIES, &[(1, 1, 7497869), (1, 2, 85752)]).await;
    add_plex(&state.db, owner, &healthy).await;

    let e = effective(&state, SERIES, None).await;
    let asked = tvdb.received_requests().await.unwrap().len();
    let again = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));
    assert!(!e.complete);
    assert!(e.per_source.is_empty());
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.series_order WHERE tvdb_series = $1")
            .bind(SERIES as i64)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(rows, 0);
    // Remembered as incomplete: the same fallback, TVDB not asked again.
    assert_eq!((again.order, again.complete), (Order::Aired, false));
    assert_eq!(tvdb.received_requests().await.unwrap().len(), asked);
    reset(&state.db, SERIES).await;
}

/// The caller's deadline passes while a source is still reading: the
/// caller gets the fallback at once, the detection goes on and completes
/// (stored, per source); the slow source does not count as failed.
#[tokio::test]
async fn caller_deadline_does_not_mark_the_source_failed() {
    const SERIES: u64 = 9_200_012;
    let Some(url) = common::db_url("caller_deadline_does_not_mark_the_source_failed") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let (owner, _) = common::create_user(&url).await;
    // Plex in DVD order, answering its episode list after 1.5 s.
    let slow = plex(SERIES, &[]).await;
    Mock::given(method("GET"))
        .and(path("/library/metadata/700/allLeaves"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"MediaContainer": {"size": 2, "Metadata": [
                    {"ratingKey": "11", "type": "episode", "parentIndex": 1, "index": 1,
                     "Guid": [{"id": "tvdb://7497869"}]},
                    {"ratingKey": "12", "type": "episode", "parentIndex": 1, "index": 2,
                     "Guid": [{"id": "tvdb://85752"}]}]}}))
                .set_delay(std::time::Duration::from_millis(1500)),
        )
        .with_priority(1)
        .mount(&slow)
        .await;
    let source = add_plex(&state.db, owner, &slow).await;

    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_millis(300);
    let early = tivio::series_order::effective_until(&state, SERIES, None, deadline).await;
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!((early.order, early.complete), (Order::Aired, false));
    // Nothing remembered for the early caller: the next one joins the
    // running detection and gets its result.
    let later = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((later.order, later.complete), (Order::Dvd, true));
    assert_eq!(later.per_source.get(&source.id), Some(&Order::Dvd));
    assert_eq!(
        detected_row(&state.db, SERIES).await.0.as_deref(),
        Some("dvd")
    );
    // One detection only: the episode list was asked for once.
    let lists = slow
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().ends_with("/allLeaves"))
        .count();
    assert_eq!(lists, 1);
    // Not failed: a new detection asks the source again.
    forget(SERIES);
    reset(&state.db, SERIES).await;
    set_tvdb_key(&state.db, Some("tvdb-key")).await;
    let again = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((again.order, again.complete), (Order::Dvd, true));
    reset(&state.db, SERIES).await;
}

/// [`tivio::series_order::known`] never detects: without anything stored
/// or remembered it is the fallback, and no source or TVDB is asked.
#[tokio::test]
async fn known_never_detects() {
    const SERIES: u64 = 9_200_013;
    let Some(url) = common::db_url("known_never_detects") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let (owner, _) = common::create_user(&url).await;
    let jelly = jellyfin(SERIES, &[(1, 1, 100)]).await;
    add_jellyfin(&state.db, owner, &jelly).await;

    let e = tivio::series_order::known(&state, SERIES).await;
    assert_eq!(
        (e.order, e.source, e.complete),
        (Order::Aired, OrderSource::Auto, false)
    );
    store_detected(&state.db, SERIES, Order::Dvd, 3).await;
    let old = tivio::series_order::known(&state, SERIES).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((old.order, old.complete), (Order::Dvd, false));
    assert!(tvdb.received_requests().await.unwrap().is_empty());
    assert!(jelly.received_requests().await.unwrap().is_empty());
    reset(&state.db, SERIES).await;
}

/// With a dead source, a result that differs from the stored order is not
/// taken (it may come from part of the library) and is not requested from
/// the dead source again within minutes.
#[tokio::test]
async fn dead_source_and_differing_result_keep_stored() {
    const SERIES: u64 = 9_200_007;
    let Some(url) = common::db_url("dead_source_and_differing_result_keep_stored") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let (owner, _) = common::create_user(&url).await;
    let dead = dead_server().await;
    add_plex(&state.db, owner, &dead).await;
    let healthy = jellyfin(SERIES, &[(1, 1, 100), (1, 2, 101), (1, 3, 85752)]).await;
    add_jellyfin(&state.db, owner, &healthy).await;
    store_detected(&state.db, SERIES, Order::Dvd, 2).await;
    let before = detected_row(&state.db, SERIES).await;

    let e = effective(&state, SERIES, None).await;
    assert_eq!((e.order, e.source), (Order::Dvd, OrderSource::Auto));
    assert_eq!(detected_row(&state.db, SERIES).await, before);
    let asked = dead.received_requests().await.unwrap().len();
    assert!(asked >= 1);

    // Again (memory forgotten): the dead source is skipped, not asked.
    forget(SERIES);
    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!(e.order, Order::Dvd);
    assert_eq!(dead.received_requests().await.unwrap().len(), asked);
    assert_eq!(detected_row(&state.db, SERIES).await, before);
    reset(&state.db, SERIES).await;
}

/// A Plex source whose access opens, but is no Plex credential (its
/// provider cannot be built).
async fn add_unusable_plex(pool: &PgPool, owner: db::UserId, server: &MockServer) -> Source {
    let bad = add_plex(pool, owner, server).await;
    let access: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM tivio.source_accesses WHERE source_id = $1")
            .bind(bad.id)
            .fetch_one(pool)
            .await
            .unwrap();
    let sealed = tivio::crypto::seal(&KEY, &format!("access:{access}"), b"{\"kaputt\":1}");
    sqlx::query("UPDATE tivio.source_accesses SET credential_enc = $1 WHERE id = $2")
        .bind(sealed)
        .bind(access)
        .execute(pool)
        .await
        .unwrap();
    bad
}

/// A source whose stored access cannot be turned into a provider is
/// ignored, not counted as failed: a healthy source's differing result
/// replaces the stored order.
#[tokio::test]
async fn unusable_source_is_ignored() {
    const SERIES: u64 = 9_200_008;
    let Some(url) = common::db_url("unusable_source_is_ignored") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let (owner, _) = common::create_user(&url).await;
    let unused = MockServer::start().await;
    add_unusable_plex(&state.db, owner, &unused).await;
    let healthy = jellyfin(SERIES, &[(1, 1, 100), (1, 2, 101), (1, 3, 85752)]).await;
    let sh = add_jellyfin(&state.db, owner, &healthy).await;
    store_detected(&state.db, SERIES, Order::Dvd, 2).await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));
    assert_eq!(e.per_source.len(), 1);
    assert_eq!(e.per_source.get(&sh.id), Some(&Order::Aired));
    assert_eq!(
        detected_row(&state.db, SERIES).await.0.as_deref(),
        Some("aired")
    );
    assert!(unused.received_requests().await.unwrap().is_empty());
    reset(&state.db, SERIES).await;
}

/// Only unusable sources: the detection knows nothing, the stored order
/// stays (answer and row).
#[tokio::test]
async fn only_unusable_sources_keep_the_stored_order() {
    const SERIES: u64 = 9_200_009;
    let Some(url) = common::db_url("only_unusable_sources_keep_the_stored_order") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    let (owner, _) = common::create_user(&url).await;
    let unused = MockServer::start().await;
    add_unusable_plex(&state.db, owner, &unused).await;
    store_detected(&state.db, SERIES, Order::Dvd, 2).await;
    let before = detected_row(&state.db, SERIES).await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Dvd, OrderSource::Auto));
    assert!(e.per_source.is_empty());
    assert_eq!(detected_row(&state.db, SERIES).await, before);
    assert!(unused.received_requests().await.unwrap().is_empty());
    reset(&state.db, SERIES).await;
}

/// No library source at all: the stored order stays (answer and row).
#[tokio::test]
async fn no_sources_keep_the_stored_order() {
    const SERIES: u64 = 9_200_010;
    let Some(url) = common::db_url("no_sources_keep_the_stored_order") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;
    store_detected(&state.db, SERIES, Order::Absolute, 2).await;
    let before = detected_row(&state.db, SERIES).await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Absolute, OrderSource::Auto));
    assert!(e.per_source.is_empty());
    assert_eq!(detected_row(&state.db, SERIES).await, before);
    reset(&state.db, SERIES).await;
}

/// No library source and nothing stored: aired, and nothing is written.
#[tokio::test]
async fn no_sources_and_nothing_stored_write_nothing() {
    const SERIES: u64 = 9_200_011;
    let Some(url) = common::db_url("no_sources_and_nothing_stored_write_nothing") else {
        return;
    };
    let _keys = TVDB_KEYS.lock().await;
    let tvdb = tvdb_server(SERIES).await;
    let state = detection_setup(&url, SERIES, &tvdb).await;

    let e = effective(&state, SERIES, None).await;
    set_tvdb_key(&state.db, None).await;
    assert_eq!((e.order, e.source), (Order::Aired, OrderSource::Auto));
    assert!(e.per_source.is_empty());
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.series_order WHERE tvdb_series = $1")
            .bind(SERIES as i64)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(rows, 0);
    reset(&state.db, SERIES).await;
}
