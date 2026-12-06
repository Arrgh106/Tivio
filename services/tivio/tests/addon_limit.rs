//! The limit per add-on key ([`tivio::addon_limit`]): a token bucket of 300
//! units per valid key hash, refilled at 5 units per second. Catalog pages
//! and searches cost 2, `meta` and subtitle lists 1; streams are never
//! limited. Keys that belong to no profile share one bucket.
//!
//! The table is process-wide: the tests run one at a time ([`LOCK`]) and
//! start from an empty table.

mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tivio::addon_limit::{self, COST_CATALOG, COST_META, COST_SUBTITLES};
use tower::ServiceExt;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn random_key() -> String {
    tivio::crypto::new_addon_key().0
}

fn random_hash() -> [u8; 32] {
    addon_limit::key_hash(&random_key())
}

/// Catalog pages a full bucket allows at once.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const PAGES: usize = addon_limit::CAPACITY as usize / COST_CATALOG as usize;

#[test]
fn numbers() {
    assert!((addon_limit::CAPACITY - 300.0).abs() < f64::EPSILON);
    assert!((addon_limit::REFILL_PER_SEC - 5.0).abs() < f64::EPSILON);
    assert_eq!((COST_CATALOG, COST_META, COST_SUBTITLES), (2, 1, 1));
}

/// An app's start: the infos of a whole home screen (250 titles) at once
/// and a few rows pass.
#[test]
fn start_of_an_app_not_limited() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let hash = random_hash();
    let now = Instant::now();
    for i in 0..250 {
        assert!(addon_limit::check_at(&hash, COST_META, now).is_ok(), "{i}");
    }
    for i in 0..20 {
        assert!(
            addon_limit::check_at(&hash, COST_CATALOG, now).is_ok(),
            "{i}"
        );
    }
}

/// A refused request is logged once a minute per bucket at most.
#[test]
fn refusals_logged_once_a_minute_per_bucket() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let a = random_hash();
    let b = random_hash();
    let now = Instant::now();
    let logged = addon_limit::logged_refusals();
    while addon_limit::check_at(&a, COST_CATALOG, now).is_ok() {}
    for _ in 0..50 {
        assert!(addon_limit::check_at(&a, COST_CATALOG, now).is_err());
    }
    assert_eq!(addon_limit::logged_refusals(), logged + 1);
    // Another bucket is logged on its own.
    while addon_limit::check_at(&b, COST_CATALOG, now).is_ok() {}
    assert_eq!(addon_limit::logged_refusals(), logged + 2);
    // Drained again within the minute: not logged again.
    let soon = now + Duration::from_secs(30);
    while addon_limit::check_at(&a, COST_CATALOG, soon).is_ok() {}
    assert_eq!(addon_limit::logged_refusals(), logged + 2);
    // A minute after the first: logged again.
    let later = now + Duration::from_secs(61);
    while addon_limit::check_at(&a, COST_CATALOG, later).is_ok() {}
    assert_eq!(addon_limit::logged_refusals(), logged + 3);
}

#[test]
fn normal_browsing_never_limited() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let hash = random_hash();
    let start = Instant::now();
    // One catalog page per second for a minute, plus a few infos and
    // subtitle lists in between.
    for second in 0..60_u64 {
        let now = start + Duration::from_secs(second);
        assert!(
            addon_limit::check_at(&hash, COST_CATALOG, now).is_ok(),
            "page {second}"
        );
        if second % 3 == 0 {
            assert!(addon_limit::check_at(&hash, COST_META, now).is_ok());
            assert!(addon_limit::check_at(&hash, COST_SUBTITLES, now).is_ok());
        }
    }
}

#[test]
fn burst_is_limited_then_recovers() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let hash = random_hash();
    let now = Instant::now();
    // 300 units: 150 catalog pages at once.
    for i in 0..PAGES {
        assert!(
            addon_limit::check_at(&hash, COST_CATALOG, now).is_ok(),
            "{i}"
        );
    }
    let retry = addon_limit::check_at(&hash, COST_CATALOG, now).unwrap_err();
    assert_eq!(retry, 1, "5 units come back within a second");
    // A cheaper request is refused too: the bucket is empty.
    assert!(addon_limit::check_at(&hash, COST_META, now).is_err());
    // One second later five units are back: two pages.
    let later = now + Duration::from_secs(1);
    assert!(addon_limit::check_at(&hash, COST_CATALOG, later).is_ok());
    assert!(addon_limit::check_at(&hash, COST_CATALOG, later).is_ok());
    assert!(addon_limit::check_at(&hash, COST_CATALOG, later).is_err());
    // Later the bucket is full again (never more than 300).
    let full = now + Duration::from_secs(600);
    for i in 0..PAGES {
        assert!(
            addon_limit::check_at(&hash, COST_CATALOG, full).is_ok(),
            "{i}"
        );
    }
    assert!(addon_limit::check_at(&hash, COST_CATALOG, full).is_err());
}

