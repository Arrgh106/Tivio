//! Title facts and age ratings (`tivio::title_facts`): TMDB details and
//! Wikidata against wiremock, the order of the rating sources, what is
//! stored, and the release status by country.

mod common;

use std::sync::Arc;

use jiff::civil::{Date, date};
use serde_json::{Value, json};
use tivio::AppState;
use tivio::home_source::ReleaseStatus;
use tivio::net::NetPolicy;
use tivio::title_facts::{
    self, Facts, FskSource, Release, ReleaseState, Wikidata, fsk_from_label, release_matches,
    release_status,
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

/// A TMDB id no other test uses, its row cleared.
async fn fresh_id(state: &AppState) -> u64 {
    let id = 900_000_000 + u64::from(rand::random::<u32>() % 99_000_000);
    for kind in [Kind::Movie, Kind::Series] {
        title_facts::forget(&state.db, kind, id).await.unwrap();
    }
    id
}

/// An IMDb id no other test uses, without a rating.
async fn fresh_imdb(state: &AppState, kind: Kind) -> String {
    let id = format!("tt{}", 800_000_000 + rand::random::<u32>() % 99_000_000);
    title_facts::clear_rating(&state.db, kind, &id)
        .await
        .unwrap();
    id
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

fn wikidata_answer(labels: &[&str]) -> ResponseTemplate {
    let bindings: Vec<Value> = labels
        .iter()
        .map(|l| json!({"ratingLabel": {"type": "literal", "xml:lang": "de", "value": l}}))
        .collect();
    ResponseTemplate::new(200).set_body_json(json!({
        "head": {"vars": ["ratingLabel"]},
        "results": {"bindings": bindings}
    }))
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
    let imdb = fresh_imdb(&s, Kind::Movie).await;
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
        .respond_with(wikidata_answer(&["FSK 16"]))
        .expect(0)
        .mount(&wiki)
        .await;

    assert_eq!(
        title_facts::fsk_with_source(&s, Kind::Movie, &imdb, id).await,
        Some((12, FskSource::Tmdb))
    );
    title_facts::set_rating(&s.db, Kind::Movie, &imdb, 6, "root")
        .await
        .unwrap();
    assert_eq!(
        title_facts::fsk_with_source(&s, Kind::Movie, &imdb, id).await,
        Some((6, FskSource::Manual)),
        "Root's rating wins at once"
    );
    // A rating of the same id for the other kind does not count.
    assert_eq!(
        title_facts::manual_rating(&s.db, Kind::Series, &imdb)
            .await
            .unwrap(),
        None
    );
    assert!(
        title_facts::clear_rating(&s.db, Kind::Movie, &imdb)
            .await
            .unwrap()
    );
    assert_eq!(title_facts::fsk(&s, Kind::Movie, &imdb, id).await, Some(12));
}

#[tokio::test]
async fn invalid_manual_ratings_are_refused() {
    let Some(db) = common::db_url("invalid_manual_ratings_are_refused") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    for (id, fsk, by) in [
        ("tt123", 7, "root"),
        ("nm123", 12, "root"),
        ("tt123", 12, "  "),
        ("tmdb:", 12, "root"),
    ] {
        assert!(matches!(
            title_facts::set_rating(&s.db, Kind::Movie, id, fsk, by).await,
            Err(title_facts::RatingError::Invalid)
        ));
    }
}

#[tokio::test]
async fn wikidata_hit_is_used_and_stored() {
    let Some(db) = common::db_url("wikidata_hit_is_used_and_stored") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb(&s, Kind::Movie).await;
    // No German rating at TMDB.
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .and(query_param("format", "json"))
        .and(header("user-agent", UA))
        .respond_with(wikidata_answer(&["FSK 12", "FSK 16", "Infoprogramm"]))
        .expect(1)
        .mount(&wiki)
        .await;

    assert_eq!(
        title_facts::fsk_with_source(&s, Kind::Movie, &imdb, id).await,
        Some((16, FskSource::Wikidata)),
        "several ratings: the highest"
    );
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["fsk"], json!(16));
    assert_eq!(stored["wikidata"]["imdb"], json!(imdb));
    assert!(stored["tmdb"].is_object(), "the TMDB part stays");
    // Stored: not asked again.
    assert_eq!(title_facts::fsk(&s, Kind::Movie, &imdb, id).await, Some(16));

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
    sqlx::query(
        "UPDATE tivio.title_facts SET fetched_at = now() - interval '31 days'
          WHERE kind = 'movie' AND tmdb = $1",
    )
    .bind(i64::try_from(id).unwrap())
    .execute(&s.db)
    .await
    .unwrap();
    title_facts::facts(&s, Kind::Movie, id).await.unwrap();
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["fsk"], json!(16));

    // Forgotten: asked again.
    title_facts::forget(&s.db, Kind::Movie, id).await.unwrap();
    assert!(stored_facts(&s, Kind::Movie, id).await.is_none());
}

