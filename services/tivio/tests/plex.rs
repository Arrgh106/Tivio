use std::sync::Arc;
use std::time::{Duration, Instant};

use tivio::net::NetPolicy;
use tivio::providers::plex::{Plex, PlexIndexCache, is_owner_token};
use tivio::providers::{MediaRef, StreamProvider};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> serde_json::Value {
    let p = format!("{}/tests/fixtures/plex/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn json(name: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(fixture(name))
}

fn provider_with(server: &MockServer, token: &str, cache: &Arc<PlexIndexCache>) -> Plex {
    Plex {
        internal: server.uri().parse().unwrap(),
        public: "https://plex.example.org/".parse().unwrap(),
        token: token.into(),
        cache: cache.clone(),
        policy: NetPolicy::AllowPrivate,
    }
}

fn provider(server: &MockServer) -> Plex {
    provider_with(server, "PROFILETOKEN", &Arc::new(PlexIndexCache::default()))
}

fn api(p: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(p.to_string()))
        .and(header("x-plex-token", "PROFILETOKEN"))
        .and(header("accept", "application/json"))
}

fn sections_mock() -> wiremock::MockBuilder {
    api("/library/sections")
}

fn scan_mock(section: &str) -> wiremock::MockBuilder {
    api(&format!("/library/sections/{section}/all")).and(query_param("includeGuids", "1"))
}

async fn mount_index(server: &MockServer) {
    sections_mock()
        .respond_with(json("sections.json"))
        .mount(server)
        .await;
    scan_mock("1")
        .respond_with(json("movies_section.json"))
        .mount(server)
        .await;
    scan_mock("2")
        .respond_with(json("shows_section.json"))
        .mount(server)
        .await;
}

async fn mount_movie(server: &MockServer) {
    mount_index(server).await;
    api("/library/metadata/501")
        .respond_with(json("movie_detail.json"))
        .mount(server)
        .await;
}

async fn mount_episodes(server: &MockServer) {
    api("/library/metadata/700/allLeaves")
        .respond_with(json("all_leaves.json"))
        .mount(server)
        .await;
    api("/library/metadata/805")
        .respond_with(json("episode_detail.json"))
        .mount(server)
        .await;
}

fn movie() -> MediaRef {
    MediaRef::Movie {
        imdb: Some("tt0133093".into()),
        tmdb: Some(603),
    }
}

fn episode() -> MediaRef {
    MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season: 2,
        episode: 5,
        tvdb_series: None,
        tvdb_episode: None,
    }
}

#[tokio::test]
async fn movie_by_imdb_guid() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    let c = provider(&server).streams(&movie()).await.unwrap();
    assert_eq!(c.len(), 2);
    assert_eq!(c[0].height, Some(2160));
    assert_eq!(c[0].hdr, Some("DV"));
    assert_eq!(c[0].languages, vec!["de", "en"]);
    assert_eq!(c[0].size_bytes, Some(52428800000));
    assert_eq!(c[0].filename.as_deref(), Some("Wanted.2160p.mkv"));
    // 1920x800 scope picture counts as 1080p, SDR
    assert_eq!(c[1].height, Some(1080));
    assert_eq!(c[1].hdr, None);
    assert_eq!(c[1].languages, vec!["en"]);
}

#[tokio::test]
async fn movie_falls_back_to_tmdb_and_no_match_is_empty() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    let p = provider(&server);
    let by_tmdb = MediaRef::Movie {
        imdb: None,
        tmdb: Some(603),
    };
    assert_eq!(p.streams(&by_tmdb).await.unwrap().len(), 2);
    let miss = MediaRef::Movie {
        imdb: Some("tt9999999".into()),
        tmdb: Some(999),
    };
    assert!(p.streams(&miss).await.unwrap().is_empty());
    // a show's id must not match a movie request
    let show_id = MediaRef::Movie {
        imdb: Some("tt0903747".into()),
        tmdb: None,
    };
    assert!(p.streams(&show_id).await.unwrap().is_empty());
}

#[tokio::test]
async fn episode_lookup() {
    let server = MockServer::start().await;
    mount_index(&server).await;
    mount_episodes(&server).await;
    let c = provider(&server).streams(&episode()).await.unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].url.contains("/library/parts/2805/1700000005/ep5.mkv"));
    assert_eq!(c[0].hdr, Some("HDR"));
    assert_eq!(c[0].languages, vec!["de"]);
    assert_eq!(c[0].height, Some(1080));
    let none = MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season: 9,
        episode: 9,
        tvdb_series: None,
        tvdb_episode: None,
    };
    assert!(provider(&server).streams(&none).await.unwrap().is_empty());
}