#[test]
fn different_keys_independent() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let a = random_hash();
    let b = random_hash();
    let now = Instant::now();
    while addon_limit::check_at(&a, COST_CATALOG, now).is_ok() {}
    assert!(addon_limit::check_at(&a, COST_META, now).is_err());
    assert!(addon_limit::check_at(&b, COST_CATALOG, now).is_ok());
    // The shared bucket of unknown keys is another one again.
    assert!(addon_limit::check_unknown_at(COST_CATALOG, now).is_ok());
    // `allow` is the same bucket at the current time.
    assert!(!addon_limit::allow(&a, COST_CATALOG));
    assert!(addon_limit::allow(&b, COST_CATALOG));
}

#[test]
fn unknown_keys_cannot_reset_a_drained_bucket() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let valid = random_hash();
    let now = Instant::now();
    while addon_limit::check_at(&valid, COST_CATALOG, now).is_ok() {}
    // A flood of random keys: they all share one bucket, none gets its own.
    let mut refused = 0;
    for _ in 0..(addon_limit::MAX_BUCKETS * 2) {
        if addon_limit::check_unknown_at(COST_META, now).is_err() {
            refused += 1;
        }
    }
    assert_eq!(refused, addon_limit::MAX_BUCKETS * 2 - 300);
    assert_eq!(addon_limit::bucket_count(), 1);
    // The valid key's bucket is still empty.
    assert!(addon_limit::check_at(&valid, COST_META, now).is_err());
}

#[test]
fn full_table_uses_shared_bucket_and_keeps_drained_ones() {
    let _lock = LOCK.blocking_lock();
    addon_limit::reset();
    let now = Instant::now();
    let drained = random_hash();
    while addon_limit::check_at(&drained, COST_CATALOG, now).is_ok() {}
    // The table fills with buckets that are in use (not full).
    for _ in 0..(addon_limit::MAX_BUCKETS - 1) {
        assert!(addon_limit::check_at(&random_hash(), COST_META, now).is_ok());
    }
    assert_eq!(addon_limit::bucket_count(), addon_limit::MAX_BUCKETS);
    // A new key goes to the shared bucket: nothing is dropped for it.
    let newcomer = random_hash();
    for _ in 0..PAGES {
        assert!(addon_limit::check_at(&newcomer, COST_CATALOG, now).is_ok());
    }
    assert!(addon_limit::check_at(&newcomer, COST_CATALOG, now).is_err());
    assert!(addon_limit::check_unknown_at(COST_META, now).is_err());
    assert_eq!(addon_limit::bucket_count(), addon_limit::MAX_BUCKETS);
    assert!(addon_limit::check_at(&drained, COST_META, now).is_err());
    // Once the buckets have refilled they may go, and a new key gets its own.
    let later = now + Duration::from_secs(120);
    assert!(addon_limit::check_at(&random_hash(), COST_CATALOG, later).is_ok());
    assert!(addon_limit::bucket_count() < addon_limit::MAX_BUCKETS);
}

async fn status_of(app: &Router, uri: &str) -> (StatusCode, Option<String>) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let retry = resp
        .headers()
        .get("retry-after")
        .map(|v| v.to_str().unwrap().to_owned());
    (resp.status(), retry)
}

/// An add-on key of profile 1 of a new account.
async fn valid_key(url: &str) -> String {
    let pool = common::pool(url).await;
    let (user, _) = common::create_user(url).await;
    let (key, hash) = tivio::crypto::new_addon_key();
    sqlx::query(
        "INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash)
         VALUES ($1, 1, $2)",
    )
    .bind(user)
    .bind(hash)
    .execute(&pool)
    .await
    .unwrap();
    key
}

