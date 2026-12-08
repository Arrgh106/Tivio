//! The tab "Sammlungen" of Root's page "Startseite"
//! (`/manage/verwaltung/startseite/sammlungen`, formerly its own page): the
//! seasonal collections and their folders (`tivio.central_collections`).
//!
//! The tables are global, so the tests run one at a time ([`LOCK`], shared
//! by the whole test binary).

use std::sync::Arc;

use crate::{LOCK, common};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PAGE: &str = "/manage/verwaltung/startseite/sammlungen";

/// TMDB with the genre list, the keyword search "christmas", the title
/// search "matrix" and the external ids of its two results.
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
    }
    Mock::given(method("GET"))
        .and(path("/3/search/keyword"))
        .and(query_param("query", "christmas"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 207317, "name": "christmas"}, {"id": 65, "name": "christmas tree"}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/3/search/movie"))
        .and(query_param("query", "matrix"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 880101, "title": "Matrix", "release_date": "1999-03-30"},
            {"id": 880102, "title": "Matrix Reloaded", "release_date": "2003-05-15"}
        ]})))
        .mount(&server)
        .await;
    for (tmdb, imdb) in [(880101, "tt0133093"), (880102, "tt0234215")] {
        Mock::given(method("GET"))
            .and(path(format!("/3/movie/{tmdb}/external_ids")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": tmdb, "imdb_id": imdb})),
            )
            .mount(&server)
            .await;
    }
    // The streaming providers of the server's country, with their logos
    // (cached process-wide like the genres: the same lists as in `rows`).
    mount_providers(&server).await;
    // TMDB's network export (any day): Netflix twice (one without logo),
    // and ZDF; their details; a logo as PNG.
    Mock::given(method("GET"))
        .and(path_regex(
            r"^/exports/tv_network_ids_\d{2}_\d{2}_\d{4}\.json\.gz$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(network_export(&[
            json!({"id": 213, "name": "Netflix"}),
            json!({"id": 9213, "name": "Netflix"}),
            json!({"id": 31, "name": "ZDF"}),
        ])))
        .mount(&server)
        .await;
    for (id, name, logo, country) in [
        (
            213,
            "Netflix",
            Some("/wwemzKWzjKYJFfCeiB57q3r4Bcm.png"),
            "US",
        ),
        (9213, "Netflix", None, "DE"),
        (31, "ZDF", Some("/zdf.svg"), "DE"),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/3/network/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": id, "name": name, "logo_path": logo, "origin_country": country
            })))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/t/p/w500/wwemzKWzjKYJFfCeiB57q3r4Bcm.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(logo_png()))
        .mount(&server)
        .await;
    // The discover query behind a folder's preview.
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 880103, "title": "Kevin allein zu Haus", "release_date": "1990-11-16"}
        ]})))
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
    Mock::given(method("GET"))
        .and(path("/3/movie/880103/external_ids"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 880103, "imdb_id": "tt0099785"})),
        )
        .mount(&server)
        .await;
    server
}

/// A gzip export of TMDB's networks, one JSON object per line.
fn network_export(lines: &[Value]) -> Vec<u8> {
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    for line in lines {
        writeln!(gz, "{line}").unwrap();
    }
    gz.finish().unwrap()
}

/// A small transparent PNG with a white bar (a stand-in for a wordmark).
fn logo_png() -> Vec<u8> {
    let mut img = image::RgbaImage::from_pixel(200, 60, image::Rgba([0, 0, 0, 0]));
    for y in 20..40 {
        for x in 20..180 {
            img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

/// The providers of both kinds in Germany, with logos: the same lists in
/// every module of this test binary (the cache is process-wide).
pub(crate) async fn mount_providers(server: &MockServer) {
    for (kind, third) in [
        (
            "movie",
            json!({"provider_id": 30, "provider_name": "WOW", "display_priority": 9, "logo_path": "/wow.jpg"}),
        ),
        (
            "tv",
            json!({"provider_id": 30, "provider_name": "WOW", "display_priority": 3, "logo_path": "/wow.jpg"}),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/3/watch/providers/{kind}")))
            .and(query_param("watch_region", "DE"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"provider_id": 8, "provider_name": "Netflix", "display_priority": 1,
                 "logo_path": "/netflix.jpg"},
                {"provider_id": 337, "provider_name": "Disney Plus", "display_priority": 2,
                 "logo_path": "/disney.jpg"},
                third
            ]})))
            .mount(server)
            .await;
    }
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
    admin: PgPool,
    root: Browser,
    owner: UserId,
    since: i64,
    _tmdb: MockServer,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

async fn set_switch(pool: &PgPool, name: &str, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, name, on)
        .await
        .unwrap();
}

