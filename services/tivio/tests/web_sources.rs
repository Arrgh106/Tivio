mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::PgPool;
use tivio::db::{self, Actor, Credential, ProfileRef, SourceSecret, SourceType};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as header_is, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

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
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", &self.csrf);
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
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    Some((db_url, state))
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn actor(user_id: UserId) -> Actor {
    Actor {
        user_id,
        is_admin: false,
    }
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

async fn xtream_source(app: &Router, b: &Browser, url: &str, user: &str, pass: &str) -> uuid::Uuid {
    create(
        app,
        b,
        &[
            ("kind", "xtream"),
            ("name", "IPTV Anbieter"),
            ("public_url", url),
            ("internal_url", ""),
            ("xtream_username", user),
            ("xtream_password", pass),
        ],
    )
    .await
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

async fn audit_actions(pool: &PgPool, actor: UserId) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT action, target FROM tivio.audit_log WHERE actor_user_id = $1 ORDER BY id",
    )
    .bind(actor)
    .fetch_all(pool)
    .await
    .unwrap()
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

#[tokio::test]
async fn edit_page_never_prefills_secrets() {
    let Some((db_url, state)) = setup("edit_page_never_prefills_secrets").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    let xtream = xtream_source(
        &app,
        &b,
        "http://iptv.example:8080",
        "xt-user-geheim",
        "xt-pass-geheim",
    )
    .await;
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

    for id in [xtream, jellyfin] {
        let response = app
            .clone()
            .oneshot(b.get(&format!("/manage/quellen/{id}")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        for secret in ["xt-user-geheim", "xt-pass-geheim", "jf-admin-geheim"] {
            assert!(!html.contains(secret), "{secret} in {html}");
        }
        assert!(html.contains("Unverändert lassen"), "{html}");
    }
    let html = body_text(
        app.clone()
            .oneshot(b.get(&format!("/manage/quellen/{xtream}")))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("IPTV Anbieter"));
    assert!(html.contains(r#"name="xtream_password""#), "{html}");

    // Empty secret fields keep the stored values.
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{xtream}"),
            &[
                ("name", "IPTV neu"),
                ("public_url", "http://iptv.example:8080"),
                ("internal_url", ""),
                ("xtream_username", ""),
                ("xtream_password", ""),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        secret(&state.db, user, xtream).await,
        Some(SourceSecret::Xtream {
            username: "xt-user-geheim".to_owned(),
            password: "xt-pass-geheim".to_owned(),
        })
    );
    // One field changes, the other stays.
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{xtream}"),
            &[
                ("name", "IPTV neu"),
                ("public_url", "http://iptv.example:8080"),
                ("xtream_password", "neues-passwort"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        secret(&state.db, user, xtream).await,
        Some(SourceSecret::Xtream {
            username: "xt-user-geheim".to_owned(),
            password: "neues-passwort".to_owned(),
        })
    );
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{jellyfin}"),
            &[
                ("name", "Jellyfin Keller"),
                ("public_url", "https://jelly.example"),
                ("internal_url", ""),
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

    let actions: Vec<String> = audit_actions(&state.db, user)
        .await
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    assert_eq!(
        actions,
        [
            "source.create",
            "source.create",
            "source.update",
            "source.update",
            "source.update"
        ]
    );
    let details: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT details FROM tivio.audit_log WHERE actor_user_id = $1")
            .bind(user)
            .fetch_all(&state.db)
            .await
            .unwrap();
    for d in details {
        let text = d.to_string();
        for secret in [
            "xt-user-geheim",
            "xt-pass-geheim",
            "jf-admin-geheim",
            "neues-passwort",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
    }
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

    let id = xtream_source(
        &app,
        &owner,
        "http://a-geheim.example:8080",
        "a-user-geheim",
        "a-pass-geheim",
    )
    .await;
    let base = format!("/manage/quellen/{id}");
    let edit_fields = [
        ("name", "Gekapert"),
        ("public_url", "http://b.example"),
        ("xtream_username", "b"),
        ("xtream_password", "b"),
    ];
    let requests = [
        other.get(&base),
        other.post(&base, &edit_fields),
        other.htmx_post(&format!("{base}/test")),
        other.post(&format!("{base}/loeschen"), &[]),
        other.post(&format!("{base}/profile/1"), &[]),
        other.post(&format!("{base}/profile/1"), &[("action", "remove")]),
    ];
    for request in requests {
        let uri = request.uri().to_string();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        let html = body_text(response).await;
        for leak in [
            "a-geheim",
            "a-user-geheim",
            "a-pass-geheim",
            "IPTV Anbieter",
        ] {
            assert!(!html.contains(leak), "{uri}: {leak} in {html}");
        }
    }
    // B's list does not show it either.
    let html = body_text(
        app.clone()
            .oneshot(other.get("/manage/quellen"))
            .await
            .unwrap(),
    )
    .await;
    assert!(!html.contains("IPTV Anbieter"), "{html}");
    // Malformed ids are 404 too.
    for uri in [
        "/manage/quellen/kein-uuid",
        "/manage/quellen/kein-uuid/profile/1",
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

    // Nothing changed for A.
    let source = db::get_source_for(&state.db, &actor(a), id)
        .await
        .unwrap()
        .expect("source still exists");
    assert_eq!(source.name, "IPTV Anbieter");
    assert!(assignment(&state.db, id, b_user, 1).await.is_none());
    assert!(audit_actions(&state.db, b_user).await.is_empty());
}

#[tokio::test]
async fn accepted_source_edit_404_assign_ok() {
    let Some((db_url, state)) = setup("accepted_source_edit_404_assign_ok").await else {
        return;
    };
    let (a, a_email) = common::create_user(&db_url).await;
    let (b_user, _) = common::create_user(&db_url).await;
    let (c, c_email) = common::create_user(&db_url).await;
    sqlx::query("INSERT INTO tivio.accounts_meta (user_id, display_name) VALUES ($1, 'Familie A')")
        .bind(a)
        .execute(&state.db)
        .await
        .unwrap();
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b_user);

    let plex = create(
        &app,
        &owner,
        &[
            ("kind", "plex"),
            ("name", "Plex Familie"),
            ("public_url", "https://plex-geheim.example"),
        ],
    )
    .await;
    // An internal address (set by an admin) must not leak either.
    sqlx::query(
        "UPDATE tivio.sources SET internal_url = 'http://192.168.3.99:32400' WHERE id = $1",
    )
    .bind(plex)
    .execute(&state.db)
    .await
    .unwrap();
    // A second owner without a display name.
    let c_source = xtream_source(&app, &browser(c), "http://c.example", "c-user", "c-pass").await;
    // The admin accepts both sources and grants an access of each to B.
    let (adm, _) = common::create_user(&db_url).await;
    let admin = Actor {
        user_id: adm,
        is_admin: true,
    };
    let mut granted = Vec::new();
    for (owner_id, source) in [(a, plex), (c, c_source)] {
        let credential = if source == plex {
            db::AccessCredential::Plex {
                token: "vergabe-token-geheim".to_owned(),
            }
        } else {
            db::AccessCredential::Xtream {
                username: "c-vergabe".to_owned(),
                password: "c-vergabe-pass".to_owned(),
            }
        };
        let owner = actor(owner_id);
        let access = db::create_access(
            &state.db,
            &common::SECRET_KEY,
            &owner,
            source,
            "gast-b",
            &credential,
        )
        .await
        .unwrap();
        db::submit_source(&state.db, "https://tivio.example", &owner, source)
            .await
            .unwrap();
        db::accept_source(&state.db, "https://tivio.example", &admin, source)
            .await
            .unwrap();
        db::grant_access(&state.db, &admin, access, b_user)
            .await
            .unwrap();
        granted.push(access);
    }
    let plex_access = granted[0].to_string();

    let response = app
        .clone()
        .oneshot(recipient.get("/manage/quellen"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Plex Familie"), "{html}");
    // The owner stays invisible: no name, no address, not even masked.
    assert!(!html.contains("Familie A"), "{html}");
    assert!(!html.contains(&a_email), "{html}");
    assert!(!html.contains(&c_email), "{html}");
    assert!(!html.contains("t***@t***.test"), "{html}");
    // The access is chosen by its label, nothing is preselected.
    assert!(html.contains("gast-b"), "{html}");
    assert!(!html.contains("selected"), "{html}");
    for leak in [
        "plex-geheim",
        "192.168.3.99",
        "vergabe-token-geheim",
        "c.example",
        "c-vergabe",
    ] {
        assert!(!html.contains(leak), "{leak} in {html}");
    }

    let base = format!("/manage/quellen/{plex}");
    let requests = [
        recipient.get(&base),
        recipient.post(
            &base,
            &[("name", "Meins"), ("public_url", "https://b.example")],
        ),
        recipient.htmx_post(&format!("{base}/test")),
        recipient.post(&format!("{base}/loeschen"), &[]),
    ];
    for request in requests {
        let uri = request.uri().to_string();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        let html = body_text(response).await;
        assert!(!html.contains("plex-geheim"), "{uri}");
    }

    // Assigning needs one of the account's accesses.
    let response = app
        .clone()
        .oneshot(recipient.post(&format!("{base}/profile/1"), &[("token", "eigener-token")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let foreign_access = granted[1].to_string();
    let response = app
        .clone()
        .oneshot(recipient.post(
            &format!("{base}/profile/1"),
            &[("access", foreign_access.as_str())],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(assignment(&state.db, plex, b_user, 1).await.is_none());
    // A credential sent along is ignored (the granted access applies).
    let response = app
        .clone()
        .oneshot(recipient.post(
            &format!("{base}/profile/1"),
            &[("access", plex_access.as_str()), ("token", "eigener-token")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/quellen");
    let credential = assignment(&state.db, plex, b_user, 1).await;
    assert_eq!(
        credential,
        Some(Credential(br#"{"token":"vergabe-token-geheim"}"#.to_vec()))
    );
    let html = body_text(
        app.clone()
            .oneshot(recipient.get("/manage/quellen"))
            .await
            .unwrap(),
    )
    .await;
    assert!(!html.contains("vergabe-token-geheim"));

    let response = app
        .clone()
        .oneshot(recipient.post(&format!("{base}/profile/1"), &[("action", "remove")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(assignment(&state.db, plex, b_user, 1).await.is_none());

    // A profile the account does not have is 404.
    let response = app
        .clone()
        .oneshot(recipient.post(&format!("{base}/profile/3"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let actions = audit_actions(&state.db, b_user).await;
    assert_eq!(
        actions,
        [
            ("source.assign".to_owned(), format!("source:{plex}")),
            ("source.unassign".to_owned(), format!("source:{plex}")),
        ]
    );
}

#[tokio::test]
async fn plex_owner_token_warning_shown() {
    let Some((db_url, state)) = setup("plex_owner_token_warning_shown").await else {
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
    insert_profile(&state.db, user, 2, "Lea").await;
    let app = app(state.clone());
    let b = browser(user);
    let id = create(
        &app,
        &b,
        &[
            ("kind", "plex"),
            ("name", "Plex"),
            ("public_url", &server.uri()),
        ],
    )
    .await;
    let profile_url = format!("/manage/quellen/{id}/profile/1");

    // Owner token without acknowledgement: warning, nothing saved.
    let response = app
        .clone()
        .oneshot(b.post(&profile_url, &[("token", "owner-token-geheim")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("Server-Eigentümers"), "{html}");
    assert!(
        html.contains("Ich weiß, dass dieses Profil Vollzugriff bekommt"),
        "{html}"
    );
    assert!(html.contains(r#"name="owner_ack""#), "{html}");
    assert!(!html.contains("owner-token-geheim"), "{html}");
    assert!(assignment(&state.db, id, user, 1).await.is_none());

    // With the acknowledgement it is saved.
    let response = app
        .clone()
        .oneshot(b.post(
            &profile_url,
            &[("token", "owner-token-geheim"), ("owner_ack", "on")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/manage/quellen/{id}"));
    assert_eq!(
        assignment(&state.db, id, user, 1).await,
        Some(Credential(br#"{"token":"owner-token-geheim"}"#.to_vec()))
    );

    // A restricted token needs no acknowledgement.
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{id}/profile/2"),
            &[("token", "freund-token")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        assignment(&state.db, id, user, 2).await,
        Some(Credential(br#"{"token":"freund-token"}"#.to_vec()))
    );

    // A new Plex assignment without a token is refused (no fallback).
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{id}/profile/2"),
            &[("action", "remove")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = app
        .clone()
        .oneshot(b.post(&format!("/manage/quellen/{id}/profile/2"), &[("token", "")]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(assignment(&state.db, id, user, 2).await.is_none());

    // The edit page lists the profiles with their state, never the token.
    let html = body_text(
        app.clone()
            .oneshot(b.get(&format!("/manage/quellen/{id}")))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("Lea"), "{html}");
    assert!(!html.contains("owner-token-geheim"));
    assert!(!html.contains("freund-token"));
}

#[tokio::test]
async fn jellyfin_assignment_logs_in_once() {
    let Some((db_url, state)) = setup("jellyfin_assignment_logs_in_once").await else {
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
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"AccessToken": "lea-token"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .respond_with(ResponseTemplate::new(401))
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

    // The edit page offers the server's users; the password field is not remembered.
    let html = body_text(
        app.clone()
            .oneshot(b.get(&format!("/manage/quellen/{id}")))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains(r#"value="user-lea""#), "{html}");
    assert!(html.contains("Thea"), "{html}");
    assert!(html.contains(r#"autocomplete="off""#), "{html}");
    assert!(!html.contains("jf-admin-key"));

    let profile_url = format!("/manage/quellen/{id}/profile/1");
    let response = app
        .clone()
        .oneshot(b.post(
            &profile_url,
            &[("jellyfin_user", "user-lea"), ("password", "falsch")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(!html.contains("falsch\""), "{html}");
    assert!(assignment(&state.db, id, user, 1).await.is_none());

    // An id that is not one of the server's users is refused.
    let response = app
        .clone()
        .oneshot(b.post(
            &profile_url,
            &[
                ("jellyfin_user", "user-fremd"),
                ("password", "lea-passwort"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let response = app
        .clone()
        .oneshot(b.post(
            &profile_url,
            &[("jellyfin_user", "user-lea"), ("password", "lea-passwort")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        assignment(&state.db, id, user, 1).await,
        Some(Credential(
            br#"{"user_id":"user-lea","token":"lea-token"}"#.to_vec()
        ))
    );
    let details: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT details FROM tivio.audit_log WHERE actor_user_id = $1 AND action = 'source.assign'",
    )
    .bind(user)
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert_eq!(details.len(), 1);
    let text = details[0].to_string();
    assert!(
        !text.contains("lea-passwort") && !text.contains("lea-token"),
        "{text}"
    );
}

#[tokio::test]
async fn connection_test_reports_without_secrets() {
    let Some((db_url, state)) = setup("connection_test_reports_without_secrets").await else {
        return;
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .and(query_param("username", "xt-user-geheim"))
        .and(query_param("password", "xt-pass-geheim"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"user_info": {"auth": 1, "username": "xt-user-geheim"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user_info": {"auth": 0}})))
        .mount(&server)
        .await;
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
    let good = xtream_source(&app, &b, &uri, "xt-user-geheim", "xt-pass-geheim").await;
    let bad = xtream_source(&app, &b, &uri, "xt-user-geheim", "falsches-passwort").await;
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
    let offline = xtream_source(&app, &b, "http://127.0.0.1:9", "u", "p").await;
    let hanging = xtream_source(&app, &b, &slow.uri(), "u", "p").await;

    let mut results = Vec::new();
    for id in [good, bad, jellyfin, offline, hanging] {
        let started = Instant::now();
        let response = app
            .clone()
            .oneshot(b.htmx_post(&format!("/manage/quellen/{id}/test")))
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "timeout too long"
        );
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        for leak in [
            "xt-user-geheim",
            "xt-pass-geheim",
            "falsches-passwort",
            "jf-geheim",
            "player_api",
            "127.0.0.1",
            "<html",
        ] {
            assert!(!html.contains(leak), "{leak} in {html}");
        }
        results.push(html);
    }
    assert!(results[0].contains("Verbunden"), "{}", results[0]);
    for html in &results[1..] {
        assert!(!html.contains("Verbunden"), "{html}");
    }
    assert!(results[1].contains("Anmeldung abgelehnt"), "{}", results[1]);
    assert!(results[2].contains("Anmeldung abgelehnt"), "{}", results[2]);
    assert!(results[3].contains("nicht erreichbar"), "{}", results[3]);
    assert!(results[4].contains("nicht erreichbar"), "{}", results[4]);
}

#[tokio::test]
async fn create_validates_and_delete_removes() {
    let Some((db_url, state)) = setup("create_validates_and_delete_removes").await else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);

    let response = app
        .clone()
        .oneshot(b.get("/manage/quellen/neu"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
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
        // no name
        vec![
            ("kind", "plex"),
            ("name", " "),
            ("public_url", "https://plex.example"),
        ],
        // credentials in the address
        vec![
            ("kind", "plex"),
            ("name", "Plex"),
            ("public_url", "https://user:pw@plex.example"),
        ],
        // not http(s)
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
        // Jellyfin needs the admin key, Xtream a login
        vec![
            ("kind", "jellyfin"),
            ("name", "J"),
            ("public_url", "https://j.example"),
        ],
        vec![
            ("kind", "xtream"),
            ("name", "X"),
            ("public_url", "https://x.example"),
            ("xtream_username", "nur-name"),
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

    let id = xtream_source(&app, &b, "https://x.example", "u", "p").await;
    let response = app
        .clone()
        .oneshot(b.post(&format!("/manage/quellen/{id}/profile/1"), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    // Xtream without a profile login: the profile's access copies the source-wide one.
    assert_eq!(
        assignment(&state.db, id, user, 1).await,
        Some(Credential(br#"{"username":"u","password":"p"}"#.to_vec()))
    );
    let html = body_text(app.clone().oneshot(b.get("/manage/quellen")).await.unwrap()).await;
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

    let actions: Vec<String> = audit_actions(&state.db, user)
        .await
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    // The profile's own access went with the source: its grant is logged too.
    assert_eq!(
        actions,
        [
            "source.create",
            "source.assign",
            "access.grant_dropped",
            "source.delete"
        ]
    );
}

// ---------------------------------------------------------------------------
// Fix round 1: SSRF guard (R33), Plex owner check unknown (R32)
// ---------------------------------------------------------------------------

/// State with the production default: sources of non-admins may only reach
/// public addresses.
async fn guarded_setup(test: &str) -> Option<(String, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.allow_private_sources = false;
    let state = tivio::AppState::new(config, common::pool(&db_url).await);
    Some((db_url, state))
}

async fn make_admin(pool: &PgPool, user: UserId) {
    sqlx::query("INSERT INTO tivio.instance_admins (user_id) VALUES ($1)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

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
async fn private_addresses_blocked_for_non_admin_sources() {
    let Some((db_url, state)) =
        guarded_setup("private_addresses_blocked_for_non_admin_sources").await
    else {
        return;
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user_info": {"auth": 1}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"Id": "u", "Name": "U"}])))
        .mount(&server)
        .await;
    let (user, _) = common::create_user(&db_url).await;
    let (admin, _) = common::create_user(&db_url).await;
    make_admin(&state.db, admin).await;
    let app = app(state.clone());
    let b = browser(user);
    let a = browser(admin);
    let port = server.address().port();

    // Loopback by IP literal and by a name that resolves to it.
    let literal = xtream_source(&app, &b, &server.uri(), "u", "p").await;
    let named = xtream_source(&app, &b, &format!("http://localhost:{port}"), "u", "p").await;
    for id in [literal, named] {
        let html = test_result(&app, &b, id).await;
        assert!(html.contains("Adresse nicht erlaubt"), "{html}");
        assert!(
            !html.contains("127.0.0.1") && !html.contains("localhost"),
            "{html}"
        );
    }
    // The Jellyfin user list (edit page) is blocked as well.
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
    let html = body_text(
        app.clone()
            .oneshot(b.get(&format!("/manage/quellen/{jellyfin}")))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("Adresse nicht erlaubt"), "{html}");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "a blocked source reached the server"
    );

    // The same address works for a source owned by an admin.
    let admin_source = xtream_source(&app, &a, &server.uri(), "u", "p").await;
    let html = test_result(&app, &a, admin_source).await;
    assert!(html.contains("Verbunden"), "{html}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // Only admins get, and may set, the internal address.
    let html = body_text(
        app.clone()
            .oneshot(b.get("/manage/quellen/neu"))
            .await
            .unwrap(),
    )
    .await;
    assert!(!html.contains(r#"name="internal_url""#), "{html}");
    let html = body_text(
        app.clone()
            .oneshot(a.get("/manage/quellen/neu"))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains(r#"name="internal_url""#), "{html}");
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tivio.sources WHERE owner_user_id = $1")
            .bind(user)
            .fetch_one(&state.db)
            .await
            .unwrap()
    };
    let before = count().await;
    let response = app
        .clone()
        .oneshot(b.post(
            "/manage/quellen/neu",
            &[
                ("kind", "plex"),
                ("name", "Plex"),
                ("public_url", "https://plex.example"),
                ("internal_url", "http://192.168.3.99:32400"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    assert!(html.contains("nur Administratoren"), "{html}");
    assert_eq!(count().await, before);

    // An internal address an admin set stays when the owner edits the source.
    sqlx::query("UPDATE tivio.sources SET internal_url = 'http://10.0.0.5:8080' WHERE id = $1")
        .bind(literal)
        .execute(&state.db)
        .await
        .unwrap();
    let html = body_text(
        app.clone()
            .oneshot(b.get(&format!("/manage/quellen/{literal}")))
            .await
            .unwrap(),
    )
    .await;
    assert!(!html.contains(r#"name="internal_url""#), "{html}");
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
    let response = app
        .clone()
        .oneshot(b.post(
            &format!("/manage/quellen/{literal}"),
            &[
                ("name", "Anders"),
                ("public_url", "https://iptv.example"),
                ("internal_url", "http://127.0.0.1:1"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let source = db::get_source_for(&state.db, &actor(user), literal)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(source.name, "Umbenannt");
    assert_eq!(source.internal_url.as_deref(), Some("http://10.0.0.5:8080"));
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
        let id = create(
            &app,
            &b,
            &[
                ("kind", "plex"),
                ("name", "Plex"),
                ("public_url", &server.uri()),
            ],
        )
        .await;
        let profile_url = format!("/manage/quellen/{id}/profile/1");
        let started = Instant::now();
        let response = app
            .clone()
            .oneshot(b.post(&profile_url, &[("token", "unklar-token")]))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body_text(response).await;
        assert!(
            html.contains("Konnte nicht geprüft werden, ob dieser Token Vollzugriff hat."),
            "{html}"
        );
        assert!(html.contains(r#"name="owner_ack""#), "{html}");
        assert!(!html.contains("unklar-token"));
        assert!(assignment(&state.db, id, user, 1).await.is_none());

        let response = app
            .clone()
            .oneshot(b.post(
                &profile_url,
                &[("token", "unklar-token"), ("owner_ack", "on")],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(assignment(&state.db, id, user, 1).await.is_some());
    }
}

#[tokio::test]
async fn test_without_credential_and_invalid_urls_not_echoed() {
    let Some((db_url, state)) = setup("test_without_credential_and_invalid_urls_not_echoed").await
    else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let b = browser(user);
    let id = xtream_source(&app, &b, "https://iptv.example", "u", "p").await;
    sqlx::query("UPDATE tivio.sources SET secret_enc = NULL WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
    let html = test_result(&app, &b, id).await;
    assert!(html.contains("Kein Zugang hinterlegt"), "{html}");
    assert!(!html.contains("Anmeldung abgelehnt"), "{html}");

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

/// The profile form keeps an access "Profil N"; when an admin gave that
/// access to another account, saving answers 409 with a message (no 500)
/// and changes nothing.
#[tokio::test]
async fn profile_access_granted_elsewhere_is_a_conflict() {
    let Some((db_url, state)) = setup("profile_access_granted_elsewhere_is_a_conflict").await
    else {
        return;
    };
    let (a, _) = common::create_user(&db_url).await;
    let (b_user, _) = common::create_user(&db_url).await;
    let (adm, _) = common::create_user(&db_url).await;
    let admin = Actor {
        user_id: adm,
        is_admin: true,
    };
    let app = app(state.clone());
    let owner = browser(a);
    let id = xtream_source(&app, &owner, "https://x.example", "u", "p").await;
    let access = db::create_access(
        &state.db,
        &common::SECRET_KEY,
        &actor(a),
        id,
        "Profil 1",
        &db::AccessCredential::Xtream {
            username: "gast".to_owned(),
            password: "gast-pass".to_owned(),
        },
    )
    .await
    .unwrap();
    db::submit_source(&state.db, "https://tivio.example", &actor(a), id)
        .await
        .unwrap();
    db::accept_source(&state.db, "https://tivio.example", &admin, id)
        .await
        .unwrap();
    db::grant_access(&state.db, &admin, access, b_user)
        .await
        .unwrap();

    let response = app
        .clone()
        .oneshot(owner.post(
            &format!("/manage/quellen/{id}/profile/1"),
            &[("xtream_username", "neu"), ("xtream_password", "neu-pass")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains("schon an ein anderes Konto vergeben"),
        "{html}"
    );
    assert!(assignment(&state.db, id, a, 1).await.is_none());
    let views = db::list_accesses(&state.db, &admin, id).await.unwrap();
    assert_eq!(views[0].granted_to, Some(b_user));
}
