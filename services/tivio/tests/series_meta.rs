//! The add-on's `meta` for series (`/addon/{key}/meta/series/{id}.json`,
//! `tivio::series_meta`): TVDB's episode list in the order of the
//! household's library, every episode with its fixed id
//! `<series id>:tvdb:<episode id>`.
//!
//! The TVDB access is one global row (`tivio.tivio_keys`) and the detection
//! reads every assigned source of the instance: the tests run one at a time
//! ([`LOCK`]) and start without any assignment.

mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType};
use tivio::series_meta::{
    CachedEpisode, FAILURE_TTL, SeriesKey, available_cached_for, cached_episode, cached_for,
    forget_key, video_id,
};
use tivio::tivio_keys::{self, TVDB_APIKEY, TVDB_PIN};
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
/// The pilot's two parts in aired order (placeholder ids).
const PILOT_1: u64 = 85750;
const PILOT_2: u64 = 85751;
/// "Der Feind in seinem Körper": aired S1E3, DVD S1E2.
const ENEMY: u64 = 85752;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn video_ids() {
    assert_eq!(
        video_id(&SeriesKey::Imdb("tt0118480".into()), PILOT_DVD),
        "tt0118480:tvdb:7497869"
    );
    assert_eq!(
        video_id(&SeriesKey::Tvdb(SG1), PILOT_DVD),
        "tvdb:72449:tvdb:7497869"
    );
    assert_eq!(
        SeriesKey::parse("tt0118480"),
        Some(SeriesKey::Imdb("tt0118480".into()))
    );
    assert_eq!(SeriesKey::parse("tvdb:72449"), Some(SeriesKey::Tvdb(SG1)));
    // A series TMDB knows no IMDb id for (Teil C).
    assert_eq!(SeriesKey::parse("tmdb:4629"), Some(SeriesKey::Tmdb(4629)));
    assert_eq!(
        video_id(&SeriesKey::Tmdb(4629), PILOT_DVD),
        "tmdb:4629:tvdb:7497869"
    );
    for bad in [
        "", "tt", "ttx", "tvdb:", "tvdb:0", "tvdb:-1", "tvdb:1:2", "tt1:1:2", "tmdb:", "tmdb:0",
        "tmdb:1:2", "72449",
    ] {
        assert_eq!(SeriesKey::parse(bad), None, "{bad:?}");
    }
}

// --- TVDB with Stargate SG-1 ---------------------------------------------

/// Aired season 1: the pilot in two parts, then 85752.. as E3..E22.
fn aired_s1() -> Vec<(u64, u32, u32)> {
    let mut list = vec![(PILOT_1, 1, 1), (PILOT_2, 1, 2)];
    list.extend((0..20).map(|i| (ENEMY + i, 1, 3 + i as u32)));
    list
}

/// DVD season 1: the double episode, then 85752.. as E2..E21.
fn dvd_s1() -> Vec<(u64, u32, u32)> {
    let mut list = vec![(PILOT_DVD, 1, 1)];
    list.extend((0..20).map(|i| (ENEMY + i, 1, 2 + i as u32)));
    list
}

/// Name, overview, date, runtime of an episode in `lang` (`None`: TVDB has
/// no German name for 85753, the English list fills it).
fn details(id: u64, lang: &str) -> Value {
    let (name, overview, aired, runtime) = match (id, lang) {
        (PILOT_DVD, "deu") => (
            json!("Das Tor zum Universum"),
            json!("Colonel O'Neill kehrt durch das Sternentor zurück."),
            "1997-07-27",
            97,
        ),
        (PILOT_DVD, _) => (
            json!("Children of the Gods"),
            json!("O'Neill returns."),
            "1997-07-27",
            97,
        ),
        (ENEMY, "deu") => (
            json!("Der Feind in seinem Körper"),
            json!("Kawalsky trägt einen Goa'uld in sich."),
            "1997-08-01",
            44,
        ),
        (ENEMY, _) => (
            json!("The Enemy Within"),
            json!("Kawalsky."),
            "1997-08-01",
            44,
        ),
        (85753, "deu") => (Value::Null, Value::Null, "1997-08-08", 44),
        (85753, _) => (
            json!("Emancipation"),
            json!("Carter is kidnapped."),
            "1997-08-08",
            44,
        ),
        (PILOT_1 | PILOT_2, _) => (
            json!("Children of the Gods"),
            json!("Part."),
            "1997-07-27",
            47,
        ),
        (_, "deu") => (
            json!(format!("Folge {id}")),
            json!("Text."),
            "1997-09-01",
            44,
        ),
        _ => (
            json!(format!("Episode {id}")),
            json!("Text."),
            "1997-09-01",
            44,
        ),
    };
    json!({"name": name, "overview": overview, "aired": aired, "runtime": runtime,
           "image": format!("/banners/episodes/72449/{id}.jpg")})
}

fn tvdb_list(episodes: &[(u64, u32, u32)], lang: &str) -> ResponseTemplate {
    let eps: Vec<Value> = episodes
        .iter()
        .map(|(id, s, n)| {
            let mut e = details(*id, lang);
            e["id"] = json!(id);
            e["seasonNumber"] = json!(s);
            e["number"] = json!(n);
            e
        })
        .collect();
    ResponseTemplate::new(200)
        .set_body_json(json!({"data": {"episodes": eps}, "links": {"next": null}}))
}

/// TVDB knowing SG-1 (aired and DVD order, German and English); `delay`
/// slows down the login.
async fn tvdb_server(delay: Duration) -> MockServer {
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
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"series": {"id": SG1}}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search/remoteid/tt9999999"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{SG1}/extended")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
            "id": SG1, "name": "Stargate SG-1", "overview": "A team.",
            "year": "1997",
            "image": "https://artworks.thetvdb.com/banners/posters/72449-1.jpg",
            "artworks": [{"type": 3, "image": "/banners/fanart/72449-1.jpg"}],
            "genres": [{"name": "Science Fiction"}],
            "remoteIds": [{"id": SG1_IMDB, "sourceName": "IMDB"}],
            "seasonTypes": [{"type": "default"}, {"type": "dvd"}, {"type": "absolute"}],
            "translations": {
                "nameTranslations": [{"language": "deu", "name": "Stargate – Kommando SG-1"}],
                "overviewTranslations": [{"language": "deu", "overview": "Ein Team."}]
            }
        }})))
        .mount(&server)
        .await;
    for lang in ["deu", "eng"] {
        for (order, list) in [("default", aired_s1()), ("dvd", dvd_s1())] {
            Mock::given(method("GET"))
                .and(path(format!("/series/{SG1}/episodes/{order}/{lang}")))
                .and(query_param("page", "0"))
                .respond_with(tvdb_list(&list, lang))
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path(format!("/series/{SG1}/episodes/absolute/{lang}")))
            .respond_with(tvdb_list(&[], lang))
            .mount(&server)
            .await;
    }
    server
}

// --- Sources, keys, requests ---------------------------------------------

