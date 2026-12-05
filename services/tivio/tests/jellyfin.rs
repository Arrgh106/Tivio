use std::sync::Arc;
use std::time::{Duration, Instant};

use tivio::net::NetPolicy;
use tivio::providers::jellyfin::{Jellyfin, JellyfinIndexCache, list_users, login, user_token};
use tivio::providers::{MediaRef, StreamCandidate, StreamProvider, label};
use wiremock::matchers::{body_json, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MOVIE_ID: &str = "bbbbbbbb000000000000000000000002";

fn fixture(name: &str) -> serde_json::Value {
    let p = format!(
        "{}/tests/fixtures/jellyfin/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn json(name: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(fixture(name))
}

fn provider_with(server: &MockServer, token: &str, cache: &Arc<JellyfinIndexCache>) -> Jellyfin {
    Jellyfin {
        internal: server.uri().parse().unwrap(),
        public: "https://jelly.example.org/".parse().unwrap(),
        token: token.into(),
        cache: cache.clone(),
        policy: NetPolicy::AllowPrivate,
    }
}

fn provider(server: &MockServer) -> Jellyfin {
    provider_with(server, "TOKEN", &Arc::new(JellyfinIndexCache::default()))
}

fn scan_mock() -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .and(query_param("recursive", "true"))
        .and(query_param("fields", "ProviderIds"))
}

fn detail_mock() -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", MOVIE_ID))
        .and(header("authorization", "MediaBrowser Token=\"TOKEN\""))
}

async fn mount_movie(server: &MockServer) {
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(server)
        .await;
    detail_mock()
        .respond_with(json("movie_detail.json"))
        .mount(server)
        .await;
}

async fn mount_episodes(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/Shows/cccccccc000000000000000000000003/Episodes"))
        .and(query_param("season", "2"))
        .respond_with(json("episodes_s2.json"))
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
async fn movie_by_imdb_returns_direct_url() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    let c = provider(&server).streams(&movie()).await.unwrap();
    assert!(!c.is_empty());
    let u = &c[0].url;
    assert!(
        u.starts_with("https://jelly.example.org/Videos/bbbbbbbb000000000000000000000002/stream?"),
        "{u}"
    );
    assert!(u.contains("static=true"));
    assert!(u.contains("mediaSourceId=ms4k"));
    assert!(u.contains("api_key=TOKEN"));
    assert!(!u.contains(&server.uri().replace("http://", "")));
}

#[tokio::test]
async fn two_media_sources_two_candidates() {
    let server = MockServer::start().await;
    mount_movie(&server).await;
    let c = provider(&server).streams(&movie()).await.unwrap();
    assert_eq!(c.len(), 2);
    assert_eq!(c[0].height, Some(2160));
    assert_eq!(c[0].hdr, Some("DV"));
    assert_eq!(c[0].languages, vec!["de", "en"]);
    assert_eq!(c[0].size_bytes, Some(52428800000));
    assert_eq!(c[0].filename.as_deref(), Some("Wanted.2160p.mkv"));
    // 1920x800 scope picture counts as 1080p
    assert_eq!(c[1].height, Some(1080));
    assert_eq!(c[1].hdr, None);
    assert_eq!(c[1].languages, vec!["en"]);
    assert!(c[1].url.contains("mediaSourceId=ms1080"));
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
    let imdb_miss_tmdb_hit = MediaRef::Movie {
        imdb: Some("tt9999999".into()),
        tmdb: Some(603),
    };
    assert_eq!(p.streams(&imdb_miss_tmdb_hit).await.unwrap().len(), 2);
    let miss = MediaRef::Movie {
        imdb: None,
        tmdb: Some(999),
    };
    assert!(p.streams(&miss).await.unwrap().is_empty());
}

#[tokio::test]
async fn episode_lookup() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    mount_episodes(&server).await;
    let c = provider(&server).streams(&episode()).await.unwrap();
    assert_eq!(c.len(), 1);
    assert!(
        c[0].url
            .contains("/Videos/eeeeeeee000000000000000000000005/stream")
    );
    assert!(c[0].url.contains("mediaSourceId=ep5"));
    assert_eq!(c[0].hdr, Some("HDR"));
    assert_eq!(c[0].languages, vec!["de"]);
}

