//! The TVDB v4 connection against a wiremock TVDB: login with and without
//! PIN, the token in memory (reused, renewed once on 401, dropped on a key
//! change), errors without contents, paged episode lists and remote ids.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tivio::net::NetPolicy;
use tivio::tvdb::{Credentials, Episode, Tvdb, TvdbError};
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tvdb(server: &MockServer) -> Tvdb {
    Tvdb::new(server.uri().parse().unwrap(), NetPolicy::AllowPrivate)
}

fn creds(apikey: &str, pin: Option<&str>) -> Credentials {
    Credentials {
        apikey: apikey.into(),
        pin: pin.map(str::to_owned),
    }
}

fn token(value: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"status": "success", "data": {"token": value}}))
}

async fn mount_login(server: &MockServer, body: serde_json::Value, value: &str, times: u64) {
    Mock::given(method("POST"))
        .and(path("/login"))
        .and(body_json(body))
        .respond_with(token(value))
        .expect(times)
        .mount(server)
        .await;
}

async fn mount_series(server: &MockServer, bearer: &str, times: u64) {
    Mock::given(method("GET"))
        .and(path("/series/81189"))
        .and(header("authorization", format!("Bearer {bearer}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"status": "success", "data": {"id": 81189, "name": "Breaking Bad", "year": "2008"}}),
        ))
        .expect(times)
        .mount(server)
        .await;
}

async fn mount_remote_id(server: &MockServer, id: &str, bearer: &str, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{id}")))
        .and(header("authorization", format!("Bearer {bearer}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn breaking_bad_remote() -> serde_json::Value {
    json!({"status": "success", "data": [
        {"movie": {"id": 5}},
        {"series": {"id": 81189, "name": "Breaking Bad"}}
    ]})
}

#[tokio::test]
async fn login_without_pin() {
    let server = MockServer::start().await;
    // `body_json` matches the whole body: no `pin` field at all.
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_series(&server, "t1", 1).await;
    let name = tvdb(&server).check(&creds("key-1", None)).await;
    assert_eq!(name, Ok("Breaking Bad".to_owned()));
    // A blank PIN counts as none.
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_series(&server, "t1", 1).await;
    let name = tvdb(&server).check(&creds("key-1", Some("  "))).await;
    assert_eq!(name, Ok("Breaking Bad".to_owned()));
}

#[tokio::test]
async fn login_with_pin_sends_pin() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1", "pin": "4711"}), "t1", 1).await;
    mount_series(&server, "t1", 1).await;
    let name = tvdb(&server).check(&creds("key-1", Some("4711"))).await;
    assert_eq!(name, Ok("Breaking Bad".to_owned()));
}

#[tokio::test]
async fn token_reused() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_remote_id(&server, "tt0903747", "t1", breaking_bad_remote()).await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    for _ in 0..3 {
        assert_eq!(
            t.series_for_remote_id(&c, "tt0903747").await,
            Ok(Some(81189))
        );
    }
}

#[tokio::test]
async fn reauth_once_on_401() {
    // The stored token expired: one new login, the request is repeated.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(token("old"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(token("new"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0903747"))
        .and(header("authorization", "Bearer old"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    mount_remote_id(&server, "tt0903747", "new", breaking_bad_remote()).await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    assert_eq!(
        t.series_for_remote_id(&c, "tt0903747").await,
        Ok(Some(81189))
    );
    // The new token is kept.
    assert_eq!(
        t.series_for_remote_id(&c, "tt0903747").await,
        Ok(Some(81189))
    );

    // A 401 after the new login too: unauthorized, no loop.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(token("t"))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0903747"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&server)
        .await;
    assert_eq!(
        tvdb(&server).series_for_remote_id(&c, "tt0903747").await,
        Err(TvdbError::Unauthorized)
    );
}

#[tokio::test]
async fn wrong_key_is_unauthorized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(json!({"status": "failure", "message": "InvalidAPIKey wrong-key"})),
        )
        .expect(2)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("wrong-key", None);
    let err = t.check(&c).await.unwrap_err();
    assert_eq!(err, TvdbError::Unauthorized);
    assert!(!err.to_string().contains("wrong-key"));
    // Not remembered: the next call asks again.
    assert_eq!(
        t.series_episodes(&c, 81189, "default", "deu").await,
        Err(TvdbError::Unauthorized)
    );
}

#[tokio::test]
async fn timeout_is_unreachable() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(token("t1").set_delay(Duration::from_secs(7)))
        .mount(&server)
        .await;
    let started = std::time::Instant::now();
    assert_eq!(
        tvdb(&server).check(&creds("key-1", None)).await,
        Err(TvdbError::Unreachable)
    );
    assert!(started.elapsed() < Duration::from_secs(7));
    // Nobody listening at all.
    // (wiremock keeps dropped servers in a pool, so a released port is used.)
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let t = Tvdb::new(
        format!("http://127.0.0.1:{port}").parse().unwrap(),
        NetPolicy::AllowPrivate,
    );
    assert_eq!(
        t.check(&creds("key-1", None)).await,
        Err(TvdbError::Unreachable)
    );
}

#[tokio::test]
async fn new_key_drops_token() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-a"}), "ta", 1).await;
    mount_login(&server, json!({"apikey": "key-b"}), "tb", 1).await;
    mount_login(&server, json!({"apikey": "key-b", "pin": "1"}), "tc", 1).await;
    mount_remote_id(&server, "tt0903747", "ta", breaking_bad_remote()).await;
    mount_remote_id(&server, "tt0903747", "tb", breaking_bad_remote()).await;
    mount_remote_id(&server, "tt0903747", "tc", breaking_bad_remote()).await;
    let t = tvdb(&server);
    for c in [
        creds("key-a", None),
        creds("key-b", None),
        creds("key-b", Some("1")),
    ] {
        assert_eq!(
            t.series_for_remote_id(&c, "tt0903747").await,
            Ok(Some(81189))
        );
    }
    let used: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter_map(|r| r.headers.get("authorization"))
        .map(|h| h.to_str().unwrap().to_owned())
        .collect();
    assert_eq!(used, ["Bearer ta", "Bearer tb", "Bearer tc"]);
}

