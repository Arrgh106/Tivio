//! The TVDB v4 connection against a wiremock TVDB: login with and without
//! PIN, the token in memory (reused, renewed once on 401, dropped on a key
//! change, a refused login remembered for a while), errors without contents,
//! paged episode lists within a deadline and cached remote ids.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tivio::net::NetPolicy;
use tivio::tvdb::{Credentials, Episode, SeriesInfo, Tvdb, TvdbError};
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A deadline no test reaches.
fn soon() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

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
    // Different ids: answers are cached.
    let ids = ["tt0000001", "tt0000002", "tt0000003"];
    for id in ids {
        mount_remote_id(&server, id, "t1", breaking_bad_remote()).await;
    }
    let t = tvdb(&server);
    let c = creds("key-1", None);
    for id in ids {
        assert_eq!(
            t.series_for_remote_id(&c, id, soon()).await,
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
    mount_remote_id(&server, "tt0000001", "new", breaking_bad_remote()).await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    assert_eq!(
        t.series_for_remote_id(&c, "tt0903747", soon()).await,
        Ok(Some(81189))
    );
    // The new token is kept (another id: answers are cached).
    assert_eq!(
        t.series_for_remote_id(&c, "tt0000001", soon()).await,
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
        tvdb(&server)
            .series_for_remote_id(&c, "tt0903747", soon())
            .await,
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
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("wrong-key", None);
    let err = t.check(&c).await.unwrap_err();
    assert_eq!(err, TvdbError::Unauthorized);
    assert!(!err.to_string().contains("wrong-key"));
    // The refusal is remembered: no second login.
    assert_eq!(
        t.series_episodes(&c, 81189, "default", "deu", soon()).await,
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
    // One id per key: answers are cached across keys.
    mount_remote_id(&server, "tt0000001", "ta", breaking_bad_remote()).await;
    mount_remote_id(&server, "tt0000002", "tb", breaking_bad_remote()).await;
    mount_remote_id(&server, "tt0000003", "tc", breaking_bad_remote()).await;
    let t = tvdb(&server);
    for (c, id) in [
        (creds("key-a", None), "tt0000001"),
        (creds("key-b", None), "tt0000002"),
        (creds("key-b", Some("1")), "tt0000003"),
    ] {
        assert_eq!(
            t.series_for_remote_id(&c, id, soon()).await,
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

/// TVDB episode id `season * 100 + number`.
fn episode(season: u32, number: u32, name: Option<&str>) -> serde_json::Value {
    json!({"id": season * 100 + number, "seasonNumber": season, "number": number, "absoluteNumber": number,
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
        json!([{"id": 9001, "seasonNumber": 0, "number": 1, "absoluteNumber": 0, "name": "", "aired": null},
               {"id": 9002, "seasonNumber": null, "number": 3},
               {"seasonNumber": 1, "number": 4},
               {"id": 0, "seasonNumber": 1, "number": 5}]),
        json!(null),
    )
    .mount(&server)
    .await;
    // Names are missing: the English list (same ids) is asked for once.
    Mock::given(method("GET"))
        .and(path("/series/81189/episodes/dvd/eng"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"episodes": [{"id": 9001, "seasonNumber": 0, "number": 1, "name": ""}]},
            "links": {"next": null}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    let expected = vec![
        Episode {
            id: 101,
            season: 1,
            number: 1,
            absolute: Some(1),
            name: Some("Der Einstieg".into()),
            aired: Some("2008-01-20".into()),
            overview: None,
            image: None,
            runtime: None,
        },
        Episode {
            id: 102,
            season: 1,
            number: 2,
            absolute: Some(2),
            name: None,
            aired: Some("2008-01-20".into()),
            overview: None,
            image: None,
            runtime: None,
        },
        Episode {
            id: 9001,
            season: 0,
            number: 1,
            absolute: None,
            name: None,
            aired: None,
            overview: None,
            image: None,
            runtime: None,
        },
    ];
    assert_eq!(
        t.series_episodes(&c, 81189, "dvd", "deu", soon()).await,
        Ok(expected.clone())
    );
    // From the cache (every page is expected exactly once).
    assert_eq!(
        t.series_episodes(&c, 81189, "dvd", "deu", soon()).await,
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
        .series_episodes(&c, 1, "default", "eng", soon())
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
            t.series_episodes(&c, 2, "default", "eng", soon()).await,
            Err(TvdbError::Unexpected)
        );
    }
    // Orders and languages are single path segments, nothing else.
    assert_eq!(
        t.series_episodes(&c, 2, "../x", "eng", soon()).await,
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
            t.series_episodes(&c, 3, "default", "eng", soon()).await,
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
        t.series_for_remote_id(&c, "tt0903747", soon()).await,
        Ok(Some(81189))
    );
    assert_eq!(
        t.series_for_remote_id(&c, "tt0133093", soon()).await,
        Ok(None)
    );
    assert_eq!(t.series_for_remote_id(&c, "1396", soon()).await, Ok(None));
    // Unknown to TVDB (404) and ids that are no single path segment.
    assert_eq!(
        t.series_for_remote_id(&c, "tt9999999", soon()).await,
        Ok(None)
    );
    assert_eq!(
        t.series_for_remote_id(&c, "../login", soon()).await,
        Ok(None)
    );
}

/// The name search: ids as text or number, the name in the language when
/// TVDB has it, the year only as four digits; cached; a blank text asks
/// nothing.
#[tokio::test]
async fn search_finds_series_by_name() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("query", "stargate"))
        .and(query_param("type", "series"))
        .and(header("authorization", "Bearer t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"tvdb_id": "72449", "name": "Stargate SG-1", "year": "1997",
             "translations": {"deu": "Stargate Kommando SG-1"}},
            {"tvdb_id": 70851, "name": "Stargate Atlantis", "year": "soon"},
            {"name": "no id"},
            {"tvdb_id": "x", "name": "bad id"}
        ]})))
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    let hits = t
        .search_series(&c, "stargate", "deu", soon())
        .await
        .unwrap();
    let hits: Vec<_> = hits
        .iter()
        .map(|h| (h.id, h.name.as_str(), h.year.as_deref()))
        .collect();
    assert_eq!(
        hits,
        vec![
            (72449, "Stargate Kommando SG-1", Some("1997")),
            (70851, "Stargate Atlantis", None),
        ]
    );
    // Cached (the mock expects one request), also with other spacing.
    assert!(
        t.search_series(&c, " stargate ", "deu", soon())
            .await
            .is_ok()
    );
    assert_eq!(t.search_series(&c, "  ", "deu", soon()).await, Ok(vec![]));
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

#[tokio::test]
async fn failed_login_is_remembered() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .and(body_json(json!({"apikey": "wrong-key"})))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&server)
        .await;
    mount_login(&server, json!({"apikey": "key-2"}), "t2", 1).await;
    mount_remote_id(&server, "tt0903747", "t2", breaking_bad_remote()).await;
    let t = tvdb(&server);
    let wrong = creds("wrong-key", None);
    // One login for two requests: no login storm with a refused key.
    for _ in 0..2 {
        assert_eq!(
            t.series_for_remote_id(&wrong, "tt0903747", soon()).await,
            Err(TvdbError::Unauthorized)
        );
    }
    assert_eq!(
        t.series_episodes(&wrong, 81189, "default", "eng", soon())
            .await,
        Err(TvdbError::Unauthorized)
    );
    // Other credentials log in at once.
    assert_eq!(
        t.series_for_remote_id(&creds("key-2", None), "tt0903747", soon())
            .await,
        Ok(Some(81189))
    );
    // The connection test always tries again (second expected login).
    assert_eq!(t.check(&wrong).await, Err(TvdbError::Unauthorized));
}

