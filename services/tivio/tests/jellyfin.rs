use tivio::providers::jellyfin::{Jellyfin, list_users, user_token};
use tivio::providers::{MediaRef, StreamCandidate, StreamProvider, label};
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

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

fn provider(server: &MockServer) -> Jellyfin {
    Jellyfin {
        internal: server.uri().parse().unwrap(),
        public: "https://jelly.example.org/".parse().unwrap(),
        token: "TOKEN".into(),
    }
}

async fn mount_movie(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie"))
        .and(query_param("hasImdbId", "true"))
        .and(query_param("recursive", "true"))
        .and(header("authorization", "MediaBrowser Token=\"TOKEN\""))
        .respond_with(json("movies_page.json"))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", "bbbbbbbb000000000000000000000002"))
        .respond_with(json("movie_detail.json"))
        .mount(server)
        .await;
}

fn movie() -> MediaRef {
    MediaRef::Movie {
        imdb: Some("tt0133093".into()),
        tmdb: Some(603),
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
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("hasTmdbId", "true"))
        .respond_with(json("movies_page.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", "bbbbbbbb000000000000000000000002"))
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let p = provider(&server);
    let hit = p
        .streams(&MediaRef::Movie {
            imdb: None,
            tmdb: Some(603),
        })
        .await
        .unwrap();
    assert_eq!(hit.len(), 2);
    let miss = p
        .streams(&MediaRef::Movie {
            imdb: None,
            tmdb: Some(999),
        })
        .await
        .unwrap();
    assert!(miss.is_empty());
}

#[tokio::test]
async fn episode_lookup() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Series"))
        .and(query_param("hasImdbId", "true"))
        .respond_with(json("series_page.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Shows/cccccccc000000000000000000000003/Episodes"))
        .and(query_param("season", "2"))
        .respond_with(json("episodes_s2.json"))
        .mount(&server)
        .await;
    let m = MediaRef::Episode {
        imdb: Some("tt0903747".into()),
        tmdb: None,
        season: 2,
        episode: 5,
    };
    let c = provider(&server).streams(&m).await.unwrap();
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
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("startIndex", "0"))
        .and(query_param("hasImdbId", "true"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"Items": full, "TotalRecordCount": 502})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("startIndex", "500"))
        .and(query_param("hasImdbId", "true"))
        .respond_with(json("movies_page.json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("ids", "bbbbbbbb000000000000000000000002"))
        .respond_with(json("movie_detail.json"))
        .mount(&server)
        .await;
    let c = provider(&server).streams(&movie()).await.unwrap();
    assert_eq!(c.len(), 2);
}

#[tokio::test]
async fn server_error_does_not_leak_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let e = provider(&server).streams(&movie()).await.unwrap_err();
    assert!(!format!("{e:#}").contains("TOKEN"));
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
    let u = list_users(&server.uri().parse().unwrap(), "ADMIN")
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
    let t = user_token(&server.uri().parse().unwrap(), "Anna", "geheim")
        .await
        .unwrap();
    assert_eq!(t, "USERTOKEN");

    let bad = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&bad)
        .await;
    let e = user_token(&bad.uri().parse().unwrap(), "Anna", "geheim")
        .await
        .unwrap_err();
    assert!(!format!("{e:#}").contains("geheim"));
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