/// A Jellyfin holding SG-1 with `episodes` (season, number, TVDB id).
async fn jellyfin(episodes: &[(u32, u32, Option<u64>)]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "ser1", "Type": "Series",
             "ProviderIds": {"Tvdb": SG1.to_string(), "Imdb": SG1_IMDB}}
        ]})))
        .mount(&server)
        .await;
    let items: Vec<Value> = episodes
        .iter()
        .map(|(s, n, id)| {
            let ids = id.map_or(json!({}), |id| json!({"Tvdb": id.to_string()}));
            json!({"Id": format!("e{s}x{n}"), "Type": "Episode", "ParentIndexNumber": s,
                   "IndexNumber": n, "ProviderIds": ids})
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/Shows/ser1/Episodes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": items})))
        .mount(&server)
        .await;
    server
}

async fn set_tvdb_key(pool: &PgPool, apikey: Option<&str>) {
    let mut conn = pool.acquire().await.unwrap();
    tivio_keys::set_in(&mut conn, &KEY, TVDB_APIKEY, apikey)
        .await
        .unwrap();
    tivio_keys::set_in(&mut conn, &KEY, TVDB_PIN, None)
        .await
        .unwrap();
}

/// Root's TMDB language standard (`None`: not set, German).
async fn set_central_language(pool: &PgPool, lang: Option<&str>) {
    sqlx::query("DELETE FROM tivio.integration_standards WHERE setting_id = 'tmdb_language'")
        .execute(pool)
        .await
        .unwrap();
    if let Some(lang) = lang {
        tivio::integrations::store::save_values(
            pool,
            &[("tmdb_language".to_owned(), Some(json!(lang)))],
        )
        .await
        .unwrap();
    }
}

/// Root's switch "Folgenlisten an Apps liefern".
async fn set_serve_meta(pool: &PgPool, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, on)
        .await
        .unwrap();
}

struct Setup {
    app: Router,
    key: String,
    pool: PgPool,
    url: String,
    owner: db::UserId,
}

/// The app with TVDB at `tvdb`, TMDB at nothing, SG-1's stored order
/// forgotten and one profile with a Jellyfin source at `jelly`.
async fn setup(test: &str, tvdb: &MockServer, jelly: &MockServer) -> Option<Setup> {
    setup_bare(
        test,
        tvdb,
        "http://127.0.0.1:9/",
        None,
        |pool, owner| async move {
            add_jellyfin(&pool, owner, jelly).await;
        },
    )
    .await
}

