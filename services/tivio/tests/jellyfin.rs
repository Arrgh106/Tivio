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
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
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
        channel: None,
        notes: Vec::new(),
        geo: None,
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
        channel: None,
        notes: Vec::new(),
        geo: None,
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
        tvdb_aired: None,
        tvdb_previous: None,
        tvdb_aired_ids: None,
        by_id: None,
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

/// A library without TVDB ids on its episodes (no plugin) and a failing
/// episode list fall back to the numbers.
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

// --- Doppelfolgen: Zuordnung über Ausstrahlungsdatum und Länge -------------

/// One episode of season 1 in the library; `file` names its media source.
#[derive(Clone, Copy)]
struct Ep {
    id: &'static str,
    number: u32,
    tvdb: Option<&'static str>,
    premiere: &'static str,
    minutes: Option<u64>,
    file: &'static str,
}

/// The item of `ep` as the light list (`file` false) or a detail and the
/// season list (`file` true) give it.
fn s1_item(ep: &Ep, file: bool) -> serde_json::Value {
    let mut item = serde_json::json!({
        "Name": "Folge", "ServerId": "srv", "Id": ep.id, "Type": "Episode",
        "IndexNumber": ep.number, "ParentIndexNumber": 1, "ProviderIds": {},
        "PremiereDate": if ep.premiere.contains('T') {
            ep.premiere.to_owned()
        } else {
            format!("{}T00:00:00.0000000Z", ep.premiere)
        }
    });
    if let Some(tvdb) = ep.tvdb {
        item["ProviderIds"]["Tvdb"] = tvdb.into();
    }
    if let Some(minutes) = ep.minutes {
        item["RunTimeTicks"] = (minutes * 600_000_000).into();
    }
    if file {
        item["MediaSources"] = serde_json::json!([{
            "Protocol": "File", "Id": ep.file, "Path": format!("/data/Serien/{}.mkv", ep.file),
            "Type": "Default", "Container": "mkv", "Size": 1000,
            "MediaStreams": [{"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "Index": 0}]
        }]);
    }
    item
}

fn items(items: Vec<serde_json::Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({ "Items": items }))
}

/// Season 1 of the show holding `eps` (light list once, details, season).
async fn s1_server(eps: &[Ep]) -> MockServer {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param_is_missing("season"))
        .respond_with(items(eps.iter().map(|e| s1_item(e, false)).collect()))
        .expect(1)
        .mount(&server)
        .await;
    for ep in eps {
        episode_detail_mock(ep.id)
            .respond_with(items(vec![s1_item(ep, true)]))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param("season", "1"))
        .respond_with(items(eps.iter().map(|e| s1_item(e, true)).collect()))
        .mount(&server)
        .await;
    server
}