#[tokio::test]
async fn url_uses_public_and_profile_token() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    let c = provider(&server).streams(&movie()).await.unwrap();
    assert_eq!(
        c[0].url,
        "https://plex.example.org/library/parts/2001/1700000000/file.mkv?X-Plex-Token=PROFILETOKEN"
    );
    // keys that are already percent-encoded are not encoded twice
    assert_eq!(
        c[1].url,
        "https://plex.example.org/library/parts/2002/1700000001/Wanted%20%281999%29.mkv?X-Plex-Token=PROFILETOKEN"
    );
    assert!(!c[0].url.contains("127.0.0.1"));
    // Debug output never shows the token
    assert!(!format!("{:?}", c[0]).contains("PROFILETOKEN"));
}

#[tokio::test]
async fn public_url_with_sub_path() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    let mut p = provider(&server);
    p.public = "https://example.org/plex/".parse().unwrap();
    let c = p.streams(&movie()).await.unwrap();
    assert!(
        c[0].url
            .starts_with("https://example.org/plex/library/parts/2001/"),
        "{}",
        c[0].url
    );
}

#[tokio::test]
async fn token_is_sent_as_header_not_in_query() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    mount_episodes(&server).await;
    let p = provider(&server);
    p.streams(&movie()).await.unwrap();
    p.streams(&episode()).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert!(!reqs.is_empty());
    for r in reqs {
        assert!(!r.url.as_str().contains("PROFILETOKEN"), "{}", r.url);
    }
}

#[tokio::test]
async fn second_lookup_does_not_rescan() {
    let server = MockServer::start().await;
    sections_mock()
        .respond_with(json("sections.json"))
        .expect(1)
        .mount(&server)
        .await;
    scan_mock("1")
        .respond_with(json("movies_section.json"))
        .expect(1)
        .mount(&server)
        .await;
    scan_mock("2")
        .respond_with(json("shows_section.json"))
        .expect(1)
        .mount(&server)
        .await;
    api("/library/metadata/501")
        .respond_with(json("movie_detail.json"))
        .expect(2)
        .mount(&server)
        .await;
    mount_episodes(&server).await;
    let p = provider(&server);
    p.streams(&movie()).await.unwrap();
    p.streams(&movie()).await.unwrap();
    assert_eq!(p.streams(&episode()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn paging_continues_until_total_size() {
    let server = MockServer::start().await;
    sections_mock()
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"Directory": [{"key": "1", "type": "movie"}]}
        })))
        .mount(&server)
        .await;
    let full: Vec<serde_json::Value> = (0..500)
        .map(|i| {
            serde_json::json!({
                "ratingKey": format!("{}", 9000 + i), "type": "movie",
                "Guid": [{"id": format!("imdb://tt9{i:06}")}]
            })
        })
        .collect();
    scan_mock("1")
        .and(query_param("X-Plex-Container-Start", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"size": 500, "totalSize": 502, "offset": 0, "Metadata": full}
        })))
        .expect(1)
        .mount(&server)
        .await;
    scan_mock("1")
        .and(query_param("X-Plex-Container-Start", "500"))
        .respond_with(json("movies_section.json"))
        .expect(1)
        .mount(&server)
        .await;
    api("/library/metadata/501")
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    assert_eq!(provider(&server).streams(&movie()).await.unwrap().len(), 2);
}

#[tokio::test]
async fn concurrent_first_lookups_build_once() {
    let server = MockServer::start().await;
    sections_mock()
        .respond_with(json("sections.json").set_delay(Duration::from_millis(200)))
        .expect(1)
        .mount(&server)
        .await;
    scan_mock("1")
        .respond_with(json("movies_section.json"))
        .expect(1)
        .mount(&server)
        .await;
    scan_mock("2")
        .respond_with(json("shows_section.json"))
        .expect(1)
        .mount(&server)
        .await;
    api("/library/metadata/501")
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let p = provider(&server);
    let m = movie();
    let (a, b) = tokio::join!(p.streams(&m), p.streams(&m));
    assert_eq!(a.unwrap().len(), 2);
    assert_eq!(b.unwrap().len(), 2);
}