/// The app with TVDB at `tvdb`, TMDB at `tmdb` (with `TMDB_API_KEY`
/// `fallback`), SG-1's stored order forgotten and one profile with the
/// sources `add` assigns to it.
async fn setup_bare<F, Fut>(
    test: &str,
    tvdb: &MockServer,
    tmdb: &str,
    fallback: Option<&str>,
    add: F,
) -> Option<Setup>
where
    F: FnOnce(PgPool, db::UserId) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
        tvdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.tmdb = std::sync::Arc::new(tivio::tmdb::Tmdb::with_base_url(
        fallback.map(str::to_owned),
        tmdb.parse().unwrap(),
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
    tivio::series_order::forget(SG1);
    // A list an earlier test fetched must not stand in for a failure.
    tivio::series_meta::forget_last_good();
    set_central_language(&pool, None).await;
    set_serve_meta(&pool, true).await;
    let (owner, _) = common::create_user(&url).await;
    // The add-on key comes with the first assigned source.
    add(pool.clone(), owner).await;
    let key = addon_key(
        &pool,
        ProfileRef {
            user_id: owner,
            profile_index: 1,
        },
    )
    .await;
    Some(Setup {
        app: tivio::app(state, Router::new()),
        key,
        pool,
        url,
        owner,
    })
}

async fn add_jellyfin(pool: &PgPool, owner: db::UserId, server: &MockServer) -> Source {
    let credential = AccessCredential::Jellyfin {
        user_id: "u1".into(),
        token: "JT".into(),
    };
    add_source(pool, owner, server, SourceType::Jellyfin, &credential).await
}

/// A source of `kind` at `server`, assigned to profile 1 of `owner`
/// through an access with `credential`.
async fn add_source(
    pool: &PgPool,
    owner: db::UserId,
    server: &MockServer,
    kind: SourceType,
    credential: &AccessCredential,
) -> Source {
    let actor = Actor::User(owner);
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
    let access = db::create_access(pool, &KEY, &actor, source.id, "zugang", credential)
        .await
        .unwrap();
    db::grant_access(pool, &actor, access, owner).await.unwrap();
    db::assign_profile(
        pool,
        PUBLIC_URL,
        &actor,
        ProfileRef {
            user_id: owner,
            profile_index: 1,
        },
        access,
    )
    .await
    .unwrap();
    source
}

async fn addon_key(pool: &PgPool, p: ProfileRef) -> String {
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .fetch_one(pool)
    .await
    .unwrap();
    url.strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned()
}

/// `GET /addon/{key}/meta/series/{id}.json`: status and body (`Null` when
/// it is no JSON).
async fn meta(app: &Router, key: &str, id: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .uri(format!("/addon/{key}/meta/series/{id}.json"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    assert_eq!(resp.headers()["cache-control"], "no-store");
    assert_eq!(resp.headers()["access-control-allow-origin"], "*");
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

fn video(meta: &Value, tvdb: u64) -> &Value {
    meta["meta"]["videos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["tvdb_id"] == json!(tvdb))
        .unwrap_or_else(|| panic!("Folge {tvdb} fehlt"))
}

/// The SG-1 library numbered like the DVDs, with TVDB ids.
fn dvd_library() -> Vec<(u32, u32, Option<u64>)> {
    vec![(1, 1, Some(PILOT_DVD)), (1, 2, Some(ENEMY))]
}

// --- Tests ---------------------------------------------------------------

/// The library holds SG-1 in DVD order: the meta lists TVDB's DVD order
/// with fixed ids, German texts, the aired numbers for Trakt and the TVDB
/// attribution.
#[tokio::test]
async fn meta_sg1_dvd_order() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_sg1_dvd_order", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    let (by_tvdb_status, by_tvdb) = meta(&s.app, &s.key, "tvdb:72449").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let _ = std::fs::write(
        concat!(env!("CARGO_TARGET_TMPDIR"), "/meta_sg1_dvd_order.json"),
        serde_json::to_string_pretty(&body).unwrap(),
    );
    let m = &body["meta"];
    assert_eq!(m["id"], SG1_IMDB);
    assert_eq!(m["type"], "series");
    assert_eq!(m["name"], "Stargate – Kommando SG-1");
    assert_eq!(m["description"], "Ein Team.");
    assert_eq!(m["releaseInfo"], "1997");
    assert_eq!(m["genres"], json!(["Science Fiction"]));
    assert_eq!(
        m["poster"],
        "https://artworks.thetvdb.com/banners/posters/72449-1.jpg"
    );
    assert_eq!(
        m["background"],
        "https://artworks.thetvdb.com/banners/fanart/72449-1.jpg"
    );
    assert_eq!(m["runtime"], "44 min");
    // Without a central TMDB key: no rating, no logo.
    assert!(m.get("imdbRating").is_none(), "{m}");
    assert!(m.get("logo").is_none(), "{m}");
    assert_eq!(
        m["behaviorHints"]["tivio"],
        json!({"order": "dvd", "order_source": "auto",
               "attribution": "Daten von TheTVDB.com",
               "attribution_url": "https://thetvdb.com"})
    );

    let videos = m["videos"].as_array().unwrap();
    assert_eq!(videos.len(), 21);
    assert!(videos.iter().all(|v| v["season"] == 1));
    let first = &videos[0];
    assert_eq!(
        first,
        &json!({
            "id": "tt0118480:tvdb:7497869",
            "title": "Das Tor zum Universum",
            "season": 1, "episode": 1,
            "released": "1997-07-27T00:00:00.000Z",
            "overview": "Colonel O'Neill kehrt durch das Sternentor zurück.",
            "thumbnail": "https://artworks.thetvdb.com/banners/episodes/72449/7497869.jpg",
            "runtime": 97,
            "available": true,
            "tvdb_id": 7497869
        })
    );
    let second = &videos[1];
    assert_eq!(second["id"], "tt0118480:tvdb:85752");
    assert_eq!(second["title"], "Der Feind in seinem Körper");
    assert_eq!(
        (&second["season"], &second["episode"]),
        (&json!(1), &json!(2))
    );
    assert_eq!(
        (&second["aired_season"], &second["aired_episode"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(second["available"], true);
    // The pilot's parts are no episodes of the DVD order.
    assert!(
        !videos
            .iter()
            .any(|v| v["tvdb_id"] == json!(PILOT_1) || v["tvdb_id"] == json!(PILOT_2))
    );
    // Not in the library.
    assert_eq!(video(&body, ENEMY + 5)["available"], false);

    // The same series by its TVDB id: the same list with ids of that form.
    assert_eq!(by_tvdb_status, StatusCode::OK);
    // A complete detection: the list is kept for the day.
    let kept = cached_for(&SeriesKey::Imdb(SG1_IMDB.into()), "deu").unwrap();
    assert!(kept > Duration::from_secs(23 * 3600), "{kept:?}");
    assert_eq!(by_tvdb["meta"]["id"], "tvdb:72449");
    assert_eq!(
        by_tvdb["meta"]["videos"][0]["id"],
        "tvdb:72449:tvdb:7497869"
    );
}

/// The lookup of the Gesehen/Fortschritt pages: title and numbers (in the
/// order shown) of a fixed id from the cached list only. Before the meta
/// there is none, and TVDB is never asked.
#[tokio::test]
async fn cached_episode_reads_the_cached_list_only() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("cached_episode_reads_the_cached_list_only", &tvdb, &jelly).await else {
        return;
    };
    forget_key(&SeriesKey::Imdb(SG1_IMDB.into()));
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    assert_eq!(cached_episode("tt0118480:tvdb:85752"), None);
    assert!(tvdb.received_requests().await.unwrap().is_empty());
    let (status, _) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::OK);
    let calls = tvdb.received_requests().await.unwrap().len();

    // DVD order: "Der Feind in seinem Körper" is S1E2 (aired S1E3).
    assert_eq!(
        cached_episode("tt0118480:tvdb:85752"),
        Some(CachedEpisode {
            title: "Der Feind in seinem Körper".into(),
            season: 1,
            episode: 2,
        })
    );
    assert_eq!(
        cached_episode(&video_id(&SeriesKey::Imdb(SG1_IMDB.into()), PILOT_DVD))
            .map(|e| (e.title, e.season, e.episode)),
        Some(("Das Tor zum Universum".to_owned(), 1, 1))
    );
    // Not in the list, a form not built (cached), other ids.
    for none in [
        "tt0118480:tvdb:1",
        "tvdb:72449:tvdb:85752",
        "",
        "tt0118480",
        "tt0118480:1:3",
        "tt0118480:tvdb:",
        "tt0118480:tvdb:x",
        "tt0118480:tvdb:85752:1",
        "tmdb:4629:tvdb:85752",
    ] {
        assert_eq!(cached_episode(none), None, "{none:?}");
    }
    assert_eq!(tvdb.received_requests().await.unwrap().len(), calls);
}

/// Root sets aired order: the next meta follows at once (the cached answer
/// is dropped), with the pilot's two parts and `order_source` admin.
#[tokio::test]
async fn meta_follows_the_override() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_follows_the_override", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (_, before) = meta(&s.app, &s.key, SG1_IMDB).await;
    tivio::series_order::set_override(&s.pool, SG1, Some(tivio::series_order::Order::Aired))
        .await
        .unwrap();
    let (status, after) = meta(&s.app, &s.key, SG1_IMDB).await;
    tivio::series_order::set_override(&s.pool, SG1, None)
        .await
        .unwrap();
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(before["meta"]["behaviorHints"]["tivio"]["order"], "dvd");
    assert_eq!(status, StatusCode::OK);
    let tivio = &after["meta"]["behaviorHints"]["tivio"];
    assert_eq!(
        (&tivio["order"], &tivio["order_source"]),
        (&json!("aired"), &json!("admin"))
    );
    let videos = after["meta"]["videos"].as_array().unwrap();
    assert_eq!(videos.len(), 22);
    assert_eq!(videos[0]["id"], "tt0118480:tvdb:85750");
    let enemy = video(&after, ENEMY);
    assert_eq!(
        (&enemy["season"], &enemy["episode"]),
        (&json!(1), &json!(3))
    );
}

/// Root's switch off: 404 although TVDB answers, TVDB is not asked; on
/// again: the meta comes.
#[tokio::test]
async fn meta_switch_off_is_404() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_switch_off_is_404", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    set_serve_meta(&s.pool, false).await;
    let (off, _) = meta(&s.app, &s.key, SG1_IMDB).await;
    let asked = tvdb.received_requests().await.unwrap().len();
    set_serve_meta(&s.pool, true).await;
    let (on, _) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(off, StatusCode::NOT_FOUND);
    assert_eq!(asked, 0);
    assert_eq!(on, StatusCode::OK);
}

/// A cold first meta whose order detection is slow (another account's
/// source answers late): the detection is waited for only until a second
/// before the end, so the profile's own fast source still marks its
/// episodes available (the list comes in the fallback order, aired).
#[tokio::test]
async fn cold_meta_with_slow_detection_marks_available() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup(
        "cold_meta_with_slow_detection_marks_available",
        &tvdb,
        &jelly,
    )
    .await
    else {
        return;
    };
    let slow = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(8)))
        .mount(&slow)
        .await;
    let (other, _) = common::create_user(&s.url).await;
    add_jellyfin(&s.pool, other, &slow).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let started = Instant::now();
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    let elapsed = started.elapsed();
    set_tvdb_key(&s.pool, None).await;
    // Counted in the fallback order: kept as briefly as that order, not
    // the 6 h of a settled one (the list follows the detected order soon).
    let profile = ProfileRef {
        user_id: s.owner,
        profile_index: 1,
    };
    let kept = available_cached_for(SG1, profile);
    forget_key(&SeriesKey::Imdb(SG1_IMDB.into()));
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["behaviorHints"]["tivio"]["order"], "aired");
    assert_eq!(available(&body), vec![ENEMY]);
    assert!(elapsed < Duration::from_millis(4500), "{elapsed:?}");
    assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{kept:?}");
}

/// No TVDB access stored: 404, TVDB is not asked (the app falls back to
/// the next meta add-on).
#[tokio::test]
async fn meta_without_tvdb_access_is_404() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_without_tvdb_access_is_404", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, None).await;
    // No TMDB key either, so no TMDB list (`series_meta_tmdb`).
    let (status, _) = meta(&s.app, &s.key, "tt0118480").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(tvdb.received_requests().await.unwrap().is_empty());
}

/// A `tmdb:` series without any TMDB key and without a stored mapping:
/// its TVDB id cannot be asked for, which is no failure (it would be 503
/// for good) but no way to TVDB; no TMDB list either, so 404.
#[tokio::test]
async fn meta_tmdb_series_without_tmdb_key_is_404() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_tmdb_series_without_tmdb_key_is_404", &tvdb, &jelly).await else {
        return;
    };
    sqlx::query("DELETE FROM tivio.tmdb_ids WHERE tmdb = 999003")
        .execute(&s.pool)
        .await
        .unwrap();
    set_central_tmdb_key(&s.pool, None).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    forget_key(&SeriesKey::Tmdb(999_003));
    let (status, body) = meta(&s.app, &s.key, "tmdb:999003").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// A series TVDB does not know (and no TMDB key for TMDB's list): 404 at