/// Stargate SG-1 in DVD order: the pilot is one double episode S1E1 (TVDB
/// id of part 1, 97 minutes), S1E2 "The Enemy Within" is aired S1E3.
const DOUBLE: Ep = Ep {
    id: "aaaaaaaa000000000000000000000101",
    number: 1,
    tvdb: Some("1001"),
    premiere: "1997-07-27",
    minutes: Some(97),
    file: "double",
};
const ENEMY: Ep = Ep {
    id: "aaaaaaaa000000000000000000000102",
    number: 2,
    tvdb: Some("1003"),
    premiere: "1997-08-01",
    minutes: Some(44),
    file: "enemy",
};
const EMANCIPATION: Ep = Ep {
    id: "aaaaaaaa000000000000000000000103",
    number: 3,
    tvdb: Some("1004"),
    premiere: "1997-08-08",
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

fn sources(c: &[StreamCandidate]) -> Vec<String> {
    c.iter()
        .map(|c| {
            let url: reqwest::Url = c.url.parse().unwrap();
            url.query_pairs()
                .find(|(k, _)| k == "mediaSourceId")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        })
        .collect()
}

/// Part 2 of the pilot has no item of its own: the double episode S1E1
/// (aired that day, part 1's id, more than 1.5 x the season's median
/// length) is it, not S1E2 by numbers.
#[tokio::test]
async fn double_episode_found_by_air_date_and_length() {
    let server = s1_server(&[DOUBLE, ENEMY, EMANCIPATION]).await;
    let c = provider(&server).streams(&pilot_part_2()).await.unwrap();
    assert_eq!(sources(&c), ["double"]);
}

/// Not clearly the double episode: the episode at the numbers carries
/// another TVDB id, so nothing is delivered (no wrong file).
#[tokio::test]
async fn unclear_double_episode_with_other_id_at_numbers_gives_nothing() {
    let same_day = Ep {
        premiere: "1997-07-27",
        ..ENEMY
    };
    let next_day = Ep {
        premiere: "1997-07-28",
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
        premiere: "1997-07-27",
        ..ENEMY
    };
    let server = s1_server(&[DOUBLE, fresh]).await;
    let c = provider(&server).streams(&pilot_part_2()).await.unwrap();
    assert_eq!(sources(&c), ["enemy"]);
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
    assert_eq!(sources(&c), ["enemy"]);
}

/// A season released at once (every episode the same day): the library
/// holds only some episodes, the requested S1E3 is missing. It is not
/// taken for a double episode; the numbers find nothing.
#[tokio::test]
async fn binge_release_is_no_double_episode() {
    let binge = |id, number, tvdb, file| Ep {
        id,
        number,
        tvdb: Some(tvdb),
        premiere: "2020-03-01",
        minutes: Some(50),
        file,
    };
    let e1 = binge("bbbbbbbb000000000000000000000201", 1, "2001", "b1");
    let e2 = binge("bbbbbbbb000000000000000000000202", 2, "2002", "b2");
    let e4 = binge("bbbbbbbb000000000000000000000204", 4, "2004", "b4");
    let request = s1_request(3, 2003, Some("2020-03-01"), Some(2002));
    for (case, eps) in [("nur E01", vec![e1]), ("E01, E02, E04", vec![e1, e2, e4])] {
        let server = s1_server(&eps).await;
        let c = provider(&server).streams(&request).await.unwrap();
        assert!(c.is_empty(), "{case}: {c:?}");
    }
    // Only E02 aired that day: it carries the id before S1E3 but has a
    // normal length.
    let e1 = Ep {
        premiere: "2020-02-23",
        ..e1
    };
    let e4 = Ep {
        premiere: "2020-03-08",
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
    let ep = |id, number, tvdb, premiere, minutes, file| Ep {
        id,
        number,
        tvdb: Some(tvdb),
        premiere,
        minutes: Some(minutes),
        file,
    };
    [
        ep(
            "aaaaaaaa000000000000000000000301",
            1,
            "7497869",
            "1997-07-26T22:00:00Z",
            97,
            "sg1e1",
        ),
        ep(
            "aaaaaaaa000000000000000000000302",
            2,
            "85752",
            "1997-07-31T22:00:00Z",
            44,
            "sg1e2",
        ),
        ep(
            "aaaaaaaa000000000000000000000303",
            3,
            "85752",
            "1997-07-31T22:00:00Z",
            42,
            "sg1e3",
        ),
        ep(
            "aaaaaaaa000000000000000000000304",
            4,
            "85753",
            "1997-08-07T22:00:00Z",
            42,
            "sg1e4",
        ),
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
    for (episode, first) in [(1, "sg1e1"), (2, "sg1e1"), (3, "sg1e2")] {
        let server = s1_server(&sg1_real()).await;
        let c = provider(&server)
            .streams(&sg1_real_request(episode))
            .await
            .unwrap();
        assert_eq!(
            sources(&c).first().map(String::as_str),
            Some(first),
            "S1E{episode}"
        );
    }
}

/// The light episode list of a series with the TVDB ids, for the order
/// detection: found through the library index, one request.
#[tokio::test]
async fn series_episodes_with_tvdb_lists_numbers_and_ids() {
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
    let mut list = provider(&server)
        .series_episodes_with_tvdb(Some("tt0903747"), 81189)
        .await
        .unwrap();
    list.sort();
    assert_eq!(
        list,
        vec![(1, 1, Some(3001)), (2, 4, Some(3005)), (2, 5, Some(3004))]
    );
    // A series the library does not have: nothing.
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
            vec!["sg1e1"],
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
            vec!["sg1e2", "sg1e3"],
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
            vec!["sg1e4"],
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
            vec!["sg1e1"],
        ),
    ];
    for (case, request, want) in cases {
        let server = s1_server(&sg1_real()).await;
        let c = provider(&server).streams(&request).await.unwrap();
        assert_eq!(sources(&c), want, "{case}");
    }
}

/// The library in aired order holds the pilot as one double episode with
/// part 1's id: part 2 (aired S1E2) is not the episode at S01E02 (it
/// carries another id of the series) but the double episode by date and
/// length; part 1 goes by its id.
#[tokio::test]
async fn by_id_aired_library_double_part_two() {
    let part_2 = by_id_request(
        1002,
        Some((1, 2)),
        Some("1997-07-27"),
        Some(1001),
        &AIRED_IDS,
        &AIRED_IDS,
    );
    let server = s1_server(&[DOUBLE, ENEMY, EMANCIPATION]).await;
    let c = provider(&server).streams(&part_2).await.unwrap();
    assert_eq!(sources(&c), ["double"]);
    let part_1 = by_id_request(
        1001,
        Some((1, 1)),
        Some("1997-07-27"),
        None,
        &AIRED_IDS,
        &AIRED_IDS,
    );
    let server = s1_server(&[DOUBLE, ENEMY, EMANCIPATION]).await;
    let c = provider(&server).streams(&part_1).await.unwrap();
    assert_eq!(sources(&c), ["double"]);
}

/// Without the id in the source: the numbers in the source's order decide,
/// but only for an episode carrying no other id of the series; without
/// numbers in that order nothing comes.
#[tokio::test]
async fn by_id_numbers_in_source_order_without_ids() {
    let bare = |ep: Ep| Ep { tvdb: None, ..ep };
    let request = |at| by_id_request(1003, at, None, None, &AIRED_IDS, &AIRED_IDS);
    // No TVDB ids at all: S01E02 of the source's order.
    let server = s1_server(&[bare(DOUBLE), bare(ENEMY), bare(EMANCIPATION)]).await;
    let c = provider(&server)
        .streams(&request(Some((1, 2))))
        .await
        .unwrap();
    assert_eq!(sources(&c), ["enemy"]);
    // The order of the source does not list it: nothing.
    let server = s1_server(&[bare(DOUBLE), bare(ENEMY), bare(EMANCIPATION)]).await;
    let c = provider(&server).streams(&request(None)).await.unwrap();
    assert!(c.is_empty(), "{c:?}");
    // The episode at the numbers carries another id of the series: nothing.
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
    // An id that is no episode of the series (broken metadata) does not
    // stand in the way.
    let foreign = Ep {
        tvdb: Some("555"),
        ..ENEMY
    };
    let server = s1_server(&[DOUBLE, foreign]).await;
    let c = provider(&server)
        .streams(&request(Some((1, 2))))
        .await
        .unwrap();
    assert_eq!(sources(&c), ["enemy"]);
}

/// The light list fails. The numbers stand in only when they are the
/// source's own (its order detected on it) and the episode there carries
/// no other id of the series; else nothing comes.
#[tokio::test]
async fn by_id_list_failure_falls_back_only_to_own_guarded_numbers() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param_is_missing("season"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param("season", "1"))
        .respond_with(items(vec![s1_item(&DOUBLE, true), s1_item(&ENEMY, true)]))
        .mount(&server)
        .await;
    let request = |tvdb, at| by_id_request(tvdb, at, None, None, &AIRED_IDS, &AIRED_IDS);
    let p = provider(&server);
    let c = p.streams(&request(1003, Some((1, 2)))).await.unwrap();
    assert_eq!(sources(&c), ["enemy"]);
    // S01E02 carries another id of the series.
    let c = p.streams(&request(1004, Some((1, 2)))).await.unwrap();
    assert!(c.is_empty(), "{c:?}");
    let c = p.streams(&request(1003, None)).await.unwrap();
    assert!(c.is_empty(), "{c:?}");
}

