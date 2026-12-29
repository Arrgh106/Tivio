//! The TMDB discover client (`tivio::tmdb_discover`) against a wiremock TMDB:
//! field mapping, the persistent IMDb mapping and the key handling.

mod common;

use std::sync::Arc;

use serde_json::json;
use tivio::AppState;
use tivio::net::NetPolicy;
use tivio::tmdb::Tmdb;
use tivio::tmdb_discover::{self as discover, Kind, Source, TmdbError};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn state_with(db_url: &str, tmdb: &MockServer) -> AppState {
    let mut state = common::state(db_url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        Some("test-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state
}

async fn forget(db_url: &str, tmdb: i64) {
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = $1")
        .bind(tmdb)
        .execute(&common::admin_pool(db_url).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn list_trending_movies_maps_fields() {
    let Some(url) = common::db_url("list_trending_movies_maps_fields") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/trending/movie/week"))
        .and(query_param("language", "de-DE"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 603, "title": "Matrix", "poster_path": "/m.jpg", "backdrop_path": "/mb.jpg",
             "release_date": "1999-03-30", "overview": "Neo.", "vote_average": 8.2},
            {"id": 604, "title": "Nur Titel", "poster_path": null, "release_date": ""},
            {"id": 605, "title": "  "}
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let items = discover::list(&state, Kind::Movie, &Source::Trending, 2, "de-DE")
        .await
        .unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].tmdb, 603);
    assert_eq!(items[0].name, "Matrix");
    assert_eq!(
        items[0].poster.as_deref(),
        Some("https://image.tmdb.org/t/p/w500/m.jpg")
    );
    assert_eq!(
        items[0].background.as_deref(),
        Some("https://image.tmdb.org/t/p/w1280/mb.jpg")
    );
    assert_eq!(items[0].year.as_deref(), Some("1999"));
    assert_eq!(items[0].overview.as_deref(), Some("Neo."));
    assert_eq!(items[0].rating, Some(8.2));
    assert_eq!(items[1].poster, None);
    assert_eq!(items[1].year, None);
}

#[tokio::test]
async fn discover_passes_filters() {
    let Some(url) = common::db_url("discover_passes_filters") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/discover/tv"))
        .and(query_param("with_genres", "18,35"))
        .and(query_param("with_keywords", "9"))
        .and(query_param("first_air_date.gte", "2010-01-01"))
        .and(query_param("first_air_date.lte", "2019-12-31"))
        .and(query_param("with_original_language", "ko"))
        .and(query_param("with_watch_providers", "8|9"))
        .and(query_param("sort_by", "vote_average.desc"))
        .and(query_param("vote_count.gte", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 1, "name": "Serie", "first_air_date": "2015-01-01"}
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let query = discover::DiscoverQuery {
        genres: vec![18, 35],
        keywords: vec![9],
        year_from: Some(2010),
        year_to: Some(2019),
        language: Some("ko".into()),
        providers: vec![8, 9],
        sort: "vote_average.desc".into(),
        ..Default::default()
    };
    let items = discover::list(&state, Kind::Series, &Source::Discover(query), 1, "de-DE")
        .await
        .unwrap();
    assert_eq!(items[0].name, "Serie");
    assert_eq!(items[0].year.as_deref(), Some("2015"));
}

/// Sorted by rating a vote floor applies (200 movies); sorted by release
/// date the list ends today, or at `year_to` when that is earlier.
#[tokio::test]
async fn discover_sort_floor_and_release_cap() {
    let Some(url) = common::db_url("discover_sort_floor_and_release_cap") else {
        return;
    };
    let tmdb = MockServer::start().await;
    let empty = ResponseTemplate::new(200).set_body_json(json!({"results": []}));
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("sort_by", "vote_average.desc"))
        .and(query_param("vote_count.gte", "200"))
        .respond_with(empty.clone())
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let rating = discover::DiscoverQuery {
        sort: "vote_average.desc".into(),
        ..Default::default()
    };
    discover::list(&state, Kind::Movie, &Source::Discover(rating), 1, "de-DE")
        .await
        .unwrap();
    tmdb.reset().await;

    let today = jiff::Timestamp::now()
        .to_zoned(state.config.timezone.clone())
        .date()
        .to_string();
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .and(query_param("sort_by", "primary_release_date.desc"))
        .and(query_param("primary_release_date.lte", today.as_str()))
        .respond_with(empty.clone())
        .expect(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/discover/tv"))
        .and(query_param("sort_by", "first_air_date.desc"))
        .and(query_param("first_air_date.lte", "1999-12-31"))
        .respond_with(empty)
        .expect(1)
        .mount(&tmdb)
        .await;
    let new = discover::DiscoverQuery {
        sort: "primary_release_date.desc".into(),
        ..Default::default()
    };
    discover::list(&state, Kind::Movie, &Source::Discover(new), 1, "de-DE")
        .await
        .unwrap();
    let early = discover::DiscoverQuery {
        sort: "first_air_date.desc".into(),
        year_to: Some(1999),
        ..Default::default()
    };
    discover::list(&state, Kind::Series, &Source::Discover(early), 1, "de-DE")
        .await
        .unwrap();
}

#[tokio::test]
async fn search_passes_query_and_language() {
    let Some(url) = common::db_url("search_passes_query_and_language") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/search/tv"))
        .and(query_param("query", "Stargate & Co"))
        .and(query_param("language", "fr-FR"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 4629, "name": "Stargate SG-1", "first_air_date": "1997-07-27"}
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let items = discover::list(
        &state,
        Kind::Series,
        &Source::Search("Stargate & Co".into()),
        1,
        "fr-FR",
    )
    .await
    .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, Kind::Series);
}

#[tokio::test]
async fn genres_are_cached_and_keywords_searched() {
    let Some(url) = common::db_url("genres_are_cached_and_keywords_searched") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/genre/movie/list"))
        .and(query_param("language", "it-IT"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"genres": [
            {"id": 28, "name": "Azione"}
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/search/keyword"))
        .and(query_param("query", "space"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 9882, "name": "space"}
        ]})))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    for _ in 0..2 {
        let genres = discover::genres(&state, Kind::Movie, "it-IT")
            .await
            .unwrap();
        assert_eq!(genres, vec![(28, "Azione".to_owned())]);
    }
    let keywords = discover::search_keywords(&state, "space").await.unwrap();
    assert_eq!(keywords, vec![(9882, "space".to_owned())]);
}

#[tokio::test]
async fn stremio_id_resolves_and_persists() {
    let Some(url) = common::db_url("stremio_id_resolves_and_persists") else {
        return;
    };
    forget(&url, 880_001).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/tv/880001/external_ids"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"imdb_id": "tt0118480", "tvdb_id": 72449})),
        )
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    assert_eq!(
        discover::stremio_id(&state, Kind::Series, 880_001).await,
        "tt0118480"
    );
    assert_eq!(
        discover::stremio_id(&state, Kind::Series, 880_001).await,
        "tt0118480"
    );
    assert_eq!(
        discover::tvdb_for_tmdb_series(&state, 880_001).await,
        Some(72449)
    );
    let row: (Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT imdb, tvdb FROM tivio.tmdb_ids WHERE kind = 'series' AND tmdb = 880001",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    // Not left behind: other test binaries resolve tt0118480 with mocks
    // that do not know TMDB 880001.
    forget(&url, 880_001).await;
    assert_eq!(row, (Some("tt0118480".to_owned()), Some(72449)));
    // The mock's expect(1) is checked when it is dropped: no second request.
}

#[tokio::test]
async fn stremio_id_without_imdb_is_tmdb_prefix() {
    let Some(url) = common::db_url("stremio_id_without_imdb_is_tmdb_prefix") else {
        return;
    };
    forget(&url, 603).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/603/external_ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"imdb_id": ""})))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    assert_eq!(
        discover::stremio_id(&state, Kind::Movie, 603).await,
        "tmdb:603"
    );
    // "No IMDb id" is remembered (NULL with the check time): no new request.
    assert_eq!(
        discover::stremio_id(&state, Kind::Movie, 603).await,
        "tmdb:603"
    );
    let row: (Option<String>,) =
        sqlx::query_as("SELECT imdb FROM tivio.tmdb_ids WHERE kind = 'movie' AND tmdb = 603")
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(row.0, None);
}

