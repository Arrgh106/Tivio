//! TMDB and TVDB facts for the Mediathek matching (`tivio::mediathek::facts`)
//! against wiremock servers. The facts are cached process-wide, so every test
//! uses its own ids.

use std::sync::Arc;

use serde_json::{Value, json};
use tivio::geo::GeoScope;
use tivio::mediathek::facts::{EpisodeRequest, episode_facts, movie_facts, tmdb_same_title_movies};
use tivio::mediathek::filmliste::{Entry, Variant};
use tivio::mediathek::index::MediathekIndex;
use tivio::mediathek::matcher::match_episode_explained;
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

/// A TVDB server whose series `series` lists `deu` and `eng` (every page the
/// same, with a next page announced when `endless`).
async fn tvdb_server_lists(series: u64, deu: Value, eng: Value, endless: bool) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t"}})))
        .mount(&server)
        .await;
    let next = endless.then_some("more");
    for (lang, episodes) in [("deu", deu), ("eng", eng)] {
        get_json(
            &server,
            &format!("/series/{series}/episodes/default/{lang}"),
            None,
            json!({"data": {"episodes": episodes}, "links": {"next": next}}),
        )
        .await;
    }
    server
}

/// The wanted episode 901 (S02E03) named `name`, and `others` other
/// episodes, each named `other` and its number.
fn listed(name: Option<&str>, others: usize, other: Option<&str>) -> Value {
    let mut episodes = vec![json!({
        "id": 901, "seasonNumber": 2, "number": 3, "name": name,
        "aired": "2025-10-12", "runtime": 90, "overview": "o"
    })];
    for i in 0..others {
        episodes.push(json!({
            "id": 1000 + i, "seasonNumber": 1, "number": i + 1,
            "name": other.map(|o| format!("{o} {i}")), "aired": "2026-11-01", "overview": "o"
        }));
    }
    Value::Array(episodes)
}

