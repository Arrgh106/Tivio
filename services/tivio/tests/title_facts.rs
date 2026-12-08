//! Title facts and age ratings (`tivio::title_facts`): TMDB details and
//! Wikidata against wiremock, the order of the rating sources, what is
//! stored, and the release status by country.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::civil::{Date, date};
use serde_json::{Value, json};
use tivio::AppState;
use tivio::home_source::ReleaseStatus;
use tivio::net::NetPolicy;
use tivio::title_facts::{
    self, Facts, ManualRating, RatingSource, Release, ReleaseState, Wikidata, fsk_from_item,
    fsk_from_label, release_matches, release_status, settled,
};
use tivio::tmdb::Tmdb;
use tivio::tmdb_discover::{Kind, TmdbError};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const UA: &str = "Tivio (+https://github.com/Arrgh106/Tivio)";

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
    state
}

/// The German rating as an FSK number (a German server, as before
/// migration 39), with its source.
async fn fsk_with_source(
    state: &AppState,
    kind: Kind,
    stremio_id: &str,
    tmdb: u64,
) -> Option<(u8, RatingSource)> {
    let (rating, source) = title_facts::rating(state, kind, stremio_id, tmdb, "DE").await?;
    Some((rating.parse().expect("a German rating is a number"), source))
}

/// [`fsk_with_source`] without the source.
async fn fsk(state: &AppState, kind: Kind, stremio_id: &str, tmdb: u64) -> Option<u8> {
    fsk_with_source(state, kind, stremio_id, tmdb)
        .await
        .map(|(fsk, _)| fsk)
}

/// A TMDB id no other test uses, its facts and ratings cleared.
async fn fresh_id(state: &AppState) -> u64 {
    let id = 900_000_000 + u64::from(rand::random::<u32>() % 99_000_000);
    for kind in [Kind::Movie, Kind::Series] {
        title_facts::forget(&state.db, kind, id).await.unwrap();
        title_facts::clear_rating(&state.db, kind, id)
            .await
            .unwrap();
    }
    id
}

/// An IMDb id no other test uses.
fn fresh_imdb() -> String {
    format!("tt{}", 800_000_000 + rand::random::<u32>() % 99_000_000)
}

fn movie_body(de: Value) -> Value {
    json!({
        "id": 1,
        "vote_average": 7.4,
        "vote_count": 1234,
        "genres": [{"id": 28, "name": "Action"}, {"id": 878, "name": "SF"}],
        "original_language": "EN",
        "poster_path": "/p.jpg",
        "release_date": "1999-03-31",
        "release_dates": {"results": [
            {"iso_3166_1": "DE", "release_dates": de},
            {"iso_3166_1": "US", "release_dates": [
                {"certification": "R", "release_date": "1999-03-31T00:00:00.000Z", "type": 3},
                {"certification": "", "release_date": "1999-09-21T00:00:00.000Z", "type": 5}
            ]},
            {"iso_3166_1": "xx1", "release_dates": [
                {"release_date": "1999-01-01T00:00:00.000Z", "type": 3}
            ]}
        ]}
    })
}

