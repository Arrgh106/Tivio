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
use wiremock::matchers::{any, body_json, header as header_is, method, path, query_param};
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
    let gotrue = MockServer::start().await;
    let state = common::state(&db_url, &gotrue.uri()).await;
    Some((db_url, gotrue, state))
}

async fn make_admin(pool: &PgPool, user: UserId) {
    sqlx::query("INSERT INTO tivio.instance_admins (user_id) VALUES ($1)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

async fn admin_user(db_url: &str, pool: &PgPool) -> UserId {
    let (admin, _) = common::create_user(db_url).await;
    make_admin(pool, admin).await;
    admin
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

async fn is_admin(pool: &PgPool, user: UserId) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tivio.instance_admins WHERE user_id = $1)")
        .bind(user)
        .fetch_one(pool)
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

    for uri in [
        "/manage/verwaltung",
        "/manage/verwaltung/quellen",
        "/manage/verwaltung/protokoll",
        "/manage/verwaltung/protokoll?seite=2",
    ] {
        let (status, _) = send(&app, b.get(uri)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri}");
    }
    let posts = [
        "/manage/verwaltung/konten".to_owned(),
        format!("/manage/verwaltung/konten/{other}/reset-link"),
        format!("/manage/verwaltung/konten/{other}/sperren"),
        format!("/manage/verwaltung/konten/{other}/entsperren"),
        format!("/manage/verwaltung/konten/{other}/loeschen"),
        format!("/manage/verwaltung/admins/{other}"),
        format!("/manage/verwaltung/admins/{other}/entziehen"),
        format!("/manage/verwaltung/admins/{user}"),
    ];
    for uri in &posts {
        let (status, _) = send(
            &app,
            b.post(uri, &[("email", "x@tivio.test"), ("display_name", "X")]),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "POST {uri}");
    }
    assert!(!is_admin(&state.db, user).await);
    assert!(audit_rows(&state.db, user).await.is_empty());

    // The admin navigation is not shown either.
    let (_, html) = send(&app, b.get("/manage")).await;
    assert!(!html.contains("/manage/verwaltung"), "{html}");

    // Positive control: an admin gets the pages.
    let admin = admin_user(&db_url, &state.db).await;
    let a = browser(admin);
    for uri in [
        "/manage/verwaltung",
        "/manage/verwaltung/quellen",
        "/manage/verwaltung/protokoll",
    ] {
        let (status, _) = send(&app, a.get(uri)).await;
        assert_eq!(status, StatusCode::OK, "admin GET {uri}");
    }
    // Unknown or malformed account ids are 404 for admins as well.
    for uri in [
        format!("/manage/verwaltung/konten/{}/sperren", uuid::Uuid::new_v4()),
        "/manage/verwaltung/konten/kaputt/sperren".to_owned(),
    ] {
        let (status, _) = send(&app, a.post(&uri, &[])).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "admin POST {uri}");
    }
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
    let admin = admin_user(&db_url, &state.db).await;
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
    let a = browser(admin);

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
    assert_eq!(meta, (Some("Oma Inge".to_owned()), Some(admin)));

    // Neither the list nor the audit log keeps the token.
    let (status, list) = send(&app, a.get("/manage/verwaltung")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.contains("Oma Inge"), "{list}");
    assert!(list.contains(&email), "{list}");
    assert!(
        list.contains(&format!("/manage/konten/{created}/profile")),
        "{list}"
    );
    assert!(!list.contains(token), "{list}");
    let rows = audit_rows(&state.db, admin).await;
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
    let rows = audit_rows(&state.db, admin).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1].0, "account.reset_link");
    assert!(!rows[1].2.to_string().contains(token), "{rows:?}");
}

#[tokio::test]
async fn create_account_validates_and_compensates() {
    let Some((db_url, gotrue, state)) = setup("create_account_validates_and_compensates").await
    else {
        return;
    };
    let admin = admin_user(&db_url, &state.db).await;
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
    let a = browser(admin);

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
    assert!(audit_rows(&state.db, admin).await.is_empty());
}

