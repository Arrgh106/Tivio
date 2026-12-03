//! The request entry in the add-on's stream list and its link
//! (`/addon/{key}/anfrage/{blob}.mp4`); for now the device test: the entry
//! "Test request" only writes an audit entry.

mod common;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, Source, SourceType, UserId};
use tivio::i18n::Lang;
use tivio::requests::arr::ServiceKind;
use tivio::requests::clips::{self, Clip};
use tivio::requests::guard::AUTOPLAY_GUARD;
use tivio::requests::link::{RequestKind, RequestTarget, open_request, seal_request};
use tower::ServiceExt;
use wiremock::matchers::{any, header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
const UNKNOWN: &str = "tt999";

fn profile(user_id: UserId, profile_index: i16) -> ProfileRef {
    ProfileRef {
        user_id,
        profile_index,
    }
}

fn fixture(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/plex/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn plex_api(p: &str, token: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(p.to_string()))
        .and(header_is("x-plex-token", token))
}

/// A Plex server whose library (sections, movies, shows) knows "The Matrix"
/// (tt0133093) as ratingKey 501 for `token`, with its detail.
async fn mount_plex(server: &MockServer, token: &str) {
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    plex_api("/library/sections", token)
        .respond_with(ok(fixture("sections.json")))
        .mount(server)
        .await;
    plex_api("/library/sections/1/all", token)
        .and(query_param("includeGuids", "1"))
        .respond_with(ok(fixture("movies_section.json")))
        .mount(server)
        .await;
    plex_api("/library/sections/2/all", token)
        .and(query_param("includeGuids", "1"))
        .respond_with(ok(fixture("shows_section.json")))
        .mount(server)
        .await;
    plex_api("/library/metadata/501", token)
        .respond_with(ok(fixture("movie_detail.json")))
        .mount(server)
        .await;
}

async fn setup(test: &str) -> Option<(String, PgPool, Router)> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let state = common::state(&url, "http://127.0.0.1:9").await;
    Some((url, pool, tivio::app(state, Router::new())))
}

