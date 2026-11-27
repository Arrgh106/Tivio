//! Offers between accounts: the owner offers a source with one restricted
//! access per recipient; the recipient accepts for chosen profiles or
//! declines, and never sees addresses or credentials.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::PgPool;
use tivio::db::{Credential, ProfileRef};
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as header_is, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
}

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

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
}

async fn setup(test: &str) -> Option<(String, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    Some((db_url, state))
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String, Option<String>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let target = response
        .headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_owned());
    (status, body_text(response).await, target)
}

async fn create(app: &Router, b: &Browser, fields: &[(&str, &str)]) -> uuid::Uuid {
    let response = app
        .clone()
        .oneshot(b.post("/manage/quellen/neu", fields))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{fields:?}");
    let id = location(&response)
        .strip_prefix("/manage/quellen/")
        .expect("redirect to the edit page")
        .to_owned();
    uuid::Uuid::parse_str(&id).unwrap()
}

async fn display_name(pool: &PgPool, user: UserId, name: &str) {
    sqlx::query("INSERT INTO tivio.accounts_meta (user_id, display_name) VALUES ($1, $2)")
        .bind(user)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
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

/// State and decrypted access of an offer (`None`: no offer).
async fn offer(
    state: &tivio::AppState,
    source: uuid::Uuid,
    to_user: UserId,
) -> Option<(String, serde_json::Value)> {
    let row: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT state::text, credential_enc FROM tivio.source_offers
          WHERE source_id = $1 AND to_user_id = $2",
    )
    .bind(source)
    .bind(to_user)
    .fetch_optional(&state.db)
    .await
    .unwrap();
    row.map(|(state_text, sealed)| {
        let plain = tivio::crypto::open(
            &common::SECRET_KEY,
            &format!("offer:{source}:{to_user}"),
            &sealed,
        )
        .unwrap();
        (state_text, serde_json::from_slice(&plain).unwrap())
    })
}

async fn assignment(
    pool: &PgPool,
    source: uuid::Uuid,
    user: UserId,
    index: i16,
) -> Option<Credential> {
    tivio::db::assignments_for_profile(
        pool,
        &common::SECRET_KEY,
        ProfileRef {
            user_id: user,
            profile_index: index,
        },
    )
    .await
    .unwrap()
    .into_iter()
    .find(|a| a.source.id == source)
    .map(|a| a.credential)
}

async fn managed_rows(pool: &PgPool, user: UserId, index: i32) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM public.addons
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = 'tivio'",
    )
    .bind(user)
    .bind(index)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn audit_actions(pool: &PgPool, actor: UserId) -> Vec<String> {
    sqlx::query_scalar("SELECT action FROM tivio.audit_log WHERE actor_user_id = $1 ORDER BY id")
        .bind(actor)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A Plex mock whose owner check says "not the owner" for every token.
async fn plex_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/myplex/account"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    server
}

async fn plex_source(app: &Router, owner: &Browser, url: &str) -> uuid::Uuid {
    create(
        app,
        owner,
        &[
            ("kind", "plex"),
            ("name", "Plex Familie"),
            ("public_url", url),
        ],
    )
    .await
}

