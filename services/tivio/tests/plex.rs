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
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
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
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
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
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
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

/// Leaves without external ids (old agent) fall back to the numbers.
#[tokio::test]
async fn episode_falls_back_to_numbers() {
    for (case, leaves, tvdb_episode) in [("ohne Guids", "all_leaves.json", AIRED_S2E4)] {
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
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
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

// --- Doppelfolgen: Zuordnung über Ausstrahlungsdatum und Länge -------------

/// One episode of season 1 in the library; `file` names its part.
#[derive(Clone, Copy)]
struct Ep {
    key: &'static str,
    number: u32,
    tvdb: Option<&'static str>,
    aired: &'static str,
    minutes: Option<u64>,
    file: &'static str,
}

/// The episode as `allLeaves` lists it (`duration` in milliseconds).
fn s1_leaf(ep: &Ep) -> serde_json::Value {
    let mut guids = vec![serde_json::json!({"id": format!("tmdb://9{}", ep.key)})];
    if let Some(tvdb) = ep.tvdb {
        guids.push(serde_json::json!({ "id": format!("tvdb://{tvdb}") }));
    }
    let mut leaf = serde_json::json!({
        "ratingKey": ep.key, "type": "episode", "title": "Folge", "parentIndex": 1,
        "index": ep.number, "grandparentRatingKey": "700",
        "originallyAvailableAt": ep.aired, "Guid": guids
    });
    if let Some(minutes) = ep.minutes {
        leaf["duration"] = (minutes * 60_000).into();
    }
    leaf
}

/// The detail of the episode with the part `<file>.mkv`.
fn s1_detail(ep: &Ep) -> ResponseTemplate {
    let mut detail = fixture("episode_detail.json");
    let item = &mut detail["MediaContainer"]["Metadata"][0];
    item["ratingKey"] = ep.key.into();
    item["parentIndex"] = 1.into();
    item["index"] = ep.number.into();
    item["Media"][0]["Part"][0]["key"] =
        format!("/library/parts/{}/1/{}.mkv", ep.key, ep.file).into();
    ResponseTemplate::new(200).set_body_json(detail)
}

/// Season 1 of show 700 holding `eps`.
async fn s1_server(eps: &[Ep]) -> MockServer {
    let server = MockServer::start().await;
    mount_index(&server).await;
    let leaves: Vec<serde_json::Value> = eps.iter().map(s1_leaf).collect();
    leaves_with_guids()
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"size": leaves.len(), "totalSize": leaves.len(), "Metadata": leaves}
        })))
        .expect(1)
        .mount(&server)
        .await;
    for ep in eps {
        api(&format!("/library/metadata/{}", ep.key))
            .respond_with(s1_detail(ep))
            .mount(&server)
            .await;
    }
    server
}

/// Stargate SG-1 in DVD order: the pilot is one double episode S1E1 (TVDB
/// id of part 1, 97 minutes), S1E2 "The Enemy Within" is aired S1E3.
const DOUBLE: Ep = Ep {
    key: "901",
    number: 1,
    tvdb: Some("1001"),
    aired: "1997-07-27",
    minutes: Some(97),
    file: "double",
};
const ENEMY: Ep = Ep {
    key: "902",
    number: 2,
    tvdb: Some("1003"),
    aired: "1997-08-01",
    minutes: Some(44),
    file: "enemy",
};
const EMANCIPATION: Ep = Ep {
    key: "903",
    number: 3,
    tvdb: Some("1004"),
    aired: "1997-08-08",
    minutes: Some(43),
    file: "emancipation",
};

/// Season 1 episode `episode` as the request numbers it (aired order).
fn s1_request(episode: u32, tvdb: u64, aired: Option<&str>, previous: Option<u64>) -> MediaRef {
    MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season: 1,
        episode,
        tvdb_series: None,
        tvdb_episode: Some(tvdb),
        tvdb_aired: aired.map(str::to_owned),
        tvdb_previous: previous,
        tvdb_aired_ids: Some(Arc::from(&AIRED_IDS[..])),
        by_id: None,
    }
}