/// once, and the next request within two minutes asks TVDB nothing.
#[tokio::test]
async fn meta_unknown_series_404_fast_and_remembered() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&[]).await;
    let Some(s) = setup("meta_unknown_series_404_fast_and_remembered", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let started = Instant::now();
    let (status, _) = meta(&s.app, &s.key, "tt9999999").await;
    let elapsed = started.elapsed();
    let asked = tvdb.received_requests().await.unwrap().len();
    let (again, _) = meta(&s.app, &s.key, "tt9999999").await;
    let asked_again = tvdb.received_requests().await.unwrap().len();
    // An unknown TVDB id: TVDB answers 404 for its details.
    let (by_tvdb, _) = meta(&s.app, &s.key, "tvdb:999999991").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    assert!(asked > 0);
    assert_eq!(again, StatusCode::NOT_FOUND);
    assert_eq!(asked_again, asked);
    assert_eq!(by_tvdb, StatusCode::NOT_FOUND);
}

/// TVDB too slow: 503 with `Retry-After` after the 4 s budget, not after
/// TVDB's 10 s, and no failure is remembered (the lookup goes on).
#[tokio::test]
async fn meta_slow_tvdb_503_after_4s() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::from_secs(10)).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_slow_tvdb_503_after_4s", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let started = Instant::now();
    let (status, retry, _) = meta_headers(&s.app, &s.key, SG1_IMDB).await;
    let elapsed = started.elapsed();
    set_tvdb_key(&s.pool, None).await;
    let remembered = cached_for(&SeriesKey::Imdb(SG1_IMDB.into()), "deu");
    // The lookup going on must not reach the other tests.
    forget_key(&SeriesKey::Imdb(SG1_IMDB.into()));
    assert_eq!(remembered, None);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry.as_deref(), Some("5"));
    assert!(elapsed >= Duration::from_millis(3900), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(4800), "{elapsed:?}");
}

/// `GET /addon/{key}/meta/series/{id}.json`: status, `Retry-After` and body.
async fn meta_headers(app: &Router, key: &str, id: &str) -> (StatusCode, Option<String>, Value) {
    let req = Request::builder()
        .uri(format!("/addon/{key}/meta/series/{id}.json"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let retry = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        retry,
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    )
}

/// How often TVDB was asked for `path`.
async fn asked(tvdb: &MockServer, wanted: &str) -> usize {
    tvdb.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == wanted)
        .count()
}

/// Waits (at most 15 s) until `done` holds.
async fn wait_until(mut done: impl AsyncFnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        if done().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    done().await
}

/// TVDB's aired list takes 4.5 s (a series with hundreds of episodes; the
/// TVDB client gives up after 5 s): two requests at once get 503 with
/// `Retry-After` (no 404, nothing remembered), the lookup goes on in the
/// background, once for both, and a later request gets the list.
#[tokio::test]
async fn meta_slow_episode_list_503_then_the_list() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let aired_path = format!("/series/{SG1}/episodes/default/deu");
    Mock::given(method("GET"))
        .and(path(aired_path.clone()))
        .respond_with(tvdb_list(&aired_s1(), "deu").set_delay(Duration::from_millis(4500)))
        .with_priority(1)
        .mount(&tvdb)
        .await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_slow_episode_list_503_then_the_list", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let series = SeriesKey::Imdb(SG1_IMDB.into());
    let started = Instant::now();
    let (first, second) = tokio::join!(
        meta_headers(&s.app, &s.key, SG1_IMDB),
        meta_headers(&s.app, &s.key, SG1_IMDB)
    );
    let elapsed = started.elapsed();
    let remembered = cached_for(&series, "deu");
    let mut last = (StatusCode::SERVICE_UNAVAILABLE, Value::Null);
    let done = wait_until(async || {
        let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
        let ok = status == StatusCode::OK;
        assert!(
            ok || status == StatusCode::SERVICE_UNAVAILABLE,
            "{status}: {body}"
        );
        last = (status, body);
        ok
    })
    .await;
    let aired_asked = asked(&tvdb, &aired_path).await;
    set_tvdb_key(&s.pool, None).await;
    let kept = cached_for(&series, "deu");
    forget_key(&series);
    for (status, retry, body) in [&first, &second] {
        assert_eq!(*status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(retry.as_deref(), Some("5"));
    }
    assert!(elapsed < Duration::from_millis(4800), "{elapsed:?}");
    assert_eq!(remembered, None);
    assert!(done, "{:?}", last.0);
    let (_, body) = last;
    assert_eq!(body["meta"]["id"], SG1_IMDB);
    assert_eq!(body["meta"]["videos"][0]["id"], "tt0118480:tvdb:7497869");
    assert_eq!(body["meta"]["videos"].as_array().unwrap().len(), 21);
    assert_eq!(aired_asked, 1);
    assert!(kept.is_some(), "{kept:?}");
}

/// TVDB's aired list fails after 4.5 s: the lookup in the background frees
/// its place and remembers the failure as a quick failure does (no last
/// good list: 503, TVDB not asked again).
#[tokio::test]
async fn meta_failing_background_lookup_is_remembered() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let aired_path = format!("/series/{SG1}/episodes/default/deu");
    Mock::given(method("GET"))
        .and(path(aired_path.clone()))
        .respond_with(ResponseTemplate::new(500).set_delay(Duration::from_millis(4500)))
        .with_priority(1)
        .mount(&tvdb)
        .await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup(
        "meta_failing_background_lookup_is_remembered",
        &tvdb,
        &jelly,
    )
    .await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let series = SeriesKey::Imdb(SG1_IMDB.into());
    let (status, retry, _) = meta_headers(&s.app, &s.key, SG1_IMDB).await;
    let remembered = wait_until(async || cached_for(&series, "deu").is_some()).await;
    let kept = cached_for(&series, "deu");
    let freed = wait_until(async || tivio::series_meta::continuing() == 0).await;
    let before = tvdb.received_requests().await.unwrap().len();
    let started = Instant::now();
    let (again, again_retry, _) = meta_headers(&s.app, &s.key, SG1_IMDB).await;
    let again_elapsed = started.elapsed();
    let after = tvdb.received_requests().await.unwrap().len();
    set_tvdb_key(&s.pool, None).await;
    forget_key(&series);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry.as_deref(), Some("5"));
    assert!(remembered);
    assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{kept:?}");
    assert!(freed);
    assert_eq!(again, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(again_retry.as_deref(), Some("5"));
    assert!(again_elapsed < Duration::from_secs(1), "{again_elapsed:?}");
    assert_eq!(after, before);
}

