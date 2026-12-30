//! The add-on's `meta` for series without TVDB (`tivio::series_meta_tmdb`):
//! without TVDB access or for a series TVDB does not know, TMDB's episode
//! list with ids `<series>:tmdb:<TMDB episode id>`; a `tmdb:` series with a
//! TVDB id gets TVDB's list; streams by TMDB episode id go by air date.
//!
//! The TVDB access, the TMDB key and the switch are global rows: the tests
//! run one at a time ([`LOCK`]) and start without any assignment.

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::tivio_keys::{self, TVDB_APIKEY, TVDB_PIN};
use tower::ServiceExt;
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
/// Stargate SG-1 at TVDB, IMDb and TMDB.
const SG1: u64 = 72449;
const SG1_IMDB: &str = "tt0118480";
const SG1_TMDB: u64 = 4629;
/// The pilot's two parts and "The Enemy Within" in TVDB's aired order.
const PILOT_1: u64 = 85750;
const PILOT_2: u64 = 85751;
const ENEMY: u64 = 85752;
const EMANCIPATION: u64 = 85753;
/// TMDB's episodes of SG-1's season 1: the pilot as one episode, "The
/// Enemy Within" as S1E2, "Emancipation" as S1E3.
const TMDB_PILOT: u64 = 46291;
const TMDB_ENEMY: u64 = 46292;
const TMDB_EMANCIPATION: u64 = 46293;
/// A series TVDB does not know.
const LOCAL_IMDB: &str = "tt7777777";
const LOCAL_TMDB: u64 = 7001;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// --- TVDB --------------------------------------------------------------------

/// TVDB knowing SG-1 in aired order only (the pilot in two parts), and not
/// knowing [`LOCAL_IMDB`].
async fn tvdb_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "tvdb-token"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{SG1_IMDB}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"series": {"id": SG1}}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{LOCAL_IMDB}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{SG1}/extended")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "id": SG1, "name": "Stargate SG-1", "overview": "A team.", "year": "1997",
            "genres": [{"name": "Science Fiction"}],
            "remoteIds": [{"id": SG1_IMDB, "sourceName": "IMDB"}],
            "seasonTypes": [{"type": "default"}],
            "translations": {
                "nameTranslations": [{"language": "deu", "name": "Stargate – Kommando SG-1"}],
                "overviewTranslations": [{"language": "deu", "overview": "Ein Team."}]
            }
        }})))
        .mount(&server)
        .await;
    let aired = [
        (PILOT_1, 1, "1997-07-27"),
        (PILOT_2, 2, "1997-07-27"),
        (ENEMY, 3, "1997-08-01"),
        (EMANCIPATION, 4, "1997-08-08"),
    ];
    let eps: Vec<Value> = aired
        .iter()
        .map(|(id, n, day)| {
            json!({"id": id, "seasonNumber": 1, "number": n, "name": format!("Folge {id}"),
                   "aired": day, "runtime": 44})
        })
        .collect();
    for lang in ["deu", "eng"] {
        Mock::given(method("GET"))
            .and(path(format!("/series/{SG1}/episodes/default/{lang}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": {"episodes": eps}, "links": {"next": null}})),
            )
            .mount(&server)
            .await;
        for order in ["dvd", "absolute"] {
            Mock::given(method("GET"))
                .and(path(format!("/series/{SG1}/episodes/{order}/{lang}")))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"data": {"episodes": []}, "links": {"next": null}})),
                )
                .mount(&server)
                .await;
        }
    }
    server
}

// --- TMDB --------------------------------------------------------------------

/// TMDB knowing SG-1 (as [`SG1_TMDB`], without IMDb id but with TVDB's) and
/// [`LOCAL_IMDB`] (as [`LOCAL_TMDB`], without TVDB id), in German.
async fn tmdb_server() -> MockServer {
    let server = MockServer::start().await;
    let find = |imdb: &str, tmdb: u64| {
        Mock::given(method("GET"))
            .and(path(format!("/3/find/{imdb}")))
            .and(query_param("external_source", "imdb_id"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"tv_results": [{"id": tmdb}], "movie_results": []})),
            )
    };
    find(SG1_IMDB, SG1_TMDB).mount(&server).await;
    find(LOCAL_IMDB, LOCAL_TMDB).mount(&server).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{SG1_TMDB}/external_ids")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"imdb_id": null, "tvdb_id": SG1})),
        )
        .mount(&server)
        .await;
    series(
        &server,
        SG1_TMDB,
        json!({"name": "Stargate – Kommando SG-1", "first_air_date": "1997-07-27",
               "external_ids": {"imdb_id": null, "tvdb_id": SG1}}),
        json!([
            {"id": TMDB_PILOT, "season_number": 1, "episode_number": 1,
             "name": "Das Tor zum Universum", "air_date": "1997-07-27", "runtime": 92},
            {"id": TMDB_ENEMY, "season_number": 1, "episode_number": 2,
             "name": "Der Feind in seinem Körper", "air_date": "1997-08-01", "runtime": 44},
            {"id": TMDB_EMANCIPATION, "season_number": 1, "episode_number": 3,
             "name": "Emanzipation", "air_date": "1997-08-08", "runtime": 44}
        ]),
    )
    .await;
    series(
        &server,
        LOCAL_TMDB,
        json!({"name": "Ohne TVDB", "overview": "Eine kleine Serie.",
               "first_air_date": "2020-01-05", "poster_path": "/p.jpg",
               "genres": [{"id": 18, "name": "Drama"}], "episode_run_time": [30],
               "external_ids": {"imdb_id": LOCAL_IMDB, "tvdb_id": null},
               "images": {"logos": [{"file_path": "/de.png", "iso_639_1": "de"}]}}),
        json!([
            {"id": 70011, "season_number": 1, "episode_number": 1, "name": "Anfang",
             "overview": "Es beginnt.", "air_date": "2020-01-05", "runtime": 31,
             "still_path": "/s1.jpg"},
            {"id": 70012, "season_number": 1, "episode_number": 2, "name": "",
             "air_date": "2020-01-12", "runtime": null}
        ]),
    )
    .await;
    server
}

/// `/3/tv/{tmdb}` (German, with season 1) and its season 1 `episodes`.
async fn series(server: &MockServer, tmdb: u64, mut details: Value, episodes: Value) {
    details["id"] = json!(tmdb);
    details["seasons"] = json!([{"season_number": 1}]);
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb}")))
        .and(query_param("language", "de-DE"))
        .and(query_param("append_to_response", "external_ids,images"))
        .respond_with(ResponseTemplate::new(200).set_body_json(details))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb}/season/1")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": episodes})))
        .mount(server)
        .await;
}

// --- Sources -------------------------------------------------------------------