#[tokio::test]
async fn episodes_respect_the_deadline() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/series/4/episodes/default/eng"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"episodes": [episode(1, 1, None)]}}))
                .set_delay(Duration::from_secs(3)),
        )
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    let started = Instant::now();
    assert_eq!(
        t.series_episodes(
            &c,
            4,
            "default",
            "eng",
            started + Duration::from_millis(300)
        )
        .await,
        Err(TvdbError::Unreachable)
    );
    assert!(started.elapsed() < Duration::from_millis(1500));
    // The caller's deadline is no TVDB failure: a caller with time left
    // gets the list from the lookup still running (one request in all) …
    let expected = Ok(vec![Episode {
        id: 101,
        season: 1,
        number: 1,
        absolute: Some(1),
        name: None,
        aired: Some("2008-01-20".into()),
        overview: None,
        image: None,
        runtime: None,
    }]);
    assert_eq!(
        t.series_episodes(&c, 4, "default", "eng", soon()).await,
        expected
    );
    // … and so does anyone later, from the cache, whatever their deadline.
    assert_eq!(
        t.series_episodes(&c, 4, "default", "eng", Instant::now())
            .await,
        expected
    );
    // A deadline already past starts nothing at all.
    let past = Instant::now();
    assert_eq!(
        t.series_episodes(&c, 5, "default", "eng", past).await,
        Err(TvdbError::Unreachable)
    );
    assert_eq!(
        t.series_for_remote_id(&c, "tt0903747", past).await,
        Err(TvdbError::Unreachable)
    );
}

