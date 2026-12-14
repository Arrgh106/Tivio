use std::sync::Arc;

use serde_json::json;
use tivio::net::NetPolicy;
use tivio::providers::xtream::{Xtream, XtreamIndexCache};
use tivio::providers::{MediaRef, StreamCandidate, StreamProvider};
use tivio::tmdb::{MediaKind, ScopedTmdb, Tmdb};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn provider(server: &MockServer, tmdb: ScopedTmdb) -> Xtream {
    Xtream {
        internal: server.uri().parse().unwrap(),
        public: "https://tv.example.org/".parse().unwrap(),
        user: "uschi".into(),
        pass: "p4ss".into(),
        tmdb,
        cache: Arc::new(XtreamIndexCache::default()),
        policy: NetPolicy::AllowPrivate,
    }
}

fn api(action: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .and(query_param("username", "uschi"))
        .and(query_param("password", "p4ss"))
        .and(query_param("action", action))
}

async fn mount_lists(server: &MockServer) {
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"stream_id": 11, "name": "Matrix", "tmdb": "603", "container_extension": "mkv"},
            {"stream_id": 12, "name": "Number", "tmdb": 604, "container_extension": "mp4"},
            {"stream_id": 13, "name": "Zero", "tmdb": "0", "container_extension": "mp4"},
            {"stream_id": 14, "name": "Empty", "tmdb": "", "container_extension": "mp4"},
            {"stream_id": 15, "name": "Missing", "container_extension": "mp4"},
            {"stream_id": 16, "name": "Junk", "tmdb": "abc", "container_extension": "mp4"},
            {"stream_id": 17, "name": "Negative", "tmdb": -5, "container_extension": "mp4"},
            {"stream_id": 18, "name": "Null", "tmdb": null, "container_extension": "mp4"},
            {"stream_id": 19, "name": "Float", "tmdb": 1.5, "container_extension": "mp4"}
        ])))
        .mount(server)
        .await;
    api("get_series")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"series_id": 70, "name": "Show", "tmdb": "1396"},
            {"series_id": 71, "name": "NoId", "tmdb": "0"}
        ])))
        .mount(server)
        .await;
}

fn movie(tmdb: u64) -> MediaRef {
    MediaRef::Movie {
        imdb: None,
        tmdb: Some(tmdb),
    }
}

fn urls(v: &[StreamCandidate]) -> Vec<&str> {
    v.iter().map(|c| c.url.as_str()).collect()
}

/// TMDB at the mock with `key` as fallback (`TMDB_API_KEY`).
fn tmdb_at(server: &MockServer, key: Option<&str>) -> ScopedTmdb {
    Arc::new(Tmdb::with_base_url(
        key.map(str::to_string),
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ))
    .scoped(None)
}

/// No TMDB key at all.
fn no_tmdb() -> ScopedTmdb {
    Arc::new(Tmdb::new(None)).scoped(None)
}

#[tokio::test]
async fn movie_by_tmdb() {
    let server = MockServer::start().await;
    mount_lists(&server).await;
    let p = provider(&server, no_tmdb());
    let r = p.streams(&movie(603)).await.unwrap();
    assert_eq!(urls(&r), ["https://tv.example.org/movie/uschi/p4ss/11.mkv"]);
    let r = p.streams(&movie(604)).await.unwrap();
    assert_eq!(urls(&r), ["https://tv.example.org/movie/uschi/p4ss/12.mp4"]);
    assert!(p.streams(&movie(999)).await.unwrap().is_empty());
}

#[tokio::test]
async fn items_without_tmdb_are_skipped() {
    let server = MockServer::start().await;
    mount_lists(&server).await;
    let p = provider(&server, no_tmdb());
    // 0 and 1 are what the invalid ids could have been coerced to.
    for t in [0, 1, 5] {
        assert!(p.streams(&movie(t)).await.unwrap().is_empty(), "{t}");
    }
    // series 71 has tmdb "0": never found, not even under 0
    let ep = MediaRef::Episode {
        imdb: None,
        tmdb: Some(0),
        season: 1,
        episode: 1,
        tvdb_series: None,
        tvdb_episode: None,
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
    };
    assert!(p.streams(&ep).await.unwrap().is_empty());
}

#[tokio::test]
async fn index_is_cached_between_requests() {
    let server = MockServer::start().await;
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    api("get_series")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    p.streams(&movie(1)).await.unwrap();
    p.streams(&movie(2)).await.unwrap();
}