/// An Xtream source holding `tmdb`'s season 1 episodes 1..=`count` like
/// TMDB counts (stream ids 9001..).
async fn xtream(tmdb: u64, count: u32) -> MockServer {
    let server = MockServer::start().await;
    let api = |action: &str| {
        Mock::given(method("GET"))
            .and(path("/player_api.php"))
            .and(query_param("action", action))
    };
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    api("get_series")
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"series_id": 70, "name": "S", "tmdb": tmdb.to_string()}])),
        )
        .mount(&server)
        .await;
    let eps: Vec<Value> = (1..=count)
        .map(|n| json!({"id": 9000 + n, "episode_num": n, "container_extension": "mkv"}))
        .collect();
    api("get_series_info")
        .and(query_param("series_id", "70"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": {"1": eps}})))
        .mount(&server)
        .await;
    server
}

/// An Xtream source holding S1E1 (stream id 9001) of each of the TMDB
/// series `tmdbs`.
async fn xtream_of(tmdbs: &[u64]) -> MockServer {
    let server = MockServer::start().await;
    let api = |action: &str| {
        Mock::given(method("GET"))
            .and(path("/player_api.php"))
            .and(query_param("action", action))
    };
    api("get_vod_streams")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    let series: Vec<Value> = tmdbs
        .iter()
        .enumerate()
        .map(|(i, t)| json!({"series_id": 70 + i, "name": format!("S{i}"), "tmdb": t.to_string()}))
        .collect();
    api("get_series")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(series)))
        .mount(&server)
        .await;
    for i in 0..tmdbs.len() {
        api("get_series_info")
            .and(query_param("series_id", (70 + i).to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"episodes": {"1": [
                    {"id": 9001, "episode_num": 1, "container_extension": "mkv"}
                ]}})),
            )
            .mount(&server)
            .await;
    }
    server
}

/// Season, number, TVDB id, premiere, file name (also the item id).
type Playable = (u32, u32, Option<u64>, &'static str, &'static str);

/// A Jellyfin holding SG-1 (IMDb, TVDB and TMDB id) with `episodes`.
async fn jellyfin(episodes: &[Playable]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "ser1", "Type": "Series",
             "ProviderIds": {"Tvdb": SG1.to_string(), "Imdb": SG1_IMDB,
                             "Tmdb": SG1_TMDB.to_string()}}
        ]})))
        .mount(&server)
        .await;
    let item = |(s, n, id, premiere, file): &Playable| {
        let ids = id.map_or(json!({}), |id| json!({"Tvdb": id.to_string()}));
        json!({"Id": file, "Type": "Episode", "ParentIndexNumber": s, "IndexNumber": n,
               "ProviderIds": ids, "PremiereDate": premiere,
               "RunTimeTicks": 44u64 * 600_000_000,
               "MediaSources": [{"Id": file, "Path": format!("/data/{file}.mkv"),
                                 "MediaStreams": []}]})
    };
    let items: Vec<Value> = episodes.iter().map(item).collect();
    Mock::given(method("GET"))
        .and(path("/Shows/ser1/Episodes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": items})))
        .mount(&server)
        .await;
    for e in episodes {
        Mock::given(method("GET"))
            .and(path("/Items"))
            .and(query_param("ids", e.4))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [item(e)]})))
            .mount(&server)
            .await;
    }
    server
}

/// SG-1 numbered like TVDB's broadcast, with TVDB ids.
fn aired_library() -> Vec<Playable> {
    vec![
        (1, 1, Some(PILOT_1), "1997-07-27T00:00:00.0000000Z", "a1"),
        (1, 2, Some(PILOT_2), "1997-07-27T00:00:00.0000000Z", "a2"),
        (1, 3, Some(ENEMY), "1997-08-01T00:00:00.0000000Z", "a3"),
        (
            1,
            4,
            Some(EMANCIPATION),
            "1997-08-08T00:00:00.0000000Z",
            "a4",
        ),
    ]
}

// --- Setup ---------------------------------------------------------------------

async fn set_tvdb_key(pool: &PgPool, apikey: Option<&str>) {
    let mut conn = pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &KEY, TVDB_APIKEY, apikey)
        .await
        .unwrap();
    tivio_keys::set_in(&mut conn, &KEY, TVDB_PIN, None)
        .await
        .unwrap();
}

async fn set_central_tmdb_key(pool: &PgPool, key: Option<&str>) {
    tivio::integrations::store::save_key(pool, &KEY, "tmdb", "api_key", key)
        .await
        .unwrap();
}

struct Setup {
    app: Router,
    key: String,
    pool: PgPool,
}

/// The app with TVDB and TMDB (`TMDB_API_KEY` `tmdb-key`) at the mocks, no
/// TVDB access, no central TMDB key, the switch on and one profile with
/// the sources at `xtream` and `jelly`.
async fn setup(
    test: &str,
    tvdb: &MockServer,
    tmdb: &MockServer,
    xtream: &MockServer,
    jelly: Option<&MockServer>,
) -> Option<Setup> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        format!("{}/", tmdb.uri()).parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.series_order WHERE tvdb_series = $1")
        .bind(SG1 as i64)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'")
        .execute(&pool)
        .await
        .unwrap();
    // A mapping another test binary stored for these IMDb ids (another TMDB
    // id than this TMDB mock knows) must not lead the tests elsewhere.
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE kind = 'series' AND imdb = ANY($1)")
        .bind([SG1_IMDB, LOCAL_IMDB])
        .execute(&pool)
        .await
        .unwrap();
    tivio::series_order::forget(SG1);
    tivio::series_meta::forget_all();
    set_tvdb_key(&pool, None).await;
    set_central_tmdb_key(&pool, None).await;
    {
        let mut conn = pool.acquire().await.unwrap();
        tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, true)
            .await
            .unwrap();
    }
    let (owner, _) = common::create_user(&url).await;
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    add_source(&pool, profile, xtream, SourceType::Xtream).await;
    if let Some(jelly) = jelly {
        add_source(&pool, profile, jelly, SourceType::Jellyfin).await;
    }
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(profile.user_id)
    .bind(i32::from(profile.profile_index))
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = url
        .strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned();
    Some(Setup {
        app: tivio::app(state, Router::new()),
        key,
        pool,
    })
}