#[tokio::test]
async fn remote_ids_are_cached() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    for (id, response) in [
        (
            "tt0903747",
            ResponseTemplate::new(200).set_body_json(breaking_bad_remote()),
        ),
        ("tt9999999", ResponseTemplate::new(404)),
        ("tt0000500", ResponseTemplate::new(500)),
        (
            "tt0000600",
            ResponseTemplate::new(200)
                .set_body_json(breaking_bad_remote())
                .set_delay(Duration::from_secs(1)),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/search/remoteid/{id}")))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
    }
    let t = tvdb(&server);
    let c = creds("key-1", None);
    for _ in 0..2 {
        assert_eq!(
            t.series_for_remote_id(&c, "tt0903747", soon()).await,
            Ok(Some(81189))
        );
        assert_eq!(
            t.series_for_remote_id(&c, "tt9999999", soon()).await,
            Ok(None)
        );
        assert_eq!(
            t.series_for_remote_id(&c, "tt0000500", soon()).await,
            Err(TvdbError::Unexpected)
        );
    }
    // A slow answer: both short callers give up quickly (one request), the
    // lookup goes on in the background and fills the cache.
    let started = Instant::now();
    for _ in 0..2 {
        assert_eq!(
            t.series_for_remote_id(&c, "tt0000600", Instant::now() + Duration::from_millis(300))
                .await,
            Err(TvdbError::Unreachable)
        );
    }
    assert!(started.elapsed() < Duration::from_millis(1500));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        t.series_for_remote_id(&c, "tt0000600", Instant::now())
            .await,
        Ok(Some(81189))
    );
}