/// TVDB fails after it gave the list once (rejected access, an error,
/// the access removed): the last good list is served, kept only briefly,
/// with the same fixed episode ids; never a 404.
#[tokio::test]
async fn meta_tvdb_failure_serves_the_last_good_list() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_tvdb_failure_serves_the_last_good_list", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let series = SeriesKey::Imdb(SG1_IMDB.into());
    let (status, good) = meta(&s.app, &s.key, SG1_IMDB).await;
    assert_eq!(status, StatusCode::OK, "{good}");
    let ids = |m: &Value| -> Vec<Value> {
        m["meta"]["videos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].clone())
            .collect()
    };

    // A TVDB client of its own (TVDB's answers it cached would hide the
    // failure) at a TVDB answering `code` to everything.
    let failing = |code: u16| {
        let url = s.url.clone();
        async move {
            let server = MockServer::start().await;
            Mock::given(wiremock::matchers::any())
                .respond_with(ResponseTemplate::new(code))
                .mount(&server)
                .await;
            let mut state = common::state(&url, "http://127.0.0.1:9").await;
            state.tvdb = std::sync::Arc::new(tivio::tvdb::Tvdb::new(
                server.uri().parse().unwrap(),
                tivio::net::NetPolicy::AllowPrivate,
            ));
            (tivio::app(state, Router::new()), server)
        }
    };

    let mut answers = Vec::new();
    // TVDB rejects the access (`Unauthorized`), then fails outright.
    for code in [401, 500] {
        forget_key(&series);
        let (app, server) = failing(code).await;
        let (status, body) = meta(&app, &s.key, SG1_IMDB).await;
        let kept = cached_for(&series, "deu");
        let asked = server.received_requests().await.unwrap().len();
        answers.push((code, status, body, kept, asked));
    }
    // The access removed: the last good list, TVDB not asked.
    forget_key(&series);
    set_tvdb_key(&s.pool, None).await;
    let (app, server) = failing(500).await;
    let (removed, removed_body) = meta(&app, &s.key, SG1_IMDB).await;
    let asked = server.received_requests().await.unwrap().len();
    forget_key(&series);
    tivio::series_meta::forget_last_good();

    for (code, status, body, kept, asked) in answers {
        assert!(asked > 0, "{code}: TVDB not asked");
        assert_eq!(status, StatusCode::OK, "{code}: {body}");
        assert_eq!(ids(&body), ids(&good), "{code}");
        assert_eq!(body["meta"]["name"], good["meta"]["name"], "{code}");
        assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{code}: {kept:?}");
    }
    assert_eq!(removed, StatusCode::OK, "{removed_body}");
    assert_eq!(ids(&removed_body), ids(&good));
    assert_eq!(asked, 0);
}

/// An unknown key gets 404 like any other failure; TVDB is not asked.
#[tokio::test]
async fn meta_bad_key_404() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_bad_key_404", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, _) = meta(&s.app, "no-such-key", SG1_IMDB).await;
    let (wrong_kind, _) = {
        let req = Request::builder()
            .uri(format!("/addon/{}/meta/movie/{SG1_IMDB}.json", s.key))
            .body(Body::empty())
            .unwrap();
        let resp = s.app.clone().oneshot(req).await.unwrap();
        (resp.status(), ())
    };
    let (bad_id, _) = meta(&s.app, &s.key, "tt0118480:1:1").await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(wrong_kind, StatusCode::NOT_FOUND);
    assert_eq!(bad_id, StatusCode::NOT_FOUND);
    assert!(tvdb.received_requests().await.unwrap().is_empty());
}

/// `available`: episodes with their TVDB id in the library, and one
/// without an id by its number in the order the source counts in (DVD).
#[tokio::test]
async fn meta_marks_available() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    // DVD S1E3 has no TVDB id: by DVD numbers it is 85753.
    let jelly = jellyfin(&[(1, 1, Some(PILOT_DVD)), (1, 2, Some(ENEMY)), (1, 3, None)]).await;
    let Some(s) = setup("meta_marks_available", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::OK);
    let available: Vec<u64> = body["meta"]["videos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["available"] == true)
        .map(|v| v["tvdb_id"].as_u64().unwrap())
        .collect();
    assert_eq!(available, vec![PILOT_DVD, ENEMY, 85753]);
    assert!(
        body["meta"]["videos"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["available"].is_boolean())
    );
}

/// German first; what TVDB lacks in German comes in English; with Root's
/// language English, everything is English.
#[tokio::test]
async fn meta_language_falls_back_to_english() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&dvd_library()).await;
    let Some(s) = setup("meta_language_falls_back_to_english", &tvdb, &jelly).await else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, de) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_central_language(&s.pool, Some("en")).await;
    let (_, en) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_central_language(&s.pool, None).await;
    set_tvdb_key(&s.pool, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(video(&de, ENEMY)["title"], "Der Feind in seinem Körper");
    assert_eq!(video(&de, 85753)["title"], "Emancipation");
    assert_eq!(video(&de, 85753)["overview"], "Carter is kidnapped.");
    assert_eq!(en["meta"]["name"], "Stargate SG-1");
    assert_eq!(video(&en, ENEMY)["title"], "The Enemy Within");
    assert_eq!(video(&en, PILOT_DVD)["title"], "Children of the Gods");
}

fn available(meta: &Value) -> Vec<u64> {
    meta["meta"]["videos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["available"] == true)
        .map(|v| v["tvdb_id"].as_u64().unwrap())
        .collect()
}

/// Two accounts with their own sources: each key sees only what its own
/// profile's sources hold, and the second one gets the cached meta (TVDB
/// and the first account's source are not asked again).
#[tokio::test]
async fn meta_availability_per_profile() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    Mock::given(method("GET"))
        .and(path(format!("/series/{SG1}/episodes/dvd/deu")))
        .respond_with(tvdb_list(&dvd_s1(), "deu"))
        .with_priority(1)
        .expect(1)
        .mount(&tvdb)
        .await;
    let jelly_a = jellyfin(&dvd_library()).await;
    let jelly_b = jellyfin(&[(1, 3, Some(85753))]).await;
    let Some(s) = setup("meta_availability_per_profile", &tvdb, &jelly_a).await else {
        return;
    };
    let (b, _) = common::create_user(&s.url).await;
    add_jellyfin(&s.pool, b, &jelly_b).await;
    let key_b = addon_key(
        &s.pool,
        ProfileRef {
            user_id: b,
            profile_index: 1,
        },
    )
    .await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status_a, a) = meta(&s.app, &s.key, SG1_IMDB).await;
    let tvdb_asked = tvdb.received_requests().await.unwrap().len();
    let a_asked = jelly_a.received_requests().await.unwrap().len();
    let (status_b, b_meta) = meta(&s.app, &key_b, SG1_IMDB).await;
    let tvdb_asked_after = tvdb.received_requests().await.unwrap().len();
    let a_asked_after = jelly_a.received_requests().await.unwrap().len();
    set_tvdb_key(&s.pool, None).await;
    assert_eq!((status_a, status_b), (StatusCode::OK, StatusCode::OK));
    assert_eq!(available(&a), vec![PILOT_DVD, ENEMY]);
    assert_eq!(available(&b_meta), vec![85753]);
    assert_eq!(tvdb_asked_after, tvdb_asked);
    assert_eq!(a_asked_after, a_asked);
    // Everything but `available` is the same for both.
    let strip = |mut m: Value| {
        for v in m["meta"]["videos"].as_array_mut().unwrap() {
            v.as_object_mut().unwrap().remove("available");
        }
        m
    };
    assert_eq!(strip(a), strip(b_meta));
}

/// The only library source fails on the first request: the detection is
/// incomplete, the meta comes in the fallback order (aired) and is kept
/// for two minutes only, not the day (else ids of the wrong order would
/// stay for a day).
#[tokio::test]
async fn meta_with_incomplete_detection_is_kept_briefly() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&jelly)
        .await;
    let Some(s) = setup(
        "meta_with_incomplete_detection_is_kept_briefly",
        &tvdb,
        &jelly,
    )
    .await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_tvdb_key(&s.pool, None).await;
    let kept = cached_for(&SeriesKey::Imdb(SG1_IMDB.into()), "deu");
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["behaviorHints"]["tivio"]["order"], "aired");
    assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{kept:?}");
}

