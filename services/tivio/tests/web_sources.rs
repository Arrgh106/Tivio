mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::PgPool;
use tivio::db::{
    self, AccessCredential, AccessState, AccessView, Actor, Credential, ProfileRef, SourceSecret,
    SourceStatus, SourceType,
};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PUBLIC_URL: &str = "https://tivio.example";

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
}

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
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

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
        self.post_with_csrf(uri, &self.csrf, fields)
    }

    fn post_with_csrf(&self, uri: &str, csrf: &str, fields: &[(&str, &str)]) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", csrf);
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap()
    }

    /// An htmx request: CSRF token in the header, empty body.
    fn htmx_post(&self, uri: &str) -> Request<Body> {
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .header("hx-request", "true")
            .body(Body::empty())
            .unwrap()
    }
}

async fn setup(test: &str) -> Option<(String, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    common::only_tivio_off(&db_url).await;
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    Some((db_url, state))
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn actor(user_id: UserId) -> Actor {
    Actor::User(user_id)
}

async fn set_display_name(pool: &PgPool, user: UserId, name: &str) {
    sqlx::query("INSERT INTO tivio.accounts_meta (user_id, display_name) VALUES ($1, $2)")
        .bind(user)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
}

async fn get(app: &Router, b: &Browser, uri: &str) -> String {
    let response = app.clone().oneshot(b.get(uri)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    body_text(response).await
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    (status, body_text(response).await)
}

/// Creates a source through the form and returns its id.
async fn create(app: &Router, b: &Browser, fields: &[(&str, &str)]) -> uuid::Uuid {
    let response = app
        .clone()
        .oneshot(b.post("/manage/quellen/neu", fields))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{fields:?}");
    let target = location(&response).to_owned();
    let id = target
        .strip_prefix("/manage/quellen/")
        .expect("redirect to the edit page");
    uuid::Uuid::parse_str(id).unwrap()
}

async fn xtream_source(app: &Router, b: &Browser, url: &str) -> uuid::Uuid {
    create(
        app,
        b,
        &[
            ("kind", "xtream"),
            ("name", "IPTV Anbieter"),
            ("public_url", url),
        ],
    )
    .await
}

async fn plex_source(app: &Router, b: &Browser, name: &str, url: &str) -> uuid::Uuid {
    create(
        app,
        b,
        &[("kind", "plex"), ("name", name), ("public_url", url)],
    )
    .await
}

/// Adds an access straight in the database (no server needed).
async fn db_access(
    pool: &PgPool,
    owner: UserId,
    source: uuid::Uuid,
    label: &str,
    credential: AccessCredential,
) -> uuid::Uuid {
    db::create_access(
        pool,
        &common::SECRET_KEY,
        &actor(owner),
        source,
        label,
        &credential,
    )
    .await
    .unwrap()
}

fn plex_token(token: &str) -> AccessCredential {
    AccessCredential::Plex {
        token: token.to_owned(),
    }
}

async fn accesses(pool: &PgPool, owner: UserId, source: uuid::Uuid) -> Vec<AccessView> {
    db::list_accesses(pool, &actor(owner), source)
        .await
        .unwrap()
}

async fn status_of(pool: &PgPool, source: uuid::Uuid) -> SourceStatus {
    sqlx::query_scalar("SELECT status FROM tivio.sources WHERE id = $1")
        .bind(source)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn secret(pool: &PgPool, owner: UserId, id: uuid::Uuid) -> Option<SourceSecret> {
    let kind: SourceType = sqlx::query_scalar("SELECT type FROM tivio.sources WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    let plain = db::source_secret(pool, &common::SECRET_KEY, &actor(owner), id)
        .await
        .unwrap()?;
    SourceSecret::parse(kind, &plain).unwrap()
}

async fn audit_actions(pool: &PgPool, actor: UserId) -> Vec<String> {
    sqlx::query_scalar("SELECT action FROM tivio.audit_log WHERE actor_user_id = $1 ORDER BY id")
        .bind(actor)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn audit_details(pool: &PgPool, actor: UserId) -> String {
    let details: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT details FROM tivio.audit_log WHERE actor_user_id = $1")
            .bind(actor)
            .fetch_all(pool)
            .await
            .unwrap();
    serde_json::Value::Array(details).to_string()
}

async fn assignment(
    pool: &PgPool,
    source: uuid::Uuid,
    user: UserId,
    index: i16,
) -> Option<Credential> {
    let assignments = db::assignments_for_profile(
        pool,
        &common::SECRET_KEY,
        ProfileRef {
            user_id: user,
            profile_index: index,
        },
    )
    .await
    .unwrap();
    assignments
        .into_iter()
        .find(|a| a.source.id == source)
        .map(|a| a.credential)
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

/// Root accepts `source` of `owner` and grants `access` to `to`.
async fn accept_and_grant(
    pool: &PgPool,
    owner: UserId,
    source: uuid::Uuid,
    access: uuid::Uuid,
    to: UserId,
) {
    db::submit_source(pool, PUBLIC_URL, &actor(owner), source)
        .await
        .unwrap();
    db::accept_source(pool, PUBLIC_URL, &Actor::Root, source)
        .await
        .unwrap();
    db::grant_access(pool, &Actor::Root, access, to)
        .await
        .unwrap();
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

// ---------------------------------------------------------------------------
// Source form
// ---------------------------------------------------------------------------

#[tokio::test]
async fn source_form_keeps_no_xtream_login_and_never_prefills_secrets() {
    let Some((db_url, state)) =
        setup("source_form_keeps_no_xtream_login_and_never_prefills_secrets").await
    else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    // The new-source form asks for no Xtream login any more.
    let html = get(&app, &b, "/manage/quellen/neu").await;
    assert!(!html.contains(r#"name="xtream_username""#), "{html}");
    assert!(!html.contains(r#"name="xtream_password""#), "{html}");
    assert!(html.contains(r#"name="admin_key""#), "{html}");

    // A login sent along anyway is not stored on the source.
    let xtream = create(
        &app,
        &b,
        &[
            ("kind", "xtream"),
            ("name", "IPTV Anbieter"),
            ("public_url", "http://iptv.example:8080"),
            ("xtream_username", "xt-user-geheim"),
            ("xtream_password", "xt-pass-geheim"),
        ],
    )
    .await;
    assert_eq!(secret(&state.db, user, xtream).await, None);
    let jellyfin = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin Keller"),
            ("public_url", "https://jelly.example"),
            ("admin_key", "jf-admin-geheim"),
        ],
    )
    .await;
    // The admin key is optional.
    let without_key = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin ohne Schlüssel"),
            ("public_url", "https://jelly2.example"),
        ],
    )
    .await;
    assert_eq!(secret(&state.db, user, without_key).await, None);

    for id in [xtream, jellyfin] {
        let html = get(&app, &b, &format!("/manage/quellen/{id}")).await;
        for secret in ["xt-user-geheim", "xt-pass-geheim", "jf-admin-geheim"] {
            assert!(!html.contains(secret), "{secret} in {html}");
        }
        assert!(!html.contains(r#"name="xtream_password""#), "{html}");
    }
    let html = get(&app, &b, &format!("/manage/quellen/{jellyfin}")).await;
    assert!(html.contains("Unverändert lassen"), "{html}");

    // Editing an Xtream source does not store a login either.
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{xtream}"),
            &[
                ("name", "IPTV neu"),
                ("public_url", "http://iptv.example:8080"),
                ("xtream_username", "neu"),
                ("xtream_password", "neues-passwort"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(secret(&state.db, user, xtream).await, None);
    // An empty admin key keeps the stored one.
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{jellyfin}"),
            &[
                ("name", "Jellyfin Keller"),
                ("public_url", "https://jelly.example"),
                ("admin_key", ""),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        secret(&state.db, user, jellyfin).await,
        Some(SourceSecret::JellyfinAdmin {
            admin_key: "jf-admin-geheim".to_owned(),
        })
    );

    assert_eq!(
        audit_actions(&state.db, user).await,
        [
            "source.create",
            "source.create",
            "source.create",
            "source.update",
            "source.update"
        ]
    );
    let details = audit_details(&state.db, user).await;
    for secret in [
        "xt-user-geheim",
        "xt-pass-geheim",
        "jf-admin-geheim",
        "neues-passwort",
    ] {
        assert!(!details.contains(secret), "{details}");
    }
}

#[tokio::test]
async fn create_validates_and_delete_removes() {
    let Some((db_url, state)) = setup("create_validates_and_delete_removes").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    let html = get(&app, &b, "/manage/quellen/neu").await;
    assert!(html.contains(r#"value="jellyfin""#) && html.contains(r#"value="xtream""#));

    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/quellen/neu",
            &[
                ("kind", "m3u"),
                ("name", "Liste"),
                ("public_url", "https://m3u.example"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    for fields in [
        vec![
            ("kind", "plex"),
            ("name", " "),
            ("public_url", "https://plex.example"),
        ],
        vec![
            ("kind", "plex"),
            ("name", "Plex"),
            ("public_url", "https://user:pw@plex.example"),
        ],
        vec![
            ("kind", "plex"),
            ("name", "Plex"),
            ("public_url", "ftp://plex.example"),
        ],
        vec![
            ("kind", "plex"),
            ("name", "Plex"),
            ("public_url", "https://plex.example"),
            ("internal_url", "kein url"),
        ],
    ] {
        let response = app
            .clone()
            .oneshot(b.post("/manage/quellen/neu", &fields))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{fields:?}"
        );
        let html = body_text(response).await;
        assert!(!html.contains("user:pw"), "{html}");
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE owner_user_id = $1")
            .bind(user)
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(count, 0);

    let id = xtream_source(&app, &b, "https://x.example").await;
    let access = db_access(
        &state.db,
        user,
        id,
        "Wohnzimmer",
        AccessCredential::Xtream {
            username: "u".to_owned(),
            password: "p".to_owned(),
        },
    )
    .await;
    db::grant_access(&state.db, &actor(user), access, user)
        .await
        .unwrap();
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{id}/profile/1"),
            &[("access", &access.to_string())],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(assignment(&state.db, id, user, 1).await.is_some());
    let html = get(&app, &b, "/manage/quellen").await;
    assert!(html.contains("IPTV Anbieter"), "{html}");

    let response = app
        .clone()
        .oneshot(b.post(&format!("/manage/quellen/{id}/loeschen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/quellen");
    assert!(
        db::get_source_for(&state.db, &actor(user), id)
            .await
            .unwrap()
            .is_none()
    );
    let managed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.addons WHERE user_id = $1 AND managed_by = 'tivio'",
    )
    .bind(user)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(managed, 0);
    assert_eq!(
        audit_actions(&state.db, user).await,
        [
            "source.create",
            "source.assign",
            "access.grant_dropped",
            "source.delete"
        ]
    );
}

// ---------------------------------------------------------------------------
// Owner's view: status, accesses, grants
// ---------------------------------------------------------------------------

#[tokio::test]
async fn owner_sees_status_and_access_states_without_recipients() {
    let Some((db_url, state)) =
        setup("owner_sees_status_and_access_states_without_recipients").await
    else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let (b_user, b_email) = common::create_user(&db_url).await;
    let (_adm, adm_email) = common::create_user(&db_url).await;
    set_display_name(&state.db, b_user, "Familie Empfänger").await;
    let app = app(state.clone());
    let owner = browser(a);

    let id = plex_source(&app, &owner, "Plex Familie", "https://plex.example").await;
    let free = db_access(&state.db, a, id, "frei-zugang", plex_token("t1")).await;
    let mine = db_access(&state.db, a, id, "mein-zugang", plex_token("t2")).await;
    let given = db_access(&state.db, a, id, "gast-zugang", plex_token("t3")).await;
    db::grant_access(&state.db, &actor(a), mine, a)
        .await
        .unwrap();
    accept_and_grant(&state.db, a, id, given, b_user).await;

    let html = get(&app, &owner, &format!("/manage/quellen/{id}")).await;
    assert!(html.contains(r#"data-status="accepted""#), "{html}");
    for (access, state) in [(free, "free"), (mine, "mine"), (given, "distributed")] {
        assert!(
            html.contains(&format!(r#"data-access="{access}" data-state="{state}""#)),
            "{access} {state}: {html}"
        );
    }
    assert!(html.contains("An dich vergeben"), "{html}");
    assert!(html.contains("Verteilt"), "{html}");
    assert!(html.contains("Frei"), "{html}");
    for leak in [
        b_email.as_str(),
        "Familie Empfänger",
        &db::mask_email(&b_email),
        &b_user.to_string(),
        adm_email.as_str(),
        "t1",
        "t2\"",
    ] {
        assert!(!html.contains(leak), "{leak} in {html}");
    }

    // The list shows the status and the number of accesses.
    let html = get(&app, &owner, "/manage/quellen").await;
    assert!(html.contains(r#"data-status="accepted""#), "{html}");
    assert!(html.contains("Angenommen"), "{html}");
    assert!(!html.contains(&b_email), "{html}");
    assert!(!html.contains("Familie Empfänger"), "{html}");
}

#[tokio::test]
async fn grant_to_me_revoke_and_delete_accesses() {
    let Some((db_url, state)) = setup("grant_to_me_revoke_and_delete_accesses").await else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let (b_user, b_email) = common::create_user(&db_url).await;
    set_display_name(&state.db, b_user, "Familie Empfänger").await;
    insert_profile(&state.db, b_user, 1, "Ben").await;
    let app = app(state.clone());
    let owner = browser(a);
    let id = plex_source(&app, &owner, "Plex", "https://plex.example").await;
    let first = db_access(&state.db, a, id, "eins", plex_token("t1")).await;
    let base = format!("/manage/quellen/{id}/zugaenge/{first}");

    // Free: the page offers "grant to me".
    let html = get(&app, &owner, &format!("/manage/quellen/{id}")).await;
    assert!(
        html.contains(&format!(r#"action="{base}/vergeben""#)),
        "{html}"
    );
    let response = app
        .clone()
        .oneshot(owner.post(&format!("{base}/vergeben"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/manage/quellen/{id}"));
    assert_eq!(accesses(&state.db, a, id).await[0].state, AccessState::Mine);
    let html = get(&app, &owner, &format!("/manage/quellen/{id}")).await;
    assert!(
        html.contains(&format!(r#"action="{base}/zuruecknehmen""#)),
        "{html}"
    );
    // Use it in profile 1, then take the grant back: the assignment goes.
    let response = app
        .clone()
        .oneshot(owner.post(
            &format!("/manage/quellen/{id}/profile/1"),
            &[("access", &first.to_string())],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(assignment(&state.db, id, a, 1).await.is_some());
    let response = app
        .clone()
        .oneshot(owner.post(&format!("{base}/zuruecknehmen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(accesses(&state.db, a, id).await[0].state, AccessState::Free);
    assert!(assignment(&state.db, id, a, 1).await.is_none());

    // An access the admin gave to another account: "grant to me" is a
    // conflict with a message, never a move, and never names the holder.
    let given = db_access(&state.db, a, id, "zwei", plex_token("t2")).await;
    accept_and_grant(&state.db, a, id, given, b_user).await;
    let (status, html) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{id}/zugaenge/{given}/vergeben"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        html.contains("schon an ein anderes Konto vergeben"),
        "{html}"
    );
    assert!(!html.contains(&b_email) && !html.contains("Familie Empfänger"));
    let views = db::list_accesses(&state.db, &Actor::Root, id)
        .await
        .unwrap();
    let held = views.iter().find(|v| v.id == given).unwrap();
    assert_eq!(held.granted_to, Some(b_user));
    // Taking back a foreign grant is not the owner's business.
    let (status, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{id}/zugaenge/{given}/zuruecknehmen"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The owner may delete even a distributed access: B's assignment goes.
    db::assign_profile(
        &state.db,
        PUBLIC_URL,
        &actor(b_user),
        ProfileRef {
            user_id: b_user,
            profile_index: 1,
        },
        given,
    )
    .await
    .unwrap();
    assert!(assignment(&state.db, id, b_user, 1).await.is_some());
    let response = app
        .clone()
        .oneshot(owner.post(
            &format!("/manage/quellen/{id}/zugaenge/{given}/loeschen"),
            &[],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(assignment(&state.db, id, b_user, 1).await.is_none());
    let left: Vec<uuid::Uuid> = accesses(&state.db, a, id)
        .await
        .into_iter()
        .map(|v| v.id)
        .collect();
    assert_eq!(left, [first]);

    // An access of another source is not reachable through this one.
    let other = plex_source(&app, &owner, "Plex 2", "https://plex2.example").await;
    let (status, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{other}/zugaenge/{first}/loeschen"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(accesses(&state.db, a, id).await.len(), 1);

    let actions = audit_actions(&state.db, a).await;
    assert_eq!(
        actions,
        [
            "source.create",
            "access.grant",
            "source.assign",
            "access.grant_dropped",
            "access.grant_dropped",
            "access.delete",
            "source.create",
        ],
        "{actions:?}"
    );
}

#[tokio::test]
async fn submit_and_withdraw_follow_the_status() {
    let Some((db_url, state)) = setup("submit_and_withdraw_follow_the_status").await else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let (b_user, _) = common::create_user(&db_url).await;
    let (adm, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let owner = browser(a);
    let id = plex_source(&app, &owner, "Plex", "https://plex.example").await;
    let page = format!("/manage/quellen/{id}");
    let submit = format!(r#"action="/manage/quellen/{id}/einreichen""#);
    let withdraw = format!(r#"action="/manage/quellen/{id}/zurueckziehen""#);

    // Private: submit only.
    let html = get(&app, &owner, &page).await;
    assert!(html.contains(r#"data-status="private""#), "{html}");
    assert!(
        html.contains(&submit) && !html.contains(&withdraw),
        "{html}"
    );
    let response = app
        .clone()
        .oneshot(owner.post(&format!("{page}/einreichen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), page);
    assert_eq!(status_of(&state.db, id).await, SourceStatus::Submitted);

    // Submitted: withdraw only; a second submit changes nothing.
    let html = get(&app, &owner, &page).await;
    assert!(html.contains(r#"data-status="submitted""#), "{html}");
    assert!(
        !html.contains(&submit) && html.contains(&withdraw),
        "{html}"
    );
    let (status, _) = send(&app, owner.post(&format!("{page}/einreichen"), &[])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let response = app
        .clone()
        .oneshot(owner.post(&format!("{page}/zurueckziehen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(status_of(&state.db, id).await, SourceStatus::Private);

    // Accepted with a grant to B: withdrawing drops it (Review Focus 1).
    let access = db_access(&state.db, a, id, "gast", plex_token("t")).await;
    accept_and_grant(&state.db, a, id, access, b_user).await;
    let html = get(&app, &owner, &page).await;
    assert!(html.contains(r#"data-status="accepted""#), "{html}");
    assert!(
        html.contains(&withdraw) && !html.contains(&submit),
        "{html}"
    );
    let response = app
        .clone()
        .oneshot(owner.post(&format!("{page}/zurueckziehen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(accesses(&state.db, a, id).await[0].state, AccessState::Free);

    // Rejected: submit again.
    db::submit_source(&state.db, PUBLIC_URL, &actor(a), id)
        .await
        .unwrap();
    db::reject_source(&state.db, PUBLIC_URL, &Actor::Root, id)
        .await
        .unwrap();
    let html = get(&app, &owner, &page).await;
    assert!(html.contains(r#"data-status="rejected""#), "{html}");
    assert!(html.contains("Erneut einreichen"), "{html}");
    assert!(
        html.contains(&submit) && !html.contains(&withdraw),
        "{html}"
    );
    let response = app
        .clone()
        .oneshot(owner.post(&format!("{page}/einreichen"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(status_of(&state.db, id).await, SourceStatus::Submitted);
    // Still nothing granted to B after the resubmit.
    assert_eq!(accesses(&state.db, a, id).await[0].state, AccessState::Free);

    let actions = audit_actions(&state.db, a).await;
    assert_eq!(
        actions,
        [
            "source.create",
            "source.submit",
            "source.withdraw",
            // Withdrawing the accepted source dropped the grant to B.
            "access.grant_dropped",
            "source.withdraw",
            "source.submit",
        ],
        "{actions:?}"
    );

    // No account's source is accepted on its own (only Root's are, Task 3):
    // a new source of any other account starts private and is submitted.
    let other_browser = browser(adm);
    let own = plex_source(&app, &other_browser, "Andere-Plex", "https://p.example").await;
    let html = get(&app, &other_browser, &format!("/manage/quellen/{own}")).await;
    assert!(html.contains(r#"data-status="private""#), "{html}");
    let (status, _) = send(
        &app,
        other_browser.post(&format!("/manage/quellen/{own}/einreichen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(status_of(&state.db, own).await, SourceStatus::Submitted);
}

#[tokio::test]
async fn profiles_are_assigned_explicitly_with_own_accesses() {
    let Some((db_url, state)) = setup("profiles_are_assigned_explicitly_with_own_accesses").await
    else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let (c, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, a, 2, "Lea").await;
    let app = app(state.clone());
    let owner = browser(a);
    let id = plex_source(&app, &owner, "Plex", "https://plex.example").await;
    let mine = db_access(&state.db, a, id, "niklas", plex_token("t-niklas")).await;
    let second = db_access(&state.db, a, id, "claudia", plex_token("t-claudia")).await;
    let free = db_access(&state.db, a, id, "frei", plex_token("t-frei")).await;
    for access in [mine, second] {
        db::grant_access(&state.db, &actor(a), access, a)
            .await
            .unwrap();
    }
    let page = format!("/manage/quellen/{id}");

    // Nothing preselected: no checked box, no selected option.
    let html = get(&app, &owner, &page).await;
    assert!(!html.contains("selected"), "{html}");
    assert!(!html.contains("checked"), "{html}");
    assert!(html.contains("Lea"), "{html}");
    // Only accesses granted to the account are offered for profiles.
    let profile_form = html
        .split(&format!(r#"action="{page}/profile/1""#))
        .nth(1)
        .unwrap()
        .split("</form>")
        .next()
        .unwrap();
    assert!(profile_form.contains(&mine.to_string()), "{profile_form}");
    assert!(profile_form.contains(&second.to_string()), "{profile_form}");
    assert!(!profile_form.contains(&free.to_string()), "{profile_form}");

    // Without a choice nothing happens.
    let (status, _) = send(&app, owner.post(&format!("{page}/profile/1"), &[])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    // A free access (not granted to the account) is refused.
    let (status, _) = send(
        &app,
        owner.post(
            &format!("{page}/profile/1"),
            &[("access", &free.to_string())],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    // An access of another account's source is refused (IDOR).
    let foreign_source = plex_source(&app, &browser(c), "Fremd", "https://f.example").await;
    let foreign = db_access(&state.db, c, foreign_source, "fremd", plex_token("tf")).await;
    db::grant_access(&state.db, &actor(c), foreign, c)
        .await
        .unwrap();
    let (status, _) = send(
        &app,
        owner.post(
            &format!("{page}/profile/1"),
            &[("access", &foreign.to_string())],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(assignment(&state.db, id, a, 1).await.is_none());

    // Two profiles, two accesses of the same source.
    for (index, access) in [(1, mine), (2, second)] {
        let response = app
            .clone()
            .oneshot(owner.post(
                &format!("{page}/profile/{index}"),
                &[("access", &access.to_string())],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), page);
    }
    assert_eq!(
        assignment(&state.db, id, a, 1).await,
        Some(Credential(br#"{"token":"t-niklas"}"#.to_vec()))
    );
    assert_eq!(
        assignment(&state.db, id, a, 2).await,
        Some(Credential(br#"{"token":"t-claudia"}"#.to_vec()))
    );
    // The page names the access each profile uses, never its content.
    let html = get(&app, &owner, &page).await;
    assert!(
        html.contains("niklas") && html.contains("claudia"),
        "{html}"
    );
    assert!(!html.contains("t-niklas") && !html.contains("t-claudia"));
    assert!(!html.contains("selected"), "{html}");

    let response = app
        .clone()
        .oneshot(owner.post(&format!("{page}/profile/2"), &[("action", "remove")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(assignment(&state.db, id, a, 2).await.is_none());
    // A profile the account does not have is 404.
    let (status, _) = send(
        &app,
        owner.post(
            &format!("{page}/profile/4"),
            &[("access", &mine.to_string())],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// Creating accesses
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jellyfin_access_logs_in_once() {
    let Some((db_url, state)) = setup("jellyfin_access_logs_in_once").await else {
        return;
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .and(header_is(
            "Authorization",
            "MediaBrowser Token=\"jf-admin-key\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"Id": "user-lea", "Name": "Lea"},
            {"Id": "user-thea", "Name": "Thea"}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .and(body_json(json!({"Username": "Lea", "Pw": "lea-passwort"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "User": {"Id": "user-lea", "Name": "Lea"},
            "AccessToken": "lea-token"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .respond_with(ResponseTemplate::new(401).set_body_string("falsch lea-passwort"))
        .mount(&server)
        .await;

    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let id = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin"),
            ("public_url", &server.uri()),
            ("admin_key", "jf-admin-key"),
        ],
    )
    .await;
    let add = format!("/manage/quellen/{id}/zugaenge");

    // With the admin key the page offers the server's users to choose from.
    let html = get(&app, &b, &format!("/manage/quellen/{id}")).await;
    assert!(html.contains(&format!(r#"action="{add}""#)), "{html}");
    assert!(html.contains(r#"<option value="Lea">"#), "{html}");
    assert!(html.contains("Thea"), "{html}");
    assert!(html.contains(r#"autocomplete="off""#), "{html}");
    assert!(!html.contains("jf-admin-key"));

    // A wrong password: an understandable message, no secret, nothing stored.
    let (status, html) = send(
        &app,
        b.post(
            &add,
            &[
                ("label", "Lea"),
                ("username", "Lea"),
                ("password", "falsches-passwort"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains("Anmeldung bei Jellyfin fehlgeschlagen"),
        "{html}"
    );
    assert!(!html.contains("falsches-passwort"), "{html}");
    assert!(!html.contains("lea-passwort"), "{html}");
    assert!(accesses(&state.db, user, id).await.is_empty());
    // A label is needed.
    let (status, _) = send(
        &app,
        b.post(
            &add,
            &[
                ("label", " "),
                ("username", "Lea"),
                ("password", "lea-passwort"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let response = app
        .clone()
        .oneshot(b.post(
            &add,
            &[
                ("label", "Lea"),
                ("username", "Lea"),
                ("password", "lea-passwort"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/manage/quellen/{id}"));
    let views = accesses(&state.db, user, id).await;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].label, "Lea");
    assert_eq!(views[0].state, AccessState::Free);
    // The same label twice is refused with a message.
    let (status, html) = send(
        &app,
        b.post(
            &add,
            &[
                ("label", "Lea"),
                ("username", "Lea"),
                ("password", "lea-passwort"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Bezeichnung"), "{html}");

    // The stored access has the user id from the login and the token.
    db::grant_access(&state.db, &actor(user), views[0].id, user)
        .await
        .unwrap();
    db::assign_profile(
        &state.db,
        PUBLIC_URL,
        &actor(user),
        ProfileRef {
            user_id: user,
            profile_index: 1,
        },
        views[0].id,
    )
    .await
    .unwrap();
    assert_eq!(
        assignment(&state.db, id, user, 1).await,
        Some(Credential(
            br#"{"user_id":"user-lea","token":"lea-token"}"#.to_vec()
        ))
    );

    // Overwriting logs in again; the label stays.
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("{add}/{}", views[0].id),
            &[("username", "Lea"), ("password", "lea-passwort")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let actions = audit_actions(&state.db, user).await;
    assert_eq!(
        actions,
        ["source.create", "access.create", "access.update"],
        "{actions:?}"
    );
    let details = audit_details(&state.db, user).await;
    assert!(
        !details.contains("lea-passwort") && !details.contains("lea-token"),
        "{details}"
    );

    // Without an admin key the user name is typed in.
    let plain = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin ohne Schlüssel"),
            ("public_url", &server.uri()),
        ],
    )
    .await;
    let html = get(&app, &b, &format!("/manage/quellen/{plain}")).await;
    assert!(html.contains(r#"name="username" type="text""#), "{html}");
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{plain}/zugaenge"),
            &[
                ("label", "Lea"),
                ("username", "Lea"),
                ("password", "lea-passwort"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(accesses(&state.db, user, plain).await.len(), 1);
}

#[tokio::test]
async fn xtream_access_is_tested_before_it_is_stored() {
    let Some((db_url, state)) = setup("xtream_access_is_tested_before_it_is_stored").await else {
        return;
    };
    let server = xtream_server().await;
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let id = xtream_source(&app, &b, &server.uri()).await;
    let add = format!("/manage/quellen/{id}/zugaenge");

    let html = get(&app, &b, &format!("/manage/quellen/{id}")).await;
    assert!(html.contains(r#"name="username""#), "{html}");
    assert!(html.contains(r#"name="password""#), "{html}");

    let (status, html) = send(
        &app,
        b.post(
            &add,
            &[
                ("label", "Wohnzimmer"),
                ("username", "xt-user"),
                ("password", "falsch-geheim"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Anmeldung abgelehnt"), "{html}");
    assert!(!html.contains("falsch-geheim") && !html.contains("player_api"));
    // Username and password are both needed.
    let (status, _) = send(
        &app,
        b.post(&add, &[("label", "Wohnzimmer"), ("username", "xt-user")]),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(accesses(&state.db, user, id).await.is_empty());

    let response = app
        .clone()
        .oneshot(b.post(
            &add,
            &[
                ("label", "Wohnzimmer"),
                ("username", "xt-user"),
                ("password", "xt-pass"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let views = accesses(&state.db, user, id).await;
    assert_eq!(views.len(), 1);
    let html = get(&app, &b, &format!("/manage/quellen/{id}")).await;
    assert!(html.contains("Wohnzimmer"), "{html}");
    assert!(!html.contains("xt-pass"), "{html}");
    assert_eq!(secret(&state.db, user, id).await, None);
}

#[tokio::test]
async fn plex_access_owner_token_needs_acknowledgement() {
    let Some((db_url, state)) = setup("plex_access_owner_token_needs_acknowledgement").await else {
        return;
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .and(header_is("X-Plex-Token", "owner-token-geheim"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"MyPlex": {"authToken": "owner-token-geheim"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let id = plex_source(&app, &b, "Plex", &server.uri()).await;
    let add = format!("/manage/quellen/{id}/zugaenge");

    // Owner token without acknowledgement: warning, nothing saved.
    let (status, html) = send(
        &app,
        b.post(&add, &[("label", "Haupt"), ("token", "owner-token-geheim")]),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Server-Eigentümers"), "{html}");
    assert!(
        html.contains("Ich weiß, dass dieser Zugang Vollzugriff hat"),
        "{html}"
    );
    assert!(html.contains(r#"name="owner_ack""#), "{html}");
    // The confirmation form keeps the label, never the token.
    assert!(html.contains(r#"value="Haupt""#), "{html}");
    assert!(!html.contains("owner-token-geheim"), "{html}");
    assert!(accesses(&state.db, user, id).await.is_empty());

    // With the acknowledgement it is saved.
    let response = app
        .clone()
        .oneshot(b.post(
            &add,
            &[
                ("label", "Haupt"),
                ("token", "owner-token-geheim"),
                ("owner_ack", "on"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // A restricted token needs no acknowledgement; an empty one is refused.
    let response = app
        .clone()
        .oneshot(b.post(&add, &[("label", "Freund"), ("token", "freund-token")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let (status, _) = send(&app, b.post(&add, &[("label", "Leer"), ("token", "")])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let labels: Vec<String> = accesses(&state.db, user, id)
        .await
        .into_iter()
        .map(|v| v.label)
        .collect();
    assert_eq!(labels, ["Freund", "Haupt"]);

    let html = get(&app, &b, &format!("/manage/quellen/{id}")).await;
    assert!(!html.contains("owner-token-geheim") && !html.contains("freund-token"));
}

#[tokio::test]
async fn plex_owner_check_unknown_requires_ack() {
    let Some((db_url, state)) = setup("plex_owner_check_unknown_requires_ack").await else {
        return;
    };
    let hanging = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&hanging)
        .await;
    let failing = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&failing)
        .await;

    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    for server in [&hanging, &failing] {
        let id = plex_source(&app, &b, "Plex", &server.uri()).await;
        let add = format!("/manage/quellen/{id}/zugaenge");
        let started = Instant::now();
        let (status, html) = send(
            &app,
            b.post(&add, &[("label", "eins"), ("token", "unklar-token")]),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            html.contains("Konnte nicht geprüft werden, ob dieser Token Vollzugriff hat."),
            "{html}"
        );
        assert!(html.contains(r#"name="owner_ack""#), "{html}");
        assert!(!html.contains("unklar-token"));
        assert!(accesses(&state.db, user, id).await.is_empty());

        let response = app
            .clone()
            .oneshot(b.post(
                &add,
                &[
                    ("label", "eins"),
                    ("token", "unklar-token"),
                    ("owner_ack", "on"),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(accesses(&state.db, user, id).await.len(), 1);
    }
}

// ---------------------------------------------------------------------------
// Connection test
// ---------------------------------------------------------------------------

async fn test_result(app: &Router, b: &Browser, id: uuid::Uuid) -> String {
    let response = app
        .clone()
        .oneshot(b.htmx_post(&format!("/manage/quellen/{id}/test")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    body_text(response).await
}

#[tokio::test]
async fn connection_test_reports_without_secrets() {
    let Some((db_url, state)) = setup("connection_test_reports_without_secrets").await else {
        return;
    };
    let server = xtream_server().await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .respond_with(ResponseTemplate::new(401).set_body_string("Bad admin key jf-geheim"))
        .mount(&server)
        .await;
    let slow = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&slow)
        .await;

    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let uri = server.uri();
    // Xtream: the server is reachable (logins are tested per access).
    let reachable = xtream_source(&app, &b, &uri).await;
    let jellyfin = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin"),
            ("public_url", &uri),
            ("admin_key", "jf-geheim"),
        ],
    )
    .await;
    let without_key = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin 2"),
            ("public_url", &uri),
        ],
    )
    .await;
    let offline = xtream_source(&app, &b, "http://127.0.0.1:9").await;
    let hanging = xtream_source(&app, &b, &slow.uri()).await;

    let mut results = Vec::new();
    for id in [reachable, jellyfin, without_key, offline, hanging] {
        let started = Instant::now();
        let html = test_result(&app, &b, id).await;
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "timeout too long"
        );
        for leak in ["jf-geheim", "player_api", "127.0.0.1", "<html"] {
            assert!(!html.contains(leak), "{leak} in {html}");
        }
        results.push(html);
    }
    assert!(results[0].contains("Server erreichbar"), "{}", results[0]);
    assert!(results[0].contains("test-ok"), "{}", results[0]);
    assert!(results[1].contains("Anmeldung abgelehnt"), "{}", results[1]);
    assert!(
        results[2].contains("Kein Admin-API-Schlüssel hinterlegt"),
        "{}",
        results[2]
    );
    assert!(results[3].contains("nicht erreichbar"), "{}", results[3]);
    assert!(results[4].contains("nicht erreichbar"), "{}", results[4]);

    // An invalid address is never echoed back.
    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/quellen/neu",
            &[
                ("kind", "plex"),
                ("name", "Plex"),
                ("public_url", "javascript:kaputt-adresse"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(!html.contains("kaputt-adresse"), "{html}");
    assert!(html.contains(r#"value="Plex""#), "{html}");
}

// ---------------------------------------------------------------------------
// SSRF guard (R33)
// ---------------------------------------------------------------------------

/// State with the production default: sources of accounts may only reach
/// public addresses.
async fn guarded_setup(test: &str) -> Option<(String, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.allow_private_sources = false;
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    Some((db_url, state))
}

#[tokio::test]
async fn private_addresses_blocked_for_account_sources() {
    let Some((db_url, state)) =
        guarded_setup("private_addresses_blocked_for_account_sources").await
    else {
        return;
    };
    let server = xtream_server().await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"Id": "u", "Name": "U"}])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "User": {"Id": "u", "Name": "U"},
            "AccessToken": "tok"
        })))
        .mount(&server)
        .await;
    let (user, _) = common::create_user(&db_url).await;
    // An account that was a super-admin before migration 19: an ordinary
    // account now, also for the address rules.
    let (former_admin, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let a = browser(former_admin);
    let port = server.address().port();

    // Loopback by IP literal and by a name that resolves to it.
    let literal = xtream_source(&app, &b, &server.uri()).await;
    let named = xtream_source(&app, &b, &format!("http://localhost:{port}")).await;
    for id in [literal, named] {
        let html = test_result(&app, &b, id).await;
        assert!(html.contains("Adresse nicht erlaubt"), "{html}");
        assert!(
            !html.contains("127.0.0.1") && !html.contains("localhost"),
            "{html}"
        );
        // Creating an access is blocked as well.
        let (status, html) = send(
            &app,
            b.post(
                &format!("/manage/quellen/{id}/zugaenge"),
                &[
                    ("label", "x"),
                    ("username", "xt-user"),
                    ("password", "xt-pass"),
                ],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html.contains("Adresse nicht erlaubt"), "{html}");
        assert!(accesses(&state.db, user, id).await.is_empty());
    }
    // The Jellyfin user list and login are blocked too.
    let jellyfin = create(
        &app,
        &b,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin"),
            ("public_url", &server.uri()),
            ("admin_key", "k"),
        ],
    )
    .await;
    let html = get(&app, &b, &format!("/manage/quellen/{jellyfin}")).await;
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    let (status, html) = send(
        &app,
        b.post(
            &format!("/manage/quellen/{jellyfin}/zugaenge"),
            &[("label", "x"), ("username", "U"), ("password", "pw")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "a blocked source reached the server"
    );

    // The former admin's source is blocked the same way (only sources of
    // Root may reach the home network, see below; the add-on side is in
    // tests/addon.rs).
    let former_source = xtream_source(&app, &a, &server.uri()).await;
    let html = test_result(&app, &a, former_source).await;
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    let (status, _) = send(
        &app,
        a.post(
            &format!("/manage/quellen/{former_source}/zugaenge"),
            &[
                ("label", "x"),
                ("username", "xt-user"),
                ("password", "xt-pass"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "a blocked source reached the server"
    );

    // The same address works for a source of Root (created in the
    // administration): test and access check reach the server.
    let root = common::root_browser(&state.db).await;
    let r = Browser {
        cookie: root.cookie,
        csrf: root.csrf,
    };
    let response = app
        .clone()
        .oneshot(r.post(
            "/manage/verwaltung/quellen/neu",
            &[
                ("kind", "xtream"),
                ("name", "Root IPTV"),
                ("public_url", &server.uri()),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let root_page = location(&response).to_owned();
    let response = app
        .clone()
        .oneshot(r.htmx_post(&format!("{root_page}/test")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Server erreichbar"), "{html}");
    let (status, _) = send(
        &app,
        r.post(
            &format!("{root_page}/zugaenge"),
            &[
                ("label", "x"),
                ("username", "xt-user"),
                ("password", "xt-pass"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // Root's form has the internal address.
    let html = get(&app, &r, "/manage/verwaltung/quellen/neu").await;
    assert!(html.contains(r#"name="internal_url""#), "{html}");

    // No account gets, or may set, the internal address.
    for browser in [&b, &a] {
        let html = get(&app, browser, "/manage/quellen/neu").await;
        assert!(!html.contains(r#"name="internal_url""#), "{html}");
    }
    let (status, html) = send(
        &app,
        b.post(
            "/manage/quellen/neu",
            &[
                ("kind", "plex"),
                ("name", "Plex"),
                ("public_url", "https://plex.example"),
                ("internal_url", "http://192.168.3.99:32400"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("nur bei Quellen von Root"), "{html}");

    // An internal address Root set stays when the owner edits the source.
    sqlx::query("UPDATE tivio.sources SET internal_url = 'http://10.0.0.5:8080' WHERE id = $1")
        .bind(literal)
        .execute(&state.db)
        .await
        .unwrap();
    let html = get(&app, &b, &format!("/manage/quellen/{literal}")).await;
    assert!(!html.contains(r#"name="internal_url""#), "{html}");
    assert!(!html.contains("10.0.0.5"), "{html}");
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{literal}"),
            &[
                ("name", "Umbenannt"),
                ("public_url", "https://iptv.example"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let source = db::get_source_for(&state.db, &actor(user), literal)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(source.name, "Umbenannt");
    assert_eq!(source.internal_url.as_deref(), Some("http://10.0.0.5:8080"));
}

// ---------------------------------------------------------------------------
// Recipients, foreign ids, Review Focus 5, CSRF
// ---------------------------------------------------------------------------

#[tokio::test]
async fn recipient_sees_name_type_and_label_only() {
    let Some((db_url, state)) = setup("recipient_sees_name_type_and_label_only").await else {
        return;
    };
    let (a, a_email) = common::create_user(&db_url).await;
    let (b_user, _) = common::create_user(&db_url).await;
    let (c, c_email) = common::create_user(&db_url).await;
    let (_adm, adm_email) = common::create_user(&db_url).await;
    set_display_name(&state.db, a, "Familie A").await;
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b_user);

    let plex = plex_source(&app, &owner, "Plex Familie", "https://plex-geheim.example").await;
    sqlx::query(
        "UPDATE tivio.sources SET internal_url = 'http://192.168.3.99:32400' WHERE id = $1",
    )
    .bind(plex)
    .execute(&state.db)
    .await
    .unwrap();
    let c_source = xtream_source(&app, &browser(c), "http://c.example").await;
    let plex_access = db_access(
        &state.db,
        a,
        plex,
        "gast-b",
        plex_token("vergabe-token-geheim"),
    )
    .await;
    let c_access = db_access(
        &state.db,
        c,
        c_source,
        "gast-c",
        AccessCredential::Xtream {
            username: "c-vergabe".to_owned(),
            password: "c-vergabe-pass".to_owned(),
        },
    )
    .await;
    accept_and_grant(&state.db, a, plex, plex_access, b_user).await;
    accept_and_grant(&state.db, c, c_source, c_access, b_user).await;

    let html = get(&app, &recipient, "/manage/quellen").await;
    assert!(html.contains("Plex Familie"), "{html}");
    assert!(html.contains("Plex") && html.contains("Xtream"), "{html}");
    // R4: the access label is visible, nothing is preselected.
    assert!(html.contains("gast-b"), "{html}");
    assert!(!html.contains("selected"), "{html}");
    for leak in [
        "Familie A",
        a_email.as_str(),
        c_email.as_str(),
        adm_email.as_str(),
        &db::mask_email(&a_email),
        &db::mask_email(&c_email),
        &a.to_string(),
        "plex-geheim",
        "192.168.3.99",
        "vergabe-token-geheim",
        "c.example",
        "c-vergabe",
    ] {
        assert!(!html.contains(leak), "{leak} in {html}");
    }

    // Every own-source route of A's source is 404 for B.
    let base = format!("/manage/quellen/{plex}");
    let access_base = format!("{base}/zugaenge/{plex_access}");
    for request in [
        recipient.get(&base),
        recipient.post(
            &base,
            &[("name", "Meins"), ("public_url", "https://b.example")],
        ),
        recipient.htmx_post(&format!("{base}/test")),
        recipient.post(&format!("{base}/loeschen"), &[]),
        recipient.post(&format!("{base}/einreichen"), &[]),
        recipient.post(&format!("{base}/zurueckziehen"), &[]),
        recipient.post(
            &format!("{base}/zugaenge"),
            &[("label", "x"), ("token", "x")],
        ),
        recipient.post(&access_base, &[("token", "x")]),
        recipient.post(&format!("{access_base}/vergeben"), &[]),
        recipient.post(&format!("{access_base}/zuruecknehmen"), &[]),
        recipient.post(&format!("{access_base}/loeschen"), &[]),
    ] {
        let uri = request.uri().to_string();
        let (status, html) = send(&app, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!html.contains("plex-geheim") && !html.contains("Familie A"));
    }
    assert_eq!(accesses(&state.db, a, plex).await.len(), 1);

    // Assigning needs one of the account's accesses of this source.
    let profile = format!("{base}/profile/1");
    let (status, _) = send(&app, recipient.post(&profile, &[("token", "eigen")])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = send(
        &app,
        recipient.post(&profile, &[("access", &c_access.to_string())]),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(assignment(&state.db, plex, b_user, 1).await.is_none());
    let response = app
        .clone()
        .oneshot(recipient.post(&profile, &[("access", &plex_access.to_string())]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/quellen");
    assert_eq!(
        assignment(&state.db, plex, b_user, 1).await,
        Some(Credential(br#"{"token":"vergabe-token-geheim"}"#.to_vec()))
    );
    let html = get(&app, &recipient, "/manage/quellen").await;
    assert!(!html.contains("vergabe-token-geheim"));
    assert!(!html.contains("Familie A") && !html.contains(&a_email));
    let response = app
        .clone()
        .oneshot(recipient.post(&profile, &[("action", "remove")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(assignment(&state.db, plex, b_user, 1).await.is_none());
    assert_eq!(
        audit_actions(&state.db, b_user).await,
        ["source.assign", "source.unassign"]
    );
}

#[tokio::test]
async fn forged_source_id_returns_404() {
    let Some((db_url, state)) = setup("forged_source_id_returns_404").await else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let (b_user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let owner = browser(a);
    let other = browser(b_user);

    let id = xtream_source(&app, &owner, "http://a-geheim.example:8080").await;
    let access = db_access(
        &state.db,
        a,
        id,
        "a-label",
        AccessCredential::Xtream {
            username: "a-user-geheim".to_owned(),
            password: "a-pass-geheim".to_owned(),
        },
    )
    .await;
    let base = format!("/manage/quellen/{id}");
    let access_base = format!("{base}/zugaenge/{access}");
    let requests = [
        other.get(&base),
        other.post(
            &base,
            &[("name", "Gekapert"), ("public_url", "http://b.example")],
        ),
        other.htmx_post(&format!("{base}/test")),
        other.post(&format!("{base}/loeschen"), &[]),
        other.post(&format!("{base}/einreichen"), &[]),
        other.post(&format!("{base}/zurueckziehen"), &[]),
        other.post(
            &format!("{base}/zugaenge"),
            &[("label", "x"), ("username", "b"), ("password", "b")],
        ),
        other.post(&access_base, &[("username", "b"), ("password", "b")]),
        other.post(&format!("{access_base}/vergeben"), &[]),
        other.post(&format!("{access_base}/zuruecknehmen"), &[]),
        other.post(&format!("{access_base}/loeschen"), &[]),
        other.post(
            &format!("{base}/profile/1"),
            &[("access", &access.to_string())],
        ),
        other.post(&format!("{base}/profile/1"), &[("action", "remove")]),
    ];
    for request in requests {
        let uri = request.uri().to_string();
        let (status, html) = send(&app, request).await;
        assert!(
            matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "{uri}: {status}"
        );
        for leak in [
            "a-geheim",
            "a-user-geheim",
            "a-pass-geheim",
            "IPTV Anbieter",
            "a-label",
        ] {
            assert!(!html.contains(leak), "{uri}: {leak} in {html}");
        }
    }
    let html = get(&app, &other, "/manage/quellen").await;
    assert!(!html.contains("IPTV Anbieter"), "{html}");
    for uri in [
        "/manage/quellen/kein-uuid",
        "/manage/quellen/kein-uuid/profile/1",
        &format!("{base}/zugaenge/kein-uuid/loeschen"),
    ] {
        let response = app.clone().oneshot(owner.get(uri)).await.unwrap();
        assert!(
            matches!(
                response.status(),
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ),
            "{uri}"
        );
    }
    let (status, _) = send(
        &app,
        owner.post(&format!("{base}/zugaenge/kein-uuid/loeschen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let source = db::get_source_for(&state.db, &actor(a), id)
        .await
        .unwrap()
        .expect("source still exists");
    assert_eq!(source.name, "IPTV Anbieter");
    assert_eq!(source.status, SourceStatus::Private);
    assert_eq!(accesses(&state.db, a, id).await[0].state, AccessState::Free);
    assert!(audit_actions(&state.db, b_user).await.is_empty());
}

/// Review Focus 5: no page shown to a non-admin names another account, by
/// e-mail (full or masked), display name or id, error pages included.
#[tokio::test]
async fn no_foreign_account_on_any_page() {
    let Some((db_url, state)) = setup("no_foreign_account_on_any_page").await else {
        return;
    };
    let (a, a_email) = common::create_user(&db_url).await;
    let (b_user, b_email) = common::create_user(&db_url).await;
    let (adm, adm_email) = common::create_user(&db_url).await;
    set_display_name(&state.db, a, "Konto Anna").await;
    set_display_name(&state.db, b_user, "Konto Ben").await;
    set_display_name(&state.db, adm, "Konto Admin").await;
    insert_profile(&state.db, b_user, 1, "Ben").await;
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b_user);
    let id = plex_source(&app, &owner, "Plex", "https://plex.example").await;
    let given = db_access(&state.db, a, id, "gast", plex_token("t")).await;
    accept_and_grant(&state.db, a, id, given, b_user).await;
    db::assign_profile(
        &state.db,
        PUBLIC_URL,
        &actor(b_user),
        ProfileRef {
            user_id: b_user,
            profile_index: 1,
        },
        given,
    )
    .await
    .unwrap();

    let foreign_to = |user: UserId, others: &[(UserId, &str, &str)]| {
        others
            .iter()
            .filter(|(id, _, _)| *id != user)
            .flat_map(|(id, email, name)| {
                [
                    email.to_string(),
                    db::mask_email(email),
                    name.to_string(),
                    id.to_string(),
                ]
            })
            .collect::<Vec<String>>()
    };
    let accounts = [
        (a, a_email.as_str(), "Konto Anna"),
        (b_user, b_email.as_str(), "Konto Ben"),
        (adm, adm_email.as_str(), "Konto Admin"),
    ];

    let mut pages = Vec::new();
    for uri in [
        "/manage/quellen".to_owned(),
        format!("/manage/quellen/{id}"),
        "/manage/quellen/neu".to_owned(),
    ] {
        pages.push((a, get(&app, &owner, &uri).await));
    }
    // Error pages: a conflict, a failed status change.
    let (status, html) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{id}/zugaenge/{given}/vergeben"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    pages.push((a, html));
    let (status, html) = send(
        &app,
        owner.post(&format!("/manage/quellen/{id}/einreichen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    pages.push((a, html));
    for uri in ["/manage/quellen", "/manage", "/manage/profile"] {
        pages.push((b_user, get(&app, &recipient, uri).await));
    }
    let (_, html) = send(
        &app,
        recipient.post(&format!("/manage/quellen/{id}/profile/1"), &[]),
    )
    .await;
    pages.push((b_user, html));

    for (viewer, html) in pages {
        for leak in foreign_to(viewer, &accounts) {
            assert!(!html.contains(&leak), "{leak} shown to {viewer}: {html}");
        }
    }
}

/// Every form post of the source pages keeps the CSRF check of the session
/// middleware: a wrong or missing token is `403` and changes nothing. (As
/// before, session pages have no separate Origin check; the token is bound
/// to the session and the cookie is `SameSite=Lax`.)
#[tokio::test]
async fn every_post_needs_csrf_and_same_origin() {
    let Some((db_url, state)) = setup("every_post_needs_csrf_and_same_origin").await else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let owner = browser(a);
    let id = plex_source(&app, &owner, "Plex", "https://plex.example").await;
    let access = db_access(&state.db, a, id, "eins", plex_token("t")).await;
    let base = format!("/manage/quellen/{id}");
    let access_base = format!("{base}/zugaenge/{access}");
    let posts: Vec<(String, Vec<(&str, &str)>)> = vec![
        (
            "/manage/quellen/neu".to_owned(),
            vec![
                ("kind", "plex"),
                ("name", "Neu"),
                ("public_url", "https://n.example"),
            ],
        ),
        (
            base.clone(),
            vec![("name", "Anders"), ("public_url", "https://a.example")],
        ),
        (format!("{base}/test"), vec![]),
        (format!("{base}/einreichen"), vec![]),
        (format!("{base}/zurueckziehen"), vec![]),
        (
            format!("{base}/zugaenge"),
            vec![("label", "zwei"), ("token", "t2")],
        ),
        (access_base.clone(), vec![("token", "t3")]),
        (format!("{access_base}/vergeben"), vec![]),
        (format!("{access_base}/zuruecknehmen"), vec![]),
        (format!("{access_base}/loeschen"), vec![]),
        (format!("{base}/profile/1"), vec![("action", "remove")]),
        (format!("{base}/loeschen"), vec![]),
    ];
    for (uri, fields) in &posts {
        let (status, _) = send(&app, owner.post_with_csrf(uri, "falsch", fields)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "csrf {uri}");
        // A token of another session does not count either.
        let foreign = browser(a);
        let (status, _) = send(&app, owner.post_with_csrf(uri, &foreign.csrf, fields)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "foreign csrf {uri}");
        // No token at all.
        let mut form = form_urlencoded::Serializer::new(String::new());
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        let request = Request::post(uri.as_str())
            .header(header::COOKIE, &owner.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap();
        let (status, _) = send(&app, request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no csrf {uri}");
    }
    let source = db::get_source_for(&state.db, &actor(a), id)
        .await
        .unwrap()
        .expect("source still exists");
    assert_eq!(source.name, "Plex");
    assert_eq!(source.status, SourceStatus::Private);
    let views = accesses(&state.db, a, id).await;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].state, AccessState::Free);
    assert_eq!(audit_actions(&state.db, a).await, ["source.create"]);
}

#[tokio::test]
async fn user_form_has_no_home_url_field() {
    let Some((db_url, state)) = setup("user_form_has_no_home_url_field").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    // Neither the create form nor the edit form of an own source offers it.
    let html = get(&app, &b, "/manage/quellen/neu").await;
    assert!(!html.contains(r#"name="home_url""#), "{html}");

    // A posted home_url is ignored, on create and on update.
    let id = create(
        &app,
        &b,
        &[
            ("kind", "plex"),
            ("name", "Plex"),
            ("public_url", "https://plex.example"),
            ("home_url", "http://192.168.3.28:32400"),
        ],
    )
    .await;
    let html = get(&app, &b, &format!("/manage/quellen/{id}")).await;
    assert!(!html.contains(r#"name="home_url""#), "{html}");
    let stored = db::get_source_for(&state.db, &actor(user), id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.home_url, None);

    let (status, _) = send(
        &app,
        b.post(
            &format!("/manage/quellen/{id}"),
            &[
                ("name", "Plex"),
                ("public_url", "https://plex.example"),
                ("home_url", "http://192.168.3.28:32400"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = db::get_source_for(&state.db, &actor(user), id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.home_url, None);
}