#[tokio::test]
async fn create_account_existing_email_is_refused() {
    let Some((db_url, gotrue, state)) = setup("create_account_existing_email_is_refused").await
    else {
        return;
    };
    let admin = admin_user(&db_url, &state.db).await;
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
        browser(admin).post(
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
    let actor = Actor {
        user_id: owner,
        is_admin: false,
    };
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        owner,
        NewSource {
            kind: SourceType::Plex,
            name: "Wohnzimmer".to_owned(),
            internal_url: Some(plex.uri()),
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
    let admin = admin_user(&db_url, &state.db).await;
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
    let a = browser(admin);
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
    assert_eq!(location(&response), "/manage/verwaltung");

    // Add-on empty, the account's session ends at its next request.
    assert_eq!(stream_count(&app, &key).await, 0);
    let response = app.clone().oneshot(u.get("/manage")).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    let (_, list) = send(&app, a.get("/manage/verwaltung")).await;
    assert!(list.contains("Gesperrt"), "{list}");

    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/konten/{user}/entsperren"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(stream_count(&app, &key).await, 2);

    let actions: Vec<String> = audit_rows(&state.db, admin)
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
    let admin = admin_user(&db_url, &state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let a = browser(admin);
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
    assert!(audit_rows(&state.db, admin).await.is_empty());

    // Banning yourself is refused before GoTrue is asked.
    let (status, _) = send(
        &app,
        a.post(&format!("/manage/verwaltung/konten/{admin}/sperren"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

// ---------------------------------------------------------------------------
// Deleting accounts, admin rights
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cannot_delete_last_admin() {
    let Some((db_url, gotrue, state)) = setup("cannot_delete_last_admin").await else {
        return;
    };
    let admin = admin_user(&db_url, &state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    Mock::given(method("DELETE"))
        .and(path(format!("/admin/users/{admin}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&gotrue)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/admin/users/{user}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(state.clone());
    let a = browser(admin);

    // Your own account: never.
    let (status, html) = send(
        &app,
        a.post(&format!("/manage/verwaltung/konten/{admin}/loeschen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        html.contains("Das eigene Konto kann nicht gelöscht werden."),
        "{html}"
    );

    // Another account: deleted in GoTrue (auth.users cascades), audited.
    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/konten/{user}/loeschen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let rows = audit_rows(&state.db, admin).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].0.as_str(), rows[0].1.clone()),
        ("account.delete", format!("account:{user}"))
    );

    // The last-admin guard, with every other admin gone (inside a transaction
    // that is rolled back, the test database is shared).
    let mut tx = state.db.begin().await.unwrap();
    // Lock the table first: tests running in parallel insert and delete
    // admin rows; deleting row by row against them could deadlock (40P01).
    sqlx::query("LOCK TABLE tivio.instance_admins IN EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.instance_admins WHERE user_id <> $1")
        .bind(admin)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        db::ensure_other_admin(&mut tx, admin).await,
        Err(db::Error::LastAdmin)
    ));
    let me = Actor {
        user_id: admin,
        is_admin: true,
    };
    assert!(matches!(
        db::revoke_admin_in(&mut tx, &me, admin).await,
        Err(db::Error::LastAdmin)
    ));
    // A second admin lifts it.
    sqlx::query("INSERT INTO tivio.instance_admins (user_id) VALUES ($1)")
        .bind(user_for_tx(&db_url).await)
        .execute(&mut *tx)
        .await
        .unwrap();
    db::ensure_other_admin(&mut tx, admin).await.unwrap();
    tx.rollback().await.unwrap();
}

async fn user_for_tx(db_url: &str) -> UserId {
    common::create_user(db_url).await.0
}

#[tokio::test]
async fn grant_and_revoke_admin() {
    let Some((db_url, gotrue, state)) = setup("grant_and_revoke_admin").await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&gotrue)
        .await;
    let admin = admin_user(&db_url, &state.db).await;
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let a = browser(admin);

    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/admins/{user}"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(is_admin(&state.db, user).await);
    let granted_by: Option<UserId> =
        sqlx::query_scalar("SELECT granted_by FROM tivio.instance_admins WHERE user_id = $1")
            .bind(user)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(granted_by, Some(admin));
    // The new admin sees the pages.
    let (status, _) = send(&app, browser(user).get("/manage/verwaltung")).await;
    assert_eq!(status, StatusCode::OK);

    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/admins/{user}/entziehen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!is_admin(&state.db, user).await);

    // Revoking your own right while another admin exists: allowed, and the
    // admin pages are gone for you right away.
    let (second, _) = common::create_user(&db_url).await;
    make_admin(&state.db, second).await;
    let response = app
        .clone()
        .oneshot(a.post(&format!("/manage/verwaltung/admins/{admin}/entziehen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage");
    let (status, _) = send(&app, a.get("/manage/verwaltung")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let actions: Vec<(String, String)> = audit_rows(&state.db, admin)
        .await
        .into_iter()
        .map(|r| (r.0, r.1))
        .collect();
    assert_eq!(
        actions,
        [
            ("admin.grant".to_owned(), format!("account:{user}")),
            ("admin.revoke".to_owned(), format!("account:{user}")),
            ("admin.revoke".to_owned(), format!("account:{admin}")),
        ]
    );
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
    let admin = admin_user(&db_url, &state.db).await;
    let (owner, owner_email) = common::create_user(&db_url).await;
    let actor = Actor {
        user_id: owner,
        is_admin: false,
    };
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &actor,
        owner,
        NewSource {
            kind: SourceType::Xtream,
            name: "Anbieter <TV>".to_owned(),
            internal_url: Some("http://10.1.2.3:8080".to_owned()),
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
    let (status, html) = send(&app, browser(admin).get("/manage/verwaltung/quellen")).await;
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
    let Some((db_url, _gotrue, state)) = setup("audit_log_is_paged_and_escaped").await else {
        return;
    };
    let admin = admin_user(&db_url, &state.db).await;
    let me = Actor {
        user_id: admin,
        is_admin: true,
    };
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
    let a = browser(admin);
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
    let admin = admin_user(&db_url, &state.db).await;
    let (owner, _) = common::create_user(&db_url).await;
    let (recipient, _) = common::create_user(&db_url).await;
    let plex = plex_server("TOK-OFFER").await;
    let owner_actor = Actor {
        user_id: owner,
        is_admin: false,
    };
    let recipient_actor = Actor {
        user_id: recipient,
        is_admin: false,
    };
    let source = db::create_source(
        &state.db,
        &common::SECRET_KEY,
        &owner_actor,
        owner,
        NewSource {
            kind: SourceType::Plex,
            name: "Geteilt".to_owned(),
            internal_url: Some(plex.uri()),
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
    let admin_actor = Actor {
        user_id: admin,
        is_admin: true,
    };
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
        .oneshot(browser(admin).post(&format!("/manage/verwaltung/konten/{owner}/loeschen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // The cascade took the assignments; the recipient's managed rows and
    // keys followed.
    assert_eq!(managed_addon(&state.db, recipient).await, (0, 0));
    let actions: Vec<String> = audit_rows(&state.db, admin)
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
    let admin = admin_user(&db_url, &state.db).await;
    let me = Actor {
        user_id: admin,
        is_admin: true,
    };
    let superuser = common::admin_pool(&db_url).await;
    // Winter: 23:30 UTC is already the next day in Berlin.
    sqlx::query("UPDATE auth.users SET created_at = '2025-01-04T23:30:00Z' WHERE id = $1")
        .bind(admin)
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
    let a = browser(admin);
    let (status, html) = send(&app, a.get("/manage/verwaltung")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("05.01.2025"), "{html}");
    let (status, html) = send(&app, a.get("/manage/verwaltung/protokoll")).await;
    assert_eq!(status, StatusCode::OK);
    let row = &html[html.find(&action).map(|i| i.saturating_sub(600)).unwrap()..];
    assert!(row.contains("01.07.2025, 12:15:30"), "{row}");
    assert!(!html.contains("UTC"), "{html}");
}