#[tokio::test]
async fn stale_index_is_served_while_refreshing() {
    let server = MockServer::start().await;
    sections_mock()
        .respond_with(json("sections.json"))
        .mount(&server)
        .await;
    scan_mock("1")
        .respond_with(json("movies_section.json"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    scan_mock("1")
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"MediaContainer": {"totalSize": 0}}))
                .set_delay(Duration::from_millis(500)),
        )
        .mount(&server)
        .await;
    scan_mock("2")
        .respond_with(json("shows_section.json"))
        .mount(&server)
        .await;
    api("/library/metadata/501")
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let cache = Arc::new(PlexIndexCache::with_ttl(Duration::ZERO));
    let p = provider_with(&server, "PROFILETOKEN", &cache);
    assert_eq!(p.streams(&movie()).await.unwrap().len(), 2);
    let t = Instant::now();
    assert_eq!(p.streams(&movie()).await.unwrap().len(), 2);
    assert!(t.elapsed() < Duration::from_millis(400));
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(p.streams(&movie()).await.unwrap().is_empty());
}

#[tokio::test]
async fn index_is_keyed_per_token() {
    let server = MockServer::start().await;
    for tok in ["TOKEN-A", "TOKEN-B"] {
        for (p, f) in [
            ("/library/sections", "sections.json"),
            ("/library/sections/1/all", "movies_section.json"),
            ("/library/sections/2/all", "shows_section.json"),
        ] {
            Mock::given(method("GET"))
                .and(path(p))
                .and(header("x-plex-token", tok))
                .respond_with(json(f))
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/library/metadata/501"))
            .and(header("x-plex-token", tok))
            .respond_with(json("movie_detail.json"))
            .mount(&server)
            .await;
    }
    let cache = Arc::new(PlexIndexCache::default());
    let a = provider_with(&server, "TOKEN-A", &cache);
    let b = provider_with(&server, "TOKEN-B", &cache);
    for _ in 0..2 {
        a.streams(&movie()).await.unwrap();
        b.streams(&movie()).await.unwrap();
    }
}

#[tokio::test]
async fn unauthorized_is_an_error_without_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let e = format!(
        "{:#}",
        provider(&server).streams(&movie()).await.unwrap_err()
    );
    assert!(e.contains("401") && !e.contains("PROFILETOKEN"), "{e}");
}

#[tokio::test]
async fn errors_do_not_leak_secrets() {
    let dead: reqwest::Url = "http://127.0.0.1:1/".parse().unwrap();
    let p = Plex {
        internal: dead,
        public: "https://plex.example.org/".parse().unwrap(),
        token: "SECRETTOKEN".into(),
        cache: Arc::default(),
        policy: NetPolicy::AllowPrivate,
    };
    let e = format!("{:#}", p.streams(&movie()).await.unwrap_err());
    assert!(!e.contains("SECRETTOKEN"), "{e}");
}

#[tokio::test]
async fn redirect_target_with_token_is_not_echoed() {
    // the redirect target is alive: following would hand it the token header
    let target = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("sections.json")))
        .mount(&target)
        .await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "Location",
            format!("{}/x?X-Plex-Token=LEAKME", target.uri()),
        ))
        .mount(&server)
        .await;
    let e = format!(
        "{:#}",
        provider(&server).streams(&movie()).await.unwrap_err()
    );
    assert!(!e.contains("LEAKME") && !e.contains("PROFILETOKEN"), "{e}");
    // the owner check swallows errors and must not report an owner on a redirect
    assert!(
        !is_owner_token(
            &server.uri().parse().unwrap(),
            "PROFILETOKEN",
            NetPolicy::AllowPrivate
        )
        .await
    );
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "redirect must not be followed"
    );
}

fn account(auth_token: Option<&str>) -> ResponseTemplate {
    let body = match auth_token {
        Some(t) => serde_json::json!({"MyPlex": {"authToken": t, "username": "owner"}}),
        None => serde_json::json!({"MyPlex": {"username": "owner"}}),
    };
    ResponseTemplate::new(200).set_body_json(body)
}

async fn owner_check(resp: ResponseTemplate, token: &str) -> bool {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(resp)
        .mount(&server)
        .await;
    is_owner_token(
        &server.uri().parse().unwrap(),
        token,
        NetPolicy::AllowPrivate,
    )
    .await
}

