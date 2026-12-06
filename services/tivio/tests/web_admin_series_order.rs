//! Root's page "Serien-Reihenfolge" (`/manage/verwaltung/serien-reihenfolge`): search a
//! series, see the order Tivio detected, set or take back Root's order.
//!
//! The TVDB access is one global row and the detection reads every assigned
//! source of the instance: the tests run one at a time ([`LOCK`]).

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::net::NetPolicy;
use tivio::session::{self, SessionData, Tokens};
use tivio::tivio_keys::{self, TVDB_APIKEY, TVDB_PIN};
use tivio::tvdb::Tvdb;
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PAGE: &str = "/manage/verwaltung/serien-reihenfolge";
const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";
/// Stargate SG-1 at TVDB and IMDb.
const SG1: u64 = 72449;
const SG1_IMDB: &str = "tt0118480";
/// A show TVDB knows in aired order only.
const SHORT: u64 = 555001;
const PILOT_DVD: u64 = 7497869;
const PILOT_1: u64 = 85750;
const PILOT_2: u64 = 85751;
const ENEMY: u64 = 85752;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// --- TVDB and library ------------------------------------------------------

fn tvdb_list(episodes: &[(u64, u32, u32)]) -> ResponseTemplate {
    let eps: Vec<Value> = episodes
        .iter()
        .map(|(id, s, n)| {
            json!({"id": id, "seasonNumber": s, "number": n, "name": format!("Folge {id}"),
                   "overview": "Text.", "aired": "1997-09-01", "runtime": 44})
        })
        .collect();
    ResponseTemplate::new(200)
        .set_body_json(json!({"data": {"episodes": eps}, "links": {"next": null}}))
}

async fn tvdb_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"token": "t"}})))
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
        .and(path("/search"))
        .and(query_param("type", "series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"tvdb_id": SG1.to_string(), "name": "Stargate SG-1", "year": "1997"},
            {"tvdb_id": SHORT.to_string(), "name": "Stargate Short", "year": "2001"}
        ]})))
        .mount(&server)
        .await;
    for (id, name, orders) in [
        (SG1, "Stargate SG-1", json!(["default", "dvd", "absolute"])),
        (SHORT, "Stargate Short", json!(["default"])),
    ] {
        let season_types: Vec<Value> = orders
            .as_array()
            .unwrap()
            .iter()
            .map(|o| json!({"type": o}))
            .collect();
        Mock::given(method("GET"))
            .and(path(format!("/series/{id}/extended")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {
                "id": id, "name": name, "year": "1997",
                "remoteIds": [{"id": SG1_IMDB, "sourceName": "IMDB"}],
                "seasonTypes": season_types
            }})))
            .mount(&server)
            .await;
    }
    let mut aired = vec![(PILOT_1, 1, 1), (PILOT_2, 1, 2)];
    aired.extend((0..20).map(|i| (ENEMY + i, 1, 3 + i as u32)));
    let mut dvd = vec![(PILOT_DVD, 1, 1)];
    dvd.extend((0..20).map(|i| (ENEMY + i, 1, 2 + i as u32)));
    for lang in ["deu", "eng"] {
        for (order, list) in [("default", &aired), ("dvd", &dvd)] {
            Mock::given(method("GET"))
                .and(path(format!("/series/{SG1}/episodes/{order}/{lang}")))
                .and(query_param("page", "0"))
                .respond_with(tvdb_list(list))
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

/// A Jellyfin holding SG-1 numbered like the DVDs.
async fn jellyfin() -> MockServer {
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
    let items = json!([
        {"Id": "e1", "Type": "Episode", "ParentIndexNumber": 1, "IndexNumber": 1,
         "ProviderIds": {"Tvdb": PILOT_DVD.to_string()}},
        {"Id": "e2", "Type": "Episode", "ParentIndexNumber": 1, "IndexNumber": 2,
         "ProviderIds": {"Tvdb": ENEMY.to_string()}},
    ]);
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

/// Assigns a Jellyfin at `server` to profile 1 of `owner`; returns the
/// profile's add-on key.
async fn add_jellyfin(pool: &PgPool, owner: UserId, server: &MockServer) -> String {
    let actor = Actor::User(owner);
    let source = db::create_source(
        pool,
        &KEY,
        &actor,
        Some(owner),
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
    db::grant_access(pool, &actor, access, owner).await.unwrap();
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    db::assign_profile(pool, PUBLIC_URL, &actor, profile, access)
        .await
        .unwrap();
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(owner)
    .bind(1_i32)
    .fetch_one(pool)
    .await
    .unwrap();
    url.strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned()
}

// --- Browser ---------------------------------------------------------------

struct Browser {
    cookie: String,
    csrf: String,
}

fn user_browser(user: UserId) -> Browser {
    let session = SessionData::new(Tokens {
        access_token: common::access_token(user, 3600),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session);
    Browser {
        cookie: set_cookie.split(';').next().unwrap().to_owned(),
        csrf: session::csrf_token(&common::SECRET_KEY, &session.session_id),
    }
}

fn encode(fields: &[(String, String)]) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    form.finish()
}

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, fields: &[(&str, &str)], csrf: bool) -> Request<Body> {
        let mut all: Vec<(String, String)> = Vec::new();
        if csrf {
            all.push(("csrf".to_owned(), self.csrf.clone()));
        }
        all.extend(
            fields
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned())),
        );
        Request::post(PAGE)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(encode(&all)))
            .unwrap()
    }
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String, Option<String>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|l| l.to_str().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap(), location)
}