async fn mount_extended(server: &MockServer, id: u64, body: serde_json::Value, times: u64) {
    Mock::given(method("GET"))
        .and(path(format!("/series/{id}/extended")))
        .and(query_param("meta", "translations"))
        .and(header("authorization", "Bearer t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(times)
        .mount(server)
        .await;
}

fn extended(translations: serde_json::Value) -> serde_json::Value {
    json!({"status": "success", "data": {
        "id": 81189, "name": "Breaking Bad", "overview": "Original overview",
        "image": "https://artworks.thetvdb.com/banners/posters/81189-1.jpg",
        "year": "2008", "firstAired": "2008-01-20",
        "artworks": [
            {"image": "https://artworks.thetvdb.com/banners/posters/81189-2.jpg", "type": 2},
            {"image": "https://artworks.thetvdb.com/banners/fanart/81189-3.jpg", "type": 3}
        ],
        "genres": [{"id": 1, "name": "Drama"}, {"id": 2, "name": "Crime"}],
        "remoteIds": [{"id": "tt0903747", "type": 2, "sourceName": "IMDB"},
                      {"id": "1396", "type": 12, "sourceName": "TheMovieDB.com"}],
        "seasonTypes": [{"type": "default"}, {"type": "dvd"}, {"type": "absolute"}],
        "translations": translations
    }})
}

#[tokio::test]
async fn series_info_takes_translation_then_english() {
    let c = creds("key-1", None);
    let both = json!({
        "nameTranslations": [{"name": "Breaking Bad EN", "language": "eng"},
                             {"name": "Breaking Bad DE", "language": "deu"}],
        "overviewTranslations": [{"overview": "English text", "language": "eng"},
                                 {"overview": "Deutscher Text", "language": "deu"}]
    });
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(&server, 81189, extended(both), 1).await;
    let info = tvdb(&server)
        .series_info(&c, 81189, "deu", soon())
        .await
        .unwrap();
    assert_eq!(info.name, "Breaking Bad DE");
    assert_eq!(info.overview.as_deref(), Some("Deutscher Text"));

    // No German: English.
    let only_eng = json!({
        "nameTranslations": [{"name": "Breaking Bad EN", "language": "eng"}],
        "overviewTranslations": [{"overview": "English text", "language": "eng"}]
    });
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(&server, 81189, extended(only_eng), 1).await;
    let info = tvdb(&server)
        .series_info(&c, 81189, "deu", soon())
        .await
        .unwrap();
    assert_eq!(info.name, "Breaking Bad EN");
    assert_eq!(info.overview.as_deref(), Some("English text"));

    // Neither: the original name and overview.
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(&server, 81189, extended(json!(null)), 1).await;
    let info = tvdb(&server)
        .series_info(&c, 81189, "deu", soon())
        .await
        .unwrap();
    assert_eq!(info.name, "Breaking Bad");
    assert_eq!(info.overview.as_deref(), Some("Original overview"));
}

#[tokio::test]
async fn series_info_reads_season_types_and_imdb() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(&server, 81189, extended(json!(null)), 1).await;
    let info = tvdb(&server)
        .series_info(&creds("key-1", None), 81189, "eng", soon())
        .await
        .unwrap();
    // The artworks must be asked for: no `short=true`.
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .filter(|r| r.url.path().ends_with("/extended"))
            .all(|r| r.url.query() == Some("meta=translations"))
    );
    assert_eq!(
        info,
        SeriesInfo {
            id: 81189,
            name: "Breaking Bad".into(),
            overview: Some("Original overview".into()),
            year: Some("2008".into()),
            poster: Some("https://artworks.thetvdb.com/banners/posters/81189-1.jpg".into()),
            background: Some("https://artworks.thetvdb.com/banners/fanart/81189-3.jpg".into()),
            genres: vec!["Drama".into(), "Crime".into()],
            imdb: Some("tt0903747".into()),
            orders: vec!["default".into(), "dvd".into(), "absolute".into()],
            ended: false,
        }
    );
    // Year from the first air date, no artworks, no IMDb id.
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(
        &server,
        7,
        json!({"data": {"id": 7, "name": "Mini", "firstAired": "1999-05-01"}}),
        1,
    )
    .await;
    let info = tvdb(&server)
        .series_info(&creds("key-1", None), 7, "eng", soon())
        .await
        .unwrap();
    assert_eq!(info.year.as_deref(), Some("1999"));
    assert_eq!(info.background, None);
    assert_eq!(info.imdb, None);
    assert!(info.orders.is_empty() && info.genres.is_empty());
}

/// An IMDb entry that is no IMDb id (`tt` and digits) is ignored; a later
/// valid one counts.
#[tokio::test]
async fn series_info_ignores_invalid_imdb_ids() {
    for (ids, want) in [
        (json!([{"id": "nm0000123", "sourceName": "IMDB"}]), None),
        (json!([{"id": "tt", "sourceName": "IMDB"}]), None),
        (json!([{"id": "tt12a4", "sourceName": "IMDB"}]), None),
        (json!([{"id": "tt0903747-x", "sourceName": "IMDB"}]), None),
        (
            json!([{"id": "tt1234567890123", "sourceName": "IMDB"}]),
            None,
        ),
        (
            json!([{"id": "ttx", "sourceName": "IMDB"},
                   {"id": " tt0903747 ", "sourceName": "IMDB"}]),
            Some("tt0903747"),
        ),
    ] {
        let server = MockServer::start().await;
        mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
        mount_extended(
            &server,
            8,
            json!({"data": {"id": 8, "name": "Ids", "remoteIds": ids}}),
            1,
        )
        .await;
        let info = tvdb(&server)
            .series_info(&creds("key-1", None), 8, "eng", soon())
            .await
            .unwrap();
        assert_eq!(info.imdb.as_deref(), want, "{ids}");
    }
}