/// The aired-order TVDB ids of the series of the tests above, sorted.
const AIRED_IDS: [u64; 8] = [1001, 1002, 1003, 1004, 2001, 2002, 2003, 2004];

/// Pilot part 2 (aired S1E2, TVDB 1002; part 1 is 1001, same day).
fn pilot_part_2() -> MediaRef {
    s1_request(2, 1002, Some("1997-07-27"), Some(1001))
}

fn files(c: &[tivio::providers::StreamCandidate]) -> Vec<String> {
    c.iter()
        .map(|c| {
            let path = c.url.split('?').next().unwrap_or_default();
            path.rsplit('/').next().unwrap_or_default().to_owned()
        })
        .collect()
}

/// Part 2 of the pilot has no episode of its own: the double episode S1E1
/// (aired that day, part 1's id, more than 1.5 x the season's median
/// length) is it, not S1E2 by numbers.
#[tokio::test]
async fn double_episode_found_by_air_date_and_length() {
    let server = s1_server(&[DOUBLE, ENEMY, EMANCIPATION]).await;
    let c = provider(&server).streams(&pilot_part_2()).await.unwrap();
    assert_eq!(files(&c), ["double.mkv"]);
}

/// Not clearly the double episode: the episode at the numbers carries
/// another TVDB id, so nothing is delivered (no wrong file).
#[tokio::test]
async fn unclear_double_episode_with_other_id_at_numbers_gives_nothing() {
    let same_day = Ep {
        aired: "1997-07-27",
        ..ENEMY
    };
    let next_day = Ep {
        aired: "1997-07-28",
        ..ENEMY
    };
    let short = Ep {
        minutes: Some(50),
        ..DOUBLE
    };
    let no_length = Ep {
        minutes: None,
        ..DOUBLE
    };
    let cases = [
        ("zwei am Datum", [DOUBLE, same_day], pilot_part_2()),
        (
            "kein Datum",
            [DOUBLE, ENEMY],
            s1_request(2, 1002, None, Some(1001)),
        ),
        (
            "Datum unbekannt",
            [DOUBLE, ENEMY],
            s1_request(2, 1002, Some("1990-01-01"), Some(1001)),
        ),
        (
            "ohne Vorgänger am selben Tag",
            [DOUBLE, ENEMY],
            s1_request(2, 1002, Some("1997-07-27"), None),
        ),
        ("zwei im Fenster", [DOUBLE, next_day], pilot_part_2()),
        ("zu kurz", [short, ENEMY], pilot_part_2()),
        ("ohne Laufzeit", [no_length, ENEMY], pilot_part_2()),
    ];
    for (case, eps, request) in cases {
        let server = s1_server(&eps).await;
        let c = provider(&server).streams(&request).await.unwrap();
        assert!(c.is_empty(), "{case}: {c:?}");
    }
}

/// The episode at the numbers has no TVDB id of its own (metadata not yet
/// complete): the numbers still decide when the date does not.
#[tokio::test]
async fn episode_without_own_tvdb_id_still_goes_by_numbers() {
    let fresh = Ep {
        tvdb: None,
        aired: "1997-07-27",
        ..ENEMY
    };
    let server = s1_server(&[DOUBLE, fresh]).await;
    let c = provider(&server).streams(&pilot_part_2()).await.unwrap();
    assert_eq!(files(&c), ["enemy.mkv"]);
}

/// The episode carrying the requested id wins, even though the double
/// episode (part 1's id, long) aired on the requested day too.
#[tokio::test]
async fn tvdb_id_beats_a_double_episode_on_the_date() {
    let server = s1_server(&[DOUBLE, ENEMY, EMANCIPATION]).await;
    let c = provider(&server)
        .streams(&s1_request(3, 1003, Some("1997-07-27"), Some(1001)))
        .await
        .unwrap();
    assert_eq!(files(&c), ["enemy.mkv"]);
}

