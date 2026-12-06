//! Root's page "Kataloge" (`/manage/verwaltung/kataloge`): switch rows on or
//! off, rename, reorder, add and delete rows of the add-on's home screen.
//!
//! The rows are global, so the tests run one at a time ([`LOCK`]).

mod common;

use std::sync::Arc;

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

const PAGE: &str = "/manage/verwaltung/kataloge";
const KEY: [u8; 32] = common::SECRET_KEY;
const PUBLIC_URL: &str = "https://tivio.example";

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// TMDB with the genre and provider lists the page offers.
async fn tmdb_server() -> MockServer {
    let server = MockServer::start().await;
    for kind in ["movie", "tv"] {
        Mock::given(method("GET"))
            .and(path(format!("/3/genre/{kind}/list")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"genres": [
                {"id": 878, "name": "Science Fiction"}, {"id": 35, "name": "Komödie"}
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
    server
}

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

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, fields: &[(&str, &str)], csrf: bool) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        if csrf {
            form.append_pair("csrf", &self.csrf);
        }
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        Request::post(PAGE)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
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
    _tmdb: MockServer,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

/// The ten builtin rows in their order, all on; no other rows.
async fn reset_rows(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.catalog_rows WHERE NOT builtin")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tivio.catalog_rows SET enabled = true, position = v.p, name = v.n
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

async fn setup(test: &str) -> Option<Ctx> {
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
    sqlx::query("DELETE FROM tivio.profile_sources")
        .execute(&pool)
        .await
        .unwrap();
    reset_rows(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    // Catalogs need the info switch.
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_SERIES_META, true)
        .await
        .unwrap();
    tivio::tivio_settings::set_in(&mut conn, tivio::tivio_settings::SERVE_CATALOGS, true)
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
        let (status, html, _) = send(&self.app, self.root.get(PAGE)).await;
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

    async fn done(self) {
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
