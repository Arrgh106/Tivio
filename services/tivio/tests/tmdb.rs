//! TMDB metadata lookups (title, poster, overview) against a wiremock TMDB:
//! the mapping of `/find`, `/movie/{id}` and `/tv/{id}`, the cache, and
//! that failures and unknown ids yield `None` without asking again at once.

use serde_json::json;
use tivio::net::NetPolicy;
use tivio::tmdb::{MediaKind, TitleId, TitleMeta, Tmdb};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tmdb(server: &MockServer, key: Option<&str>) -> Tmdb {
    Tmdb::with_base_url(
        key.map(str::to_owned),
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    )
}

fn imdb(id: &str) -> TitleId {
    TitleId::parse(id).unwrap()
}

#[tokio::test]
async fn imdb_ids_are_found_and_cached() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0903747"))
        .and(query_param("external_source", "imdb_id"))
        .and(query_param("language", "de-DE"))
        .and(query_param("api_key", "k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "movie_results": [],
            "tv_results": [{"id": 1396, "name": "Breaking Bad", "poster_path": "/bb.jpg",
                            "overview": "Ein Chemielehrer …"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let t = tmdb(&server, Some("k"));
    let expected = TitleMeta {
        title: "Breaking Bad".into(),
        poster: Some("https://image.tmdb.org/t/p/w185/bb.jpg".into()),
        overview: "Ein Chemielehrer …".into(),
    };
    let id = imdb("Tt0903747");
    assert_eq!(
        t.meta(&id, MediaKind::Series, "de-DE").await,
        Some(expected.clone())
    );
    // Second call from the cache (the mock expects exactly one request).
    assert_eq!(
        t.meta(&id, MediaKind::Series, "de-DE").await,
        Some(expected.clone())
    );
    assert_eq!(
        t.cached_meta(&id, MediaKind::Series, "de-DE"),
        Some(Some(expected))
    );
    // The same lookup filled the add-on's IMDb → TMDB cache.
    assert_eq!(
        t.imdb_to_tmdb("tt0903747", MediaKind::Series).await,
        Some(1396)
    );
}

#[tokio::test]
async fn tmdb_ids_use_movie_and_tv_details() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/603"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 603, "title": "The Matrix", "poster_path": null, "overview": "Neo."
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/1399"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1399, "name": "Game of Thrones", "poster_path": "/got.jpg", "overview": ""
        })))
        .mount(&server)
        .await;
    let t = tmdb(&server, Some("k"));
    let movie = t
        .meta(&TitleId::Tmdb(603), MediaKind::Movie, "en-US")
        .await
        .unwrap();
    assert_eq!(movie.title, "The Matrix");
    assert_eq!(movie.poster, None);
    assert_eq!(movie.overview, "Neo.");
    let series = t
        .meta(&imdb("tmdb:1399:2:3"), MediaKind::Series, "en-US")
        .await
        .unwrap();
    assert_eq!(series.title, "Game of Thrones");
    assert_eq!(
        series.poster.as_deref(),
        Some("https://image.tmdb.org/t/p/w185/got.jpg")
    );
}

#[tokio::test]
async fn unknown_ids_and_failures_yield_none_and_are_not_asked_again_at_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [], "tv_results": []})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/9"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt2"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt3"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .expect(1)
        .mount(&server)
        .await;
    let t = tmdb(&server, Some("k"));
    for _ in 0..2 {
        assert_eq!(t.meta(&imdb("tt1"), MediaKind::Movie, "de-DE").await, None);
        assert_eq!(
            t.meta(&TitleId::Tmdb(9), MediaKind::Movie, "de-DE").await,
            None
        );
        assert_eq!(t.meta(&imdb("tt2"), MediaKind::Movie, "de-DE").await, None);
        assert_eq!(t.meta(&imdb("tt3"), MediaKind::Movie, "de-DE").await, None);
    }
    assert_eq!(
        t.cached_meta(&imdb("tt2"), MediaKind::Movie, "de-DE"),
        Some(None)
    );
}

#[tokio::test]
async fn without_key_nothing_is_asked() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let t = tmdb(&server, None);
    assert!(!t.enabled());
    assert_eq!(t.meta(&imdb("tt1"), MediaKind::Movie, "de-DE").await, None);
    let t = tmdb(&server, Some(""));
    assert!(!t.enabled());
}

#[tokio::test]
async fn concurrent_lookups_of_one_title_ask_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [{"id": 603, "title": "Matrix"}]}))
                .set_delay(std::time::Duration::from_millis(200)),
        )
        .expect(1)
        .mount(&server)
        .await;
    let t = std::sync::Arc::new(tmdb(&server, Some("k")));
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let t = std::sync::Arc::clone(&t);
        tasks.push(tokio::spawn(async move {
            t.meta(&imdb("tt0133093"), MediaKind::Movie, "de-DE").await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().title, "Matrix");
    }
}