async fn mount_movie(server: &MockServer, id: u64, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .and(query_param("append_to_response", "release_dates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

/// An answer with the rating items `(Q-id, label)`.
fn wikidata_answer(ratings: &[(&str, &str)]) -> ResponseTemplate {
    let bindings: Vec<Value> = ratings
        .iter()
        .map(|(q, l)| {
            json!({
                "rating": {"type": "uri", "value": format!("http://www.wikidata.org/entity/{q}")},
                "ratingLabel": {"type": "literal", "xml:lang": "de", "value": l}
            })
        })
        .collect();
    ResponseTemplate::new(200).set_body_json(json!({
        "head": {"vars": ["rating", "ratingLabel"]},
        "results": {"bindings": bindings}
    }))
}

/// Makes the stored TMDB part `days` old.
async fn age(state: &AppState, kind: Kind, id: u64, days: i32) {
    sqlx::query(
        "UPDATE tivio.title_facts SET fetched_at = now() - make_interval(days => $3)
          WHERE kind = $1 AND tmdb = $2",
    )
    .bind(kind.as_stremio())
    .bind(i64::try_from(id).unwrap())
    .bind(days)
    .execute(&state.db)
    .await
    .unwrap();
}

/// Mounts TMDB's external ids of a movie.
async fn mount_imdb(server: &MockServer, id: u64, imdb: Option<&str>) {
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}/external_ids")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"imdb_id": imdb})))
        .mount(server)
        .await;
}

async fn stored_facts(state: &AppState, kind: Kind, id: u64) -> Option<Value> {
    sqlx::query_scalar("SELECT facts FROM tivio.title_facts WHERE kind = $1 AND tmdb = $2")
        .bind(kind.as_stremio())
        .bind(i64::try_from(id).unwrap())
        .fetch_optional(&state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn movie_facts_are_read_and_stored() {
    let Some(db) = common::db_url("movie_facts_are_read_and_stored") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .and(query_param("append_to_response", "release_dates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(movie_body(json!([
            {"certification": "16", "release_date": "1999-06-17T00:00:00.000Z", "type": 3},
            {"certification": "FSK 12", "release_date": "2010-01-01T00:00:00.000Z", "type": 4},
            {"certification": null, "release_date": null, "type": 5},
            {"certification": "", "release_date": "1999-11-30T00:00:00.000Z", "type": 9}
        ]))))
        .expect(1)
        .mount(&tmdb)
        .await;

    let facts = title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(facts.fsk_de, Some(16), "the highest German rating");
    let certifications = facts.certifications.clone().unwrap();
    assert_eq!(
        certifications["DE"],
        ["16", "FSK 12"],
        "every rating as given"
    );
    assert_eq!(certifications["US"], ["R"], "empty ones left out");
    assert_eq!(certifications.len(), 2);
    assert_eq!(facts.rating, Some(7.4));
    assert_eq!(facts.votes, 1234);
    assert_eq!(facts.genres, vec![28, 878]);
    assert_eq!(facts.original_language.as_deref(), Some("en"));
    assert!(facts.poster);
    assert_eq!(facts.year, Some(1999));
    assert_eq!(
        facts.release.get("DE").unwrap(),
        &vec![
            Release {
                kind: 3,
                date: "1999-06-17".into()
            },
            Release {
                kind: 4,
                date: "2010-01-01".into()
            },
        ]
    );
    assert_eq!(facts.release.get("US").unwrap().len(), 2);
    assert_eq!(facts.release.len(), 2, "invalid country codes are dropped");

    // Stored: the second call does not ask TMDB.
    assert_eq!(
        title_facts::facts(&s, Kind::Movie, id).await.unwrap(),
        facts
    );
    assert!(stored_facts(&s, Kind::Movie, id).await.unwrap()["tmdb"].is_object());
}

#[tokio::test]
async fn series_facts_use_content_ratings() {
    let Some(db) = common::db_url("series_facts_use_content_ratings") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{id}")))
        .and(query_param("append_to_response", "content_ratings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "vote_average": 8.9, "vote_count": 10, "genres": null,
            "original_language": "de", "poster_path": null,
            "first_air_date": "2008-01-20",
            "content_ratings": {"results": [
                {"iso_3166_1": "US", "rating": "TV-MA"},
                {"iso_3166_1": "DE", "rating": "16"}
            ]}
        })))
        .expect(1)
        .mount(&tmdb)
        .await;
    let facts = title_facts::facts(&s, Kind::Series, id).await.unwrap();
    assert_eq!(facts.fsk_de, Some(16));
    let certifications = facts.certifications.clone().unwrap();
    assert_eq!(certifications["US"], ["TV-MA"]);
    assert_eq!(certifications["DE"], ["16"]);
    assert_eq!(facts.year, Some(2008));
    assert!(!facts.poster);
    assert!(facts.genres.is_empty());
    assert!(facts.release.is_empty());
}

#[tokio::test]
async fn old_facts_are_asked_again_and_kept_while_tmdb_fails() {
    let Some(db) = common::db_url("old_facts_are_asked_again_and_kept_while_tmdb_fails") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    let first = title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    sqlx::query(
        "UPDATE tivio.title_facts SET fetched_at = now() - interval '31 days'
          WHERE kind = 'movie' AND tmdb = $1",
    )
    .bind(i64::try_from(id).unwrap())
    .execute(&s.db)
    .await
    .unwrap();
    tmdb.reset().await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&tmdb)
        .await;
    assert_eq!(
        title_facts::facts(&s, Kind::Movie, id).await.unwrap(),
        first,
        "TMDB failing: the old facts"
    );
}