/// A season released at once (every episode the same day): the library
/// holds only some episodes, the requested S1E3 is missing. It is not
/// taken for a double episode; the numbers find nothing.
#[tokio::test]
async fn binge_release_is_no_double_episode() {
    let binge = |key, number, tvdb, file| Ep {
        key,
        number,
        tvdb: Some(tvdb),
        aired: "2020-03-01",
        minutes: Some(50),
        file,
    };
    let e1 = binge("921", 1, "2001", "b1");
    let e2 = binge("922", 2, "2002", "b2");
    let e4 = binge("924", 4, "2004", "b4");
    let request = s1_request(3, 2003, Some("2020-03-01"), Some(2002));
    for (case, eps) in [("nur E01", vec![e1]), ("E01, E02, E04", vec![e1, e2, e4])] {
        let server = s1_server(&eps).await;
        let c = provider(&server).streams(&request).await.unwrap();
        assert!(c.is_empty(), "{case}: {c:?}");
    }
    // Only E02 aired that day: it carries the id before S1E3 but has a
    // normal length.
    let e1 = Ep {
        aired: "2020-02-23",
        ..e1
    };
    let e4 = Ep {
        aired: "2020-03-08",
        ..e4
    };
    let server = s1_server(&[e1, e2, e4]).await;
    let c = provider(&server).streams(&request).await.unwrap();
    assert!(c.is_empty(), "normale Länge: {c:?}");
}

// --- Stargate SG-1, Staffel 1, wie die Bibliothek sie wirklich hat ----------

/// The DVD-order season as the library holds it: S01E01 is the double
/// pilot with a DVD-only TVDB record (7497869, no aired-order id), S01E02
/// and S01E03 both carry 85752 (broken metadata), S01E04 85753.
fn sg1_real() -> [Ep; 4] {
    let ep = |key, number, tvdb, aired, minutes, file| Ep {
        key,
        number,
        tvdb: Some(tvdb),
        aired,
        minutes: Some(minutes),
        file,
    };
    [
        ep("931", 1, "7497869", "1997-07-27", 97, "sg1e1"),
        ep("932", 2, "85752", "1997-08-01", 44, "sg1e2"),
        ep("933", 3, "85752", "1997-08-01", 42, "sg1e3"),
        ep("934", 4, "85753", "1997-08-08", 42, "sg1e4"),
    ]
}

/// Aired order: S1E1 and S1E2 are the pilot's parts (85750, 85751, both
/// 1997-07-27), S1E3 is 85752 (1997-08-01), S1E4 85753.
fn sg1_real_request(episode: u32) -> MediaRef {
    let (tvdb, aired, previous) = match episode {
        1 => (85750, "1997-07-27", None),
        2 => (85751, "1997-07-27", Some(85750)),
        3 => (85752, "1997-08-01", None),
        _ => (85753, "1997-08-08", None),
    };
    MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season: 1,
        episode,
        tvdb_series: None,
        tvdb_episode: Some(tvdb),
        tvdb_aired: Some(aired.to_owned()),
        tvdb_previous: previous,
        tvdb_aired_ids: Some(Arc::from(&[85750, 85751, 85752, 85753, 85754][..])),
        by_id: None,
    }
}

/// Both parts of the pilot play the double episode: part 1 by numbers (its
/// DVD-only id is no other aired episode's), part 2 as the double episode
/// a day off (local midnight stored as UTC). S1E3 goes by its id to
/// S01E02 first (S01E03 carries the same id and comes along).
#[tokio::test]
async fn stargate_pilot_parts_play_the_double_episode() {
    for (episode, first) in [(1, "sg1e1.mkv"), (2, "sg1e1.mkv"), (3, "sg1e2.mkv")] {
        let server = s1_server(&sg1_real()).await;
        let c = provider(&server)
            .streams(&sg1_real_request(episode))
            .await
            .unwrap();
        assert_eq!(
            files(&c).first().map(String::as_str),
            Some(first),
            "S1E{episode}"
        );
    }
}