#[tokio::test]
async fn owner_token_detected() {
    // 200 with matching authToken: owner
    assert!(owner_check(account(Some("OWNER")), "OWNER").await);
    // 200 but another account authToken (open/unclaimed server): not owner
    assert!(!owner_check(account(Some("OWNER")), "SHARED").await);
    // 200 without the field: status-only fallback
    assert!(owner_check(account(None), "ANY").await);
    // 401 / unreachable: not owner
    assert!(!owner_check(ResponseTemplate::new(401), "SHARED").await);
    let dead: reqwest::Url = "http://127.0.0.1:1/".parse().unwrap();
    assert!(!is_owner_token(&dead, "OWNER", NetPolicy::AllowPrivate).await);
}

#[tokio::test]
async fn owner_check_sends_token_in_header_only() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .and(header("x-plex-token", "OWNER"))
        .respond_with(account(Some("OWNER")))
        .mount(&server)
        .await;
    assert!(
        is_owner_token(
            &server.uri().parse().unwrap(),
            "OWNER",
            NetPolicy::AllowPrivate
        )
        .await
    );
    for r in server.received_requests().await.unwrap() {
        assert!(!r.url.as_str().contains("OWNER"));
    }
}

fn metadata_of(key: &str, file_name: &str) -> serde_json::Value {
    serde_json::json!({"MediaContainer": {"Metadata": [{
        "ratingKey": key, "type": "movie",
        "Media": [{"width": 1920, "height": 1080, "Part": [{
            "key": format!("/library/parts/{key}/1/{file_name}"), "size": 1,
            "Stream": [{"streamType": 1}]}]}]}]}})
}

#[tokio::test]
async fn title_in_two_sections_yields_candidates_from_both() {
    let server = MockServer::start().await;
    sections_mock()
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"Directory": [
                {"key": "1", "type": "movie"}, {"key": "2", "type": "show"},
                {"key": "4", "type": "movie"}, {"key": "5", "type": "show"}]}
        })))
        .mount(&server)
        .await;
    let item = |key: &str, imdb: &str| {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"totalSize": 1, "Metadata": [
                {"ratingKey": key, "Guid": [{"id": format!("imdb://{imdb}")}, {"id": "tmdb://603"}]}]}
        }))
    };
    scan_mock("1")
        .respond_with(item("501", "tt0133093"))
        .mount(&server)
        .await;
    scan_mock("4")
        .respond_with(item("601", "tt0133093"))
        .mount(&server)
        .await;
    scan_mock("2")
        .respond_with(item("700", "tt0903747"))
        .mount(&server)
        .await;
    scan_mock("5")
        .respond_with(item("710", "tt0903747"))
        .mount(&server)
        .await;
    api("/library/metadata/501")
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    api("/library/metadata/601")
        .respond_with(ResponseTemplate::new(200).set_body_json(metadata_of("601", "4k.mkv")))
        .mount(&server)
        .await;
    mount_episodes(&server).await;
    api("/library/metadata/710/allLeaves")
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"Metadata": [{"ratingKey": "905", "parentIndex": 2, "index": 5}]}
        })))
        .mount(&server)
        .await;
    api("/library/metadata/905")
        .respond_with(ResponseTemplate::new(200).set_body_json(metadata_of("905", "e5.mkv")))
        .mount(&server)
        .await;
    let p = provider(&server);
    // tmdb and imdb both hit the same items: still no duplicates
    let c = p.streams(&movie()).await.unwrap();
    assert_eq!(c.len(), 3, "2 parts from section 1 + 1 from section 4");
    assert!(c.iter().any(|c| c.url.contains("/library/parts/601/")));
    let c = p.streams(&episode()).await.unwrap();
    assert_eq!(c.len(), 2);
    assert!(c.iter().any(|c| c.url.contains("/library/parts/2805/")));
    assert!(c.iter().any(|c| c.url.contains("/library/parts/905/")));
}

#[tokio::test]
async fn failing_section_is_skipped_but_all_failing_is_an_error() {
    let server = MockServer::start().await;
    sections_mock()
        .respond_with(json("sections.json"))
        .mount(&server)
        .await;
    scan_mock("1")
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    scan_mock("2")
        .respond_with(json("shows_section.json"))
        .mount(&server)
        .await;
    mount_episodes(&server).await;
    let p = provider(&server);
    // the show section still works although the movie section is down
    assert_eq!(p.streams(&episode()).await.unwrap().len(), 1);
    assert!(p.streams(&movie()).await.unwrap().is_empty());

    let down = MockServer::start().await;
    sections_mock()
        .respond_with(json("sections.json"))
        .mount(&down)
        .await;
    for s in ["1", "2"] {
        scan_mock(s)
            .respond_with(ResponseTemplate::new(500))
            .mount(&down)
            .await;
    }
    let e = format!("{:#}", provider(&down).streams(&movie()).await.unwrap_err());
    assert!(!e.contains("PROFILETOKEN"), "{e}");
}

