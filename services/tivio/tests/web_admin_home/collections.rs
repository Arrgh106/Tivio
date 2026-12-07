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
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PAGE: &str = "/manage/verwaltung/startseite/sammlungen";

/// TMDB with the genre list, the keyword search "christmas", the title
/// search "matrix" and the external ids of its two results.
async fn tmdb_server() -> MockServer {
    let server = MockServer::start().await;
    for kind in ["movie", "tv"] {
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
    // The discover query behind a folder's preview.
    Mock::given(method("GET"))
        .and(path("/3/discover/movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [
            {"id": 880103, "title": "Kevin allein zu Haus", "release_date": "1990-11-16"}
        ]})))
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

    /// The folder row: (rule, include, exclude).
    async fn folder(&self, id: Uuid) -> (Value, Vec<String>, Vec<String>) {
        sqlx::query_as(
            "SELECT rule, include, exclude FROM tivio.central_collection_folders WHERE id = $1",
        )
        .bind(id)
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
    let folder_text = folder.to_string();
    let (ft, fy1, fy2, fs, fg, fgs) = (
        format!("ftitle:{folder}"),
        format!("fyfrom:{folder}"),
        format!("fyto:{folder}"),
        format!("fsort:{folder}"),
        format!("fgenre:{folder}"),
        format!("fgenres:{folder}"),
    );
    fields.extend([
        ("folder", folder_text.as_str()),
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
    let search = format!("search:kw:{folder}");
    let q = format!("q:kw:{folder}");
    let location = ctx.post_ok(&[("step", &search), (&q, "christmas")]).await;
    assert!(location.contains("suche="), "{location}");
    assert!(
        location.contains(&format!("#folder-{folder}")),
        "{location}"
    );
    let html = ctx.page_at(&location).await;
    assert!(html.contains("christmas tree"), "{html}");

    // Choose it: stored as a number, with its name for the page.
    let add = format!("add:kw:{folder}:207317");
    let label = format!("lbl:kw:{folder}:207317");
    let location = ctx.post_ok(&[("step", &add), (&label, "christmas")]).await;
    assert!(
        location.contains(&format!("#folder-{folder}")),
        "{location}"
    );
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
    let remove = format!("rm:kw:{folder}:207317");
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
        actions.contains(&"central_collection.folder_update".to_owned()),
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
    let search = format!("search:in:{folder}");
    let q = format!("q:in:{folder}");
    let location = ctx.post_ok(&[("step", &search), (&q, "matrix")]).await;
    let html = ctx.page_at(&location).await;
    assert!(html.contains("Matrix Reloaded"), "{html}");
    // The results carry the Stremio id the title is stored under.
    assert!(html.contains("tt0234215"), "{html}");

    let add = format!("add:in:{folder}:tt0133093");
    let label = format!("lbl:in:{folder}:tt0133093");
    ctx.post_ok(&[("step", &add), (&label, "Matrix (1999)")])
        .await;
    let add = format!("add:in:{folder}:tmdb:880102");
    ctx.post_ok(&[("step", &add)]).await;
    let (rule, include, exclude) = ctx.folder(folder).await;
    assert_eq!(include, ["tt0133093", "tmdb:880102"]);
    assert!(exclude.is_empty());
    assert_eq!(rule["labels"]["tt0133093"], "Matrix (1999)");
    let html = ctx.page().await;
    assert!(html.contains("Matrix (1999)"), "{html}");

    // Excluding a listed title takes it out of the other list.
    let add = format!("add:ex:{folder}:tt0133093");
    ctx.post_ok(&[("step", &add)]).await;
    let (_, include, exclude) = ctx.folder(folder).await;
    assert_eq!(include, ["tmdb:880102"]);
    assert_eq!(exclude, ["tt0133093"]);

    // Something that is no Stremio id is refused.
    let add = format!("add:ex:{folder}:../x");
    let (status, body, _) = ctx.post(&[("step", &add)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let remove = format!("rm:ex:{folder}:tt0133093");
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
    let many: Vec<String> = (1..=100).map(|n| format!("tmdb:{n}")).collect();
    sqlx::query("UPDATE tivio.central_collection_folders SET include = $2 WHERE id = $1")
        .bind(folder)
        .bind(&many)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let add = format!("add:in:{folder}:tmdb:101");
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
    let folder_text = folder.to_string();
    let (ft, fy1, fy2, fg, fgs) = (
        format!("ftitle:{folder}"),
        format!("fyfrom:{folder}"),
        format!("fyto:{folder}"),
        format!("fgenre:{folder}"),
        format!("fgenres:{folder}"),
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
                ("folder", &folder_text),
                (&ft, "Filme"),
                (&fy1, "2020"),
                (&fy2, "1999"),
            ],
            "2020",
        ),
        (
            vec![("folder", &folder_text), (&ft, "Filme"), (&fy1, "1800")],
            "1800",
        ),
        (
            vec![
                ("folder", &folder_text),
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
    let location = ctx.post_ok(&[("step", &format!("preview:{folder}"))]).await;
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
    assert_eq!(html.matches("<details").count(), 3, "{html}");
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
