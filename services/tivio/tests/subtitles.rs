//! Subtitles from OpenSubtitles v3 (`tivio::subtitles`, the add-on's
//! `subtitles` resource): the language filter, the id translation, the
//! cache, failures as an empty list and Root's switch.
//!
//! The upstream is a wiremock server. The tests that go through the add-on
//! route share global rows (TVDB access, switch): they run one at a time
//! ([`LOCK`]).

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::net::NetPolicy;
use tivio::subtitles::Upstream;
use tivio::tivio_keys::{self, TVDB_APIKEY, TVDB_PIN};
use tivio::tivio_settings::{self, SERVE_SUBTITLES, SUBTITLE_LANGUAGES};
use tower::ServiceExt;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
/// Stargate SG-1 at TVDB and IMDb.
const SG1: u64 = 72449;
const SG1_IMDB: &str = "tt0118480";
/// The pilot as one double episode on the DVDs.
const PILOT_DVD: u64 = 7497869;
/// "The Enemy Within": aired S1E3, DVD S1E2.
const ENEMY: u64 = 85752;
/// A series TMDB knows with an IMDb id (no TVDB) and one without.
const LOCAL_IMDB: &str = "tt7777777";
const LOCAL_TMDB: u64 = 7001;
const NO_IMDB_TMDB: u64 = 7002;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

/// `n` subtitles of `lang`, ids `<lang>-<i>`, URLs at the upstream's hosts.
fn many(lang: &str, n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            json!({"id": format!("{lang}-{i}"), "lang": lang,
                   "url": format!("https://subs.example/{lang}/{i}.srt"),
                   "SubEncoding": "UTF-8"})
        })
        .collect()
}

fn answer(subtitles: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"subtitles": subtitles}))
}