#[tokio::test]
async fn stremio_ids_keep_order() {
    let Some(url) = common::db_url("stremio_ids_keep_order") else {
        return;
    };
    for id in 880_010..880_013 {
        forget(&url, id).await;
    }
    let tmdb = MockServer::start().await;
    for (id, imdb) in [(880_010, "tt1000010"), (880_012, "tt1000012")] {
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{id}/external_ids")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"imdb_id": imdb})))
            .mount(&tmdb)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/3/movie/880011/external_ids"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let items: Vec<discover::Item> = (880_010..880_013)
        .map(|tmdb| discover::Item {
            tmdb,
            kind: Kind::Movie,
            name: "x".into(),
            poster: None,
            background: None,
            year: None,
            overview: None,
            rating: None,
            votes: None,
            genres: None,
            original_language: None,
        })
        .collect();
    assert_eq!(
        discover::stremio_ids(&state, &items).await,
        vec!["tt1000010", "tmdb:880011", "tt1000012"]
    );
}

#[tokio::test]
async fn unauthorized_is_not_cached() {
    let Some(url) = common::db_url("unauthorized_is_not_cached") else {
        return;
    };
    forget(&url, 880_020).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880020/external_ids"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/popular"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    for _ in 0..2 {
        assert_eq!(
            discover::stremio_id(&state, Kind::Movie, 880_020).await,
            "tmdb:880020"
        );
    }
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.tmdb_ids WHERE tmdb = 880020")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    assert_eq!(
        discover::list(&state, Kind::Movie, &Source::Popular, 1, "de-DE").await,
        Err(TmdbError::Unauthorized)
    );
}