#[tokio::test]
async fn episode_carries_overview_image_runtime() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    let list = |name: serde_json::Value, overview: serde_json::Value| {
        json!({"data": {"episodes": [
            {"id": 101, "seasonNumber": 1, "number": 1, "name": name, "overview": overview,
             "image": "https://artworks.thetvdb.com/banners/episodes/1/101.jpg", "runtime": 58}
        ]}, "links": {"next": null}})
    };
    Mock::given(method("GET"))
        .and(path("/series/81189/episodes/default/deu"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(list(json!("Pilot DE"), json!(null))),
        )
        .expect(1)
        .mount(&server)
        .await;
    // English fills the missing overview (and only that).
    Mock::given(method("GET"))
        .and(path("/series/81189/episodes/default/eng"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(list(json!("Pilot EN"), json!("English text"))),
        )
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    let expected = Ok(vec![Episode {
        id: 101,
        season: 1,
        number: 1,
        absolute: None,
        name: Some("Pilot DE".into()),
        aired: None,
        overview: Some("English text".into()),
        image: Some("https://artworks.thetvdb.com/banners/episodes/1/101.jpg".into()),
        runtime: Some(58),
    }]);
    assert_eq!(
        t.series_episodes(&c, 81189, "default", "deu", soon()).await,
        expected
    );
    // Both lists are cached (one request each), also the English one.
    assert_eq!(
        t.series_episodes(&c, 81189, "default", "deu", soon()).await,
        expected
    );
    let english = t
        .series_episodes(&c, 81189, "default", "eng", soon())
        .await
        .unwrap();
    assert_eq!(english[0].name.as_deref(), Some("Pilot EN"));
}

#[tokio::test]
async fn series_info_cached_and_failure_remembered() {
    let c = creds("key-1", None);
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    // One request per language.
    mount_extended(&server, 81189, extended(json!(null)), 2).await;
    let t = tvdb(&server);
    for _ in 0..2 {
        assert!(t.series_info(&c, 81189, "eng", soon()).await.is_ok());
    }
    // Another language is another lookup.
    assert!(t.series_info(&c, 81189, "deu", soon()).await.is_ok());

    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/series/9/extended"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    for _ in 0..2 {
        assert_eq!(
            t.series_info(&c, 9, "eng", soon()).await,
            Err(TvdbError::Unexpected)
        );
    }
    // One plain path segment only; an unknown series is no answer.
    assert_eq!(
        t.series_info(&c, 9, "../x", soon()).await,
        Err(TvdbError::Unexpected)
    );
    assert_eq!(
        t.series_info(&c, 0, "eng", soon()).await,
        Err(TvdbError::Unexpected)
    );
}

#[tokio::test]
async fn series_info_uses_the_field_of_each_list() {
    // An overview entry that also carries a `name` must not become the title.
    let translations = json!({
        "nameTranslations": [{"name": "Titel DE", "language": "deu"}],
        "overviewTranslations": [{"name": "Falscher Titel", "overview": "Echte Beschreibung", "language": "deu"}]
    });
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(&server, 81189, extended(translations), 1).await;
    let info = tvdb(&server)
        .series_info(&creds("key-1", None), 81189, "deu", soon())
        .await
        .unwrap();
    assert_eq!(info.name, "Titel DE");
    assert_eq!(info.overview.as_deref(), Some("Echte Beschreibung"));

    // Empty texts do not count: the English one is taken.
    let translations = json!({
        "nameTranslations": [{"name": " ", "language": "deu"}, {"name": "Title EN", "language": "eng"}],
        "overviewTranslations": [{"overview": "", "language": "deu"}, {"overview": "Text EN", "language": "eng"}]
    });
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    mount_extended(&server, 81189, extended(translations), 1).await;
    let info = tvdb(&server)
        .series_info(&creds("key-1", None), 81189, "deu", soon())
        .await
        .unwrap();
    assert_eq!(info.name, "Title EN");
    assert_eq!(info.overview.as_deref(), Some("Text EN"));
}

#[tokio::test]
async fn failed_english_fallback_is_kept_only_briefly() {
    let server = MockServer::start().await;
    mount_login(&server, json!({"apikey": "key-1"}), "t1", 1).await;
    Mock::given(method("GET"))
        .and(path("/series/5/episodes/default/deu"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"episodes": [{"id": 101, "seasonNumber": 1, "number": 1, "name": "Pilot DE"}]}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/5/episodes/default/eng"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let t = tvdb(&server);
    let c = creds("key-1", None);
    // The localized list comes back although the fallback failed …
    for _ in 0..2 {
        let list = t
            .series_episodes(&c, 5, "default", "deu", soon())
            .await
            .unwrap();
        assert_eq!(list[0].name.as_deref(), Some("Pilot DE"));
        assert_eq!(list[0].overview, None);
    }
    // … and within the failure time nothing is fetched again (the
    // expectations above count one request each); the English failure
    // itself is remembered likewise.
    assert_eq!(
        t.series_episodes(&c, 5, "default", "eng", soon()).await,
        Err(TvdbError::Unexpected)
    );
}