const SWITCHES: [&str; 3] = [
    tivio::tivio_settings::SERVE_SERIES_META,
    tivio::tivio_settings::SERVE_CATALOGS,
    tivio::tivio_settings::SERVE_SUBTITLES,
];

/// Sets the switches (`SWITCHES` order) and returns the values before:
/// other test binaries share the rows.
async fn set_switches(url: &str, on: [bool; 3]) -> [bool; 3] {
    let pool = common::pool(url).await;
    let mut before = [false; 3];
    for (i, name) in SWITCHES.iter().enumerate() {
        before[i] = tivio::tivio_settings::enabled(&pool, name).await;
    }
    let mut conn = pool.acquire().await.unwrap();
    for (name, on) in SWITCHES.iter().zip(on) {
        tivio::tivio_settings::set_in(&mut conn, name, on)
            .await
            .unwrap();
    }
    before
}

/// The routes: catalog, meta and subtitles answer `429` with `Retry-After`
/// once the key's bucket is empty; streams of the same key go on.
#[tokio::test]
async fn streams_never_limited() {
    let _lock = LOCK.lock().await;
    let Some(url) = common::db_url("streams_never_limited") else {
        return;
    };
    addon_limit::reset();
    let before = set_switches(&url, [true; 3]).await;
    let app = tivio::app(
        common::state(&url, "http://127.0.0.1:9").await,
        Router::new(),
    );
    let key = valid_key(&url).await;
    // A blank search asks TMDB for nothing. The bucket refills while the
    // test runs (5 units a second): drained by pages, then by subtitle
    // lists (1 unit), and checked right away.
    let catalog = format!("/addon/{key}/catalog/movie/tivio-search/search=.json");
    let subtitles = format!("/addon/{key}/subtitles/movie/tt0133093.json");
    let mut pages = 0;
    while status_of(&app, &catalog).await.0 == StatusCode::OK {
        pages += 1;
    }
    assert!(pages >= PAGES, "{pages}");
    while status_of(&app, &subtitles).await.0 == StatusCode::OK {}
    for uri in [
        catalog.clone(),
        format!("/addon/{key}/meta/movie/tt0133093.json"),
        subtitles.clone(),
    ] {
        let (status, retry) = status_of(&app, &uri).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{uri}");
        let retry: u64 = retry.expect("Retry-After").parse().unwrap();
        assert!((1..=60).contains(&retry), "{retry}");
    }
    // Playing must never be blocked.
    for i in 0..200 {
        let (status, _) =
            status_of(&app, &format!("/addon/{key}/stream/movie/tt0133093.json")).await;
        assert_eq!(status, StatusCode::OK, "{i}");
    }
    // Another valid key and unknown keys are not affected.
    let other = valid_key(&url).await;
    for k in [other, random_key()] {
        let (status, _) = status_of(
            &app,
            &format!("/addon/{k}/catalog/movie/tivio-search/search=.json"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    set_switches(&url, before).await;
}

/// Random keys share one bucket: a flood of them cannot reset a valid
/// key's drained bucket, and their answer stays the same as before.
#[tokio::test]
async fn random_keys_share_one_bucket() {
    let _lock = LOCK.lock().await;
    let Some(url) = common::db_url("random_keys_share_one_bucket") else {
        return;
    };
    addon_limit::reset();
    let before = set_switches(&url, [true; 3]).await;
    let app = tivio::app(
        common::state(&url, "http://127.0.0.1:9").await,
        Router::new(),
    );
    let key = valid_key(&url).await;
    let uri = |k: &str| format!("/addon/{k}/catalog/movie/tivio-search/search=.json");
    while status_of(&app, &uri(&key)).await.0 == StatusCode::OK {}
    let mut limited = 0;
    for _ in 0..PAGES + 20 {
        let (status, _) = status_of(&app, &uri(&random_key())).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited += 1;
        }
    }
    // 150 pages of the shared bucket (a few more while it refills), then 429.
    assert!((10..=20).contains(&limited), "{limited}");
    assert_eq!(addon_limit::bucket_count(), 1);
    // The valid key's bucket was not reset: only what came back meanwhile.
    let mut pages = 0;
    while status_of(&app, &uri(&key)).await.0 == StatusCode::OK {
        pages += 1;
    }
    assert!(pages < PAGES / 3, "{pages}");
    set_switches(&url, before).await;
}