/// No collections, both switches on, one user whose profile 1 has the Tivio
/// add-on row.
async fn setup(test: &str) -> Option<Ctx> {
    let url = common::db_url(test)?;
    let lock = LOCK.lock().await;
    let tmdb = tmdb_server().await;
    let pool = common::pool(&url).await;
    let admin = common::admin_pool(&url).await;
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tmdb = Arc::new(tivio::tmdb::Tmdb::with_base_url(
        Some("tmdb-key".to_owned()),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    // TMDB's network export and the logo images on the mock too.
    state.network_logos = Arc::new(tivio::network_logos::NetworkLogos::new(
        format!("{}/exports/", tmdb.uri()).parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    state.tiles = Arc::new(tivio::tile_image::Tiles::new(
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
        std::env::temp_dir().join(format!("tivio-tiles-admin-{}", Uuid::new_v4())),
    ));
    // MDBList and Trakt are never reached for real.
    state.lists = Arc::new(tivio::lists::Lists::new(
        tmdb.uri().parse().unwrap(),
        tmdb.uri().parse().unwrap(),
        tivio::net::NetPolicy::AllowPrivate,
    ));
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(&pool)
        .await
        .unwrap();
    set_switch(&pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
    let (owner, _) = common::create_user(&url).await;
    sqlx::query(
        "INSERT INTO public.addons (user_id, profile_id, url, name, managed_by)
         VALUES ($1, 1, 'https://tivio.example/addon/k/manifest.json', 'Tivio', 'tivio')",
    )
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    let since: i64 = sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM tivio.audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    let root = common::root_browser(&pool).await;
    Some(Ctx {
        app: tivio::app(state, web::routes()),
        pool,
        admin,
        root: Browser {
            cookie: root.cookie,
            csrf: root.csrf,
        },
        owner,
        since,
        _tmdb: tmdb,
        _lock: lock,
    })
}

impl Ctx {
    async fn page(&self) -> String {
        self.page_at(PAGE).await
    }

    async fn page_at(&self, uri: &str) -> String {
        let (status, html, _) = send(&self.app, self.root.get(uri)).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        html
    }

    async fn post(&self, fields: &[(&str, &str)]) -> (StatusCode, String, Option<String>) {
        send(&self.app, self.root.post(fields, true)).await
    }

    /// A post that must redirect; returns where to.
    async fn post_ok(&self, fields: &[(&str, &str)]) -> String {
        let (status, body, location) = self.post(fields).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
        location.unwrap()
    }

    async fn add_collection(&self, title: &str) -> Uuid {
        self.post_ok(&[("step", "addcoll"), ("newc_title", title)])
            .await;
        sqlx::query_scalar("SELECT id FROM tivio.central_collections WHERE title = $1")
            .bind(title)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn add_folder(&self, collection: Uuid, title: &str, kind: &str) -> Uuid {
        let step = format!("addfolder:{collection}");
        let (t, k) = (
            format!("newf_title:{collection}"),
            format!("newf_kind:{collection}"),
        );
        self.post_ok(&[("step", &step), (&t, title), (&k, kind)])
            .await;
        sqlx::query_scalar(
            "SELECT id FROM tivio.central_collection_folders
              WHERE collection_id = $1 AND title = $2",
        )
        .bind(collection)
        .bind(title)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The collection row: (title, backdrop, window start, window end, enabled).
    async fn collection(
        &self,
        id: Uuid,
    ) -> (String, Option<String>, Option<String>, Option<String>, bool) {
        sqlx::query_as(
            "SELECT title, backdrop_url, window_start, window_end, enabled
               FROM tivio.central_collections WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The folder's (first) row: (rule, include, exclude).
    async fn folder(&self, id: Uuid) -> (Value, Vec<String>, Vec<String>) {
        sqlx::query_as(
            "SELECT rule, include, exclude FROM tivio.central_collection_rows
              WHERE folder_id = $1 ORDER BY position, id LIMIT 1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The folder's first row.
    async fn first_row(&self, folder: Uuid) -> Uuid {
        sqlx::query_scalar(
            "SELECT id FROM tivio.central_collection_rows
              WHERE folder_id = $1 ORDER BY position, id LIMIT 1",
        )
        .bind(folder)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The folder's rows in order: (id, title, kind, rule).
    async fn rows(&self, folder: Uuid) -> Vec<(Uuid, String, String, Value)> {
        sqlx::query_as(
            "SELECT id, title, kind, rule FROM tivio.central_collection_rows
              WHERE folder_id = $1 ORDER BY position, id",
        )
        .bind(folder)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// The folder's logo (`tile_logo`).
    async fn logo(&self, folder: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT tile_logo FROM tivio.central_collection_folders WHERE id = $1")
            .bind(folder)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// The folder's tile: (title, cover, shape, color).
    async fn tile(&self, folder: Uuid) -> (String, Option<String>, String, Option<String>) {
        sqlx::query_as(
            "SELECT title, cover_url, tile_shape, tile_color
               FROM tivio.central_collection_folders WHERE id = $1",
        )
        .bind(folder)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// A new row of `folder` from TMDB (`kind`); returns the first new row.
    async fn add_row(&self, folder: Uuid, title: &str, kind: &str) -> Uuid {
        let step = format!("addrow:{folder}");
        let (t, k) = (
            format!("newr_title:{folder}"),
            format!("newr_kind:{folder}"),
        );
        let location = self
            .post_ok(&[("step", &step), (&t, title), (&k, kind)])
            .await;
        assert!(location.contains("hinweis=added_row"), "{location}");
        sqlx::query_scalar(
            "SELECT id FROM tivio.central_collection_rows WHERE folder_id = $1 AND title = $2",
        )
        .bind(folder)
        .bind(title)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn audit(&self) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT action, target FROM tivio.audit_log
              WHERE actor_kind = 'root' AND id > $1 AND action LIKE 'central_collection.%'
              ORDER BY id",
        )
        .bind(self.since)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn done(self) {
        sqlx::query("DELETE FROM tivio.central_collections")
            .execute(&self.pool)
            .await
            .unwrap();
        let _ = (&self.admin, self.owner);
    }
}

/// The form fields of a collection's edit fields.
fn collection_fields<'a>(
    id: &'a str,
    ids: &'a [String; 5],
    values: [&'a str; 5],
) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![("coll", id)];
    for (name, value) in ids.iter().zip(values) {
        if !value.is_empty() {
            fields.push((name.as_str(), value));
        }
    }
    fields
}

/// Names of the fields of collection `id`: title, image, from, to, switch.
fn collection_names(id: Uuid) -> [String; 5] {
    [
        format!("ctitle:{id}"),
        format!("cimg:{id}"),
        format!("cfrom:{id}"),
        format!("cto:{id}"),
        format!("con:{id}"),
    ]
}

#[tokio::test]
async fn only_root() {
    let Some(ctx) = setup("kc_only_root").await else {
        return;
    };
    let user = user_browser(ctx.owner);
    let (status, ..) = send(&ctx.app, user.get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, ..) = send(
        &ctx.app,
        user.post(&[("step", "addcoll"), ("newc_title", "X")], true),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, location) =
        send(&ctx.app, Request::get(PAGE).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.is_some());
    // No CSRF token: refused, nothing is written.
    let (status, ..) = send(
        &ctx.app,
        ctx.root
            .post(&[("step", "addcoll"), ("newc_title", "X")], false),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.central_collections")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let html = ctx.page().await;
    assert!(html.contains(&format!("action=\"{PAGE}\"")), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn create_christmas_collection_with_keyword() {
    let Some(ctx) = setup("kc_create_christmas").await else {
        return;
    };
    let id = ctx.add_collection("Weihnachten").await;
    let folder = ctx.add_folder(id, "Filme zum Fest", "movie").await;
    // The collection's fields: a window over the year change.
    let names = collection_names(id);
    let id_text = id.to_string();
    let mut fields = collection_fields(
        &id_text,
        &names,
        [
            "Weihnachten",
            "https://img.example/xmas.jpg",
            "01.12.",
            "6.1",
            "1",
        ],
    );
    let row = ctx.first_row(folder).await;
    let row_text = row.to_string();
    let (ft, fy1, fy2, fs, fg, fgs) = (
        format!("rtitle:{row}"),
        format!("fyfrom:{row}"),
        format!("fyto:{row}"),
        format!("fsort:{row}"),
        format!("fgenre:{row}"),
        format!("fgenres:{row}"),
    );
    fields.extend([
        ("row", row_text.as_str()),
        (ft.as_str(), "Filme zum Fest"),
        (fy1.as_str(), "1980"),
        (fy2.as_str(), "2024"),
        (fs.as_str(), "rating"),
        (fgs.as_str(), "1"),
        (fg.as_str(), "10751"),
    ]);
    let location = ctx.post_ok(&fields).await;
    assert!(location.starts_with(PAGE), "{location}");
    let (title, image, from, to, enabled) = ctx.collection(id).await;
    assert_eq!(title, "Weihnachten");
    assert_eq!(image.as_deref(), Some("https://img.example/xmas.jpg"));
    assert_eq!(
        (from.as_deref(), to.as_deref()),
        (Some("12-01"), Some("01-06"))
    );
    assert!(enabled);
    let (rule, ..) = ctx.folder(folder).await;
    assert_eq!(rule["genres"], json!([10751]));
    assert_eq!(rule["year_from"], 1980);
    assert_eq!(rule["year_to"], 2024);
    assert_eq!(rule["sort"], "vote_average.desc");

    // Search a keyword: the step saves, then leads to the results.
    let search = format!("search:kw:{row}");
    let q = format!("q:kw:{row}");
    let location = ctx.post_ok(&[("step", &search), (&q, "christmas")]).await;
    assert!(location.contains("suche="), "{location}");
    assert!(location.contains(&format!("#row-{row}")), "{location}");
    let html = ctx.page_at(&location).await;
    assert!(html.contains("christmas tree"), "{html}");

    // Choose it: stored as a number, with its name for the page.
    let add = format!("add:kw:{row}:207317");
    let label = format!("lbl:kw:{row}:207317");
    let location = ctx.post_ok(&[("step", &add), (&label, "christmas")]).await;
    assert!(location.contains(&format!("#row-{row}")), "{location}");
    let (rule, ..) = ctx.folder(folder).await;
    assert_eq!(rule["keywords"], json!([207317]));
    // The rest of the rule stays.
    assert_eq!(rule["genres"], json!([10751]));
    let html = ctx.page().await;
    assert!(html.contains("christmas"), "{html}");
    assert!(html.contains("Filme zum Fest"), "{html}");
    // Choosing it again changes nothing.
    ctx.post_ok(&[("step", &add), (&label, "christmas")]).await;
    assert_eq!(ctx.folder(folder).await.0["keywords"], json!([207317]));

    // Remove it.
    let remove = format!("rm:kw:{row}:207317");
    ctx.post_ok(&[("step", &remove)]).await;
    let (rule, ..) = ctx.folder(folder).await;
    assert_eq!(rule["keywords"], json!([]));

    let actions: Vec<String> = ctx.audit().await.into_iter().map(|(a, _)| a).collect();
    assert!(
        actions.contains(&"central_collection.create".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"central_collection.update".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"central_collection.folder_create".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"central_collection.row_create".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"central_collection.row_update".to_owned()),
        "{actions:?}"
    );
    ctx.done().await;
}

#[tokio::test]
async fn include_exclude_saved() {
    let Some(ctx) = setup("kc_include_exclude").await else {
        return;
    };
    let id = ctx.add_collection("Immer").await;
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let row = ctx.first_row(folder).await;
    let search = format!("search:in:{row}");
    let q = format!("q:in:{row}");
    let location = ctx.post_ok(&[("step", &search), (&q, "matrix")]).await;
    let html = ctx.page_at(&location).await;
    assert!(html.contains("Matrix Reloaded"), "{html}");
    // The results carry the Stremio id the title is stored under.
    assert!(html.contains("tt0234215"), "{html}");

    let add = format!("add:in:{row}:tt0133093");
    let label = format!("lbl:in:{row}:tt0133093");
    ctx.post_ok(&[("step", &add), (&label, "Matrix (1999)")])
        .await;
    let add = format!("add:in:{row}:tmdb:880102");
    ctx.post_ok(&[("step", &add)]).await;
    let (rule, include, exclude) = ctx.folder(folder).await;
    assert_eq!(include, ["tt0133093", "tmdb:880102"]);
    assert!(exclude.is_empty());
    assert_eq!(rule["labels"]["tt0133093"], "Matrix (1999)");
    let html = ctx.page().await;
    assert!(html.contains("Matrix (1999)"), "{html}");

    // Excluding a listed title takes it out of the other list.
    let add = format!("add:ex:{row}:tt0133093");
    ctx.post_ok(&[("step", &add)]).await;
    let (_, include, exclude) = ctx.folder(folder).await;
    assert_eq!(include, ["tmdb:880102"]);
    assert_eq!(exclude, ["tt0133093"]);

    // Something that is no Stremio id is refused.
    let add = format!("add:ex:{row}:../x");
    let (status, body, _) = ctx.post(&[("step", &add)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let remove = format!("rm:ex:{row}:tt0133093");
    ctx.post_ok(&[("step", &remove)]).await;
    let (_, include, exclude) = ctx.folder(folder).await;
    assert_eq!(include, ["tmdb:880102"]);
    assert!(exclude.is_empty());
    ctx.done().await;
}

#[tokio::test]
async fn include_is_capped_at_100() {
    let Some(ctx) = setup("kc_include_cap").await else {
        return;
    };
    let id = ctx.add_collection("Immer").await;
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let row = ctx.first_row(folder).await;
    let many: Vec<String> = (1..=100).map(|n| format!("tmdb:{n}")).collect();
    sqlx::query("UPDATE tivio.central_collection_rows SET include = $2 WHERE folder_id = $1")
        .bind(folder)
        .bind(&many)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let add = format!("add:in:{row}:tmdb:101");
    let (status, body, _) = ctx.post(&[("step", &add)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("100"), "{body}");
    assert_eq!(ctx.folder(folder).await.1.len(), 100);
    ctx.done().await;
}

#[tokio::test]
async fn invalid_window_rejected() {
    let Some(ctx) = setup("kc_invalid_window").await else {
        return;
    };
    let id = ctx.add_collection("Fest").await;
    let names = collection_names(id);
    let id_text = id.to_string();
    for (from, to) in [
        ("31.02.", "06.01."),
        ("01.12.", "01.13."),
        ("31.02", "01.03."),
        ("31.04.", "01.05."),
        ("1-5", "06.01."),
        ("12-01", "01-06"),
        ("1.2.3.", "06.01."),
        ("01.12.", ""),
        ("", "06.01."),
    ] {
        let fields = collection_fields(&id_text, &names, ["Neu", "", from, to, "1"]);
        let (status, body, _) = ctx.post(&fields).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{from}..{to}: {body}");
        // The page is shown again with the entered values; nothing changed.
        assert!(body.contains(r#"role="alert""#), "{body}");
        if !from.is_empty() {
            assert!(
                body.contains(&format!(r#"value="{from}""#)),
                "{from}: {body}"
            );
        }
        assert!(body.contains(r#"value="Neu""#), "{body}");
        let (title, _, start, end, _) = ctx.collection(id).await;
        assert_eq!(title, "Fest");
        assert_eq!((start, end), (None, None));
    }
    // 29 February is a real day of the yearly window; so is "always".
    let fields = collection_fields(&id_text, &names, ["Fest", "", "29.02.", "1.3", "1"]);
    ctx.post_ok(&fields).await;
    let (_, _, start, end, _) = ctx.collection(id).await;
    assert_eq!(
        (start.as_deref(), end.as_deref()),
        (Some("02-29"), Some("03-01"))
    );
    // The field shows the German form again.
    let html = ctx.page().await;
    assert!(html.contains(r#"value="29.02.""#), "{html}");
    assert!(html.contains(r#"value="01.03.""#), "{html}");
    let fields = collection_fields(&id_text, &names, ["Fest", "", "", "", "1"]);
    ctx.post_ok(&fields).await;
    let (_, _, start, end, _) = ctx.collection(id).await;
    assert_eq!((start, end), (None, None));
    ctx.done().await;
}

#[tokio::test]
async fn invalid_input_keeps_everything() {
    let Some(ctx) = setup("kc_invalid_input").await else {
        return;
    };
    let id = ctx.add_collection("Fest").await;
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let names = collection_names(id);
    let id_text = id.to_string();
    let row = ctx.first_row(folder).await;
    let folder_text = row.to_string();
    let (ft, fy1, fy2, fg, fgs) = (
        format!("rtitle:{row}"),
        format!("fyfrom:{row}"),
        format!("fyto:{row}"),
        format!("fgenre:{row}"),
        format!("fgenres:{row}"),
    );
    let attempts: Vec<(Vec<(&str, &str)>, &str)> = vec![
        // No title.
        (
            collection_fields(&id_text, &names, ["  ", "", "", "", "1"]),
            "title",
        ),
        // A picture that is no address.
        (
            collection_fields(&id_text, &names, ["Fest", "javascript:1", "", "", "1"]),
            "javascript:1",
        ),
        // Years out of order, years out of range, a genre TMDB does not list.
        (
            vec![
                ("row", &folder_text),
                (&ft, "Filme"),
                (&fy1, "2020"),
                (&fy2, "1999"),
            ],
            "2020",
        ),
        (
            vec![("row", &folder_text), (&ft, "Filme"), (&fy1, "1800")],
            "1800",
        ),
        (
            vec![
                ("row", &folder_text),
                (&ft, "Filme"),
                (&fgs, "1"),
                (&fg, "999999"),
            ],
            "Filme",
        ),
    ];
    for (fields, _) in attempts {
        let (status, body, _) = ctx.post(&fields).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{fields:?}: {body}");
        assert!(body.contains(r#"role="alert""#), "{body}");
    }
    let (title, image, ..) = ctx.collection(id).await;
    assert_eq!((title.as_str(), image), ("Fest", None));
    assert_eq!(ctx.folder(folder).await.0, json!({}));
    // The step of a request that is refused is not taken.
    let names = collection_names(id);
    let mut fields = collection_fields(&id_text, &names, ["", "", "", "", "1"]);
    fields.push(("step", "addcoll"));
    fields.push(("newc_title", "Zweite"));
    let (status, ..) = ctx.post(&fields).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.central_collections")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    ctx.done().await;
}

#[tokio::test]
async fn save_triggers_delivery() {
    let Some(ctx) = setup("kc_save_delivers").await else {
        return;
    };
    let delivered = |ctx: &Ctx| {
        let (pool, owner) = (ctx.admin.clone(), ctx.owner);
        async move {
            let stored: Option<Value> = sqlx::query_scalar(
                "SELECT collections_json FROM public.collections
                  WHERE user_id = $1 AND profile_id = 1",
            )
            .bind(owner)
            .fetch_optional(&pool)
            .await
            .unwrap();
            stored.unwrap_or_else(|| json!([]))
        }
    };
    assert_eq!(delivered(&ctx).await, json!([]));
    // No window: active whatever today is. A collection without a folder is
    // not delivered; with one it is, right when the request ends.
    let id = ctx.add_collection("Immer").await;
    assert_eq!(delivered(&ctx).await, json!([]));
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let entries = delivered(&ctx).await;
    assert_eq!(entries[0]["id"], format!("tivio-{id}"), "{entries}");
    assert_eq!(entries[0]["title"], "Immer");
    assert_eq!(entries[0]["folders"][0]["id"], format!("tivio-{folder}"));

    // Renaming it changes the profile at once.
    let names = collection_names(id);
    let id_text = id.to_string();
    let fields = collection_fields(&id_text, &names, ["Umbenannt", "", "", "", "1"]);
    ctx.post_ok(&fields).await;
    assert_eq!(delivered(&ctx).await[0]["title"], "Umbenannt");
    // Switching it off takes it out.
    let fields = collection_fields(&id_text, &names, ["Umbenannt", "", "", "", ""]);
    ctx.post_ok(&fields).await;
    assert_eq!(delivered(&ctx).await, json!([]));
    ctx.done().await;
}

#[tokio::test]
async fn delete_asks_first_and_forgets() {
    let Some(ctx) = setup("kc_delete").await else {
        return;
    };
    let id = ctx.add_collection("Weg damit").await;
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let step = format!("del:f:{folder}");
    // Without the confirmation the page asks and nothing is deleted.
    let (status, body, _) = ctx.post(&[("step", &step)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("data-collection-confirm"), "{body}");
    assert_eq!(ctx.folder(folder).await.1.len(), 0);
    ctx.post_ok(&[("step", &step), ("confirmed", "1")]).await;
    let gone: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.central_collection_folders WHERE id = $1")
            .bind(folder)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(gone, 0);

    let step = format!("del:c:{id}");
    let (status, body, _) = ctx.post(&[("step", &step)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    ctx.post_ok(&[("step", &step), ("confirmed", "1")]).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.central_collections")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    // Deleting it again says it is gone.
    let (status, ..) = ctx.post(&[("step", &step), ("confirmed", "1")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let actions: Vec<String> = ctx.audit().await.into_iter().map(|(a, _)| a).collect();
    assert!(
        actions.contains(&"central_collection.delete".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"central_collection.folder_delete".to_owned()),
        "{actions:?}"
    );
    ctx.done().await;
}

#[tokio::test]
async fn move_reorders_collections_and_folders() {
    let Some(ctx) = setup("kc_move").await else {
        return;
    };
    let a = ctx.add_collection("Alpha").await;
    let b = ctx.add_collection("Beta").await;
    let order = |ctx: &Ctx| {
        let pool = ctx.pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT title FROM tivio.central_collections ORDER BY position, id",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(order(&ctx).await, ["Alpha", "Beta"]);
    let location = ctx.post_ok(&[("step", &format!("up:c:{b}"))]).await;
    assert!(location.contains(&format!("#coll-{b}")), "{location}");
    assert_eq!(order(&ctx).await, ["Beta", "Alpha"]);
    ctx.post_ok(&[("step", &format!("down:c:{b}"))]).await;
    assert_eq!(order(&ctx).await, ["Alpha", "Beta"]);

    let f1 = ctx.add_folder(a, "Eins", "movie").await;
    let f2 = ctx.add_folder(a, "Zwei", "series").await;
    ctx.post_ok(&[("step", &format!("up:f:{f2}"))]).await;
    let titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM tivio.central_collection_folders
          WHERE collection_id = $1 ORDER BY position, id",
    )
    .bind(a)
    .fetch_all(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(titles, ["Zwei", "Eins"]);
    let _ = f1;
    ctx.done().await;
}

#[tokio::test]
async fn hint_when_catalogs_are_off() {
    let Some(ctx) = setup("kc_hint").await else {
        return;
    };
    assert!(!ctx.page().await.contains("data-catalogs-off"));
    set_switch(&ctx.pool, tivio::tivio_settings::SERVE_SERIES_META, false).await;
    let html = ctx.page().await;
    assert!(html.contains("data-catalogs-off"), "{html}");
    assert!(html.contains("Infos liefern"), "{html}");
    set_switch(&ctx.pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
    ctx.done().await;
}

#[tokio::test]
async fn preview_lists_first_titles() {
    let Some(ctx) = setup("kc_preview").await else {
        return;
    };
    let id = ctx.add_collection("Immer").await;
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let row = ctx.first_row(folder).await;
    let location = ctx.post_ok(&[("step", &format!("preview:{row}"))]).await;
    assert!(location.contains(&format!("#row-{row}")), "{location}");
    assert!(location.contains("vorschau="), "{location}");
    let html = ctx.page_at(&location).await;
    assert!(html.contains("Kevin allein zu Haus"), "{html}");
    ctx.done().await;
}

#[tokio::test]
async fn delete_and_move_ignore_invalid_edits_elsewhere() {
    let Some(ctx) = setup("kc_delete_move_lenient").await else {
        return;
    };
    let a = ctx.add_collection("Alpha").await;
    let b = ctx.add_collection("Beta").await;
    let names = collection_names(a);
    let a_text = a.to_string();
    // Alpha's edit is invalid (no title, half a window).
    let mut fields = collection_fields(&a_text, &names, ["", "", "01.12.", "", "1"]);
    let step = format!("down:c:{a}");
    fields.push(("step", &step));
    ctx.post_ok(&fields).await;
    let order: Vec<String> =
        sqlx::query_scalar("SELECT title FROM tivio.central_collections ORDER BY position, id")
            .fetch_all(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(order, ["Beta", "Alpha"]);
    // The invalid edit was not saved.
    assert_eq!(ctx.collection(a).await.0, "Alpha");
    let mut fields = collection_fields(&a_text, &names, ["", "", "01.12.", "", "1"]);
    let step = format!("del:c:{b}");
    fields.push(("step", &step));
    fields.push(("confirmed", "1"));
    ctx.post_ok(&fields).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.central_collections")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    ctx.done().await;
}

#[tokio::test]
async fn cards_are_folded_unless_they_matter() {
    let Some(ctx) = setup("kc_folded").await else {
        return;
    };
    let a = ctx.add_collection("Alpha").await;
    let f = ctx.add_folder(a, "Filme", "movie").await;
    let b = ctx.add_collection("Beta").await;
    let html = ctx.page().await;
    // Alpha, its folder, the folder's row, Beta.
    assert_eq!(html.matches("<details").count(), 4, "{html}");
    assert!(!html.contains("<details class=\"int-card\" open"), "{html}");
    assert!(
        !html.contains(&format!("data-folder=\"{f}\" open")),
        "{html}"
    );
    // "immer" and the folder count in the summary; the kind is a label.
    assert!(html.contains("immer · 1 Ordner · An"), "{html}");
    assert!(html.contains("data-kind-fixed"), "{html}");
    assert!(html.contains("Die Art lässt sich nicht ändern"), "{html}");
    // Open: a folder named by `offen` (with its collection), a refused row.
    let html = ctx.page_at(&format!("{PAGE}?offen={f}")).await;
    assert_eq!(
        html.matches("<details class=\"int-card\" open>").count(),
        1,
        "{html}"
    );
    assert!(
        html.contains(&format!("data-folder=\"{f}\" open")),
        "{html}"
    );
    let names = collection_names(b);
    let b_text = b.to_string();
    let fields = collection_fields(&b_text, &names, ["Beta", "", "31.02.", "06.01.", "1"]);
    let (status, body, _) = ctx.post(&fields).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body.matches("<details class=\"int-card\" open>").count(),
        1,
        "{body}"
    );
    // A new collection leads to the page with it open.
    let location = ctx
        .post_ok(&[("step", "addcoll"), ("newc_title", "Gamma")])
        .await;
    assert!(location.contains("offen="), "{location}");
    ctx.done().await;
}

/// (row title, kind, source, filters) of the rows of the folders of
/// `collection`, in order.
async fn folders_of(pool: &PgPool, collection: Uuid) -> Vec<(String, String, Value, Value)> {
    sqlx::query_as(
        "SELECT r.title, r.kind, r.source, r.filters
           FROM tivio.central_collection_folders AS f
           JOIN tivio.central_collection_rows AS r ON r.folder_id = f.id
          WHERE f.collection_id = $1 ORDER BY f.position, f.id, r.position, r.id",
    )
    .bind(collection)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The fields of a new folder of `collection` from the list `url`.
fn new_list_folder(collection: Uuid, title: &str, url: &str, kind: &str) -> Vec<(String, String)> {
    [
        ("step", format!("addfolder:{collection}")),
        (&*format!("newf_title:{collection}"), title.to_owned()),
        (&*format!("newf_src:{collection}"), "list".to_owned()),
        (&*format!("newf_url:{collection}"), url.to_owned()),
        (&*format!("newf_kind:{collection}"), kind.to_owned()),
    ]
    .into_iter()
    .map(|(n, v)| (n.to_owned(), v))
    .collect()
}

fn borrowed(fields: &[(String, String)]) -> Vec<(&str, &str)> {
    fields
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect()
}

#[tokio::test]
async fn list_folders_are_checked_split_and_mixed() {
    let Some(ctx) = setup("kc_list_folders").await else {
        return;
    };
    let id = ctx.add_collection("Preise").await;
    // Refused: the reason, the typed values kept, nothing written.
    for (url, kind, message) in [
        (
            "https://example.com/lists/a/b",
            "movie",
            "keine bekannte Liste",
        ),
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
            "split",
            "enthält keine Serien",
        ),
    ] {
        let fields = new_list_folder(id, "Meine Liste", url, kind);
        let (status, html, _) = ctx.post(&borrowed(&fields)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{url}");
        assert!(html.contains(message), "{url}: {html}");
        assert!(html.contains(&format!(r#"value="{url}""#)), "{html}");
        assert!(html.contains(r#"value="Meine Liste""#), "{html}");
    }
    // "Apart" and "mixed" are for lists only.
    let (step, title, kind) = (
        format!("addfolder:{id}"),
        format!("newf_title:{id}"),
        format!("newf_kind:{id}"),
    );
    let (status, html, _) = ctx
        .post(&[("step", &step), (&title, "Regel"), (&kind, "mixed")])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("nur bei Listen"), "{html}");
    assert!(folders_of(&ctx.pool, id).await.is_empty());

    // Apart: one folder with the list's name, two rows with the same source.
    let fields = new_list_folder(id, "", "themoviedb.org/list/4242", "split");
    ctx.post_ok(&borrowed(&fields)).await;
    let titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM tivio.central_collection_folders WHERE collection_id = $1",
    )
    .bind(id)
    .fetch_all(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(titles, ["Oscars"]);
    let source = json!({
        "type": "list", "provider": "tmdb", "id": "4242",
        "url": "themoviedb.org/list/4242", "name": "Oscars"
    });
    let folders = folders_of(&ctx.pool, id).await;
    assert_eq!(
        folders,
        [
            (
                "Oscars (Filme)".into(),
                "movie".into(),
                source.clone(),
                json!({})
            ),
            (
                "Oscars (Serien)".into(),
                "series".into(),
                source.clone(),
                json!({})
            ),
        ]
    );
    // Mixed: one folder with one row; the card shows the list and the hint
    // for the apps.
    let fields = new_list_folder(id, "Alles", "themoviedb.org/list/4242", "mixed");
    ctx.post_ok(&borrowed(&fields)).await;
    let folders = folders_of(&ctx.pool, id).await;
    assert_eq!(folders.len(), 3);
    assert_eq!(
        (folders[2].0.as_str(), folders[2].1.as_str()),
        ("Alles", "mixed")
    );
    let html = ctx.page().await;
    assert!(html.contains("data-list-detected"), "{html}");
    assert!(html.contains("TMDB · „Oscars“"), "{html}");
    assert!(html.contains("data-mixed-hint"), "{html}");
    let count = |action: &'static str| {
        let ctx = &ctx;
        async move {
            ctx.audit()
                .await
                .into_iter()
                .filter(|(a, _)| a == action)
                .count()
        }
    };
    assert_eq!(count("central_collection.folder_create").await, 2);
    assert_eq!(count("central_collection.row_create").await, 3);
    ctx.done().await;
}

#[tokio::test]
async fn folder_address_and_filters_are_saved_or_refused() {
    let Some(ctx) = setup("kc_folder_filters").await else {
        return;
    };
    let id = ctx.add_collection("Immer").await;
    let rule_folder = ctx.add_folder(id, "Regel", "movie").await;
    let fields = new_list_folder(id, "Liste", "themoviedb.org/list/4242", "movie");
    ctx.post_ok(&borrowed(&fields)).await;
    let list_folder: Uuid =
        sqlx::query_scalar("SELECT id FROM tivio.central_collection_folders WHERE title = 'Liste'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    // The settings of a source are a row's.
    let (rule_folder, list_folder) = (
        ctx.first_row(rule_folder).await,
        ctx.first_row(list_folder).await,
    );
    // A TMDB rule has its own years, order and wanted genres; a list does not.
    let html = ctx.page().await;
    assert!(
        html.contains(&format!("name=\"ffsk:{rule_folder}\"")),
        "{html}"
    );
    assert!(
        !html.contains(&format!("name=\"fyf:{rule_folder}\"")),
        "{html}"
    );
    assert!(
        !html.contains(&format!("name=\"fso:{rule_folder}\"")),
        "{html}"
    );
    assert!(
        !html.contains(&format!("name=\"fso:{list_folder}\"")),
        "{html}"
    );
    assert!(
        html.contains(&format!("name=\"fyf:{list_folder}\"")),
        "{html}"
    );
    assert!(
        html.contains(&format!("name=\"fyfrom:{rule_folder}\"")),
        "{html}"
    );
    assert!(
        !html.contains(&format!("name=\"fyfrom:{list_folder}\"")),
        "{html}"
    );
    // Genres once: a rule's own row (with and without), not again in its
    // filters; a list folder has them in its filters.
    assert!(
        html.contains(&format!("name=\"fgsel:{rule_folder}:35\"")),
        "{html}"
    );
    assert!(
        !html.contains(&format!("name=\"fg:{rule_folder}:35\"")),
        "{html}"
    );
    assert!(
        html.contains(&format!("name=\"fg:{list_folder}:35\"")),
        "{html}"
    );
    // Each card shows its source's mark.
    assert!(html.contains("class=\"home-brand\""), "{html}");

    // Filters of the rule folder: saved, its source copy written along.
    let (f, t, ff, ffsk, fmr) = (
        rule_folder.to_string(),
        format!("rtitle:{rule_folder}"),
        format!("ff:{rule_folder}"),
        format!("ffsk:{rule_folder}"),
        format!("fmr:{rule_folder}"),
    );
    ctx.post_ok(&[
        ("row", &f),
        (&t, "Regel"),
        (&ff, "1"),
        (&ffsk, "12"),
        (&fmr, "7"),
    ])
    .await;
    let folders = folders_of(&ctx.pool, id).await;
    assert_eq!(
        folders[0].3,
        json!({"max_rating": {"country": "DE", "certification": "12"}, "min_rating": 7.0})
    );
    // The rule's genre row: "mit" → the rule, "ohne" → the filters.
    let (fgs, g_in, g_out) = (
        format!("fgenres:{rule_folder}"),
        format!("fgsel:{rule_folder}:35"),
        format!("fgsel:{rule_folder}:10751"),
    );
    ctx.post_ok(&[
        ("row", &f),
        (&t, "Regel"),
        (&ff, "1"),
        (&ffsk, "12"),
        (&fmr, "7"),
        (&fgs, "1"),
        (&g_in, "in"),
        (&g_out, "out"),
    ])
    .await;
    let (rule,): (Value,) =
        sqlx::query_as("SELECT rule FROM tivio.central_collection_rows WHERE id = $1")
            .bind(rule_folder)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(rule["genres"], json!([35]));
    let folders = folders_of(&ctx.pool, id).await;
    assert_eq!(
        folders[0].3,
        json!({"max_rating": {"country": "DE", "certification": "12"}, "min_rating": 7.0,
               "genres_out": [10751]})
    );
    assert_eq!(folders[0].2["type"], "tmdb");
    assert_eq!(folders[0].2["template"], "discover");
    // Refused: message, input kept, the folder open, nothing written.
    let (status, html, _) = ctx
        .post(&[("row", &f), (&t, "Regel neu"), (&ff, "1"), (&fmr, "11")])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("zwischen 0 und 10"), "{html}");
    assert!(html.contains(r#"value="11""#), "{html}");
    assert!(html.contains(r#"value="Regel neu""#), "{html}");
    assert!(
        html.contains(&format!("data-row=\"{rule_folder}\" open")),
        "{html}"
    );
    assert_eq!(folders_of(&ctx.pool, id).await[0].0, "Regel");

    // The list folder's address: an empty list is refused, the typed
    // address stays; a list with movies is taken.
    let (lf, lt, lu) = (
        list_folder.to_string(),
        format!("rtitle:{list_folder}"),
        format!("furl:{list_folder}"),
    );
    let (status, html, _) = ctx
        .post(&[
            ("row", &lf),
            (&lt, "Liste"),
            (&lu, "https://www.themoviedb.org/list/4243"),
        ])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Die Liste ist leer"), "{html}");
    assert!(
        html.contains(r#"value="https://www.themoviedb.org/list/4243""#),
        "{html}"
    );
    ctx.post_ok(&[
        ("row", &lf),
        (&lt, "Liste"),
        (&lu, "https://www.themoviedb.org/list/4245"),
    ])
    .await;
    let folders = folders_of(&ctx.pool, id).await;
    assert_eq!(folders[1].2["id"], "4245");
    assert_eq!(folders[1].2["name"], "Nur Filme");
    ctx.done().await;
}

/// A row whose stored filters cannot be read is never overwritten; the
/// rest of the same save is saved (also its folder's title), the page names
/// the row.
#[tokio::test]
async fn unreadable_row_settings_are_never_overwritten() {
    let Some(ctx) = setup("kc_unreadable").await else {
        return;
    };
    let id = ctx.add_collection("Alpha").await;
    let folder = ctx.add_folder(id, "Filme", "movie").await;
    let row = ctx.first_row(folder).await;
    sqlx::query(
        "UPDATE tivio.central_collection_rows SET filters = '{\"max_fks\": 12}' WHERE id = $1",
    )
    .bind(row)
    .execute(&ctx.pool)
    .await
    .unwrap();
    let names = collection_names(id);
    let id_text = id.to_string();
    let mut fields = collection_fields(&id_text, &names, ["Beta", "", "", "", "1"]);
    let (f, ft, r, rt, ff, ffsk) = (
        folder.to_string(),
        format!("ftitle:{folder}"),
        row.to_string(),
        format!("rtitle:{row}"),
        format!("ff:{row}"),
        format!("ffsk:{row}"),
    );
    fields.extend([
        ("folder", f.as_str()),
        (ft.as_str(), "Neuer Ordner"),
        ("row", r.as_str()),
        (rt.as_str(), "Neu"),
        (ff.as_str(), "1"),
        (ffsk.as_str(), "16"),
    ]);
    let location = ctx.post_ok(&fields).await;
    assert!(location.contains(&format!("unlesbar={row}")), "{location}");
    assert_eq!(ctx.collection(id).await.0, "Beta");
    assert_eq!(ctx.tile(folder).await.0, "Neuer Ordner");
    let (title, filters): (String, Value) =
        sqlx::query_as("SELECT title, filters FROM tivio.central_collection_rows WHERE id = $1")
            .bind(row)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!((title.as_str(), filters), ("Filme", json!({"max_fks": 12})));
    let html = ctx.page_at(&location).await;
    assert!(html.contains("nicht lesbar"), "{html}");
    assert!(html.contains("data-unreadable"), "{html}");
    ctx.done().await;
}

/// The fields of folder `id`'s tile: title, picture, logo, shape, color.
fn tile_fields<'a>(
    id: &'a str,
    names: &'a [String; 5],
    values: [&'a str; 5],
) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![("folder", id)];
    for (name, value) in names.iter().zip(values) {
        fields.push((name.as_str(), value));
    }
    fields
}

fn tile_names(id: Uuid) -> [String; 5] {
    [
        format!("ftitle:{id}"),
        format!("fcover:{id}"),
        format!("flogo:{id}"),
        format!("fshape:{id}"),
        format!("fcolor:{id}"),
    ]
}

/// The view of a collection and the tile of a folder are saved, delivered
/// and logged; invalid values are refused with the input kept.
#[tokio::test]
async fn view_and_tile_are_saved_or_refused() {
    let Some(ctx) = setup("kc_tile").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    assert_eq!(
        ctx.tile(folder).await,
        ("Netflix".into(), None, "POSTER".into(), None)
    );
    // The view: "Eigene Startseite".
    let names = collection_names(id);
    let id_text = id.to_string();
    let view = format!("cview:{id}");
    let mut fields = collection_fields(&id_text, &names, ["Streamingdienste", "", "", "", "1"]);
    fields.push((&view, "HOME"));
    ctx.post_ok(&fields).await;
    let mode: String =
        sqlx::query_scalar("SELECT view_mode FROM tivio.central_collections WHERE id = $1")
            .bind(id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(mode, "HOME");
    // A form without the field keeps it.
    let fields = collection_fields(&id_text, &names, ["Streamingdienste", "", "", "", "1"]);
    ctx.post_ok(&fields).await;
    let mode: String =
        sqlx::query_scalar("SELECT view_mode FROM tivio.central_collections WHERE id = $1")
            .bind(id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(mode, "HOME");

    // The tile: picture, shape, color (typed in small letters).
    let f = folder.to_string();
    let tn = tile_names(folder);
    let cover = "https://image.tmdb.org/t/p/original/netflix.jpg";
    let location = ctx
        .post_ok(&tile_fields(
            &f,
            &tn,
            ["Netflix", cover, "", "LANDSCAPE", "#e50914"],
        ))
        .await;
    assert!(location.contains("n=1"), "{location}");
    assert_eq!(
        ctx.tile(folder).await,
        (
            "Netflix".into(),
            Some(cover.into()),
            "LANDSCAPE".into(),
            Some("#E50914".into())
        )
    );
    // Delivered at once.
    let delivered: Value = sqlx::query_scalar(
        "SELECT collections_json FROM public.collections WHERE user_id = $1 AND profile_id = 1",
    )
    .bind(ctx.owner)
    .fetch_one(&ctx.admin)
    .await
    .unwrap();
    let entry = &delivered[0];
    assert_eq!(entry["viewMode"], "HOME", "{delivered}");
    assert_eq!(entry["folders"][0]["coverImageUrl"], cover);
    assert_eq!(entry["folders"][0]["tileShape"], "LANDSCAPE");
    assert_eq!(entry["folders"][0]["tileColor"], "#E50914");

    // Refused, each: the message, the input kept, nothing written.
    let long = format!("https://img.example/{}", "a".repeat(2000));
    for (values, message, kept) in [
        (
            ["Netflix", "http://img.example/a.png", "", "POSTER", ""],
            "https-Adresse",
            "http://img.example/a.png",
        ),
        (
            ["Netflix", "https://", "", "POSTER", ""],
            "https-Adresse",
            "https://",
        ),
        (
            ["Netflix", "https://img.example/a b.png", "", "POSTER", ""],
            "https-Adresse",
            "https://img.example/a b.png",
        ),
        (
            ["Netflix", long.as_str(), "", "POSTER", ""],
            "https-Adresse",
            "",
        ),
        (
            ["Netflix", "", "../etc/passwd", "POSTER", ""],
            "Logo ist ungültig",
            "",
        ),
        (
            ["Netflix", "", "", "SQUARE", ""],
            "Hoch- oder Querformat",
            "",
        ),
        (["Netflix", "", "", "POSTER", "#E5091"], "#RRGGBB", "#E5091"),
        (["Netflix", "", "", "POSTER", "red"], "#RRGGBB", "red"),
        (["", "", "", "POSTER", ""], "Titel", ""),
    ] {
        let (status, html, _) = ctx.post(&tile_fields(&f, &tn, values)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{values:?}");
        assert!(html.contains(message), "{values:?}: {html}");
        if !kept.is_empty() {
            assert!(
                html.contains(&format!("value=\"{kept}\"")),
                "{kept}: {html}"
            );
        }
        assert!(
            html.contains(&format!("data-folder=\"{folder}\" open")),
            "{html}"
        );
        assert_eq!(ctx.tile(folder).await.1.as_deref(), Some(cover));
    }
    let mut fields = collection_fields(&id_text, &names, ["Streamingdienste", "", "", "", "1"]);
    fields.push((&view, "LIST"));
    let (status, html, _) = ctx.post(&fields).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Ansicht aus der Liste"), "{html}");

    // Empty fields clear picture and color.
    ctx.post_ok(&tile_fields(&f, &tn, ["Netflix", "", "", "POSTER", ""]))
        .await;
    assert_eq!(
        ctx.tile(folder).await,
        ("Netflix".into(), None, "POSTER".into(), None)
    );
    let actions: Vec<String> = ctx.audit().await.into_iter().map(|(a, _)| a).collect();
    assert_eq!(
        actions
            .iter()
            .filter(|a| *a == "central_collection.folder_update")
            .count(),
        2,
        "{actions:?}"
    );
    ctx.done().await;
}

const NETFLIX_NETWORK: &str = "https://image.tmdb.org/t/p/original/wwemzKWzjKYJFfCeiB57q3r4Bcm.png";

/// The logos to pick: without a search term the providers of the server's
/// country A–Z, each after its network's wordmark (Netflix); the brand
/// color comes along. Without TMDB's lists a note.
#[tokio::test]
async fn logos_are_offered_a_to_z_with_networks() {
    let Some(ctx) = setup("kc_logos").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let html = ctx.page().await;
    let radio = |url: &str| format!(r#"name="flogo:{folder}" value="{url}""#);
    let at = |url: &str| html.find(&radio(url));
    let disney = at("https://image.tmdb.org/t/p/original/disney.jpg");
    let network = at(NETFLIX_NETWORK);
    let netflix = at("https://image.tmdb.org/t/p/original/netflix.jpg");
    let wow = at("https://image.tmdb.org/t/p/original/wow.jpg");
    assert!(
        disney.is_some() && network.is_some() && netflix.is_some() && wow.is_some(),
        "{html}"
    );
    assert!(
        disney < network && network < netflix && netflix < wow,
        "{html}"
    );
    // The brand color, the origin and the network's country.
    assert!(
        html.contains(&format!(
            r##"{} data-color="#000000">"##,
            radio(NETFLIX_NETWORK)
        )),
        "{html}"
    );
    assert!(html.contains("Netzwerk · US"), "{html}");
    assert!(html.contains(">Anbieter</span>"), "{html}");
    // The way to the picture: a logo is offered first.
    assert!(
        html.contains(&format!(r#"name="fmode:{folder}" value="logo" checked"#)),
        "{html}"
    );
    assert!(html.contains("data-logos-unavailable hidden"), "{html}");

    // TMDB without the lists: a note, the address field still there.
    tivio::tmdb_discover::expire_list_caches();
    Mock::given(method("GET"))
        .and(path_regex("^/3/watch/providers/"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&ctx._tmdb)
        .await;
    let html = ctx.page().await;
    assert!(html.contains("data-logos-unavailable>"), "{html}");
    assert!(
        html.contains(&format!("name=\"fcover:{folder}\"")),
        "{html}"
    );
    tivio::tmdb_discover::expire_list_caches();
    ctx.done().await;
}

/// Posts the tile of `folder`: title, way, logo, address, shape, color.
async fn post_tile(
    ctx: &Ctx,
    folder: Uuid,
    values: [&str; 6],
) -> (StatusCode, String, Option<String>) {
    let f = folder.to_string();
    let names =
        ["ftitle", "fmode", "flogo", "fcover", "fshape", "fcolor"].map(|n| format!("{n}:{folder}"));
    let mut fields = vec![("folder", f.as_str())];
    for (name, value) in names.iter().zip(values) {
        fields.push((name.as_str(), value));
    }
    ctx.post(&fields).await
}

/// Saving a logo sets `tile_logo` and drops the address; an address of
/// one's own drops the logo; "none" drops both. Logged, delivered as the
/// picture Tivio makes; invalid input is refused with a message.
#[tokio::test]
async fn tile_logo_address_or_none_are_saved() {
    let Some(ctx) = setup("kc_tile_logo").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let post = |values: [&'static str; 6]| post_tile(&ctx, folder, values);
    let own = "https://img.example/netflix-kachel.png";

    // A logo: kept as tile_logo, the address dropped.
    sqlx::query("UPDATE tivio.central_collection_folders SET cover_url = $2 WHERE id = $1")
        .bind(folder)
        .bind(own)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let (status, body, _) = post([
        "Netflix",
        "logo",
        NETFLIX_NETWORK,
        "https://img.example/netflix-kachel.png",
        "LANDSCAPE",
        "#000000",
    ])
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(ctx.logo(folder).await.as_deref(), Some(NETFLIX_NETWORK));
    assert_eq!(ctx.tile(folder).await.1, None);
    // Delivered as the picture Tivio makes.
    let delivered: Value = sqlx::query_scalar(
        "SELECT collections_json FROM public.collections WHERE user_id = $1 AND profile_id = 1",
    )
    .bind(ctx.owner)
    .fetch_one(&ctx.admin)
    .await
    .unwrap();
    let expected = tivio::tile_image::tile_url(
        "https://tivio.example",
        folder,
        NETFLIX_NETWORK,
        Some("#000000"),
        "LANDSCAPE",
    );
    assert_eq!(delivered[0]["folders"][0]["coverImageUrl"], json!(expected));
    // The page shows the saved picture from /tiles/ and the choice.
    let html = ctx.page().await;
    let saved =
        tivio::tile_image::tile_url("", folder, NETFLIX_NETWORK, Some("#000000"), "LANDSCAPE");
    assert!(html.contains(&format!(r#"src="{saved}""#)), "{html}");
    assert!(
        html.contains(&format!(
            r#"name="flogo:{folder}" value="{NETFLIX_NETWORK}" checked"#
        )),
        "{html}"
    );
    // The audit entry names the logo.
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM tivio.audit_log WHERE action = 'central_collection.folder_update'
            AND target = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(format!("central_collection_folder:{folder}"))
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(details["tile_logo"], NETFLIX_NETWORK, "{details}");

    // An address of one's own: the logo dropped.
    let (status, body, _) = post([
        "Netflix",
        "url",
        NETFLIX_NETWORK,
        "https://img.example/netflix-kachel.png",
        "LANDSCAPE",
        "#000000",
    ])
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(ctx.logo(folder).await, None);
    assert_eq!(ctx.tile(folder).await.1.as_deref(), Some(own));

    // None: both dropped.
    let (status, body, _) = post([
        "Netflix",
        "none",
        NETFLIX_NETWORK,
        "https://img.example/netflix-kachel.png",
        "LANDSCAPE",
        "",
    ])
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(ctx.logo(folder).await, None);
    assert_eq!(ctx.tile(folder).await.1, None);

    // Refused, each with its message and the input kept; nothing written.
    for (values, message, kept) in [
        (
            [
                "Netflix",
                "url",
                "",
                "http://img.example/a.png",
                "POSTER",
                "",
            ],
            "https-Adresse",
            "http://img.example/a.png",
        ),
        (
            [
                "Netflix",
                "logo",
                "https://img.example/logo.png",
                "",
                "POSTER",
                "",
            ],
            "Logo ist ungültig",
            "",
        ),
        (
            ["Netflix", "kachel", "", "", "POSTER", ""],
            "Weg für das Kachelbild",
            "",
        ),
    ] {
        let (status, html, _) = post(values).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{values:?}");
        assert!(html.contains(message), "{values:?}: {html}");
        if !kept.is_empty() {
            assert!(html.contains(&format!("value=\"{kept}\"")), "{html}");
        }
        assert_eq!(ctx.logo(folder).await, None);
        assert_eq!(ctx.tile(folder).await.1, None);
    }
    // A refused request keeps the chosen way and logo.
    let (_, html, _) = post(["", "logo", NETFLIX_NETWORK, "", "POSTER", ""]).await;
    assert!(
        html.contains(&format!(
            r#"name="flogo:{folder}" value="{NETFLIX_NETWORK}" checked"#
        )),
        "{html}"
    );
    // Unsaved: the preview comes from Root's preview route.
    assert!(
        html.contains("/manage/verwaltung/startseite/sammlungen/kachel?logo="),
        "{html}"
    );
    ctx.done().await;
}

/// Switching to the logo way without picking a logo (a plain save, or the
/// search button without script) keeps an address of one's own.
#[tokio::test]
async fn logo_way_without_logo_keeps_the_picture() {
    let Some(ctx) = setup("kc_logo_keep").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let own = "https://img.example/netflix-kachel.png";
    sqlx::query("UPDATE tivio.central_collection_folders SET cover_url = $2 WHERE id = $1")
        .bind(folder)
        .bind(own)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let f = folder.to_string();
    let (title, mode, cover, q, step) = (
        format!("ftitle:{folder}"),
        format!("fmode:{folder}"),
        format!("fcover:{folder}"),
        format!("flq:{folder}"),
        format!("logos:{folder}"),
    );
    ctx.post_ok(&[
        ("folder", &f),
        (&title, "Netflix"),
        (&mode, "logo"),
        (&cover, own),
    ])
    .await;
    assert_eq!(ctx.tile(folder).await.1.as_deref(), Some(own));
    assert_eq!(ctx.logo(folder).await, None);
    ctx.post_ok(&[
        ("folder", &f),
        (&title, "Netflix"),
        (&mode, "logo"),
        (&cover, own),
        (&q, "netflix"),
        ("step", &step),
    ])
    .await;
    assert_eq!(ctx.tile(folder).await.1.as_deref(), Some(own));
    assert_eq!(ctx.logo(folder).await, None);
    ctx.done().await;
}

/// Without script the search button saves the edits and shows the page
/// again with the hits (networks first, A–Z) as choices; picking one and
/// saving keeps it.
#[tokio::test]
async fn logo_search_works_without_script() {
    let Some(ctx) = setup("kc_logo_search").await else {
        return;
    };
    let id = ctx.add_collection("Sender").await;
    let folder = ctx.add_folder(id, "ZDF", "movie").await;
    let (step, q, title) = (
        format!("logos:{folder}"),
        format!("flq:{folder}"),
        format!("ftitle:{folder}"),
    );
    let location = ctx
        .post_ok(&[
            ("folder", &folder.to_string()),
            (&title, "ZDF neu"),
            ("step", &step),
            (&q, "zdf"),
        ])
        .await;
    assert!(
        location.contains(&format!("logos={folder}&lq=zdf")),
        "{location}"
    );
    assert!(
        location.ends_with(&format!("#folder-{folder}")),
        "{location}"
    );
    // The edits were saved on the way.
    assert_eq!(ctx.tile(folder).await.0, "ZDF neu");
    let html = ctx.page_at(&location).await;
    assert!(html.contains("Treffer für „zdf“"), "{html}");
    assert!(html.contains(r#"value="zdf""#), "{html}");
    let zdf = "https://image.tmdb.org/t/p/original/zdf.svg";
    assert!(
        html.contains(&format!(r#"name="flogo:{folder}" value="{zdf}""#)),
        "{html}"
    );
    // Providers without "zdf" are not among the hits.
    assert!(!html.contains("/netflix.jpg"), "{html}");
    // Picked and saved.
    let (mode, logo) = (format!("fmode:{folder}"), format!("flogo:{folder}"));
    ctx.post_ok(&[
        ("folder", &folder.to_string()),
        (&title, "ZDF"),
        (&mode, "logo"),
        (&logo, zdf),
    ])
    .await;
    assert_eq!(ctx.logo(folder).await.as_deref(), Some(zdf));
    ctx.done().await;
}

/// The JSON search and the preview are Root's only; the search answers the
/// hits, the preview the picture (or 400 for a foreign address).
#[tokio::test]
async fn logo_routes_are_roots_only() {
    let Some(ctx) = setup("kc_logo_routes").await else {
        return;
    };
    let logos = "/manage/verwaltung/startseite/sammlungen/logos?q=netflix";
    let preview_url = format!(
        "/manage/verwaltung/startseite/sammlungen/kachel?logo={}&color=%23E50914&shape=LANDSCAPE",
        form_urlencoded::byte_serialize(NETFLIX_NETWORK.as_bytes()).collect::<String>()
    );
    let user = user_browser(ctx.owner);
    for uri in [logos, preview_url.as_str()] {
        let (status, ..) = send(&ctx.app, user.get(uri)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        let (status, ..) = send(&ctx.app, Request::get(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
    }
    let (status, body, _) = send(&ctx.app, ctx.root.get(logos)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["failed"], false);
    let names: Vec<(&str, &str)> = answer["logos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["name"].as_str().unwrap(), l["origin"].as_str().unwrap()))
        .collect();
    assert_eq!(
        names,
        [("Netflix", "Netzwerk"), ("Netflix", "Anbieter")],
        "{body}"
    );
    assert_eq!(answer["logos"][0]["color"], "#000000");
    assert_eq!(answer["logos"][0]["url"], NETFLIX_NETWORK);

    let response = ctx
        .app
        .clone()
        .oneshot(ctx.root.get(&preview_url))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    let png = response.into_body().collect().await.unwrap().to_bytes();
    let tile = image::load_from_memory(&png).unwrap().to_rgb8();
    assert_eq!(tile.dimensions(), (1280, 720));
    assert_eq!(tile.get_pixel(0, 0).0, [0xE5, 0x09, 0x14]);
    for bad in [
        "/manage/verwaltung/startseite/sammlungen/kachel?logo=https%3A%2F%2Fimg.example%2Fx.png",
        "/manage/verwaltung/startseite/sammlungen/kachel?logo=x&color=red",
    ] {
        let (status, ..) = send(&ctx.app, ctx.root.get(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    ctx.done().await;
}

/// The tile preview as the app shows it: shape, color, picture.
#[tokio::test]
async fn tile_preview_is_rendered() {
    let Some(ctx) = setup("kc_tile_preview").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let html = ctx.page().await;
    // No picture, no color: the title on a neutral poster tile.
    assert!(html.contains("ccoll-tile ccoll-tile-poster"), "{html}");
    assert!(html.contains(r#"fill="none""#), "{html}");
    assert!(html.contains(r#"data-tile-title>Netflix</span>"#), "{html}");
    assert!(html.contains("collection-tiles.js"), "{html}");
    let f = folder.to_string();
    let tn = tile_names(folder);
    let cover = "https://image.tmdb.org/t/p/original/netflix.jpg";
    ctx.post_ok(&tile_fields(
        &f,
        &tn,
        ["Netflix", cover, "", "LANDSCAPE", "#E50914"],
    ))
    .await;
    let html = ctx.page().await;
    assert!(html.contains("ccoll-tile ccoll-tile-landscape"), "{html}");
    assert!(html.contains(r##"fill="#E50914""##), "{html}");
    assert!(
        html.contains(&format!(
            r#"src="{cover}" alt="" referrerpolicy="no-referrer" data-tile-img>"#
        )),
        "{html}"
    );
    assert!(html.contains(r##"value="#e50914""##), "{html}");
    assert!(
        html.contains("2 Reihen") || html.contains("1 Reihe"),
        "{html}"
    );
    assert!(
        html.contains("1 Reihe · Querformat (16:9) · #E50914"),
        "{html}"
    );
    ctx.done().await;
}

/// Rows of a folder: added (two for "apart"), renamed, moved and deleted;
/// each with its audit entry and the folder's cached pages dropped.
#[tokio::test]
async fn rows_are_added_renamed_moved_and_deleted() {
    let Some(ctx) = setup("kc_rows").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let first = ctx.first_row(folder).await;
    let second = ctx.add_row(folder, "Serien", "series").await;
    // "Apart" from a list: two rows with the list's name.
    let (step, src, url, kind) = (
        format!("addrow:{folder}"),
        format!("newr_src:{folder}"),
        format!("newr_url:{folder}"),
        format!("newr_kind:{folder}"),
    );
    let location = ctx
        .post_ok(&[
            ("step", &step),
            (&src, "list"),
            (&url, "themoviedb.org/list/4242"),
            (&kind, "split"),
        ])
        .await;
    assert!(location.contains("#row-"), "{location}");
    let titles = |rows: Vec<(Uuid, String, String, Value)>| -> Vec<(String, String)> {
        rows.into_iter().map(|(_, t, k, _)| (t, k)).collect()
    };
    assert_eq!(
        titles(ctx.rows(folder).await),
        [
            ("Netflix".into(), "movie".into()),
            ("Serien".into(), "series".into()),
            ("Oscars (Filme)".into(), "movie".into()),
            ("Oscars (Serien)".into(), "series".into()),
        ]
    );
    // "Apart" and "mixed" are for lists only; a refused row keeps the input.
    let (title, kind_field) = (format!("newr_title:{folder}"), kind.clone());
    let (status, html, _) = ctx
        .post(&[
            ("step", &step),
            (&title, "Gemischt"),
            (&kind_field, "mixed"),
        ])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("nur bei Listen"), "{html}");
    assert!(html.contains(r#"value="Gemischt""#), "{html}");
    assert_eq!(ctx.rows(folder).await.len(), 4);

    // Rename the first row; the folder keeps its title.
    let (r, rt) = (first.to_string(), format!("rtitle:{first}"));
    ctx.post_ok(&[("row", &r), (&rt, "Filme")]).await;
    assert_eq!(ctx.rows(folder).await[0].1, "Filme");
    assert_eq!(ctx.tile(folder).await.0, "Netflix");
    let (status, ..) = ctx.post(&[("row", &r), (&rt, " ")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Move the second row up, then down again; the last cannot go down.
    let location = ctx.post_ok(&[("step", &format!("up:r:{second}"))]).await;
    assert!(location.contains(&format!("#row-{second}")), "{location}");
    assert_eq!(ctx.rows(folder).await[0].0, second);
    ctx.post_ok(&[("step", &format!("down:r:{second}"))]).await;
    assert_eq!(ctx.rows(folder).await[1].0, second);

    // Delete asks first; then the row is gone, the others stay.
    let del = format!("del:r:{second}");
    let (status, body, _) = ctx.post(&[("step", &del)]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Reihe „Serien“ wirklich löschen?"), "{body}");
    assert_eq!(ctx.rows(folder).await.len(), 4);
    let location = ctx.post_ok(&[("step", &del), ("confirmed", "1")]).await;
    assert!(location.contains("hinweis=deleted_row"), "{location}");
    assert!(
        location.contains(&format!("#folder-{folder}")),
        "{location}"
    );
    let rows = ctx.rows(folder).await;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|(id, ..)| *id != second));
    // Gone: a second delete, and an edit of it, are refused cleanly.
    let (status, html, _) = ctx.post(&[("step", &del), ("confirmed", "1")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("gibt es nicht mehr"), "{html}");
    let (s2, s2t) = (second.to_string(), format!("rtitle:{second}"));
    let (status, ..) = ctx.post(&[("row", &s2), (&s2t, "X")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let audit = ctx.audit().await;
    let count = |action: &str| audit.iter().filter(|(a, _)| a == action).count();
    // The folder's first row, "Serien", the two list rows.
    assert_eq!(count("central_collection.row_create"), 4, "{audit:?}");
    // The rename and the two moves.
    assert_eq!(count("central_collection.row_update"), 3, "{audit:?}");
    assert_eq!(count("central_collection.row_delete"), 1, "{audit:?}");
    assert!(
        audit
            .iter()
            .any(|(a, t)| a == "central_collection.row_delete"
                && *t == format!("central_collection_row:{second}")),
        "{audit:?}"
    );
    ctx.done().await;
}

/// Saving a folder never renames its rows; an edit of one row, a step on
/// one row's lists, change only that row.
#[tokio::test]
async fn edits_touch_only_their_row() {
    let Some(ctx) = setup("kc_one_row").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let first = ctx.first_row(folder).await;
    let second = ctx.add_row(folder, "Bestbewertet", "movie").await;
    let before = ctx.rows(folder).await;
    // The folder's title: the rows keep theirs.
    let f = folder.to_string();
    let tn = tile_names(folder);
    ctx.post_ok(&tile_fields(&f, &tn, ["Netflix neu", "", "", "POSTER", ""]))
        .await;
    assert_eq!(ctx.tile(folder).await.0, "Netflix neu");
    assert_eq!(ctx.rows(folder).await, before);
    // Years and order of the second row.
    let (r, rt, y1, so) = (
        second.to_string(),
        format!("rtitle:{second}"),
        format!("fyfrom:{second}"),
        format!("fsort:{second}"),
    );
    ctx.post_ok(&[
        ("row", &r),
        (&rt, "Bestbewertet"),
        (&y1, "1990"),
        (&so, "rating"),
    ])
    .await;
    let rows = ctx.rows(folder).await;
    assert_eq!(rows[0], before[0]);
    assert_eq!(rows[1].3["year_from"], 1990);
    assert_eq!(rows[1].3["sort"], "vote_average.desc");
    // A keyword for the first row only.
    let add = format!("add:kw:{first}:207317");
    let label = format!("lbl:kw:{first}:207317");
    ctx.post_ok(&[("step", &add), (&label, "christmas")]).await;
    let after = ctx.rows(folder).await;
    assert_eq!(after[0].3["keywords"], json!([207317]));
    assert_eq!(after[1], rows[1]);
    // A row of a folder deleted meanwhile is gone, never a server error.
    sqlx::query("DELETE FROM tivio.central_collection_folders WHERE id = $1")
        .bind(folder)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let (status, html, _) = ctx.post(&[("step", &add), (&label, "christmas")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("gibt es nicht mehr"), "{html}");
    let (status, ..) = ctx.post(&[("row", &r), (&rt, "X")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, ..) = ctx
        .post(&tile_fields(&f, &tn, ["Netflix", "", "", "POSTER", ""]))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    ctx.done().await;
}

/// A TMDB rule's streaming provider: offered from TMDB's list of the
/// server's country, saved, shown in the summary, used by the preview,
/// refused when unknown (input kept) and cleared.
#[tokio::test]
async fn rule_row_provider_is_saved_shown_and_refused() {
    let Some(ctx) = setup("kc_row_provider").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let row = ctx.first_row(folder).await;
    let html = ctx.page().await;
    assert!(html.contains(&format!("name=\"fprov:{row}\"")), "{html}");
    assert!(
        html.contains(r#"<option value="8">Netflix</option>"#),
        "{html}"
    );
    let (r, rt, ps, p) = (
        row.to_string(),
        format!("rtitle:{row}"),
        format!("fprovs:{row}"),
        format!("fprov:{row}"),
    );
    ctx.post_ok(&[("row", &r), (&rt, "Filme"), (&ps, "1"), (&p, "8")])
        .await;
    assert_eq!(ctx.rows(folder).await[0].3["providers"], json!([8]));
    let html = ctx.page().await;
    assert!(
        html.contains(r#"<option value="8" selected>Netflix</option>"#),
        "{html}"
    );
    assert!(html.contains("Filme · Netflix · Beliebtheit"), "{html}");
    // The preview asks TMDB for the provider in the server's country.
    let location = ctx.post_ok(&[("step", &format!("preview:{row}"))]).await;
    ctx.page_at(&location).await;
    let asked = ctx._tmdb.received_requests().await.unwrap();
    assert!(
        asked.iter().any(|q| q.url.path() == "/3/discover/movie"
            && q.url.query().is_some_and(
                |q| q.contains("with_watch_providers=8") && q.contains("watch_region=DE")
            )),
        "no discover request with the provider"
    );
    // Not on TMDB's list: refused, the typed title kept, nothing written.
    let (status, html, _) = ctx
        .post(&[("row", &r), (&rt, "Filme neu"), (&ps, "1"), (&p, "999")])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        html.contains("Bitte einen Anbieter aus der Liste wählen"),
        "{html}"
    );
    assert!(html.contains(r#"value="Filme neu""#), "{html}");
    assert!(html.contains(&format!("data-row=\"{row}\" open")), "{html}");
    let (status, ..) = ctx
        .post(&[("row", &r), (&rt, "Filme"), (&ps, "1"), (&p, "x")])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let rows = ctx.rows(folder).await;
    assert_eq!(
        (rows[0].1.as_str(), &rows[0].3["providers"]),
        ("Filme", &json!([8]))
    );
    // Delivered as a catalog of the row; "all providers" clears it.
    ctx.post_ok(&[("row", &r), (&rt, "Filme"), (&ps, "1"), (&p, "")])
        .await;
    assert!(ctx.rows(folder).await[0].3.get("providers").is_none());
    let audit = ctx.audit().await;
    assert!(
        audit
            .iter()
            .filter(|(a, _)| a == "central_collection.row_update")
            .count()
            >= 2,
        "{audit:?}"
    );
    ctx.done().await;
}

/// One save with a folder and two of its rows: all three are written; a
/// save whose second row is invalid writes nothing at all.
#[tokio::test]
async fn one_save_writes_folder_and_rows_or_nothing() {
    let Some(ctx) = setup("kc_save_all_or_nothing").await else {
        return;
    };
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Netflix", "movie").await;
    let first = ctx.first_row(folder).await;
    let second = ctx.add_row(folder, "Bestbewertet", "movie").await;
    let f = folder.to_string();
    let tn = tile_names(folder);
    let (r1, r1t, r1y) = (
        first.to_string(),
        format!("rtitle:{first}"),
        format!("fyfrom:{first}"),
    );
    let (r2, r2t, r2y) = (
        second.to_string(),
        format!("rtitle:{second}"),
        format!("fyfrom:{second}"),
    );
    let fields = |second_year: &'static str| {
        let mut fields = tile_fields(&f, &tn, ["Netflix", "", "", "LANDSCAPE", "#E50914"]);
        fields.extend([
            ("row", r1.as_str()),
            (r1t.as_str(), "Filme"),
            (r1y.as_str(), "2000"),
            ("row", r2.as_str()),
            (r2t.as_str(), "Top"),
            (r2y.as_str(), second_year),
        ]);
        fields
    };
    // The second row's year is invalid: refused, nothing written.
    let (status, html, _) = ctx.post(&fields("1800")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("1900 und 2100"), "{html}");
    assert_eq!(
        ctx.tile(folder).await,
        ("Netflix".into(), None, "POSTER".into(), None)
    );
    let rows = ctx.rows(folder).await;
    assert_eq!((rows[0].1.as_str(), &rows[0].3), ("Netflix", &json!({})));
    assert_eq!(
        (rows[1].1.as_str(), &rows[1].3),
        ("Bestbewertet", &json!({}))
    );
    let before = ctx.audit().await.len();
    // Valid: folder and both rows at once.
    let location = ctx.post_ok(&fields("1990")).await;
    assert!(location.contains("n=3"), "{location}");
    assert_eq!(
        ctx.tile(folder).await,
        (
            "Netflix".into(),
            None,
            "LANDSCAPE".into(),
            Some("#E50914".into())
        )
    );
    let rows = ctx.rows(folder).await;
    assert_eq!(
        (rows[0].1.as_str(), &rows[0].3["year_from"]),
        ("Filme", &json!(2000))
    );
    assert_eq!(
        (rows[1].1.as_str(), &rows[1].3["year_from"]),
        ("Top", &json!(1990))
    );
    assert_eq!(ctx.audit().await.len(), before + 3);
    ctx.done().await;
}

/// The server's country decides the region of the provider logos and of a
/// row's provider: with `AT`, TMDB is asked with `watch_region=AT` (the
/// requests are checked, the lists are cached per region).
#[tokio::test]
async fn country_at_is_the_region_of_logos_and_providers() {
    let Some(ctx) = setup("kc_country_at").await else {
        return;
    };
    let set_country = |country: Option<&'static str>| {
        let pool = ctx.pool.clone();
        async move {
            sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = 'country'")
                .execute(&pool)
                .await
                .unwrap();
            if let Some(country) = country {
                sqlx::query(
                    "INSERT INTO tivio.tivio_settings (name, value) VALUES ('country', $1)",
                )
                .bind(json!(country))
                .execute(&pool)
                .await
                .unwrap();
            }
            tivio::locale::forget();
            tivio::tmdb_discover::expire_list_caches();
        }
    };
    for kind in ["movie", "tv"] {
        Mock::given(method("GET"))
            .and(path(format!("/3/watch/providers/{kind}")))
            .and(query_param("watch_region", "AT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
                {"provider_id": 1899, "provider_name": "Flimmit", "display_priority": 1,
                 "logo_path": "/flimmit.jpg"}
            ]})))
            .mount(&ctx._tmdb)
            .await;
    }
    set_country(Some("AT")).await;
    let id = ctx.add_collection("Streamingdienste").await;
    let folder = ctx.add_folder(id, "Flimmit", "movie").await;
    let row = ctx.first_row(folder).await;
    let html = ctx.page().await;
    assert!(
        html.contains(&format!(
            r#"name="flogo:{folder}" value="https://image.tmdb.org/t/p/original/flimmit.jpg""#
        )),
        "{html}"
    );
    assert!(
        html.contains(r#"<option value="1899">Flimmit</option>"#),
        "{html}"
    );
    assert!(!html.contains("/netflix.jpg"), "{html}");
    let (r, rt, ps, p) = (
        row.to_string(),
        format!("rtitle:{row}"),
        format!("fprovs:{row}"),
        format!("fprov:{row}"),
    );
    ctx.post_ok(&[("row", &r), (&rt, "Filme"), (&ps, "1"), (&p, "1899")])
        .await;
    let location = ctx.post_ok(&[("step", &format!("preview:{row}"))]).await;
    ctx.page_at(&location).await;
    let asked = ctx._tmdb.received_requests().await.unwrap();
    let query_of = |path: &str| -> Vec<String> {
        asked
            .iter()
            .filter(|q| q.url.path() == path)
            .map(|q| q.url.query().unwrap_or_default().to_owned())
            .collect()
    };
    for kind in ["movie", "tv"] {
        let queries = query_of(&format!("/3/watch/providers/{kind}"));
        assert!(
            queries.iter().any(|q| q.contains("watch_region=AT")),
            "{kind}: {queries:?}"
        );
    }
    let discover = query_of("/3/discover/movie");
    assert!(
        discover
            .iter()
            .any(|q| q.contains("with_watch_providers=1899") && q.contains("watch_region=AT")),
        "{discover:?}"
    );
    assert!(
        !discover.iter().any(|q| q.contains("watch_region=DE")),
        "{discover:?}"
    );
    set_country(None).await;
    ctx.done().await;
}