#[tokio::test]
async fn paging_continues_until_short_page() {
    let server = MockServer::start().await;
    let full: Vec<serde_json::Value> = (0..500)
        .map(|i| {
            serde_json::json!({
                "Id": format!("{i:032x}"),
                "Type": "Movie",
                "ProviderIds": {"Imdb": format!("tt9{i:06}")}
            })
        })
        .collect();
    scan_mock()
        .and(query_param("startIndex", "0"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"Items": full, "TotalRecordCount": 503})),
        )
        .expect(1)
        .mount(&server)
        .await;
    scan_mock()
        .and(query_param("startIndex", "500"))
        .respond_with(json("library_page.json"))
        .expect(1)
        .mount(&server)
        .await;
    detail_mock()
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let c = provider(&server).streams(&movie()).await.unwrap();
    assert_eq!(c.len(), 2);
}

#[tokio::test]
async fn second_lookup_does_not_rescan() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .expect(1)
        .mount(&server)
        .await;
    detail_mock()
        .respond_with(json("movie_detail.json"))
        .expect(2)
        .mount(&server)
        .await;
    mount_episodes(&server).await;
    let p = provider(&server);
    p.streams(&movie()).await.unwrap();
    p.streams(&movie()).await.unwrap();
    // movies and series share the single pass
    assert_eq!(p.streams(&episode()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn concurrent_first_lookups_build_once() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json").set_delay(Duration::from_millis(200)))
        .expect(1)
        .mount(&server)
        .await;
    detail_mock()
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
    scan_mock()
        .respond_with(json("library_page.json"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    // the refresh sees an empty library, but only after a delay
    scan_mock()
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"Items": [], "TotalRecordCount": 0}))
                .set_delay(Duration::from_millis(500)),
        )
        .mount(&server)
        .await;
    detail_mock()
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let cache = Arc::new(JellyfinIndexCache::with_ttl(Duration::ZERO));
    let p = provider_with(&server, "TOKEN", &cache);
    assert_eq!(p.streams(&movie()).await.unwrap().len(), 2);
    let t = Instant::now();
    assert_eq!(
        p.streams(&movie()).await.unwrap().len(),
        2,
        "stale index must still answer"
    );
    assert!(
        t.elapsed() < Duration::from_millis(400),
        "must not wait for the refresh"
    );
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        p.streams(&movie()).await.unwrap().is_empty(),
        "refreshed index replaced the stale one"
    );
}

#[tokio::test]
async fn index_is_keyed_per_token() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", MOVIE_ID))
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let cache = Arc::new(JellyfinIndexCache::default());
    let a = provider_with(&server, "TOKEN-A", &cache);
    let b = provider_with(&server, "TOKEN-B", &cache);
    a.streams(&movie()).await.unwrap();
    b.streams(&movie()).await.unwrap();
    a.streams(&movie()).await.unwrap();
    b.streams(&movie()).await.unwrap();
}

#[tokio::test]
async fn errors_do_not_leak_secrets() {
    let dead: reqwest::Url = "http://127.0.0.1:1/".parse().unwrap();
    let p = Jellyfin {
        internal: dead.clone(),
        public: "https://jelly.example.org/".parse().unwrap(),
        token: "SECRETTOKEN".into(),
        cache: Arc::default(),
        policy: NetPolicy::AllowPrivate,
    };
    let e = format!("{:#}", p.streams(&movie()).await.unwrap_err());
    assert!(!e.contains("SECRETTOKEN"), "{e}");
    let e = format!(
        "{:#}",
        list_users(&dead, "ADMINKEY", NetPolicy::AllowPrivate)
            .await
            .unwrap_err()
    );
    assert!(!e.contains("ADMINKEY"), "{e}");
    let e = format!(
        "{:#}",
        user_token(&dead, "Anna", "PASSWORD", NetPolicy::AllowPrivate)
            .await
            .unwrap_err()
    );
    assert!(!e.contains("PASSWORD"), "{e}");
}