async fn add_source(pool: &PgPool, profile: ProfileRef, server: &MockServer, kind: SourceType) {
    let owner = profile.user_id;
    let actor = Actor::User(owner);
    let credential = match kind {
        SourceType::Xtream => AccessCredential::Xtream {
            username: "uschi".into(),
            password: "p4ss".into(),
        },
        _ => AccessCredential::Jellyfin {
            user_id: "u1".into(),
            token: "JT".into(),
        },
    };
    let source = db::create_source(
        pool,
        &KEY,
        &actor,
        Some(owner),
        NewSource {
            kind,
            name: format!("quelle-{}", uuid::Uuid::new_v4()),
            internal_url: Some(server.uri()),
            home_url: None,
            public_url: "https://media.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let access = db::create_access(pool, &KEY, &actor, source.id, "zugang", &credential)
        .await
        .unwrap();
    db::grant_access(pool, &actor, access, owner).await.unwrap();
    db::assign_profile(pool, PUBLIC_URL, &actor, profile, access)
        .await
        .unwrap();
}

/// `GET /addon/{key}/meta/series/{id}.json`: status and body.
async fn meta(app: &Router, key: &str, id: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .uri(format!("/addon/{key}/meta/series/{id}.json"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// `GET /addon/{key}/stream/series/{id}.json`: the file names of the
/// streams (Xtream's is the last part of the URL), sorted.
async fn stream_files(app: &Router, key: &str, id: &str) -> Vec<String> {
    let req = Request::builder()
        .uri(format!("/addon/{key}/stream/series/{id}.json"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let mut files: Vec<String> = body["streams"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| match s["behaviorHints"]["filename"].as_str() {
            Some(f) => Some(f.to_owned()),
            None => Some(s["url"].as_str()?.rsplit('/').next()?.to_owned()),
        })
        .collect();
    files.sort();
    files
}

fn video_ids(body: &Value) -> Vec<String> {
    body["meta"]["videos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap().to_owned())
        .collect()
}

fn tmdb_hints() -> Value {
    json!({"tivio": {"order": "tmdb", "order_source": "tmdb",
        "attribution": "Daten von TMDB", "attribution_url": "https://www.themoviedb.org"}})
}

// --- Tests -----------------------------------------------------------------------

/// TVDB does not know the series: TMDB's list (German), every episode with
/// a `tmdb:` id, TMDB's numbers and attribution, `available` from Xtream.
#[tokio::test]
async fn unknown_to_tvdb_falls_back_to_tmdb() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(LOCAL_TMDB, 1).await;
    let Some(s) = setup("unknown_to_tvdb_falls_back_to_tmdb", &tvdb, &tmdb, &x, None).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, LOCAL_IMDB).await;
    let first = stream_files(&s.app, &s.key, "tt7777777:tmdb:70011").await;
    let second = stream_files(&s.app, &s.key, "tt7777777:tmdb:70012").await;
    let unknown = stream_files(&s.app, &s.key, "tt7777777:tmdb:99").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let m = &body["meta"];
    assert_eq!(m["id"], LOCAL_IMDB);
    assert_eq!(m["type"], "series");
    assert_eq!(m["name"], "Ohne TVDB");
    assert_eq!(m["description"], "Eine kleine Serie.");
    assert_eq!(m["releaseInfo"], "2020");
    assert_eq!(m["genres"], json!(["Drama"]));
    assert_eq!(m["poster"], "https://image.tmdb.org/t/p/w500/p.jpg");
    assert_eq!(m["logo"], "https://image.tmdb.org/t/p/w500/de.png");
    assert_eq!(m["runtime"], "31 min");
    assert!(m.get("imdbRating").is_none(), "{m}");
    assert_eq!(m["behaviorHints"], tmdb_hints());
    assert_eq!(
        m["videos"],
        json!([
            {"id": "tt7777777:tmdb:70011", "title": "Anfang", "season": 1, "episode": 1,
             "released": "2020-01-05T00:00:00.000Z", "overview": "Es beginnt.",
             "thumbnail": "https://image.tmdb.org/t/p/w500/s1.jpg", "runtime": 31,
             "available": true, "tmdb_id": 70011},
            {"id": "tt7777777:tmdb:70012", "title": "Folge 2", "season": 1, "episode": 2,
             "released": "2020-01-12T00:00:00.000Z", "available": false, "tmdb_id": 70012}
        ])
    );
    assert_eq!(first, ["9001.mkv"]);
    assert!(second.is_empty(), "{second:?}");
    assert!(unknown.is_empty(), "{unknown:?}");
}

/// Without TVDB access a series TVDB knows gets TMDB's list, TVDB is not
/// asked at all.
#[tokio::test]
async fn no_tvdb_access_falls_back_to_tmdb() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(SG1_TMDB, 3).await;
    let Some(s) = setup("no_tvdb_access_falls_back_to_tmdb", &tvdb, &tmdb, &x, None).await else {
        return;
    };
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], SG1_IMDB);
    assert_eq!(body["meta"]["name"], "Stargate – Kommando SG-1");
    assert_eq!(
        video_ids(&body),
        [
            "tt0118480:tmdb:46291",
            "tt0118480:tmdb:46292",
            "tt0118480:tmdb:46293"
        ]
    );
    assert_eq!(body["meta"]["videos"][1]["season"], 1);
    assert_eq!(body["meta"]["videos"][1]["episode"], 2);
    assert_eq!(body["meta"]["behaviorHints"], tmdb_hints());
    assert!(tvdb.received_requests().await.unwrap().is_empty());
}

/// A `tmdb:` series TMDB has a TVDB id for gets TVDB's list (ids
/// `tmdb:<series>:tvdb:<episode>`, TVDB's attribution); a stream by such an
/// id plays the TVDB episode (Xtream through TMDB's dates).
#[tokio::test]
async fn tmdb_series_with_tvdb_uses_tvdb_list() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(SG1_TMDB, 3).await;
    let Some(s) = setup(
        "tmdb_series_with_tvdb_uses_tvdb_list",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    set_central_tmdb_key(&s.pool, Some("central-key")).await;
    let (status, body) = meta(&s.app, &s.key, "tmdb:4629").await;
    let enemy = stream_files(&s.app, &s.key, "tmdb:4629:tvdb:85752").await;
    set_central_tmdb_key(&s.pool, None).await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], "tmdb:4629");
    assert_eq!(
        video_ids(&body),
        [
            "tmdb:4629:tvdb:85750",
            "tmdb:4629:tvdb:85751",
            "tmdb:4629:tvdb:85752",
            "tmdb:4629:tvdb:85753"
        ]
    );
    let tivio = &body["meta"]["behaviorHints"]["tivio"];
    assert_eq!(tivio["order"], "aired");
    assert_eq!(tivio["attribution"], "Daten von TheTVDB.com");
    assert_eq!(enemy, ["9002.mkv"]);
}

/// A `tt…` series TVDB's remote-id search does not find, but TMDB names its
/// TVDB id: TVDB's list (by that id), not TMDB's. TMDB failing on that way
/// (the IMDb lookup or `external_ids`) is no answer: 503, no TMDB list.
#[tokio::test]
async fn imdb_series_found_through_tmdb_tvdb_id() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    for imdb in ["tt8888881", "tt8888882", "tt8888883"] {
        Mock::given(method("GET"))
            .and(path(format!("/search/remoteid/{imdb}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
            .mount(&tvdb)
            .await;
    }
    // tt8888881: TMDB 4631 with SG-1's TVDB id.
    Mock::given(method("GET"))
        .and(path("/3/find/tt8888881"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": 4631}], "movie_results": []})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/4631/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"imdb_id": null, "tvdb_id": SG1})),
        )
        .mount(&tmdb)
        .await;
    // tt8888882: TMDB 4632, whose `external_ids` fail.
    Mock::given(method("GET"))
        .and(path("/3/find/tt8888882"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": 4632}], "movie_results": []})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/4632/external_ids"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    // Its TMDB list exists: it must not be served on that failure.
    series(
        &tmdb,
        4632,
        json!({"name": "Fehlschlag", "external_ids": {"imdb_id": "tt8888882", "tvdb_id": SG1}}),
        json!([{"id": 46321, "season_number": 1, "episode_number": 1, "name": "Eins",
                "air_date": "2020-01-01"}]),
    )
    .await;
    // tt8888883: TMDB's IMDb lookup fails.
    Mock::given(method("GET"))
        .and(path("/3/find/tt8888883"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let x = xtream(SG1_TMDB, 3).await;
    let Some(s) = setup(
        "imdb_series_found_through_tmdb_tvdb_id",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE kind = 'series' AND tmdb IN (4631, 4632)")
        .execute(&s.pool)
        .await
        .unwrap();
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, "tt8888881").await;
    let (failed_ids, failed_ids_body) = meta(&s.app, &s.key, "tt8888882").await;
    let (failed_find, failed_find_body) = meta(&s.app, &s.key, "tt8888883").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], "tt8888881");
    assert_eq!(
        video_ids(&body),
        [
            "tt8888881:tvdb:85750",
            "tt8888881:tvdb:85751",
            "tt8888881:tvdb:85752",
            "tt8888881:tvdb:85753"
        ]
    );
    assert_eq!(
        body["meta"]["behaviorHints"]["tivio"]["attribution"],
        "Daten von TheTVDB.com"
    );
    assert_eq!(
        failed_ids,
        StatusCode::SERVICE_UNAVAILABLE,
        "{failed_ids_body}"
    );
    assert_eq!(
        failed_find,
        StatusCode::SERVICE_UNAVAILABLE,
        "{failed_find_body}"
    );
}

/// A stream by TMDB episode id: with TVDB the episode maps by its air date
/// to TVDB's aired list ("The Enemy Within", TMDB's S1E2, is the library's
/// aired S1E3); TMDB's pilot holds both TVDB parts, so only Xtream plays
/// it. Without TVDB the library goes by TMDB's numbers, but not to an
/// episode aired on another day.
#[tokio::test]
async fn tmdb_episode_stream_by_air_date() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(SG1_TMDB, 3).await;
    let jelly = jellyfin(&aired_library()).await;
    let Some(s) = setup(
        "tmdb_episode_stream_by_air_date",
        &tvdb,
        &tmdb,
        &x,
        Some(&jelly),
    )
    .await
    else {
        return;
    };
    // Served without TVDB access: TMDB's list.
    let (status, body) = meta(&s.app, &s.key, "tmdb:4629").await;
    let enemy_by_numbers = stream_files(&s.app, &s.key, "tmdb:4629:tmdb:46292").await;
    let emancipation_by_numbers = stream_files(&s.app, &s.key, "tmdb:4629:tmdb:46293").await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let enemy = stream_files(&s.app, &s.key, "tmdb:4629:tmdb:46292").await;
    let pilot = stream_files(&s.app, &s.key, "tmdb:4629:tmdb:46291").await;
    let from_imdb = stream_files(&s.app, &s.key, "tt0118480:tmdb:46292").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["behaviorHints"], tmdb_hints());
    // The library's S1E2 is the pilot's second part (another day).
    assert_eq!(enemy_by_numbers, ["9002.mkv"]);
    // The library's S1E3 aired 1997-08-01, TMDB's S1E3 1997-08-08.
    assert_eq!(emancipation_by_numbers, ["9003.mkv"]);
    assert_eq!(enemy, ["9002.mkv", "a3.mkv"]);
    assert_eq!(pilot, ["9001.mkv"]);
    assert_eq!(from_imdb, ["9002.mkv", "a3.mkv"]);
}

/// `tt…:S:E` keeps meaning TVDB's aired numbers after TMDB's list was
/// served for the series: S1E3 is "The Enemy Within" (TMDB's S1E2).
#[tokio::test]
async fn aired_triplet_unchanged() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(SG1_TMDB, 3).await;
    let jelly = jellyfin(&aired_library()).await;
    let Some(s) = setup("aired_triplet_unchanged", &tvdb, &tmdb, &x, Some(&jelly)).await else {
        return;
    };
    let (status, _) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let third = stream_files(&s.app, &s.key, "tt0118480:1:3").await;
    set_tvdb_key(&s.pool, None).await;
    let third_without_tvdb = stream_files(&s.app, &s.key, "tt0118480:1:3").await;
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK);
    // Xtream by the aired numbers as before (Step A).
    assert_eq!(third, ["9003.mkv", "a3.mkv"]);
    assert_eq!(third_without_tvdb, ["9003.mkv", "a3.mkv"]);
}

/// TMDB fails once the day is over: the last good list is served.
#[tokio::test]
async fn tmdb_failure_serves_last_good_list() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(LOCAL_TMDB, 1).await;
    let Some(s) = setup("tmdb_failure_serves_last_good_list", &tvdb, &tmdb, &x, None).await else {
        return;
    };
    let (status, body) = meta(&s.app, &s.key, LOCAL_IMDB).await;
    tivio::series_meta_tmdb::expire_fresh(LOCAL_IMDB);
    tmdb.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let (stale_status, stale) = meta(&s.app, &s.key, LOCAL_IMDB).await;
    let (other_status, _) = meta(&s.app, &s.key, "tmdb:999001").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(stale_status, StatusCode::OK);
    assert_eq!(video_ids(&stale), video_ids(&body));
    // Nothing good yet: TMDB failing is no "not found", 503 (try again).
    assert_eq!(other_status, StatusCode::SERVICE_UNAVAILABLE);
}

/// The central TMDB key becomes invalid (401) once the day is over: the
/// last good list is served, not 404.
#[tokio::test]
async fn tmdb_bad_key_serves_last_good_list() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(LOCAL_TMDB, 1).await;
    let Some(s) = setup("tmdb_bad_key_serves_last_good_list", &tvdb, &tmdb, &x, None).await else {
        return;
    };
    let (status, body) = meta(&s.app, &s.key, LOCAL_IMDB).await;
    tivio::series_meta_tmdb::expire_fresh(LOCAL_IMDB);
    tmdb.reset().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&tmdb)
        .await;
    let (stale_status, stale) = meta(&s.app, &s.key, LOCAL_IMDB).await;
    let (other_status, _) = meta(&s.app, &s.key, "tmdb:999001").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(stale_status, StatusCode::OK, "{stale}");
    assert_eq!(video_ids(&stale), video_ids(&body));
    // Nothing good yet and the key rejected: 404 (no TMDB access).
    assert_eq!(other_status, StatusCode::NOT_FOUND);
}