#[tokio::test]
async fn imdb_request_maps_via_tmdb() {
    let server = MockServer::start().await;
    mount_lists(&server).await;
    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .and(query_param("external_source", "imdb_id"))
        .and(query_param("api_key", "TMDBKEY"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 603}], "tv_results": []
        })))
        .expect(1)
        .mount(&tmdb_server)
        .await;
    let p = provider(&server, tmdb_at(&tmdb_server, Some("TMDBKEY")));
    let m = MediaRef::Movie {
        imdb: Some("tt0133093".into()),
        tmdb: None,
    };
    let r = p.streams(&m).await.unwrap();
    assert_eq!(urls(&r), ["https://tv.example.org/movie/uschi/p4ss/11.mkv"]);
    // second lookup is served from the TMDB cache (expect(1) above)
    assert_eq!(p.streams(&m).await.unwrap().len(), 1);
}

#[tokio::test]
async fn tmdb_negative_result_is_cached_too() {
    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0000001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [], "tv_results": []
        })))
        .expect(1)
        .mount(&tmdb_server)
        .await;
    let t = tmdb_at(&tmdb_server, Some("K"));
    assert_eq!(t.imdb_to_tmdb("tt0000001", MediaKind::Movie).await, None);
    assert_eq!(t.imdb_to_tmdb("tt0000001", MediaKind::Movie).await, None);
}

#[tokio::test]
async fn tmdb_series_uses_tv_results() {
    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0903747"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 1}], "tv_results": [{"id": 1396}]
        })))
        .mount(&tmdb_server)
        .await;
    let t = tmdb_at(&tmdb_server, Some("K"));
    assert_eq!(
        t.imdb_to_tmdb("tt0903747", MediaKind::Series).await,
        Some(1396)
    );
    assert_eq!(t.imdb_to_tmdb("tt0903747", MediaKind::Movie).await, Some(1));
}

#[tokio::test]
async fn no_tmdb_key_means_no_imdb_mapping() {
    let server = MockServer::start().await;
    mount_lists(&server).await;
    let tmdb_server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 603}], "tv_results": []
        })))
        .expect(0)
        .mount(&tmdb_server)
        .await;
    let p = provider(&server, tmdb_at(&tmdb_server, None));
    let m = MediaRef::Movie {
        imdb: Some("tt0133093".into()),
        tmdb: None,
    };
    assert!(p.streams(&m).await.unwrap().is_empty());
}

#[tokio::test]
async fn tmdb_failure_is_none_and_key_not_in_debug() {
    let shared = Arc::new(Tmdb::with_base_url(
        Some("SECRETKEY".into()),
        "http://127.0.0.1:1/".parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let t = shared.scoped(None);
    assert_eq!(t.imdb_to_tmdb("tt1", MediaKind::Movie).await, None);
    assert!(!format!("{shared:?}").contains("SECRETKEY"));
    assert!(!format!("{t:?}").contains("SECRETKEY"));
    let own = shared.scoped(Some("PROFILEKEY".into()));
    assert!(!format!("{own:?}").contains("PROFILEKEY"));
}

#[tokio::test]
async fn tmdb_redirect_is_not_followed() {
    let target = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 603}], "tv_results": []
        })))
        .mount(&target)
        .await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", target.uri()))
        .mount(&server)
        .await;
    let t = tmdb_at(&server, Some("K"));
    assert_eq!(t.imdb_to_tmdb("tt1", MediaKind::Movie).await, None);
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn episode_url() {
    let server = MockServer::start().await;
    mount_lists(&server).await;
    api("get_series_info")
        .and(query_param("series_id", "70"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "episodes": {
                "1": [
                    {"id": "9001", "episode_num": 1, "season": 1, "container_extension": "mkv"},
                    {"id": 9002, "episode_num": "2", "season": 1, "container_extension": "mp4"}
                ],
                "2": [
                    {"id": "9101", "episode_num": 1, "season": 2, "container_extension": "avi"}
                ]
            }
        })))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let ep = |season, episode| MediaRef::Episode {
        imdb: None,
        tmdb: Some(1396),
        season,
        episode,
        tvdb_series: None,
        tvdb_episode: None,
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
    };
    let r = p.streams(&ep(1, 2)).await.unwrap();
    assert_eq!(
        urls(&r),
        ["https://tv.example.org/series/uschi/p4ss/9002.mp4"]
    );
    let r = p.streams(&ep(2, 1)).await.unwrap();
    assert_eq!(
        urls(&r),
        ["https://tv.example.org/series/uschi/p4ss/9101.avi"]
    );
    assert!(p.streams(&ep(3, 1)).await.unwrap().is_empty());
    assert!(p.streams(&ep(1, 9)).await.unwrap().is_empty());
}

fn no_secrets(e: &anyhow::Error, secrets: &[&str]) {
    for s in [format!("{e:#}"), format!("{e:?}")] {
        for secret in secrets {
            assert!(!s.contains(secret), "{secret} leaked in: {s}");
        }
    }
}

