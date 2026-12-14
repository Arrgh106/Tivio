//! Super-admin pages under `/manage/verwaltung` and the public invitation
//! page `/manage/einladung`.

mod common;

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::{self, AccessCredential, Actor, NewSource, ProfileRef, SourceType};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{
    any, body_json, body_partial_json, header as header_is, method, path, query_param,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PUBLIC_URL: &str = "https://tivio.example";

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
}

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn peer() -> SocketAddr {
    "203.0.113.7:50000".parse().unwrap()
}

/// A signed-in browser: session cookie plus its CSRF token.
struct Browser {
    cookie: String,
    csrf: String,
}

fn browser(user: UserId) -> Browser {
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

fn form(fields: &[(&str, &str)]) -> String {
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

    fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
        let mut all = vec![("csrf", self.csrf.as_str())];
        all.extend_from_slice(fields);
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form(&all)))
            .unwrap()
    }
}

/// An anonymous form post (the invitation page has no session).
fn anonymous_post(uri: &str, origin: Option<&str>, fields: &[(&str, &str)]) -> Request<Body> {
    let mut builder =
        Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    let mut request = builder.body(Body::from(form(fields))).unwrap();
    request.extensions_mut().insert(ConnectInfo(peer()));
    request
}

fn anonymous_get(uri: &str) -> Request<Body> {
    let mut request = Request::get(uri).body(Body::empty()).unwrap();
    request.extensions_mut().insert(ConnectInfo(peer()));
    request
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    (status, body_text(response).await)
}

async fn setup(test: &str) -> Option<(String, MockServer, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    common::only_tivio_off(&db_url).await;
    let gotrue = MockServer::start().await;
    let state = common::state(&db_url, &gotrue.uri()).await;
    Some((db_url, gotrue, state))
}

/// Root in these tests: a Root session and where the audit log stood when it
/// started. Root has no account id, so its audit rows cannot be told apart by
/// actor: the tests that act as Root run one at a time ([`ROOT_LOCK`]), and
/// the Root rows after `since` are the test's own. (Other test binaries run
/// before or after this one, never alongside.)
struct RootAdmin {
    browser: Browser,
    since: i64,
    _turn: tokio::sync::MutexGuard<'static, ()>,
}

static ROOT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn root_admin(pool: &PgPool) -> RootAdmin {
    let turn = ROOT_LOCK.lock().await;
    let since: i64 = sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM tivio.audit_log")
        .fetch_one(pool)
        .await
        .unwrap();
    let root = common::root_browser(pool).await;
    RootAdmin {
        browser: Browser {
            cookie: root.cookie,
            csrf: root.csrf,
        },
        since,
        _turn: turn,
    }
}

impl RootAdmin {
    fn browser(&self) -> &Browser {
        &self.browser
    }

    /// Root's audit rows since the test started: action, target, details.
    async fn audit(&self, pool: &PgPool) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, target, details FROM tivio.audit_log
              WHERE actor_kind = 'root' AND actor_user_id IS NULL AND id > $1
              ORDER BY id",
        )
        .bind(self.since)
        .fetch_all(pool)
        .await
        .unwrap()
    }
}

async fn audit_rows(pool: &PgPool, actor: UserId) -> Vec<(String, String, Value)> {
    sqlx::query_as(
        "SELECT action, target, details FROM tivio.audit_log
          WHERE actor_user_id = $1 ORDER BY id",
    )
    .bind(actor)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn invite_link(token: &str) -> String {
    format!("{PUBLIC_URL}/manage/einladung?token={token}")
}

// ---------------------------------------------------------------------------
// Access
// ---------------------------------------------------------------------------

#[tokio::test]
async fn non_admin_gets_404_on_admin_routes() {
    let Some((db_url, gotrue, state)) = setup("non_admin_gets_404_on_admin_routes").await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&gotrue)
        .await;
    let (user, _) = common::create_user(&db_url).await;
    let (other, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    let gets = [
        "/manage/verwaltung".to_owned(),
        "/manage/verwaltung/konten".to_owned(),
        "/manage/verwaltung/quellen".to_owned(),
        "/manage/verwaltung/protokoll".to_owned(),
        "/manage/verwaltung/protokoll?seite=2".to_owned(),
        format!("/manage/konten/{other}"),
        format!("/manage/konten/{other}/profile"),
    ];
    for uri in &gets {
        let (status, _) = send(&app, b.get(uri)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri}");
    }
    let posts = [
        "/manage/verwaltung/konten".to_owned(),
        format!("/manage/verwaltung/konten/{other}/reset-link"),
        format!("/manage/verwaltung/konten/{other}/sperren"),
        format!("/manage/verwaltung/konten/{other}/entsperren"),
        format!("/manage/verwaltung/konten/{other}/loeschen"),
        format!("/manage/konten/{other}/profile"),
        format!("/manage/konten/{other}/profile/1"),
        format!("/manage/konten/{other}/profile/2/loeschen"),
        format!("/manage/konten/{other}/profile/1/pin-zuruecksetzen"),
        format!("/manage/verwaltung/admins/{other}"),
        format!("/manage/verwaltung/admins/{other}/entziehen"),
        format!("/manage/verwaltung/admins/{user}"),
    ];
    // The admin flag is gone (migration 19): granting rights is no route
    // any more, and no account can hold them.
    for uri in &posts {
        let (status, _) = send(
            &app,
            b.post(uri, &[("email", "x@tivio.test"), ("display_name", "X")]),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "POST {uri}");
    }
    assert!(audit_rows(&state.db, user).await.is_empty());

    // The admin navigation is not shown either.
    let (_, html) = send(&app, b.get("/manage")).await;
    assert!(!html.contains("/manage/verwaltung"), "{html}");

    // Positive control: Root gets the pages (without touching GoTrue).
    let admin = root_admin(&state.db).await;
    let a = admin.browser();
    for uri in &gets {
        let (status, _) = send(&app, a.get(uri)).await;
        assert_eq!(status, StatusCode::OK, "Root GET {uri}");
    }
    // Unknown or malformed account ids are 404 for Root as well.
    for uri in [
        format!("/manage/verwaltung/konten/{}/sperren", uuid::Uuid::new_v4()),
        "/manage/verwaltung/konten/kaputt/sperren".to_owned(),
        format!("/manage/konten/{}/profile", uuid::Uuid::new_v4()),
    ] {
        let (status, _) = send(&app, a.post(&uri, &[])).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "Root POST {uri}");
    }
    // Without any session: the login page, as everywhere.
    let response = app
        .clone()
        .oneshot(
            Request::get("/manage/verwaltung")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
}

// ---------------------------------------------------------------------------
// Creating accounts and links
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_account_returns_invite_link_once() {
    let Some((db_url, gotrue, state)) = setup("create_account_returns_invite_link_once").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    // GoTrue is mocked: the account it "creates" must exist in auth.users.
    let (created, email) = common::create_user(&db_url).await;
    let token = "geheimer-token-0815";
    Mock::given(method("POST"))
        .and(path("/admin/users"))
        .and(header_is("authorization", "Bearer service-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": created })))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/admin/generate_link"))
        .and(body_json(json!({ "type": "recovery", "email": email })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "hashed_token": token })))
        .expect(2)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let a = admin.browser();

    let response = app
        .clone()
        .oneshot(a.post(
            "/manage/verwaltung/konten",
            &[
                ("email", &format!(" {email} ")),
                ("display_name", " Oma Inge "),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let html = body_text(response).await;
    assert!(html.contains(&invite_link(token)), "{html}");
    assert!(html.contains("data-copy"), "{html}");
    assert!(html.contains("Oma Inge"), "{html}");

    // GoTrue got the trimmed address, a confirmed e-mail and a random password.
    let requests = gotrue.received_requests().await.unwrap();
    let create: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(create["email"], email.as_str());
    assert_eq!(create["email_confirm"], true);

    let meta: (Option<String>, Option<UserId>) = sqlx::query_as(
        "SELECT display_name, created_by FROM tivio.accounts_meta WHERE user_id = $1",
    )
    .bind(created)
    .fetch_one(&state.db)
    .await
    .unwrap();
    // Root is no account: `created_by` stays empty.
    assert_eq!(meta, (Some("Oma Inge".to_owned()), None));

    // Neither the list nor the audit log keeps the token.
    let (status, list) = send(&app, a.get("/manage/verwaltung/konten")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.contains("Oma Inge"), "{list}");
    assert!(list.contains(&email), "{list}");
    assert!(
        list.contains(&format!("/manage/konten/{created}/profile")),
        "{list}"
    );
    assert!(!list.contains(token), "{list}");
    let rows = admin.audit(&state.db).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "account.create");
    assert_eq!(rows[0].1, format!("account:{created}"));
    assert!(!rows[0].2.to_string().contains(token), "{rows:?}");
    let (_, log) = send(&app, a.get("/manage/verwaltung/protokoll")).await;
    assert!(log.contains("account.create"), "{log}");
    assert!(!log.contains(token), "{log}");

    // A reset link for an existing account: same format, shown once, audited.
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("/manage/verwaltung/konten/{created}/reset-link"),
            &[],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let html = body_text(response).await;
    assert!(html.contains(&invite_link(token)), "{html}");
    let rows = admin.audit(&state.db).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1].0, "account.reset_link");
    assert!(!rows[1].2.to_string().contains(token), "{rows:?}");
}