#[tokio::test]
async fn unknown_title_is_not_found() {
    let Some(db) = common::db_url("unknown_title_is_not_found") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{id}")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&tmdb)
        .await;
    assert_eq!(
        title_facts::facts(&s, Kind::Movie, id).await,
        Err(TmdbError::NotFound)
    );
    assert!(stored_facts(&s, Kind::Movie, id).await.is_none());
}

#[tokio::test]
async fn rating_order_manual_then_tmdb_then_wikidata() {
    let Some(db) = common::db_url("rating_order_manual_then_tmdb_then_wikidata") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb();
    let tmdb_id = format!("tmdb:{id}");
    mount_movie(
        &tmdb,
        id,
        movie_body(json!([
            {"certification": "12", "release_date": "1999-06-17T00:00:00.000Z", "type": 3}
        ])),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[("Q20644797", "FSK 16")]))
        .expect(0)
        .mount(&wiki)
        .await;

    assert_eq!(
        fsk_with_source(&s, Kind::Movie, &imdb, id).await,
        Some((12, RatingSource::Tmdb))
    );
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        id,
        &ManualRating::new("DE", "6"),
        "root",
    )
    .await
    .unwrap();
    // One rating per title, whichever id the apps use.
    for stremio_id in [&imdb, &tmdb_id] {
        assert_eq!(
            fsk_with_source(&s, Kind::Movie, stremio_id, id).await,
            Some((6, RatingSource::Manual)),
            "Root's rating wins at once ({stremio_id})"
        );
    }
    // The same TMDB id of the other kind is another title.
    assert_eq!(
        title_facts::manual_rating(&s.db, Kind::Series, id)
            .await
            .unwrap(),
        None
    );
    // A rating set for another country does not count.
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        id,
        &ManualRating::new("US", "R"),
        "root",
    )
    .await
    .unwrap();
    assert_eq!(
        fsk_with_source(&s, Kind::Movie, &imdb, id).await,
        Some((12, RatingSource::Tmdb))
    );
    assert!(
        title_facts::clear_rating(&s.db, Kind::Movie, id)
            .await
            .unwrap()
    );
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, Some(12));
}

#[tokio::test]
async fn invalid_manual_ratings_are_refused() {
    let Some(db) = common::db_url("invalid_manual_ratings_are_refused") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    for (id, country, certification, by) in [
        (123, "DE", "7", "root"),
        (123, "DE", "PG-13", "root"),
        (123, "us", "PG-13", "root"),
        (123, "US", " R", "root"),
        (123, "US", "", "root"),
        (0, "DE", "12", "root"),
        (123, "DE", "12", "  "),
        (1_000_000_000_000, "DE", "12", "root"),
    ] {
        let rating = ManualRating::new(country, certification);
        assert!(matches!(
            title_facts::set_rating(&s.db, Kind::Movie, id, &rating, by).await,
            Err(title_facts::RatingError::Invalid)
        ));
    }
}

#[tokio::test]
async fn settled_facts_last_30_days_unsettled_3() {
    let Some(db) = common::db_url("settled_facts_last_30_days_unsettled_3") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let rated = fresh_id(&s).await;
    let unrated = fresh_id(&s).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{rated}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(movie_body(json!([
            {"certification": "12", "release_date": "1999-06-17T00:00:00.000Z", "type": 3}
        ]))))
        .expect(1)
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{unrated}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(movie_body(json!([]))))
        .expect(2)
        .mount(&tmdb)
        .await;
    for id in [rated, unrated] {
        title_facts::facts(&s, Kind::Movie, id).await.unwrap();
        age(&s, Kind::Movie, id, 4).await;
        title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    }
}

#[test]
fn settled_outside_germany_ignores_placeholders() {
    let with_certs = |certs: &[&str]| Facts {
        certifications: Some(
            [(
                "US".to_owned(),
                certs.iter().map(|c| (*c).to_owned()).collect(),
            )]
            .into(),
        ),
        ..with(&[("US", 3, "2000-01-01"), ("US", 5, "2000-06-01")])
    };
    let no = ["E".to_owned()];
    assert!(settled(
        Kind::Movie,
        &with_certs(&["PG"]),
        None,
        TODAY,
        "US",
        &[]
    ));
    assert!(!settled(
        Kind::Movie,
        &with_certs(&["NR"]),
        None,
        TODAY,
        "US",
        &[]
    ));
    assert!(!settled(
        Kind::Movie,
        &with_certs(&["Unrated", ""]),
        None,
        TODAY,
        "US",
        &[]
    ));
    assert!(!settled(
        Kind::Movie,
        &with_certs(&["E"]),
        None,
        TODAY,
        "US",
        &no
    ));
    assert!(settled(
        Kind::Movie,
        &with_certs(&["NR", "R"]),
        None,
        TODAY,
        "US",
        &no
    ));
}

