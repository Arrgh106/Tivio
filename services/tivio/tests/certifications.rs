//! Age ratings by country (`tivio::certifications`, the country part of
//! `tivio::title_facts`): TMDB's ladders against wiremock (order, cache,
//! last good list), Germany's built-in ladder, and the rating sources of a
//! country (Wikidata only in Germany, Root's rating only for its country).
//!
//! The ladder cache and the server's country are process-wide, so the
//! tests of this binary run one at a time ([`LOCK`]).

mod common;

use std::sync::Arc;

use serde_json::{Value, json};
use tivio::AppState;
use tivio::certifications::{self, Cert, allows, ladder};
use tivio::net::NetPolicy;
use tivio::title_facts::{self, ManualRating, RatingSource, Wikidata};
use tivio::tmdb::Tmdb;
use tivio::tmdb_discover::{Kind, TmdbError};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn state(db_url: &str, tmdb: &MockServer, wikidata: &MockServer) -> AppState {
    let mut state = common::state(db_url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(Tmdb::with_base_url(
        Some("fallback-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.wikidata = Arc::new(Wikidata::new(
        format!("{}/sparql", wikidata.uri()).parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    certifications::forget();
    state
}

fn names(ladder: &[Cert]) -> Vec<&str> {
    ladder.iter().map(|c| c.certification.as_str()).collect()
}

fn movie_ladders() -> Value {
    json!({"certifications": {
        "US": [
            {"certification": "NR", "meaning": "No rating information.", "order": 0},
            {"certification": "Unrated", "meaning": "", "order": 0},
            {"certification": "NC-17", "meaning": "Adults only", "order": 5},
            {"certification": "G", "meaning": "All ages", "order": 1},
            {"certification": "R", "meaning": "Restricted", "order": 4},
            {"certification": "PG-13", "meaning": "Parents strongly cautioned", "order": 3},
            {"certification": "PG", "meaning": "Parental guidance", "order": 2},
            {"certification": "", "meaning": "empty", "order": 9},
            {"certification": "G", "meaning": "twice", "order": 7}
        ],
        "GB": [
            {"certification": "U", "meaning": "Universal: suitable for all.", "order": 1},
            {"certification": "E", "meaning": "Exempt from classification.", "order": 0},
            {"certification": "PG", "meaning": "Parental guidance.", "order": 2},
            {"certification": "18", "meaning": "Adults only.", "order": 6}
        ],
        "FR": [
            {"certification": "NR", "meaning": "No rating information.", "order": 0},
            {"certification": "U", "meaning": "Tous publics.", "order": 1},
            {"certification": "12", "meaning": "", "order": 2},
            {"certification": "18", "meaning": "", "order": 4}
        ],
        "xx": [{"certification": "A", "order": 1}],
        "DE": [{"certification": "99", "order": 1}]
    }})
}

/// The US ladder in TMDB's order, asked once a week; Germany's is built in
/// (TMDB's German list is not used, not even asked).
#[tokio::test]
async fn us_ladder_in_order_and_cached() {
    let _turn = LOCK.lock().await;
    let Some(db) = common::db_url("us_ladder_in_order_and_cached") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    Mock::given(method("GET"))
        .and(path("/3/certification/movie/list"))
        .respond_with(ResponseTemplate::new(200).set_body_json(movie_ladders()))
        .expect(1)
        .mount(&tmdb)
        .await;
    let us = ladder(&s, Kind::Movie, "US").await.unwrap();
    assert_eq!(names(&us), ["G", "PG", "PG-13", "R", "NC-17"]);
    assert_eq!(us[2].meaning, "Parents strongly cautioned");
    assert_eq!(allows(&us, "PG", "PG-13"), Some(true));
    assert_eq!(allows(&us, "PG-13", "PG-13"), Some(true));
    assert_eq!(allows(&us, "R", "PG-13"), Some(false));
    assert_eq!(allows(&us, "TV-14", "PG-13"), None);
    // "No rating" entries are never on a ladder (NR has order 0 at TMDB).
    for no in ["NR", "Unrated", ""] {
        assert_eq!(allows(&us, no, "PG-13"), None, "{no:?}");
        assert_eq!(allows(&us, no, "NC-17"), None, "{no:?}");
    }
    let gb = ladder(&s, Kind::Movie, "GB").await.unwrap();
    assert_eq!(names(&gb), ["U", "PG", "18"], "the exempt E is left out");
    let fr = ladder(&s, Kind::Movie, "FR").await.unwrap();
    assert_eq!(names(&fr), ["U", "12", "18"]);
    assert_eq!(
        certifications::no_ratings(&s, Kind::Movie, "GB")
            .await
            .unwrap(),
        ["E"]
    );
    // Cached: no second request.
    assert_eq!(ladder(&s, Kind::Movie, "US").await.unwrap(), us);
    // A country TMDB lists no system for.
    assert_eq!(
        ladder(&s, Kind::Movie, "JP").await,
        Err(TmdbError::NotFound)
    );
    // Germany: FSK, built in.
    let de = ladder(&s, Kind::Movie, "DE").await.unwrap();
    assert_eq!(names(&de), ["0", "6", "12", "16", "18"]);
    assert_eq!(ladder(&s, Kind::Series, "DE").await.unwrap(), de);
}

/// TMDB fails: the last list TMDB gave; without one the ladder is unknown
/// (and not asked again for a minute).
#[tokio::test]
async fn unavailable_ladder_uses_the_last_good_one() {
    let _turn = LOCK.lock().await;
    let Some(db) = common::db_url("unavailable_ladder_uses_the_last_good_one") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    Mock::given(method("GET"))
        .and(path("/3/certification/tv/list"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&tmdb)
        .await;
    assert_eq!(
        ladder(&s, Kind::Series, "US").await,
        Err(TmdbError::Unreachable)
    );
    // Paused: not asked again.
    assert_eq!(
        ladder(&s, Kind::Series, "US").await,
        Err(TmdbError::Unreachable)
    );
    tmdb.verify().await;
    tmdb.reset().await;

    Mock::given(method("GET"))
        .and(path("/3/certification/tv/list"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"certifications": {
                "US": [
                    {"certification": "NR", "meaning": "No rating information.", "order": 0},
                    {"certification": "TV-MA", "order": 6},
                    {"certification": "TV-14", "order": 5},
                    {"certification": "TV-Y", "order": 1}
                ],
                "GB": [
                    {"certification": "U", "meaning": "Suitable for all.", "order": 0},
                    {"certification": "18", "meaning": "Adults only.", "order": 5}
                ]
            }})),
        )
        .expect(1)
        .mount(&tmdb)
        .await;
    certifications::expire();
    let tv = ladder(&s, Kind::Series, "US").await.unwrap();
    assert_eq!(names(&tv), ["TV-Y", "TV-14", "TV-MA"], "NR is no rating");
    assert_eq!(allows(&tv, "NR", "TV-Y"), None);
    // Order 0 alone is no placeholder: the British U is a real rating.
    let gb = ladder(&s, Kind::Series, "GB").await.unwrap();
    assert_eq!(names(&gb), ["U", "18"]);
    assert_eq!(allows(&gb, "U", "18"), Some(true));
    tmdb.verify().await;
    tmdb.reset().await;

    // A week later TMDB fails: the last good list.
    Mock::given(method("GET"))
        .and(path("/3/certification/tv/list"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&tmdb)
        .await;
    certifications::expire();
    assert_eq!(ladder(&s, Kind::Series, "US").await.unwrap(), tv);
    // The movie ladder is another list, never known: unknown.
    tmdb.reset().await;
    Mock::given(method("GET"))
        .and(path("/3/certification/movie/list"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    assert!(ladder(&s, Kind::Movie, "US").await.is_err());
}

/// A fresh title id.
async fn fresh_id(state: &AppState) -> u64 {
    let id = 950_000_000 + u64::from(rand::random::<u32>() % 40_000_000);
    title_facts::forget(&state.db, Kind::Movie, id)
        .await
        .unwrap();
    title_facts::clear_rating(&state.db, Kind::Movie, id)
        .await
        .unwrap();
    id
}

async fn mount_movie(tmdb: &MockServer, id: u64, results: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id, "release_date": "2001-01-01",
            "release_dates": {"results": results}
        })))
        .mount(tmdb)
        .await;
}

fn wikidata_fsk_16() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "head": {"vars": ["rating", "ratingLabel"]},
        "results": {"bindings": [{
            "rating": {"type": "uri", "value": "http://www.wikidata.org/entity/Q20644797"},
            "ratingLabel": {"type": "literal", "value": "FSK 16"}
        }]}
    }))
}

