//! The TVDB episode id of a requested episode (`tvdb_match::episode_id`)
//! against a wiremock TVDB and TMDB: the series over TMDB first, IMDb as
//! fallback, `None` for unknown episodes and when the deadline passes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tivio::net::NetPolicy;
use tivio::tmdb::{ScopedTmdb, Tmdb};
use tivio::tvdb::{Credentials, Tvdb};
use tivio::tvdb_match::{SeriesIds, TvdbIds, episode_id, lookup};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Game of Thrones: TMDB 1399, IMDb tt0944947, TVDB 121361.
const TMDB: u64 = 1399;
const IMDB: &str = "tt0944947";
const TVDB: u64 = 121361;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

fn creds() -> Credentials {
    Credentials {
        apikey: "key-1".into(),
        pin: None,
    }
}

fn tvdb(server: &MockServer) -> Tvdb {
    Tvdb::new(server.uri().parse().unwrap(), NetPolicy::AllowPrivate)
}

fn tmdb(server: &MockServer, key: Option<&str>) -> ScopedTmdb {
    Arc::new(Tmdb::with_base_url(
        None,
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ))
    .scoped(key.map(str::to_owned))
}

/// The aired-order ids of the list of [`tvdb_server`], sorted.
fn aired_ids() -> Arc<[u64]> {
    Arc::from(vec![5001, 5002, 5003, 5100])
}

fn both() -> SeriesIds<'static> {
    SeriesIds {
        imdb: Some(IMDB),
        tmdb: Some(TMDB),
    }
}

/// TVDB with a login and the default list of [`TVDB`]: S1E1..3 with ids
/// 5001..5003 and a special S0E1 (5100), asked for `lists` times.
async fn tvdb_server(list_delay: Duration, lists: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t1"}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{TVDB}/episodes/default/eng")))
        .and(query_param("page", "0"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"episodes": [
                    {"id": 5001, "seasonNumber": 1, "number": 1, "absoluteNumber": 1},
                    {"id": 5002, "seasonNumber": 1, "number": 2, "absoluteNumber": 2, "aired": "2011-05-01"},
                    {"id": 5003, "seasonNumber": 1, "number": 3, "absoluteNumber": 3, "aired": "2011-05-01"},
                    {"id": 5100, "seasonNumber": 0, "number": 1}
                ]}, "links": {"next": null}}))
                .set_delay(list_delay),
        )
        .expect(lists)
        .mount(&server)
        .await;
    server
}

async fn mount_remote_id(server: &MockServer, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{IMDB}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"series": {"id": TVDB}}]})),
        )
        .expect(times)
        .mount(server)
        .await;
}

async fn mount_external_ids(server: &MockServer, tvdb_id: serde_json::Value, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{TMDB}/external_ids")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": TMDB, "tvdb_id": tvdb_id})),
        )
        .expect(times)
        .mount(server)
        .await;
}

#[tokio::test]
async fn tmdb_way_is_preferred() {
    let tv = tvdb_server(Duration::ZERO, 1).await;
    mount_remote_id(&tv, 0).await;
    let tm = MockServer::start().await;
    mount_external_ids(&tm, json!(TVDB), 1).await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, Some("k")));
    assert_eq!(
        episode_id(&t, &creds(), &s, both(), 1, 3, soon()).await,
        Some(5003)
    );
    // Specials by their TVDB numbers; everything cached.
    assert_eq!(
        episode_id(&t, &creds(), &s, both(), 0, 1, soon()).await,
        Some(5100)
    );
}