#[test]
fn settled_needs_a_rating_and_an_old_release() {
    let old = with(&[("DE", 3, "2000-01-01"), ("DE", 5, "2000-06-01")]);
    let rated = Facts {
        fsk_de: Some(12),
        ..old.clone()
    };
    assert!(settled(Kind::Movie, &rated, None, TODAY, "DE", &[]));
    assert!(
        settled(Kind::Movie, &old, Some(16), TODAY, "DE", &[]),
        "Wikidata's rating"
    );
    assert!(
        !settled(Kind::Movie, &old, None, TODAY, "DE", &[]),
        "no rating"
    );
    let recent = Facts {
        fsk_de: Some(12),
        ..with(&[("DE", 3, "2026-05-01"), ("DE", 4, "2026-10-01")])
    };
    assert!(
        !settled(Kind::Movie, &recent, None, TODAY, "DE", &[]),
        "released lately"
    );
    let cinema = Facts {
        fsk_de: Some(12),
        ..with(&[("DE", 3, "2026-11-01")])
    };
    assert!(
        !settled(Kind::Movie, &cinema, None, TODAY, "DE", &[]),
        "not released"
    );
    let series = Facts {
        fsk_de: Some(12),
        ..Facts::default()
    };
    assert!(settled(Kind::Series, &series, None, TODAY, "DE", &[]));
    assert!(!settled(
        Kind::Series,
        &Facts::default(),
        None,
        TODAY,
        "DE",
        &[]
    ));
}

#[tokio::test]
async fn wikidata_hit_is_used_and_stored() {
    let Some(db) = common::db_url("wikidata_hit_is_used_and_stored") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb();
    // No German rating at TMDB.
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .and(query_param("format", "json"))
        .and(header("user-agent", UA))
        .respond_with(wikidata_answer(&[
            ("Q20644796", "FSK 12"),
            ("Q20644797", "FSK 16"),
        ]))
        .expect(1)
        .mount(&wiki)
        .await;

    assert_eq!(
        fsk_with_source(&s, Kind::Movie, &imdb, id).await,
        Some((16, RatingSource::Wikidata)),
        "several ratings: the highest"
    );
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["fsk"], json!(16));
    assert_eq!(stored["wikidata"]["imdb"], json!(imdb));
    assert!(stored["tmdb"].is_object(), "the TMDB part stays");
    // Stored: not asked again.
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, Some(16));

    // The query names the IMDb id and P1981.
    let requests = wiki.received_requests().await.unwrap();
    let query: String = requests[0]
        .url
        .query_pairs()
        .find(|(k, _)| k == "query")
        .unwrap()
        .1
        .into_owned();
    assert!(query.contains(&format!("wdt:P345 \"{imdb}\"")), "{query}");
    assert!(query.contains("wdt:P1981"), "{query}");

    // A new TMDB fetch keeps Wikidata's answer.
    age(&s, Kind::Movie, id, 31).await;
    title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["fsk"], json!(16));

    // Forgotten: asked again.
    title_facts::forget(&s.db, Kind::Movie, id).await.unwrap();
    assert!(stored_facts(&s, Kind::Movie, id).await.is_none());
}

#[tokio::test]
async fn wikidata_unknown_rating_among_others_is_none() {
    let Some(db) = common::db_url("wikidata_unknown_rating_among_others_is_none") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[
            ("Q20644796", "FSK 12"),
            ("Q4711", "Infoprogramm"),
        ]))
        .expect(1)
        .mount(&wiki)
        .await;
    assert_eq!(fsk(&s, Kind::Movie, &fresh_imdb(), id).await, None);
}