fn episode(season: u32, number: u32, name: Option<&str>) -> serde_json::Value {
    json!({"id": 1, "seasonNumber": season, "number": number, "absoluteNumber": number,
           "name": name, "aired": "2008-01-20"})
}

#[tokio::test]
async fn episodes_follow_pages() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    let page = |n: &str, episodes: serde_json::Value, next: serde_json::Value| {
        Mock::given(method("GET"))
            .and(path("/series/81189/episodes/dvd/deu"))
            .and(query_param("page", n))
            .and(header("authorization", "Bearer t1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "status": "success",
                "data": {"series": {"id": 81189}, "episodes": episodes},
                "links": {"prev": null, "self": "x", "next": next, "total_items": 3, "page_size": 2}
            })))
            .expect(1)
    };
    page(
        "0",
        json!([episode(1, 1, Some(" Der Einstieg ")), episode(1, 2, None)]),
        json!("https://api4.thetvdb.com/v4/series/81189/episodes/dvd/deu?page=1"),
    )
    .mount(&server)
    .await;
    page(
        "1",
        json!([{"seasonNumber": 0, "number": 1, "absoluteNumber": 0, "name": "", "aired": null},
               {"seasonNumber": null, "number": 3}]),
        json!(null),
    )
    .mount(&server)
    .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    let expected = vec![
        Episode {
            season: 1,
            number: 1,
            absolute: Some(1),
            name: Some("Der Einstieg".into()),
            aired: Some("2008-01-20".into()),
        },
        Episode {
            season: 1,
            number: 2,
            absolute: Some(2),
            name: None,
            aired: Some("2008-01-20".into()),
        },
        Episode {
            season: 0,
            number: 1,
            absolute: None,
            name: None,
            aired: None,
        },
    ];
    assert_eq!(
        t.series_episodes(&c, 81189, "dvd", "deu").await,
        Ok(expected.clone())
    );
    // From the cache (every page is expected exactly once).
    assert_eq!(
        t.series_episodes(&c, 81189, "dvd", "deu").await,
        Ok(expected)
    );

    // A list that never ends: at most 20 pages.
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/series/1/episodes/default/eng"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"episodes": [episode(1, 1, Some("x"))]},
            "links": {"next": "more"}
        })))
        .expect(20)
        .mount(&server)
        .await;
    let all = tvdb(&server)
        .series_episodes(&c, 1, "default", "eng")
        .await
        .unwrap();
    assert_eq!(all.len(), 20);

    // A failure is remembered for a short while: no second request.
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/series/2/episodes/default/eng"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    for _ in 0..2 {
        assert_eq!(
            t.series_episodes(&c, 2, "default", "eng").await,
            Err(TvdbError::Unexpected)
        );
    }
    // Orders and languages are single path segments, nothing else.
    assert_eq!(
        t.series_episodes(&c, 2, "../x", "eng").await,
        Err(TvdbError::Unexpected)
    );
}