/// After a restart the stored detection (DVD, today) serves without
/// per-source orders: an id-less library episode counts by the displayed
/// order (DVD S1E3 = 85753), not by aired numbers (85752).
#[tokio::test]
async fn meta_stored_order_counts_id_less_episodes() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let jelly = jellyfin(&[(1, 3, None)]).await;
    let Some(s) = setup("meta_stored_order_counts_id_less_episodes", &tvdb, &jelly).await else {
        return;
    };
    sqlx::query(
        "INSERT INTO tivio.series_order (tvdb_series, detected, detected_at)
         VALUES ($1, 'dvd', now())",
    )
    .bind(SG1 as i64)
    .execute(&s.pool)
    .await
    .unwrap();
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    sqlx::query("DELETE FROM tivio.series_order WHERE tvdb_series = $1")
        .bind(SG1 as i64)
        .execute(&s.pool)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["meta"]["behaviorHints"]["tivio"]["order"], "dvd");
    assert_eq!(available(&body), vec![85753]);
}

// --- Streams by fixed episode id -----------------------------------------

/// One playable episode of a library: season, number, TVDB id, premiere
/// date, minutes, file name (also the item id).
type Playable = (u32, u32, Option<u64>, &'static str, u64, &'static str);

/// A Jellyfin holding SG-1 with playable `episodes`: the light list, the
/// season list and every episode's detail carry date, length and file.
async fn jellyfin_files(episodes: &[Playable]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("includeItemTypes", "Movie,Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Id": "ser1", "Type": "Series",
             "ProviderIds": {"Tvdb": SG1.to_string(), "Imdb": SG1_IMDB}}
        ]})))
        .mount(&server)
        .await;
    let item = |(s, n, id, premiere, minutes, file): &Playable| {
        let ids = id.map_or(json!({}), |id| json!({"Tvdb": id.to_string()}));
        json!({"Id": file, "Type": "Episode", "ParentIndexNumber": s, "IndexNumber": n,
               "ProviderIds": ids, "PremiereDate": premiere,
               "RunTimeTicks": minutes * 600_000_000,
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
            .and(query_param("ids", e.5))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [item(e)]})))
            .mount(&server)
            .await;
    }
    server
}

/// `GET /addon/{key}/stream/series/{id}.json`: the file names of the
/// streams (Xtream has none: the last part of the URL), sorted.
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
        .map(|s| match s["behaviorHints"]["filename"].as_str() {
            Some(f) => f.to_owned(),
            None => s["url"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .to_owned(),
        })
        .collect();
    files.sort();
    files
}

/// Two libraries in different orders: A numbers SG-1 like the DVDs with
/// TVDB ids (the pilot one double episode), B like the broadcast without
/// any ids (the pilot in two parts). Every fixed id finds its episode in
/// each library that has it, by id in A and by aired numbers in B; the
/// DVD-only double record is not in B.
#[tokio::test]
async fn two_sources_both_resolve() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let dvd = jellyfin_files(&[
        (
            1,
            1,
            Some(PILOT_DVD),
            "1997-07-26T22:00:00.0000000Z",
            97,
            "a1",
        ),
        (1, 2, Some(ENEMY), "1997-07-31T22:00:00.0000000Z", 44, "a2"),
        (1, 3, Some(85753), "1997-08-07T22:00:00.0000000Z", 44, "a3"),
    ])
    .await;
    let aired = jellyfin_files(&[
        (1, 1, None, "1997-07-27T00:00:00.0000000Z", 47, "b1"),
        (1, 2, None, "1997-07-27T00:00:00.0000000Z", 47, "b2"),
        (1, 3, None, "1997-08-01T00:00:00.0000000Z", 44, "b3"),
    ])
    .await;
    let Some(s) = setup("two_sources_both_resolve", &tvdb, &dvd).await else {
        return;
    };
    add_jellyfin(&s.pool, s.owner, &aired).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let (status, _) = meta(&s.app, &s.key, SG1_IMDB).await;
    let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
    let pilot = stream_files(&s.app, &s.key, "tt0118480:tvdb:7497869").await;
    let part_2 = stream_files(&s.app, &s.key, "tt0118480:tvdb:85751").await;
    let by_tvdb_key = stream_files(&s.app, &s.key, "tvdb:72449:tvdb:85753").await;
    // The old form stays aired order (Step A): S1E3 is "The Enemy Within".
    let aired_form = stream_files(&s.app, &s.key, "tt0118480:1:3").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK);
    assert_eq!(enemy, ["a2.mkv", "b3.mkv"]);
    assert_eq!(pilot, ["a1.mkv"]);
    assert_eq!(part_2, ["a1.mkv", "b2.mkv"]);
    assert_eq!(by_tvdb_key, ["a3.mkv"]);
    assert_eq!(aired_form, ["a2.mkv", "b3.mkv"]);
}

/// A stream by fixed id never detects the order (too little time, and it
/// would read every library of the instance): another account's source is
/// not asked and nothing is stored; the profile's own source still finds
/// the episode by its TVDB id.
#[tokio::test]
async fn by_id_stream_does_not_detect() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let dvd =
        jellyfin_files(&[(1, 2, Some(ENEMY), "1997-07-31T22:00:00.0000000Z", 44, "a2")]).await;
    let Some(s) = setup("by_id_stream_does_not_detect", &tvdb, &dvd).await else {
        return;
    };
    let elsewhere = jellyfin(&dvd_library()).await;
    let (other, _) = common::create_user(&s.url).await;
    add_jellyfin(&s.pool, other, &elsewhere).await;
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
    set_tvdb_key(&s.pool, None).await;
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.series_order WHERE tvdb_series = $1")
            .bind(SG1 as i64)
            .fetch_one(&s.pool)
            .await
            .unwrap();
    tivio::series_order::forget(SG1);
    assert_eq!(enemy, ["a2.mkv"]);
    assert!(elsewhere.received_requests().await.unwrap().is_empty());
    assert_eq!(rows, 0);
}

/// Without TVDB access a fixed id still finds the episode carrying it; a
/// library without ids gives nothing (no numbers to go by).
#[tokio::test]
async fn by_id_without_tvdb_access_only_by_id() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let dvd = jellyfin_files(&[
        (
            1,
            1,
            Some(PILOT_DVD),
            "1997-07-26T22:00:00.0000000Z",
            97,
            "a1",
        ),
        (1, 2, Some(ENEMY), "1997-07-31T22:00:00.0000000Z", 44, "a2"),
    ])
    .await;
    let bare = jellyfin_files(&[(1, 3, None, "1997-08-01T00:00:00.0000000Z", 44, "b3")]).await;
    let Some(s) = setup("by_id_without_tvdb_access_only_by_id", &tvdb, &dvd).await else {
        return;
    };
    add_jellyfin(&s.pool, s.owner, &bare).await;
    set_tvdb_key(&s.pool, None).await;
    let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
    assert_eq!(enemy, ["a2.mkv"]);
    assert!(tvdb.received_requests().await.unwrap().is_empty());
}

/// An Xtream source of SG-1 (TMDB 4629) numbering season 1 like TMDB:
/// the pilot one episode (9001), then 9002, 9003, 9004.
async fn xtream_sg1() -> MockServer {
    xtream_sg1_as(4629).await
}

/// [`xtream_sg1`] with SG-1 as TMDB series `tmdb` (TMDB's season lists
/// are cached per series for the whole test binary).
async fn xtream_sg1_as(tmdb: u64) -> MockServer {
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
            ResponseTemplate::new(200).set_body_json(
                json!([{"series_id": 70, "name": "SG-1", "tmdb": tmdb.to_string()}]),
            ),
        )
        .mount(&server)
        .await;
    let eps: Vec<Value> = (1..=4)
        .map(|n| json!({"id": 9000 + n, "episode_num": n, "container_extension": "mkv"}))
        .collect();
    api("get_series_info")
        .and(query_param("series_id", "70"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": {"1": eps}})))
        .mount(&server)
        .await;
    server
}

/// TMDB knowing SG-1 as 4629: season 1 with the pilot as one episode.
async fn tmdb_sg1() -> MockServer {
    let season = json!([
        {"episode_number": 1, "air_date": "1997-07-27"},
        {"episode_number": 2, "air_date": "1997-08-01"},
        {"episode_number": 3, "air_date": "1997-08-08"}
    ]);
    tmdb_sg1_as(4629, season, Duration::ZERO).await
}

/// TMDB knowing SG-1 as `tmdb` with season 1 `episodes`, answered after
/// `delay`.
async fn tmdb_sg1_as(tmdb: u64, episodes: Value, delay: Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{SG1_IMDB}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"tv_results": [{"id": tmdb}]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{tmdb}/season/1")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "episodes": episodes }))
                .set_delay(delay),
        )
        .mount(&server)
        .await;
    server
}