/// R32: a failed check is `Unknown` (the UI then warns), never "not owner".
#[tokio::test]
async fn owner_check_is_tri_state() {
    use tivio::providers::plex::{OwnerCheck, owner_check as check};
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .and(header("X-Plex-Token", "SHARED"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let url = server.uri().parse().unwrap();
    assert_eq!(
        check(&url, "SHARED", NetPolicy::AllowPrivate).await,
        OwnerCheck::NotOwner
    );
    assert_eq!(
        check(&url, "OTHER", NetPolicy::AllowPrivate).await,
        OwnerCheck::Unknown
    );
    let dead = "http://127.0.0.1:9".parse().unwrap();
    assert_eq!(
        check(&dead, "X", NetPolicy::AllowPrivate).await,
        OwnerCheck::Unknown
    );
    // A blocked address is not asked at all.
    assert_eq!(
        check(&url, "SHARED", NetPolicy::Public).await,
        OwnerCheck::Unknown
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

/// Each `#[tokio::test]` has its own runtime. A test that is still running
/// keeps driving the keep-alive connections it opened; another test that
/// reaches the same server (wiremock hands a dropped server to the next test,
/// same port) must not send over them: when the first test ends, its runtime
/// drops the connection mid-request ("runtime dropped the dispatch task") and
/// the lookup fails or, if it was a section scan, comes back empty.
#[test]
fn connections_are_not_shared_between_runtimes() {
    let rt = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let setup = rt();
    let server = setup.block_on(MockServer::start());
    for _ in 0..10 {
        setup.block_on(async {
            server.reset().await;
            mount_movie(&server).await;
        });
        // "test A": leaves idle connections in the pool and keeps running
        let (warm, warmed) = std::sync::mpsc::channel();
        let p = provider(&server);
        let a = std::thread::spawn(move || {
            rt().block_on(async {
                assert_eq!(p.streams(&movie()).await.unwrap().len(), 2);
                tokio::time::sleep(Duration::from_millis(5)).await;
                warm.send(()).unwrap();
                tokio::time::sleep(Duration::from_millis(30)).await;
            });
        });
        warmed.recv().unwrap();
        // "test B": its first answer is still pending when A ends
        setup.block_on(async {
            server.reset().await;
            sections_mock()
                .respond_with(json("sections.json").set_delay(Duration::from_millis(60)))
                .mount(&server)
                .await;
            mount_movie(&server).await;
        });
        let found = rt().block_on(provider(&server).streams(&movie()));
        a.join().unwrap();
        let found = found.map(|c| c.len()).map_err(|e| format!("{e:#}"));
        assert_eq!(found, Ok(2), "lookup over another runtime's connection");
    }
}

// --- Zuordnung über die TVDB-Folgen-Id ---------------------------------------

const AIRED_S2E4: u64 = 3004;

/// S2E4 as the request numbers it (aired order); `tvdb_episode` is the id
/// the search resolved, if any.
fn aired_s2e4(tvdb_series: Option<u64>, tvdb_episode: Option<u64>) -> MediaRef {
    MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season: 2,
        episode: 4,
        tvdb_series,
        tvdb_episode,
    }
}

/// `allLeaves` of show 700 with the episodes' external ids
/// (`includeGuids=1`, one request as before).
fn leaves_with_guids() -> wiremock::MockBuilder {
    api("/library/metadata/700/allLeaves").and(query_param("includeGuids", "1"))
}

fn leaves_without_guids() -> wiremock::MockBuilder {
    api("/library/metadata/700/allLeaves").and(query_param_is_missing("includeGuids"))
}

async fn mount_episode_details(server: &MockServer) {
    api("/library/metadata/805")
        .respond_with(json("episode_detail.json"))
        .mount(server)
        .await;
    let mut ep4 = fixture("episode_detail.json");
    let item = &mut ep4["MediaContainer"]["Metadata"][0];
    item["ratingKey"] = "804".into();
    item["index"] = 4.into();
    item["Media"][0]["Part"][0]["key"] = "/library/parts/2804/1700000004/ep4.mkv".into();
    api("/library/metadata/804")
        .respond_with(ResponseTemplate::new(200).set_body_json(ep4))
        .mount(server)
        .await;
}

/// Plex numbers the show in DVD order: the aired S2E4 (TVDB 3004) is its
/// S2E5 (`tvdb://3004`). With the TVDB id the request gets S2E5's file.
#[tokio::test]
async fn episode_by_tvdb_guid_wins_over_numbers() {
    let server = MockServer::start().await;
    mount_index(&server).await;
    mount_episode_details(&server).await;
    leaves_with_guids()
        .respond_with(json("all_leaves_guids.json"))
        .expect(1)
        .mount(&server)
        .await;
    let c = provider(&server)
        .streams(&aired_s2e4(None, Some(AIRED_S2E4)))
        .await
        .unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].url.contains("/ep5.mkv"), "{:?}", c[0]);
}

/// Without a TVDB id the request is the one of today (no `includeGuids`)
/// and the numbers decide.
#[tokio::test]
async fn episode_without_tvdb_id_goes_by_numbers() {
    let server = MockServer::start().await;
    mount_index(&server).await;
    mount_episode_details(&server).await;
    leaves_without_guids()
        .respond_with(json("all_leaves.json"))
        .expect(1)
        .mount(&server)
        .await;
    let c = provider(&server)
        .streams(&aired_s2e4(None, None))
        .await
        .unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].url.contains("/ep4.mkv"), "{:?}", c[0]);
}