struct Ctx {
    app: Router,
    pool: PgPool,
    root: Browser,
    owner: UserId,
    key: String,
    since: i64,
    _tvdb: MockServer,
    _jelly: MockServer,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

/// The app with TVDB and a library in DVD order; the stored orders of the
/// test series are forgotten, TVDB access stored when `access`.
async fn setup(test: &str, access: bool) -> Option<Ctx> {
    let url = common::db_url(test)?;
    let lock = LOCK.lock().await;
    let tvdb = tvdb_server().await;
    let jelly = jellyfin().await;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tvdb = Arc::new(Tvdb::new(
        tvdb.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.series_order")
        .execute(&pool)
        .await
        .unwrap();
    for id in [SG1, SHORT] {
        tivio::series_order::forget(id);
    }
    set_tvdb_key(&pool, access.then_some("tvdb-key")).await;
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, true)
        .await
        .unwrap();
    drop(conn);
    let (owner, _) = common::create_user(&url).await;
    let key = add_jellyfin(&pool, owner, &jelly).await;
    let since: i64 = sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM tivio.audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    let root = common::root_browser(&pool).await;
    Some(Ctx {
        app: tivio::app(state, web::routes()),
        pool,
        root: Browser {
            cookie: root.cookie,
            csrf: root.csrf,
        },
        owner,
        key,
        since,
        _tvdb: tvdb,
        _jelly: jelly,
        _lock: lock,
    })
}

impl Ctx {
    async fn page(&self, query: &str) -> String {
        let (status, html, _) = send(&self.app, self.root.get(&format!("{PAGE}{query}"))).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        html
    }

    /// The add-on's meta of SG-1: the order it follows and where it is from.
    async fn meta_order(&self) -> (String, String) {
        let req = Request::get(format!("/addon/{}/meta/series/{SG1_IMDB}.json", self.key))
            .body(Body::empty())
            .unwrap();
        let (status, body, _) = send(&self.app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let meta: Value = serde_json::from_str(&body).unwrap();
        let tivio = &meta["meta"]["behaviorHints"]["tivio"];
        (
            tivio["order"].as_str().unwrap().to_owned(),
            tivio["order_source"].as_str().unwrap().to_owned(),
        )
    }

    async fn stored_override(&self) -> Option<String> {
        sqlx::query_scalar("SELECT override FROM tivio.series_order WHERE tvdb_series = $1")
            .bind(SG1 as i64)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
            .flatten()
    }

    async fn audit(&self) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, target, details FROM tivio.audit_log
              WHERE actor_kind = 'root' AND id > $1 AND action LIKE 'series_order.%'
              ORDER BY id",
        )
        .bind(self.since)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn done(self) {
        sqlx::query("DELETE FROM tivio.series_order")
            .execute(&self.pool)
            .await
            .unwrap();
        tivio::series_order::forget(SG1);
        set_tvdb_key(&self.pool, None).await;
        let _ = self.owner;
    }
}

/// The markup of the row of series `id`.
fn row_of(html: &str, id: u64) -> &str {
    let start = html
        .find(&format!(r#"data-series="{id}""#))
        .unwrap_or_else(|| panic!("row of {id} missing"));
    let end = html[start + 1..]
        .find("data-series=\"")
        .map_or(html.len(), |e| start + 1 + e);
    &html[start..end]
}

// --- Tests -----------------------------------------------------------------

#[tokio::test]
async fn only_root_sees_page() {
    let Some(ctx) = setup("so_only_root_sees_page", true).await else {
        return;
    };
    let user = user_browser(ctx.owner);
    let (status, ..) = send(&ctx.app, user.get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, location) =
        send(&ctx.app, Request::get(PAGE).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.is_some());
    // A user cannot save either.
    let (status, ..) = send(
        &ctx.app,
        user.post(&[("serie", "72449"), ("o:72449", "aired")], true),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(ctx.stored_override().await, None);
    // Root sees it, with the menu entry after "Integrationen".
    let html = ctx.page("").await;
    assert!(html.contains("Serien-Reihenfolge"));
    let integrations = html.find("/manage/verwaltung/integrationen").unwrap();
    let series = html
        .find(r#"href="/manage/verwaltung/serien-reihenfolge""#)
        .unwrap();
    assert!(integrations < series);
    ctx.done().await;
}

#[tokio::test]
async fn search_shows_detected_order() {
    let Some(ctx) = setup("so_search_shows_detected_order", true).await else {
        return;
    };
    // By IMDb id.
    let html = ctx.page(&format!("?q={SG1_IMDB}")).await;
    let row = row_of(&html, SG1);
    assert!(row.contains("Stargate SG-1"), "{row}");
    assert!(row.contains(r#"data-order="dvd""#), "{row}");
    assert!(row.contains(r#"data-source="auto""#), "{row}");
    assert!(row.contains("Erkannt: DVD"), "{row}");
    for label in ["Automatisch", "Ausstrahlung", "DVD", "Absolut"] {
        assert!(
            row.contains(&format!(">{label}</option>")),
            "{label}: {row}"
        );
    }
    // By TVDB id.
    let html = ctx.page(&format!("?q={SG1}")).await;
    assert!(row_of(&html, SG1).contains("Stargate SG-1"));
    // By name: both hits; the show without DVD order offers no DVD.
    let html = ctx.page("?q=stargate").await;
    assert!(row_of(&html, SG1).contains(r#"value="dvd""#));
    let short = row_of(&html, SHORT);
    assert!(short.contains("Stargate Short"));
    assert!(short.contains(r#"value="aired""#));
    assert!(!short.contains(r#"value="dvd""#));
    assert!(!short.contains(r#"value="absolute""#));
    // Nothing found.
    let html = ctx.page("?q=tt9999999").await;
    assert!(html.contains("Keine Serie gefunden."));
    // No key or token on the page.
    assert!(!html.contains("tvdb-key"));
    ctx.done().await;
}

/// Review focus: after saving, the add-on's `meta` follows the new order.
#[tokio::test]
async fn save_override_changes_next_meta() {
    let Some(ctx) = setup("so_save_override_changes_next_meta", true).await else {
        return;
    };
    assert_eq!(ctx.meta_order().await, ("dvd".into(), "auto".into()));
    let (status, _, location) = send(
        &ctx.app,
        ctx.root
            .post(&[("serie", "72449"), ("o:72449", "aired")], true),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.unwrap().starts_with(PAGE));
    assert_eq!(ctx.stored_override().await.as_deref(), Some("aired"));
    assert_eq!(ctx.meta_order().await, ("aired".into(), "admin".into()));
    let audit = ctx.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].1, format!("series:{SG1}"));
    assert_eq!(audit[0].2["order"], "aired");
    // The page lists it, also without a search.
    let html = ctx.page("").await;
    let row = row_of(&html, SG1);
    assert!(row.contains(r#"data-source="admin""#), "{row}");
    assert!(row.contains("Stargate SG-1"), "{row}");
    ctx.done().await;
}

/// "Alle neu erkennen": an outdated stored detection is no longer used,
/// the series is detected anew from the library (DVD); audited.
#[tokio::test]
async fn redetect_all_drops_outdated_detection() {
    let Some(ctx) = setup("so_redetect_all", true).await else {
        return;
    };
    assert_eq!(ctx.meta_order().await, ("dvd".into(), "auto".into()));
    // An outdated detection, as from library ids fixed since.
    sqlx::query(
        "UPDATE tivio.series_order SET detected = 'aired', detected_at = now()
          WHERE tvdb_series = $1",
    )
    .bind(SG1 as i64)
    .execute(&ctx.pool)
    .await
    .unwrap();
    tivio::series_order::forget(SG1);
    assert_eq!(ctx.meta_order().await, ("aired".into(), "auto".into()));
    let (status, _, location) = send(&ctx.app, ctx.root.post(&[("neu_erkennen", "1")], true)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.unwrap().ends_with("?neu=1"));
    assert_eq!(ctx.meta_order().await, ("dvd".into(), "auto".into()));
    let audit = ctx.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "series_order.redetect");
    assert!(ctx.page("").await.contains("data-series-redetect"));
    ctx.done().await;
}

#[tokio::test]
async fn reset_to_auto() {
    let Some(ctx) = setup("so_reset_to_auto", true).await else {
        return;
    };
    tivio::series_order::set_override(&ctx.pool, SG1, Some(tivio::series_order::Order::Aired))
        .await
        .unwrap();
    assert_eq!(ctx.meta_order().await, ("aired".into(), "admin".into()));
    // Unchanged rows are not written again.
    let (status, ..) = send(
        &ctx.app,
        ctx.root
            .post(&[("serie", "72449"), ("o:72449", "aired")], true),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(ctx.audit().await.is_empty());
    // An order that does not exist is refused.
    let (status, ..) = send(
        &ctx.app,
        ctx.root
            .post(&[("serie", "72449"), ("o:72449", "chaos")], true),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(ctx.stored_override().await.as_deref(), Some("aired"));
    // Back to automatic.
    let (status, ..) = send(
        &ctx.app,
        ctx.root.post(&[("serie", "72449"), ("o:72449", "")], true),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(ctx.stored_override().await, None);
    assert_eq!(ctx.meta_order().await, ("dvd".into(), "auto".into()));
    let audit = ctx.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].2["order"], "auto");
    ctx.done().await;
}

#[tokio::test]
async fn csrf_required() {
    let Some(ctx) = setup("so_csrf_required", true).await else {
        return;
    };
    let (status, ..) = send(
        &ctx.app,
        ctx.root
            .post(&[("serie", "72449"), ("o:72449", "aired")], false),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(ctx.stored_override().await, None);
    ctx.done().await;
}

/// Without TVDB access the page says so and lists the stored orders only.
#[tokio::test]
async fn without_tvdb_access_lists_overrides_only() {
    let Some(ctx) = setup("so_without_tvdb_access", false).await else {
        return;
    };
    tivio::series_order::set_override(&ctx.pool, SG1, Some(tivio::series_order::Order::Dvd))
        .await
        .unwrap();
    let html = ctx.page(&format!("?q={SG1_IMDB}")).await;
    assert!(html.contains("TVDB-Zugang"), "{html}");
    assert!(!html.contains(r#"type="search""#));
    let row = row_of(&html, SG1);
    assert!(row.contains(&format!("TVDB-Serie {SG1}")), "{row}");
    assert!(row.contains(r#"value="dvd" selected"#), "{row}");
    ctx.done().await;
}

/// A series id past the database's range is refused (400), nothing stored.
#[tokio::test]
async fn series_id_overflow_is_refused() {
    let Some(ctx) = setup("so_series_id_overflow_is_refused", true).await else {
        return;
    };
    let big = (i64::MAX as u64 + 1).to_string();
    let choice = format!("o:{big}");
    let (status, ..) = send(
        &ctx.app,
        ctx.root.post(&[("serie", &big), (&choice, "aired")], true),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.series_order")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    assert!(ctx.audit().await.is_empty());
    // A search for it is no TVDB id (a name search instead), no error page.
    let html = ctx.page(&format!("?q={big}")).await;
    assert!(!html.contains(&format!(r#"data-series="{big}""#)));
    ctx.done().await;
}