/// A state without database whose subtitles come from `upstream`.
fn state_for(upstream: &MockServer) -> tivio::AppState {
    let mut state = common::lazy_state("http://127.0.0.1:9");
    state.subtitles = Arc::new(Upstream::new(
        &upstream.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state
}

#[tokio::test]
async fn list_filters_languages() {
    let upstream = MockServer::start().await;
    let mut all = many("eng", 12);
    all.extend(many("ger", 2));
    all.extend(many("fre", 1));
    all.extend(many("ita", 3));
    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt0111161.json"))
        .respond_with(answer(all))
        .mount(&upstream)
        .await;
    let state = state_for(&upstream);

    let out = tivio::subtitles::list(&state, "movie", "tt0111161", "", &names(&["de", "en"])).await;
    let list = out["subtitles"].as_array().unwrap();
    let langs: Vec<&str> = list.iter().map(|s| s["lang"].as_str().unwrap()).collect();
    // The chosen languages in their order, at most ten each, nothing else.
    assert_eq!(langs.iter().filter(|l| **l == "ger").count(), 2);
    assert_eq!(langs.iter().filter(|l| **l == "eng").count(), 10);
    assert_eq!(list.len(), 12);
    assert_eq!(&langs[..2], ["ger", "ger"]);
    // Upstream URLs unchanged, only id, lang and url handed on.
    assert_eq!(
        list[0],
        json!({"id": "ger-0", "lang": "ger", "url": "https://subs.example/ger/0.srt"})
    );

    let only_fr = tivio::subtitles::list(&state, "movie", "tt0111161", "", &names(&["fr"])).await;
    assert_eq!(only_fr["subtitles"].as_array().unwrap().len(), 1);
    let none = tivio::subtitles::list(&state, "movie", "tt0111161", "", &[]).await;
    assert_eq!(none, json!({"subtitles": []}));
}

#[tokio::test]
async fn extra_is_passed_to_the_upstream() {
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(
            "/subtitles/series/tt0118480:1:3/videoHash=abc&videoSize=12.json",
        ))
        .respond_with(answer(many("eng", 1)))
        .expect(1)
        .mount(&upstream)
        .await;
    let state = state_for(&upstream);
    let out = tivio::subtitles::list(
        &state,
        "series",
        "tt0118480:1:3",
        "videoHash=abc&videoSize=12",
        &names(&["en"]),
    )
    .await;
    assert_eq!(out["subtitles"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn upstream_down_is_empty_200() {
    // Nothing listens: no 5xx, an empty list.
    let mut state = common::lazy_state("http://127.0.0.1:9");
    state.subtitles = Arc::new(Upstream::new(
        &"http://127.0.0.1:9".parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let out = tivio::subtitles::list(&state, "movie", "tt0111161", "", &names(&["en"])).await;
    assert_eq!(out, json!({"subtitles": []}));

    // An error status and an answer that is no list: the same.
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt0000001.json"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt0000002.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&upstream)
        .await;
    let state = state_for(&upstream);
    for id in ["tt0000001", "tt0000002"] {
        let out = tivio::subtitles::list(&state, "movie", id, "", &names(&["en"])).await;
        assert_eq!(out, json!({"subtitles": []}), "{id}");
    }
}

#[tokio::test]
async fn cached_second_call_no_upstream() {
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt0111161.json"))
        .respond_with(answer(many("eng", 2)))
        .expect(1)
        .mount(&upstream)
        .await;
    let state = state_for(&upstream);
    let first = tivio::subtitles::list(&state, "movie", "tt0111161", "", &names(&["en"])).await;
    let second = tivio::subtitles::list(&state, "movie", "tt0111161", "", &names(&["en"])).await;
    assert_eq!(first, second);
    assert_eq!(first["subtitles"].as_array().unwrap().len(), 2);
    // Another language choice reads the same cached answer.
    let other = tivio::subtitles::list(&state, "movie", "tt0111161", "", &names(&["de"])).await;
    assert_eq!(other, json!({"subtitles": []}));
    assert_eq!(upstream.received_requests().await.unwrap().len(), 1);
}

// --- The add-on route ---------------------------------------------------------

fn aired_s1() -> Vec<(u64, u32, u32)> {
    vec![(85750, 1, 1), (85751, 1, 2), (ENEMY, 1, 3), (85753, 1, 4)]
}

fn dvd_s1() -> Vec<(u64, u32, u32)> {
    vec![(PILOT_DVD, 1, 1), (ENEMY, 1, 2), (85753, 1, 3)]
}

fn tvdb_list(episodes: &[(u64, u32, u32)]) -> ResponseTemplate {
    let eps: Vec<Value> = episodes
        .iter()
        .map(|(id, s, n)| {
            json!({"id": id, "seasonNumber": s, "number": n, "name": format!("Folge {id}"),
                   "overview": "Text.", "aired": "1997-08-01", "runtime": 44})
        })
        .collect();
    ResponseTemplate::new(200)
        .set_body_json(json!({"data": {"episodes": eps}, "links": {"next": null}}))
}

/// TVDB knowing SG-1 in aired and DVD order.
async fn tvdb_server() -> MockServer {
    tvdb_server_slow(std::time::Duration::ZERO).await
}

/// [`tvdb_server`] whose episode lists answer after `delay`.
async fn tvdb_server_slow(delay: std::time::Duration) -> MockServer {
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
        .and(path(format!("/series/{SG1}/extended")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "id": SG1, "name": "Stargate SG-1", "overview": "A team.", "year": "1997",
            "image": "https://artworks.thetvdb.com/banners/posters/72449-1.jpg",
            "genres": [{"name": "Science Fiction"}],
            "remoteIds": [{"id": SG1_IMDB, "sourceName": "IMDB"}],
            "seasonTypes": [{"type": "default"}, {"type": "dvd"}, {"type": "absolute"}]
        }})))
        .mount(&server)
        .await;
    for lang in ["deu", "eng"] {
        for (order, list) in [("default", aired_s1()), ("dvd", dvd_s1())] {
            Mock::given(method("GET"))
                .and(path(format!("/series/{SG1}/episodes/{order}/{lang}")))
                .and(query_param("page", "0"))
                .respond_with(tvdb_list(&list).set_delay(delay))
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path(format!("/series/{SG1}/episodes/absolute/{lang}")))
            .respond_with(tvdb_list(&[]))
            .mount(&server)
            .await;
    }
    server
}

/// TMDB knowing [`LOCAL_TMDB`] (IMDb id, no TVDB id) and [`NO_IMDB_TMDB`]
/// (neither), season 1 only, in German.
async fn tmdb_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{LOCAL_IMDB}")))
        .and(query_param("external_source", "imdb_id"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"tv_results": [{"id": LOCAL_TMDB}], "movie_results": []})),
        )
        .mount(&server)
        .await;
    for (tmdb, imdb, episodes) in [
        (
            LOCAL_TMDB,
            json!(LOCAL_IMDB),
            json!([
                {"id": 70011, "season_number": 1, "episode_number": 1, "name": "Anfang",
                 "air_date": "2020-01-05", "runtime": 31},
                {"id": 70012, "season_number": 1, "episode_number": 2, "name": "Weiter",
                 "air_date": "2020-01-12", "runtime": 31}
            ]),
        ),
        (
            NO_IMDB_TMDB,
            Value::Null,
            json!([
                {"id": 70021, "season_number": 1, "episode_number": 1, "name": "Eins",
                 "air_date": "2021-01-05", "runtime": 31}
            ]),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/3/tv/{tmdb}")))
            .and(query_param("language", "de-DE"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": tmdb, "name": "Serie", "first_air_date": "2020-01-05",
                "seasons": [{"season_number": 1}],
                "external_ids": {"imdb_id": imdb, "tvdb_id": null}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/3/tv/{tmdb}/season/1")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": episodes})))
            .mount(&server)
            .await;
    }
    server
}