/// The database failing while Tivio reads its TVDB access is no "no TVDB
/// access": no TMDB list (its ids would flip back to TVDB's later), the
/// meta is unavailable (503) and TMDB is not asked.
#[tokio::test]
async fn tvdb_access_db_error_is_no_tmdb_list() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let Some(url) = common::db_url("tvdb_access_db_error_is_no_tmdb_list") else {
        return;
    };
    tivio::series_meta::forget_all();
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        format!("{}/", tmdb.uri()).parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    // Every query fails from now on.
    state.db.close().await;
    let profile = ProfileRef {
        user_id: uuid::Uuid::new_v4(),
        profile_index: 1,
    };
    let key = tivio::series_meta::SeriesKey::parse(LOCAL_IMDB).unwrap();
    let result = tivio::series_meta::build(&state, &key, profile).await;
    assert_eq!(
        result.err(),
        Some(tivio::series_meta::MetaError::Unavailable)
    );
    let asked = tmdb.received_requests().await.unwrap_or_default();
    assert!(
        asked.is_empty(),
        "TMDB asked: {:?}",
        asked
            .iter()
            .map(|r| r.url.path().to_owned())
            .collect::<Vec<_>>()
    );
}

/// TVDB with SG-1's IMDb id answering `remote` for the remote-id search and
/// `info` for the series' details, after `delay`.
async fn tvdb_failing(remote: u16, info: u16, delay: std::time::Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": {"token": "tvdb-token"}}))
                .set_delay(delay),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{SG1_IMDB}")))
        .respond_with(
            ResponseTemplate::new(remote).set_body_json(json!({"data": [{"series": {"id": SG1}}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{SG1}/extended")))
        .respond_with(ResponseTemplate::new(info))
        .mount(&server)
        .await;
    server
}

/// TVDB failing (an error status, too slow) is no "TVDB does not know the
/// series": no TMDB list (its ids would flip back to TVDB's later), 503
/// (Teil B's 404 before). Likewise TMDB failing on a `tmdb:` series' TVDB
/// id.
#[tokio::test]
async fn tvdb_failure_is_no_tmdb_list() {
    let _lock = LOCK.lock().await;
    let tmdb = tmdb_server().await;
    // A `tmdb:` series whose `external_ids` fail (nothing stored yet).
    Mock::given(method("GET"))
        .and(path("/3/tv/4630/external_ids"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let x = xtream(SG1_TMDB, 3).await;
    let cases = [
        (
            "search 500",
            tvdb_failing(500, 200, std::time::Duration::ZERO).await,
        ),
        (
            "details 500",
            tvdb_failing(200, 500, std::time::Duration::ZERO).await,
        ),
        (
            "too slow",
            tvdb_failing(200, 200, std::time::Duration::from_secs(10)).await,
        ),
    ];
    for (case, tvdb) in &cases {
        let Some(s) = setup("tvdb_failure_is_no_tmdb_list", tvdb, &tmdb, &x, None).await else {
            return;
        };
        sqlx::query("DELETE FROM tivio.tmdb_ids WHERE kind = 'series' AND tmdb = 4630")
            .execute(&s.pool)
            .await
            .unwrap();
        set_tvdb_key(&s.pool, Some("tvdb-key")).await;
        let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
        let (by_tmdb, by_tmdb_body) = meta(&s.app, &s.key, "tmdb:4630").await;
        set_tvdb_key(&s.pool, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{case}: {body}");
        assert_eq!(
            by_tmdb,
            StatusCode::SERVICE_UNAVAILABLE,
            "{case}: {by_tmdb_body}"
        );
    }
}

/// By TMDB's numbers a library episode is taken only on TMDB's air date:
/// one without a date gives no stream (and does not count as available),
/// one with the same date does.
#[tokio::test]
async fn library_episode_without_air_date_gives_no_stream() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let x = xtream(SG1_TMDB, 1).await;
    let jelly = jellyfin(&[
        (1, 2, None, "", "b2"),
        (1, 3, None, "1997-08-08T00:00:00.0000000Z", "b3"),
    ])
    .await;
    let Some(s) = setup(
        "library_episode_without_air_date_gives_no_stream",
        &tvdb,
        &tmdb,
        &x,
        Some(&jelly),
    )
    .await
    else {
        return;
    };
    let (status, body) = meta(&s.app, &s.key, "tmdb:4629").await;
    let enemy = stream_files(&s.app, &s.key, "tmdb:4629:tmdb:46292").await;
    let emancipation = stream_files(&s.app, &s.key, "tmdb:4629:tmdb:46293").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let available: Vec<bool> = body["meta"]["videos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["available"].as_bool().unwrap())
        .collect();
    assert_eq!(available, [true, false, true]);
    assert!(enemy.is_empty(), "{enemy:?}");
    assert_eq!(emancipation, ["b3.mkv"]);
}

// --- IMDb ids from Tivio's own catalogs (Fehlermeldung tt0203259) ---------

/// "Law & Order: Special Victims Unit": the search gives `tt0203259`
/// (TMDB's `external_ids` of 2734), but TMDB's IMDb lookup (`/3/find`)
/// does not find it again.
const SVU_IMDB: &str = "tt0203259";
const SVU_TMDB: u64 = 2734;

/// TMDB's series search for `query` with one hit `tmdb`, whose
/// `external_ids` name `imdb` and `tvdb`; `/3/find/{imdb}` finds nothing.
async fn mount_search_hit(tmdb: &MockServer, query: &str, id: u64, imdb: &str, tvdb: Option<u64>) {
    Mock::given(method("GET"))
        .and(path("/3/search/tv"))
        .and(query_param("query", query))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": id, "name": format!("Serie {id}"), "first_air_date": "1999-09-20"}
        ]})))
        .mount(tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{id}/external_ids")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": id, "imdb_id": imdb, "tvdb_id": tvdb})),
        )
        .mount(tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{imdb}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [], "movie_results": []})),
        )
        .mount(tmdb)
        .await;
}