#[tokio::test]
async fn wikidata_miss_is_stored_and_asked_again_after_3_days() {
    let Some(db) = common::db_url("wikidata_miss_is_stored_and_asked_again_after_3_days") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb();
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[]))
        .expect(2)
        .mount(&wiki)
        .await;
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, None);
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["fsk"], Value::Null);
    assert_eq!(stored["wikidata"]["imdb"], json!(imdb));
    // Confirmed: not asked again.
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, None);
    // Four days later: asked again.
    sqlx::query(
        "UPDATE tivio.title_facts
            SET facts = jsonb_set(facts, '{wikidata,checked_at}',
                                  to_jsonb((facts->'wikidata'->>'checked_at')::bigint - 4 * 86400))
          WHERE kind = 'movie' AND tmdb = $1",
    )
    .bind(i64::try_from(id).unwrap())
    .execute(&s.db)
    .await
    .unwrap();
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, None);
}

#[tokio::test]
async fn wikidata_error_is_none_and_not_stored() {
    let Some(db) = common::db_url("wikidata_error_is_none_and_not_stored") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb();
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&wiki)
        .await;
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, None);
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert!(stored.get("wikidata").is_none(), "{stored}");
    assert!(s.wikidata.pause_left() > Duration::from_secs(55));
    // Paused after the failure: not asked again at once.
    assert_eq!(fsk(&s, Kind::Movie, &imdb, id).await, None);
}

#[tokio::test]
async fn wikidata_retry_after_is_honoured_at_least_60_s() {
    for (status, retry_after, least, most) in [(429, "600", 590, 600), (503, "5", 55, 60)] {
        let wiki = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .respond_with(ResponseTemplate::new(status).insert_header("retry-after", retry_after))
            .expect(1)
            .mount(&wiki)
            .await;
        let w = Wikidata::new(
            format!("{}/sparql", wiki.uri()).parse().unwrap(),
            NetPolicy::AllowPrivate,
        );
        assert!(w.fsk("tt0133093").await.is_err());
        let left = w.pause_left();
        assert!(
            left > Duration::from_secs(least) && left <= Duration::from_secs(most),
            "{status}: {left:?}"
        );
        assert!(w.fsk("tt0133093").await.is_err(), "paused");
    }
}

#[tokio::test]
async fn wikidata_queue_wait_is_capped_without_pause() {
    let wiki = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[("Q20644795", "FSK 6")]).set_delay(Duration::from_secs(3)))
        .mount(&wiki)
        .await;
    let w = Arc::new(Wikidata::new(
        format!("{}/sparql", wiki.uri()).parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let first = tokio::spawn({
        let w = Arc::clone(&w);
        async move { w.fsk("tt0133093").await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = Instant::now();
    assert!(w.fsk("tt0234215").await.is_err(), "queue too long");
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(1900) && waited < Duration::from_millis(2800),
        "{waited:?}"
    );
    assert_eq!(w.pause_left(), Duration::ZERO, "no pause for a long queue");
    assert_eq!(first.await.unwrap(), Ok(Some(6)));
}

#[tokio::test]
async fn wikidata_unreadable_answer_is_an_error() {
    let Some(db) = common::db_url("wikidata_unreadable_answer_is_an_error") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    // TMDB does not know the series: Wikidata is asked.
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{id}")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"head": {}})))
        .expect(1)
        .mount(&wiki)
        .await;
    assert_eq!(fsk(&s, Kind::Series, &fresh_imdb(), id).await, None);
    assert!(stored_facts(&s, Kind::Series, id).await.is_none());
}

#[tokio::test]
async fn tmdb_ids_are_resolved_for_wikidata() {
    let Some(db) = common::db_url("tmdb_ids_are_resolved_for_wikidata") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb();
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    mount_imdb(&tmdb, id, Some(&imdb)).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[("Q20644795", "FSK 6")]))
        .expect(1)
        .mount(&wiki)
        .await;
    assert_eq!(
        fsk(&s, Kind::Movie, &format!("tmdb:{id}"), id).await,
        Some(6)
    );
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["imdb"], json!(imdb));
}

#[tokio::test]
async fn no_wikidata_without_imdb_id_or_when_tmdb_fails() {
    let Some(db) = common::db_url("no_wikidata_without_imdb_id_or_when_tmdb_fails") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let failing = fresh_id(&s).await;
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    mount_imdb(&tmdb, id, None).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{failing}")))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[("Q20644795", "FSK 6")]))
        .expect(0)
        .mount(&wiki)
        .await;
    let tmdb_id = format!("tmdb:{id}");
    assert_eq!(fsk(&s, Kind::Movie, &tmdb_id, id).await, None);
    assert_eq!(fsk(&s, Kind::Movie, &fresh_imdb(), failing).await, None);
    // Root's rating counts without any other source.
    title_facts::set_rating(
        &s.db,
        Kind::Movie,
        id,
        &ManualRating::new("DE", "0"),
        "root",
    )
    .await
    .unwrap();
    assert_eq!(fsk(&s, Kind::Movie, &tmdb_id, id).await, Some(0));
    title_facts::clear_rating(&s.db, Kind::Movie, id)
        .await
        .unwrap();
}