/// Offers a Plex source with `token` and accepts it for profile 1.
async fn offer_and_accept(
    app: &Router,
    owner: &Browser,
    recipient: &Browser,
    source: uuid::Uuid,
    to_user: UserId,
    token: &str,
) {
    let (status, html, _) = send(
        app,
        owner.post(
            &format!("/manage/quellen/{source}/anbieten"),
            &[("to_user", &to_user.to_string()), ("token", token)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{html}");
    let (status, html, _) = send(
        app,
        recipient.post(
            &format!("/manage/angebote/{source}/annehmen"),
            &[("profile", "1")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{html}");
}

#[tokio::test]
async fn offer_requires_credential() {
    let Some((db_url, state)) = setup("offer_requires_credential").await else {
        return;
    };
    let plex = plex_server().await;
    let jelly = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Users"))
        .and(header_is(
            "Authorization",
            "MediaBrowser Token=\"jf-admin\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"Id": "user-gast", "Name": "Gast"}
        ])))
        .mount(&jelly)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .and(body_json(
            json!({"Username": "Gast", "Pw": "gast-passwort"}),
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"AccessToken": "gast-token"})),
        )
        .mount(&jelly)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&jelly)
        .await;

    let (a, _) = common::create_user(&db_url).await;
    let (b, _) = common::create_user(&db_url).await;
    let (banned, _) = common::create_user(&db_url).await;
    let (disabled, _) = common::create_user(&db_url).await;
    display_name(&state.db, b, "Familie B").await;
    // The page lists every active account of the shared test database, so
    // the hidden accounts get names unique to this run.
    let marker = &uuid::Uuid::new_v4().simple().to_string()[..12];
    let banned_name = format!("Gesperrt Bann {marker}");
    let disabled_name = format!("Gesperrt Konto {marker}");
    display_name(&state.db, banned, &banned_name).await;
    display_name(&state.db, a, "Ich Selbst").await;
    common::ban_user(&db_url, banned).await;
    sqlx::query(
        "INSERT INTO tivio.accounts_meta (user_id, display_name, disabled_at)
         VALUES ($1, $2, now())",
    )
    .bind(disabled)
    .bind(&disabled_name)
    .execute(&state.db)
    .await
    .unwrap();
    let app = app(state.clone());
    let owner = browser(a);

    let plex_id = plex_source(&app, &owner, &plex.uri()).await;
    let offer_url = format!("/manage/quellen/{plex_id}/anbieten");

    // The edit page offers every other active account by display name.
    let (_, html, _) = send(&app, owner.get(&format!("/manage/quellen/{plex_id}"))).await;
    assert!(html.contains(&format!(r#"value="{b}""#)), "{html}");
    assert!(html.contains("Familie B"), "{html}");
    for hidden in [a, banned, disabled] {
        assert!(!html.contains(&format!(r#"value="{hidden}""#)), "{hidden}");
    }
    assert!(!html.contains(marker), "{html}");

    // No access: refused, nothing stored.
    let b_text = b.to_string();
    let (status, _, _) = send(
        &app,
        owner.post(&offer_url, &[("to_user", &b_text), ("token", "")]),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(offer(&state, plex_id, b).await.is_none());

    // Accounts outside the list are refused.
    for target in [a, banned, disabled, uuid::Uuid::new_v4()] {
        let (status, _, _) = send(
            &app,
            owner.post(
                &offer_url,
                &[("to_user", &target.to_string()), ("token", "t")],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{target}");
        assert!(offer(&state, plex_id, target).await.is_none());
    }

    // Only the owner may offer: the recipient gets 404.
    let (status, _, _) = send(
        &app,
        browser(b).post(&offer_url, &[("to_user", &a.to_string()), ("token", "t")]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // With a token it is stored, encrypted, as offered.
    let (status, html, target) = send(
        &app,
        owner.post(
            &offer_url,
            &[("to_user", &b_text), ("token", "b-token-geheim")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{html}");
    assert_eq!(
        target.as_deref(),
        Some(format!("/manage/quellen/{plex_id}").as_str())
    );
    assert_eq!(
        offer(&state, plex_id, b).await,
        Some(("offered".to_owned(), json!({"token": "b-token-geheim"})))
    );
    let (_, html, _) = send(&app, owner.get(&format!("/manage/quellen/{plex_id}"))).await;
    assert!(html.contains("Familie B"), "{html}");
    assert!(!html.contains("b-token-geheim"), "{html}");

    // Jellyfin: user and password are required; the token is stored, never the password.
    let jf = create(
        &app,
        &owner,
        &[
            ("kind", "jellyfin"),
            ("name", "Jellyfin"),
            ("public_url", &jelly.uri()),
            ("admin_key", "jf-admin"),
        ],
    )
    .await;
    let jf_url = format!("/manage/quellen/{jf}/anbieten");
    for fields in [
        vec![
            ("to_user", b_text.as_str()),
            ("jellyfin_user", ""),
            ("password", "x"),
        ],
        vec![
            ("to_user", b_text.as_str()),
            ("jellyfin_user", "user-gast"),
            ("password", "falsch"),
        ],
    ] {
        let (status, html, _) = send(&app, owner.post(&jf_url, &fields)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{fields:?}");
        assert!(!html.contains("falsch\""), "{html}");
        assert!(offer(&state, jf, b).await.is_none());
    }
    let (status, _, _) = send(
        &app,
        owner.post(
            &jf_url,
            &[
                ("to_user", &b_text),
                ("jellyfin_user", "user-gast"),
                ("password", "gast-passwort"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        offer(&state, jf, b).await,
        Some((
            "offered".to_owned(),
            json!({"user_id": "user-gast", "token": "gast-token"})
        ))
    );

    // Xtream without an own login: a copy of the source's login (never empty).
    let xt = create(
        &app,
        &owner,
        &[
            ("kind", "xtream"),
            ("name", "IPTV"),
            ("public_url", "http://iptv.example"),
            ("xtream_username", "quelle-user"),
            ("xtream_password", "quelle-pass"),
        ],
    )
    .await;
    let xt_url = format!("/manage/quellen/{xt}/anbieten");
    let (status, _, _) = send(
        &app,
        owner.post(
            &xt_url,
            &[("to_user", &b_text), ("xtream_username", "nur-name")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(offer(&state, xt, b).await.is_none());
    let (status, _, _) = send(&app, owner.post(&xt_url, &[("to_user", &b_text)])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        offer(&state, xt, b).await,
        Some((
            "offered".to_owned(),
            json!({"username": "quelle-user", "password": "quelle-pass"})
        ))
    );

    // Audit entries without secrets, written by the owner.
    let details: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM tivio.audit_log WHERE actor_user_id = $1 AND action = 'offer.create'",
    )
    .bind(a)
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert_eq!(details.len(), 3);
    for text in details {
        for secret in ["b-token-geheim", "gast", "quelle-pass"] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}

#[tokio::test]
async fn recipient_page_shows_no_url_or_secret() {
    let Some((db_url, state)) = setup("recipient_page_shows_no_url_or_secret").await else {
        return;
    };
    let plex = plex_server().await;
    let (a, a_email) = common::create_user(&db_url).await;
    let (b, _) = common::create_user(&db_url).await;
    let (c, _) = common::create_user(&db_url).await;
    display_name(&state.db, a, "Familie A").await;
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b);

    let source = plex_source(&app, &owner, &plex.uri()).await;
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/anbieten"),
            &[
                ("to_user", &b.to_string()),
                ("token", "angebot-token-geheim"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // An internal address (set by an admin) must not leak either.
    sqlx::query(
        "UPDATE tivio.sources SET internal_url = 'http://192.168.3.99:32400' WHERE id = $1",
    )
    .bind(source)
    .execute(&state.db)
    .await
    .unwrap();

    let leaks = [
        plex.uri(),
        "192.168.3.99".to_owned(),
        "angebot-token-geheim".to_owned(),
        a_email.clone(),
    ];
    for page in ["/manage/angebote", "/manage", "/manage/quellen"] {
        let (status, html, _) = send(&app, recipient.get(page)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        for leak in &leaks {
            assert!(!html.contains(leak.as_str()), "{leak} on {page}: {html}");
        }
        // The sidebar shows the number of open offers.
        assert!(html.contains(r#"data-offer-badge="1""#), "{page}: {html}");
    }
    let (_, html, _) = send(&app, recipient.get("/manage/angebote")).await;
    assert!(html.contains("Plex Familie"), "{html}");
    assert!(html.contains("Plex"), "{html}");
    assert!(html.contains("Familie A"), "{html}");
    assert!(
        html.contains(&format!("/manage/angebote/{source}/annehmen")),
        "{html}"
    );
    // The accept dialog lists the recipient's profiles.
    assert!(html.contains(r#"name="profile""#), "{html}");

    // A third account sees nothing and cannot act on the offer.
    let third = browser(c);
    let (_, html, _) = send(&app, third.get("/manage/angebote")).await;
    assert!(!html.contains("Plex Familie"), "{html}");
    assert!(!html.contains("data-offer-badge"), "{html}");
    for action in ["annehmen", "ablehnen"] {
        let (status, html, _) = send(
            &app,
            third.post(
                &format!("/manage/angebote/{source}/{action}"),
                &[("profile", "1")],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
        assert!(!html.contains("Plex Familie"));
    }
    // Tampered ids are 404 as well.
    for uri in [
        "/manage/angebote/kein-uuid/annehmen".to_owned(),
        format!("/manage/angebote/{}/annehmen", uuid::Uuid::new_v4()),
    ] {
        let (status, _, _) = send(&app, recipient.post(&uri, &[("profile", "1")])).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    // The recipient cannot open the owner's source or its offers.
    for request in [
        recipient.get(&format!("/manage/quellen/{source}")),
        recipient.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zurueckziehen"),
            &[],
        ),
        recipient.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zugang"),
            &[("token", "x")],
        ),
    ] {
        let uri = request.uri().to_string();
        let (status, html, _) = send(&app, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!html.contains("angebot-token-geheim"));
    }
}

#[tokio::test]
async fn accept_assigns_selected_profiles_and_creates_addon_rows() {
    let Some((db_url, state)) =
        setup("accept_assigns_selected_profiles_and_creates_addon_rows").await
    else {
        return;
    };
    let plex = plex_server().await;
    let (a, _) = common::create_user(&db_url).await;
    let (b, _) = common::create_user(&db_url).await;
    insert_profile(&state.db, b, 1, "Eltern").await;
    insert_profile(&state.db, b, 2, "Lea").await;
    insert_profile(&state.db, b, 3, "Thea").await;
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b);
    let source = plex_source(&app, &owner, &plex.uri()).await;
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/anbieten"),
            &[("to_user", &b.to_string()), ("token", "angebot-token")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let accept = format!("/manage/angebote/{source}/annehmen");

    // No profile selected: refused, the offer stays open.
    let (status, html, _) = send(&app, recipient.post(&accept, &[])).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Plex Familie"), "{html}");
    assert_eq!(offer(&state, source, b).await.unwrap().0, "offered");

    // A profile the account does not have: 404, nothing changes.
    let (status, _, _) = send(
        &app,
        recipient.post(&accept, &[("profile", "1"), ("profile", "5")]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(offer(&state, source, b).await.unwrap().0, "offered");
    assert!(assignment(&state.db, source, b, 1).await.is_none());

    let (status, _, target) = send(
        &app,
        recipient.post(&accept, &[("profile", "1"), ("profile", "3")]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(target.as_deref(), Some("/manage/angebote"));
    assert_eq!(offer(&state, source, b).await.unwrap().0, "accepted");
    let expected = Some(Credential::Offer(br#"{"token":"angebot-token"}"#.to_vec()));
    assert_eq!(assignment(&state.db, source, b, 1).await, expected);
    assert_eq!(assignment(&state.db, source, b, 3).await, expected);
    assert!(assignment(&state.db, source, b, 2).await.is_none());
    assert_eq!(managed_rows(&state.db, b, 1).await, 1);
    assert_eq!(managed_rows(&state.db, b, 2).await, 0);
    assert_eq!(managed_rows(&state.db, b, 3).await, 1);
    assert_eq!(audit_actions(&state.db, b).await, ["offer.accept"]);

    // Accepted: no longer open, the page shows it as accepted; accepting again is 404.
    let (_, html, _) = send(&app, recipient.get("/manage/angebote")).await;
    assert!(!html.contains("data-offer-badge"), "{html}");
    assert!(html.contains("Eltern, Thea"), "{html}");
    let (status, _, _) = send(&app, recipient.post(&accept, &[("profile", "2")])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(assignment(&state.db, source, b, 2).await.is_none());

    // An accepted offer is not offered again; its access changes separately
    // and it stays accepted with its assignments. The refusal comes before
    // any request to the media server (no owner check).
    let requests_before = plex.received_requests().await.unwrap().len();
    let (status, html, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/anbieten"),
            &[("to_user", &b.to_string()), ("token", "neu")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("bereits angenommen"), "{html}");
    assert_eq!(
        plex.received_requests().await.unwrap().len(),
        requests_before
    );
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zugang"),
            &[("token", "neuer-token")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        offer(&state, source, b).await,
        Some(("accepted".to_owned(), json!({"token": "neuer-token"})))
    );
    assert_eq!(
        assignment(&state.db, source, b, 3).await,
        Some(Credential::Offer(br#"{"token":"neuer-token"}"#.to_vec()))
    );
    // Without a token the access is not changed.
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zugang"),
            &[("token", "")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn revoke_removes_from_recipient_overview() {
    let Some((db_url, state)) = setup("revoke_removes_from_recipient_overview").await else {
        return;
    };
    let plex = plex_server().await;
    let (a, _) = common::create_user(&db_url).await;
    let (b, _) = common::create_user(&db_url).await;
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b);
    let source = plex_source(&app, &owner, &plex.uri()).await;
    offer_and_accept(&app, &owner, &recipient, source, b, "angebot-token").await;

    let (_, html, _) = send(&app, recipient.get("/manage")).await;
    assert!(html.contains("Plex Familie"), "{html}");
    assert_eq!(managed_rows(&state.db, b, 1).await, 1);

    let (status, _, target) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zurueckziehen"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(target, Some(format!("/manage/quellen/{source}")));
    assert!(offer(&state, source, b).await.is_none());
    assert!(assignment(&state.db, source, b, 1).await.is_none());
    assert_eq!(managed_rows(&state.db, b, 1).await, 0);
    for page in ["/manage", "/manage/quellen", "/manage/angebote"] {
        let (_, html, _) = send(&app, recipient.get(page)).await;
        assert!(!html.contains("Plex Familie"), "{page}: {html}");
    }
    assert!(
        audit_actions(&state.db, a)
            .await
            .contains(&"offer.revoke".to_owned())
    );
    // Revoking again: 404.
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zurueckziehen"),
            &[],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Declining an accepted offer removes it from the profiles as well; a
    // declined offer can be offered again with a new access.
    offer_and_accept(&app, &owner, &recipient, source, b, "zweites-token").await;
    let (status, _, _) = send(
        &app,
        recipient.post(&format!("/manage/angebote/{source}/ablehnen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(offer(&state, source, b).await.unwrap().0, "declined");
    assert!(assignment(&state.db, source, b, 1).await.is_none());
    assert_eq!(managed_rows(&state.db, b, 1).await, 0);
    let (_, html, _) = send(&app, recipient.get("/manage")).await;
    assert!(!html.contains("Plex Familie"), "{html}");
    // Declined: declining again is 404, the access cannot be changed in place.
    let (status, _, _) = send(
        &app,
        recipient.post(&format!("/manage/angebote/{source}/ablehnen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/angebote/{b}/zugang"),
            &[("token", "x")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("/manage/quellen/{source}/anbieten"),
            &[("to_user", &b.to_string()), ("token", "drittes-token")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        offer(&state, source, b).await,
        Some(("offered".to_owned(), json!({"token": "drittes-token"})))
    );
    assert_eq!(
        audit_actions(&state.db, b).await,
        ["offer.accept", "offer.accept", "offer.decline"]
    );
}

async fn make_admin(pool: &PgPool, user: UserId) {
    sqlx::query("INSERT INTO tivio.instance_admins (user_id) VALUES ($1)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn other_accounts_emails_masked_for_non_admins() {
    let Some((db_url, state)) = setup("other_accounts_emails_masked_for_non_admins").await else {
        return;
    };
    let plex = plex_server().await;
    // Neither account has a display name; all test addresses end in @tivio.test.
    let (a, a_email) = common::create_user(&db_url).await;
    let (b, b_email) = common::create_user(&db_url).await;
    let (unconfirmed, _) = common::create_user_with(&db_url, false).await;
    let masked = "t***@t***.test";
    let app = app(state.clone());
    let owner = browser(a);
    let recipient = browser(b);
    let source = plex_source(&app, &owner, &plex.uri()).await;
    let edit = format!("/manage/quellen/{source}");

    // Target dropdown: masked, without the unconfirmed account.
    let (_, html, _) = send(&app, owner.get(&edit)).await;
    assert!(html.contains(&format!(r#"value="{b}""#)), "{html}");
    assert!(html.contains(masked), "{html}");
    assert!(!html.contains(&b_email), "{html}");
    assert!(
        !html.contains(&format!(r#"value="{unconfirmed}""#)),
        "{html}"
    );
    // Unconfirmed accounts are refused on submit as well.
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("{edit}/anbieten"),
            &[("to_user", &unconfirmed.to_string()), ("token", "t")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(offer(&state, source, unconfirmed).await.is_none());

    offer_and_accept(&app, &owner, &recipient, source, b, "angebot-token").await;
    let (status, _, _) = send(
        &app,
        owner.post(
            &format!("{edit}/anbieten"),
            &[("to_user", &b.to_string()), ("token", "x")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Owner's sent-offers list: masked.
    let (_, html, _) = send(&app, owner.get(&edit)).await;
    assert!(html.contains(&format!(r#"data-offer-to="{b}""#)), "{html}");
    assert!(html.contains(masked), "{html}");
    assert!(!html.contains(&b_email), "{html}");
    // Recipient: offers page and sources list name the owner masked.
    for page in ["/manage/angebote", "/manage/quellen"] {
        let (_, html, _) = send(&app, recipient.get(page)).await;
        assert!(html.contains(masked), "{page}: {html}");
        assert!(!html.contains(&a_email), "{page}: {html}");
    }

    // Admins see the full addresses.
    make_admin(&state.db, a).await;
    make_admin(&state.db, b).await;
    let (_, html, _) = send(&app, owner.get(&edit)).await;
    assert!(html.contains(&b_email), "{html}");
    for page in ["/manage/angebote", "/manage/quellen"] {
        let (_, html, _) = send(&app, recipient.get(page)).await;
        assert!(html.contains(&a_email), "{page}: {html}");
    }
}