/// The ids the series search catalog gives for `query` (URL-encoded).
async fn search_ids(app: &Router, key: &str, query: &str) -> Vec<String> {
    let req = Request::builder()
        .uri(format!(
            "/addon/{key}/catalog/series/tivio-search/search={query}.json"
        ))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["metas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect()
}

async fn forget_tmdb_ids(pool: &PgPool, ids: &[u64]) {
    for id in ids {
        sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = $1")
            .bind(*id as i64)
            .execute(pool)
            .await
            .unwrap();
    }
}

/// The `tt…` id the search gives resolves like the TMDB id it came from,
/// also when TVDB's remote-id search fails for it (an error status): the
/// mapping the catalog stored (TMDB's `external_ids`: IMDb and TVDB id)
/// names the series. The answer carries the IMDb id.
#[tokio::test]
async fn search_imdb_id_resolves_when_tvdb_remote_id_fails() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{SVU_IMDB}")))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tvdb)
        .await;
    mount_search_hit(&tmdb, "Law Order Special", SVU_TMDB, SVU_IMDB, Some(SG1)).await;
    let x = xtream(SVU_TMDB, 1).await;
    let Some(s) = setup(
        "search_imdb_id_resolves_when_tvdb_remote_id_fails",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    forget_tmdb_ids(&s.pool, &[SVU_TMDB]).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let ids = search_ids(&s.app, &s.key, "Law%20Order%20Special").await;
    let (by_tmdb, by_tmdb_body) = meta(&s.app, &s.key, "tmdb:2734").await;
    let (status, body) = meta(&s.app, &s.key, SVU_IMDB).await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    // TVDB's remote-id search was asked (and failed) before the mapping.
    let remote_asked = tvdb
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == format!("/search/remoteid/{SVU_IMDB}"))
        .count();
    assert_eq!(remote_asked, 1);
    assert_eq!(ids, [SVU_IMDB]);
    assert_eq!(by_tmdb, StatusCode::OK, "{by_tmdb_body}");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], SVU_IMDB);
    assert_eq!(body["meta"]["imdb_id"], SVU_IMDB);
    assert_eq!(
        video_ids(&body),
        [
            "tt0203259:tvdb:85750",
            "tt0203259:tvdb:85751",
            "tt0203259:tvdb:85752",
            "tt0203259:tvdb:85753"
        ]
    );
    assert_eq!(body["meta"]["behaviorHints"]["tivio"]["order"], "aired");
}

