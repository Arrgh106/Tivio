//! The limit per add-on key ([`tivio::addon_limit`]): a token bucket of 120
//! units per key hash, refilled at 2 units per second. Catalog pages and
//! searches cost 2, `meta` and subtitle lists 1; streams are never limited.
//!
//! The buckets are process-wide: every test uses its own random keys.

mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tivio::addon_limit::{self, COST_CATALOG, COST_META, COST_SUBTITLES};
use tower::ServiceExt;

fn random_key() -> String {
    tivio::crypto::new_addon_key().0
}

#[test]
fn normal_browsing_never_limited() {
    let hash = addon_limit::key_hash(&random_key());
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
    let hash = addon_limit::key_hash(&random_key());
    let now = Instant::now();
    // 120 units: 60 catalog pages at once.
    for i in 0..60 {
        assert!(
            addon_limit::check_at(&hash, COST_CATALOG, now).is_ok(),
            "{i}"
        );
    }
    let retry = addon_limit::check_at(&hash, COST_CATALOG, now).unwrap_err();
    assert_eq!(retry, 1, "2 units come back within a second");
    // A cheaper request is refused too: the bucket is empty.
    assert!(addon_limit::check_at(&hash, COST_META, now).is_err());
    // One second later two units are back: one page.
    let later = now + Duration::from_secs(1);
    assert!(addon_limit::check_at(&hash, COST_CATALOG, later).is_ok());
    assert!(addon_limit::check_at(&hash, COST_CATALOG, later).is_err());
    // After a minute the bucket is full again (never more than 120).
    let full = now + Duration::from_secs(600);
    for i in 0..60 {
        assert!(
            addon_limit::check_at(&hash, COST_CATALOG, full).is_ok(),
            "{i}"
        );
    }
    assert!(addon_limit::check_at(&hash, COST_CATALOG, full).is_err());
}

#[test]
fn different_keys_independent() {
    let a = addon_limit::key_hash(&random_key());
    let b = addon_limit::key_hash(&random_key());
    let now = Instant::now();
    while addon_limit::check_at(&a, COST_CATALOG, now).is_ok() {}
    assert!(addon_limit::check_at(&a, COST_META, now).is_err());
    assert!(addon_limit::check_at(&b, COST_CATALOG, now).is_ok());
    // `allow` is the same bucket at the current time.
    assert!(!addon_limit::allow(&a, COST_CATALOG));
    assert!(addon_limit::allow(&b, COST_CATALOG));
}

#[test]
fn bucket_count_is_bounded() {
    let now = Instant::now();
    for _ in 0..(addon_limit::MAX_BUCKETS + 50) {
        let hash = addon_limit::key_hash(&random_key());
        assert!(addon_limit::check_at(&hash, COST_META, now).is_ok());
    }
    assert!(addon_limit::bucket_count() <= addon_limit::MAX_BUCKETS);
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

/// The routes: catalog, meta and subtitles answer `429` with `Retry-After`
/// once the bucket is empty; streams of the same key go on.
#[tokio::test]
async fn streams_never_limited() {
    let Some(url) = common::db_url("streams_never_limited") else {
        return;
    };
    let app = tivio::app(
        common::state(&url, "http://127.0.0.1:9").await,
        Router::new(),
    );
    let key = random_key();
    let catalog = format!("/addon/{key}/catalog/movie/tivio-search/search=matrix.json");
    for i in 0..60 {
        let (status, _) = status_of(&app, &catalog).await;
        assert_eq!(status, StatusCode::OK, "{i}");
    }
    for uri in [
        catalog.clone(),
        format!("/addon/{key}/meta/movie/tt0133093.json"),
        format!("/addon/{key}/subtitles/movie/tt0133093.json"),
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
    // Another key is not affected.
    let other = random_key();
    let (status, _) = status_of(
        &app,
        &format!("/addon/{other}/catalog/movie/tivio-search/search=matrix.json"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}