async fn facts_of(srv: &MockServer, series: u64) -> tivio::mediathek::facts::EpisodeFacts {
    let tmdb_srv = MockServer::start().await;
    let client = tvdb(srv);
    let c = creds();
    episode_facts(
        &tmdb(&tmdb_srv, None),
        Some((&client, &c)),
        &request(None, Some(series)),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_complete_list_gives_unique_names_and_its_last_date() {
    let name = Some("Siebenschläfer");
    let srv = tvdb_server_lists(
        8101,
        listed(name, 30, Some("Anders")),
        listed(name, 30, Some("Other")),
        false,
    )
    .await;
    let facts = facts_of(&srv, 8101).await;
    assert_eq!(facts.unique_names, vec!["siebenschlafer"]);
    assert!(facts.ambiguous_names.is_empty());
    assert_eq!(facts.list_aired_until, Some(jiff::civil::date(2026, 11, 1)));
}

#[tokio::test]
async fn a_truncated_list_claims_no_unique_name() {
    let name = Some("Siebenschläfer");
    let srv = tvdb_server_lists(
        8102,
        listed(name, 3, Some("Anders")),
        listed(name, 3, Some("Other")),
        true,
    )
    .await;
    let facts = facts_of(&srv, 8102).await;
    assert_eq!(facts.episode_titles, vec!["Siebenschläfer"]);
    assert!(facts.unique_names.is_empty(), "{:?}", facts.unique_names);
}

#[tokio::test]
async fn a_name_only_from_the_english_list_claims_no_uniqueness() {
    // TVDB has no German name: the German list takes the English one.
    let srv = tvdb_server_lists(
        8103,
        listed(None, 30, Some("Anders")),
        listed(Some("Seven Sleepers"), 30, Some("Other")),
        false,
    )
    .await;
    let facts = facts_of(&srv, 8103).await;
    assert_eq!(facts.episode_titles, vec!["Seven Sleepers"]);
    // The German list does not know the name: no claim at all, not even
    // from the English list.
    assert!(facts.unique_names.is_empty(), "{:?}", facts.unique_names);
}

#[tokio::test]
async fn an_english_list_missing_names_adds_no_claim_of_its_own() {
    let srv = tvdb_server_lists(
        8106,
        listed(Some("Siebenschläfer"), 30, Some("Anders")),
        listed(Some("Seven Sleepers"), 30, None),
        false,
    )
    .await;
    let facts = facts_of(&srv, 8106).await;
    assert_eq!(facts.unique_names, vec!["siebenschlafer"]);
}

#[tokio::test]
async fn a_list_missing_many_names_claims_no_uniqueness() {
    // 30 episodes, none of them named in any language.
    let name = Some("Siebenschläfer");
    let srv = tvdb_server_lists(8104, listed(name, 30, None), listed(name, 30, None), false).await;
    let facts = facts_of(&srv, 8104).await;
    assert_eq!(facts.episode_titles, vec!["Siebenschläfer"]);
    assert!(facts.unique_names.is_empty(), "{:?}", facts.unique_names);
    // A few unnamed ones (1 of 30, about 3 %) are tolerated.
    let mut deu = listed(name, 29, Some("Anders"));
    deu.as_array_mut()
        .unwrap()
        .push(json!({"id": 1999, "seasonNumber": 9, "number": 9, "aired": "2026-11-01"}));
    let mut eng = listed(name, 29, Some("Other"));
    eng.as_array_mut()
        .unwrap()
        .push(json!({"id": 1999, "seasonNumber": 9, "number": 9, "aired": "2026-11-01"}));
    let srv = tvdb_server_lists(8105, deu, eng, false).await;
    let facts = facts_of(&srv, 8105).await;
    assert_eq!(facts.unique_names, vec!["siebenschlafer"]);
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
    assert!(facts.ambiguous_names.is_empty());
    assert_eq!(facts.list_aired_until, Some(date(2025, 10, 12)));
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
    assert_eq!(facts.ambiguous_names, vec!["siebenschlafer"]);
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
    assert_eq!(facts.ambiguous_names, vec!["siebenschlafer"]);
}

#[tokio::test]
async fn names_are_not_unique_without_tvdb() {
    let server = tmdb_series_server(8004).await;
    let facts = episode_facts(&tmdb(&server, Some("k")), None, &request(Some(8004), None))
        .await
        .unwrap();
    assert!(facts.unique_names.is_empty());
}

/// A TVDB server for Tatort-like series `series`: seasons by year, the wanted
/// episode 901 (S2025E24, `aired`) and a neighbour a week before it.
async fn tvdb_server_by_year(series: u64, aired: &str, status: Option<&str>) -> MockServer {
    let episodes = json!([
        {"id": 900, "seasonNumber": 2025, "number": 23, "name": "Vorher", "aired": "2025-10-05", "overview": "o"},
        {"id": 901, "seasonNumber": 2025, "number": 24, "name": "Winkler & Schnabel - 19 - Siebenschläfer",
         "aired": aired, "runtime": 90, "overview": "o"}
    ]);
    let server = tvdb_server_lists(series, episodes.clone(), episodes, false).await;
    if let Some(status) = status {
        get_json(
            &server,
            &format!("/series/{series}/extended"),
            None,
            json!({"data": {"id": series, "name": "Tatort", "status": {"id": 2, "name": status}}}),
        )
        .await;
    }
    server
}

/// A TMDB series `id` whose seasons 55 and 56 started in 2024 and 2025, with
/// season 56 holding `episodes` (number, air date, name).
async fn tmdb_by_year_server(id: u64, episodes: &[(u32, &str, &str)]) -> MockServer {
    let server = MockServer::start().await;
    get_json(
        &server,
        &format!("/3/tv/{id}"),
        Some("de-DE"),
        json!({"name": "Tatort", "first_air_date": "1970-11-29", "seasons": [
            {"season_number": 0, "air_date": "2025-03-01"},
            {"season_number": 55, "air_date": "2024-01-01"},
            {"season_number": 56, "air_date": "2025-01-01"}
        ]}),
    )
    .await;
    let list: Vec<Value> = episodes
        .iter()
        .map(
            |(n, d, name)| json!({"episode_number": n, "air_date": d, "name": name, "runtime": 89}),
        )
        .collect();
    for lang in ["de-DE", "en-US"] {
        get_json(
            &server,
            &format!("/3/tv/{id}/season/56"),
            Some(lang),
            json!({"episodes": list}),
        )
        .await;
    }
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{id}/season/55")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": []})))
        .expect(0)
        .mount(&server)
        .await;
    server
}