async fn add_xtream(pool: &PgPool, owner: db::UserId, server: &MockServer) {
    let credential = AccessCredential::Xtream {
        username: "uschi".into(),
        password: "p4ss".into(),
    };
    add_source(pool, owner, server, SourceType::Xtream, &credential).await;
}

async fn set_central_tmdb_key(pool: &PgPool, key: Option<&str>) {
    tivio::integrations::store::save_key(pool, &KEY, "tmdb", "api_key", key)
        .await
        .unwrap();
}

/// With Root's TMDB key Xtream gets TMDB's numbers by air date: both parts
/// of the pilot play TMDB's one pilot episode, "The Enemy Within" (aired
/// S1E3) TMDB's S1E2; the meta counts Xtream's episodes as available.
#[tokio::test]
async fn by_id_maps_through_tmdb_dates() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let tmdb = tmdb_sg1().await;
    let xtream = xtream_sg1().await;
    let tmdb_url = format!("{}/", tmdb.uri());
    let add = |pool: PgPool, owner| async move { add_xtream(&pool, owner, &xtream).await };
    let Some(s) = setup_bare("by_id_maps_through_tmdb_dates", &tvdb, &tmdb_url, None, add).await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    set_central_tmdb_key(&s.pool, Some("central-key")).await;
    let part_1 = stream_files(&s.app, &s.key, "tt0118480:tvdb:85750").await;
    let part_2 = stream_files(&s.app, &s.key, "tt0118480:tvdb:85751").await;
    let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
    // The DVD-only double record maps by its own air date.
    let dvd_double = stream_files(&s.app, &s.key, "tt0118480:tvdb:7497869").await;
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    // Shown in DVD order, the double record counts as available, too.
    tivio::series_order::set_override(&s.pool, SG1, Some(tivio::series_order::Order::Dvd))
        .await
        .unwrap();
    let (dvd_status, dvd_body) = meta(&s.app, &s.key, SG1_IMDB).await;
    tivio::series_order::set_override(&s.pool, SG1, None)
        .await
        .unwrap();
    set_central_tmdb_key(&s.pool, None).await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(part_1, ["9001.mkv"]);
    assert_eq!(part_2, ["9001.mkv"]);
    assert_eq!(enemy, ["9002.mkv"]);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(available(&body), vec![PILOT_1, PILOT_2, ENEMY, 85753]);
    assert_eq!(dvd_double, ["9001.mkv"]);
    assert_eq!(dvd_status, StatusCode::OK, "{dvd_body}");
    assert_eq!(available(&dvd_body), vec![PILOT_DVD, ENEMY, 85753]);
}

/// Without Root's TMDB key there is no TMDB mapping: Xtream gets the aired
/// numbers ("The Enemy Within" is aired S1E3).
#[tokio::test]
async fn by_id_without_tmdb_uses_aired_numbers() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let tmdb = tmdb_sg1().await;
    let xtream = xtream_sg1().await;
    let tmdb_url = format!("{}/", tmdb.uri());
    // `TMDB_API_KEY` lets Xtream find the series, it is no central key.
    let Some(s) = setup_bare(
        "by_id_without_tmdb_uses_aired_numbers",
        &tvdb,
        &tmdb_url,
        Some("env-key"),
        |pool: PgPool, owner| async move { add_xtream(&pool, owner, &xtream).await },
    )
    .await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    set_central_tmdb_key(&s.pool, None).await;
    let part_2 = stream_files(&s.app, &s.key, "tt0118480:tvdb:85751").await;
    let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(part_2, ["9002.mkv"]);
    assert_eq!(enemy, ["9003.mkv"]);
    let seasons = tmdb
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().contains("/season/"))
        .count();
    assert_eq!(seasons, 0);
}

/// Xtream with Root's TMDB key, where TMDB does not give a clear answer:
/// no Xtream stream rather than one by aired numbers (which may be another
/// episode in TMDB's counting). `case`: TMDB counts two episodes on the
/// day of "The Enemy Within" (TVDB one), or answers too late.
#[tokio::test]
async fn by_id_unclear_tmdb_gives_no_xtream_stream() {
    let _lock = LOCK.lock().await;
    let cases = [
        (
            "zwei am Tag",
            4701,
            json!([
                {"episode_number": 1, "air_date": "1997-07-27"},
                {"episode_number": 2, "air_date": "1997-08-01"},
                {"episode_number": 3, "air_date": "1997-08-01"}
            ]),
            Duration::ZERO,
        ),
        (
            "zu langsam",
            4702,
            json!([{"episode_number": 2, "air_date": "1997-08-01"}]),
            Duration::from_secs(5),
        ),
    ];
    for (case, tmdb_id, season, delay) in cases {
        let tvdb = tvdb_server(Duration::ZERO).await;
        let tmdb = tmdb_sg1_as(tmdb_id, season, delay).await;
        let xtream = xtream_sg1_as(tmdb_id).await;
        let tmdb_url = format!("{}/", tmdb.uri());
        let add = |pool: PgPool, owner| async move { add_xtream(&pool, owner, &xtream).await };
        let Some(s) = setup_bare(
            "by_id_unclear_tmdb_gives_no_xtream_stream",
            &tvdb,
            &tmdb_url,
            None,
            add,
        )
        .await
        else {
            return;
        };
        set_tvdb_key(&s.pool, Some("tvdb-key")).await;
        set_central_tmdb_key(&s.pool, Some("central-key")).await;
        let started = std::time::Instant::now();
        let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
        let elapsed = started.elapsed();
        set_central_tmdb_key(&s.pool, None).await;
        set_tvdb_key(&s.pool, None).await;
        tivio::series_order::forget(SG1);
        assert!(enemy.is_empty(), "{case}: {enemy:?}");
        assert!(elapsed < Duration::from_secs(3), "{case}: {elapsed:?}");
    }
}

/// TMDB fails on the IMDb lookup of the series: no Xtream stream (not the
/// aired numbers, as if TMDB knew no such series).
#[tokio::test]
async fn by_id_tmdb_lookup_failure_gives_no_xtream_stream() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    // The first lookup (the resolution's) fails; Xtream's own one later
    // finds the series, so only the resolution keeps it from playing.
    let tmdb = tmdb_sg1_as(4703, json!([]), Duration::ZERO).await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{SG1_IMDB}")))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&tmdb)
        .await;
    let xtream = xtream_sg1_as(4703).await;
    let tmdb_url = format!("{}/", tmdb.uri());
    let add = |pool: PgPool, owner| async move { add_xtream(&pool, owner, &xtream).await };
    let Some(s) = setup_bare(
        "by_id_tmdb_lookup_failure_gives_no_xtream_stream",
        &tvdb,
        &tmdb_url,
        None,
        add,
    )
    .await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    set_central_tmdb_key(&s.pool, Some("central-key")).await;
    let enemy = stream_files(&s.app, &s.key, "tt0118480:tvdb:85752").await;
    set_central_tmdb_key(&s.pool, None).await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert!(enemy.is_empty(), "{enemy:?}");
}