/// TVDB's remote-id search names a series TVDB then does not know (404 for
/// its details) and TMDB's `/3/find` finds nothing: the stored mapping of
/// the search names the series TVDB does know.
#[tokio::test]
async fn search_imdb_id_resolves_when_tvdb_remote_id_is_stale() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0203260"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"series": {"id": 999_999_901u64}}]})),
        )
        .mount(&tvdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/series/999999901/extended"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&tvdb)
        .await;
    mount_search_hit(&tmdb, "Stale Remote", 27342, "tt0203260", Some(SG1)).await;
    let x = xtream(27342, 1).await;
    let Some(s) = setup(
        "search_imdb_id_resolves_when_tvdb_remote_id_is_stale",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    forget_tmdb_ids(&s.pool, &[27342]).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let ids = search_ids(&s.app, &s.key, "Stale%20Remote").await;
    let (status, body) = meta(&s.app, &s.key, "tt0203260").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(ids, ["tt0203260"]);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], "tt0203260");
    assert_eq!(video_ids(&body)[0], "tt0203260:tvdb:85750");
}

/// A series neither TVDB nor TMDB's `/3/find` knows by its IMDb id, but the
/// search found it at TMDB (without TVDB id): TMDB's list by the stored
/// mapping, with the IMDb id.
#[tokio::test]
async fn search_imdb_id_without_tvdb_gets_tmdb_list() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0203261"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&tvdb)
        .await;
    mount_search_hit(&tmdb, "Nur TMDB", 27343, "tt0203261", None).await;
    series(
        &tmdb,
        27343,
        json!({"name": "Nur bei TMDB", "external_ids": {"imdb_id": "tt0203261", "tvdb_id": null}}),
        json!([{"id": 273431, "season_number": 1, "episode_number": 1, "name": "Eins",
                "air_date": "2020-01-01"}]),
    )
    .await;
    let x = xtream(27343, 1).await;
    let Some(s) = setup(
        "search_imdb_id_without_tvdb_gets_tmdb_list",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    forget_tmdb_ids(&s.pool, &[27343]).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let ids = search_ids(&s.app, &s.key, "Nur%20TMDB").await;
    let (status, body) = meta(&s.app, &s.key, "tt0203261").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(ids, ["tt0203261"]);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["id"], "tt0203261");
    assert_eq!(body["meta"]["imdb_id"], "tt0203261");
    assert_eq!(video_ids(&body), ["tt0203261:tmdb:273431"]);
    assert_eq!(body["meta"]["behaviorHints"], tmdb_hints());
}

/// TVDB's remote-id search names a series TVDB knows: that series, even
/// when the mapping the search stored names another TVDB id (TMDB's
/// `external_ids`). A `tt…` series found so far keeps its episode ids.
#[tokio::test]
async fn imdb_series_remote_id_wins_over_stored_mapping() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    const OTHER: u64 = 999_999_902;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0203262"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"series": {"id": SG1}}]})),
        )
        .mount(&tvdb)
        .await;
    // The other series TVDB knows as well (one episode).
    Mock::given(method("GET"))
        .and(path(format!("/series/{OTHER}/extended")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "id": OTHER, "name": "Andere Serie", "seasonTypes": [{"type": "default"}]
        }})))
        .mount(&tvdb)
        .await;
    for order in ["default", "dvd", "absolute"] {
        let eps = if order == "default" {
            json!([{"id": 990_001, "seasonNumber": 1, "number": 1, "name": "Eins"}])
        } else {
            json!([])
        };
        Mock::given(method("GET"))
            .and(path_regex(format!("^/series/{OTHER}/episodes/{order}/")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": {"episodes": eps}, "links": {"next": null}})),
            )
            .mount(&tvdb)
            .await;
    }
    mount_search_hit(&tmdb, "Zwei Zuordnungen", 27344, "tt0203262", Some(OTHER)).await;
    let x = xtream(27344, 1).await;
    let Some(s) = setup(
        "imdb_series_remote_id_wins_over_stored_mapping",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    forget_tmdb_ids(&s.pool, &[27344]).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let ids = search_ids(&s.app, &s.key, "Zwei%20Zuordnungen").await;
    let (status, body) = meta(&s.app, &s.key, "tt0203262").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    tivio::series_order::forget(OTHER);
    assert_eq!(ids, ["tt0203262"]);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(video_ids(&body)[0], "tt0203262:tvdb:85750");
}

/// TVDB's remote-id search fails and no other way finds a TVDB series
/// (no stored mapping, TMDB names no TVDB id): no answer (503), never
/// TMDB's list, although TMDB has one (the ids must not flip).
#[tokio::test]
async fn imdb_series_remote_id_failure_without_tvdb_is_no_tmdb_list() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0203263"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tvdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt0203263"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": 27345}], "movie_results": []})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/27345/external_ids"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"imdb_id": "tt0203263", "tvdb_id": null})),
        )
        .mount(&tmdb)
        .await;
    series(
        &tmdb,
        27345,
        json!({"name": "Nur TMDB", "external_ids": {"imdb_id": "tt0203263", "tvdb_id": null}}),
        json!([{"id": 273451, "season_number": 1, "episode_number": 1, "name": "Eins",
                "air_date": "2020-01-01"}]),
    )
    .await;
    let x = xtream(27345, 1).await;
    let Some(s) = setup(
        "imdb_series_remote_id_failure_without_tvdb_is_no_tmdb_list",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    forget_tmdb_ids(&s.pool, &[27345]).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, "tt0203263").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

