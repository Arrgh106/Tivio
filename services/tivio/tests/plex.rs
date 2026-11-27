use std::sync::Arc;
use std::time::{Duration, Instant};

use tivio::providers::plex::{Plex, PlexIndexCache, is_owner_token};
use tivio::providers::{MediaRef, StreamProvider};
use wiremock::matchers::{header, method, path, query_param};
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
    assert!(!is_owner_token(&server.uri().parse().unwrap(), "PROFILETOKEN").await);
    assert!(
        target.received_requests().await.unwrap().is_empty(),
        "redirect must not be followed"
    );
}

#[tokio::test]
async fn owner_token_detected() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .and(header("x-plex-token", "OWNER"))
        .respond_with(json("account.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let url: reqwest::Url = server.uri().parse().unwrap();
    assert!(is_owner_token(&url, "OWNER").await);
    assert!(!is_owner_token(&url, "SHARED").await);
    let dead: reqwest::Url = "http://127.0.0.1:1/".parse().unwrap();
    assert!(!is_owner_token(&dead, "OWNER").await);
}