async fn plex_source(pool: &PgPool, owner: UserId, name: &str, server: &MockServer) -> Source {
    db::create_source(
        pool,
        &KEY,
        &Actor::User(owner),
        Some(owner),
        NewSource {
            kind: SourceType::Plex,
            name: name.to_owned(),
            internal_url: Some(server.uri()),
            home_url: None,
            public_url: format!("https://{name}.example"),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
}

/// Gives profile `p` (of the source's owner) its own access with `token`.
async fn assign(pool: &PgPool, source: &Source, p: ProfileRef, token: &str) {
    let owner = Actor::User(source.owner_user_id.unwrap());
    let credential = AccessCredential::Plex {
        token: token.to_owned(),
    };
    let label = format!("Profil {}", p.profile_index);
    let access = db::create_access(pool, &KEY, &owner, source.id, &label, &credential)
        .await
        .unwrap();
    db::grant_access(pool, &owner, access, p.user_id)
        .await
        .unwrap();
    db::assign_profile(pool, PUBLIC_URL, &owner, p, access)
        .await
        .unwrap();
}

/// The add-on key of a profile, read from its managed add-on row.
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

async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(header::HeaderName, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(name, *value);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

async fn streams(app: &Router, key: &str, kind: &str, id: &str) -> Vec<Value> {
    let (status, _, body) = request(
        app,
        Method::GET,
        &format!("/addon/{key}/stream/{kind}/{id}.json"),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&body).unwrap();
    body["streams"].as_array().unwrap().clone()
}

/// The path of a request link (without the host).
fn link_path(entry: &Value) -> String {
    entry["url"]
        .as_str()
        .unwrap()
        .strip_prefix(PUBLIC_URL)
        .unwrap()
        .to_owned()
}

/// The services are one row per kind for the whole database: the tests
/// that change them run one at a time.
static SERVICE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Removes both services, then stores Radarr, `complete` or without the
/// minimum availability. Nothing listens at its address: the test entry
/// never calls it.
async fn only_radarr(pool: &PgPool, complete: bool) {
    sqlx::query("DELETE FROM tivio.request_services")
        .execute(pool)
        .await
        .unwrap();
    db::requests::save_request_service(
        pool,
        &KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        db::requests::ServiceUpdate {
            url: "http://127.0.0.1:9".to_owned(),
            api_key: Some("radarr-key".to_owned()),
            quality_profile_id: Some(4),
            quality_profile_name: Some("HD".to_owned()),
            root_folder_path: Some("/movies".to_owned()),
            minimum_availability: complete.then(|| "released".to_owned()),
        },
    )
    .await
    .unwrap();
}

async fn set_right(pool: &PgPool, p: ProfileRef, on: bool) {
    db::requests::set_may_request(pool, PUBLIC_URL, &Actor::Root, p, on)
        .await
        .unwrap();
}

/// A new account whose profile 1 may request (no source).
async fn requesting_profile(url: &str, pool: &PgPool) -> (ProfileRef, String) {
    let (a, _) = common::create_user(url).await;
    let p = profile(a, 1);
    set_right(pool, p, true).await;
    let key = addon_key(pool, p).await;
    (p, key)
}

/// A new account whose profile 1 may request and has a Plex source (which
/// lacks [`UNKNOWN`]): its add-on key stays when the right or the service
/// goes. Keep the server alive.
async fn requesting_profile_with_source(
    url: &str,
    pool: &PgPool,
    name: &str,
) -> (ProfileRef, String, MockServer) {
    let (a, _) = common::create_user(url).await;
    let server = MockServer::start().await;
    mount_plex(&server, "TOK").await;
    let source = plex_source(pool, a, name, &server).await;
    let p = profile(a, 1);
    assign(pool, &source, p, "TOK").await;
    set_right(pool, p, true).await;
    let key = addon_key(pool, p).await;
    (p, key, server)
}

async fn test_audits(pool: &PgPool, p: ProfileRef) -> Vec<(String, Value)> {
    sqlx::query_as(
        "SELECT target, details FROM tivio.audit_log
          WHERE action = 'request.test' AND actor_user_id = $1 ORDER BY id",
    )
    .bind(p.user_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn test_entry_only_with_right_and_service_when_nothing_found() {
    let Some((url, pool, app)) =
        setup("test_entry_only_with_right_and_service_when_nothing_found").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    for (kind, id) in [("movie", UNKNOWN), ("series", "tt999:1:2")] {
        let list = streams(&app, &key, kind, id).await;
        assert_eq!(list.len(), 1, "{kind}/{id}: {list:?}");
        let entry = &list[0];
        assert_eq!(entry["name"], "Tivio");
        assert_eq!(entry["title"], "Test request – tap to try");
        let link = entry["url"].as_str().unwrap();
        assert!(
            link.starts_with(&format!("{PUBLIC_URL}/addon/{key}/anfrage/")),
            "{link}"
        );
        assert!(link.ends_with(".mp4"), "{link}");
        assert_eq!(entry["behaviorHints"], json!({}));
        let blob = link
            .rsplit('/')
            .next()
            .unwrap()
            .strip_suffix(".mp4")
            .unwrap();
        let target = open_request(&KEY, &key, blob, common::now()).unwrap();
        assert_eq!(target.k, RequestKind::Test);
        assert_eq!(target.i, format!("{kind}/{id}"));
        assert_eq!((target.u, target.p), (p.user_id, p.profile_index));
        assert_eq!(target.l, "en");
    }

    // Without the right: nothing, also with a source that lacks the title.
    let (b, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    mount_plex(&server, "TOK-B").await;
    let source = plex_source(&pool, b, "ohne-recht", &server).await;
    let other = profile(b, 1);
    assign(&pool, &source, other, "TOK-B").await;
    let other_key = addon_key(&pool, other).await;
    assert_eq!(
        streams(&app, &other_key, "movie", UNKNOWN).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn no_test_entry_without_complete_service() {
    let Some((url, pool, app)) = setup("no_test_entry_without_complete_service").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (_, key) = requesting_profile(&url, &pool).await;
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);

    // The profile keeps its key here only because it gets a source; without
    // one its add-on row goes with the last complete service.
    only_radarr(&pool, false).await;
    let unknown_key = streams(&app, &key, "movie", UNKNOWN).await;
    assert_eq!(unknown_key, Vec::<Value>::new());

    // A profile with a source keeps its key: still no entry.
    only_radarr(&pool, true).await;
    let (_, key, _server) = requesting_profile_with_source(&url, &pool, "unvollstaendig").await;
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);
    only_radarr(&pool, false).await;
    assert_eq!(
        streams(&app, &key, "movie", UNKNOWN).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn no_test_entry_when_a_source_fails() {
    let Some((url, pool, app)) = setup("no_test_entry_when_a_source_fails").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (a, _) = common::create_user(&url).await;
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let source = plex_source(&pool, a, "defekt", &server).await;
    let p = profile(a, 1);
    assign(&pool, &source, p, "TOK").await;
    set_right(&pool, p, true).await;
    let key = addon_key(&pool, p).await;
    assert_eq!(
        streams(&app, &key, "movie", UNKNOWN).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn no_test_entry_when_streams_found() {
    let Some((url, pool, app)) = setup("no_test_entry_when_streams_found").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (_, key, _server) = requesting_profile_with_source(&url, &pool, "voll").await;

    let list = streams(&app, &key, "movie", "tt0133093").await;
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(
        list.iter()
            .all(|s| !s["url"].as_str().unwrap().contains("/anfrage/"))
    );
    // The same source without the title: the entry.
    assert_eq!(streams(&app, &key, "movie", UNKNOWN).await.len(), 1);
}

#[tokio::test]
async fn head_and_late_range_never_trigger() {
    let Some((url, pool, app)) = setup("head_and_late_range_never_trigger").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let link = link_path(&entry);
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let (status, headers, body) = request(&app, Method::HEAD, &link, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(body.is_empty());

    let (status, headers, body) =
        request(&app, Method::GET, &link, &[(header::RANGE, "bytes=100-")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    // Without an action: the status clip.
    assert_eq!(body, &clips::bytes(Clip::Status, Lang::En)[100..]);

    assert!(test_audits(&pool, p).await.is_empty());
}

#[tokio::test]
async fn get_right_after_the_list_is_autoplay() {
    let Some((url, pool, app)) = setup("get_right_after_the_list_is_autoplay").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);

    let (status, _, body) = request(&app, Method::GET, &link_path(&entry), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, clips::bytes(Clip::ChooseToRequest, Lang::En));
    // The player's follow-up ranges get the same clip.
    let (status, _, body) = request(
        &app,
        Method::GET,
        &link_path(&entry),
        &[(header::RANGE, "bytes=1000-")],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, &clips::bytes(Clip::ChooseToRequest, Lang::En)[1000..]);
    assert!(test_audits(&pool, p).await.is_empty());
}

/// A player that autoplays the clip and then replays or re-buffers it
/// (HEAD, ranges, a new GET from the start) never acts; the window ends
/// only after quiet.
#[tokio::test]
async fn replays_inside_the_autoplay_window_stay_choose() {
    let Some((url, pool, app)) = setup("replays_inside_the_autoplay_window_stay_choose").await
    else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let link = link_path(&streams(&app, &key, "movie", UNKNOWN).await.remove(0));
    let choose = clips::bytes(Clip::ChooseToRequest, Lang::En);
    let start = tokio::time::Instant::now();

    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, choose);
    tokio::time::sleep_until(start + Duration::from_millis(2500)).await;
    let (status, _, _) = request(&app, Method::HEAD, &link, &[]).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep_until(start + Duration::from_millis(5000)).await;
    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, choose);
    assert!(test_audits(&pool, p).await.is_empty());

    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (_, _, body) = request(&app, Method::GET, &link, &[]).await;
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::En));
    assert_eq!(test_audits(&pool, p).await.len(), 1);
}

#[tokio::test]
async fn deliberate_get_triggers_once() {
    let Some((url, pool, app)) = setup("deliberate_get_triggers_once").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;

    let requested = clips::bytes(Clip::Requested, Lang::En);
    let (status, headers, body) = request(&app, Method::GET, &link_path(&entry), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(body, requested);
    let audits = test_audits(&pool, p).await;
    assert_eq!(audits.len(), 1);
    let (target, details) = &audits[0];
    assert_eq!(target, &format!("profile:{}:1", p.user_id));
    assert_eq!(details, &json!({ "title_id": format!("movie/{UNKNOWN}") }));
    let details = details.to_string();
    assert!(!details.contains(&key) && !details.contains("anfrage"));

    // Tapping again (and the player's ranges) within the lock: same clip,
    // no second entry.
    let (_, _, body) = request(&app, Method::GET, &link_path(&entry), &[]).await;
    assert_eq!(body, requested);
    let (status, _, body) = request(
        &app,
        Method::GET,
        &link_path(&entry),
        &[(header::RANGE, "bytes=0-")],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, requested);
    assert_eq!(test_audits(&pool, p).await.len(), 1);
}

#[tokio::test]
async fn foreign_expired_or_revoked_links_are_404() {
    let Some((url, pool, app)) = setup("foreign_expired_or_revoked_links_are_404").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key, _server) = requesting_profile_with_source(&url, &pool, "widerruf").await;
    let (_, other_key) = requesting_profile(&url, &pool).await;
    let entry = streams(&app, &key, "movie", UNKNOWN).await.remove(0);
    let link = link_path(&entry);
    let blob = link.rsplit('/').next().unwrap().to_owned();
    let get = |uri: String| {
        let app = app.clone();
        async move { request(&app, Method::GET, &uri, &[]).await.0 }
    };

    // Valid as issued (HEAD: no action).
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::OK
    );
    // Another key's path.
    assert_eq!(
        get(format!("/addon/{other_key}/anfrage/{blob}")).await,
        StatusCode::NOT_FOUND
    );
    // Without ".mp4", broken.
    assert_eq!(
        get(format!(
            "/addon/{key}/anfrage/{}",
            blob.trim_end_matches(".mp4")
        ))
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(format!("/addon/{key}/anfrage/AAAA.mp4")).await,
        StatusCode::NOT_FOUND
    );
    // Issued 25 hours ago.
    let old = RequestTarget {
        k: RequestKind::Test,
        i: format!("movie/{UNKNOWN}"),
        m: None,
        s: None,
        u: p.user_id,
        p: p.profile_index,
        l: "en".to_owned(),
        t: common::now() - 25 * 60 * 60,
    };
    let old_blob = seal_request(&KEY, &key, &old);
    assert_eq!(
        get(format!("/addon/{key}/anfrage/{old_blob}.mp4")).await,
        StatusCode::NOT_FOUND
    );
    // For another profile, sealed with this key.
    let wrong = RequestTarget {
        p: 2,
        t: common::now(),
        ..old.clone()
    };
    let wrong_blob = seal_request(&KEY, &key, &wrong);
    assert_eq!(
        get(format!("/addon/{key}/anfrage/{wrong_blob}.mp4")).await,
        StatusCode::NOT_FOUND
    );

    // Service gone, then back; right taken.
    db::requests::delete_request_service(&pool, PUBLIC_URL, &Actor::Root, ServiceKind::Radarr)
        .await
        .unwrap();
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::NOT_FOUND
    );
    only_radarr(&pool, true).await;
    assert_eq!(
        request(&app, Method::HEAD, &link, &[]).await.0,
        StatusCode::OK
    );
    set_right(&pool, p, false).await;
    assert_eq!(get(link.clone()).await, StatusCode::NOT_FOUND);
    assert!(test_audits(&pool, p).await.is_empty());
}

#[tokio::test]
async fn test_entry_uses_profile_language() {
    let Some((url, pool, app)) = setup("test_entry_uses_profile_language").await else {
        return;
    };
    let _turn = SERVICE_LOCK.lock().await;
    only_radarr(&pool, true).await;
    let (p, key) = requesting_profile(&url, &pool).await;

    // The device's language without one of the profile.
    let (_, _, body) = request(
        &app,
        Method::GET,
        &format!("/addon/{key}/stream/movie/{UNKNOWN}.json"),
        &[(header::ACCEPT_LANGUAGE, "de-DE,en;q=0.5")],
    )
    .await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        body["streams"][0]["title"],
        "Test-Anfrage – zum Ausprobieren antippen"
    );

    let admin = common::admin_pool(&url).await;
    sqlx::query(
        "INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json)
         VALUES ($1, 1, 'mobile', $2)",
    )
    .bind(p.user_id)
    .bind(json!({"version": 4, "features": {"tmdb_settings": {
        "tmdb_language": {"type": "string", "value": "de-DE"},
        "tmdb_api_key": {"type": "string", "value": "secret"}
    }}}))
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;

    let list = streams(&app, &key, "movie", UNKNOWN).await;
    assert_eq!(list[0]["title"], "Test-Anfrage – zum Ausprobieren antippen");
    // The profile's language wins over the device's.
    let (_, _, body) = request(
        &app,
        Method::GET,
        &format!("/addon/{key}/stream/movie/{UNKNOWN}.json"),
        &[(header::ACCEPT_LANGUAGE, "en")],
    )
    .await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        body["streams"][0]["title"],
        "Test-Anfrage – zum Ausprobieren antippen"
    );

    // Its clips are German too.
    tokio::time::sleep(AUTOPLAY_GUARD + Duration::from_millis(200)).await;
    let (_, _, body) = request(&app, Method::GET, &link_path(&list[0]), &[]).await;
    assert_eq!(body, clips::bytes(Clip::Requested, Lang::De));

    // The function hands out the language only.
    let settings: Vec<Value> =
        sqlx::query_scalar("SELECT settings FROM tivio.profile_tmdb_language_settings($1, 1)")
            .bind(p.user_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        settings,
        vec![json!({"features": {"tmdb_settings": {
            "tmdb_language": {"type": "string", "value": "de-DE"}
        }}})]
    );
}