// --- Stored mappings used early, dead ends skipped (Zeitlimit Teil 3/4) ----

/// Stores the mapping a catalog would have stored: series `tmdb` with IMDb
/// id `imdb` and TVDB id `tvdb`, checked now or (`stale`) 31 days ago, so
/// TMDB is asked again for it.
async fn store_mapping(pool: &PgPool, tmdb: u64, imdb: &str, tvdb: Option<u64>, stale: bool) {
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE kind = 'series' AND (tmdb = $1 OR imdb = $2)")
        .bind(tmdb as i64)
        .bind(imdb)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, tvdb, checked_at)
         VALUES ('series', $1, $2, $3,
                 CASE WHEN $4 THEN now() - interval '31 days' ELSE now() END)",
    )
    .bind(tmdb as i64)
    .bind(imdb)
    .bind(tvdb.map(|t| t as i64))
    .bind(stale)
    .execute(pool)
    .await
    .unwrap();
}

/// How often `server` was asked for `wanted`.
async fn asked(server: &MockServer, wanted: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == wanted)
        .count()
}

/// TVDB's remote-id search is slow (3 s): the stored mapping names the
/// TVDB series, so its list comes well within the budget, without waiting
/// for the search, with the same episode ids the search would give.
#[tokio::test]
async fn imdb_series_slow_remote_id_uses_stored_tvdb() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0203264"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"series": {"id": SG1}}]}))
                .set_delay(std::time::Duration::from_secs(3)),
        )
        .mount(&tvdb)
        .await;
    let x = xtream(27346, 1).await;
    let Some(s) = setup(
        "imdb_series_slow_remote_id_uses_stored_tvdb",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    store_mapping(&s.pool, 27346, "tt0203264", Some(SG1), false).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let started = std::time::Instant::now();
    let (status, body) = meta(&s.app, &s.key, "tt0203264").await;
    let took = started.elapsed();
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    forget_tmdb_ids(&s.pool, &[27346]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        took < std::time::Duration::from_millis(2500),
        "took {took:?}"
    );
    assert_eq!(
        video_ids(&body),
        [
            "tt0203264:tvdb:85750",
            "tt0203264:tvdb:85751",
            "tt0203264:tvdb:85752",
            "tt0203264:tvdb:85753"
        ]
    );
}

/// The stored mapping names a TMDB series TMDB no longer knows (404, no
/// TVDB id stored): TMDB's IMDb lookup (`/3/find`) is the next way, its
/// series' TVDB id gives TVDB's list.
#[tokio::test]
async fn imdb_series_stored_tmdb_unknown_asks_find() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt0203265"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&tvdb)
        .await;
    // 27349 is unknown to TMDB (no mock: 404).
    Mock::given(method("GET"))
        .and(path("/3/find/tt0203265"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": 27350}], "movie_results": []})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/27350/external_ids"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"imdb_id": "tt0203265", "tvdb_id": SG1})),
        )
        .mount(&tmdb)
        .await;
    let x = xtream(27350, 1).await;
    let Some(s) = setup(
        "imdb_series_stored_tmdb_unknown_asks_find",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    forget_tmdb_ids(&s.pool, &[27350]).await;
    store_mapping(&s.pool, 27349, "tt0203265", None, true).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, "tt0203265").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    forget_tmdb_ids(&s.pool, &[27349, 27350]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(asked(&tmdb, "/3/find/tt0203265").await >= 1);
    assert_eq!(video_ids(&body)[0], "tt0203265:tvdb:85750");
}

/// Without TVDB: the stored mapping names a TMDB series TMDB does not know
/// (404 for its details); TMDB's IMDb lookup names the series, whose list
/// is served.
#[tokio::test]
async fn tmdb_list_stored_tmdb_unknown_asks_find() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/3/find/tt0203266"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": 27348}], "movie_results": []})),
        )
        .mount(&tmdb)
        .await;
    series(
        &tmdb,
        27348,
        json!({"name": "Gefunden", "external_ids": {"imdb_id": "tt0203266", "tvdb_id": null}}),
        json!([{"id": 273481, "season_number": 1, "episode_number": 1, "name": "Eins",
                "air_date": "2020-01-01"}]),
    )
    .await;
    let x = xtream(27348, 1).await;
    let Some(s) = setup(
        "tmdb_list_stored_tmdb_unknown_asks_find",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    store_mapping(&s.pool, 27347, "tt0203266", None, false).await;
    let (status, body) = meta(&s.app, &s.key, "tt0203266").await;
    forget_tmdb_ids(&s.pool, &[27347, 27348]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(asked(&tmdb, "/3/find/tt0203266").await, 1);
    assert_eq!(video_ids(&body), ["tt0203266:tmdb:273481"]);
}

/// The database failing while TMDB's key is read is no "no key" (404 for a
/// series TMDB has): unavailable (503).
#[tokio::test]
async fn tmdb_key_db_error_is_unavailable() {
    let _lock = LOCK.lock().await;
    let Some(url) = common::db_url("tmdb_key_db_error_is_unavailable") else {
        return;
    };
    tivio::series_meta::forget_all();
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    // No `TMDB_API_KEY`: only Root's key, which cannot be read.
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        None,
        "http://127.0.0.1:9/".parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.db.close().await;
    let profile = ProfileRef {
        user_id: uuid::Uuid::new_v4(),
        profile_index: 1,
    };
    let key = tivio::series_meta::SeriesKey::parse("tmdb:999004").unwrap();
    let result = tivio::series_meta_tmdb::build(&state, &key, profile).await;
    assert_eq!(
        result.err(),
        Some(tivio::series_meta::MetaError::Unavailable)
    );
}

/// `GET /addon/{key}/stream/series/{id}.json` as it is: status,
/// `Retry-After`, body (`Null` when empty).
async fn stream_answer(app: &Router, key: &str, id: &str) -> (StatusCode, Option<String>, Value) {
    let req = Request::builder()
        .uri(format!("/addon/{key}/stream/series/{id}.json"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let retry = resp
        .headers()
        .get(axum::http::header::RETRY_AFTER)
        .map(|v| v.to_str().unwrap().to_owned());
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        retry,
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    )
}

/// TMDB series `tmdb` with one episode (`tmdb * 10 + 1`, S1E1) whose season
/// list comes after `delay`.
async fn slow_series(server: &MockServer, tmdb: u64, delay: std::time::Duration) {
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb}")))
        .and(query_param("language", "de-DE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": tmdb, "name": "Langsam", "first_air_date": "2021-03-01",
            "seasons": [{"season_number": 1}],
            "external_ids": {"imdb_id": null, "tvdb_id": null}
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb}/season/1")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"episodes": [
                    {"id": tmdb * 10 + 1, "season_number": 1, "episode_number": 1,
                     "name": "Eins", "air_date": "2021-03-01", "runtime": 30}
                ]}))
                .set_delay(delay),
        )
        .mount(server)
        .await;
}