/// The wrong path: the library counts in aired order, the source has no
/// detected order of its own (a stored DVD detection after a restart), so
/// the request carries DVD numbers; the light list fails. Nothing comes
/// instead of the aired episode at the DVD numbers.
#[tokio::test]
async fn by_id_failure_without_own_order_gives_nothing() {
    let server = MockServer::start().await;
    scan_mock()
        .respond_with(json("library_page.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param_is_missing("season"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let fresh = Ep {
        tvdb: None,
        ..ENEMY
    };
    Mock::given(method("GET"))
        .and(path(format!("/Shows/{SHOW}/Episodes")))
        .and(query_param("season", "1"))
        .respond_with(items(vec![s1_item(&DOUBLE, true), s1_item(&fresh, true)]))
        .expect(0)
        .mount(&server)
        .await;
    // 1004 is DVD S1E2; aired S1E2 (no id yet) is another episode.
    let request = without_own_order(by_id_request(
        1004,
        Some((1, 2)),
        None,
        None,
        &AIRED_IDS,
        &AIRED_IDS,
    ));
    let c = provider(&server).streams(&request).await.unwrap();
    assert!(c.is_empty(), "{c:?}");
}

/// `request` with the source's order not detected on it (the series'
/// shown order stands in, e.g. a stored detection after a restart).
fn without_own_order(mut request: MediaRef) -> MediaRef {
    if let MediaRef::Episode { by_id: Some(b), .. } = &mut request {
        b.own_order = false;
    }
    request
}