#[tokio::test]
async fn redirect_target_with_token_is_not_echoed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "http://127.0.0.1:1/x?api_key=LEAKME"),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("Location", "http://127.0.0.1:1/x?api_key=LEAKME"),
        )
        .mount(&server)
        .await;
    let url: reqwest::Url = server.uri().parse().unwrap();
    let e = format!(
        "{:#}",
        list_users(&url, "ADMINKEY", NetPolicy::AllowPrivate)
            .await
            .unwrap_err()
    );
    assert!(!e.contains("LEAKME") && !e.contains("ADMINKEY"), "{e}");
    let e = format!(
        "{:#}",
        user_token(&url, "Anna", "PW", NetPolicy::AllowPrivate)
            .await
            .unwrap_err()
    );
    assert!(!e.contains("LEAKME"), "{e}");
    let e = format!(
        "{:#}",
        provider(&server).streams(&movie()).await.unwrap_err()
    );
    assert!(!e.contains("LEAKME") && !e.contains("TOKEN"), "{e}");
}

#[tokio::test]
async fn list_users_uses_admin_key() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .and(header("authorization", "MediaBrowser Token=\"ADMIN\""))
        .respond_with(json("users.json"))
        .mount(&server)
        .await;
    let u = list_users(
        &server.uri().parse().unwrap(),
        "ADMIN",
        NetPolicy::AllowPrivate,
    )
    .await
    .unwrap();
    assert_eq!(
        u,
        vec![
            (
                "11111111111111111111111111111111".to_string(),
                "Anna".to_string()
            ),
            (
                "22222222222222222222222222222222".to_string(),
                "Bob".to_string()
            ),
        ]
    );
}

#[tokio::test]
async fn user_token_authenticates_by_name() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .and(body_json(
            serde_json::json!({"Username": "Anna", "Pw": "geheim"}),
        ))
        .respond_with(json("auth.json"))
        .mount(&server)
        .await;
    let t = user_token(
        &server.uri().parse().unwrap(),
        "Anna",
        "geheim",
        NetPolicy::AllowPrivate,
    )
    .await
    .unwrap();
    assert_eq!(t, "USERTOKEN");

    let bad = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&bad)
        .await;
    let e = user_token(
        &bad.uri().parse().unwrap(),
        "Anna",
        "geheim",
        NetPolicy::AllowPrivate,
    )
    .await
    .unwrap_err();
    assert!(!format!("{e:#}").contains("geheim"));
}

#[tokio::test]
async fn login_returns_user_id_and_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .and(body_json(
            serde_json::json!({"Username": "Anna", "Pw": "geheim"}),
        ))
        .respond_with(json("auth.json"))
        .mount(&server)
        .await;
    let (user_id, token) = login(
        &server.uri().parse().unwrap(),
        "Anna",
        "geheim",
        NetPolicy::AllowPrivate,
    )
    .await
    .unwrap();
    assert_eq!(user_id, "11111111111111111111111111111111");
    assert_eq!(token, "USERTOKEN");
}

#[test]
fn candidate_debug_redacts_tokens() {
    let c = StreamCandidate {
        url: "https://j.example/Videos/1/stream?static=true&api_key=SECRET&mediaSourceId=a".into(),
        height: None,
        hdr: None,
        languages: vec![],
        size_bytes: None,
        filename: None,
    };
    let d = format!("{c:?} {:#?}", vec![c.clone()]);
    assert!(!d.contains("SECRET"), "{d}");
    assert!(d.contains("api_key=***") && d.contains("static=true"));
    let plex = StreamCandidate {
        url: "https://p.example/x?X-Plex-Token=PLEXSECRET".into(),
        ..c
    };
    assert!(!format!("{plex:?}").contains("PLEXSECRET"));
}

#[test]
fn label_format() {
    let c = StreamCandidate {
        url: String::new(),
        height: Some(2160),
        hdr: Some("DV"),
        languages: vec!["de".into(), "en".into()],
        size_bytes: None,
        filename: None,
    };
    assert_eq!(label("Jellyfin", &c), "Jellyfin · 2160p DV · DE, EN");
    let plain = StreamCandidate {
        height: Some(1080),
        hdr: None,
        languages: vec![],
        ..c.clone()
    };
    assert_eq!(label("Jellyfin", &plain), "Jellyfin · 1080p");
    let sd = StreamCandidate {
        height: Some(480),
        ..plain
    };
    assert_eq!(label("X", &sd), "X · SD");
}