/// The light episode list of a show with the TVDB ids, for the order
/// detection: found through the library index, with the external ids.
#[tokio::test]
async fn series_episodes_with_tvdb_lists_numbers_and_ids() {
    let server = MockServer::start().await;
    mount_index(&server).await;
    api("/library/metadata/700/allLeaves")
        .and(query_param("includeGuids", "1"))
        .respond_with(json("all_leaves_guids.json"))
        .expect(1)
        .mount(&server)
        .await;
    let mut list = provider(&server)
        .series_episodes_with_tvdb(Some("tt0903747"), 81189)
        .await
        .unwrap();
    list.sort();
    assert_eq!(
        list,
        vec![(1, 1, Some(3001)), (2, 4, Some(3005)), (2, 5, Some(3004))]
    );
    assert!(
        provider(&server)
            .series_episodes_with_tvdb(None, 1)
            .await
            .unwrap()
            .is_empty()
    );
}

// --- Anfrage über die feste Folgen-Kennung (`<serie>:tvdb:<folge>`) ---------

/// The SG-1 ids of season 1 in aired and DVD order together, sorted.
const SG1_SERIES_IDS: [u64; 6] = [85750, 85751, 85752, 85753, 85754, 7497869];

/// A request by fixed id as the add-on hands it to this source: `at` are
/// the episode's numbers in the order the source counts in (`None`: that
/// order does not list it), `aired`/`previous` TVDB's aired-order data.
fn by_id_request(
    tvdb: u64,
    at: Option<(u32, u32)>,
    aired: Option<&str>,
    previous: Option<u64>,
    aired_ids: &[u64],
    series_ids: &[u64],
) -> MediaRef {
    let (season, episode) = at.unwrap_or((0, 0));
    let mut sorted = series_ids.to_vec();
    sorted.sort_unstable();
    MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season,
        episode,
        tvdb_series: None,
        tvdb_episode: Some(tvdb),
        tvdb_aired: aired.map(str::to_owned),
        tvdb_previous: previous,
        tvdb_aired_ids: Some(Arc::from(aired_ids)),
        by_id: Some(tivio::providers::ById {
            numbered: at.is_some(),
            series_ids: Some(Arc::from(sorted)),
            own_order: true,
        }),
    }
}

/// SG-1 as the library really holds it (DVD order): the DVD double episode
/// by its own id, "The Enemy Within" by its id (S01E02 first, S01E03 with
/// the same broken id along), 85753 by its id and not by the numbers, and
/// the pilot's aired part 2 (no DVD episode) as the double episode by date.
#[tokio::test]
async fn by_id_sg1_dvd_library() {
    let aired = [85750, 85751, 85752, 85753, 85754];
    let cases = [
        (
            "7497869",
            by_id_request(7497869, Some((1, 1)), None, None, &aired, &SG1_SERIES_IDS),
            vec!["sg1e1.mkv"],
        ),
        (
            "85752",
            by_id_request(
                85752,
                Some((1, 2)),
                Some("1997-08-01"),
                None,
                &aired,
                &SG1_SERIES_IDS,
            ),
            vec!["sg1e2.mkv", "sg1e3.mkv"],
        ),
        (
            "85753",
            by_id_request(
                85753,
                Some((1, 3)),
                Some("1997-08-08"),
                None,
                &aired,
                &SG1_SERIES_IDS,
            ),
            vec!["sg1e4.mkv"],
        ),
        (
            "85751",
            by_id_request(
                85751,
                None,
                Some("1997-07-27"),
                Some(85750),
                &aired,
                &SG1_SERIES_IDS,
            ),
            vec!["sg1e1.mkv"],
        ),
    ];
    for (case, request, want) in cases {
        let server = s1_server(&sg1_real()).await;
        let c = provider(&server).streams(&request).await.unwrap();
        assert_eq!(files(&c), want, "{case}");
    }
}

/// The library in aired order holds the pilot as one double episode with
/// part 1's id: part 2 (aired S1E2) is not the episode at S01E02 (it
/// carries another id of the series) but the double episode by date and
/// length; part 1 goes by its id.
#[tokio::test]
async fn by_id_aired_library_double_part_two() {
    for (tvdb, at, previous) in [(1002, (1, 2), Some(1001)), (1001, (1, 1), None)] {
        let request = by_id_request(
            tvdb,
            Some(at),
            Some("1997-07-27"),
            previous,
            &AIRED_IDS,
            &AIRED_IDS,
        );
        let server = s1_server(&[DOUBLE, ENEMY, EMANCIPATION]).await;
        let c = provider(&server).streams(&request).await.unwrap();
        assert_eq!(files(&c), ["double.mkv"], "{tvdb}");
    }
}