#[tokio::test]
async fn cinema_lists_ask_for_region_de() {
    let Some(url) = common::db_url("cinema_lists_ask_for_region_de") else {
        return;
    };
    let tmdb = MockServer::start().await;
    for p in ["/3/movie/now_playing", "/3/movie/upcoming"] {
        Mock::given(method("GET"))
            .and(path(p))
            .and(query_param("region", "DE"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": []})))
            .expect(1)
            .mount(&tmdb)
            .await;
    }
    let state = state_with(&url, &tmdb).await;
    for source in [Source::NowPlaying, Source::Upcoming] {
        discover::list(&state, Kind::Movie, &source, 1, "de-DE")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn impossible_kind_source_pairs_are_not_found_without_request() {
    let Some(url) = common::db_url("impossible_kind_source_pairs") else {
        return;
    };
    let tmdb = MockServer::start().await;
    let state = state_with(&url, &tmdb).await;
    for (kind, source) in [
        (Kind::Series, Source::NowPlaying),
        (Kind::Series, Source::Upcoming),
        (Kind::Movie, Source::AiringToday),
        (Kind::Movie, Source::OnTheAir),
    ] {
        assert_eq!(
            discover::list(&state, kind, &source, 1, "de-DE").await,
            Err(TmdbError::NotFound)
        );
    }
    assert!(tmdb.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn central_language_is_stored_standard_else_german() {
    let Some(url) = common::db_url("central_language") else {
        return;
    };
    let tmdb = MockServer::start().await;
    let state = state_with(&url, &tmdb).await;
    let admin = common::admin_pool(&url).await;
    let before: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT value FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'",
    )
    .fetch_optional(&admin)
    .await
    .unwrap();
    async fn set(state: &AppState, value: Option<serde_json::Value>) {
        let changes = [("tmdb_language".to_owned(), value)];
        tivio::integrations::store::save_values(&state.db, &changes)
            .await
            .unwrap();
    }
    set(&state, None).await;
    assert_eq!(discover::central_language(&state).await, "de-DE");
    set(&state, Some(json!("en-US"))).await;
    assert_eq!(discover::central_language(&state).await, "en-US");
    set(&state, before).await;
}

#[tokio::test]
async fn series_row_without_tvdb_is_rechecked_after_30_days() {
    let Some(url) = common::db_url("series_row_without_tvdb") else {
        return;
    };
    forget(&url, 880_030).await;
    let admin = common::admin_pool(&url).await;
    sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, tvdb, checked_at)
         VALUES ('series', 880030, 'tt0000030', NULL, now())",
    )
    .execute(&admin)
    .await
    .unwrap();
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/tv/880030/external_ids"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"imdb_id": "tt0000030", "tvdb_id": 4242})),
        )
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    // Checked just now: TMDB is not asked again.
    assert_eq!(discover::tvdb_for_tmdb_series(&state, 880_030).await, None);
    assert!(tmdb.received_requests().await.unwrap().is_empty());
    // Older than 30 days: asked again, the TVDB id is stored.
    sqlx::query(
        "UPDATE tivio.tmdb_ids SET checked_at = now() - interval '31 days' WHERE tmdb = 880030",
    )
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(
        discover::tvdb_for_tmdb_series(&state, 880_030).await,
        Some(4242)
    );
    assert_eq!(
        discover::tvdb_for_tmdb_series(&state, 880_030).await,
        Some(4242)
    );
}

/// A stale row (a series without TVDB id is asked again) whose recheck gets
/// TMDB's 404 keeps the known IMDb id; the check time moves on.
#[tokio::test]
async fn recheck_404_keeps_known_imdb() {
    let Some(url) = common::db_url("recheck_404_keeps_known_imdb") else {
        return;
    };
    forget(&url, 880_031).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/tv/880031/external_ids"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, tvdb, checked_at)
         VALUES ('series', 880031, 'tt0880031', NULL, now() - interval '40 days')",
    )
    .execute(&state.db)
    .await
    .unwrap();
    assert_eq!(
        discover::stremio_id(&state, Kind::Series, 880_031).await,
        "tt0880031"
    );
    let row: (Option<String>, bool) = sqlx::query_as(
        "SELECT imdb, checked_at > now() - interval '1 day'
           FROM tivio.tmdb_ids WHERE kind = 'series' AND tmdb = 880031",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(row, (Some("tt0880031".to_owned()), true));
    // Rechecked now: no second request within the 30 days.
    assert_eq!(
        discover::stremio_id(&state, Kind::Series, 880_031).await,
        "tt0880031"
    );
}

/// `stremio_ids_checked` tells whether every lookup was an answer: TMDB's
/// 200 and 404 are, a 500 (nothing stored) is not.
#[tokio::test]
async fn stremio_ids_checked_reports_failed_lookups() {
    let Some(url) = common::db_url("stremio_ids_checked_reports_failed_lookups") else {
        return;
    };
    for id in 880_040..880_043 {
        forget(&url, id).await;
    }
    let tmdb = MockServer::start().await;
    for (id, status) in [(880_040, 200), (880_041, 404), (880_042, 500)] {
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{id}/external_ids")))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({"imdb_id": "tt1000040"})),
            )
            .mount(&tmdb)
            .await;
    }
    let state = state_with(&url, &tmdb).await;
    let item = |tmdb| discover::Item {
        tmdb,
        kind: Kind::Movie,
        name: "x".into(),
        poster: None,
        background: None,
        year: None,
        overview: None,
        rating: None,
        votes: None,
        genres: None,
        original_language: None,
    };
    assert_eq!(
        discover::stremio_ids_checked(&state, &[item(880_040), item(880_041)]).await,
        (vec!["tt1000040".to_owned(), "tmdb:880041".to_owned()], true)
    );
    assert_eq!(
        discover::stremio_ids_checked(&state, &[item(880_040), item(880_042)]).await,
        (
            vec!["tt1000040".to_owned(), "tmdb:880042".to_owned()],
            false
        )
    );
}

#[tokio::test]
async fn failed_genre_and_provider_lists_are_remembered_briefly() {
    let Some(url) = common::db_url("failed_genre_and_provider_lists_are_remembered_briefly") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/genre/tv/list"))
        .and(query_param("language", "zz-FAIL"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/watch/providers/tv"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    // The second call answers from the remembered failure, without TMDB.
    for _ in 0..2 {
        assert_eq!(
            discover::genres(&state, Kind::Series, "zz-FAIL").await,
            Err(TmdbError::Unreachable)
        );
        assert_eq!(
            discover::providers(&state, Kind::Series).await,
            Err(TmdbError::Unreachable)
        );
    }
}

#[tokio::test]
async fn rate_limited_request_is_asked_again_never_unknown() {
    let Some(url) = common::db_url("rate_limited_request_is_asked_again_never_unknown") else {
        return;
    };
    let tmdb = MockServer::start().await;
    // Once 429, then the answer: the retry brings it.
    Mock::given(method("GET"))
        .and(path("/3/movie/popular"))
        .and(query_param("page", "3"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/popular"))
        .and(query_param("page", "3"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": [{"id": 603, "title": "Matrix"}]})),
        )
        .mount(&tmdb)
        .await;
    // Always 429: a failure (not "not found"), asked again next time.
    Mock::given(method("GET"))
        .and(path("/3/movie/top_rated"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let items = discover::list(&state, Kind::Movie, &Source::Popular, 3, "de-DE")
        .await
        .unwrap();
    assert_eq!(items[0].tmdb, 603);
    for _ in 0..2 {
        assert_eq!(
            discover::list(&state, Kind::Movie, &Source::TopRated, 1, "de-DE").await,
            Err(TmdbError::Unreachable)
        );
    }
    let asked = tmdb
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/3/movie/top_rated")
        .count();
    assert_eq!(asked, 4, "each call: once and once more");
}

#[tokio::test]
async fn bulk_requests_share_six_slots() {
    let Some(url) = common::db_url("bulk_requests_share_six_slots") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/popular"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": []}))
                .set_delay(std::time::Duration::from_millis(400)),
        )
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let start = std::time::Instant::now();
    let all = futures_util::future::join_all(
        (1..=12).map(|p| discover::list(&state, Kind::Movie, &Source::Popular, p, "de-DE")),
    )
    .await;
    assert!(all.iter().all(Result::is_ok));
    // 12 requests of 400 ms through 6 slots: two rounds at least.
    assert!(
        start.elapsed() >= std::time::Duration::from_millis(790),
        "{:?}",
        start.elapsed()
    );
}

/// Bulk work (a catalog build) fills its slots; an interactive lookup (a
/// stream's id mapping) does not wait behind it.
#[tokio::test]
async fn interactive_lookups_do_not_wait_behind_bulk() {
    let Some(url) = common::db_url("interactive_lookups_do_not_wait_behind_bulk") else {
        return;
    };
    forget(&url, 880_030).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/popular"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": []}))
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880030/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 880030, "imdb_id": "tt8800300"})),
        )
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let bulk = futures_util::future::join_all(
        (1..=12).map(|p| discover::list(&state, Kind::Movie, &Source::Popular, p, "de-DE")),
    );
    let interactive = async {
        // Let the bulk requests take their slots first.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let start = std::time::Instant::now();
        let id = discover::stremio_id(&state, Kind::Movie, 880_030).await;
        (id, start.elapsed())
    };
    let (_, (id, took)) = tokio::join!(bulk, interactive);
    assert_eq!(id, "tt8800300");
    assert!(took < std::time::Duration::from_millis(1500), "{took:?}");
}

/// All requests together stay under ~40 per second (after a small burst).
#[tokio::test]
async fn requests_are_paced() {
    let Some(url) = common::db_url("requests_are_paced") else {
        return;
    };
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/upcoming"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": []})))
        .mount(&tmdb)
        .await;
    let state = state_with(&url, &tmdb).await;
    let start = std::time::Instant::now();
    let all = futures_util::future::join_all(
        (1..=48).map(|p| discover::list(&state, Kind::Movie, &Source::Upcoming, p, "de-DE")),
    )
    .await;
    assert!(all.iter().all(Result::is_ok));
    // 48 requests, 8 at once, the other 40 at 40 per second: about 1 s.
    assert!(
        start.elapsed() >= std::time::Duration::from_millis(900),
        "{:?}",
        start.elapsed()
    );
}