/// A Jellyfin that holds nothing: the profile needs a source for its key.
async fn empty_jellyfin() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": []})))
        .mount(&server)
        .await;
    server
}

struct Setup {
    app: Router,
    key: String,
    pool: PgPool,
}

async fn setup(
    test: &str,
    tvdb: &MockServer,
    tmdb: &MockServer,
    jelly: &MockServer,
    upstream: &MockServer,
    tvdb_key: bool,
) -> Option<Setup> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        format!("{}/", tmdb.uri()).parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    state.subtitles = Arc::new(Upstream::new(
        &upstream.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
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
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = $1")
        .bind(SUBTITLE_LANGUAGES)
        .execute(&pool)
        .await
        .unwrap();
    tivio::series_order::forget(SG1);
    tivio::series_meta::forget_all();
    {
        let mut conn = pool.acquire().await.unwrap();
        tivio_keys::set_in(&mut conn, &KEY, TVDB_APIKEY, tvdb_key.then_some("tvdb-key"))
            .await
            .unwrap();
        tivio_keys::set_in(&mut conn, &KEY, TVDB_PIN, None)
            .await
            .unwrap();
    }
    let (owner, _) = common::create_user(&url).await;
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    add_jellyfin(&pool, profile, jelly).await;
    let addon: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(profile.user_id)
    .bind(i32::from(profile.profile_index))
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = addon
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

async fn add_jellyfin(pool: &PgPool, profile: ProfileRef, server: &MockServer) {
    let actor = Actor::User(profile.user_id);
    let source = db::create_source(
        pool,
        &KEY,
        &actor,
        Some(profile.user_id),
        NewSource {
            kind: SourceType::Jellyfin,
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
    let credential = AccessCredential::Jellyfin {
        user_id: "u1".into(),
        token: "JT".into(),
    };
    let access = db::create_access(pool, &KEY, &actor, source.id, "zugang", &credential)
        .await
        .unwrap();
    db::grant_access(pool, &actor, access, profile.user_id)
        .await
        .unwrap();
    db::assign_profile(pool, PUBLIC_URL, &actor, profile, access)
        .await
        .unwrap();
}

async fn set_serve(pool: &PgPool, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio_settings::set_in(&mut conn, SERVE_SUBTITLES, on)
        .await
        .unwrap();
}

/// `GET {uri}`: status and body (`Null` when it is no JSON).
async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

fn requested(requests: &[wiremock::Request]) -> Vec<String> {
    requests.iter().map(|r| r.url.path().to_owned()).collect()
}

#[tokio::test]
async fn switch_off_no_resource() {
    let _turn = LOCK.lock().await;
    let (tvdb, tmdb, jelly, upstream) = (
        tvdb_server().await,
        tmdb_server().await,
        empty_jellyfin().await,
        MockServer::start().await,
    );
    Mock::given(method("GET"))
        .respond_with(answer(many("eng", 1)))
        .mount(&upstream)
        .await;
    let Some(s) = setup(
        "switch_off_no_resource",
        &tvdb,
        &tmdb,
        &jelly,
        &upstream,
        true,
    )
    .await
    else {
        return;
    };
    let has_resource = |manifest: &Value| {
        manifest["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "subtitles")
    };

    set_serve(&s.pool, false).await;
    let (status, manifest) = get(&s.app, &format!("/addon/{}/manifest.json", s.key)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!has_resource(&manifest), "{manifest}");
    let uri = format!("/addon/{}/subtitles/movie/tt0111161.json", s.key);
    assert_eq!(
        get(&s.app, &uri).await,
        (StatusCode::OK, json!({"subtitles": []}))
    );
    assert!(upstream.received_requests().await.unwrap().is_empty());

    set_serve(&s.pool, true).await;
    let (_, manifest) = get(&s.app, &format!("/addon/{}/manifest.json", s.key)).await;
    assert!(has_resource(&manifest), "{manifest}");
    // Independent of the info switch (off here, as by default).
    let (status, body) = get(&s.app, &uri).await;
    assert_eq!(status, StatusCode::OK);
    // Default languages de and en: the English one is there.
    assert_eq!(body["subtitles"].as_array().unwrap().len(), 1, "{body}");
    // An unknown key and another type get the empty list.
    for uri in [
        "/addon/nope/subtitles/movie/tt0111161.json".to_owned(),
        format!("/addon/{}/subtitles/tv/tt0111161.json", s.key),
        format!("/addon/{}/subtitles/movie/tmdb:5.json", s.key),
    ] {
        assert_eq!(
            get(&s.app, &uri).await,
            (StatusCode::OK, json!({"subtitles": []})),
            "{uri}"
        );
    }
    // With an extra segment.
    let (_, body) = get(
        &s.app,
        &format!(
            "/addon/{}/subtitles/movie/tt0111161/videoHash=abc.json",
            s.key
        ),
    )
    .await;
    assert_eq!(body["subtitles"].as_array().unwrap().len(), 1, "{body}");
    set_serve(&s.pool, false).await;
}

#[tokio::test]
async fn tvdb_episode_id_translated_to_aired_triplet() {
    let _turn = LOCK.lock().await;
    let (tvdb, tmdb, jelly, upstream) = (
        tvdb_server().await,
        tmdb_server().await,
        empty_jellyfin().await,
        MockServer::start().await,
    );
    Mock::given(method("GET"))
        .respond_with(answer(many("ger", 1)))
        .mount(&upstream)
        .await;
    let Some(s) = setup(
        "tvdb_episode_id_translated_to_aired_triplet",
        &tvdb,
        &tmdb,
        &jelly,
        &upstream,
        true,
    )
    .await
    else {
        return;
    };
    set_serve(&s.pool, true).await;
    // The library counts in DVD order: the episode is S1E2 there, S1E3 aired.
    tivio::series_order::set_override(&s.pool, SG1, Some(tivio::series_order::Order::Dvd))
        .await
        .unwrap();
    let sub = |id: &str| format!("/addon/{}/subtitles/series/{id}.json", s.key);
    let n = |body: &Value| body["subtitles"].as_array().unwrap().len();

    let (_, body) = get(&s.app, &sub(&format!("{SG1_IMDB}:tvdb:{ENEMY}"))).await;
    assert_eq!(n(&body), 1, "{body}");
    // The series by its TVDB number: the same episode.
    let (_, body) = get(&s.app, &sub(&format!("tvdb:{SG1}:tvdb:{ENEMY}"))).await;
    assert_eq!(n(&body), 1, "{body}");
    // An IMDb episode id goes through unchanged (colons encoded or not).
    let (_, body) = get(&s.app, &sub("tt0118480:1:4")).await;
    assert_eq!(n(&body), 1, "{body}");
    let (_, body) = get(&s.app, &sub("tt0118480%3A1%3A5")).await;
    assert_eq!(n(&body), 1, "{body}");
    // The DVD double episode has no aired number: nothing to ask.
    let (_, body) = get(&s.app, &sub(&format!("{SG1_IMDB}:tvdb:{PILOT_DVD}"))).await;
    assert_eq!(n(&body), 0, "{body}");
    // A malformed or unknown id too.
    for id in [
        "tvdb:1:2",
        "tt0118480:tvdb:1",
        "nonsense",
        "tt0118480:tvdb:x",
    ] {
        let (status, body) = get(&s.app, &sub(id)).await;
        assert_eq!((status, n(&body)), (StatusCode::OK, 0), "{id}");
    }

    // The translation is cheap: no library was asked, no list was built.
    assert!(
        jelly.received_requests().await.unwrap().is_empty(),
        "{:?}",
        jelly.received_requests().await
    );
    let mut asked = requested(&upstream.received_requests().await.unwrap());
    asked.sort();
    // Both ids of the same episode share one cached upstream page.
    assert_eq!(
        asked,
        [
            "/subtitles/series/tt0118480:1:3.json",
            "/subtitles/series/tt0118480:1:4.json",
            "/subtitles/series/tt0118480:1:5.json",
        ]
    );
    set_serve(&s.pool, false).await;
}

#[tokio::test]
async fn tmdb_episode_id_uses_tmdb_numbers() {
    let _turn = LOCK.lock().await;
    let (tvdb, tmdb, jelly, upstream) = (
        tvdb_server().await,
        tmdb_server().await,
        empty_jellyfin().await,
        MockServer::start().await,
    );
    Mock::given(method("GET"))
        .respond_with(answer(many("eng", 1)))
        .mount(&upstream)
        .await;
    // No TVDB access: the TMDB list's ids.
    let Some(s) = setup(
        "tmdb_episode_id_uses_tmdb_numbers",
        &tvdb,
        &tmdb,
        &jelly,
        &upstream,
        false,
    )
    .await
    else {
        return;
    };
    set_serve(&s.pool, true).await;
    let sub = |id: &str| format!("/addon/{}/subtitles/series/{id}.json", s.key);
    let n = |body: &Value| body["subtitles"].as_array().unwrap().len();

    let (_, body) = get(&s.app, &sub(&format!("{LOCAL_IMDB}:tmdb:70012"))).await;
    assert_eq!(n(&body), 1, "{body}");
    let (_, body) = get(&s.app, &sub(&format!("tmdb:{LOCAL_TMDB}:tmdb:70011"))).await;
    assert_eq!(n(&body), 1, "{body}");
    // No IMDb number: an empty list, the upstream is not asked.
    let (status, body) = get(&s.app, &sub(&format!("tmdb:{NO_IMDB_TMDB}:tmdb:70021"))).await;
    assert_eq!((status, n(&body)), (StatusCode::OK, 0));
    // An episode the list does not hold.
    let (_, body) = get(&s.app, &sub(&format!("{LOCAL_IMDB}:tmdb:99"))).await;
    assert_eq!(n(&body), 0);

    let mut asked = requested(&upstream.received_requests().await.unwrap());
    asked.sort();
    assert_eq!(
        asked,
        [
            "/subtitles/series/tt7777777:1:1.json",
            "/subtitles/series/tt7777777:1:2.json"
        ]
    );
    set_serve(&s.pool, false).await;
}

#[tokio::test]
async fn slow_tvdb_is_an_empty_list_within_the_budget() {
    let _turn = LOCK.lock().await;
    let (tvdb, tmdb, jelly, upstream) = (
        tvdb_server_slow(std::time::Duration::from_secs(6)).await,
        tmdb_server().await,
        empty_jellyfin().await,
        MockServer::start().await,
    );
    Mock::given(method("GET"))
        .respond_with(answer(many("ger", 1)))
        .mount(&upstream)
        .await;
    let Some(s) = setup(
        "slow_tvdb_is_an_empty_list_within_the_budget",
        &tvdb,
        &tmdb,
        &jelly,
        &upstream,
        true,
    )
    .await
    else {
        return;
    };
    set_serve(&s.pool, true).await;
    let started = std::time::Instant::now();
    let (status, body) = get(
        &s.app,
        &format!(
            "/addon/{}/subtitles/series/{SG1_IMDB}:tvdb:{ENEMY}.json",
            s.key
        ),
    )
    .await;
    assert_eq!((status, body), (StatusCode::OK, json!({"subtitles": []})));
    assert!(started.elapsed() < std::time::Duration::from_millis(3500));
    assert!(upstream.received_requests().await.unwrap().is_empty());
    assert!(jelly.received_requests().await.unwrap().is_empty());
    // Without TVDB access the translation is skipped altogether.
    set_serve(&s.pool, false).await;
}

#[tokio::test]
async fn tmdb_movie_id_uses_the_stored_imdb_mapping() {
    let _turn = LOCK.lock().await;
    let (tvdb, tmdb, jelly, upstream) = (
        tvdb_server().await,
        tmdb_server().await,
        empty_jellyfin().await,
        MockServer::start().await,
    );
    Mock::given(method("GET"))
        .respond_with(answer(many("eng", 1)))
        .mount(&upstream)
        .await;
    let Some(s) = setup(
        "tmdb_movie_id_uses_the_stored_imdb_mapping",
        &tvdb,
        &tmdb,
        &jelly,
        &upstream,
        false,
    )
    .await
    else {
        return;
    };
    set_serve(&s.pool, true).await;
    sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, checked_at)
         VALUES ('movie', 603, 'tt0133093', now())
         ON CONFLICT (kind, tmdb) DO UPDATE SET imdb = 'tt0133093', checked_at = now()",
    )
    .execute(&s.pool)
    .await
    .unwrap();
    let (_, body) = get(
        &s.app,
        &format!("/addon/{}/subtitles/movie/tmdb:603.json", s.key),
    )
    .await;
    assert_eq!(body["subtitles"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(
        requested(&upstream.received_requests().await.unwrap()),
        ["/subtitles/movie/tt0133093.json"]
    );
    // No mapping and nothing to ask: empty, upstream not asked.
    let (_, body) = get(
        &s.app,
        &format!("/addon/{}/subtitles/movie/tmdb:999999.json", s.key),
    )
    .await;
    assert_eq!(body, json!({"subtitles": []}));
    assert_eq!(upstream.received_requests().await.unwrap().len(), 1);
    set_serve(&s.pool, false).await;
}

#[tokio::test]
async fn last_good_is_kept_per_title_not_per_file() {
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt0111161/videoHash=a.json"))
        .respond_with(answer(many("eng", 2)))
        .up_to_n_times(1)
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let state = state_for(&upstream);
    let en = names(&["en"]);
    let first = tivio::subtitles::list(&state, "movie", "tt0111161", "videoHash=a", &en).await;
    assert_eq!(first["subtitles"].as_array().unwrap().len(), 2);
    // Another file of the title while the upstream fails: the last good list.
    let other = tivio::subtitles::list(&state, "movie", "tt0111161", "videoHash=b", &en).await;
    assert_eq!(other, first);
}