/// Without the id in the source: the numbers in the source's order decide,
/// but only for an episode carrying no other id of the series; without
/// numbers in that order nothing comes.
#[tokio::test]
async fn by_id_numbers_in_source_order_without_ids() {
    let bare = |ep: Ep| Ep { tvdb: None, ..ep };
    let request = |at| by_id_request(1003, at, None, None, &AIRED_IDS, &AIRED_IDS);
    let server = s1_server(&[bare(DOUBLE), bare(ENEMY), bare(EMANCIPATION)]).await;
    let c = provider(&server)
        .streams(&request(Some((1, 2))))
        .await
        .unwrap();
    assert_eq!(files(&c), ["enemy.mkv"]);
    let server = s1_server(&[bare(DOUBLE), bare(ENEMY), bare(EMANCIPATION)]).await;
    let c = provider(&server).streams(&request(None)).await.unwrap();
    assert!(c.is_empty(), "{c:?}");
    let other = Ep {
        tvdb: Some("1004"),
        ..ENEMY
    };
    let server = s1_server(&[DOUBLE, other]).await;
    let c = provider(&server)
        .streams(&request(Some((1, 2))))
        .await
        .unwrap();
    assert!(c.is_empty(), "{c:?}");
    let foreign = Ep {
        tvdb: Some("555"),
        ..ENEMY
    };
    let server = s1_server(&[DOUBLE, foreign]).await;
    let c = provider(&server)
        .streams(&request(Some((1, 2))))
        .await
        .unwrap();
    assert_eq!(files(&c), ["enemy.mkv"]);
}

/// `request` with the source's order not detected on it (the series'
/// shown order stands in, e.g. a stored detection after a restart).
fn without_own_order(mut request: MediaRef) -> MediaRef {
    if let MediaRef::Episode { by_id: Some(b), .. } = &mut request {
        b.own_order = false;
    }
    request
}

/// The detail of the episode carrying the id fails: the numbers stand in
/// only for an episode carrying no other id of the series. Here the
/// request carries DVD numbers of an aired-order library (no own order);
/// S01E03 there is another episode: nothing comes.
#[tokio::test]
async fn by_id_detail_failure_never_takes_another_episode() {
    let server = MockServer::start().await;
    mount_index(&server).await;
    let eps = [DOUBLE, ENEMY, EMANCIPATION];
    let leaves: Vec<serde_json::Value> = eps.iter().map(s1_leaf).collect();
    leaves_with_guids()
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaContainer": {"size": 3, "totalSize": 3, "Metadata": leaves}
        })))
        .mount(&server)
        .await;
    api(&format!("/library/metadata/{}", ENEMY.key))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    for ep in [DOUBLE, EMANCIPATION] {
        api(&format!("/library/metadata/{}", ep.key))
            .respond_with(s1_detail(&ep))
            .mount(&server)
            .await;
    }
    let request = without_own_order(by_id_request(
        1003,
        Some((1, 3)),
        None,
        None,
        &AIRED_IDS,
        &AIRED_IDS,
    ));
    let c = provider(&server).streams(&request).await.unwrap();
    assert!(c.is_empty(), "{c:?}");
    // Without an id at the numbers the episode is taken.
    let fresh = Ep {
        tvdb: None,
        ..EMANCIPATION
    };
    let server = s1_server(&[DOUBLE, fresh]).await;
    let c = provider(&server)
        .streams(&by_id_request(
            1003,
            Some((1, 3)),
            None,
            None,
            &AIRED_IDS,
            &AIRED_IDS,
        ))
        .await
        .unwrap();
    assert_eq!(files(&c), ["emancipation.mkv"]);
}