/// Wikidata only in Germany; Root's rating only for its own country;
/// TMDB's rating of the asked country, the highest on the ladder (one not
/// on it wins).
#[tokio::test]
async fn rating_sources_by_country() {
    let _turn = LOCK.lock().await;
    let Some(db) = common::db_url("rating_sources_by_country") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    Mock::given(method("GET"))
        .and(path("/3/certification/movie/list"))
        .respond_with(ResponseTemplate::new(200).set_body_json(movie_ladders()))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_fsk_16())
        .expect(1)
        .mount(&wiki)
        .await;
    let imdb = format!("tt{}", 700_000_000 + rand::random::<u32>() % 99_000_000);

    // No rating at TMDB at all: Wikidata in Germany, nothing in the USA.
    let none = fresh_id(&s).await;
    mount_movie(&tmdb, none, json!([])).await;
    assert_eq!(
        title_facts::rating_checked(&s, Kind::Movie, &imdb, none, "US").await,
        Ok(None)
    );
    assert_eq!(
        title_facts::rating_checked(&s, Kind::Movie, &imdb, none, "DE").await,
        Ok(Some(("16".to_owned(), RatingSource::Wikidata)))
    );

    // US ratings over several releases: the highest; an unknown one wins.
    let several = fresh_id(&s).await;
    mount_movie(
        &tmdb,
        several,
        json!([
            {"iso_3166_1": "US", "release_dates": [
                {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "PG-13"},
                {"type": 5, "release_date": "2001-05-01T00:00:00.000Z", "certification": "R"},
                {"type": 4, "release_date": "2001-04-01T00:00:00.000Z", "certification": "PG"}
            ]},
            {"iso_3166_1": "DE", "release_dates": [
                {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "12"}
            ]}
        ]),
    )
    .await;
    assert_eq!(
        title_facts::rating(&s, Kind::Movie, "tmdb:1", several, "US").await,
        Some(("R".to_owned(), RatingSource::Tmdb))
    );
    assert_eq!(
        title_facts::rating(&s, Kind::Movie, "tmdb:1", several, "DE").await,
        Some(("12".to_owned(), RatingSource::Tmdb))
    );
    let odd = fresh_id(&s).await;
    mount_movie(
        &tmdb,
        odd,
        json!([{"iso_3166_1": "US", "release_dates": [
            {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "G"},
            {"type": 5, "release_date": "2001-05-01T00:00:00.000Z", "certification": "Unrated"}
        ]}]),
    )
    .await;
    // "No rating" entries do not count: only them is no rating at all
    // (an age filter hides the title and lists it for Root).
    assert_eq!(
        title_facts::rating(&s, Kind::Movie, "tmdb:1", odd, "US").await,
        Some(("G".to_owned(), RatingSource::Tmdb)),
        "Unrated beside G: G"
    );
    let unrated = fresh_id(&s).await;
    mount_movie(
        &tmdb,
        unrated,
        json!([
            {"iso_3166_1": "US", "release_dates": [
                {"type": 1, "release_date": "2001-01-01T00:00:00.000Z", "certification": "NR"},
                {"type": 3, "release_date": "2001-02-01T00:00:00.000Z", "certification": "Unrated"},
                {"type": 4, "release_date": "2001-03-01T00:00:00.000Z", "certification": "Not Rated"}
            ]},
            {"iso_3166_1": "GB", "release_dates": [
                {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "E"}
            ]},
            {"iso_3166_1": "FR", "release_dates": [
                {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "NR"}
            ]}
        ]),
    )
    .await;
    for country in ["US", "GB", "FR"] {
        assert_eq!(
            title_facts::rating_checked(&s, Kind::Movie, "tmdb:1", unrated, country).await,
            Ok(None),
            "{country}"
        );
    }

    // Root's rating counts for its country only.
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        several,
        &ManualRating::new("US", "G"),
        "test",
    )
    .await
    .unwrap();
    assert_eq!(
        title_facts::rating(&s, Kind::Movie, "tmdb:1", several, "US").await,
        Some(("G".to_owned(), RatingSource::Manual))
    );
    assert_eq!(
        title_facts::rating(&s, Kind::Movie, "tmdb:1", several, "DE").await,
        Some(("12".to_owned(), RatingSource::Tmdb))
    );
    assert_eq!(
        title_facts::manual_rating(&s.db, Kind::Movie, several)
            .await
            .unwrap(),
        Some(ManualRating::new("US", "G"))
    );
    // The British U is a real rating (not mistaken for "no rating").
    let universal = fresh_id(&s).await;
    mount_movie(
        &tmdb,
        universal,
        json!([{"iso_3166_1": "GB", "release_dates": [
            {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "U"}
        ]}]),
    )
    .await;
    assert_eq!(
        title_facts::rating(&s, Kind::Movie, "tmdb:1", universal, "GB").await,
        Some(("U".to_owned(), RatingSource::Tmdb))
    );
    for id in [none, several, odd, unrated, universal] {
        title_facts::forget(&s.db, Kind::Movie, id).await.unwrap();
        title_facts::clear_rating(&s.db, Kind::Movie, id)
            .await
            .unwrap();
    }
}