#[tokio::test]
async fn wikidata_miss_is_stored_as_none() {
    let Some(db) = common::db_url("wikidata_miss_is_stored_as_none") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb(&s, Kind::Movie).await;
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&[]))
        .expect(1)
        .mount(&wiki)
        .await;
    assert_eq!(title_facts::fsk(&s, Kind::Movie, &imdb, id).await, None);
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert_eq!(stored["wikidata"]["fsk"], Value::Null);
    assert_eq!(stored["wikidata"]["imdb"], json!(imdb));
    // Confirmed: not asked again.
    assert_eq!(title_facts::fsk(&s, Kind::Movie, &imdb, id).await, None);
}

#[tokio::test]
async fn wikidata_error_is_none_and_not_stored() {
    let Some(db) = common::db_url("wikidata_error_is_none_and_not_stored") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb(&s, Kind::Movie).await;
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&wiki)
        .await;
    assert_eq!(title_facts::fsk(&s, Kind::Movie, &imdb, id).await, None);
    let stored = stored_facts(&s, Kind::Movie, id).await.unwrap();
    assert!(stored.get("wikidata").is_none(), "{stored}");
    // Paused after the failure: not asked again at once.
    assert_eq!(title_facts::fsk(&s, Kind::Movie, &imdb, id).await, None);
}

#[tokio::test]
async fn wikidata_unreadable_answer_is_an_error() {
    let Some(db) = common::db_url("wikidata_unreadable_answer_is_an_error") else {
        return;
    };
    let (tmdb, wiki) = (MockServer::start().await, MockServer::start().await);
    let s = state(&db, &tmdb, &wiki).await;
    let id = fresh_id(&s).await;
    let imdb = fresh_imdb(&s, Kind::Series).await;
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
    assert_eq!(title_facts::fsk(&s, Kind::Series, &imdb, id).await, None);
    assert!(stored_facts(&s, Kind::Series, id).await.is_none());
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
    let imdb = fresh_imdb(&s, Kind::Movie).await;
    mount_movie(&tmdb, id, movie_body(json!([]))).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/movie/{failing}")))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/sparql"))
        .respond_with(wikidata_answer(&["FSK 6"]))
        .expect(0)
        .mount(&wiki)
        .await;
    assert_eq!(
        title_facts::fsk(&s, Kind::Movie, &format!("tmdb:{id}"), id).await,
        None
    );
    assert_eq!(
        title_facts::fsk(&s, Kind::Movie, &imdb, failing).await,
        None
    );
    // Root's rating of a `tmdb:` id counts.
    let tmdb_id = format!("tmdb:{id}");
    title_facts::set_rating(&s.db, Kind::Movie, &tmdb_id, 0, "root")
        .await
        .unwrap();
    assert_eq!(
        title_facts::fsk(&s, Kind::Movie, &tmdb_id, id).await,
        Some(0)
    );
    title_facts::clear_rating(&s.db, Kind::Movie, &tmdb_id)
        .await
        .unwrap();
}

#[test]
fn wikidata_labels() {
    for (label, want) in [
        ("FSK 0", Some(0)),
        ("FSK 6", Some(6)),
        ("FSK 12", Some(12)),
        ("FSK ab 16", Some(16)),
        ("Freigegeben ab 18 Jahren", Some(18)),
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
    let cases: [(&[Dated], ReleaseState); 9] = [
        (&[], ReleaseState::Upcoming),
        (&[("DE", 1, "2026-01-01")], ReleaseState::Upcoming),
        (&[("DE", 3, "2027-01-01")], ReleaseState::Upcoming),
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
    ];
    for (dates, want) in cases {
        assert_eq!(release_status(&with(dates), TODAY), want, "{dates:?}");
    }
}

#[test]
fn release_status_country_fallback() {
    // German dates decide, even when the US is further.
    let de = with(&[("DE", 3, "2026-11-20"), ("US", 4, "2026-10-01")]);
    assert_eq!(release_status(&de, TODAY), ReleaseState::Cinema);
    // A German premiere only does not count: the US decides.
    let premiere = with(&[("DE", 1, "2026-01-01"), ("US", 4, "2026-10-01")]);
    assert_eq!(release_status(&premiere, TODAY), ReleaseState::Released);
    // No German dates: the US.
    let us = with(&[("US", 3, "2026-12-01"), ("FR", 4, "2026-01-01")]);
    assert_eq!(release_status(&us, TODAY), ReleaseState::Cinema);
    // Neither: the earliest of any country.
    let any = with(&[("FR", 3, "2026-01-01"), ("GB", 4, "2026-12-01")]);
    assert_eq!(release_status(&any, TODAY), ReleaseState::Released);
    let later = with(&[("FR", 3, "2026-01-01"), ("GB", 4, "2027-01-01")]);
    assert_eq!(release_status(&later, TODAY), ReleaseState::Cinema);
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