/// TMDB fails on the season list while the meta is built: Xtream's
/// episodes are not available, and that is kept briefly only (not the
/// six hours of a complete availability).
#[tokio::test]
async fn meta_tmdb_failure_keeps_xtream_availability_briefly() {
    let _lock = LOCK.lock().await;
    let tvdb = tvdb_server(Duration::ZERO).await;
    let tmdb = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/3/find/{SG1_IMDB}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"tv_results": [{"id": 4704}]})),
        )
        .mount(&tmdb)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/tv/4704/season/1"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tmdb)
        .await;
    let xtream = xtream_sg1_as(4704).await;
    let tmdb_url = format!("{}/", tmdb.uri());
    let add = |pool: PgPool, owner| async move { add_xtream(&pool, owner, &xtream).await };
    let Some(s) = setup_bare(
        "meta_tmdb_failure_keeps_xtream_availability_briefly",
        &tvdb,
        &tmdb_url,
        None,
        add,
    )
    .await
    else {
        return;
    };
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    set_central_tmdb_key(&s.pool, Some("central-key")).await;
    let (status, body) = meta(&s.app, &s.key, SG1_IMDB).await;
    let kept = available_cached_for(
        SG1,
        ProfileRef {
            user_id: s.owner,
            profile_index: 1,
        },
    );
    set_central_tmdb_key(&s.pool, None).await;
    set_tvdb_key(&s.pool, None).await;
    tivio::series_order::forget(SG1);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(available(&body), Vec::<u64>::new());
    assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{kept:?}");
}

// --- The stored mapping tried first: provisional unless confirmed ----------

/// What a `meta` request for `imdb` gave when TVDB's remote-id search
/// names `search` after `search_delay`, a Tivio catalog stored the mapping
/// `imdb` → SG-1 (TMDB `tmdb`) and SG-1's details take `details_delay`:
/// status, body, how long the list stays cached, whether it became the
/// last good list.
async fn stored_first(
    test: &str,
    imdb: &str,
    tmdb: u64,
    search: u64,
    search_delay: Duration,
    details_delay: Duration,
) -> Option<(StatusCode, Value, Option<Duration>, bool)> {
    let tvdb = tvdb_server(Duration::ZERO).await;
    Mock::given(method("GET"))
        .and(path(format!("/search/remoteid/{imdb}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"series": {"id": search}}]}))
                .set_delay(search_delay),
        )
        .mount(&tvdb)
        .await;
    if !details_delay.is_zero() {
        Mock::given(method("GET"))
            .and(path(format!("/series/{SG1}/extended")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": {
                        "id": SG1, "name": "Stargate SG-1", "overview": "A team.",
                        "year": "1997",
                        "remoteIds": [{"id": SG1_IMDB, "sourceName": "IMDB"}],
                        "seasonTypes": [{"type": "default"}, {"type": "dvd"}, {"type": "absolute"}],
                        "translations": {
                            "nameTranslations": [{"language": "deu", "name": "Stargate – Kommando SG-1"}],
                            "overviewTranslations": [{"language": "deu", "overview": "Ein Team."}]
                        }
                    }}))
                    .set_delay(details_delay),
            )
            .with_priority(1)
            .mount(&tvdb)
            .await;
    }
    let jelly = jellyfin(&dvd_library()).await;
    let s = setup(test, &tvdb, &jelly).await?;
    let forget_mapping = async || {
        sqlx::query(
            "DELETE FROM tivio.tmdb_ids WHERE kind = 'series' AND (tmdb = $1 OR imdb = $2)",
        )
        .bind(tmdb as i64)
        .bind(imdb)
        .execute(&s.pool)
        .await
        .unwrap();
    };
    forget_mapping().await;
    sqlx::query(
        "INSERT INTO tivio.tmdb_ids (kind, tmdb, imdb, tvdb, checked_at)
         VALUES ('series', $1, $2, $3, now())",
    )
    .bind(tmdb as i64)
    .bind(imdb)
    .bind(SG1 as i64)
    .execute(&s.pool)
    .await
    .unwrap();
    set_tvdb_key(&s.pool, Some("tvdb-key")).await;
    let series = SeriesKey::Imdb(imdb.into());
    forget_key(&series);
    let (status, body) = meta(&s.app, &s.key, imdb).await;
    let kept = cached_for(&series, "deu");
    let last_good = tivio::series_meta::has_last_good(&series, "deu");
    set_tvdb_key(&s.pool, None).await;
    forget_key(&series);
    forget_mapping().await;
    tivio::series_order::forget(SG1);
    Some((status, body, kept, last_good))
}

/// TVDB's remote-id search is slow (3 s): the stored mapping's series is
/// served at once, but the search has not confirmed it, so the list is kept
/// only briefly and not as the last good list (a later lookup with the
/// search's answer must not find the ids settled on another series).
#[tokio::test]
async fn meta_stored_mapping_unconfirmed_is_provisional() {
    let _lock = LOCK.lock().await;
    let Some((status, body, kept, last_good)) = stored_first(
        "meta_stored_mapping_unconfirmed_is_provisional",
        "tt0203280",
        27360,
        SG1,
        Duration::from_secs(3),
        Duration::ZERO,
    )
    .await
    else {
        return;
    };
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["videos"][0]["id"], "tt0203280:tvdb:7497869");
    assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{kept:?}");
    assert!(!last_good);
}

/// The search answers after the head start but before the stored
/// mapping's list is built, naming the same series: kept for the day and
/// as the last good list.
#[tokio::test]
async fn meta_stored_mapping_confirmed_late_is_cached() {
    let _lock = LOCK.lock().await;
    let Some((status, body, kept, last_good)) = stored_first(
        "meta_stored_mapping_confirmed_late_is_cached",
        "tt0203281",
        27361,
        SG1,
        Duration::from_millis(1100),
        Duration::from_millis(500),
    )
    .await
    else {
        return;
    };
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["videos"][0]["id"], "tt0203281:tvdb:7497869");
    assert!(
        kept.is_some_and(|d| d > Duration::from_secs(23 * 3600)),
        "{kept:?}"
    );
    assert!(last_good);
}

/// The search answers late naming another series than the stored mapping:
/// the mapping's list is served, but kept only briefly and not as the last
/// good list (the next lookup builds the search's).
#[tokio::test]
async fn meta_stored_mapping_contradicted_is_provisional() {
    let _lock = LOCK.lock().await;
    let Some((status, body, kept, last_good)) = stored_first(
        "meta_stored_mapping_contradicted_is_provisional",
        "tt0203282",
        27362,
        999_999_903,
        Duration::from_millis(1100),
        Duration::from_millis(500),
    )
    .await
    else {
        return;
    };
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["meta"]["videos"][0]["id"], "tt0203282:tvdb:7497869");
    assert!(kept.is_some_and(|d| d <= FAILURE_TTL), "{kept:?}");
    assert!(!last_good);
}

/// The search answers within the head start, naming the stored mapping's
/// series: the normal case, kept for the day and as the last good list.
#[tokio::test]
async fn meta_stored_mapping_search_in_time_is_cached() {
    let _lock = LOCK.lock().await;
    let Some((status, body, kept, last_good)) = stored_first(
        "meta_stored_mapping_search_in_time_is_cached",
        "tt0203283",
        27363,
        SG1,
        Duration::ZERO,
        Duration::ZERO,
    )
    .await
    else {
        return;
    };
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        kept.is_some_and(|d| d > Duration::from_secs(23 * 3600)),
        "{kept:?}"
    );
    assert!(last_good);
}
