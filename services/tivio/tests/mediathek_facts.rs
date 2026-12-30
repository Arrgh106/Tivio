//! TMDB and TVDB facts for the Mediathek matching (`tivio::mediathek::facts`)
//! against wiremock servers. The facts are cached process-wide, so every test
//! uses its own ids.

use std::sync::Arc;

use serde_json::{Value, json};
use tivio::mediathek::facts::{EpisodeRequest, episode_facts, movie_facts, tmdb_same_title_movies};
use tivio::net::NetPolicy;
use tivio::tmdb::{ScopedTmdb, Tmdb};
use tivio::tvdb::{Credentials, Tvdb};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tmdb(server: &MockServer, key: Option<&str>) -> ScopedTmdb {
    Arc::new(Tmdb::with_base_url(
        None,
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ))
    .scoped(key.map(str::to_owned))
}

fn tvdb(server: &MockServer) -> Tvdb {
    Tvdb::new(server.uri().parse().unwrap(), NetPolicy::AllowPrivate)
}

fn creds() -> Credentials {
    Credentials {
        apikey: "key".into(),
        pin: None,
    }
}

async fn get_json(server: &MockServer, p: &str, lang: Option<&str>, body: Value) {
    let mut m = Mock::given(method("GET")).and(path(p));
    if let Some(lang) = lang {
        m = m.and(query_param("language", lang));
    }
    m.respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

#[tokio::test]
async fn movie_facts_of_8_mile() {
    let server = MockServer::start().await;
    get_json(
        &server,
        "/3/movie/65",
        Some("de-DE"),
        json!({"id": 65, "title": "8 Mile", "original_title": "8 Mile",
               "release_date": "2002-11-08", "runtime": 110}),
    )
    .await;
    let facts = movie_facts(&tmdb(&server, Some("k")), 65, "de-DE")
        .await
        .unwrap();
    assert_eq!(facts.titles, vec!["8 Mile"]);
    assert_eq!(facts.year, Some(2002));
    assert_eq!(facts.runtime_min, Some(110));
}

#[tokio::test]
async fn movie_facts_keep_german_and_original_title() {
    let server = MockServer::start().await;
    get_json(
        &server,
        "/3/movie/603",
        Some("de-DE"),
        json!({"title": "Matrix", "original_title": "The Matrix", "release_date": "1999-03-30"}),
    )
    .await;
    let facts = movie_facts(&tmdb(&server, Some("k")), 603, "de-DE")
        .await
        .unwrap();
    assert_eq!(facts.titles, vec!["Matrix", "The Matrix"]);
    assert_eq!(facts.runtime_min, None);
}

#[tokio::test]
async fn movie_facts_without_key_is_none() {
    let server = MockServer::start().await;
    assert!(
        movie_facts(&tmdb(&server, None), 66, "de-DE")
            .await
            .is_none()
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn same_title_movies_counts_exact_normalized_titles() {
    let server = MockServer::start().await;
    get_json(
        &server,
        "/3/search/movie",
        Some("de-DE"),
        json!({"results": [
            {"title": "Das Boot", "original_title": "Das Boot"},
            {"title": "Das Boot!", "original_title": "Das Boot"},
            {"title": "Das Boot 2", "original_title": "Das Boot 2"},
            {"title": "Das Boot", "original_title": "Das Boot"}
        ]}),
    )
    .await;
    let n = tmdb_same_title_movies(&tmdb(&server, Some("k")), "Das Boot", "de-DE").await;
    assert_eq!(n, Some(3));
}

async fn tmdb_series_server(id: u64) -> MockServer {
    let server = MockServer::start().await;
    get_json(
        &server,
        &format!("/3/tv/{id}"),
        Some("de-DE"),
        json!({"name": "Beispielserie", "original_name": "Example Show", "first_air_date": "2010-05-01"}),
    )
    .await;
    get_json(
        &server,
        &format!("/3/tv/{id}/season/5"),
        Some("de-DE"),
        json!({"episodes": [{"episode_number": 7, "name": "Der Test", "air_date": "2023-04-02", "runtime": 88}]}),
    )
    .await;
    get_json(
        &server,
        &format!("/3/tv/{id}/season/5"),
        Some("en-US"),
        json!({"episodes": [{"episode_number": 7, "name": "The Test"}]}),
    )
    .await;
    server
}

async fn tvdb_server(series: u64) -> MockServer {
    tvdb_server_aired(series, "2023-04-02").await
}

/// [`tvdb_server`] with the wanted episode aired on `aired`.
async fn tvdb_server_aired(series: u64, aired: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t"}})))
        .mount(&server)
        .await;
    for (lang, name) in [("deu", "Der Test"), ("eng", "A Different Test")] {
        get_json(
            &server,
            &format!("/series/{series}/episodes/default/{lang}"),
            None,
            json!({"data": {"episodes": [
                {"id": 900, "seasonNumber": 1, "number": 1, "name": "Falsch", "aired": "1999-01-01"},
                {"id": 901, "seasonNumber": 2, "number": 3, "name": name, "aired": aired, "runtime": 89}
            ]}, "links": {"next": null}}),
        )
        .await;
    }
    server
}

fn date(y: i16, m: i8, d: i8) -> jiff::civil::Date {
    jiff::civil::date(y, m, d)
}

fn request(tmdb_series: Option<u64>, tvdb_series: Option<u64>) -> EpisodeRequest {
    EpisodeRequest {
        tmdb_series,
        tmdb_numbers: Some((5, 7)),
        tvdb_series,
        tvdb_episode: None,
        tvdb_aired_numbers: Some((2, 3)),
        lang: "de-DE".into(),
    }
}

#[tokio::test]
async fn episode_facts_from_tmdb_only() {
    let server = tmdb_series_server(1001).await;
    let facts = episode_facts(&tmdb(&server, Some("k")), None, &request(Some(1001), None))
        .await
        .unwrap();
    assert_eq!(facts.series_titles, vec!["Beispielserie", "Example Show"]);
    assert_eq!(facts.episode_titles, vec!["Der Test", "The Test"]);
    // The episode's own air year, not the series' first one (2010).
    assert_eq!(facts.years, vec![2023]);
    // Confirmations from TMDB's own episode: its runtime, date and numbers.
    assert_eq!(facts.runtime_min, vec![88]);
    assert_eq!(facts.first_aired, vec![date(2023, 4, 2)]);
    assert_eq!(facts.numbers, vec![(5, 7)]);
}

#[tokio::test]
async fn episode_facts_from_tvdb_only_by_aired_numbers_and_by_id() {
    let tvdb_srv = tvdb_server(2002).await;
    let tmdb_srv = MockServer::start().await;
    let client = tvdb(&tvdb_srv);
    let c = creds();
    let mut req = request(None, Some(2002));
    let facts = episode_facts(&tmdb(&tmdb_srv, None), Some((&client, &c)), &req)
        .await
        .unwrap();
    assert_eq!(facts.episode_titles, vec!["Der Test", "A Different Test"]);
    assert!(facts.series_titles.is_empty());
    assert_eq!(facts.years, vec![2023]);
    assert_eq!(facts.runtime_min, vec![89]);
    assert_eq!(facts.first_aired, vec![date(2023, 4, 2)]);
    assert_eq!(facts.numbers, vec![(2, 3)]);
    assert!(tmdb_srv.received_requests().await.unwrap().is_empty());

    // By id, the aired numbers (which would find "Falsch") are not used.
    req.tvdb_episode = Some(901);
    req.tvdb_aired_numbers = Some((1, 1));
    let facts = episode_facts(&tmdb(&tmdb_srv, None), Some((&client, &c)), &req)
        .await
        .unwrap();
    assert_eq!(facts.episode_titles, vec!["Der Test", "A Different Test"]);
}

#[tokio::test]
async fn episode_facts_from_both_are_united_without_duplicates() {
    let tmdb_srv = tmdb_series_server(3003).await;
    let tvdb_srv = tvdb_server(3004).await;
    let client = tvdb(&tvdb_srv);
    let c = creds();
    let facts = episode_facts(
        &tmdb(&tmdb_srv, Some("k")),
        Some((&client, &c)),
        &request(Some(3003), Some(3004)),
    )
    .await
    .unwrap();
    assert_eq!(
        facts.episode_titles,
        vec!["Der Test", "The Test", "A Different Test"]
    );
    // Both aired in 2023: one year.
    assert_eq!(facts.years, vec![2023]);
    // Each service's own numbers, runtimes and dates, without duplicates.
    assert_eq!(facts.runtime_min, vec![88, 89]);
    assert_eq!(facts.first_aired, vec![date(2023, 4, 2)]);
    assert_eq!(facts.numbers, vec![(5, 7), (2, 3)]);
}

#[tokio::test]
async fn episode_air_years_that_disagree_are_both_kept() {
    let tmdb_srv = tmdb_series_server(6006).await;
    let tvdb_srv = tvdb_server_aired(6007, "2019-10-01").await;
    let client = tvdb(&tvdb_srv);
    let c = creds();
    let facts = episode_facts(
        &tmdb(&tmdb_srv, Some("k")),
        Some((&client, &c)),
        &request(Some(6006), Some(6007)),
    )
    .await
    .unwrap();
    assert_eq!(facts.years, vec![2023, 2019]);
}

#[tokio::test]
async fn series_year_alone_gives_no_year() {
    let server = MockServer::start().await;
    get_json(
        &server,
        "/3/tv/7007",
        Some("de-DE"),
        json!({"name": "Alte Serie", "first_air_date": "1970-11-29"}),
    )
    .await;
    for lang in ["de-DE", "en-US"] {
        get_json(
            &server,
            "/3/tv/7007/season/5",
            Some(lang),
            json!({"episodes": [{"episode_number": 7, "name": "Ohne Datum"}]}),
        )
        .await;
    }
    let facts = episode_facts(&tmdb(&server, Some("k")), None, &request(Some(7007), None))
        .await
        .unwrap();
    assert!(facts.years.is_empty(), "{:?}", facts.years);
}

#[tokio::test]
async fn tvdb_numbers_never_reach_tmdb() {
    let tmdb_srv = tmdb_series_server(4004).await;
    // TVDB's (2, 3) must never be asked of TMDB.
    Mock::given(method("GET"))
        .and(path("/3/tv/4004/season/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": []})))
        .expect(0)
        .mount(&tmdb_srv)
        .await;
    let tvdb_srv = tvdb_server(4005).await;
    let client = tvdb(&tvdb_srv);
    let c = creds();
    let facts = episode_facts(
        &tmdb(&tmdb_srv, Some("k")),
        Some((&client, &c)),
        &request(Some(4004), Some(4005)),
    )
    .await
    .unwrap();
    assert_eq!(
        facts.episode_titles,
        vec!["Der Test", "The Test", "A Different Test"]
    );
    tmdb_srv.verify().await;
}

#[tokio::test]
async fn failure_under_one_key_does_not_leak_to_another() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/movie/5005"))
        .and(query_param("api_key", "bad"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/5005"))
        .and(query_param("api_key", "good"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"title": "Film"})))
        .mount(&server)
        .await;
    assert!(
        movie_facts(&tmdb(&server, Some("bad")), 5005, "de-DE")
            .await
            .is_none()
    );
    let facts = movie_facts(&tmdb(&server, Some("good")), 5005, "de-DE").await;
    assert_eq!(facts.unwrap().titles, vec!["Film"]);
}