#[tokio::test]
async fn missing_later_page_is_a_failure() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/series/3/episodes/default/eng"))
        .and(query_param("page", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"episodes": [episode(1, 1, Some("x"))]},
            "links": {"next": "more"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/3/episodes/default/eng"))
        .and(query_param("page", "1"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    // Not a shortened list; remembered like any failure (no second request).
    for _ in 0..2 {
        assert_eq!(
            t.series_episodes(&c, 3, "default", "eng").await,
            Err(TvdbError::Unexpected)
        );
    }
}

#[tokio::test]
async fn remote_id_maps_to_series() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_remote_id(&server, "tt0903747", "t1", breaking_bad_remote()).await;
    mount_remote_id(
        &server,
        "tt0133093",
        "t1",
        json!({"status": "success", "data": [{"movie": {"id": 169}}]}),
    )
    .await;
    mount_remote_id(
        &server,
        "1396",
        "t1",
        json!({"status": "success", "data": null}),
    )
    .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    assert_eq!(
        t.series_for_remote_id(&c, "tt0903747").await,
        Ok(Some(81189))
    );
    assert_eq!(t.series_for_remote_id(&c, "tt0133093").await, Ok(None));
    assert_eq!(t.series_for_remote_id(&c, "1396").await, Ok(None));
    // Unknown to TVDB (404) and ids that are no single path segment.
    assert_eq!(t.series_for_remote_id(&c, "tt9999999").await, Ok(None));
    assert_eq!(t.series_for_remote_id(&c, "../login").await, Ok(None));
}

#[tokio::test]
async fn nothing_secret_in_error_text() {
    let server = MockServer::start().await;
    mount_login(
        &server,
        json!({"apikey": "secret-key", "pin": "secret-pin"}),
        "secret-token",
        1,
    )
    .await;
    // A decoding message would quote this answer.
    Mock::given(method("GET"))
        .and(path("/series/81189"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": "secret-body"})))
        .mount(&server)
        .await;
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer({
            let captured = captured.clone();
            move || captured.clone()
        })
        .finish();
    let log = tracing::subscriber::set_default(subscriber);
    // Other tests run in parallel threads without a subscriber (see
    // `web_root.rs`): a second, idle dispatcher keeps the interest per call.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    tracing::callsite::rebuild_interest_cache();
    let t = tvdb(&server);
    let c = creds("secret-key", Some("secret-pin"));
    let err = t.check(&c).await.unwrap_err();
    drop(log);
    assert_eq!(err, TvdbError::Unexpected);
    let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(logged.contains("TVDB-Antwort nicht lesbar"), "{logged}");
    let mut texts = vec![format!("{c:?}"), format!("{t:?}"), logged];
    for e in [
        TvdbError::Unauthorized,
        TvdbError::Unreachable,
        TvdbError::Unexpected,
    ] {
        texts.push(e.to_string());
        texts.push(format!("{e:?}"));
    }
    for text in texts {
        assert!(!text.contains("secret"), "{text}");
    }
    assert!(!TvdbError::Unauthorized.to_string().is_empty());
}

/// Log output of a test (see `nothing_secret_in_error_text`).
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