#[tokio::test]
async fn errors_do_not_leak_credentials() {
    // unreachable: reqwest's own error would print the URL with the query
    let p = Xtream {
        internal: "http://127.0.0.1:1/".parse().unwrap(),
        public: "https://tv.example.org/".parse().unwrap(),
        user: "SECRETUSER".into(),
        pass: "SECRETPASS".into(),
        tmdb: no_tmdb(),
        cache: Arc::default(),
        policy: NetPolicy::AllowPrivate,
    };
    let e = p.streams(&movie(1)).await.unwrap_err();
    no_secrets(&e, &["SECRETUSER", "SECRETPASS"]);
}

#[tokio::test]
async fn http_error_and_garbage_do_not_leak_credentials() {
    let server = MockServer::start().await;
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let e = p.streams(&movie(1)).await.unwrap_err();
    no_secrets(&e, &["uschi", "p4ss"]);

    let server = MockServer::start().await;
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>nope"))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let e = p.streams(&movie(1)).await.unwrap_err();
    no_secrets(&e, &["uschi", "p4ss"]);
}

#[tokio::test]
async fn series_info_error_is_skipped() {
    let server = MockServer::start().await;
    mount_lists(&server).await;
    api("get_series_info")
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let ep = MediaRef::Episode {
        imdb: None,
        tmdb: Some(1396),
        season: 1,
        episode: 1,
        tvdb_series: None,
        tvdb_episode: None,
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
    };
    // a failing series is skipped (warned without URL), not an error
    assert!(p.streams(&ep).await.unwrap().is_empty());
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let target = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&target)
        .await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "Location",
            format!("{}/redir?username=uschi&password=p4ss", target.uri()),
        ))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let e = p.streams(&movie(1)).await.unwrap_err();
    no_secrets(&e, &["uschi", "p4ss"]);
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "redirect was followed"
    );
}

#[test]
fn candidate_debug_redacts_xtream_credentials() {
    let c = StreamCandidate {
        url: "https://tv.example.org/movie/SECRETUSER/SECRETPASS/11.mkv".into(),
        height: None,
        hdr: None,
        languages: vec![],
        size_bytes: None,
        filename: None,
        channel: None,
        notes: Vec::new(),
        geo: None,
    };
    let d = format!("{c:?} {:#?}", vec![c.clone()]);
    assert!(
        !d.contains("SECRETUSER") && !d.contains("SECRETPASS"),
        "{d}"
    );
    assert!(d.contains("11.mkv"));
}

fn creds_provider(server: &MockServer, user: &str, pass: &str) -> Xtream {
    Xtream {
        user: user.into(),
        pass: pass.into(),
        ..provider(server, no_tmdb())
    }
}

async fn mount_one_movie(server: &MockServer, user: &str, pass: &str) {
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .and(query_param("username", user))
        .and(query_param("password", pass))
        .and(query_param("action", "get_vod_streams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"stream_id": 11, "tmdb": 603, "container_extension": "mkv"}
        ])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .and(query_param("action", "get_series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(server)
        .await;
}

#[tokio::test]
async fn special_characters_in_credentials_are_encoded_in_stream_urls() {
    let server = MockServer::start().await;
    let (user, pass) = ("u@x y", "p/ss?#%..");
    mount_one_movie(&server, user, pass).await;
    let p = creds_provider(&server, user, pass);
    let r = p.streams(&movie(603)).await.unwrap();
    let url = r[0].url.as_str();
    assert_eq!(
        url,
        "https://tv.example.org/movie/u@x%20y/p%2Fss%3F%23%25../11.mkv"
    );
    let parsed: reqwest::Url = url.parse().unwrap();
    assert_eq!(parsed.path_segments().unwrap().count(), 4);
    let d = tivio::providers::redact_url(url);
    assert_eq!(d, "https://tv.example.org/movie/***/***/11.mkv");
}

#[tokio::test]
async fn dot_segment_credentials_are_refused() {
    let server = MockServer::start().await;
    mount_one_movie(&server, "uschi", "..").await;
    let p = creds_provider(&server, "uschi", "..");
    // no parser keeps ".." as a path segment, so no URL is built at all
    let e = p.streams(&movie(603)).await.unwrap_err();
    no_secrets(&e, &["uschi", ".."]);
    let p = creds_provider(&server, "..", "x");
    assert!(p.streams(&movie(603)).await.is_err());
}

#[tokio::test]
async fn transient_tmdb_error_is_not_cached() {
    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [{"id": 603}], "tv_results": []
        })))
        .with_priority(2)
        .mount(&tmdb_server)
        .await;
    let t = tmdb_at(&tmdb_server, Some("K"));
    assert_eq!(t.imdb_to_tmdb("tt0133093", MediaKind::Movie).await, None);
    assert_eq!(
        t.imdb_to_tmdb("tt0133093", MediaKind::Movie).await,
        Some(603)
    );
}