/// A TVDB server whose series `series` lists, in German and English, the
/// wanted episode 901 (S02E03) named `name` and the other `others`.
async fn tvdb_server_named(series: u64, name: &str, others: &[&str]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t"}})))
        .mount(&server)
        .await;
    let mut episodes = vec![json!({
        "id": 901, "seasonNumber": 2, "number": 3, "name": name,
        "aired": "2025-10-12", "runtime": 90
    })];
    for (i, other) in others.iter().enumerate() {
        episodes.push(json!({
            "id": 1000 + i, "seasonNumber": 1, "number": i + 1, "name": other,
            "aired": "1990-03-04"
        }));
    }
    for lang in ["deu", "eng"] {
        get_json(
            &server,
            &format!("/series/{series}/episodes/default/{lang}"),
            None,
            json!({"data": {"episodes": episodes}, "links": {"next": null}}),
        )
        .await;
    }
    server
}

#[tokio::test]
async fn tvdb_names_no_other_episode_carries_are_unique() {
    let tmdb_srv = MockServer::start().await;
    let c = creds();
    let name = "Winkler & Schnabel - 19 - Siebenschläfer";
    // Only other names: unique.
    let srv = tvdb_server_named(8001, name, &["Team - 1 - Anders", "Sieben"]).await;
    let client = tvdb(&srv);
    let facts = episode_facts(
        &tmdb(&tmdb_srv, None),
        Some((&client, &c)),
        &request(None, Some(8001)),
    )
    .await
    .unwrap();
    assert_eq!(
        facts.unique_names,
        vec!["winkler schnabel 19 siebenschlafer", "siebenschlafer"]
    );
    // Another episode of the same core name (an old Tatort "Siebenschläfer"):
    // not unique.
    let srv = tvdb_server_named(8002, name, &["Team - 210 - Siebenschläfer"]).await;
    let client = tvdb(&srv);
    let facts = episode_facts(
        &tmdb(&tmdb_srv, None),
        Some((&client, &c)),
        &request(None, Some(8002)),
    )
    .await
    .unwrap();
    assert!(facts.unique_names.is_empty(), "{:?}", facts.unique_names);
    let srv = tvdb_server_named(8003, name, &["Siebenschläfer"]).await;
    let client = tvdb(&srv);
    let facts = episode_facts(
        &tmdb(&tmdb_srv, None),
        Some((&client, &c)),
        &request(None, Some(8003)),
    )
    .await
    .unwrap();
    assert!(facts.unique_names.is_empty(), "{:?}", facts.unique_names);
}

#[tokio::test]
async fn names_are_not_unique_without_tvdb() {
    let server = tmdb_series_server(8004).await;
    let facts = episode_facts(&tmdb(&server, Some("k")), None, &request(Some(8004), None))
        .await
        .unwrap();
    assert!(facts.unique_names.is_empty());
}