#[test]
fn wikidata_items_and_labels() {
    for (item, want) in [
        ("http://www.wikidata.org/entity/Q20644794", Some(0)),
        ("http://www.wikidata.org/entity/Q20644795", Some(6)),
        ("http://www.wikidata.org/entity/Q20644796", Some(12)),
        ("http://www.wikidata.org/entity/Q20644797", Some(16)),
        ("http://www.wikidata.org/entity/Q20644798", Some(18)),
        ("Q20644796", Some(12)),
        ("http://www.wikidata.org/entity/Q4711", None),
    ] {
        assert_eq!(fsk_from_item(item), want, "{item}");
    }
    for (label, want) in [
        ("FSK 0", Some(0)),
        ("FSK 6", Some(6)),
        ("FSK 12", Some(12)),
        ("FSK ab 16", Some(16)),
        ("Freigegeben ab 18 Jahren", Some(18)),
        ("FSK 12 (ab 6 in Begleitung)", Some(12)),
        ("ab 6, später ab 16", Some(16)),
        ("keine Jugendfreigabe", Some(18)),
        ("ohne Altersbeschränkung", Some(0)),
        ("FSK 14", None),
        ("Infoprogramm", None),
        ("Q12345", None),
        ("", None),
    ] {
        assert_eq!(fsk_from_label(label), want, "{label}");
    }
}

/// A release: country, type, date.
type Dated<'a> = (&'a str, u8, &'a str);

fn with(dates: &[Dated]) -> Facts {
    let mut facts = Facts::default();
    for (country, kind, date) in dates {
        facts
            .release
            .entry((*country).to_owned())
            .or_default()
            .push(Release {
                kind: *kind,
                date: (*date).to_owned(),
            });
    }
    facts
}

const TODAY: Date = date(2026, 12, 7);

#[test]
fn release_status_matrix() {
    let cases: [(&[Dated], ReleaseState); 14] = [
        (&[("DE", 1, "2026-01-01")], ReleaseState::Upcoming),
        (&[("DE", 3, "2027-01-01")], ReleaseState::Upcoming),
        (&[("DE", 4, "2027-01-01")], ReleaseState::Upcoming),
        (&[("DE", 2, "2026-12-07")], ReleaseState::Cinema),
        (&[("DE", 3, "2026-11-01")], ReleaseState::Cinema),
        (
            &[("DE", 3, "2026-11-01"), ("DE", 4, "2027-02-01")],
            ReleaseState::Cinema,
        ),
        (&[("DE", 4, "2026-12-01")], ReleaseState::Released),
        (&[("DE", 5, "2020-01-01")], ReleaseState::Released),
        (
            &[("DE", 3, "2026-01-01"), ("DE", 6, "2026-06-01")],
            ReleaseState::Released,
        ),
        // Cinema run ended (CINEMA_RUN_DAYS = 365) without any other date.
        (&[("DE", 3, "2025-12-07")], ReleaseState::Released),
        (&[("DE", 3, "2025-12-08")], ReleaseState::Cinema),
        // A re-release still to come does not reopen an ended run.
        (
            &[("DE", 3, "2020-01-01"), ("DE", 3, "2027-03-01")],
            ReleaseState::Released,
        ),
        // Nor prolong a running one: the last start on or before today.
        (
            &[("DE", 3, "2026-11-01"), ("DE", 3, "2027-03-01")],
            ReleaseState::Cinema,
        ),
        // The last cinema start counts (a wide start after a limited one).
        (
            &[("DE", 2, "2025-01-01"), ("DE", 3, "2026-06-01")],
            ReleaseState::Cinema,
        ),
    ];
    for (dates, want) in cases {
        assert_eq!(release_status(&with(dates), TODAY, "DE"), want, "{dates:?}");
    }
}