/// A Mediathek request whose numbers are not TMDB's: TVDB's aired ones only.
fn by_tvdb(tmdb_series: u64, tvdb_series: u64) -> EpisodeRequest {
    EpisodeRequest {
        tmdb_series: Some(tmdb_series),
        tmdb_numbers: None,
        tvdb_series: Some(tvdb_series),
        tvdb_episode: None,
        tvdb_aired_numbers: Some((2025, 24)),
        lang: "de-DE".into(),
    }
}

async fn facts_by_date(
    tmdb_srv: &MockServer,
    tvdb_srv: &MockServer,
    req: &EpisodeRequest,
) -> tivio::mediathek::facts::EpisodeFacts {
    let client = tvdb(tvdb_srv);
    let c = creds();
    episode_facts(&tmdb(tmdb_srv, Some("k")), Some((&client, &c)), req)
        .await
        .unwrap()
}

#[tokio::test]
async fn tmdb_numbers_by_the_tvdb_air_date_when_tvdb_counts_seasons_by_year() {
    let tmdb_srv = tmdb_by_year_server(
        9001,
        &[
            (23, "2025-10-05", "Vorher"),
            (24, "2025-10-12", "Siebenschläfer"),
        ],
    )
    .await;
    let tvdb_srv = tvdb_server_by_year(9002, "2025-10-12", None).await;
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &by_tvdb(9001, 9002)).await;
    // TVDB's `Team - Nr - Titel` and TMDB's `Titel` agree: TMDB's facts stay.
    assert_eq!(facts.numbers, vec![(56, 24), (2025, 24)]);
    assert_eq!(
        facts.episode_titles,
        vec!["Siebenschläfer", "Winkler & Schnabel - 19 - Siebenschläfer"]
    );
    assert_eq!(facts.runtime_min, vec![89, 90]);
    // Only the season of that year was read.
    tmdb_srv.verify().await;
}

#[tokio::test]
async fn tmdb_numbers_by_date_need_one_episode_that_day() {
    let tmdb_srv = tmdb_by_year_server(
        9003,
        &[(24, "2025-10-12", "Eins"), (25, "2025-10-12", "Zwei")],
    )
    .await;
    let tvdb_srv = tvdb_server_by_year(9004, "2025-10-12", None).await;
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &by_tvdb(9003, 9004)).await;
    assert_eq!(facts.numbers, vec![(2025, 24)]);
    assert_eq!(
        facts.episode_titles,
        vec!["Winkler & Schnabel - 19 - Siebenschläfer"]
    );
    // Nothing that day: nothing either.
    let tmdb_srv = tmdb_by_year_server(9005, &[(24, "2025-10-20", "Später")]).await;
    let tvdb_srv = tvdb_server_by_year(9006, "2025-10-12", None).await;
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &by_tvdb(9005, 9006)).await;
    assert_eq!(facts.numbers, vec![(2025, 24)]);
}

#[tokio::test]
async fn tmdb_numbers_by_date_try_the_previous_year_in_early_january() {
    // Aired on New Year's Day 2026, TMDB keeps it in its 2025 season.
    let tmdb_srv = tmdb_by_year_server(9007, &[(30, "2026-01-01", "Siebenschläfer")]).await;
    let tvdb_srv = tvdb_server_by_year(9008, "2026-01-01", None).await;
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &by_tvdb(9007, 9008)).await;
    assert_eq!(facts.numbers, vec![(56, 30), (2025, 24)]);
}