async fn requests_to(server: &MockServer, p: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == p)
        .count()
}

/// The stream answer of `id`, asked again while it is `503` (at most 30 s).
async fn poll_streams(app: &Router, key: &str, id: &str) -> (StatusCode, Value) {
    let started = std::time::Instant::now();
    loop {
        let (status, _, body) = stream_answer(app, key, id).await;
        if status != StatusCode::SERVICE_UNAVAILABLE
            || started.elapsed() > std::time::Duration::from_secs(30)
        {
            return (status, body);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// TMDB's list slower than the budget for a `tmdb:` video id: `503` with
/// `Retry-After` (not cached as a failure); the lookup goes on in the
/// background, and the next request gets the streams. Two requests at once
/// share one lookup (one season request).
#[tokio::test]
async fn slow_tmdb_list_goes_on_in_the_background() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    // Past the budget (4 s), within TMDB's own request limit (5 s).
    let slow = std::time::Duration::from_millis(4200);
    slow_series(&tmdb, 7102, slow).await;
    let x = xtream(7102, 1).await;
    let Some(s) = setup(
        "slow_tmdb_list_goes_on_in_the_background",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    let id = "tmdb:7102:tmdb:71021";
    let (first, second) = tokio::join!(
        stream_answer(&s.app, &s.key, id),
        stream_answer(&s.app, &s.key, id)
    );
    let (status, body) = poll_streams(&s.app, &s.key, id).await;
    let seasons = requests_to(&tmdb, "/3/tv/7102/season/1").await;
    for (status, retry, body) in [first, second] {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(retry.as_deref(), Some("5"));
        assert_eq!(body, Value::Null);
    }
    assert_eq!(status, StatusCode::OK, "{body}");
    let urls: Vec<&str> = body["streams"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["url"].as_str())
        .collect();
    assert!(urls.len() == 1 && urls[0].ends_with("/9001.mkv"), "{body}");
    // One lookup for both requests and the polls after them.
    assert_eq!(seasons, 1);
}

/// TMDB does not know the series: cached as an answer, as before (TMDB is
/// asked once for two requests).
#[tokio::test]
async fn unknown_tmdb_series_is_cached() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    Mock::given(method("GET"))
        .and(path("/3/tv/7104"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"status_code": 34})))
        .mount(&tmdb)
        .await;
    let x = xtream(7104, 1).await;
    let Some(s) = setup("unknown_tmdb_series_is_cached", &tvdb, &tmdb, &x, None).await else {
        return;
    };
    let (one, _) = meta(&s.app, &s.key, "tmdb:7104").await;
    let (two, _) = meta(&s.app, &s.key, "tmdb:7104").await;
    assert_eq!(one, StatusCode::NOT_FOUND);
    assert_eq!(two, StatusCode::NOT_FOUND);
    assert_eq!(requests_to(&tmdb, "/3/tv/7104").await, 1);
}

/// Past the budget with every place in the background taken: no outcome,
/// so `503` for every request waiting (never an empty list), nothing
/// cached; with a last good list, that list.
#[tokio::test]
async fn slow_tmdb_list_without_a_place_in_the_background() {
    let _lock = LOCK.lock().await;
    let (tvdb, tmdb) = (tvdb_server().await, tmdb_server().await);
    let slow = std::time::Duration::from_millis(4200);
    slow_series(&tmdb, 7108, slow).await;
    // 7109: the first season list at once, every later one slow.
    Mock::given(method("GET"))
        .and(path("/3/tv/7109/season/1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"episodes": [
                {"id": 71091, "season_number": 1, "episode_number": 1,
                 "name": "Eins", "air_date": "2021-03-01", "runtime": 30}
            ]})),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&tmdb)
        .await;
    slow_series(&tmdb, 7109, slow).await;
    let x = xtream_of(&[7108, 7109]).await;
    let Some(s) = setup(
        "slow_tmdb_list_without_a_place_in_the_background",
        &tvdb,
        &tmdb,
        &x,
        None,
    )
    .await
    else {
        return;
    };
    let (good, _) = meta(&s.app, &s.key, "tmdb:7109").await;
    tivio::series_meta_tmdb::expire_fresh("tmdb:7109");

    let held = tivio::series_meta_tmdb::hold_continuations();
    // The second request joins a second later: its own deadline is past the
    // lookup's, so it sees the lookup end without an outcome.
    let later = |id: &'static str| {
        let (app, key) = (s.app.clone(), s.key.clone());
        async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            stream_answer(&app, &key, id).await
        }
    };
    let id = "tmdb:7108:tmdb:71081";
    let (first, second) = tokio::join!(stream_answer(&s.app, &s.key, id), later(id));
    let stale_id = "tmdb:7109:tmdb:71091";
    let (stale, stale_joined) =
        tokio::join!(stream_answer(&s.app, &s.key, stale_id), later(stale_id));
    drop(held);

    assert_eq!(good, StatusCode::OK);
    for (status, retry, body) in [first, second] {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(retry.as_deref(), Some("5"));
    }
    // The last good list: the stream as before.
    for (status, _, body) in [stale, stale_joined] {
        assert_eq!(status, StatusCode::OK, "{body}");
        let urls: Vec<&str> = body["streams"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["url"].as_str())
            .collect();
        assert!(urls.len() == 1 && urls[0].ends_with("/9001.mkv"), "{body}");
    }
}
