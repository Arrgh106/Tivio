use std::time::Duration;

use serde_json::{Value, json};
use tivio::db::requests::RequestService;
use tivio::requests::arr::{Arr, ArrError, QueueItem, RequestResult, ServiceKind, profile_tag};
use tivio::requests::radarr::{self, Movie};
use tivio::requests::sonarr;
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "geheim-schluessel-123";
const TAG: &str = "tivio-1234abcd-p2";

fn arr(kind: ServiceKind, uri: &str) -> Arr {
    Arr::new(kind, uri.parse().unwrap(), KEY.into())
}

fn radarr_svc(uri: &str) -> RequestService {
    RequestService {
        kind: ServiceKind::Radarr,
        url: uri.into(),
        api_key: KEY.into(),
        quality_profile_id: Some(4),
        quality_profile_name: Some("1080p".into()),
        root_folder_path: Some("/movies".into()),
        minimum_availability: Some("released".into()),
    }
}

fn sonarr_svc(uri: &str) -> RequestService {
    RequestService {
        kind: ServiceKind::Sonarr,
        url: uri.into(),
        api_key: KEY.into(),
        quality_profile_id: Some(6),
        quality_profile_name: Some("HD".into()),
        root_folder_path: Some("/tv".into()),
        minimum_availability: None,
    }
}

fn get(p: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/api/v3/{p}")))
        .and(header("X-Api-Key", KEY))
}