#[tokio::test]
async fn tmdb_numbers_by_date_only_without_tmdb_numbers() {
    // Genuine TMDB numbers are used as they are, the date is not asked.
    let tmdb_srv = tmdb_by_year_server(9009, &[(24, "2025-10-12", "Siebenschläfer")]).await;
    let tvdb_srv = tvdb_server_by_year(9010, "2025-10-12", None).await;
    let mut req = by_tvdb(9009, 9010);
    req.tmdb_numbers = Some((56, 24));
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &req).await;
    assert_eq!(facts.numbers, vec![(56, 24), (2025, 24)]);
}

#[tokio::test]
async fn an_ended_series_is_marked() {
    let tmdb_srv = MockServer::start().await;
    let tvdb_srv = tvdb_server_by_year(9011, "2025-10-12", Some("Ended")).await;
    let facts = facts_of(&tvdb_srv, 9011).await;
    assert!(facts.series_ended);
    let tvdb_srv = tvdb_server_by_year(9012, "2025-10-12", Some("Continuing")).await;
    let facts = facts_of(&tvdb_srv, 9012).await;
    assert!(!facts.series_ended);
    drop(tmdb_srv);
}

#[tokio::test]
async fn tmdb_numbers_by_date_need_one_season_with_the_episode() {
    // Two TMDB seasons of 2025 each hold an episode of that day.
    let server = MockServer::start().await;
    get_json(
        &server,
        "/3/tv/9013",
        Some("de-DE"),
        json!({"name": "Tatort", "seasons": [
            {"season_number": 56, "air_date": "2025-01-01"},
            {"season_number": 57, "air_date": "2025-09-01"}
        ]}),
    )
    .await;
    for (s, n) in [(56, 24), (57, 3)] {
        for lang in ["de-DE", "en-US"] {
            get_json(
                &server,
                &format!("/3/tv/9013/season/{s}"),
                Some(lang),
                json!({"episodes": [{"episode_number": n, "air_date": "2025-10-12", "name": "X"}]}),
            )
            .await;
        }
    }
    let tvdb_srv = tvdb_server_by_year(9014, "2025-10-12", None).await;
    let facts = facts_by_date(&server, &tvdb_srv, &by_tvdb(9013, 9014)).await;
    assert_eq!(facts.numbers, vec![(2025, 24)]);
}

/// Rosenheim-Cops season 26 (one episode a week) as TVDB lists it: E01-E04,
/// 29 September to 20 October 2026.
const ROSENHEIM_26: [(u32, &str, &str); 4] = [
    (1, "2026-09-29", "Tod im Tiny House"),
    (2, "2026-10-06", "Ufos und Umzugspläne"),
    (3, "2026-10-13", "Mord und andere Ordnungswidrigkeiten"),
    (4, "2026-10-20", "Der letzte Ton"),
];

async fn rosenheim_tvdb(series: u64) -> MockServer {
    let episodes: Vec<Value> = ROSENHEIM_26
        .iter()
        .map(|(n, d, name)| {
            json!({"id": 12_011_372 + u64::from(*n), "seasonNumber": 26, "number": n,
                   "name": name, "aired": d, "runtime": 45, "overview": "o"})
        })
        .collect();
    let server = tvdb_server_lists(series, json!(episodes), json!(episodes), false).await;
    get_json(
        &server,
        &format!("/series/{series}/extended"),
        None,
        json!({"data": {"id": series, "name": "Die Rosenheim-Cops", "status": {"id": 1, "name": "Continuing"}}}),
    )
    .await;
    server
}