#[tokio::test]
async fn imdb_way_is_the_fallback() {
    // TMDB knows no TVDB id.
    let tv = tvdb_server(Duration::ZERO, 1).await;
    mount_remote_id(&tv, 1).await;
    let tm = MockServer::start().await;
    mount_external_ids(&tm, json!(null), 1).await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, Some("k")));
    assert_eq!(
        episode_id(&t, &creds(), &s, both(), 1, 2, soon()).await,
        Some(5002)
    );

    // No TMDB key or no TMDB id: straight to IMDb.
    let tv = tvdb_server(Duration::ZERO, 1).await;
    mount_remote_id(&tv, 1).await;
    let tm = MockServer::start().await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, None));
    assert_eq!(
        episode_id(&t, &creds(), &s, both(), 1, 1, soon()).await,
        Some(5001)
    );
    let s = tmdb(&tm, Some("k"));
    let imdb_only = SeriesIds {
        imdb: Some(IMDB),
        tmdb: None,
    };
    assert_eq!(
        episode_id(&t, &creds(), &s, imdb_only, 1, 1, soon()).await,
        Some(5001)
    );
    assert!(tm.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn unknown_episode_or_series_is_none() {
    let tv = tvdb_server(Duration::ZERO, 1).await;
    mount_remote_id(&tv, 1).await;
    let tm = MockServer::start().await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, None));
    // Not in TVDB's list (a new episode, a season TVDB does not have).
    assert_eq!(
        episode_id(&t, &creds(), &s, both(), 1, 4, soon()).await,
        None
    );
    assert_eq!(
        episode_id(&t, &creds(), &s, both(), 2, 1, soon()).await,
        None
    );
    // No ids at all: nothing is asked.
    let none = SeriesIds {
        imdb: None,
        tmdb: None,
    };
    let tv = MockServer::start().await;
    assert_eq!(
        episode_id(&tvdb(&tv), &creds(), &s, none, 1, 1, soon()).await,
        None
    );
    assert!(tv.received_requests().await.unwrap().is_empty());
    // TVDB knows no series with this IMDb id.
    let tv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t1"}})))
        .mount(&tv)
        .await;
    assert_eq!(
        episode_id(&tvdb(&tv), &creds(), &s, both(), 1, 1, soon()).await,
        None
    );
}

#[tokio::test]
async fn deadline_gives_none_without_waiting() {
    // A slow episode list.
    let tv = tvdb_server(Duration::from_secs(3), 1).await;
    mount_remote_id(&tv, 1).await;
    let tm = MockServer::start().await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, None));
    let started = Instant::now();
    assert_eq!(
        episode_id(
            &t,
            &creds(),
            &s,
            both(),
            1,
            1,
            started + Duration::from_millis(400)
        )
        .await,
        None
    );
    assert!(started.elapsed() < Duration::from_millis(1500));

    // A slow TMDB: the whole chain still ends at the deadline.
    let tv = tvdb_server(Duration::ZERO, 0).await;
    let tm = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{TMDB}/external_ids")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tvdb_id": TVDB}))
                .set_delay(Duration::from_secs(3)),
        )
        .mount(&tm)
        .await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, Some("k")));
    let started = Instant::now();
    assert_eq!(
        episode_id(
            &t,
            &creds(),
            &s,
            both(),
            1,
            1,
            started + Duration::from_millis(400)
        )
        .await,
        None
    );
    assert!(started.elapsed() < Duration::from_millis(1500));
}

/// `lookup` also gives the series when TVDB has no such episode (the
/// sources can still find the series by it), the air date of a found
/// episode and the id of the episode before when it aired the same day
/// (for a source holding both as one double episode).
#[tokio::test]
async fn lookup_keeps_the_series_without_the_episode() {
    let tv = tvdb_server(Duration::ZERO, 1).await;
    mount_remote_id(&tv, 1).await;
    let tm = MockServer::start().await;
    let (t, s) = (tvdb(&tv), tmdb(&tm, None));
    assert_eq!(
        lookup(&t, &creds(), &s, both(), 1, 3, soon()).await,
        Some(TvdbIds {
            series: TVDB,
            episode: Some(5003),
            aired: Some("2011-05-01".into()),
            previous: Some(5002),
            aired_ids: Some(aired_ids()),
        })
    );
    // The episode before has no air date: no first part of a double.
    assert_eq!(
        lookup(&t, &creds(), &s, both(), 1, 2, soon()).await,
        Some(TvdbIds {
            series: TVDB,
            episode: Some(5002),
            aired: Some("2011-05-01".into()),
            previous: None,
            aired_ids: Some(aired_ids()),
        })
    );
    assert_eq!(
        lookup(&t, &creds(), &s, both(), 1, 4, soon()).await,
        Some(TvdbIds {
            series: TVDB,
            episode: None,
            aired: None,
            previous: None,
            aired_ids: Some(aired_ids()),
        })
    );
}