fn write(m: &str, p: &str) -> wiremock::MockBuilder {
    Mock::given(method(m))
        .and(path(format!("/api/v3/{p}")))
        .and(header("X-Api-Key", KEY))
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// `GET /tag` → none, `POST /tag` → id 7.
async fn mount_new_tag(server: &MockServer) {
    get("tag").respond_with(ok(json!([]))).mount(server).await;
    write("POST", "tag")
        .and(body_partial_json(json!({"label": TAG})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":7,"label":TAG})))
        .expect(1)
        .mount(server)
        .await;
}

#[test]
fn profile_tag_format() {
    let user = uuid::Uuid::parse_str("1234abcd-0000-4000-8000-000000000000").unwrap();
    assert_eq!(profile_tag(user, 2), "tivio-1234abcd-p2");
}

#[test]
fn queue_progress() {
    let item = |v: Value| serde_json::from_value::<QueueItem>(v).unwrap();
    let q = item(json!({"size":1000.0,"sizeleft":550.0,"timeleft":"00:10:00",
        "estimatedCompletionTime":"2027-01-01T10:00:00Z","trackedDownloadState":"downloading"}));
    assert_eq!(q.progress(), 45);
    assert!(!q.importing());
    let q = item(json!({"size":0,"sizeleft":0}));
    assert_eq!(q.progress(), 0);
    assert!(!q.importing(), "nothing known yet is not importing");
    // Download client still unpacking: "downloading", but nothing left.
    let q = item(json!({"size":1000.0,"sizeleft":0.0,"trackedDownloadState":"downloading"}));
    assert!(q.importing());
    let q = item(json!({"size":1000.0,"sizeleft":0.0,"trackedDownloadState":"importBlocked"}));
    assert!(!q.importing(), "a stuck import is not shown as importing");
    let q = item(json!({"size":10,"sizeleft":0,"trackedDownloadState":"importPending"}));
    assert_eq!(q.progress(), 100);
    assert!(q.importing());
    let q = item(
        json!({"size":10,"sizeleft":0,"trackedDownloadState":"importing",
        "episodeId":5,"seasonNumber":2}),
    );
    assert!(q.importing());
    assert_eq!(q.season_number, Some(2));
}

#[tokio::test]
async fn radarr_adds_new_movie() {
    let server = MockServer::start().await;
    get("movie")
        .and(query_param("tmdbId", "603"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    get("movie/lookup/tmdb")
        .and(query_param("tmdbId", "603"))
        .respond_with(ok(
            json!({"title":"The Matrix","tmdbId":603,"year":1999,"tags":[]}),
        ))
        .mount(&server)
        .await;
    write("POST", "movie")
        .and(body_partial_json(json!({
            "title":"The Matrix","tmdbId":603,
            "qualityProfileId":4,"rootFolderPath":"/movies","minimumAvailability":"released",
            "monitored":true,"tags":[7],
            "addOptions":{"monitor":"movieOnly","searchForMovie":true}
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":11})))
        .expect(1)
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Radarr, &server.uri());
    let r = radarr::request_movie(&a, &radarr_svc(&server.uri()), 603, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);
}

#[tokio::test]
async fn radarr_exists_race_counts_as_success() {
    let server = MockServer::start().await;
    get("movie")
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    get("movie/lookup/tmdb")
        .respond_with(ok(json!({"title":"The Matrix","tmdbId":603})))
        .mount(&server)
        .await;
    write("POST", "movie")
        .respond_with(ResponseTemplate::new(400).set_body_json(json!(
            [{"propertyName":"TmdbId","errorCode":"MovieExistsValidator"}]
        )))
        .expect(1)
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Radarr, &server.uri());
    let r = radarr::request_movie(&a, &radarr_svc(&server.uri()), 603, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyDownloading);
}

fn movie_json(has_file: bool, monitored: bool, is_available: bool) -> Value {
    json!([{"id":11,"title":"The Matrix","tmdbId":603,"hasFile":has_file,"monitored":monitored,
        "isAvailable":is_available,"minimumAvailability":"released","qualityProfileId":1,
        "path":"/other/The Matrix","tags":[3]}])
}

#[tokio::test]
async fn radarr_with_file_changes_nothing() {
    let server = MockServer::start().await;
    get("movie")
        .respond_with(ok(movie_json(true, false, true)))
        .mount(&server)
        .await;
    for (m, p) in [
        ("PUT", "movie/editor"),
        ("POST", "movie"),
        ("POST", "command"),
        ("POST", "tag"),
    ] {
        write(m, p)
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
    }
    let a = arr(ServiceKind::Radarr, &server.uri());
    let r = radarr::request_movie(&a, &radarr_svc(&server.uri()), 603, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyAvailable);
}

async fn existing_unmonitored(is_available: bool) {
    let server = MockServer::start().await;
    get("movie")
        .and(query_param("tmdbId", "603"))
        .respond_with(ok(movie_json(false, false, is_available)))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    write("PUT", "movie/editor")
        .and(body_partial_json(
            json!({"movieIds":[11],"monitored":true,"tags":[7],"applyTags":"add"}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(&server)
        .await;
    write("POST", "command")
        .and(body_partial_json(
            json!({"name":"MoviesSearch","movieIds":[11]}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":1})))
        .expect(u64::from(is_available))
        .mount(&server)
        .await;
    write("POST", "movie")
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    get("queue/details")
        .and(query_param("movieId", "11"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Radarr, &server.uri());
    let r = radarr::request_movie(&a, &radarr_svc(&server.uri()), 603, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);
}

#[tokio::test]
async fn radarr_existing_unmonitored_is_monitored_and_tag_added() {
    existing_unmonitored(false).await;
    existing_unmonitored(true).await;
}

#[tokio::test]
async fn radarr_existing_with_queue_is_already_downloading() {
    let server = MockServer::start().await;
    get("movie")
        .respond_with(ok(movie_json(false, true, true)))
        .mount(&server)
        .await;
    get("tag")
        .respond_with(ok(json!([{"id":7,"label":TAG}])))
        .mount(&server)
        .await;
    write("POST", "tag")
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    write("PUT", "movie/editor")
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(&server)
        .await;
    write("POST", "command")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":1})))
        .mount(&server)
        .await;
    get("queue/details")
        .respond_with(ok(json!([{"size":100,"sizeleft":50}])))
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Radarr, &server.uri());
    let r = radarr::request_movie(&a, &radarr_svc(&server.uri()), 603, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyDownloading);
}

#[test]
fn radarr_release_date() {
    let movie = |min: &str| -> Movie {
        serde_json::from_value(json!({"id":1,"title":"X","hasFile":false,"monitored":true,
            "isAvailable":false,"minimumAvailability":min,
            "inCinemas":"2026-12-17T00:00:00Z",
            "digitalRelease":"2027-01-15T00:00:00Z","physicalRelease":"2027-02-01T00:00:00Z"}))
        .unwrap()
    };
    assert_eq!(
        radarr::release_date(&movie("released")).as_deref(),
        Some("2027-01-15")
    );
    assert_eq!(
        radarr::release_date(&movie("inCinemas")).as_deref(),
        Some("2026-12-17")
    );
    assert_eq!(radarr::release_date(&movie("announced")), None);

    let only_physical: Movie = serde_json::from_value(json!({"id":1,"title":"X",
        "hasFile":false,"monitored":true,"isAvailable":false,"minimumAvailability":"released",
        "physicalRelease":"2027-02-01T00:00:00Z"}))
    .unwrap();
    assert_eq!(
        radarr::release_date(&only_physical).as_deref(),
        Some("2027-02-01")
    );
}

fn lookup_series() -> Value {
    json!([{"title":"Dark","tvdbId":334824,"year":2017,
        "seasons":[{"seasonNumber":0,"monitored":true},{"seasonNumber":1,"monitored":true},
                   {"seasonNumber":2,"monitored":true}]}])
}

async fn add_new_series(season: u32, seasons: Value) {
    let server = MockServer::start().await;
    get("series")
        .and(query_param("tvdbId", "334824"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    get("series/lookup")
        .and(query_param("term", "tvdb:334824"))
        .respond_with(ok(lookup_series()))
        .mount(&server)
        .await;
    write("POST", "series")
        .and(body_partial_json(json!({
            "title":"Dark","tvdbId":334824,
            "seasons": seasons,
            "monitored":true,"qualityProfileId":6,"rootFolderPath":"/tv",
            "seasonFolder":true,"seriesType":"standard","tags":[7],"monitorNewItems":"none",
            "addOptions":{"ignoreEpisodesWithFiles":true,"searchForMissingEpisodes":true}
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":3})))
        .expect(1)
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let r = sonarr::request_season(&a, &sonarr_svc(&server.uri()), 334824, season, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);

    let requests = server.received_requests().await.unwrap();
    let post = requests
        .iter()
        .find(|r| r.method.as_str() == "POST" && r.url.path() == "/api/v3/series")
        .unwrap();
    let body: Value = serde_json::from_slice(&post.body).unwrap();
    let add = body["addOptions"].as_object().unwrap();
    assert!(!add.contains_key("monitor"), "{add:?}");
    assert_eq!(body["seasons"], seasons);
    assert_eq!(body["monitorNewItems"], "none");
}

#[tokio::test]
async fn sonarr_adds_new_series_with_one_season() {
    add_new_series(
        2,
        json!([{"seasonNumber":0,"monitored":false},{"seasonNumber":1,"monitored":false},
               {"seasonNumber":2,"monitored":true}]),
    )
    .await;
}

#[tokio::test]
async fn sonarr_specials_only_when_asked() {
    add_new_series(
        0,
        json!([{"seasonNumber":0,"monitored":true},{"seasonNumber":1,"monitored":false},
               {"seasonNumber":2,"monitored":false}]),
    )
    .await;
}

fn existing_series() -> Value {
    json!({"id":3,"title":"Dark","tvdbId":334824,"monitored":false,"qualityProfileId":9,
        "monitorNewItems":"all",
        "path":"/elsewhere/Dark","seasonFolder":false,"seriesType":"anime","tags":[5],
        "seasons":[{"seasonNumber":1,"monitored":true,"statistics":{"episodeCount":10}},
                   {"seasonNumber":2,"monitored":false,"statistics":{"episodeCount":8}}]})
}

fn season_two_episodes() -> Value {
    json!([
        {"id":20,"seasonNumber":2,"episodeNumber":1,"hasFile":false,"monitored":true,
         "airDateUtc":"2019-06-21T07:00:00Z"},
        {"id":21,"seasonNumber":2,"episodeNumber":2,"hasFile":false,"monitored":false,
         "airDateUtc":"2019-06-21T07:00:00Z"},
        {"id":22,"seasonNumber":2,"episodeNumber":3,"hasFile":true,"monitored":false,
         "airDateUtc":"2019-06-21T07:00:00Z"}
    ])
}

async fn mount_existing_flow(server: &MockServer) {
    let mut expected = existing_series();
    expected["monitored"] = json!(true);
    expected["tags"] = json!([5, 7]);
    expected["seasons"][1]["monitored"] = json!(true);
    write("PUT", "series")
        .and(body_partial_json(expected))
        .respond_with(ResponseTemplate::new(202).set_body_json(existing_series()))
        .expect(1)
        .mount(server)
        .await;
    get("episode")
        .and(query_param("seriesId", "3"))
        .and(query_param("seasonNumber", "2"))
        .respond_with(ok(season_two_episodes()))
        .mount(server)
        .await;
    write("PUT", "episode/monitor")
        .and(body_partial_json(
            json!({"episodeIds":[21,22],"monitored":true}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(server)
        .await;
    write("POST", "command")
        .and(body_partial_json(
            json!({"name":"SeasonSearch","seriesId":3,"seasonNumber":2}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":1})))
        .expect(1)
        .mount(server)
        .await;
    get("queue/details")
        .and(query_param("seriesId", "3"))
        .and(query_param("includeEpisode", "false"))
        .respond_with(ok(json!([])))
        .mount(server)
        .await;
}

#[tokio::test]
async fn sonarr_existing_series_adds_season_without_touching_others() {
    let server = MockServer::start().await;
    get("series")
        .and(query_param("tvdbId", "334824"))
        .respond_with(ok(json!([existing_series()])))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    mount_existing_flow(&server).await;
    write("POST", "series")
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let r = sonarr::request_season(&a, &sonarr_svc(&server.uri()), 334824, 2, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);

    // The whole object went back: nothing but monitoring and tags changed.
    let requests = server.received_requests().await.unwrap();
    let put = requests
        .iter()
        .find(|r| r.method.as_str() == "PUT" && r.url.path() == "/api/v3/series")
        .unwrap();
    let body: Value = serde_json::from_slice(&put.body).unwrap();
    let mut expected = existing_series();
    expected["monitored"] = json!(true);
    expected["tags"] = json!([5, 7]);
    expected["seasons"][1]["monitored"] = json!(true);
    assert_eq!(body, expected);
}

#[tokio::test]
async fn sonarr_exists_race_continues_as_existing() {
    let server = MockServer::start().await;
    // First read: not there yet; second read (after the 400): there.
    get("series")
        .and(query_param("tvdbId", "334824"))
        .respond_with(ok(json!([])))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    get("series")
        .and(query_param("tvdbId", "334824"))
        .respond_with(ok(json!([existing_series()])))
        .expect(1)
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    get("series/lookup")
        .respond_with(ok(lookup_series()))
        .mount(&server)
        .await;
    write("POST", "series")
        .respond_with(ResponseTemplate::new(400).set_body_json(json!(
            [{"propertyName":"TvdbId","errorCode":"SeriesExistsValidator"}]
        )))
        .expect(1)
        .mount(&server)
        .await;
    mount_existing_flow(&server).await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let r = sonarr::request_season(&a, &sonarr_svc(&server.uri()), 334824, 2, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);
}

#[tokio::test]
async fn sonarr_existing_available_and_downloading() {
    // All aired episodes of season 1 have a file → already available.
    let server = MockServer::start().await;
    get("series")
        .respond_with(ok(json!([existing_series()])))
        .mount(&server)
        .await;
    get("tag")
        .respond_with(ok(json!([{"id":7,"label":TAG}])))
        .mount(&server)
        .await;
    write("PUT", "series")
        .respond_with(ResponseTemplate::new(202).set_body_json(existing_series()))
        .mount(&server)
        .await;
    get("episode")
        .and(query_param("seasonNumber", "1"))
        .respond_with(ok(json!([
            {"id":10,"seasonNumber":1,"episodeNumber":1,"hasFile":true,"monitored":true,
             "airDateUtc":"2017-12-01T07:00:00Z"},
            {"id":11,"seasonNumber":1,"episodeNumber":2,"hasFile":false,"monitored":true,
             "airDateUtc":"2999-01-01T07:00:00Z"}
        ])))
        .mount(&server)
        .await;
    get("episode")
        .and(query_param("seasonNumber", "2"))
        .respond_with(ok(season_two_episodes()))
        .mount(&server)
        .await;
    write("PUT", "episode/monitor")
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    write("POST", "command")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":1})))
        .mount(&server)
        .await;
    get("queue/details")
        .respond_with(ok(json!([{"size":100,"sizeleft":50,"seasonNumber":2}])))
        .mount(&server)
        .await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let svc = sonarr_svc(&server.uri());
    let r = sonarr::request_season(&a, &svc, 334824, 1, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyAvailable);
    // Season 2 is missing files but in the queue → already downloading.
    let r = sonarr::request_season(&a, &svc, 334824, 2, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyDownloading);
}

#[tokio::test]
async fn errors_carry_no_secrets() {
    let server = MockServer::start().await;
    get("movie")
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    get("series")
        .respond_with(ok(json!([])).set_delay(Duration::from_secs(2)))
        .mount(&server)
        .await;
    let uri = server.uri();
    let host = uri.trim_start_matches("http://");

    let a = arr(ServiceKind::Radarr, &uri);
    let e = radarr::request_movie(&a, &radarr_svc(&uri), 603, TAG)
        .await
        .unwrap_err();
    assert!(matches!(e, ArrError::Unexpected), "{e:?}");
    let e = radarr::movie(&a, 603, Duration::from_millis(200))
        .await
        .unwrap_err();
    for text in [format!("{e:?}"), e.to_string()] {
        assert!(!text.contains(KEY) && !text.contains(host), "{text}");
    }

    let s = arr(ServiceKind::Sonarr, &uri);
    let e = sonarr::series(&s, 334824, Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(matches!(e, ArrError::Timeout), "{e:?}");
    for text in [format!("{e:?}"), e.to_string(), format!("{s:?}")] {
        assert!(!text.contains(KEY) && !text.contains(host), "{text}");
    }
}

/// The bodies of the requests `verb p` the server received.
async fn bodies(server: &MockServer, verb: &str, p: &str) -> Vec<Value> {
    let full = format!("/api/v3/{p}");
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == verb && r.url.path() == full)
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

/// Episode monitoring, the queue and commands are accepted.
async fn mount_episode_writes(server: &MockServer, queue: Value) {
    write("PUT", "episode/monitor")
        .respond_with(ResponseTemplate::new(202))
        .mount(server)
        .await;
    get("queue/details")
        .and(query_param("seriesId", "3"))
        .respond_with(ok(queue))
        .mount(server)
        .await;
    write("POST", "command")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":1})))
        .mount(server)
        .await;
}

/// Sonarr after adding series 3: its `RefreshSeries` is still running at
/// the first `GET /command`, then completed. The first read of season 2
/// finds no episodes yet; then episode 21's monitoring follows `PUT
/// /episode/monitor`, except that the first `resets` of them are undone
/// (the add options landing after them).
async fn mount_new_series_state(server: &MockServer, resets: usize) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    get("command")
        .respond_with(ok(json!([
            {"name":"RefreshSeries","status":"started","body":{"seriesId":3}},
            {"name":"RefreshSeries","status":"started","body":{"seriesId":4}}
        ])))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(server)
        .await;
    get("command")
        .respond_with(ok(json!([
            {"name":"RefreshSeries","status":"completed","body":{"seriesIds":[3]}},
            {"name":"RefreshSeries","status":"started","body":{"seriesIds":[4]}}
        ])))
        .mount(server)
        .await;
    let reads = Arc::new(AtomicUsize::new(0));
    let puts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&puts);
    get("episode")
        .and(query_param("seriesId", "3"))
        .and(query_param("seasonNumber", "2"))
        .respond_with(move |_: &wiremock::Request| {
            if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                return ok(json!([]));
            }
            let mut eps = season_two_episodes();
            eps[1]["monitored"] = json!(seen.load(Ordering::SeqCst) > resets);
            ok(eps)
        })
        .mount(server)
        .await;
    write("PUT", "episode/monitor")
        .respond_with(move |_: &wiremock::Request| {
            puts.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(202)
        })
        .with_priority(1)
        .mount(server)
        .await;
}

/// Requests S02E02 of the new series 3 (see [`mount_new_series_state`]).
async fn episode_of_new_series(resets: usize) -> MockServer {
    let server = MockServer::start().await;
    get("series")
        .and(query_param("tvdbId", "334824"))
        .respond_with(ok(json!([])))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    get("series/lookup")
        .and(query_param("term", "tvdb:334824"))
        .respond_with(ok(lookup_series()))
        .mount(&server)
        .await;
    write("POST", "series")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id":3})))
        .expect(1)
        .mount(&server)
        .await;
    write("PUT", "series")
        .respond_with(ResponseTemplate::new(202))
        .expect(0)
        .mount(&server)
        .await;
    mount_new_series_state(&server, resets).await;
    mount_episode_writes(&server, json!([])).await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let r = sonarr::request_episode(&a, &sonarr_svc(&server.uri()), 334824, 2, 2, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);
    server
}

/// Index of the last request `verb p` (`first`: the first one).
async fn position(server: &MockServer, verb: &str, p: &str, first: bool) -> usize {
    let full = format!("/api/v3/{p}");
    let requests = server.received_requests().await.unwrap();
    let mut hits = requests
        .iter()
        .enumerate()
        .filter(|(_, r)| r.method.as_str() == verb && r.url.path() == full)
        .map(|(i, _)| i);
    if first { hits.next() } else { hits.next_back() }.unwrap()
}

#[tokio::test]
async fn sonarr_episode_of_new_series_waits_for_the_refresh_and_re_monitors() {
    let server = episode_of_new_series(1).await;
    // Switched on only after the refresh, again after the reset.
    assert!(
        position(&server, "GET", "command", false).await
            < position(&server, "PUT", "episode/monitor", true).await
    );
    assert_eq!(
        bodies(&server, "PUT", "episode/monitor").await,
        vec![json!({"episodeIds":[21],"monitored":true}); 2]
    );
    assert_eq!(
        bodies(&server, "POST", "command").await,
        vec![json!({"name":"EpisodeSearch","episodeIds":[21]})]
    );
}

#[tokio::test]
async fn sonarr_episode_of_new_series_monitors_only_that_episode() {
    let server = episode_of_new_series(0).await;
    assert!(
        position(&server, "GET", "command", false).await
            < position(&server, "PUT", "episode/monitor", true).await
    );

    let posted = bodies(&server, "POST", "series").await;
    let body = &posted[0];
    assert_eq!(
        (&body["title"], &body["monitored"], &body["tags"]),
        (&json!("Dark"), &json!(true), &json!([7]))
    );
    assert_eq!(
        body["seasons"],
        json!([{"seasonNumber":0,"monitored":false},{"seasonNumber":1,"monitored":false},
               {"seasonNumber":2,"monitored":false}])
    );
    let add = body["addOptions"].as_object().unwrap();
    assert!(!add.contains_key("monitor"), "{add:?}");
    assert_eq!(add["searchForMissingEpisodes"], false);
    assert_eq!(body["monitorNewItems"], "none");
    assert_eq!(
        bodies(&server, "PUT", "episode/monitor").await,
        vec![json!({"episodeIds":[21],"monitored":true})]
    );
    // Only this episode is searched: no season or series search.
    assert_eq!(
        bodies(&server, "POST", "command").await,
        vec![json!({"name":"EpisodeSearch","episodeIds":[21]})]
    );
}

#[tokio::test]
async fn sonarr_episode_of_existing_series_keeps_its_seasons() {
    let server = MockServer::start().await;
    get("series")
        .and(query_param("tvdbId", "334824"))
        .respond_with(ok(json!([existing_series()])))
        .mount(&server)
        .await;
    mount_new_tag(&server).await;
    write("PUT", "series")
        .respond_with(ResponseTemplate::new(202).set_body_json(existing_series()))
        .expect(1)
        .mount(&server)
        .await;
    write("POST", "series")
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;
    get("episode")
        .and(query_param("seriesId", "3"))
        .and(query_param("seasonNumber", "2"))
        .respond_with(ok(season_two_episodes()))
        .mount(&server)
        .await;
    mount_episode_writes(&server, json!([])).await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let r = sonarr::request_episode(&a, &sonarr_svc(&server.uri()), 334824, 2, 2, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);

    // The whole object went back with only the tag added: the paused
    // series stays paused, the seasons exactly as they were.
    let mut expected = existing_series();
    expected["tags"] = json!([5, 7]);
    assert_eq!(bodies(&server, "PUT", "series").await, vec![expected]);
    assert_eq!(
        bodies(&server, "PUT", "episode/monitor").await,
        vec![json!({"episodeIds":[21],"monitored":true})]
    );
    assert_eq!(
        bodies(&server, "POST", "command").await,
        vec![json!({"name":"EpisodeSearch","episodeIds":[21]})]
    );
}

#[tokio::test]
async fn sonarr_episode_available_or_downloading_is_not_searched() {
    let server = MockServer::start().await;
    get("series")
        .respond_with(ok(json!([existing_series()])))
        .mount(&server)
        .await;
    get("tag")
        .respond_with(ok(json!([{"id":7,"label":TAG}])))
        .mount(&server)
        .await;
    write("PUT", "series")
        .respond_with(ResponseTemplate::new(202).set_body_json(existing_series()))
        .mount(&server)
        .await;
    get("episode")
        .and(query_param("seasonNumber", "2"))
        .respond_with(ok(season_two_episodes()))
        .mount(&server)
        .await;
    mount_episode_writes(
        &server,
        json!([{"size":100,"sizeleft":50,"seasonNumber":2,"episodeId":20}]),
    )
    .await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let svc = sonarr_svc(&server.uri());
    // Episode 3 has its file: nothing is monitored or searched.
    let r = sonarr::request_episode(&a, &svc, 334824, 2, 3, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyAvailable);
    assert!(bodies(&server, "PUT", "episode/monitor").await.is_empty());
    // Episode 1 (monitored) is in the queue: no search.
    let r = sonarr::request_episode(&a, &svc, 334824, 2, 1, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::AlreadyDownloading);
    assert!(bodies(&server, "POST", "command").await.is_empty());
    // An episode Sonarr does not know fails.
    let e = sonarr::request_episode(&a, &svc, 334824, 2, 9, TAG)
        .await
        .unwrap_err();
    assert!(matches!(e, ArrError::Unexpected), "{e:?}");
}

#[tokio::test]
async fn sonarr_episode_of_paused_series_with_tag_writes_no_series() {
    let server = MockServer::start().await;
    let mut tagged = existing_series();
    tagged["tags"] = json!([5, 7]);
    get("series")
        .respond_with(ok(json!([tagged])))
        .mount(&server)
        .await;
    get("tag")
        .respond_with(ok(json!([{"id":7,"label":TAG}])))
        .mount(&server)
        .await;
    write("PUT", "series")
        .respond_with(ResponseTemplate::new(202))
        .expect(0)
        .mount(&server)
        .await;
    get("episode")
        .and(query_param("seasonNumber", "2"))
        .respond_with(ok(season_two_episodes()))
        .mount(&server)
        .await;
    mount_episode_writes(&server, json!([])).await;
    let a = arr(ServiceKind::Sonarr, &server.uri());
    let r = sonarr::request_episode(&a, &sonarr_svc(&server.uri()), 334824, 2, 2, TAG)
        .await
        .unwrap();
    assert_eq!(r, RequestResult::Requested);
    assert_eq!(
        bodies(&server, "PUT", "episode/monitor").await,
        vec![json!({"episodeIds":[21],"monitored":true})]
    );
    assert_eq!(
        bodies(&server, "POST", "command").await,
        vec![json!({"name":"EpisodeSearch","episodeIds":[21]})]
    );
}