#[tokio::test]
async fn title_in_two_libraries_yields_candidates_from_both() {
    let server = MockServer::start().await;
    let second_movie = "ffffffff000000000000000000000006";
    let second_show = "99999999000000000000000000000009";
    scan_mock()
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "Items": [
                {"Id": MOVIE_ID, "Type": "Movie", "ProviderIds": {"Imdb": "tt0133093"}},
                {"Id": second_movie, "Type": "Movie", "ProviderIds": {"Imdb": "tt0133093", "Tmdb": "603"}},
                {"Id": "cccccccc000000000000000000000003", "Type": "Series", "ProviderIds": {"Imdb": "tt0903747"}},
                {"Id": second_show, "Type": "Series", "ProviderIds": {"Imdb": "tt0903747"}}
            ],
            "TotalRecordCount": 4
        })))
        .mount(&server)
        .await;
    detail_mock()
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let mut other = fixture("movie_detail.json");
    other["Items"][0]["Id"] = second_movie.into();
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", second_movie))
        .respond_with(ResponseTemplate::new(200).set_body_json(other))
        .mount(&server)
        .await;
    mount_episodes(&server).await;
    let mut ep = fixture("episodes_s2.json");
    ep["Items"][1]["Id"] = "88888888000000000000000000000008".into();
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{second_show}/Episodes")))
        .and(query_param("season", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ep))
        .mount(&server)
        .await;
    let p = provider(&server);
    let c = p.streams(&movie()).await.unwrap();
    assert_eq!(c.len(), 4, "2 media sources in each of 2 libraries");
    assert!(c.iter().any(|c| c.url.contains(MOVIE_ID)));
    assert!(c.iter().any(|c| c.url.contains(second_movie)));
    let c = p.streams(&episode()).await.unwrap();
    assert_eq!(c.len(), 2);
    assert!(
        c.iter()
            .any(|c| c.url.contains("eeeeeeee000000000000000000000005"))
    );
    assert!(
        c.iter()
            .any(|c| c.url.contains("88888888000000000000000000000008"))
    );
}

// --- Zuordnung über die TVDB-Folgen-Id ---------------------------------------

const SHOW: &str = "cccccccc000000000000000000000003";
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

/// The light list of all episodes of the show (every season, provider ids).
fn all_episodes_mock() -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param_is_missing("season"))
        .and(query_param("fields", "ProviderIds"))
}

fn episode_detail_mock(id: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", id))
        .and(query_param(
            "fields",
            "MediaSources,MediaStreams,ProviderIds",
        ))
}

fn season_2_mock() -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param("season", "2"))
}

/// Jellyfin numbers the show in DVD order: the aired S2E4 (TVDB 3004) is
/// its S2E5. With the TVDB id the request gets S2E5's file, not S2E4's.
#[tokio::test]
async fn episode_by_tvdb_id_wins_over_numbers() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    all_episodes_mock()
        .respond_with(json("episodes_all.json"))
        .expect(1)
        .mount(&server)
        .await;
    episode_detail_mock("eeeeeeee000000000000000000000005")
        .respond_with(json("episodes_s2.json"))
        .expect(1)
        .mount(&server)
        .await;
    season_2_mock()
        .respond_with(json("episodes_s2.json"))
        .expect(0)
        .mount(&server)
        .await;
    let c = provider(&server)
        .streams(&aired_s2e4(None, Some(AIRED_S2E4)))
        .await
        .unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].url.contains("mediaSourceId=ep5"), "{:?}", c[0]);
}

/// Without a TVDB id nothing changes: the numbers decide, no extra request.
#[tokio::test]
async fn episode_without_tvdb_id_goes_by_numbers() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    all_episodes_mock()
        .respond_with(json("episodes_all.json"))
        .expect(0)
        .mount(&server)
        .await;
    season_2_mock()
        .respond_with(json("episodes_s2.json"))
        .expect(1)
        .mount(&server)
        .await;
    let c = provider(&server)
        .streams(&aired_s2e4(None, None))
        .await
        .unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].url.contains("mediaSourceId=ep4"), "{:?}", c[0]);
}