/// Leaves without external ids (old agent) and an id no episode carries
/// fall back to the numbers.
#[tokio::test]
async fn episode_falls_back_to_numbers() {
    for (case, leaves, tvdb_episode) in [
        ("ohne Guids", "all_leaves.json", AIRED_S2E4),
        ("fremde Id", "all_leaves_guids.json", 999_999),
    ] {
        let server = MockServer::start().await;
        mount_index(&server).await;
        mount_episode_details(&server).await;
        leaves_with_guids()
            .respond_with(json(leaves))
            .expect(1)
            .mount(&server)
            .await;
        let c = provider(&server)
            .streams(&aired_s2e4(None, Some(tvdb_episode)))
            .await
            .unwrap();
        assert_eq!(c.len(), 1, "{case}");
        assert!(c[0].url.contains("/ep4.mkv"), "{case}: {:?}", c[0]);
    }
}

/// A show the index knows only by its TVDB id (`tvdb://81189`) is found
/// through it.
#[tokio::test]
async fn show_found_by_tvdb_series_id() {
    let server = MockServer::start().await;
    mount_index(&server).await;
    mount_episodes(&server).await;
    let other_ids = |tvdb_series| MediaRef::Episode {
        imdb: Some("tt7777777".into()),
        tmdb: Some(7777),
        season: 2,
        episode: 5,
        tvdb_series,
        tvdb_episode: None,
    };
    let p = provider(&server);
    assert_eq!(p.streams(&other_ids(Some(81189))).await.unwrap().len(), 1);
    assert!(p.streams(&other_ids(Some(1))).await.unwrap().is_empty());
    assert!(p.streams(&other_ids(None)).await.unwrap().is_empty());
}

/// The episode matched by TVDB id brings no candidates (empty detail, an
/// error, too slow): the numbers answer, within about a second more.
#[tokio::test]
async fn tvdb_match_without_candidates_goes_by_numbers() {
    let empty = serde_json::json!({"MediaContainer": {"size": 0, "Metadata": []}});
    let cases = [
        (
            "leeres Detail",
            ResponseTemplate::new(200).set_body_json(empty),
        ),
        ("Detail-Fehler", ResponseTemplate::new(500)),
        (
            "langsames Detail",
            json("episode_detail.json").set_delay(Duration::from_secs(5)),
        ),
    ];
    for (case, detail_805) in cases {
        let server = MockServer::start().await;
        mount_index(&server).await;
        leaves_with_guids()
            .respond_with(json("all_leaves_guids.json"))
            .expect(1)
            .mount(&server)
            .await;
        api("/library/metadata/805")
            .respond_with(detail_805)
            .with_priority(1)
            .mount(&server)
            .await;
        mount_episode_details(&server).await;
        let p = provider(&server);
        p.warm().await.unwrap();
        let started = Instant::now();
        let c = p
            .streams(&aired_s2e4(None, Some(AIRED_S2E4)))
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_millis(1800), "{case}: {elapsed:?}");
        assert_eq!(c.len(), 1, "{case}");
        assert!(c[0].url.contains("/ep4.mkv"), "{case}: {:?}", c[0]);
    }
}
