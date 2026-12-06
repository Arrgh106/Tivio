//! TMDB metadata lookups (title, poster, overview) against a wiremock TMDB:
//! the mapping of `/find`, `/movie/{id}` and `/tv/{id}`, the cache, and
//! that failures and unknown ids yield `None` without asking again at once;
//! the profile's key against the `TMDB_API_KEY` fallback.

use std::sync::Arc;

use serde_json::json;
use tivio::net::NetPolicy;
use tivio::tmdb::{MediaKind, ScopedTmdb, TitleId, TitleMeta, Tmdb};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// TMDB at the mock with `fallback` as `TMDB_API_KEY`.
fn shared(server: &MockServer, fallback: Option<&str>) -> Arc<Tmdb> {
    Arc::new(Tmdb::with_base_url(
        fallback.map(str::to_owned),
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ))
}

/// A profile without its own key: only the fallback `key`.
fn tmdb(server: &MockServer, key: Option<&str>) -> ScopedTmdb {
    shared(server, key).scoped(None)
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
                            "overview": "Ein Chemielehrer …", "first_air_date": ""}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let t = tmdb(&server, Some("k"));
    let expected = TitleMeta {
        title: "Breaking Bad".into(),
        poster: Some("https://image.tmdb.org/t/p/w185/bb.jpg".into()),
        overview: "Ein Chemielehrer …".into(),
        // An empty date: no year.
        year: None,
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
            "id": 603, "title": "The Matrix", "poster_path": null, "overview": "Neo.",
            "release_date": "1999-03-30", "first_air_date": "2000-01-01"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/1399"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1399, "name": "Game of Thrones", "poster_path": "/got.jpg", "overview": "",
            "first_air_date": "2011-04-17"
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
    // A movie's year comes from its release date.
    assert_eq!(movie.year, Some(1999));
    let series = t
        .meta(&imdb("tmdb:1399:2:3"), MediaKind::Series, "en-US")
        .await
        .unwrap();
    assert_eq!(series.title, "Game of Thrones");
    assert_eq!(
        series.poster.as_deref(),
        Some("https://image.tmdb.org/t/p/w185/got.jpg")
    );
    assert_eq!(series.year, Some(2011));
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
    let t = tmdb(&server, Some("k"));
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let t = t.clone();
        tasks.push(tokio::spawn(async move {
            t.meta(&imdb("tt0133093"), MediaKind::Movie, "de-DE").await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().title, "Matrix");
    }
}

/// `/find` of `imdb` with `api_key=key` answers one movie, exactly once.
async fn find_with_key(server: &MockServer, imdb: &str, key: &str, title: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{imdb}")))
        .and(query_param("api_key", key))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [{"id": 603, "title": title}]})),
        )
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn scoped_key_wins_over_fallback() {
    let server = MockServer::start().await;
    find_with_key(&server, "tt1", "k", "Profil").await;
    find_with_key(&server, "tt2", "fb", "Rückfall").await;
    let shared = shared(&server, Some("fb"));
    let own = shared.scoped(Some("k".to_owned()));
    assert!(own.enabled());
    let meta = own.meta(&imdb("tt1"), MediaKind::Movie, "de-DE").await;
    assert_eq!(meta.unwrap().title, "Profil");
    let fallback = shared.scoped(None);
    let meta = fallback.meta(&imdb("tt2"), MediaKind::Movie, "de-DE").await;
    assert_eq!(meta.unwrap().title, "Rückfall");
    // A blank profile key counts as none.
    let blank = shared.scoped(Some("  ".to_owned()));
    let meta = blank.meta(&imdb("tt2"), MediaKind::Movie, "de-DE").await;
    assert_eq!(meta.unwrap().title, "Rückfall");
}

#[tokio::test]
async fn scoped_without_any_key_is_disabled() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let t = shared(&server, None).scoped(None);
    assert!(!t.enabled());
    assert_eq!(t.meta(&imdb("tt1"), MediaKind::Movie, "de-DE").await, None);
    assert_eq!(t.imdb_to_tmdb("tt1", MediaKind::Movie).await, None);
}

#[tokio::test]
async fn unauthorized_is_not_cached() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0133093"))
        .and(query_param("api_key", "wrong"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    find_with_key(&server, "tt0133093", "right", "Matrix").await;
    let shared = shared(&server, None);
    let id = imdb("tt0133093");
    let wrong = shared.scoped(Some("wrong".to_owned()));
    assert_eq!(wrong.meta(&id, MediaKind::Movie, "de-DE").await, None);
    assert_eq!(wrong.cached_meta(&id, MediaKind::Movie, "de-DE"), None);
    let right = shared.scoped(Some("right".to_owned()));
    let meta = right.meta(&id, MediaKind::Movie, "de-DE").await;
    assert_eq!(meta.unwrap().title, "Matrix");
}

#[tokio::test]
async fn tvdb_ids_are_found_and_cached() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/tv/1399/external_ids"))
        .and(query_param("api_key", "k"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": 1399, "imdb_id": "tt0944947", "tvdb_id": 121361})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/7/external_ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 7, "tvdb_id": null})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/8/external_ids"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;
    let t = tmdb(&server, Some("k"));
    for _ in 0..2 {
        assert_eq!(t.tvdb_id(1399).await, Some(121361));
        assert_eq!(t.tvdb_id(7).await, None);
        // Failures are not cached.
        assert_eq!(t.tvdb_id(8).await, None);
    }
    // Without key: nothing asked.
    assert_eq!(tmdb(&server, None).tvdb_id(1399).await, None);
}

/// Logos and season lists hold no slot of their own while their request
/// waits for one: more concurrent lookups than slots all finish.
#[tokio::test]
async fn many_concurrent_logo_and_season_lookups_finish() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(r"^/3/tv/\d+/images$"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"logos": []}))
                .set_delay(std::time::Duration::from_millis(50)),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(r"^/3/tv/\d+/season/\d+$"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"episodes": [{"episode_number": 1}]}))
                .set_delay(std::time::Duration::from_millis(50)),
        )
        .mount(&server)
        .await;
    let t = tmdb(&server, Some("k"));
    let logos = futures_util::future::join_all((1..=20).map(|id| t.series_logo(id, "de")));
    let seasons = futures_util::future::join_all((1..=20).map(|id| t.season_episodes(id, 1)));
    let (logos, seasons) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(logos, seasons)
    })
    .await
    .expect("no deadlock");
    assert_eq!(logos.len(), 20);
    assert!(
        seasons
            .iter()
            .all(|s| s.as_ref().is_some_and(|e| e.len() == 1))
    );
}
