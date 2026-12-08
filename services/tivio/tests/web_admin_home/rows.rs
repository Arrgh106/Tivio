//! The tab "Reihen" of Root's page "Startseite" (`/manage/verwaltung/startseite`,
//! formerly "Kataloge"): switch rows on or off, rename, reorder, add and
//! delete rows of the add-on's home screen; sources and filters.
//!
//! The rows are global, so the tests run one at a time ([`LOCK`], shared by
//! the whole test binary).

use std::sync::Arc;

use crate::{LOCK, common};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PAGE: &str = "/manage/verwaltung/startseite";
const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";

/// TMDB with the genre and provider lists the page offers.
async fn tmdb_server() -> MockServer {
    let server = MockServer::start().await;
    for kind in ["movie", "tv"] {
        // TMDB's genre lists are cached process-wide (not per mock server):
        // every module of this test binary must serve the same list, else the
        // module that filled the cache first decides for all.
        Mock::given(method("GET"))
            .and(path(format!("/3/genre/{kind}/list")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"genres": [
                {"id": 878, "name": "Science Fiction"}, {"id": 35, "name": "Komödie"},
                {"id": 10751, "name": "Familie"}
            ]})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/3/watch/providers/{kind}")))
            .and(query_param("watch_region", "DE"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"provider_id": 8, "provider_name": "Netflix", "display_priority": 1},
                {"provider_id": 337, "provider_name": "Disney Plus", "display_priority": 2}
            ]})))
            .mount(&server)
            .await;
    }
    // The age-rating systems (cached process-wide like the genres: the same
    // lists for every module).
    Mock::given(method("GET"))
        .and(path("/3/certification/movie/list"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"certifications": {"US": [
                {"certification": "NR", "meaning": "No rating information.", "order": 0},
                {"certification": "G", "order": 1}, {"certification": "PG", "order": 2},
                {"certification": "PG-13", "order": 3}, {"certification": "R", "order": 4},
                {"certification": "NC-17", "order": 5}
            ]}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/certification/tv/list"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"certifications": {"US": [
                {"certification": "NR", "meaning": "No rating information.", "order": 0},
                {"certification": "TV-Y", "order": 1}, {"certification": "TV-PG", "order": 4},
                {"certification": "TV-14", "order": 5}, {"certification": "TV-MA", "order": 6}
            ]}})),
        )
        .mount(&server)
        .await;
    // The popular movies behind a preview.
    Mock::given(method("GET"))
        .and(path("/3/movie/popular"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 880201, "title": "Beliebter Film", "release_date": "2020-01-01", "poster_path": "/p.jpg"}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/movie/880201/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 880201, "imdb_id": "tt8802010"})),
        )
        .mount(&server)
        .await;
    // TMDB lists: movies and series; empty; movies only. Others are 404.
    Mock::given(method("GET"))
        .and(path("/3/list/4242"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Oscars", "items": [
                {"id": 603, "media_type": "movie"}, {"id": 1396, "media_type": "tv"}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/list/4243"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"name": "Leer", "items": []})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/list/4245"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Nur Filme", "items": [{"id": 603, "media_type": "movie"}]
        })))
        .mount(&server)
        .await;
    server
}

pub(crate) struct Browser {
    pub(crate) cookie: String,
    pub(crate) csrf: String,
}

pub(crate) fn user_browser(user: UserId) -> Browser {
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

impl Browser {
    pub(crate) fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, fields: &[(&str, &str)], csrf: bool) -> Request<Body> {
        self.post_to(PAGE, fields, csrf)
    }

    /// A form sent to `uri`, with the CSRF token when `csrf`.
    pub(crate) fn post_to(&self, uri: &str, fields: &[(&str, &str)], csrf: bool) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        if csrf {
            form.append_pair("csrf", &self.csrf);
        }
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap()
    }
}

pub(crate) async fn send(
    app: &Router,
    request: Request<Body>,
) -> (StatusCode, String, Option<String>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|l| l.to_str().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap(), location)
}