/// Facts stored before migration 39 (without the ratings of every
/// country) are asked again on a server outside Germany, and kept on a
/// German one.
#[tokio::test]
async fn old_facts_are_asked_again_outside_germany() {
    let _turn = LOCK.lock().await;
    let Some(db) = common::db_url("old_facts_are_asked_again_outside_germany") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    sqlx::query(
        "INSERT INTO tivio.title_facts (kind, tmdb, facts) VALUES ('movie', $1, $2)",
    )
    .bind(i64::try_from(id).unwrap())
    .bind(json!({"tmdb": {"release": {}, "fsk_de": 12, "votes": 3, "genres": [], "poster": true, "year": 2001}}))
    .execute(&s.db)
    .await
    .unwrap();
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id, "release_date": "2001-01-01", "vote_count": 4,
            "release_dates": {"results": [{"iso_3166_1": "US", "release_dates": [
                {"type": 3, "release_date": "2001-01-01T00:00:00.000Z", "certification": "PG"}
            ]}]}
        })))
        .expect(1)
        .mount(&tmdb)
        .await;
    // Germany: the stored facts serve (TMDB is not asked).
    let de = title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(
        (de.fsk_de, de.votes, de.certifications),
        (Some(12), 3, None)
    );
    // The USA: asked again.
    set_country(&s, Some("US")).await;
    let us = title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(us.votes, 4);
    assert_eq!(us.certifications.unwrap()["US"], ["PG"]);
    set_country(&s, None).await;
    title_facts::forget(&s.db, Kind::Movie, id).await.unwrap();
}

async fn set_country(state: &AppState, country: Option<&str>) {
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = 'country'")
        .execute(&state.db)
        .await
        .unwrap();
    if let Some(country) = country {
        sqlx::query("INSERT INTO tivio.tivio_settings (name, value) VALUES ('country', $1)")
            .bind(json!(country))
            .execute(&state.db)
            .await
            .unwrap();
    }
    tivio::locale::forget();
}