/// A library without TVDB ids on its episodes (no plugin), an id no episode
/// carries and a failing episode list all fall back to the numbers.
#[tokio::test]
async fn episode_falls_back_to_numbers() {
    let mut no_tvdb = fixture("episodes_all.json");
    for item in no_tvdb["Items"].as_array_mut().unwrap() {
        item["ProviderIds"].as_object_mut().unwrap().remove("Tvdb");
    }
    let cases = [
        (
            "ohne TVDB-Ids",
            ResponseTemplate::new(200).set_body_json(no_tvdb),
            AIRED_S2E4,
        ),
        ("fremde Id", json("episodes_all.json"), 999_999),
        ("Fehler", ResponseTemplate::new(500), AIRED_S2E4),
    ];
    for (case, answer, tvdb_episode) in cases {
        let server = MockServer::start().await;
        scan_mock()
            .respond_with(json("library_page.json"))
            .mount(&server)
            .await;
        all_episodes_mock()
            .respond_with(answer)
            .expect(1)
            .mount(&server)
            .await;
        season_2_mock()
            .respond_with(json("episodes_s2.json"))
            .expect(1)
            .mount(&server)
            .await;
        let c = provider(&server)
            .streams(&aired_s2e4(None, Some(tvdb_episode)))
            .await
            .unwrap();
        assert_eq!(c.len(), 1, "{case}");
        assert!(c[0].url.contains("mediaSourceId=ep4"), "{case}: {:?}", c[0]);
    }
}

/// A series the index knows only by its TVDB id (here: IMDb and TMDB of the
/// request do not match) is found through it.
#[tokio::test]
async fn series_found_by_tvdb_series_id() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    season_2_mock()
        .respond_with(json("episodes_s2.json"))
        .mount(&server)
        .await;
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

/// The extra requests for the TVDB match failing (detail 500) or too slow
/// (episode list): the numbers answer, within about a second more.
#[tokio::test]
async fn failing_or_slow_tvdb_match_goes_by_numbers() {
    let ep5 = "eeeeeeee000000000000000000000005";
    let cases = [
        (
            "Detail-Fehler",
            json("episodes_all.json"),
            ResponseTemplate::new(500),
        ),
        (
            "langsame Liste",
            json("episodes_all.json").set_delay(Duration::from_secs(5)),
            json("episodes_s2.json"),
        ),
    ];
    for (case, list, detail) in cases {
        let server = MockServer::start().await;
        scan_mock()
            .respond_with(json("library_page.json"))
            .mount(&server)
            .await;
        all_episodes_mock()
            .respond_with(list)
            .expect(1)
            .mount(&server)
            .await;
        episode_detail_mock(ep5)
            .respond_with(detail)
            .mount(&server)
            .await;
        season_2_mock()
            .respond_with(json("episodes_s2.json"))
            .expect(1)
            .mount(&server)
            .await;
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
        assert!(c[0].url.contains("mediaSourceId=ep4"), "{case}: {:?}", c[0]);
    }
}

/// The TVDB requests share one limit per lookup, over all library copies:
/// two copies with a slow episode list each do not take twice the time.
/// The first copy matches by TVDB, the second falls back to the numbers.
#[tokio::test]
async fn tvdb_limit_is_shared_by_library_copies() {
    let second = "ffffffff000000000000000000000006";
    let server = MockServer::start().await;
    let mut library = fixture("library_page.json");
    let mut copy = library["Items"][2].clone();
    copy["Id"] = second.into();
    library["Items"].as_array_mut().unwrap().push(copy);
    scan_mock()
        .respond_with(ResponseTemplate::new(200).set_body_json(library))
        .mount(&server)
        .await;
    let slow_list = || json("episodes_all.json").set_delay(Duration::from_millis(700));
    all_episodes_mock()
        .respond_with(slow_list())
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{second}/Episodes")))
        .and(query_param_is_missing("season"))
        .respond_with(slow_list())
        .mount(&server)
        .await;
    episode_detail_mock("eeeeeeee000000000000000000000005")
        .respond_with(json("episodes_s2.json"))
        .mount(&server)
        .await;
    season_2_mock()
        .respond_with(json("episodes_s2.json"))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{second}/Episodes")))
        .and(query_param("season", "2"))
        .respond_with(json("episodes_s2.json"))
        .expect(1)
        .mount(&server)
        .await;
    let p = provider(&server);
    p.warm().await.unwrap();
    let started = Instant::now();
    let c = p
        .streams(&aired_s2e4(None, Some(AIRED_S2E4)))
        .await
        .unwrap();
    let elapsed = started.elapsed();
    // Per copy it would be 0.7 s + 0.7 s; shared, the limit of 1 s ends it.
    assert!(elapsed < Duration::from_millis(1300), "{elapsed:?}");
    let sources: Vec<bool> = c
        .iter()
        .map(|c| c.url.contains("mediaSourceId=ep5"))
        .collect();
    assert_eq!(sources, [true, false], "{c:?}");
}