pub(crate) struct Ctx {
    pub(crate) app: Router,
    pub(crate) pool: PgPool,
    pub(crate) root: Browser,
    pub(crate) owner: UserId,
    key: String,
    since: i64,
    _tmdb: MockServer,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

/// The ten builtin rows in their order, all on; no other rows; the server
/// in Germany (a test that set another country may have failed).
async fn reset_rows(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = 'country'")
        .execute(pool)
        .await
        .unwrap();
    tivio::locale::forget();
    sqlx::query("DELETE FROM tivio.catalog_rows WHERE NOT builtin")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tivio.catalog_rows SET enabled = true, position = v.p, name = v.n, filters = '{}'
           FROM (VALUES ('movie-trending', 1, 'Im Trend'), ('movie-popular', 2, 'Beliebte Filme'),
                 ('movie-now-playing', 3, 'Neu im Kino'), ('movie-upcoming', 4, 'Demnächst'),
                 ('movie-top-rated', 5, 'Bestbewertete Filme'), ('series-trending', 6, 'Serien im Trend'),
                 ('series-popular', 7, 'Beliebte Serien'), ('series-on-the-air', 8, 'Neue und laufende Serien'),
                 ('series-airing-today', 9, 'Heute im TV'), ('series-top-rated', 10, 'Bestbewertete Serien'))
                AS v(id, p, n)
          WHERE catalog_rows.id = v.id",
    )
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) async fn setup(test: &str) -> Option<Ctx> {
    let url = common::db_url(test)?;
    let lock = LOCK.lock().await;
    let tmdb = tmdb_server().await;
    let pool = common::pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    // MDBList and Trakt are never reached for real.
    state.lists = Arc::new(tivio::lists::Lists::new(
        tmdb.uri().parse().unwrap(),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(&pool)
        .await
        .unwrap();
    reset_rows(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    // The catalogs come with the info switch.
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, true)
        .await
        .unwrap();
    drop(conn);
    let (owner, _) = common::create_user(&url).await;
    let actor = Actor::User(owner);
    let source = db::create_source(
        &pool,
        &KEY,
        &actor,
        Some(owner),
        NewSource {
            kind: SourceType::Jellyfin,
            name: format!("quelle-{}", uuid::Uuid::new_v4()),
            internal_url: Some(tmdb.uri()),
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
    let access = db::create_access(&pool, &KEY, &actor, source.id, "zugang", &credential)
        .await
        .unwrap();
    db::grant_access(&pool, &actor, access, owner)
        .await
        .unwrap();
    let profile = ProfileRef {
        user_id: owner,
        profile_index: 1,
    };
    db::assign_profile(&pool, PUBLIC_URL, &actor, profile, access)
        .await
        .unwrap();
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(owner)
    .bind(1_i32)
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = url
        .strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned();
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
        _tmdb: tmdb,
        _lock: lock,
    })
}

impl Ctx {
    async fn page(&self) -> String {
        self.page_at(PAGE).await
    }

    pub(crate) async fn page_at(&self, uri: &str) -> String {
        let (status, html, _) = send(&self.app, self.root.get(uri)).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        html
    }

    async fn post(&self, fields: &[(&str, &str)]) -> (StatusCode, Option<String>) {
        let (status, _, location) = send(&self.app, self.root.post(fields, true)).await;
        (status, location)
    }

    /// (id, name) of the row catalogs in the add-on's manifest.
    async fn manifest_rows(&self) -> Vec<(String, String)> {
        let req = Request::get(format!("/addon/{}/manifest.json", self.key))
            .body(Body::empty())
            .unwrap();
        let (status, body, _) = send(&self.app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let manifest: Value = serde_json::from_str(&body).unwrap();
        manifest["catalogs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| {
                let id = c["id"].as_str()?.strip_prefix("tivio-row-")?;
                Some((id.to_owned(), c["name"].as_str()?.to_owned()))
            })
            .collect()
    }

    async fn audit(&self) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, target, details FROM tivio.audit_log
              WHERE actor_kind = 'root' AND id > $1 AND action LIKE 'catalog_row.%'
              ORDER BY id",
        )
        .bind(self.since)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    pub(crate) async fn done(self) {
        reset_rows(&self.pool).await;
        let _ = self.owner;
    }
}

fn ids(rows: &[(String, String)]) -> Vec<&str> {
    rows.iter().map(|(id, _)| id.as_str()).collect()
}

#[tokio::test]
async fn only_root_sees_page() {
    let Some(ctx) = setup("kt_only_root_sees_page").await else {
        return;
    };
    let user = user_browser(ctx.owner);
    let (status, ..) = send(&ctx.app, user.get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, ..) = send(&ctx.app, user.post(&[("move", "up:movie-popular")], true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, location) =
        send(&ctx.app, Request::get(PAGE).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.is_some());
    // No CSRF token: refused, nothing changes.
    let (status, ..) = send(
        &ctx.app,
        ctx.root.post(&[("move", "up:movie-popular")], false),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(ctx.manifest_rows().await[0].0, "movie-trending");
    let html = ctx.page().await;
    assert!(html.contains("movie-trending"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn toggle_and_reorder_change_manifest() {
    let Some(ctx) = setup("kt_toggle_and_reorder").await else {
        return;
    };
    // Off: the row is submitted without its switch.
    let (status, location) = ctx
        .post(&[
            ("row", "movie-trending"),
            ("name:movie-trending", "Im Trend"),
            ("row", "movie-popular"),
            ("name:movie-popular", "Beliebte Filme"),
            ("on:movie-popular", "1"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.unwrap().starts_with(PAGE));
    let rows = ctx.manifest_rows().await;
    assert_eq!(rows.len(), 9);
    assert_eq!(rows[0].0, "movie-popular");
    // The page still lists the disabled row.
    assert!(ctx.page().await.contains("movie-trending"));
    // Back on and one step down.
    ctx.post(&[
        ("row", "movie-trending"),
        ("name:movie-trending", "Im Trend"),
        ("on:movie-trending", "1"),
    ])
    .await;
    let (status, _) = ctx.post(&[("move", "down:movie-trending")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let rows = ctx.manifest_rows().await;
    assert_eq!(
        &ids(&rows)[..3],
        ["movie-popular", "movie-trending", "movie-now-playing"]
    );
    // Up at the top and down at the bottom change nothing.
    ctx.post(&[("move", "up:movie-popular")]).await;
    ctx.post(&[("move", "down:series-top-rated")]).await;
    let rows = ctx.manifest_rows().await;
    assert_eq!(ids(&rows)[0], "movie-popular");
    assert_eq!(ids(&rows)[9], "series-top-rated");
    let (status, _) = ctx.post(&[("move", "up:no-such-row")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    ctx.done().await;
}

#[tokio::test]
async fn create_year_row_appears() {
    let Some(ctx) = setup("kt_create_year_row").await else {
        return;
    };
    let html = ctx.page().await;
    assert!(html.contains("Netflix"), "{html}");
    assert!(html.contains("Science Fiction"), "{html}");
    let (status, location) = ctx
        .post(&[
            ("aktion", "hinzufuegen"),
            ("kind", "movie"),
            ("template", "year"),
            ("year_from", "1990"),
            ("year_to", "1999"),
            ("name", "Die 90er"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.unwrap().starts_with(PAGE));
    let rows = ctx.manifest_rows().await;
    assert_eq!(rows.len(), 11);
    assert_eq!(rows[10].1, "Die 90er");
    let (kind, template, params): (String, String, Value) = sqlx::query_as(
        "SELECT kind, template, params FROM tivio.catalog_rows WHERE name = 'Die 90er'",
    )
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!((kind.as_str(), template.as_str()), ("movie", "year"));
    assert_eq!(params, json!({"year_from": 1990, "year_to": 1999}));
    assert!(ctx.page().await.contains("Die 90er"));
    // A provider and a genre row; nonsense is refused and nothing is stored.
    let (status, _) = ctx
        .post(&[
            ("aktion", "hinzufuegen"),
            ("kind", "series"),
            ("template", "provider"),
            ("provider", "series:8"),
            ("name", "Auf Netflix"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let params: Value =
        sqlx::query_scalar("SELECT params FROM tivio.catalog_rows WHERE name = 'Auf Netflix'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(params, json!({"providers": [8]}));
    for bad in [
        &[
            ("kind", "movie"),
            ("template", "year"),
            ("year_from", "1999"),
            ("year_to", "1990"),
            ("name", "x"),
        ][..],
        &[("kind", "movie"), ("template", "year"), ("name", "x")][..],
        &[
            ("kind", "movie"),
            ("template", "language"),
            ("language", "Deutsch!"),
            ("name", "x"),
        ][..],
        &[
            ("kind", "movie"),
            ("template", "provider"),
            ("provider", "movie:999"),
            ("name", "x"),
        ][..],
        &[
            ("kind", "movie"),
            ("template", "genre"),
            ("genre", "series:35"),
            ("name", "x"),
        ][..],
        &[("kind", "movie"), ("template", "trending"), ("name", "x")][..],
        &[
            ("kind", "movie"),
            ("template", "year"),
            ("year_from", "1990"),
            ("name", "  "),
        ][..],
    ] {
        let mut fields = vec![("aktion", "hinzufuegen")];
        fields.extend_from_slice(bad);
        let (status, _) = ctx.post(&fields).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.catalog_rows")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(count, 12);
    ctx.done().await;
}

#[tokio::test]
async fn builtin_row_cannot_be_deleted() {
    let Some(ctx) = setup("kt_builtin_not_deleted").await else {
        return;
    };
    let (status, _) = ctx.post(&[("delete", "movie-trending")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(ctx.manifest_rows().await.len(), 10);
    assert!(ctx.audit().await.is_empty());
    // An added row can go.
    ctx.post(&[
        ("aktion", "hinzufuegen"),
        ("kind", "series"),
        ("template", "language"),
        ("language", "ko"),
        ("name", "Koreanisch"),
    ])
    .await;
    let id: String =
        sqlx::query_scalar("SELECT id FROM tivio.catalog_rows WHERE name = 'Koreanisch'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(ctx.manifest_rows().await.len(), 11);
    // Without confirmation the page asks and nothing is deleted.
    let (status, html, _) = send(&ctx.app, ctx.root.post(&[("delete", &id)], true)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("data-catalog-confirm"), "{html}");
    assert_eq!(ctx.manifest_rows().await.len(), 11);
    let (status, _) = ctx.post(&[("delete", &id), ("confirmed", "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(ctx.manifest_rows().await.len(), 10);
    ctx.done().await;
}

#[tokio::test]
async fn audit_entries() {
    let Some(ctx) = setup("kt_audit_entries").await else {
        return;
    };
    // Nothing differs: nothing written.
    ctx.post(&[
        ("row", "movie-trending"),
        ("name:movie-trending", "Im Trend"),
        ("on:movie-trending", "1"),
    ])
    .await;
    assert!(ctx.audit().await.is_empty());
    // Rename and switch off.
    ctx.post(&[
        ("row", "movie-trending"),
        ("name:movie-trending", "  Angesagt  "),
    ])
    .await;
    ctx.post(&[("move", "down:movie-popular")]).await;
    ctx.post(&[
        ("aktion", "hinzufuegen"),
        ("kind", "movie"),
        ("template", "genre"),
        ("genre", "movie:878"),
        ("name", "Sci-Fi"),
    ])
    .await;
    let id: String = sqlx::query_scalar("SELECT id FROM tivio.catalog_rows WHERE name = 'Sci-Fi'")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    ctx.post(&[("delete", &id), ("confirmed", "1")]).await;
    let audit = ctx.audit().await;
    let actions: Vec<_> = audit
        .iter()
        .map(|(a, t, _)| (a.as_str(), t.as_str()))
        .collect();
    assert_eq!(
        actions,
        [
            ("catalog_row.update", "catalog_row:movie-trending"),
            ("catalog_row.update", "catalog_row:movie-popular"),
            ("catalog_row.create", &format!("catalog_row:{id}")),
            ("catalog_row.delete", &format!("catalog_row:{id}")),
        ],
        "{audit:?}"
    );
    assert_eq!(audit[0].2, json!({"name": "Angesagt", "enabled": false}));
    assert_eq!(audit[2].2["template"], "genre");
    ctx.done().await;
}

/// A refused request shows the page again with the reason and the input.
#[tokio::test]
async fn refusals_explain_and_keep_input() {
    let Some(ctx) = setup("kt_refusals_explain").await else {
        return;
    };
    let refuse = |fields: Vec<(&'static str, &'static str)>| {
        let req = ctx.root.post(&fields, true);
        let app = ctx.app.clone();
        async move { send(&app, req).await }
    };
    let (status, html, _) = refuse(vec![
        ("aktion", "hinzufuegen"),
        ("kind", "series"),
        ("template", "year"),
        ("year_from", "2025"),
        ("year_to", "1990"),
        ("name", "Mein Zeitraum"),
    ])
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("darf nicht nach"), "{html}");
    assert!(html.contains(r#"value="Mein Zeitraum""#), "{html}");
    assert!(html.contains(r#"value="2025""#), "{html}");
    assert!(
        html.contains(r#"<option value="series" selected>"#),
        "{html}"
    );
    let (status, html, _) = refuse(vec![
        ("aktion", "hinzufuegen"),
        ("kind", "movie"),
        ("template", "language"),
        ("language", "korean"),
        ("name", "x"),
    ])
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("zweistellige"), "{html}");
    // ISO 639-1 only: three letters (ISO 639-2) and one are refused.
    for code in ["kor", "k", "k1"] {
        let (status, html, _) = refuse(vec![
            ("aktion", "hinzufuegen"),
            ("kind", "movie"),
            ("template", "language"),
            ("language", code),
            ("name", "x"),
        ])
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{code}");
        assert!(html.contains("zweistellige"), "{html}");
    }
    let (status, html, _) = refuse(vec![
        ("aktion", "hinzufuegen"),
        ("kind", "movie"),
        ("template", "provider"),
        ("provider", ""),
        ("name", "x"),
    ])
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Anbieter aus der Liste"), "{html}");
    // A row gone (deleted in another tab) and a blank name keep the edits.
    let (status, html, _) = refuse(vec![
        ("row", "movie-trending"),
        ("name:movie-trending", "Neuer Name"),
        ("row", "gone-row"),
        ("name:gone-row", "x"),
    ])
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("nicht mehr"), "{html}");
    assert!(html.contains(r#"value="Neuer Name""#), "{html}");
    let (status, html, _) = refuse(vec![
        ("row", "movie-trending"),
        ("name:movie-trending", "  "),
    ])
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Namen angeben"), "{html}");
    // Upper case is accepted for the language.
    let (status, ..) = refuse(vec![
        ("aktion", "hinzufuegen"),
        ("kind", "movie"),
        ("template", "language"),
        ("language", "KO"),
        ("name", "Koreanisch"),
    ])
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let params: Value =
        sqlx::query_scalar("SELECT params FROM tivio.catalog_rows WHERE name = 'Koreanisch'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(params, json!({"language": "ko"}));
    assert_eq!(ctx.audit().await.len(), 1);
    ctx.done().await;
}

/// The arrows move a row within its kind; a move returns to the row.
#[tokio::test]
async fn moves_stay_within_kind() {
    let Some(ctx) = setup("kt_moves_within_kind").await else {
        return;
    };
    // First series row: "up" must not trade places with a movie.
    ctx.post(&[("move", "up:series-trending")]).await;
    let rows = ctx.manifest_rows().await;
    assert_eq!(ids(&rows)[4], "movie-top-rated");
    assert_eq!(ids(&rows)[5], "series-trending");
    let (status, location) = ctx.post(&[("move", "down:series-trending")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.unwrap().ends_with("#row-series-trending"));
    let rows = ctx.manifest_rows().await;
    assert_eq!(ids(&rows)[5], "series-popular");
    assert_eq!(ids(&rows)[6], "series-trending");
    ctx.done().await;
}

/// (kind, template, source, filters) of the row named `name`.
async fn row_named(pool: &PgPool, name: &str) -> (String, String, Value, Value) {
    sqlx::query_as("SELECT kind, template, source, filters FROM tivio.catalog_rows WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn list_row_is_checked_and_split_makes_two_rows() {
    let Some(ctx) = setup("kt_list_split").await else {
        return;
    };
    let (status, location) = ctx
        .post(&[
            ("aktion", "hinzufuegen"),
            ("template", "list"),
            ("url", "https://www.themoviedb.org/list/4242-oscars"),
            ("kind", "split"),
            ("name", ""),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert!(
        location.starts_with(&format!("{PAGE}?hinweis=added_two")),
        "{location}"
    );
    let source = json!({
        "type": "list", "provider": "tmdb", "id": "4242",
        "url": "https://www.themoviedb.org/list/4242-oscars", "name": "Oscars"
    });
    let movies = row_named(&ctx.pool, "Oscars (Filme)").await;
    assert_eq!(
        movies,
        ("movie".into(), "list".into(), source.clone(), json!({}))
    );
    let series = row_named(&ctx.pool, "Oscars (Serien)").await;
    assert_eq!(series, ("series".into(), "list".into(), source, json!({})));
    // Both rows are in the manifest; the page names the list it found.
    let rows = ctx.manifest_rows().await;
    assert_eq!(rows.len(), 12);
    let html = ctx.page_at(&location).await;
    assert!(html.contains("data-list-detected"), "{html}");
    assert!(html.contains("TMDB · „Oscars“"), "{html}");
    assert!(html.contains("Zwei Reihen hinzugefügt"), "{html}");
    // A list row offers no order (the source decides) but the release.
    let id: String =
        sqlx::query_scalar("SELECT id FROM tivio.catalog_rows WHERE name = 'Oscars (Filme)'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert!(!html.contains(&format!("name=\"fso:{id}\"")), "{html}");
    assert!(html.contains(&format!("name=\"frel:{id}\"")), "{html}");
    let audit = ctx.audit().await;
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[0].2["source"]["provider"], "tmdb");

    // Mixed: one row, with the hint for the apps.
    let (status, _) = ctx
        .post(&[
            ("aktion", "hinzufuegen"),
            ("template", "list"),
            ("url", "themoviedb.org/list/4242"),
            ("kind", "mixed"),
            ("name", "Alles von den Oscars"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (kind, ..) = row_named(&ctx.pool, "Alles von den Oscars").await;
    assert_eq!(kind, "mixed");
    let html = ctx.page().await;
    assert!(html.contains("data-catalog-rows=\"mixed\""), "{html}");
    assert!(html.contains("erst nach einem App-Update"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn list_refusals_explain_and_keep_input() {
    let Some(ctx) = setup("kt_list_refusals").await else {
        return;
    };
    let cases = [
        (
            "https://example.com/lists/a/b",
            "movie",
            "keine bekannte Liste",
        ),
        ("", "movie", "Adresse der Liste angeben"),
        (
            "https://www.themoviedb.org/list/4243",
            "movie",
            "Die Liste ist leer",
        ),
        (
            "https://www.themoviedb.org/list/4244",
            "movie",
            "gibt es beim Anbieter nicht",
        ),
        (
            "https://www.themoviedb.org/list/4245",
            "series",
            "enthält keine Serien",
        ),
        (
            "https://www.themoviedb.org/list/4245",
            "split",
            "enthält keine Serien",
        ),
    ];
    for (url, kind, message) in cases {
        let (status, html, _) = send(
            &ctx.app,
            ctx.root.post(
                &[
                    ("aktion", "hinzufuegen"),
                    ("template", "list"),
                    ("url", url),
                    ("kind", kind),
                    ("name", "Meine Liste"),
                ],
                true,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{url}");
        assert!(html.contains(message), "{url}: {html}");
        assert!(html.contains(r#"value="Meine Liste""#), "{html}");
        if !url.is_empty() {
            assert!(html.contains(&format!(r#"value="{url}""#)), "{html}");
        }
    }
    // "Apart" and "mixed" are for lists only.
    let (status, html, _) = send(
        &ctx.app,
        ctx.root.post(
            &[
                ("aktion", "hinzufuegen"),
                ("template", "year"),
                ("year_from", "1990"),
                ("kind", "split"),
                ("name", "x"),
            ],
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("nur bei Listen"), "{html}");
    assert_eq!(ctx.manifest_rows().await.len(), 10);
    assert!(ctx.audit().await.is_empty());
    ctx.done().await;
}

#[tokio::test]
async fn changed_list_address_is_checked() {
    let Some(ctx) = setup("kt_list_address").await else {
        return;
    };
    ctx.post(&[
        ("aktion", "hinzufuegen"),
        ("template", "list"),
        ("url", "https://www.themoviedb.org/list/4242"),
        ("kind", "movie"),
        ("name", "Liste"),
    ])
    .await;
    let id: String = sqlx::query_scalar("SELECT id FROM tivio.catalog_rows WHERE name = 'Liste'")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    let (name, url) = (format!("name:{id}"), format!("url:{id}"));
    // An empty list is refused, the typed address stays, the card is open.
    let (status, html, _) = send(
        &ctx.app,
        ctx.root.post(
            &[
                ("row", &id),
                (&name, "Liste"),
                (&url, "https://www.themoviedb.org/list/4243"),
            ],
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Die Liste ist leer"), "{html}");
    assert!(
        html.contains(r#"value="https://www.themoviedb.org/list/4243""#),
        "{html}"
    );
    assert!(
        html.contains(&format!("data-row=\"{id}\""))
            && html.contains("data-builtin=\"false\" open"),
        "{html}"
    );
    // A list with movies is taken.
    let (status, _) = ctx
        .post(&[
            ("row", &id),
            (&name, "Liste"),
            (&url, "https://www.themoviedb.org/list/4245"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, source, _) = row_named(&ctx.pool, "Liste").await;
    assert_eq!(source["id"], "4245");
    assert_eq!(source["name"], "Nur Filme");
    ctx.done().await;
}

#[tokio::test]
async fn filters_are_saved_validated_and_refused() {
    let Some(ctx) = setup("kt_filters").await else {
        return;
    };
    let id = "movie-popular";
    let f = |name: &str| format!("{name}:{id}");
    let (ff, frel, fmr, ffsk, fnp, flim, fgs, fg) = (
        f("ff"),
        f("frel"),
        f("fmr"),
        f("ffsk"),
        f("fnp"),
        f("flim"),
        f("fgs"),
        format!("fg:{id}:878"),
    );
    let (status, _) = ctx
        .post(&[
            ("row", id),
            ("name:movie-popular", "Beliebte Filme"),
            ("on:movie-popular", "1"),
            (&ff, "1"),
            (&frel, "released"),
            (&fmr, "7,5"),
            (&ffsk, "12"),
            (&fnp, "1"),
            (&flim, "40"),
            (&fgs, "1"),
            (&fg, "out"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, source, filters) = row_named(&ctx.pool, "Beliebte Filme").await;
    assert_eq!(
        filters,
        json!({"release": "released", "min_rating": 7.5,
               "max_rating": {"country": "DE", "certification": "12"},
               "hide_without_poster": true, "limit": 40, "genres_out": [878]})
    );
    // The builtin row keeps its TMDB source; its copy is written along.
    assert_eq!(
        source,
        json!({"type": "tmdb", "template": "popular", "params": {}})
    );
    let audit = ctx.audit().await;
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0].2["filters"]["max_rating"],
        json!({"country": "DE", "certification": "12"})
    );
    // The card shows them; a fixed TMDB list offers no order.
    let html = ctx.page().await;
    assert!(html.contains("bis FSK 12"), "{html}");
    assert!(!html.contains("name=\"fso:movie-popular\""), "{html}");
    // Invalid: refused with a message, nothing written, input kept.
    let (status, html, _) = send(
        &ctx.app,
        ctx.root.post(
            &[
                ("row", id),
                ("name:movie-popular", "Neu"),
                ("on:movie-popular", "1"),
                (&ff, "1"),
                (&fmr, "11"),
            ],
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("zwischen 0 und 10"), "{html}");
    assert!(html.contains(r#"value="11""#), "{html}");
    assert!(html.contains(r#"value="Neu""#), "{html}");
    assert!(html.contains("data-builtin=\"true\" open"), "{html}");
    assert_eq!(ctx.audit().await.len(), 1);
    for (field, value) in [(&ffsk, "14"), (&flim, "0"), (&frel, "sometimes")] {
        let (status, _) = ctx
            .post(&[
                ("row", id),
                ("name:movie-popular", "Beliebte Filme"),
                (&ff, "1"),
                (field, value),
            ])
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}={value}");
    }
    assert_eq!(ctx.audit().await.len(), 1);
    // A year row (a discover query) offers the order.
    ctx.post(&[
        ("aktion", "hinzufuegen"),
        ("kind", "movie"),
        ("template", "year"),
        ("year_from", "1990"),
        ("name", "Ab 1990"),
    ])
    .await;
    let html = ctx.page().await;
    let year_id: String =
        sqlx::query_scalar("SELECT id FROM tivio.catalog_rows WHERE name = 'Ab 1990'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert!(html.contains(&format!("name=\"fso:{year_id}\"")), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn preview_shows_first_titles() {
    let Some(ctx) = setup("kt_preview").await else {
        return;
    };
    let (status, location) = ctx
        .post(&[
            ("row", "movie-popular"),
            ("name:movie-popular", "Beliebte Filme"),
            ("on:movie-popular", "1"),
            ("preview", "movie-popular"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert!(location.contains("vorschau=movie-popular"), "{location}");
    let html = ctx.page_at(&location).await;
    assert!(html.contains("data-preview"), "{html}");
    assert!(html.contains("Beliebter Film"), "{html}");
    assert!(html.contains("data-builtin=\"true\" open"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn old_addresses_lead_to_the_tabs() {
    let Some(ctx) = setup("kt_old_addresses").await else {
        return;
    };
    for (old, new) in [
        (
            "/manage/verwaltung/kataloge?hinweis=saved&n=1",
            "/manage/verwaltung/startseite?hinweis=saved&n=1",
        ),
        (
            "/manage/verwaltung/sammlungen",
            "/manage/verwaltung/startseite/sammlungen",
        ),
    ] {
        let (status, _, location) = send(&ctx.app, ctx.root.get(old)).await;
        assert_eq!(status, StatusCode::PERMANENT_REDIRECT, "{old}");
        assert_eq!(location.as_deref(), Some(new));
        // A form sent there writes nothing and leads to the tab.
        let path = old.split('?').next().unwrap();
        let (status, _, location) = send(
            &ctx.app,
            ctx.root
                .post_to(path, &[("move", "up:movie-popular")], true),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{old}");
        assert!(
            new.starts_with(location.as_deref().unwrap()),
            "{location:?}"
        );
        // Root only.
        let user = user_browser(ctx.owner);
        let (status, ..) = send(&ctx.app, user.get(old)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(ctx.manifest_rows().await[0].0, "movie-trending");
    // One menu entry "Startseite", three tabs, no old page linked.
    let html = ctx.page().await;
    assert!(
        html.contains("href=\"/manage/verwaltung/startseite\""),
        "{html}"
    );
    assert!(
        html.contains("href=\"/manage/verwaltung/startseite/sammlungen\""),
        "{html}"
    );
    assert!(
        html.contains("href=\"/manage/verwaltung/startseite/ohne-freigabe\""),
        "{html}"
    );
    assert!(!html.contains("/manage/verwaltung/kataloge"), "{html}");
    assert!(
        !html.contains("href=\"/manage/verwaltung/sammlungen\""),
        "{html}"
    );
    ctx.done().await;
}

/// A row whose stored filters cannot be read is never overwritten (neither
/// with "no filters" nor with a derived source); the other rows of the same
/// save are saved, the page names the row.
#[tokio::test]
async fn unreadable_settings_are_never_overwritten() {
    let Some(ctx) = setup("kt_unreadable").await else {
        return;
    };
    sqlx::query(
        "INSERT INTO tivio.catalog_rows (id, kind, template, params, name, position, builtin, filters)
         VALUES ('year-kaputt', 'movie', 'year', '{\"year_from\": 1990}', 'Kaputt', 99, false,
                 '{\"max_fks\": 12}')",
    )
    .execute(&ctx.pool)
    .await
    .unwrap();
    let (status, location) = ctx
        .post(&[
            ("row", "movie-trending"),
            ("name:movie-trending", "Angesagt"),
            ("on:movie-trending", "1"),
            ("row", "year-kaputt"),
            ("name:year-kaputt", "Neu"),
            ("on:year-kaputt", "1"),
            ("ff:year-kaputt", "1"),
            ("ffsk:year-kaputt", "16"),
        ])
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert!(location.contains("unlesbar=year-kaputt"), "{location}");
    let (name, filters, source): (String, Value, Option<Value>) = sqlx::query_as(
        "SELECT name, filters, source FROM tivio.catalog_rows WHERE id = 'year-kaputt'",
    )
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(
        (name.as_str(), filters, source),
        ("Kaputt", json!({"max_fks": 12}), None)
    );
    assert_eq!(ctx.manifest_rows().await[0].1, "Angesagt");
    let html = ctx.page_at(&location).await;
    assert!(html.contains("nicht lesbar"), "{html}");
    assert!(html.contains("data-unreadable"), "{html}");
    // A move elsewhere neither writes it.
    ctx.post(&[
        ("row", "year-kaputt"),
        ("name:year-kaputt", "Neu"),
        ("move", "down:movie-trending"),
    ])
    .await;
    let name: String =
        sqlx::query_scalar("SELECT name FROM tivio.catalog_rows WHERE id = 'year-kaputt'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(name, "Kaputt");
    ctx.done().await;
}