#[test]
fn release_status_without_dates_by_year() {
    for (year, want) in [
        (None, ReleaseState::Upcoming),
        (Some(1975), ReleaseState::Released),
        (Some(2024), ReleaseState::Released),
        (Some(2025), ReleaseState::Upcoming),
        (Some(2027), ReleaseState::Upcoming),
    ] {
        let facts = Facts {
            year,
            ..Facts::default()
        };
        assert_eq!(release_status(&facts, TODAY, "DE"), want, "{year:?}");
    }
    // Premieres alone are no dates.
    let premiere = Facts {
        year: Some(1975),
        ..with(&[("DE", 1, "1975-01-01")])
    };
    assert_eq!(
        release_status(&premiere, TODAY, "DE"),
        ReleaseState::Released
    );
}

#[test]
fn release_status_country_fallback_per_kind() {
    // Germany only in the cinema, the US out on disc: the US's disc date.
    let split = with(&[("DE", 3, "2026-11-20"), ("US", 4, "2026-10-01")]);
    assert_eq!(release_status(&split, TODAY, "DE"), ReleaseState::Released);
    // A German digital date decides over an earlier American one.
    let later_de = with(&[("DE", 4, "2027-01-01"), ("US", 4, "2026-01-01")]);
    assert_eq!(
        release_status(&later_de, TODAY, "DE"),
        ReleaseState::Upcoming
    );
    // A German premiere only does not count: the US decides.
    let premiere = with(&[("DE", 1, "2026-01-01"), ("US", 4, "2026-10-01")]);
    assert_eq!(
        release_status(&premiere, TODAY, "DE"),
        ReleaseState::Released
    );
    // No German cinema dates: the American ones.
    let us = with(&[("US", 3, "2026-12-01"), ("FR", 3, "2025-01-01")]);
    assert_eq!(release_status(&us, TODAY, "DE"), ReleaseState::Cinema);
    // Neither: every country together.
    let any = with(&[("FR", 3, "2026-01-01"), ("GB", 4, "2026-12-01")]);
    assert_eq!(release_status(&any, TODAY, "DE"), ReleaseState::Released);
    let later = with(&[("FR", 3, "2026-01-01"), ("GB", 4, "2027-01-01")]);
    assert_eq!(release_status(&later, TODAY, "DE"), ReleaseState::Cinema);
}

/// The server's country decides first (here Austria), then the USA, then any
/// country; Germany's dates no longer count first.
#[test]
fn release_status_follows_the_server_country() {
    // Austria out digitally, Germany in the cinema with a digital date
    // still to come: released in AT, cinema in DE.
    let at_first = with(&[
        ("AT", 4, "2026-11-01"),
        ("DE", 3, "2026-11-20"),
        ("DE", 4, "2027-02-01"),
    ]);
    assert_eq!(
        release_status(&at_first, TODAY, "AT"),
        ReleaseState::Released
    );
    assert_eq!(release_status(&at_first, TODAY, "DE"), ReleaseState::Cinema);
    // No Austrian dates: the American ones, not the German ones.
    let us = with(&[("DE", 4, "2026-11-01"), ("US", 4, "2027-01-01")]);
    assert_eq!(release_status(&us, TODAY, "AT"), ReleaseState::Upcoming);
    assert_eq!(release_status(&us, TODAY, "DE"), ReleaseState::Released);
    // Neither: every country together.
    let any = with(&[("DE", 3, "2026-11-01"), ("FR", 3, "2026-10-01")]);
    assert_eq!(release_status(&any, TODAY, "AT"), ReleaseState::Cinema);
    // The USA as the server's country: its dates, then any.
    let us_only = with(&[
        ("US", 3, "2026-11-01"),
        ("US", 4, "2027-03-01"),
        ("DE", 4, "2026-10-01"),
    ]);
    assert_eq!(release_status(&us_only, TODAY, "US"), ReleaseState::Cinema);
    assert_eq!(
        release_status(&us_only, TODAY, "DE"),
        ReleaseState::Released
    );
}

#[test]
fn release_filter_matches_state() {
    use ReleaseState::{Cinema, Released, Upcoming};
    for (filter, want) in [
        (ReleaseStatus::Any, [true, true, true]),
        (ReleaseStatus::Released, [true, false, false]),
        (ReleaseStatus::ReleasedOrCinema, [true, true, false]),
        (ReleaseStatus::CinemaOnly, [false, true, false]),
    ] {
        let got = [Released, Cinema, Upcoming].map(|s| release_matches(filter, s));
        assert_eq!(got, want, "{filter:?}");
    }
}