#[tokio::test]
async fn create_account_validates_and_compensates() {
    let Some((_db_url, gotrue, state)) = setup("create_account_validates_and_compensates").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    // An id that is not in auth.users: the accounts_meta insert fails.
    let ghost = uuid::Uuid::new_v4();
    Mock::given(method("POST"))
        .and(path("/admin/users"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": ghost })))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/admin/users/{ghost}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/admin/generate_link"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "hashed_token": "nie" })))
        .expect(0)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let a = admin.browser();

    // Invalid input never reaches GoTrue.
    for (email, name) in [
        ("keine-adresse", "Name"),
        ("a@b.de", "   "),
        ("a b@c.de", "Name"),
    ] {
        let (status, html) = send(
            &app,
            a.post(
                "/manage/verwaltung/konten",
                &[("email", email), ("display_name", name)],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{email}/{name}");
        assert!(html.contains("role=\"alert\""), "{html}");
    }

    let (status, html) = send(
        &app,
        a.post(
            "/manage/verwaltung/konten",
            &[("email", "geist@tivio.test"), ("display_name", "Geist")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!html.contains("/manage/einladung"), "{html}");
    assert!(admin.audit(&state.db).await.is_empty());
}

#[tokio::test]
async fn create_account_existing_email_is_refused() {
    let Some((_db_url, gotrue, state)) = setup("create_account_existing_email_is_refused").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    Mock::given(method("POST"))
        .and(path("/admin/users"))
        .respond_with(
            ResponseTemplate::new(422).set_body_json(json!({ "msg": "already registered" })),
        )
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let (status, html) = send(
        &app,
        admin.browser().post(
            "/manage/verwaltung/konten",
            &[("email", "doppelt@tivio.test"), ("display_name", "Doppelt")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        html.contains("Für diese E-Mail-Adresse gibt es bereits ein Konto"),
        "{html}"
    );
}

// ---------------------------------------------------------------------------
// Banning
// ---------------------------------------------------------------------------

fn fixture(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/plex/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// A Plex server that knows "The Matrix" (tt0133093) for `token`.
async fn plex_server(token: &str) -> MockServer {
    let server = MockServer::start().await;
    let api = |p: &str| {
        Mock::given(method("GET"))
            .and(path(p.to_owned()))
            .and(header_is("x-plex-token", token))
    };
    let ok = |v: Value| ResponseTemplate::new(200).set_body_json(v);
    api("/library/sections")
        .respond_with(ok(fixture("sections.json")))
        .mount(&server)
        .await;
    api("/library/sections/1/all")
        .and(query_param("includeGuids", "1"))
        .respond_with(ok(fixture("movies_section.json")))
        .mount(&server)
        .await;
    api("/library/sections/2/all")
        .and(query_param("includeGuids", "1"))
        .respond_with(ok(fixture("shows_section.json")))
        .mount(&server)
        .await;
    api("/library/metadata/501")
        .respond_with(ok(fixture("movie_detail.json")))
        .mount(&server)
        .await;
    server
}

/// Assigns a Plex source of `owner` to its profile 1 and returns the add-on key.
async fn addon_with_source(state: &tivio::AppState, owner: UserId, plex: &MockServer) -> String {
    let actor = Actor::User(owner);
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        Some(owner),
        NewSource {
            kind: SourceType::Plex,
            name: "Wohnzimmer".to_owned(),
            internal_url: Some(plex.uri()),
            home_url: None,
            public_url: "https://plex.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let credential = AccessCredential::Plex {
        token: "TOK-BAN".to_owned(),
    };
    let access = db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        source.id,
        "Profil 1",
        &credential,
    )
    .await
    .unwrap();
    db::grant_access(&state.db, &actor, access, owner)
        .await
        .unwrap();
    db::assign_profile(
        &state.db,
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
    let url: String = sqlx::query_scalar(
        "SELECT url FROM public.addons
          WHERE user_id = $1 AND profile_id = 1 AND managed_by = 'tivio'",
    )
    .bind(owner)
    .fetch_one(&state.db)
    .await
    .unwrap();
    url.strip_prefix(&format!("{PUBLIC_URL}/addon/"))
        .and_then(|rest| rest.strip_suffix("/manifest.json"))
        .unwrap()
        .to_owned()
}

async fn stream_count(app: &Router, key: &str) -> usize {
    let (status, body) = send(
        app,
        Request::get(format!("/addon/{key}/stream/movie/tt0133093.json"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    body["streams"].as_array().unwrap().len()
}

#[tokio::test]
async fn ban_makes_addon_return_empty() {
    let Some((db_url, gotrue, state)) = setup("ban_makes_addon_return_empty").await else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    Mock::given(method("PUT"))
        .and(path(format!("/admin/users/{user}")))
        .and(body_json(json!({ "ban_duration": "876000h" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": user })))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/admin/users/{user}")))
        .and(body_json(json!({ "ban_duration": "none" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": user })))
        .expect(1)
        .mount(&gotrue)
        .await;
    let plex = plex_server("TOK-BAN").await;
    let key = addon_with_source(&state, user, &plex).await;
    let app = app(state.clone());
    let a = admin.browser();
    let u = browser(user);
    assert_eq!(stream_count(&app, &key).await, 2);
    let (status, _) = send(&app, u.get("/manage")).await;
    assert_eq!(status, StatusCode::OK);

    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/konten/{user}/sperren"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/verwaltung/konten");

    // Add-on empty, the account's session ends at its next request.
    assert_eq!(stream_count(&app, &key).await, 0);
    let response = app.clone().oneshot(u.get("/manage")).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    let (_, list) = send(&app, a.get("/manage/verwaltung/konten")).await;
    assert!(list.contains("Gesperrt"), "{list}");

    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/konten/{user}/entsperren"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(stream_count(&app, &key).await, 2);

    let actions: Vec<String> = admin
        .audit(&state.db)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(actions, ["account.ban", "account.unban"]);
}

#[tokio::test]
async fn ban_fails_cleanly_when_gotrue_refuses() {
    let Some((db_url, gotrue, state)) = setup("ban_fails_cleanly_when_gotrue_refuses").await else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let a = admin.browser();
    let (status, html) = send(
        &app,
        a.post(&format!("/manage/verwaltung/konten/{user}/sperren"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(html.contains("role=\"alert\""), "{html}");
    let disabled: Option<bool> = sqlx::query_scalar(
        "SELECT disabled_at IS NOT NULL FROM tivio.accounts_meta WHERE user_id = $1",
    )
    .bind(user)
    .fetch_optional(&state.db)
    .await
    .unwrap();
    assert_ne!(disabled, Some(true));
    assert!(admin.audit(&state.db).await.is_empty());

    // Root is no account: there is no id to ban it by, an unknown id is
    // `404` before GoTrue is asked.
    let (status, _) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/konten/{}/sperren", uuid::Uuid::nil()),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// All sources, audit log
// ---------------------------------------------------------------------------

#[tokio::test]
async fn all_sources_without_addresses_or_secrets() {
    let Some((db_url, _gotrue, state)) = setup("all_sources_without_addresses_or_secrets").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let (owner, owner_email) = common::create_user(&db_url).await;
    let actor = Actor::User(owner);
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        Some(owner),
        NewSource {
            kind: SourceType::Xtream,
            name: "Anbieter <TV>".to_owned(),
            internal_url: Some("http://10.1.2.3:8080".to_owned()),
            home_url: None,
            public_url: "https://xtream.geheim.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    // Xtream logins live in the accesses (never shown here either).
    db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        source.id,
        "Wohnzimmer",
        &AccessCredential::Xtream {
            username: "xt-nutzer-geheim".to_owned(),
            password: "xt-passwort-geheim".to_owned(),
        },
    )
    .await
    .unwrap();
    let app = app(state.clone());
    let (status, html) = send(&app, admin.browser().get("/manage/verwaltung/quellen")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(&format!("data-source=\"{}\"", source.id)),
        "{html}"
    );
    assert!(html.contains("Anbieter &#60;TV&#62;") || html.contains("Anbieter &lt;TV&gt;"));
    assert!(html.contains("Xtream"), "{html}");
    assert!(html.contains(&owner_email), "{html}");
    for hidden in [
        "10.1.2.3",
        "xtream.geheim.example",
        "xt-nutzer-geheim",
        "xt-passwort-geheim",
    ] {
        assert!(!html.contains(hidden), "{hidden}: {html}");
    }
}

#[tokio::test]
async fn audit_log_is_paged_and_escaped() {
    let Some((_db_url, _gotrue, state)) = setup("audit_log_is_paged_and_escaped").await else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let me = Actor::Root;
    db::audit(
        &state.db,
        &me,
        "test.escape",
        "ziel:<b>",
        json!({ "name": "<script>alert(1)</script>" }),
    )
    .await
    .unwrap();
    let app = app(state.clone());
    let a = admin.browser();
    let (status, html) = send(&app, a.get("/manage/verwaltung/protokoll")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("test.escape"), "{html}");
    assert!(!html.contains("<script>alert(1)</script>"), "{html}");
    assert!(!html.contains("ziel:<b>"), "{html}");

    // Newest first: an entry written later comes before.
    db::audit(&state.db, &me, "test.later", "", json!({}))
        .await
        .unwrap();
    let (_, html) = send(&app, a.get("/manage/verwaltung/protokoll")).await;
    let later = html.find("test.later").unwrap();
    let earlier = html.find("test.escape").unwrap();
    assert!(later < earlier);

    // Pages beyond the end are empty but fine; nonsense falls back to page 1.
    let (status, html) = send(&app, a.get("/manage/verwaltung/protokoll?seite=999999")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("test.later"), "{html}");
    let (status, html) = send(&app, a.get("/manage/verwaltung/protokoll?seite=abc")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("test.later"), "{html}");
}

// ---------------------------------------------------------------------------
// Deleting an owner of granted sources
// ---------------------------------------------------------------------------

/// Answers GoTrue's account deletion like the real one: the `auth.users` row
/// goes, and the foreign keys cascade into the tivio tables.
struct DeleteAuthUser {
    db_url: String,
    user: UserId,
}

impl wiremock::Respond for DeleteAuthUser {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        let (db_url, user) = (self.db_url.clone(), self.user);
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let admin = common::admin_pool(&db_url).await;
                    sqlx::query("DELETE FROM auth.users WHERE id = $1")
                        .bind(user)
                        .execute(&admin)
                        .await
                        .unwrap();
                    admin.close().await;
                });
        })
        .join()
        .unwrap();
        ResponseTemplate::new(200).set_body_json(json!({}))
    }
}

async fn managed_addon(pool: &PgPool, user: UserId) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.addons
                  WHERE user_id = $1 AND managed_by = 'tivio'),
                (SELECT count(*) FROM tivio.profile_addon_keys WHERE user_id = $1)",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn delete_owner_removes_recipients_addon_rows() {
    let Some((db_url, gotrue, state)) = setup("delete_owner_removes_recipients_addon_rows").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (recipient, _) = common::create_user(&db_url).await;
    let plex = plex_server("TOK-OFFER").await;
    let owner_actor = Actor::User(owner);
    let recipient_actor = Actor::User(recipient);
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &owner_actor,
        Some(owner),
        NewSource {
            kind: SourceType::Plex,
            name: "Geteilt".to_owned(),
            internal_url: Some(plex.uri()),
            home_url: None,
            public_url: "https://plex.example".to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap();
    let credential = AccessCredential::Plex {
        token: "TOK-OFFER".to_owned(),
    };
    let access = db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &owner_actor,
        source.id,
        "gast",
        &credential,
    )
    .await
    .unwrap();
    let admin_actor = Actor::Root;
    db::submit_source(&state.db, PUBLIC_URL, &owner_actor, source.id)
        .await
        .unwrap();
    db::accept_source(&state.db, PUBLIC_URL, &admin_actor, source.id)
        .await
        .unwrap();
    db::grant_access(&state.db, &admin_actor, access, recipient)
        .await
        .unwrap();
    for index in [1, 2] {
        db::assign_profile(
            &state.db,
            PUBLIC_URL,
            &recipient_actor,
            ProfileRef {
                user_id: recipient,
                profile_index: index,
            },
            access,
        )
        .await
        .unwrap();
    }
    assert_eq!(managed_addon(&state.db, recipient).await, (2, 2));

    Mock::given(method("DELETE"))
        .and(path(format!("/admin/users/{owner}")))
        .respond_with(DeleteAuthUser {
            db_url: db_url.clone(),
            user: owner,
        })
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let response = app
        .clone()
        .oneshot(
            admin
                .browser()
                .post(&format!("/manage/verwaltung/konten/{owner}/loeschen"), &[]),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // The cascade took the assignments; the recipient's managed rows and
    // keys followed.
    assert_eq!(managed_addon(&state.db, recipient).await, (0, 0));
    let actions: Vec<String> = admin
        .audit(&state.db)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(actions, ["account.delete"]);
}

// ---------------------------------------------------------------------------
// Invitation page
// ---------------------------------------------------------------------------

const PASSWORD: &str = "ein-gutes-passwort";
const INVALID: &str = "Dieser Link ist ungültig oder abgelaufen.";

fn invite_post(
    cookie: Option<&str>,
    origin: Option<&str>,
    ip: SocketAddr,
    fields: &[(&str, &str)],
) -> Request<Body> {
    let mut request = anonymous_post("/manage/einladung", origin, fields);
    if let Some(cookie) = cookie {
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().unwrap());
    }
    request.extensions_mut().insert(ConnectInfo(ip));
    request
}

fn passwords() -> [(&'static str, &'static str); 2] {
    [("password", PASSWORD), ("password_confirm", PASSWORD)]
}

fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

fn clears_invite_cookie(cookies: &[String]) -> bool {
    cookies
        .iter()
        .any(|c| c.starts_with("tivio_invite=;") && c.contains("Max-Age=0"))
}

/// Follows an invitation link: the token goes into the cookie; returns the
/// `name=value` pair to send back.
async fn open_link(app: &Router, token: &str) -> String {
    let response = app
        .clone()
        .oneshot(anonymous_get(&format!("/manage/einladung?token={token}")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/einladung");
    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    cookies[0].split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn invite_with_bad_token_friendly_error() {
    let Some((_db_url, gotrue, state)) = setup("invite_with_bad_token_friendly_error").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/verify"))
        .and(body_json(
            json!({ "type": "recovery", "token_hash": "abc-token" }),
        ))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({ "error": "Token has expired or is invalid" })),
        )
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("PUT"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());

    // The link: token into a sealed, narrow cookie, then the bare path.
    let response = app
        .clone()
        .oneshot(anonymous_get("/manage/einladung?token=abc-token"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/einladung");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let set = set_cookies(&response).remove(0);
    assert!(set.starts_with("tivio_invite="), "{set}");
    assert!(!set.contains("abc-token"), "{set}");
    for flag in [
        "Max-Age=900",
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/manage/einladung",
    ] {
        assert!(set.contains(flag), "{flag}: {set}");
    }
    let cookie = set.split(';').next().unwrap().to_owned();

    // The form, without the token anywhere in the page.
    let mut request = anonymous_get("/manage/einladung");
    request
        .headers_mut()
        .insert(header::COOKIE, cookie.parse().unwrap());
    let (status, html) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("name=\"password_confirm\""), "{html}");
    assert!(!html.contains("abc-token"), "{html}");
    assert!(!html.contains("name=\"token\""), "{html}");

    // Without (or with a forged) cookie: the friendly message right away.
    for bad in [None, Some("tivio_invite=gefaelscht")] {
        let mut request = anonymous_get("/manage/einladung");
        if let Some(bad) = bad {
            request
                .headers_mut()
                .insert(header::COOKIE, bad.parse().unwrap());
        }
        let (status, html) = send(&app, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(html.contains(INVALID), "{html}");
    }

    // Passwords are checked before GoTrue is asked.
    for (password, confirm) in [("kurz", "kurz"), (PASSWORD, "anders-als-oben")] {
        let (status, html) = send(
            &app,
            invite_post(
                Some(&cookie),
                Some(PUBLIC_URL),
                peer(),
                &[("password", password), ("password_confirm", confirm)],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{password}");
        assert!(html.contains("role=\"alert\""), "{html}");
    }

    // A foreign page cannot post the form.
    let (status, _) = send(
        &app,
        invite_post(
            Some(&cookie),
            Some("https://evil.example"),
            peer(),
            &passwords(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The token is only taken from the cookie, not from the URL or a field.
    let mut request = invite_post(
        None,
        Some(PUBLIC_URL),
        peer(),
        &[
            ("token", "abc-token"),
            ("password", PASSWORD),
            ("password_confirm", PASSWORD),
        ],
    );
    *request.uri_mut() = "/manage/einladung?token=abc-token".parse().unwrap();
    let (status, html) = send(&app, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains(INVALID), "{html}");

    // Expired or invalid token: friendly, no session, cookie dropped.
    let response = app
        .clone()
        .oneshot(invite_post(
            Some(&cookie),
            Some(PUBLIC_URL),
            peer(),
            &passwords(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let cookies = set_cookies(&response);
    assert!(
        cookies.iter().all(|c| !c.starts_with("tivio_session=")),
        "{cookies:?}"
    );
    assert!(clears_invite_cookie(&cookies), "{cookies:?}");
    let html = body_text(response).await;
    assert!(html.contains(INVALID), "{html}");
}

#[tokio::test]
async fn invite_rate_limit_is_per_token() {
    let Some((_db_url, gotrue, state)) = setup("invite_rate_limit_is_per_token").await else {
        return;
    };
    // Every token is refused; 20 guesses on X plus one on Y reach GoTrue.
    Mock::given(method("POST"))
        .and(path("/verify"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "error": "invalid" })))
        .expect(21)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let ip = |n: u8| -> SocketAddr { format!("198.51.100.{n}:40000").parse().unwrap() };
    let x = open_link(&app, "token-x").await;
    let y = open_link(&app, "token-y").await;

    // Token X: 5 failures from each of four clients (the per-client limit).
    for client in 1..=4 {
        for attempt in 1..=5 {
            let (status, _) = send(
                &app,
                invite_post(Some(&x), Some(PUBLIC_URL), ip(client), &passwords()),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "client {client}, attempt {attempt}"
            );
        }
    }
    // X is now blocked for the first client and, after 20 failures, for
    // every client.
    for client in [1, 5] {
        let (status, _) = send(
            &app,
            invite_post(Some(&x), Some(PUBLIC_URL), ip(client), &passwords()),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "client {client}");
    }
    // Token Y from another client is not affected: it reaches GoTrue.
    let (status, html) = send(
        &app,
        invite_post(Some(&y), Some(PUBLIC_URL), ip(6), &passwords()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains(INVALID), "{html}");
}

#[tokio::test]
async fn invite_sets_password_and_signs_in() {
    let Some((db_url, gotrue, state)) = setup("invite_sets_password_and_signs_in").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let access = common::access_token(user, 3600);
    Mock::given(method("POST"))
        .and(path("/verify"))
        .and(body_json(
            json!({ "type": "recovery", "token_hash": "gut" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": access,
            "refresh_token": "rt",
            "expires_in": 3600,
        })))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("PUT"))
        .and(path("/user"))
        .and(header_is(
            "authorization",
            format!("Bearer {access}").as_str(),
        ))
        .and(body_json(json!({ "password": PASSWORD })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": user })))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());

    let invite = open_link(&app, "gut").await;
    let response = app
        .clone()
        .oneshot(invite_post(
            Some(&invite),
            Some(PUBLIC_URL),
            peer(),
            &passwords(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage");
    let cookies = set_cookies(&response);
    // Signed in, and the invitation cookie is gone.
    assert!(clears_invite_cookie(&cookies), "{cookies:?}");
    let session = cookies
        .iter()
        .find(|c| c.starts_with("tivio_session="))
        .expect("session cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let (status, _) = send(
        &app,
        Request::get("/manage")
            .header(header::COOKIE, &session)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn invite_registers_the_new_session_as_tivio_web() {
    let Some(db_url) = common::db_url("invite_registers_the_new_session_as_tivio_web") else {
        return;
    };
    let gotrue = MockServer::start().await;
    let gateway = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (user, _) = common::create_user(&db_url).await;
    let access = common::access_token(user, 3600);
    Mock::given(method("POST"))
        .and(path("/verify"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": access,
            "refresh_token": "rt",
            "expires_in": 3600,
        })))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("PUT"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": user })))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .and(header_is(
            "authorization",
            format!("Bearer {access}").as_str(),
        ))
        .and(body_partial_json(json!({
            "p_client_name": "Tivio Web",
            "p_client_version": env!("CARGO_PKG_VERSION"),
            "p_platform": "macOS",
            "p_device_name": "Safari",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(1)
        .mount(&gateway)
        .await;
    let app = app(state.clone());

    let invite = open_link(&app, "gut").await;
    let mut request = invite_post(Some(&invite), Some(PUBLIC_URL), peer(), &passwords());
    request.headers_mut().insert(
        header::USER_AGENT,
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15"
            .parse()
            .unwrap(),
    );
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage");
    // A new browser id: set as cookie, used as installation id.
    let id = set_cookies(&response)
        .iter()
        .find_map(|c| {
            Some(
                c.strip_prefix("tivio_device=")?
                    .split(';')
                    .next()?
                    .to_owned(),
            )
        })
        .expect("browser id cookie");
    let sent: Vec<Value> = gateway
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["p_installation_id"], format!("tivio-web-{id}"));
}

// ---------------------------------------------------------------------------
// R40: times in TIVIO_TIMEZONE (tests run with Europe/Berlin)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_times_are_shown_in_the_configured_zone() {
    let Some((db_url, _gotrue, state)) =
        setup("admin_times_are_shown_in_the_configured_zone").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let me = Actor::Root;
    let (account, _) = common::create_user(&db_url).await;
    let superuser = common::admin_pool(&db_url).await;
    // Winter: 23:30 UTC is already the next day in Berlin.
    sqlx::query("UPDATE auth.users SET created_at = '2025-01-04T23:30:00Z' WHERE id = $1")
        .bind(account)
        .execute(&superuser)
        .await
        .unwrap();
    let action = format!("test.zone.{}", uuid::Uuid::new_v4().simple());
    db::audit(&state.db, &me, &action, "", json!({}))
        .await
        .unwrap();
    // Summer: CEST, UTC+2.
    sqlx::query("UPDATE tivio.audit_log SET at = '2025-07-01T10:15:30Z' WHERE action = $1")
        .bind(&action)
        .execute(&superuser)
        .await
        .unwrap();
    superuser.close().await;

    let app = app(state.clone());
    let a = admin.browser();
    let (status, html) = send(&app, a.get("/manage/verwaltung/konten")).await;
    assert_eq!(status, StatusCode::OK);
    let card = &html[html.find(&format!("data-account=\"{account}\"")).unwrap()..];
    assert!(card.contains("05.01.2025"), "{card}");
    let (status, html) = send(&app, a.get("/manage/verwaltung/protokoll")).await;
    assert_eq!(status, StatusCode::OK);
    let row = &html[html.find(&action).map(|i| i.saturating_sub(600)).unwrap()..];
    assert!(row.contains("01.07.2025, 12:15:30"), "{row}");
    assert!(!html.contains("UTC"), "{html}");
}

// ---------------------------------------------------------------------------
// Submissions and the central management of sources (Task 4)
// ---------------------------------------------------------------------------

/// Tests in this file that change how many sources are submitted hold this
/// lock, so the navigation count can be compared with the database.
static SUBMISSIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn user_actor(user_id: UserId) -> Actor {
    Actor::User(user_id)
}

async fn set_display_name(pool: &PgPool, user: UserId, name: &str) {
    sqlx::query(
        "INSERT INTO tivio.accounts_meta (user_id, display_name) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET display_name = excluded.display_name",
    )
    .bind(user)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
}

/// A source of `owner`, created in the database (private, or accepted for
/// an admin).
async fn owned_source(
    state: &tivio::AppState,
    owner: UserId,
    kind: SourceType,
    name: &str,
    url: &str,
) -> uuid::Uuid {
    let actor = db::load_actor(&state.db, owner).await.unwrap().unwrap();
    db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        Some(owner),
        NewSource {
            kind,
            name: name.to_owned(),
            internal_url: None,
            home_url: None,
            public_url: url.to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
    .id
}

/// A source of Root, created in the database (accepted).
async fn root_source(
    state: &tivio::AppState,
    kind: SourceType,
    name: &str,
    url: &str,
) -> uuid::Uuid {
    db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &Actor::Root,
        None,
        NewSource {
            kind,
            name: name.to_owned(),
            internal_url: None,
            home_url: None,
            public_url: url.to_owned(),
            config: json!({}),
            secret: None,
        },
    )
    .await
    .unwrap()
    .id
}

/// An Xtream access of a source of Root.
async fn root_xtream_access(
    state: &tivio::AppState,
    source: uuid::Uuid,
    label: &str,
) -> uuid::Uuid {
    db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &Actor::Root,
        source,
        label,
        &AccessCredential::Xtream {
            username: "xt-user".to_owned(),
            password: "xt-pass".to_owned(),
        },
    )
    .await
    .unwrap()
}

async fn xtream_access(
    state: &tivio::AppState,
    owner: UserId,
    source: uuid::Uuid,
    label: &str,
) -> uuid::Uuid {
    let actor = db::load_actor(&state.db, owner).await.unwrap().unwrap();
    db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        source,
        label,
        &AccessCredential::Xtream {
            username: "xt-user".to_owned(),
            password: "xt-pass".to_owned(),
        },
    )
    .await
    .unwrap()
}

async fn submit(state: &tivio::AppState, owner: UserId, source: uuid::Uuid) {
    db::submit_source(&state.db, PUBLIC_URL, &user_actor(owner), source)
        .await
        .unwrap();
}

async fn accept(state: &tivio::AppState, source: uuid::Uuid) {
    db::accept_source(&state.db, PUBLIC_URL, &Actor::Root, source)
        .await
        .unwrap();
}

async fn source_status(pool: &PgPool, source: uuid::Uuid) -> Option<db::SourceStatus> {
    sqlx::query_scalar("SELECT status FROM tivio.sources WHERE id = $1")
        .bind(source)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn holder(pool: &PgPool, access: uuid::Uuid) -> Option<Option<UserId>> {
    sqlx::query_scalar("SELECT granted_to FROM tivio.source_accesses WHERE id = $1")
        .bind(access)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn submitted_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE status = 'submitted'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Labels of a source's accesses.
async fn access_labels(pool: &PgPool, source: uuid::Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT label FROM tivio.source_accesses WHERE source_id = $1 ORDER BY label",
    )
    .bind(source)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// An Xtream panel that accepts `xt-user`/`xt-pass` only.
async fn xtream_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .and(query_param("username", "xt-user"))
        .and(query_param("password", "xt-pass"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"user_info": {"auth": 1, "username": "xt-user"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user_info": {"auth": 0}})))
        .mount(&server)
        .await;
    server
}

/// The sidebar badge of "Einreichungen" in a page, if any (the Root menu
/// links the page too, without a number).
fn submissions_badge(html: &str) -> Option<i64> {
    let link = html.find(r#"href="/manage/verwaltung/einreichungen" class="side-link"#)?;
    let rest = &html[link..];
    let rest = &rest[..rest.find("</a>").unwrap()];
    let start = rest.find("data-badge=\"")? + "data-badge=\"".len();
    let end = rest[start..].find('"').unwrap();
    Some(rest[start..start + end].parse().unwrap())
}

/// The `<li>` that starts with `marker`.
fn item<'a>(html: &'a str, marker: &str) -> &'a str {
    let start = html
        .find(marker)
        .unwrap_or_else(|| panic!("{marker}: {html}"));
    let rest = &html[start..];
    &rest[..rest.find("</li>").unwrap()]
}

#[tokio::test]
async fn non_admin_gets_404_on_admin_source_routes() {
    let Some((db_url, _gotrue, state)) = setup("non_admin_gets_404_on_admin_source_routes").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let (user, _) = common::create_user(&db_url).await;
    let (owner, _) = common::create_user(&db_url).await;
    let source = owned_source(
        &state,
        owner,
        SourceType::Xtream,
        "IPTV",
        "https://iptv.example",
    )
    .await;
    let access = xtream_access(&state, owner, source, "gast1").await;
    submit(&state, owner, source).await;
    let app = app(state.clone());

    let gets = [
        "/manage/verwaltung/einreichungen".to_owned(),
        format!("/manage/verwaltung/quellen/{source}"),
        format!("/manage/verwaltung/konten/{owner}/quellen"),
        format!("/manage/verwaltung/konten/{owner}/quellen/neu"),
        format!("/manage/verwaltung/konten/{user}/quellen"),
        "/manage/verwaltung/quellen/neu".to_owned(),
    ];
    let posts = [
        "/manage/verwaltung/quellen/neu".to_owned(),
        format!("/manage/verwaltung/quellen/{source}/annehmen"),
        format!("/manage/verwaltung/quellen/{source}/ablehnen"),
        format!("/manage/verwaltung/quellen/{source}"),
        format!("/manage/verwaltung/quellen/{source}/test"),
        format!("/manage/verwaltung/quellen/{source}/zugaenge"),
        format!("/manage/verwaltung/quellen/{source}/zugaenge/{access}"),
        format!("/manage/verwaltung/quellen/{source}/zugaenge/{access}/vergeben"),
        format!("/manage/verwaltung/quellen/{source}/zugaenge/{access}/zuruecknehmen"),
        format!("/manage/verwaltung/quellen/{source}/zugaenge/{access}/loeschen"),
        format!("/manage/verwaltung/quellen/{source}/loeschen"),
        format!("/manage/verwaltung/konten/{owner}/quellen/neu"),
        format!("/manage/verwaltung/konten/{owner}/quellen/{source}/profile/1"),
    ];
    let user_str = user.to_string();
    let access_str = access.to_string();
    let fields = [
        ("kind", "xtream"),
        ("name", "Gekapert"),
        ("public_url", "https://evil.example"),
        ("label", "x"),
        ("username", "xt-user"),
        ("password", "xt-pass"),
        ("account", user_str.as_str()),
        ("access", access_str.as_str()),
    ];
    // Neither another account nor the owner itself gets in.
    for who in [user, owner] {
        let b = browser(who);
        for uri in &gets {
            let (status, _) = send(&app, b.get(uri)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri}");
        }
        for uri in &posts {
            let (status, _) = send(&app, b.post(uri, &fields)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "POST {uri}");
        }
        // No link to the submissions either.
        let (_, html) = send(&app, b.get("/manage/quellen")).await;
        assert!(!html.contains("/manage/verwaltung/einreichungen"), "{html}");
        assert!(audit_rows(&state.db, who).await.is_empty());
    }
    assert_eq!(
        source_status(&state.db, source).await,
        Some(db::SourceStatus::Submitted)
    );
    assert_eq!(holder(&state.db, access).await, Some(None));
    assert_eq!(access_labels(&state.db, source).await, ["gast1"]);
    let name: String = sqlx::query_scalar("SELECT name FROM tivio.sources WHERE id = $1")
        .bind(source)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(name, "IPTV");
    let owned: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE owner_user_id = $1")
            .bind(owner)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(owned, 1);
    // No source of Root came into being either.
    let hijacked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE name = 'Gekapert'")
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(hijacked, 0);
}

#[tokio::test]
async fn submissions_are_accepted_and_rejected_with_the_nav_count() {
    let Some((db_url, _gotrue, state)) =
        setup("submissions_are_accepted_and_rejected_with_the_nav_count").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (recipient, _) = common::create_user(&db_url).await;
    set_display_name(&state.db, owner, "Ben Besitzer").await;
    let iptv = owned_source(
        &state,
        owner,
        SourceType::Xtream,
        "Ben IPTV",
        "https://iptv.example",
    )
    .await;
    let gast1 = xtream_access(&state, owner, iptv, "gast1").await;
    xtream_access(&state, owner, iptv, "gast2").await;
    let plex = owned_source(
        &state,
        owner,
        SourceType::Plex,
        "Ben Plex",
        "https://plex.example",
    )
    .await;
    let before = submitted_count(&state.db).await;
    submit(&state, owner, iptv).await;
    submit(&state, owner, plex).await;
    let app = app(state.clone());
    let a = admin.browser();

    let (status, html) = send(&app, a.get("/manage/verwaltung/einreichungen")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(submissions_badge(&html), Some(before + 2), "nav count");
    let card = item(&html, &format!(r#"data-submission="{iptv}""#));
    assert!(card.contains("Ben IPTV"), "{card}");
    assert!(card.contains("Ben Besitzer"), "{card}");
    assert!(card.contains("Xtream"), "{card}");
    assert!(card.contains(r#"data-accesses="2""#), "{card}");
    assert!(
        card.contains(&format!("/manage/verwaltung/quellen/{iptv}/annehmen")),
        "{card}"
    );
    assert!(
        card.contains(&format!("/manage/verwaltung/quellen/{iptv}/ablehnen")),
        "{card}"
    );
    assert!(!card.contains("xt-pass"), "{card}");
    assert!(
        html.contains(&format!(r#"data-submission="{plex}""#)),
        "{html}"
    );
    // The count is on every page of Root (here the overview, whose card
    // shows it too); a user account never gets it.
    let (_, html) = send(&app, a.get("/manage/verwaltung")).await;
    assert_eq!(submissions_badge(&html), Some(before + 2), "{html}");
    let card = item(&html, r#"data-card="submissions""#);
    assert!(
        card.contains(&format!(
            r#"<span class="stat-number">{}</span>"#,
            before + 2
        )),
        "{card}"
    );
    // Root itself has no user pages (they do not exist for it) …
    let (status, _) = send(&app, a.get("/manage/quellen")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // … and the owner's pages carry neither the link nor the number.
    let (_, html) = send(&app, browser(owner).get("/manage/quellen")).await;
    assert_eq!(submissions_badge(&html), None, "{html}");

    // Accept: back to the list, one fewer.
    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/quellen/{iptv}/annehmen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/verwaltung/einreichungen");
    assert_eq!(
        source_status(&state.db, iptv).await,
        Some(db::SourceStatus::Accepted)
    );
    let (_, html) = send(&app, a.get("/manage/verwaltung/einreichungen")).await;
    assert!(
        !html.contains(&format!(r#"data-submission="{iptv}""#)),
        "{html}"
    );
    assert_eq!(submissions_badge(&html), Some(before + 1));

    // Reject the other one; accepting it afterwards is not possible.
    let (status, _) = send(
        &app,
        a.post(&format!("/manage/verwaltung/quellen/{plex}/ablehnen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        source_status(&state.db, plex).await,
        Some(db::SourceStatus::Rejected)
    );
    let (status, html) = send(
        &app,
        a.post(&format!("/manage/verwaltung/quellen/{plex}/annehmen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        html.contains("Dieser Statuswechsel ist gerade nicht möglich"),
        "{html}"
    );
    assert_eq!(
        source_status(&state.db, plex).await,
        Some(db::SourceStatus::Rejected)
    );
    let (_, html) = send(&app, a.get("/manage/verwaltung/einreichungen")).await;
    let expected = if before == 0 { None } else { Some(before) };
    assert_eq!(submissions_badge(&html), expected);

    // Rejecting an accepted source again (from its page) drops the grants
    // to other accounts.
    let recipient_str = recipient.to_string();
    let (status, _) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/quellen/{iptv}/zugaenge/{gast1}/vergeben"),
            &[("account", &recipient_str)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(holder(&state.db, gast1).await, Some(Some(recipient)));
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("/manage/verwaltung/quellen/{iptv}/ablehnen"),
            &[("from", "source")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        format!("/manage/verwaltung/quellen/{iptv}")
    );
    assert_eq!(
        source_status(&state.db, iptv).await,
        Some(db::SourceStatus::Rejected)
    );
    assert_eq!(holder(&state.db, gast1).await, Some(None));

    let rows = admin.audit(&state.db).await;
    let actions: Vec<(&str, &str)> = rows.iter().map(|r| (r.0.as_str(), r.1.as_str())).collect();
    let iptv_target = format!("source:{iptv}");
    let plex_target = format!("source:{plex}");
    let gast1_target = format!("access:{gast1}");
    assert_eq!(
        actions,
        [
            ("source.accept", iptv_target.as_str()),
            ("source.reject", plex_target.as_str()),
            ("access.grant", gast1_target.as_str()),
            ("access.grant_dropped", gast1_target.as_str()),
            ("source.reject", iptv_target.as_str()),
        ]
    );
    assert_eq!(rows[0].2["from"], "submitted");
    assert_eq!(rows[2].2["to"], recipient_str.as_str());
    assert_eq!(rows[4].2["from"], "accepted");
}

#[tokio::test]
async fn admin_cannot_delete_accesses_of_other_owners() {
    let Some((db_url, _gotrue, state)) =
        setup("admin_cannot_delete_accesses_of_other_owners").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let source = owned_source(
        &state,
        owner,
        SourceType::Xtream,
        "IPTV",
        "https://iptv.example",
    )
    .await;
    let access = xtream_access(&state, owner, source, "gast1").await;
    submit(&state, owner, source).await;
    let app = app(state.clone());
    let a = admin.browser();
    let delete = format!("/manage/verwaltung/quellen/{source}/zugaenge/{access}/loeschen");

    // Submitted, then accepted: never the admin's to delete.
    for accepted in [false, true] {
        if accepted {
            accept(&state, source).await;
        }
        let (status, html) =
            send(&app, a.get(&format!("/manage/verwaltung/quellen/{source}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains(&format!(r#"data-access="{access}""#)),
            "{html}"
        );
        assert!(!html.contains(&delete), "{html}");
        let (status, _) = send(&app, a.post(&delete, &[])).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "accepted: {accepted}");
        assert_eq!(access_labels(&state.db, source).await, ["gast1"]);
    }
    let actions: Vec<String> = admin
        .audit(&state.db)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert!(!actions.iter().any(|a| a == "access.delete"), "{actions:?}");

    // At its own source Root is the owner and may.
    let own = root_source(
        &state,
        SourceType::Xtream,
        "Root IPTV",
        "https://iptv.example",
    )
    .await;
    let own_access = root_xtream_access(&state, own, "eigen").await;
    let own_delete = format!("/manage/verwaltung/quellen/{own}/zugaenge/{own_access}/loeschen");
    let (_, html) = send(&app, a.get(&format!("/manage/verwaltung/quellen/{own}"))).await;
    assert!(html.contains(&own_delete), "{html}");
    let (status, _) = send(&app, a.post(&own_delete, &[])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(access_labels(&state.db, own).await.is_empty());
    let rows = admin.audit(&state.db).await;
    let last = rows.last().unwrap();
    assert_eq!(
        (last.0.as_str(), last.1.clone()),
        ("access.delete", format!("access:{own_access}"))
    );
}

/// State with the production default: sources of non-admins may only reach
/// public addresses.
async fn guarded_setup(test: &str) -> Option<(String, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.allow_private_sources = false;
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    Some((db_url, state))
}

#[tokio::test]
async fn admin_access_checks_use_the_owners_address_policy() {
    let Some((db_url, state)) =
        guarded_setup("admin_access_checks_use_the_owners_address_policy").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let server = xtream_server().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    // A non-admin's source pointing into the private network (loopback).
    let source = owned_source(&state, owner, SourceType::Xtream, "Lokal", &server.uri()).await;
    let existing = xtream_access(&state, owner, source, "gast1").await;
    submit(&state, owner, source).await;
    accept(&state, source).await;
    let app = app(state.clone());
    let a = admin.browser();
    let login = [
        ("label", "neu"),
        ("username", "xt-user"),
        ("password", "xt-pass"),
    ];

    let (status, html) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/quellen/{source}/zugaenge"),
            &login,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    assert_eq!(access_labels(&state.db, source).await, ["gast1"]);
    let (status, html) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/quellen/{source}/zugaenge/{existing}"),
            &login,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/manage/verwaltung/quellen/{source}/test"))
                .header(header::COOKIE, &a.cookie)
                .header("x-csrf-token", &a.csrf)
                .header("hx-request", "true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "a blocked source reached the server"
    );
    assert!(admin.audit(&state.db).await.is_empty());

    // The same address works for Root's own source.
    let own = root_source(&state, SourceType::Xtream, "Root lokal", &server.uri()).await;
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("/manage/verwaltung/quellen/{own}/zugaenge"),
            &login,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        format!("/manage/verwaltung/quellen/{own}")
    );
    assert_eq!(access_labels(&state.db, own).await, ["neu"]);
    assert!(!server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn admin_grants_accesses_of_accepted_sources() {
    let Some((db_url, _gotrue, state)) = setup("admin_grants_accesses_of_accepted_sources").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let server = xtream_server().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (bea, _) = common::create_user(&db_url).await;
    let (carl, carl_email) = common::create_user(&db_url).await;
    let (banned, banned_email) = common::create_user(&db_url).await;
    common::ban_user(&db_url, banned).await;
    set_display_name(&state.db, bea, "Bea Empfängerin").await;
    let source = owned_source(&state, owner, SourceType::Xtream, "IPTV", &server.uri()).await;
    let gast1 = xtream_access(&state, owner, source, "gast1").await;
    let gast2 = xtream_access(&state, owner, source, "gast2").await;
    let app = app(state.clone());
    let a = admin.browser();
    let page = format!("/manage/verwaltung/quellen/{source}");
    let grant1 = format!("{page}/zugaenge/{gast1}/vergeben");
    let (bea_s, carl_s) = (bea.to_string(), carl.to_string());

    // Not accepted yet: no grant UI, and the db refuses.
    submit(&state, owner, source).await;
    let (_, html) = send(&app, a.get(&page)).await;
    assert!(!html.contains(&grant1), "{html}");
    let (status, _) = send(&app, a.post(&grant1, &[("account", &bea_s)])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(holder(&state.db, gast1).await, Some(None));

    accept(&state, source).await;
    let (status, html) = send(&app, a.get(&page)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(&grant1), "{html}");
    assert!(html.contains(r#"name="account""#), "{html}");
    assert!(html.contains("Bea Empfängerin"), "{html}");
    assert!(html.contains(&carl_email), "{html}");
    assert!(!html.contains(" selected"), "nothing preselected: {html}");
    assert!(!html.contains("xt-pass"), "{html}");
    // Banned accounts are no grant targets: not offered, a forged post is refused.
    assert!(!html.contains(&banned_email), "{html}");
    assert!(!html.contains(&banned.to_string()), "{html}");
    let (status, html) = send(&app, a.post(&grant1, &[("account", &banned.to_string())])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("gesperrt"), "{html}");
    assert_eq!(holder(&state.db, gast1).await, Some(None));
    let in_db = db::grant_access(&state.db, &Actor::Root, gast1, banned).await;
    assert!(matches!(in_db, Err(db::Error::Invalid(_))), "{in_db:?}");
    assert_eq!(holder(&state.db, gast1).await, Some(None));

    let response = app
        .clone()
        .oneshot(a.post(&grant1, &[("account", &bea_s)]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), page);
    assert_eq!(holder(&state.db, gast1).await, Some(Some(bea)));
    // Shown as granted to Bea, without a second grant form.
    let (_, html) = send(&app, a.get(&page)).await;
    let row = item(&html, &format!(r#"data-access="{gast1}""#));
    assert!(row.contains("Bea Empfängerin"), "{row}");
    assert!(!row.contains("/vergeben"), "{row}");
    assert!(
        row.contains(&format!("{page}/zugaenge/{gast1}/zuruecknehmen")),
        "{row}"
    );

    // A second grant of the same access to someone else: refused, not moved.
    let (status, html) = send(&app, a.post(&grant1, &[("account", &carl_s)])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        html.contains("schon an ein anderes Konto vergeben"),
        "{html}"
    );
    assert_eq!(holder(&state.db, gast1).await, Some(Some(bea)));
    // Unknown or missing target accounts.
    for bad in [
        uuid::Uuid::new_v4().to_string(),
        "kaputt".to_owned(),
        String::new(),
    ] {
        let (status, _) = send(
            &app,
            a.post(
                &format!("{page}/zugaenge/{gast2}/vergeben"),
                &[("account", &bad)],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(holder(&state.db, gast2).await, Some(None));

    // Revoke.
    let (status, _) = send(
        &app,
        a.post(&format!("{page}/zugaenge/{gast1}/zuruecknehmen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(holder(&state.db, gast1).await, Some(None));

    // A new access and an overwrite, checked against the server; the
    // content is never shown.
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("{page}/zugaenge"),
            &[
                ("label", "gast3"),
                ("username", "xt-user"),
                ("password", "xt-pass"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        access_labels(&state.db, source).await,
        ["gast1", "gast2", "gast3"]
    );
    let (status, html) = send(
        &app,
        a.post(
            &format!("{page}/zugaenge"),
            &[
                ("label", "gast4"),
                ("username", "xt-user"),
                ("password", "falsch-geheim"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!html.contains("falsch-geheim"), "{html}");
    let (status, _) = send(
        &app,
        a.post(
            &format!("{page}/zugaenge/{gast2}"),
            &[("username", "xt-user"), ("password", "xt-pass")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, html) = send(&app, a.get(&page)).await;
    assert!(
        !html.contains("xt-pass") && !html.contains("xt-user"),
        "{html}"
    );

    let rows = admin.audit(&state.db).await;
    let actions: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(
        actions,
        [
            "access.grant",
            "access.grant_dropped",
            "access.create",
            "access.update"
        ]
    );
    assert_eq!(rows[0].2["to"], bea_s.as_str());
    assert_eq!(rows[1].2["reason"], "revoked");
    assert_eq!(rows[2].2["label"], "gast3");
    assert!(!rows.iter().any(|r| r.2.to_string().contains("xt-pass")));
}

async fn insert_profile(pool: &PgPool, user: UserId, index: i32, name: &str) {
    sqlx::query(
        "INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
         VALUES ($1, $2, $2, $3)",
    )
    .bind(user)
    .bind(index)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
}

async fn assigned_access(
    pool: &PgPool,
    source: uuid::Uuid,
    user: UserId,
    index: i16,
) -> Option<uuid::Uuid> {
    sqlx::query_scalar(
        "SELECT access_id FROM tivio.profile_sources
          WHERE source_id = $1 AND user_id = $2 AND profile_index = $3",
    )
    .bind(source)
    .bind(user)
    .bind(index)
    .fetch_optional(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn admin_manages_the_sources_and_profiles_of_an_account() {
    let Some((db_url, _gotrue, state)) =
        setup("admin_manages_the_sources_and_profiles_of_an_account").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (bea, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, bea, 2, "Kinder").await;
    // The owner's accepted source with one access granted to Bea, one free.
    let shared = owned_source(
        &state,
        owner,
        SourceType::Xtream,
        "Geteiltes IPTV",
        "https://iptv.example",
    )
    .await;
    let for_bea = xtream_access(&state, owner, shared, "bea").await;
    let free = xtream_access(&state, owner, shared, "frei").await;
    submit(&state, owner, shared).await;
    accept(&state, shared).await;
    db::grant_access(&state.db, &Actor::Root, for_bea, bea)
        .await
        .unwrap();
    // Bea's own private source.
    let own = owned_source(
        &state,
        bea,
        SourceType::Plex,
        "Beas Plex",
        "https://plex.example",
    )
    .await;
    let app = app(state.clone());
    let a = admin.browser();
    let page = format!("/manage/verwaltung/konten/{bea}/quellen");

    let (_, accounts) = send(&app, a.get("/manage/verwaltung/konten")).await;
    assert!(
        accounts.contains(&format!(r#"href="{page}""#)),
        "{accounts}"
    );
    let (status, html) = send(&app, a.get(&page)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(&format!(r#"data-source="{own}""#)), "{html}");
    assert!(
        html.contains(&format!(r#"data-source="{shared}""#)),
        "{html}"
    );
    assert!(html.contains("Kinder"), "{html}");
    assert!(
        html.contains(&format!("{page}/{shared}/profile/2")),
        "{html}"
    );
    assert!(html.contains(&format!(r#"value="{for_bea}""#)), "{html}");
    assert!(
        !html.contains(&format!(r#"value="{free}""#)),
        "only Bea's accesses: {html}"
    );
    assert!(!html.contains(" selected"), "nothing preselected: {html}");

    // Assign and remove a profile.
    let assign = format!("{page}/{shared}/profile/2");
    let for_bea_s = for_bea.to_string();
    let response = app
        .clone()
        .oneshot(a.post(&assign, &[("access", &for_bea_s)]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), page);
    assert_eq!(
        assigned_access(&state.db, shared, bea, 2).await,
        Some(for_bea)
    );
    let managed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.addons
          WHERE user_id = $1 AND profile_id = 2 AND managed_by = 'tivio'",
    )
    .bind(bea)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(managed, 1);
    let (_, html) = send(&app, a.get(&page)).await;
    assert!(html.contains("Nutzt: bea"), "{html}");
    // An access not granted to Bea is refused.
    let free_s = free.to_string();
    let (status, _) = send(
        &app,
        a.post(
            &format!("{page}/{shared}/profile/1"),
            &[("access", &free_s)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(assigned_access(&state.db, shared, bea, 1).await, None);
    let (status, _) = send(&app, a.post(&assign, &[("action", "remove")])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(assigned_access(&state.db, shared, bea, 2).await, None);

    // A new source for Bea: hers, accepted right away (created by the admin,
    // R8), no internal address (she is no admin).
    let new_page = format!("{page}/neu");
    let (status, html) = send(&app, a.get(&new_page)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(&format!(r#"action="{new_page}""#)), "{html}");
    assert!(!html.contains(r#"name="internal_url""#), "{html}");
    let (status, _) = send(
        &app,
        a.post(
            &new_page,
            &[
                ("kind", "xtream"),
                ("name", "Neu"),
                ("public_url", "https://neu.example"),
                ("internal_url", "http://10.0.0.5"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let response = app
        .clone()
        .oneshot(a.post(
            &new_page,
            &[
                ("kind", "xtream"),
                ("name", "Neu"),
                ("public_url", "https://neu.example"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let created = uuid::Uuid::parse_str(
        location(&response)
            .strip_prefix("/manage/verwaltung/quellen/")
            .unwrap(),
    )
    .unwrap();
    let (created_owner, status): (UserId, db::SourceStatus) =
        sqlx::query_as("SELECT owner_user_id, status FROM tivio.sources WHERE id = $1")
            .bind(created)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!((created_owner, status), (bea, db::SourceStatus::Accepted));

    // Editing a foreign accepted source keeps its status and grants.
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("/manage/verwaltung/quellen/{shared}"),
            &[
                ("name", "Umbenannt"),
                ("public_url", "https://anders.example"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let (name, url, status): (String, String, db::SourceStatus) =
        sqlx::query_as("SELECT name, public_url, status FROM tivio.sources WHERE id = $1")
            .bind(shared)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(
        (name.as_str(), url.as_str(), status),
        (
            "Umbenannt",
            "https://anders.example",
            db::SourceStatus::Accepted
        )
    );
    assert_eq!(holder(&state.db, for_bea).await, Some(Some(bea)));

    // Deleting Bea's own source.
    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/quellen/{own}/loeschen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), page);
    assert_eq!(source_status(&state.db, own).await, None);

    let rows = admin.audit(&state.db).await;
    let actions: Vec<(&str, String)> = rows.iter().map(|r| (r.0.as_str(), r.1.clone())).collect();
    assert_eq!(
        actions,
        [
            ("source.assign", format!("source:{shared}")),
            ("source.unassign", format!("source:{shared}")),
            ("source.create", format!("source:{created}")),
            ("source.update", format!("source:{shared}")),
            ("source.delete", format!("source:{own}")),
        ]
    );
    assert_eq!(rows[0].2["profile"], format!("profile:{bea}:2"));
    assert_eq!(rows[2].2["owner"], bea.to_string());
    assert_eq!(rows[2].2["status"], "accepted");
}

#[tokio::test]
async fn admin_deletes_foreign_sources_only_while_private_or_rejected() {
    let Some((db_url, _gotrue, state)) =
        setup("admin_deletes_foreign_sources_only_while_private_or_rejected").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let private = owned_source(&state, owner, SourceType::Xtream, "P", "https://p.example").await;
    let submitted = owned_source(&state, owner, SourceType::Xtream, "S", "https://s.example").await;
    let accepted = owned_source(&state, owner, SourceType::Xtream, "A", "https://a.example").await;
    submit(&state, owner, submitted).await;
    submit(&state, owner, accepted).await;
    accept(&state, accepted).await;
    let app = app(state.clone());
    for id in [submitted, accepted] {
        let uri = format!("/manage/verwaltung/quellen/{id}/loeschen");
        let (status, _) = send(&app, admin.browser().post(&uri, &[])).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert!(source_status(&state.db, id).await.is_some());
        // The page offers no delete button, only the hint.
        let (_, html) = send(
            &app,
            admin
                .browser()
                .get(&format!("/manage/verwaltung/quellen/{id}")),
        )
        .await;
        assert!(!html.contains("popovertarget=\"source-delete\""), "{html}");
        assert!(
            html.contains("only the owner can delete them")
                || html.contains("kann sie nur der Inhaber"),
            "{html}"
        );
    }
    let (status, _) = send(
        &app,
        admin.browser().post(
            &format!("/manage/verwaltung/quellen/{private}/loeschen"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(source_status(&state.db, private).await, None);
    // The owner still deletes the accepted source.
    db::delete_source(&state.db, PUBLIC_URL, &user_actor(owner), accepted)
        .await
        .unwrap();
    assert_eq!(source_status(&state.db, accepted).await, None);
}

#[tokio::test]
async fn all_sources_show_status_grants_and_link() {
    let Some((db_url, _gotrue, state)) = setup("all_sources_show_status_grants_and_link").await
    else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (bea, _) = common::create_user(&db_url).await;
    let source = owned_source(
        &state,
        owner,
        SourceType::Xtream,
        "IPTV",
        "https://iptv.example",
    )
    .await;
    let access = xtream_access(&state, owner, source, "gast1").await;
    submit(&state, owner, source).await;
    accept(&state, source).await;
    db::grant_access(&state.db, &Actor::Root, access, bea)
        .await
        .unwrap();
    let app = app(state.clone());
    let (_, html) = send(&app, admin.browser().get("/manage/verwaltung/quellen")).await;
    let card = item(&html, &format!(r#"data-source="{source}""#));
    assert!(card.contains(r#"data-status="accepted""#), "{card}");
    assert!(card.contains("Angenommen"), "{card}");
    assert!(card.contains(r#"data-grants="1""#), "{card}");
    assert!(
        card.contains(&format!(r#"href="/manage/verwaltung/quellen/{source}""#)),
        "{card}"
    );
}

// ---------------------------------------------------------------------------
// Root's own sources, Root's overview, user pages for Root
// ---------------------------------------------------------------------------

#[tokio::test]
async fn root_creates_grants_and_assigns_its_own_sources() {
    // Production default: account sources may not reach private addresses;
    // the Xtream mock listens on loopback.
    let Some((db_url, state)) =
        guarded_setup("root_creates_grants_and_assigns_its_own_sources").await
    else {
        return;
    };
    let server = xtream_server().await;
    let admin = root_admin(&state.db).await;
    let (bea, bea_email) = common::create_user(&db_url).await;
    set_display_name(&state.db, bea, "Bea Empfängerin").await;
    insert_profile(&state.db, bea, 1, "Bea").await;
    let app = app(state.clone());
    let a = admin.browser();

    // "Alle Quellen" offers a new source of Root; its form has the internal
    // address and says the source is Root's and accepted.
    let (_, html) = send(&app, a.get("/manage/verwaltung/quellen")).await;
    assert!(
        html.contains(r#"href="/manage/verwaltung/quellen/neu""#),
        "{html}"
    );
    let (status, html) = send(&app, a.get("/manage/verwaltung/quellen/neu")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"name="internal_url""#), "{html}");
    assert!(html.contains("Sie gehört Root"), "{html}");
    assert!(
        html.contains(r#"action="/manage/verwaltung/quellen/neu""#),
        "{html}"
    );

    let name = format!("Root IPTV {}", uuid::Uuid::new_v4().simple());
    let response = app
        .clone()
        .oneshot(a.post(
            "/manage/verwaltung/quellen/neu",
            &[
                ("kind", "xtream"),
                ("name", &name),
                ("public_url", "https://iptv.example"),
                ("internal_url", &server.uri()),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let source_page = location(&response).to_owned();
    type Row = (uuid::Uuid, Option<UserId>, String, Option<String>);
    let (source, owner, status, internal): Row = sqlx::query_as(
        "SELECT id, owner_user_id, status::text, internal_url FROM tivio.sources
          WHERE name = $1",
    )
    .bind(&name)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(source_page, format!("/manage/verwaltung/quellen/{source}"));
    assert_eq!(
        (owner, status.as_str(), internal.as_deref()),
        (None, "accepted", Some(server.uri().as_str()))
    );

    // Its page: accepted, nothing to accept or reject, Root is the owner.
    let (status, html) = send(&app, a.get(&source_page)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"data-status="accepted""#), "{html}");
    assert!(
        !html.contains("/annehmen") && !html.contains("/ablehnen"),
        "{html}"
    );
    assert!(html.contains(r#"name="internal_url""#), "{html}");

    // An access: checked against the server in the home network (allowed
    // for Root's sources only), then granted to Bea.
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("{source_page}/zugaenge"),
            &[
                ("label", "Wohnzimmer"),
                ("username", "xt-user"),
                ("password", "xt-pass"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!server.received_requests().await.unwrap().is_empty());
    let access: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM tivio.source_accesses WHERE source_id = $1")
            .bind(source)
            .fetch_one(&state.db)
            .await
            .unwrap();
    let bea_str = bea.to_string();
    let (status, _) = send(
        &app,
        a.post(
            &format!("{source_page}/zugaenge/{access}/vergeben"),
            &[("account", &bea_str)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(holder(&state.db, access).await, Some(Some(bea)));

    // Bea's sources: the granted source of Root, assigned to her profile.
    let account_page = format!("/manage/verwaltung/konten/{bea}/quellen");
    let (_, html) = send(&app, a.get(&account_page)).await;
    assert!(html.contains(&name), "{html}");
    let access_str = access.to_string();
    let response = app
        .clone()
        .oneshot(a.post(
            &format!("{account_page}/{source}/profile/1"),
            &[("access", &access_str)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), account_page);
    assert_eq!(
        assigned_access(&state.db, source, bea, 1).await,
        Some(access)
    );

    // "Alle Quellen": Root's source, owner Root, one grant, no address.
    let (_, html) = send(&app, a.get("/manage/verwaltung/quellen")).await;
    let card = item(&html, &format!(r#"data-source="{source}""#));
    assert!(card.contains("data-root-source"), "{card}");
    assert!(card.contains("Root"), "{card}");
    assert!(card.contains(r#"data-grants="1""#), "{card}");
    assert!(!card.contains(&bea_email), "{card}");
    assert!(!card.contains(&server.uri()), "{card}");

    // The audit log names Root for every step.
    let actions: Vec<String> = admin
        .audit(&state.db)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(
        actions,
        [
            "source.create",
            "access.create",
            "access.grant",
            "source.assign"
        ],
        "{actions:?}"
    );
    let (_, log) = send(&app, a.get("/manage/verwaltung/protokoll")).await;
    let at = log.find("source.assign").unwrap();
    let row = &log[log[..at].rfind("<tr>").unwrap()..];
    let row = &row[..row.find("</tr>").unwrap()];
    assert!(row.contains(">Root<"), "{row}");
}

#[tokio::test]
async fn root_overview_shows_accounts_sources_and_latest_changes() {
    let Some((db_url, _gotrue, state)) =
        setup("root_overview_shows_accounts_sources_and_latest_changes").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    common::create_user(&db_url).await;
    let action = format!("test.overview.{}", uuid::Uuid::new_v4().simple());
    db::audit(&state.db, &Actor::Root, &action, "ziel", json!({}))
        .await
        .unwrap();
    let app = app(state.clone());
    let (status, html) = send(&app, admin.browser().get("/manage/verwaltung")).await;
    assert_eq!(status, StatusCode::OK);
    for (card, href) in [
        ("accounts", "/manage/verwaltung/konten"),
        ("submissions", "/manage/verwaltung/einreichungen"),
        ("sources", "/manage/verwaltung/quellen"),
    ] {
        assert!(
            html.contains(&format!(
                r#"<a href="{href}" class="stat-link" data-card="{card}">"#
            )),
            "{card}: {html}"
        );
    }
    let tile = &html[html.find(r#"data-card="accounts""#).unwrap()..];
    let number = &tile[tile.find(r#"stat-number">"#).unwrap() + r#"stat-number">"#.len()..];
    let number: i64 = number[..number.find('<').unwrap()].parse().unwrap();
    assert!(number >= 1, "{number}");
    // Proper singular/plural, the number only once per line.
    let tile = item(&html, r#"data-card="sources""#);
    let detail = &tile[tile.find("stat-detail").unwrap()..];
    let detail = &detail[detail.find('>').unwrap() + 1..detail.find("</span>").unwrap()];
    let n: i64 = detail
        .strip_prefix("davon ")
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{detail}"));
    let noun = if n == 1 {
        "Root-Quelle"
    } else {
        "Root-Quellen"
    };
    assert_eq!(detail, format!("davon {n} {noun}"));
    // The submissions card names its number once; its line has none.
    let tile = item(&html, r#"data-card="submissions""#);
    if let Some(at) = tile.find("stat-detail") {
        let line = &tile[at..];
        let line = &line[line.find('>').unwrap() + 1..line.find("</span>").unwrap()];
        assert!(
            ["wartet auf dich", "warten auf dich"].contains(&line),
            "{line}"
        );
    }
    // The latest changes, with a link to the whole log.
    assert!(html.contains(&action), "{html}");
    assert!(
        html.contains(r#"href="/manage/verwaltung/protokoll""#),
        "{html}"
    );
    // The sidebar marks the overview; no user sections.
    assert!(
        html.contains(
            r#"<a href="/manage/verwaltung" class="side-link side-link-active" aria-current="page">"#
        ),
        "{html}"
    );
    assert!(!html.contains(r#"data-nav-group="sync""#), "{html}");
}

/// Every page and action of a user account answers Root with `404`: no
/// redirect, no sync call (Review Focus 4). Only `/manage` itself, the entry
/// of the web interface, sends Root to its start page.
#[tokio::test]
async fn root_gets_404_on_user_pages() {
    let Some(db_url) = common::db_url("root_gets_404_on_user_pages") else {
        return;
    };
    // Neither GoTrue nor the gateway may be asked on Root's behalf.
    let gotrue = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&gotrue)
        .await;
    let gateway = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&gateway)
        .await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (owner, _) = common::create_user(&db_url).await;
    let source = owned_source(
        &state,
        owner,
        SourceType::Xtream,
        "IPTV",
        "https://iptv.example",
    )
    .await;
    let access = xtream_access(&state, owner, source, "gast1").await;
    let app = app(state.clone());
    let root = common::root_browser(&state.db).await;
    let r = Browser {
        cookie: root.cookie,
        csrf: root.csrf,
    };

    let gets = [
        "/manage/profile".to_owned(),
        "/manage/fortschritt".to_owned(),
        "/manage/fortschritt?profil=2".to_owned(),
        "/manage/bibliothek".to_owned(),
        "/manage/sammlungen".to_owned(),
        "/manage/sammlungen/neu".to_owned(),
        "/manage/sammlungen/export".to_owned(),
        "/manage/gesehen".to_owned(),
        "/manage/tv-einstellungen".to_owned(),
        "/manage/mobil-einstellungen".to_owned(),
        "/manage/quellen".to_owned(),
        "/manage/quellen/neu".to_owned(),
        format!("/manage/quellen/{source}"),
        "/manage/geraete".to_owned(),
        "/manage/erweitert".to_owned(),
        "/manage/konto/passwort".to_owned(),
    ];
    for uri in &gets {
        let (status, _) = send(&app, r.get(uri)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri}");
    }
    let posts = [
        "/manage/profile".to_owned(),
        "/manage/profile/1".to_owned(),
        "/manage/profile/2/loeschen".to_owned(),
        "/manage/profile/1/pin".to_owned(),
        "/manage/profile/1/pin-entfernen".to_owned(),
        "/manage/profil-wechseln".to_owned(),
        "/manage/fortschritt/hinzufuegen".to_owned(),
        "/manage/fortschritt/bearbeiten".to_owned(),
        "/manage/fortschritt/loeschen".to_owned(),
        "/manage/bibliothek/hinzufuegen".to_owned(),
        "/manage/gesehen/alle-loeschen".to_owned(),
        "/manage/sammlungen/neu".to_owned(),
        "/manage/sammlungen/import".to_owned(),
        "/manage/sammlungen/alle-loeschen".to_owned(),
        "/manage/tv-einstellungen".to_owned(),
        "/manage/mobil-einstellungen".to_owned(),
        "/manage/quellen/neu".to_owned(),
        format!("/manage/quellen/{source}"),
        format!("/manage/quellen/{source}/test"),
        format!("/manage/quellen/{source}/einreichen"),
        format!("/manage/quellen/{source}/zurueckziehen"),
        format!("/manage/quellen/{source}/zugaenge"),
        format!("/manage/quellen/{source}/zugaenge/{access}"),
        format!("/manage/quellen/{source}/zugaenge/{access}/vergeben"),
        format!("/manage/quellen/{source}/zugaenge/{access}/zuruecknehmen"),
        format!("/manage/quellen/{source}/zugaenge/{access}/loeschen"),
        format!("/manage/quellen/{source}/profile/1"),
        format!("/manage/quellen/{source}/loeschen"),
        "/manage/geraete/abmelden".to_owned(),
        "/manage/geraete/andere-abmelden".to_owned(),
        "/manage/erweitert/konto-loeschen".to_owned(),
        "/manage/konto/passwort".to_owned(),
    ];
    let fields = [
        ("profil", "2"),
        ("name", "Root"),
        ("kind", "xtream"),
        ("public_url", "https://evil.example"),
        ("label", "x"),
        ("username", "xt-user"),
        ("password", "xt-pass"),
        ("pin", "1234"),
        ("pin_confirm", "1234"),
    ];
    for uri in &posts {
        // With a client address, as behind the real listener (the password
        // page reads it before the session).
        let mut request = r.post(uri, &fields);
        request.extensions_mut().insert(ConnectInfo(peer()));
        let (status, _) = send(&app, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "POST {uri}");
    }
    // Nothing changed at the account's source.
    assert_eq!(
        source_status(&state.db, source).await,
        Some(db::SourceStatus::Private)
    );
    assert_eq!(access_labels(&state.db, source).await, ["gast1"]);
    assert_eq!(holder(&state.db, access).await, Some(None));

    // `/manage` is the entry: Root lands on the administration.
    let response = app.clone().oneshot(r.get("/manage")).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/verwaltung");
}

/// A Jellyfin source of `owner` (`None`: Root) with a stored admin key.
async fn jellyfin_with_key(
    state: &tivio::AppState,
    owner: Option<UserId>,
    url: &str,
    key: &str,
) -> uuid::Uuid {
    let actor = owner.map_or(Actor::Root, Actor::User);
    db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        owner,
        NewSource {
            kind: SourceType::Jellyfin,
            name: "Jellyfin".to_owned(),
            internal_url: None,
            home_url: None,
            public_url: url.to_owned(),
            config: json!({}),
            secret: Some(
                db::SourceSecret::JellyfinAdmin {
                    admin_key: key.to_owned(),
                }
                .to_json(),
            ),
        },
    )
    .await
    .unwrap()
    .id
}

/// The stored admin key of a source, decrypted.
async fn stored_key(state: &tivio::AppState, source: uuid::Uuid) -> String {
    let plain = db::source_secret(&state.db, &common::SECRET_KEY, &Actor::Root, source)
        .await
        .unwrap()
        .unwrap();
    let json: Value = serde_json::from_slice(&plain).unwrap();
    json["admin_key"].as_str().unwrap().to_owned()
}

/// The sealed column holds no plain key.
async fn sealed_contains(state: &tivio::AppState, source: uuid::Uuid, key: &str) -> bool {
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_enc FROM tivio.sources WHERE id = $1")
        .bind(source)
        .fetch_one(&state.db)
        .await
        .unwrap();
    sealed.windows(key.len()).any(|w| w == key.as_bytes())
}

#[tokio::test]
async fn root_replaces_the_admin_key_of_its_own_jellyfin_only() {
    let Some((db_url, _gotrue, state)) =
        setup("root_replaces_the_admin_key_of_its_own_jellyfin_only").await
    else {
        return;
    };
    // The source page lists the Jellyfin users with the stored key.
    let jellyfin = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"Id": "u", "Name": "U"}])))
        .mount(&jellyfin)
        .await;
    let admin = root_admin(&state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let own = jellyfin_with_key(&state, None, &jellyfin.uri(), "jf-alt-geheim").await;
    let foreign = jellyfin_with_key(&state, Some(owner), "https://jf.example", "jf-konto").await;
    let app = app(state.clone());
    let a = admin.browser();
    let page = format!("/manage/verwaltung/quellen/{own}");
    let jellyfin_uri = jellyfin.uri();
    let fields = |key: &'static str| {
        [
            ("name", "Jellyfin"),
            ("public_url", jellyfin_uri.as_str()),
            ("admin_key", key),
        ]
    };

    // The field is there, empty; the stored key is never shown.
    let (status, html) = send(&app, a.get(&page)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"name="admin_key""#), "{html}");
    assert!(!html.contains("jf-alt-geheim"), "{html}");

    // A new key: stored sealed, never in the page.
    let response = app
        .clone()
        .oneshot(a.post(&page, &fields("jf-neu-geheim")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(stored_key(&state, own).await, "jf-neu-geheim");
    assert!(!sealed_contains(&state, own, "jf-neu-geheim").await);
    let (_, html) = send(&app, a.get(&page)).await;
    assert!(!html.contains("jf-neu-geheim"), "{html}");

    // An empty field keeps it.
    let (status, _) = send(&app, a.post(&page, &fields(""))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(stored_key(&state, own).await, "jf-neu-geheim");

    // At an account's source a posted key is ignored: the key is the owner's.
    let (status, html) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/quellen/{foreign}"),
            &[
                ("name", "Jellyfin"),
                ("public_url", "https://jf.example"),
                ("admin_key", "jf-boese"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{html}");
    assert_eq!(stored_key(&state, foreign).await, "jf-konto");
    let (_, html) = send(
        &app,
        a.get(&format!("/manage/verwaltung/quellen/{foreign}")),
    )
    .await;
    assert!(!html.contains(r#"name="admin_key""#), "{html}");

    // The audit rows say only whether the key changed, never the key.
    let rows = admin.audit(&state.db).await;
    let updates: Vec<(String, Value)> = rows
        .into_iter()
        .filter(|r| r.0 == "source.update")
        .map(|r| (r.1, r.2))
        .collect();
    assert_eq!(updates.len(), 3, "{updates:?}");
    let expected = [
        (format!("source:{own}"), true),
        (format!("source:{own}"), false),
        (format!("source:{foreign}"), false),
    ];
    for ((target, details), (want_target, changed)) in updates.iter().zip(expected) {
        assert_eq!(target, &want_target);
        assert_eq!(
            details,
            &json!({ "name": "Jellyfin", "secret_changed": changed })
        );
        let text = details.to_string();
        for key in ["jf-alt-geheim", "jf-neu-geheim", "jf-konto", "jf-boese"] {
            assert!(!text.contains(key), "{text}");
        }
    }
}

// ---------------------------------------------------------------------------
// Home network: addresses of Root's sources, home network accounts
// ---------------------------------------------------------------------------

/// The `<input>` tag of the field `name`.
fn input_tag<'a>(html: &'a str, name: &str) -> &'a str {
    let marker = format!(r#"name="{name}""#);
    let at = html
        .find(&marker)
        .unwrap_or_else(|| panic!("{name}: {html}"));
    let start = html[..at].rfind("<input").unwrap();
    let end = at + html[at..].find('>').unwrap();
    &html[start..=end]
}

async fn stored_home_url(pool: &PgPool, source: uuid::Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT home_url FROM tivio.sources WHERE id = $1")
        .bind(source)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Creates a Root Jellyfin through the form; returns the response.
async fn post_root_jellyfin(app: &Router, a: &Browser, name: &str, home_url: &str) -> Response {
    app.clone()
        .oneshot(a.post(
            "/manage/verwaltung/quellen/neu",
            &[
                ("kind", "jellyfin"),
                ("name", name),
                ("public_url", "https://jelly.example"),
                ("internal_url", "http://192.168.3.28:8096"),
                ("home_url", home_url),
            ],
        ))
        .await
        .unwrap()
}

fn created_id(response: &Response) -> uuid::Uuid {
    let id = location(response)
        .strip_prefix("/manage/verwaltung/quellen/")
        .expect("redirect to the source page");
    uuid::Uuid::parse_str(id).unwrap()
}

#[tokio::test]
async fn root_sets_and_clears_home_url() {
    let Some((_db_url, _gotrue, state)) = setup("root_sets_and_clears_home_url").await else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let app = app(state.clone());
    let a = admin.browser();
    let home = "http://192.168.3.28:8096";

    // The create form of a Root source offers the field.
    let (_, html) = send(&app, a.get("/manage/verwaltung/quellen/neu")).await;
    assert!(html.contains(r#"name="home_url""#), "{html}");
    assert!(html.contains("Adresse im Heimnetz (optional)"), "{html}");

    let response = post_root_jellyfin(&app, a, "Jellyfin Heim", home).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let id = created_id(&response);
    assert_eq!(stored_home_url(&state.db, id).await.as_deref(), Some(home));

    // The page shows it in the field.
    let (_, html) = send(&app, a.get(&format!("/manage/verwaltung/quellen/{id}"))).await;
    assert!(
        input_tag(&html, "home_url").contains(&format!(r#"value="{home}""#)),
        "{html}"
    );

    // Saving with an empty field clears it.
    let fields = [
        ("name", "Jellyfin Heim"),
        ("public_url", "https://jelly.example"),
        ("internal_url", "http://192.168.3.28:8096"),
        ("home_url", ""),
    ];
    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/quellen/{id}"), &fields))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(stored_home_url(&state.db, id).await, None);

    // The audit says that it changed, never the address.
    let rows = admin.audit(&state.db).await;
    let update = rows
        .iter()
        .find(|r| r.0 == "source.update")
        .expect("source.update");
    assert_eq!(update.2["home_url_changed"], json!(true), "{rows:?}");
    for row in &rows {
        let text = row.2.to_string();
        assert!(!text.contains("192.168.3.28"), "{text}");
    }

    // Saving again without a change: no home_url_changed.
    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/quellen/{id}"), &fields))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let rows = admin.audit(&state.db).await;
    let last = rows.last().unwrap();
    assert_eq!(last.0, "source.update");
    assert!(last.2.get("home_url_changed").is_none(), "{last:?}");
}

#[tokio::test]
async fn source_page_shows_home_playback_status() {
    let Some((_db_url, _gotrue, state)) = setup("source_page_shows_home_playback_status").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let app = app(state.clone());
    let a = admin.browser();
    let active = "Heimnetz-Wiedergabe aktiv";
    let off = "Heimnetz-Wiedergabe aus";
    let unknown = "Eigene öffentliche Adresse noch nicht erkannt – Geräte zu Hause über die öffentliche Adresse gelten erst danach als im Heimnetz.";

    // With a home address, own public IPs not resolved yet: active plus hint.
    let response = post_root_jellyfin(&app, a, "Jellyfin Heim", "http://192.168.3.28:8096").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let id = created_id(&response);
    assert!(!state.home.own_ips_known());
    let (_, html) = send(&app, a.get(&format!("/manage/verwaltung/quellen/{id}"))).await;
    assert!(html.contains(active), "{html}");
    assert!(html.contains(unknown), "{html}");
    assert!(!html.contains(off), "{html}");

    // Own public IP known: active without the hint, and the IP is not shown.
    state
        .home
        .set_own_ips(vec!["198.51.100.23".parse().unwrap()]);
    let (_, html) = send(&app, a.get(&format!("/manage/verwaltung/quellen/{id}"))).await;
    assert!(html.contains(active), "{html}");
    assert!(!html.contains(unknown), "{html}");
    assert!(!html.contains("198.51.100.23"), "{html}");

    // Without a home address: off, no hint.
    let response = post_root_jellyfin(&app, a, "Jellyfin Ohne", "").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let id = created_id(&response);
    state.home.set_own_ips(Vec::new());
    let (_, html) = send(&app, a.get(&format!("/manage/verwaltung/quellen/{id}"))).await;
    assert!(html.contains(off), "{html}");
    assert!(!html.contains(active), "{html}");
    assert!(!html.contains(unknown), "{html}");
}

#[tokio::test]
async fn home_url_is_validated() {
    let Some((_db_url, _gotrue, state)) = setup("home_url_is_validated").await else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let app = app(state.clone());
    let a = admin.browser();
    let message = "Die Heimnetz-Adresse";

    for bad in [
        "ftp://x",
        "http://",
        "http://user:pw@host",
        "javascript:alert(1)",
        "https://jelly.lan/#x",
    ] {
        let name = format!("Jellyfin {}", uuid::Uuid::new_v4().simple());
        let response = post_root_jellyfin(&app, a, &name, bad).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let html = body_text(response).await;
        assert!(html.contains(message), "{bad}: {html}");
        // An invalid address is not shown again.
        assert!(!html.contains(&format!(r#"value="{bad}""#)), "{html}");
        let exists: bool =
            sqlx::query_scalar("SELECT exists(SELECT 1 FROM tivio.sources WHERE name = $1)")
                .bind(&name)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert!(!exists, "{bad}");
    }

    // A path is allowed, a trailing slash is dropped.
    let response = post_root_jellyfin(&app, a, "Jellyfin Pfad", "https://jelly.lan/base/").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let id = created_id(&response);
    assert_eq!(
        stored_home_url(&state.db, id).await.as_deref(),
        Some("https://jelly.lan/base")
    );

    // Editing checks it as well and keeps the stored one.
    let (status, html) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/quellen/{id}"),
            &[
                ("name", "Jellyfin Pfad"),
                ("public_url", "https://jelly.example"),
                ("home_url", "ftp://x"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(message), "{html}");
    assert_eq!(
        stored_home_url(&state.db, id).await.as_deref(),
        Some("https://jelly.lan/base")
    );
}

/// The `<details>` tag of the "Advanced" section (internal address).
fn advanced_tag(html: &str) -> &str {
    let at = html
        .find("data-source-advanced")
        .unwrap_or_else(|| panic!("advanced section: {html}"));
    let start = html[..at].rfind("<details").unwrap();
    let end = at + html[at..].find('>').unwrap();
    &html[start..=end]
}

#[tokio::test]
async fn root_source_form_puts_internal_url_under_advanced() {
    let Some((db_url, _gotrue, state)) =
        setup("root_source_form_puts_internal_url_under_advanced").await
    else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let app = app(state.clone());
    let a = admin.browser();

    // New form: public and home address visible, the internal one in a
    // closed "Advanced" section.
    let (_, html) = send(&app, a.get("/manage/verwaltung/quellen/neu")).await;
    assert!(!advanced_tag(&html).contains(" open"), "{html}");
    let advanced = &html[html.find("data-source-advanced").unwrap()..];
    assert!(advanced.contains(r#"name="internal_url""#), "{html}");
    assert!(!html[..html.find("data-source-advanced").unwrap()].contains(r#"name="internal_url""#));
    assert!(html.contains("<summary>Erweitert</summary>"), "{html}");
    assert!(
        html.contains("Für Tivio und für die Geräte von Heimnetz-Konten zu Hause"),
        "{html}"
    );
    assert!(
        html.contains("Leer: die Adresse im Heimnetz, sonst die öffentliche."),
        "{html}"
    );

    // A validation error keeps an entered internal address open, also an
    // invalid one (which is not shown again).
    let (status, html) = send(
        &app,
        a.post(
            "/manage/verwaltung/quellen/neu",
            &[
                ("kind", "jellyfin"),
                ("name", ""),
                ("public_url", "https://jelly.example"),
                ("internal_url", "kaputt"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(advanced_tag(&html).contains(" open"), "{html}");

    let mut ids = Vec::new();
    for internal in [Some("http://jellyfin:8096"), None] {
        let source = db::create_source(
            &state.db,
            &common::SECRET_KEY,
            &Actor::Root,
            None,
            NewSource {
                kind: SourceType::Jellyfin,
                name: "Jellyfin".to_owned(),
                internal_url: internal.map(str::to_owned),
                home_url: None,
                public_url: "https://jelly.example".to_owned(),
                config: json!({}),
                secret: None,
            },
        )
        .await
        .unwrap();
        ids.push(source.id);
    }

    // Edit page: open with a stored internal address, closed without; no
    // suggestion in the home address any more.
    let (_, html) = send(
        &app,
        a.get(&format!("/manage/verwaltung/quellen/{}", ids[0])),
    )
    .await;
    assert!(advanced_tag(&html).contains(" open"), "{html}");
    assert!(
        input_tag(&html, "internal_url").contains(r#"value="http://jellyfin:8096""#),
        "{html}"
    );
    let input = input_tag(&html, "home_url");
    assert!(input.contains(r#"placeholder="http://""#), "{input}");
    assert!(input.contains(r#"value="""#), "{input}");

    let (_, html) = send(
        &app,
        a.get(&format!("/manage/verwaltung/quellen/{}", ids[1])),
    )
    .await;
    assert!(!advanced_tag(&html).contains(" open"), "{html}");

    // A source of an account: no field on Root's page, a posted value is
    // ignored.
    let (owner, _) = common::create_user(&db_url).await;
    let foreign = owned_source(
        &state,
        owner,
        SourceType::Plex,
        "Plex Konto",
        "https://plex.example",
    )
    .await;
    let (_, html) = send(
        &app,
        a.get(&format!("/manage/verwaltung/quellen/{foreign}")),
    )
    .await;
    assert!(!html.contains(r#"name="home_url""#), "{html}");
    assert!(!html.contains("data-source-advanced"), "{html}");
    let (status, _) = send(
        &app,
        a.post(
            &format!("/manage/verwaltung/quellen/{foreign}"),
            &[
                ("name", "Plex Konto"),
                ("public_url", "https://plex.example"),
                ("home_url", "http://192.168.3.28:32400"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(stored_home_url(&state.db, foreign).await, None);
}

async fn home_network_of(state: &tivio::AppState, user: UserId) -> bool {
    db::admin_account(&state.db, user)
        .await
        .unwrap()
        .unwrap()
        .home_network
}

#[tokio::test]
async fn root_marks_account_as_home_network() {
    let Some((db_url, _gotrue, state)) = setup("root_marks_account_as_home_network").await else {
        return;
    };
    let admin = root_admin(&state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    // No metadata row at all: the account counts as public.
    sqlx::query("DELETE FROM tivio.accounts_meta WHERE user_id = $1")
        .bind(user)
        .execute(&state.db)
        .await
        .unwrap();
    let app = app(state.clone());
    let a = admin.browser();
    assert!(!home_network_of(&state, user).await);
    let marker = format!(r#"data-account="{user}""#);
    let uri = format!("/manage/verwaltung/konten/{user}/heimnetz");
    let (_, html) = send(&app, a.get("/manage/verwaltung/konten")).await;
    let card = item(&html, &marker);
    assert!(!card.contains(r#"data-tag="home-network""#), "{card}");
    assert!(!card.contains("eigener Haushalt"), "{card}");
    let switch = &card[card.find("data-home-network-switch").unwrap()..];
    assert!(switch.contains(">Heimnetz</button>"), "{switch}");
    assert!(
        card.contains(r#"class="pill-switch" role="switch" aria-checked="false""#),
        "{card}"
    );
    assert!(card.contains(&format!(r#"action="{uri}""#)), "{card}");

    let response = app
        .clone()
        .oneshot(a.post(&uri, &[("on", "1")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/verwaltung/konten");
    assert!(home_network_of(&state, user).await);
    let (_, html) = send(&app, a.get("/manage/verwaltung/konten")).await;
    let card = item(&html, &marker);
    // The switch carries the state; there is no extra badge.
    assert!(!card.contains(r#"data-tag="home-network""#), "{card}");
    assert!(
        card.contains(r#"role="switch" aria-checked="true""#),
        "{card}"
    );

    let response = app
        .clone()
        .oneshot(a.post(&uri, &[("on", "0")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!home_network_of(&state, user).await);

    // Anything else is refused and changes nothing.
    let (status, _) = send(&app, a.post(&uri, &[("on", "vielleicht")])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!home_network_of(&state, user).await);

    let target = format!("account:{user}");
    let rows: Vec<(String, String, Value)> = admin
        .audit(&state.db)
        .await
        .into_iter()
        .filter(|r| r.0 == "account.home_network")
        .collect();
    assert_eq!(
        rows,
        [
            (
                "account.home_network".to_owned(),
                target.clone(),
                json!({ "on": true })
            ),
            (
                "account.home_network".to_owned(),
                target,
                json!({ "on": false })
            ),
        ]
    );
}

#[tokio::test]
async fn only_root_sets_home_network() {
    let Some((db_url, _gotrue, state)) = setup("only_root_sets_home_network").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let (other, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let uri = format!("/manage/verwaltung/konten/{other}/heimnetz");

    // A user session: 404, like every administration route.
    let b = browser(user);
    let (status, _) = send(&app, b.post(&uri, &[("on", "1")])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let own = format!("/manage/verwaltung/konten/{user}/heimnetz");
    let (status, _) = send(&app, b.post(&own, &[("on", "1")])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!home_network_of(&state, other).await);
    assert!(!home_network_of(&state, user).await);
    assert!(audit_rows(&state.db, user).await.is_empty());

    // Root without the CSRF token: refused.
    let admin = root_admin(&state.db).await;
    let request = Request::post(&uri)
        .header(header::COOKIE, &admin.browser().cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form(&[("on", "1")])))
        .unwrap();
    let (status, _) = send(&app, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!home_network_of(&state, other).await);
    assert!(admin.audit(&state.db).await.is_empty());

    // Unknown account: 404 for Root as well.
    let unknown = format!(
        "/manage/verwaltung/konten/{}/heimnetz",
        uuid::Uuid::new_v4()
    );
    let (status, _) = send(&app, admin.browser().post(&unknown, &[("on", "1")])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// Mediathek source
// ---------------------------------------------------------------------------

/// The TMDB keys of the shared test database this test takes away (every
/// profile's and Root's standard key), as whole rows, so they can be put
/// back as they were.
struct SavedTmdbKeys {
    profiles: Vec<serde_json::Value>,
    standard: Vec<serde_json::Value>,
}

async fn delete_mediathek_source(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.sources WHERE type = 'mediathek'")
        .execute(pool)
        .await
        .unwrap();
}

/// Deletes the Mediathek source and takes away every TMDB key (the hint
/// only shows without any); returns them for [`restore_tmdb_keys`].
async fn take_tmdb_keys(db_url: &str, pool: &PgPool) -> SavedTmdbKeys {
    delete_mediathek_source(pool).await;
    let admin = common::admin_pool(db_url).await;
    let profiles: Vec<serde_json::Value> = sqlx::query_scalar(
        "DELETE FROM public.provider_credentials p WHERE provider = 'tmdb'
         RETURNING to_jsonb(p)",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    admin.close().await;
    let standard: Vec<serde_json::Value> = sqlx::query_scalar(
        "DELETE FROM tivio.integration_standard_keys k WHERE provider = 'tmdb'
         RETURNING to_jsonb(k)",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    SavedTmdbKeys { profiles, standard }
}

/// Removes the TMDB key the test gave `user`.
async fn remove_tmdb_key_of(db_url: &str, user: UserId) {
    let admin = common::admin_pool(db_url).await;
    sqlx::query("DELETE FROM public.provider_credentials WHERE provider = 'tmdb' AND user_id = $1")
        .bind(user)
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}

/// Puts back what [`take_tmdb_keys`] took.
async fn restore_tmdb_keys(db_url: &str, pool: &PgPool, saved: SavedTmdbKeys) {
    let admin = common::admin_pool(db_url).await;
    for row in saved.profiles {
        sqlx::query(
            "INSERT INTO public.provider_credentials
             SELECT * FROM jsonb_populate_record(NULL::public.provider_credentials, $1)",
        )
        .bind(row)
        .execute(&admin)
        .await
        .unwrap();
    }
    admin.close().await;
    for row in saved.standard {
        sqlx::query(
            "INSERT INTO tivio.integration_standard_keys
             SELECT * FROM jsonb_populate_record(NULL::tivio.integration_standard_keys, $1)",
        )
        .bind(row)
        .execute(pool)
        .await
        .unwrap();
    }
}

/// One function: only one Mediathek source can exist per database.
#[tokio::test]
async fn mediathek_source_is_managed_by_root() {
    let Some((db_url, _gotrue, state)) = setup("mediathek_source_is_managed_by_root").await else {
        return;
    };
    let _lock = SUBMISSIONS.lock().await;
    let admin = root_admin(&state.db).await;
    let a = admin.browser();
    let app = app(state.clone());
    let saved = take_tmdb_keys(&db_url, &state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    let (bea, _) = common::create_user(&db_url).await;
    let u = browser(user);
    let list = "/manage/verwaltung/quellen";
    let add = "/manage/verwaltung/quellen/mediathek";

    // Root sees the add button, an account gets 404 for page and route.
    let (_, html) = send(&app, a.get(list)).await;
    assert!(html.contains("data-mediathek-add"), "{html}");
    let (status, _) = send(&app, u.get(list)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&app, u.post(add, &[])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // CSRF like every form: without the token nothing is created.
    let no_csrf = Request::post(add)
        .header(header::COOKIE, &a.cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::empty())
        .unwrap();
    let (status, _) = send(&app, no_csrf).await;
    assert!(!status.is_success() && !status.is_redirection(), "{status}");
    let count = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tivio.sources WHERE type = 'mediathek'")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(count(state.db.clone()).await, 0);

    // Creating: redirect to the source, audit entry, the button is gone.
    let response = app.clone().oneshot(a.post(add, &[])).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let source_url = location(&response).to_owned();
    assert_eq!(count(state.db.clone()).await, 1);
    let audit = admin.audit(&state.db).await;
    assert!(
        audit
            .iter()
            .any(|(action, _, details)| action == "source.create" && details["type"] == "mediathek"),
        "{audit:?}"
    );
    let (_, html) = send(&app, a.get(list)).await;
    assert!(!html.contains("data-mediathek-add"), "{html}");
    assert!(html.contains("Mediathek"), "{html}");
    // A second one is not created (the form is gone; a direct post is idempotent).
    let response = app.clone().oneshot(a.post(add, &[])).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(count(state.db.clone()).await, 1);

    // Source page: status card instead of address and connection test.
    let (status, html) = send(&app, a.get(&source_url)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("data-mediathek-status"), "{html}");
    assert!(html.contains("Noch nicht geladen"), "{html}");
    assert!(!html.contains("/test\""), "{html}");
    assert!(!html.contains("name=\"public_url\""), "{html}");
    assert!(!html.contains("name=\"password\""), "{html}");
    assert!(html.contains("name=\"label\""), "{html}");
    // TMDB hint without any key.
    assert!(
        html.contains("Ohne TMDB-Schlüssel liefert die Mediathek keine Filme"),
        "{html}"
    );

    // Loaded list: date and number of entries; error text.
    state
        .mediathek_index
        .set_status_for_test(tivio::mediathek::index::MediathekStatus {
            loaded_at: Some(jiff::Timestamp::now()),
            list_created: Some("13.12.2026, 21:11".to_owned()),
            entries: 1234,
            last_error: Some("Die Filmliste ist nicht erreichbar".to_owned()),
        });
    let (_, html) = send(&app, a.get(&source_url)).await;
    assert!(
        html.contains("Filmliste vom 13.12.2026, 21:11, 1234 Einträge"),
        "{html}"
    );
    assert!(
        html.contains("Die Filmliste ist nicht erreichbar"),
        "{html}"
    );
    state
        .mediathek_index
        .set_status_for_test(Default::default());

    // A key of any profile removes the hint.
    common::set_tmdb_key(&db_url, user, 1, "k").await;
    let (_, html) = send(&app, a.get(&source_url)).await;
    assert!(!html.contains("Ohne TMDB-Schlüssel"), "{html}");
    remove_tmdb_key_of(&db_url, user).await;
    // So does TMDB_API_KEY of the server.
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.tmdb_api_key = Some("server-key".to_owned());
    let keyed = common::set_up(tivio::AppState::new(config, state.db.clone()));
    let keyed_app = tivio::app(keyed, web::routes());
    let (_, html) = send(&keyed_app, a.get(&source_url)).await;
    assert!(!html.contains("Ohne TMDB-Schlüssel"), "{html}");

    // A further access: a label only.
    let (status, _) = send(
        &app,
        a.post(&format!("{source_url}/zugaenge"), &[("label", "Familie")]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let source_id: uuid::Uuid = source_url.rsplit('/').next().unwrap().parse().unwrap();
    assert_eq!(
        access_labels(&state.db, source_id).await,
        ["Familie", "Mediathek"]
    );
    let (status, html) = send(
        &app,
        a.post(&format!("{source_url}/zugaenge"), &[("label", "Familie")]),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("role=\"alert\""), "{html}");
    let audit = admin.audit(&state.db).await;
    assert!(audit.iter().any(|(action, _, _)| action == "access.create"));

    // Granting works like for any source ...
    let access: uuid::Uuid = sqlx::query_scalar(
        "SELECT id FROM tivio.source_accesses WHERE source_id = $1 AND label = 'Familie'",
    )
    .bind(source_id)
    .fetch_one(&state.db)
    .await
    .unwrap();
    let (status, _) = send(
        &app,
        a.post(
            &format!("{source_url}/zugaenge/{access}/vergeben"),
            &[("account", &bea.to_string())],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(holder(&state.db, access).await, Some(Some(bea)));

    // ... but address and credentials are refused with an error, not a 500.
    let (status, html) = send(
        &app,
        a.post(
            &source_url,
            &[("name", "X"), ("public_url", "https://x.example")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("keine Adresse"), "{html}");
    let (status, html) = send(
        &app,
        a.post(
            &format!("{source_url}/zugaenge/{access}"),
            &[("username", "x"), ("password", "y")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("keine Adresse"), "{html}");
    let (status, html) = send(&app, a.post(&format!("{source_url}/test"), &[])).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Noch nicht geladen"), "{html}");

    // Submitting is not offered (it is Root's source: no owner page).
    let (status, _) = send(
        &app,
        u.post(&format!("/manage/quellen/{source_id}/einreichen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Deleting like any source; the button is back.
    let (status, _) = send(&app, a.post(&format!("{source_url}/loeschen"), &[])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(count(state.db.clone()).await, 0);
    let audit = admin.audit(&state.db).await;
    assert!(audit.iter().any(|(action, _, _)| action == "source.delete"));
    let (_, html) = send(&app, a.get(list)).await;
    assert!(html.contains("data-mediathek-add"), "{html}");
    delete_mediathek_source(&state.db).await;
    remove_tmdb_key_of(&db_url, user).await;
    restore_tmdb_keys(&db_url, &state.db, saved).await;
}