/// TMDB's season 26 of the Rosenheim-Cops with each episode dated a week
/// late: on TVDB's day of E03 TMDB has its E02.
async fn rosenheim_tmdb_a_week_late(id: u64) -> MockServer {
    let server = MockServer::start().await;
    get_json(
        &server,
        &format!("/3/tv/{id}"),
        Some("de-DE"),
        json!({"name": "Die Rosenheim-Cops", "first_air_date": "2002-01-08", "seasons": [
            {"season_number": 26, "air_date": "2026-10-06"}
        ]}),
    )
    .await;
    let list: Vec<Value> = ROSENHEIM_26
        .iter()
        .map(|(n, d, name)| {
            let late = d.parse::<jiff::civil::Date>().unwrap() + jiff::Span::new().days(7);
            json!({"episode_number": n, "air_date": late.to_string(), "name": name, "runtime": 44})
        })
        .collect();
    for lang in ["de-DE", "en-US"] {
        get_json(
            &server,
            &format!("/3/tv/{id}/season/26"),
            Some(lang),
            json!({"episodes": list}),
        )
        .await;
    }
    server
}

/// A ZDF entry of the Rosenheim-Cops.
fn zdf(title: &str, aired: jiff::civil::Date, variant: Variant, url: &str) -> Entry {
    let key = tivio::mediathek::normalize::key;
    Entry {
        channel: "ZDF".into(),
        topic: "Die Rosenheim-Cops".into(),
        title: title.into(),
        key_title: key(title),
        key_topic: key("Die Rosenheim-Cops"),
        key_episode: key(&tivio::mediathek::normalize::strip_suffixes(title)),
        year: Some(aired.year().unsigned_abs()),
        aired: Some(aired),
        duration_secs: 2599,
        geo: GeoScope::Unrestricted,
        variant,
        url: url.into(),
        url_hd: None,
        url_low: None,
        subtitle: None,
    }
}

/// TMDB's episode of TVDB's day carries another episode's name (TMDB dates a
/// week off): all of TMDB's facts of it are left out, so the entries of
/// S26E03 are found (not "mehrdeutig" between E02 and E03). The same for
/// genuine TMDB numbers that name another episode.
#[tokio::test]
async fn a_tmdb_episode_that_contradicts_tvdb_is_left_out() {
    let tmdb_srv = rosenheim_tmdb_a_week_late(9601).await;
    let tvdb_srv = rosenheim_tvdb(9602).await;
    let req = EpisodeRequest {
        tmdb_series: Some(9601),
        tmdb_numbers: None,
        tvdb_series: Some(9602),
        tvdb_episode: None,
        tvdb_aired_numbers: Some((26, 3)),
        lang: "de-DE".into(),
    };
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &req).await;
    assert_eq!(
        facts.episode_titles,
        vec!["Mord und andere Ordnungswidrigkeiten"]
    );
    assert_eq!(facts.numbers, vec![(26, 3)]);
    assert_eq!(facts.runtime_min, vec![45]);
    assert_eq!(facts.first_aired, vec![date(2026, 10, 13)]);
    assert_eq!(facts.years, vec![2026]);
    // The series' names stay.
    assert!(
        facts
            .series_titles
            .contains(&"Die Rosenheim-Cops".to_owned())
    );

    let mut entries = Vec::new();
    for (n, d, name) in ROSENHEIM_26.iter().skip(1) {
        let aired: jiff::civil::Date = d.parse().unwrap();
        let title = format!("{name} (S26/E0{n})");
        entries.push(zdf(
            &format!("{title} (Audiodeskription)"),
            aired,
            Variant::AudioDescription,
            &format!("e{n}-ad"),
        ));
        entries.push(zdf(&title, aired, Variant::Normal, &format!("e{n}")));
    }
    let idx = MediathekIndex::new(entries);
    let (found, why) = match_episode_explained(&idx, &facts);
    let urls: Vec<&str> = found.iter().map(|e| e.url.as_str()).collect();
    assert_eq!(urls, ["e3", "e3-ad"], "{why:?}");

    // Genuine TMDB numbers that name another episode: left out as well.
    let mut req = req;
    req.tmdb_numbers = Some((26, 2));
    let facts = facts_by_date(&tmdb_srv, &tvdb_srv, &req).await;
    assert_eq!(
        facts.episode_titles,
        vec!["Mord und andere Ordnungswidrigkeiten"]
    );
    assert_eq!(facts.numbers, vec![(26, 3)]);
    assert_eq!(facts.runtime_min, vec![45]);
}