#[tokio::test]
async fn tmdb_id_is_an_alias_of_tmdb() {
    let server = MockServer::start().await;
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"stream_id": 21, "tmdb_id": "700", "container_extension": "mp4"},
            {"stream_id": 22, "tmdb": "0", "tmdb_id": 701, "container_extension": "mp4"}
        ])))
        .mount(&server)
        .await;
    api("get_series")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"series_id": 80, "tmdb_id": 1399}
        ])))
        .mount(&server)
        .await;
    api("get_series_info")
        .and(query_param("series_id", "80"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "episodes": {"1": [{"id": "5", "episode_num": 1, "container_extension": "mkv"}]}
        })))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let r = p.streams(&movie(700)).await.unwrap();
    assert_eq!(urls(&r), ["https://tv.example.org/movie/uschi/p4ss/21.mp4"]);
    let r = p.streams(&movie(701)).await.unwrap();
    assert_eq!(urls(&r), ["https://tv.example.org/movie/uschi/p4ss/22.mp4"]);
    let ep = MediaRef::Episode {
        imdb: None,
        tmdb: Some(1399),
        season: 1,
        episode: 1,
        tvdb_series: None,
        tvdb_episode: None,
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
    };
    assert_eq!(p.streams(&ep).await.unwrap().len(), 1);
}

#[tokio::test]
async fn one_failing_series_info_keeps_the_other_episodes() {
    let server = MockServer::start().await;
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    api("get_series")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"series_id": 90, "tmdb": 1396},
            {"series_id": 91, "tmdb": 1396}
        ])))
        .mount(&server)
        .await;
    api("get_series_info")
        .and(query_param("series_id", "90"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    api("get_series_info")
        .and(query_param("series_id", "91"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "episodes": {"1": [{"id": "77", "episode_num": 1, "container_extension": "mkv"}]}
        })))
        .mount(&server)
        .await;
    let p = provider(&server, no_tmdb());
    let ep = MediaRef::Episode {
        imdb: None,
        tmdb: Some(1396),
        season: 1,
        episode: 1,
        tvdb_series: None,
        tvdb_episode: None,
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
    };
    let r = p.streams(&ep).await.unwrap();
    assert_eq!(
        urls(&r),
        ["https://tv.example.org/series/uschi/p4ss/77.mkv"]
    );
}

// --- Anfrage über die feste Folgen-Kennung (`<serie>:tvdb:<folge>`) ---------

/// Series 70 (TMDB 1396) with two episodes in season 1.
async fn mount_series_70(server: &MockServer) {
    mount_lists(server).await;
    api("get_series_info")
        .and(query_param("series_id", "70"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "episodes": {
                "1": [
                    {"id": "9001", "episode_num": 1, "season": 1, "container_extension": "mkv"},
                    {"id": 9002, "episode_num": "2", "season": 1, "container_extension": "mp4"}
                ]
            }
        })))
        .mount(server)
        .await;
}

/// A request by fixed id as the add-on hands it to Xtream: `at` are the
/// provider's numbers (TMDB's, else aired), `None` when there are none.
fn by_id(at: Option<(u32, u32)>) -> MediaRef {
    let (season, episode) = at.unwrap_or((0, 0));
    MediaRef::Episode {
        imdb: None,
        tmdb: Some(1396),
        season,
        episode,
        tvdb_series: Some(81189),
        tvdb_episode: Some(349232),
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: Some(tivio::providers::ById {
            numbered: at.is_some(),
            series_ids: None,
            own_order: false,
        }),
    }
}

/// Xtream plays the episode at the numbers it was handed; without numbers
/// it asks nothing and plays nothing.
#[tokio::test]
async fn by_id_plays_the_numbers_handed_over() {
    let server = MockServer::start().await;
    mount_series_70(&server).await;
    let p = provider(&server, no_tmdb());
    let r = p.streams(&by_id(Some((1, 2)))).await.unwrap();
    assert_eq!(
        urls(&r),
        ["https://tv.example.org/series/uschi/p4ss/9002.mp4"]
    );
    let asked = server.received_requests().await.unwrap().len();
    assert!(p.streams(&by_id(None)).await.unwrap().is_empty());
    assert_eq!(server.received_requests().await.unwrap().len(), asked);
}

/// The episodes Xtream holds of a series, by the provider's numbers (for
/// `available` in the meta).
#[tokio::test]
async fn episode_numbers_of_a_series() {
    let server = MockServer::start().await;
    mount_series_70(&server).await;
    let p = provider(&server, no_tmdb());
    let mut numbers = p.episode_numbers(None, Some(1396)).await.unwrap();
    numbers.sort_unstable();
    assert_eq!(numbers, vec![(1, 1), (1, 2)]);
    assert!(p.episode_numbers(None, Some(5)).await.unwrap().is_empty());
}
