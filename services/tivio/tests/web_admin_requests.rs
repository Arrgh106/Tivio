//! Root's page "Anfragen" (`/manage/verwaltung/anfragen`): the connections
//! to Radarr and Sonarr and the right to request per profile.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::db::requests::{self as service_db, ServiceUpdate};
use tivio::db::{Actor, ProfileRef};
use tivio::requests::arr::ServiceKind;
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{any, header as header_is, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PUBLIC_URL: &str = "https://tivio.example";
const PAGE: &str = "/manage/verwaltung/anfragen";

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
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

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

/// Root in these tests, one at a time: the services are one row per kind
/// for the whole database, and Root's audit rows can only be told apart by
/// where the log stood when the test started (see `web_admin.rs`).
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

async fn setup(test: &str) -> Option<(String, MockServer, tivio::AppState)> {
    let db_url = common::db_url(test)?;
    common::only_tivio_off(&db_url).await;
    let gotrue = MockServer::start().await;
    let state = common::state(&db_url, &gotrue.uri()).await;
    Some((db_url, gotrue, state))
}

/// Removes the stored service of `kind`, if any.
async fn clear_service(pool: &PgPool, kind: ServiceKind) {
    sqlx::query("DELETE FROM tivio.request_services WHERE kind = $1")
        .bind(kind.as_str())
        .execute(pool)
        .await
        .unwrap();
}

async fn store_service(pool: &PgPool, kind: ServiceKind, url: &str, key: &str) {
    service_db::save_request_service(
        pool,
        &common::SECRET_KEY,
        PUBLIC_URL,
        &Actor::Root,
        kind,
        ServiceUpdate {
            url: url.to_owned(),
            api_key: Some(key.to_owned()),
            quality_profile_id: None,
            quality_profile_name: None,
            root_folder_path: None,
            minimum_availability: None,
        },
    )
    .await
    .unwrap();
}

fn profile(user_id: UserId, profile_index: i16) -> ProfileRef {
    ProfileRef {
        user_id,
        profile_index,
    }
}

async fn create_profile(pool: &PgPool, p: ProfileRef) {
    sqlx::query("INSERT INTO public.profiles (user_id, profile_index, name) VALUES ($1, $2, $3)")
        .bind(p.user_id)
        .bind(i32::from(p.profile_index))
        .bind(format!("Kinder {}", p.profile_index))
        .execute(pool)
        .await
        .expect("insert profile");
}

#[tokio::test]
async fn user_sessions_get_404() {
    let Some((db_url, gotrue, state)) = setup("user_sessions_get_404").await else {
        return;
    };
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&gotrue)
        .await;
    let (user, _) = common::create_user(&db_url).await;
    let app = app(state);
    let b = user_browser(user);

    let (status, _) = send(&app, b.get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "GET {PAGE}");
    let posts = [
        PAGE.to_owned(),
        format!("{PAGE}/radarr"),
        format!("{PAGE}/radarr/test"),
        format!("{PAGE}/sonarr/loeschen"),
        format!("{PAGE}/recht/{user}/1"),
    ];
    for uri in &posts {
        let (status, _) = send(
            &app,
            b.post(
                uri,
                &[("url", "http://127.0.0.1:9"), ("api_key", "k"), ("on", "1")],
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "POST {uri}");
    }
}

#[tokio::test]
async fn save_seals_the_key_and_never_shows_it() {
    let Some((_db_url, _gotrue, state)) = setup("save_seals_the_key_and_never_shows_it").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Radarr).await;
    let app = app(state);
    let uri = format!("{PAGE}/radarr");

    // A new service needs a key.
    let (status, html) = send(
        &app,
        a.browser.post(
            &uri,
            &[("url", "http://radarr.local:7878"), ("api_key", "")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Bitte den API-Schlüssel angeben."), "{html}");
    // Addresses with credentials are refused.
    let (status, _) = send(
        &app,
        a.browser.post(
            &uri,
            &[("url", "http://u:p@radarr.local:7878"), ("api_key", "k")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let fields = [
        ("url", "http://radarr.local:7878"),
        ("api_key", "geheim-123"),
        ("quality_profile_id", "4"),
        ("quality_profile_name", "1080p eigen"),
        ("root_folder_path", "/movies"),
        ("minimum_availability", "released"),
    ];
    let (status, _) = send(&app, a.browser.post(&uri, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT api_key_enc FROM tivio.request_services WHERE kind = 'radarr'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!sealed.windows(10).any(|w| w == b"geheim-123"));
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.api_key, "geheim-123");
    assert_eq!(stored.url, "http://radarr.local:7878");
    assert_eq!(stored.quality_profile_id, Some(4));
    assert_eq!(stored.quality_profile_name.as_deref(), Some("1080p eigen"));
    assert_eq!(stored.root_folder_path.as_deref(), Some("/movies"));
    assert_eq!(stored.minimum_availability.as_deref(), Some("released"));
    assert!(stored.is_complete());
    assert!(!format!("{stored:?}").contains("geheim-123"));

    let (status, html) = send(&app, a.browser.get(PAGE)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("geheim-123"), "{html}");
    assert!(html.contains("http://radarr.local:7878"), "{html}");
    // The stored key: dots, its last four characters, "hinterlegt".
    assert!(html.contains("data-secret-stored"), "{html}");
    assert!(html.contains("data-secret-tail>-123<"), "{html}");
    assert!(!html.contains("geheim"), "{html}");
    // The stored choices are fixed values, sent again with the form.
    assert!(
        html.contains(r#"<input type="hidden" name="radarr.quality_profile_id" value="4">"#),
        "{html}"
    );
    assert!(html.contains(r#"value="/movies""#), "{html}");
    // The profile is shown by its name.
    assert!(
        html.contains(
            r#"<input type="hidden" name="radarr.quality_profile_name" value="1080p eigen">"#
        ),
        "{html}"
    );
    assert!(html.contains(">1080p eigen</dd>"), "{html}");
    assert!(!html.contains("#4"), "{html}");

    // Saved again without a key: the key stays.
    let mut again = fields;
    again[1] = ("api_key", "");
    let (status, _) = send(&app, a.browser.post(&uri, &again)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.api_key, "geheim-123");

    let audit = a.audit(&pool).await;
    assert_eq!(audit.len(), 2, "{audit:?}");
    for (action, target, details) in &audit {
        assert_eq!(action, "request_service.update");
        assert_eq!(target, "request_service:radarr");
        assert!(!details.to_string().contains("geheim-123"));
        assert!(!details.to_string().contains("radarr.local"));
    }
    assert_eq!(
        audit[0].2,
        json!({
            "kind": "radarr",
            "url_changed": true,
            "key_changed": true,
            "quality_profile_id": 4,
            "root_folder_path": "/movies",
            "minimum_availability": "released",
        })
    );
    assert_eq!(audit[1].2["key_changed"], json!(false));
    assert_eq!(audit[1].2["url_changed"], json!(false));
}

#[tokio::test]
async fn test_partial_offers_profiles_and_folders() {
    let Some((_db_url, _gotrue, state)) = setup("test_partial_offers_profiles_and_folders").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    let radarr = MockServer::start().await;
    let ok = |body: Value| ResponseTemplate::new(200).set_body_json(body);
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header_is("X-Api-Key", "richtig"))
        .respond_with(ok(json!({"appName": "Radarr", "version": "5.0"})))
        .mount(&radarr)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/qualityprofile"))
        .and(header_is("X-Api-Key", "richtig"))
        .respond_with(ok(json!([
            {"id": 1, "name": "Any"},
            {"id": 4, "name": "1080p eigen"}
        ])))
        .mount(&radarr)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/rootfolder"))
        .and(header_is("X-Api-Key", "richtig"))
        .respond_with(ok(json!([{"path": "/movies", "freeSpace": 1}])))
        .mount(&radarr)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(401))
        .with_priority(10)
        .mount(&radarr)
        .await;
    // Stored with a wrong key.
    store_service(&pool, ServiceKind::Radarr, &radarr.uri(), "falsch").await;
    let app = app(state);
    let uri = format!("{PAGE}/radarr/test");

    // The key in the form wins over the stored one.
    let (status, html) = send(
        &app,
        a.browser
            .post(&uri, &[("url", &radarr.uri()), ("api_key", "richtig")]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Verbunden"), "{html}");
    assert!(
        html.contains(r#"<option value="4">1080p eigen</option>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<option value="/movies">/movies</option>"#),
        "{html}"
    );
    assert!(html.contains(r#"<option value="announced">"#), "{html}");
    assert!(html.contains(r#"<option value="inCinemas">"#), "{html}");
    assert!(
        html.contains(r#"<option value="released" selected>"#),
        "{html}"
    );
    assert!(!html.contains("richtig"), "{html}");
    // The names of the offered profiles go along with the form.
    let names = r#"{"1":"Any","4":"1080p eigen"}"#;
    let names_attr = names.replace('"', "&#34;");
    assert!(
        html.contains(&format!(
            r#"name="radarr.quality_profile_names" value="{names_attr}""#
        )) || html.contains(&format!(
            r#"name="radarr.quality_profile_names" value="{}""#,
            r#"{"4":"1080p eigen","1":"Any"}"#.replace('"', "&#34;")
        )),
        "{html}"
    );
    // Saving after the test keeps the chosen profile's name.
    let (status, _) = send(
        &app,
        a.browser.post(
            &format!("{PAGE}/radarr"),
            &[
                ("url", &radarr.uri()),
                ("api_key", "falsch"),
                ("quality_profile_id", "4"),
                ("quality_profile_names", names),
                ("root_folder_path", "/movies"),
                ("minimum_availability", "released"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.quality_profile_name.as_deref(), Some("1080p eigen"));

    // The chosen values of the form stay selected.
    let (_, html) = send(
        &app,
        a.browser.post(
            &uri,
            &[
                ("url", &radarr.uri()),
                ("api_key", "richtig"),
                ("quality_profile_id", "4"),
                ("minimum_availability", "inCinemas"),
            ],
        ),
    )
    .await;
    assert!(
        html.contains(r#"<option value="4" selected>1080p eigen</option>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<option value="inCinemas" selected>"#),
        "{html}"
    );

    // Without a key in the form the stored (wrong) one is used; the
    // choices of the form stay as fixed values.
    let (status, html) = send(
        &app,
        a.browser.post(
            &uri,
            &[
                ("url", &radarr.uri()),
                ("api_key", ""),
                ("quality_profile_id", "4"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains("Anmeldung abgelehnt. Zugangsdaten prüfen."),
        "{html}"
    );
    assert!(!html.contains("<option"), "{html}");
    assert!(
        html.contains(r#"<input type="hidden" name="radarr.quality_profile_id" value="4">"#),
        "{html}"
    );

    // The page's form sends the names with the service in front.
    let (status, html) = send(
        &app,
        a.browser.post(
            &uri,
            &[
                ("radarr.url", &radarr.uri()),
                ("k:radarr", "richtig"),
                ("sonarr.url", "http://sonarr.local:8989"),
                ("k:sonarr", "anderer"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Verbunden"), "{html}");
    assert!(
        html.contains(r#"<option value="4">1080p eigen</option>"#),
        "{html}"
    );
    assert!(!html.contains("richtig"), "{html}");
    clear_service(&pool, ServiceKind::Radarr).await;
}

#[tokio::test]
async fn rights_list_shows_every_profile_and_toggles() {
    let Some((db_url, _gotrue, state)) = setup("rights_list_shows_every_profile_and_toggles").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    let (user, email) = common::create_user(&db_url).await;
    create_profile(&pool, profile(user, 2)).await;
    let app = app(state);

    let (status, html) = send(&app, a.browser.get(PAGE)).await;
    assert_eq!(status, StatusCode::OK);
    let rows: Vec<&str> = html
        .split(&format!(r#"data-right="{user}:"#))
        .skip(1)
        .collect();
    assert_eq!(rows.len(), 2, "{html}");
    assert!(rows[0].starts_with('1') && rows[0].contains("Profil 1"));
    assert!(rows[0].contains(&email));
    assert!(rows[1].starts_with('2') && rows[1].contains("Kinder 2"));
    assert!(rows[1].contains(r#"aria-checked="false""#));
    // The sidebar marks the page.
    assert!(
        html.contains(r#"<a href="/manage/verwaltung/anfragen" class="side-link side-link-active" aria-current="page">"#),
        "{html}"
    );

    let p = profile(user, 2);
    assert!(!service_db::may_request(&pool, p).await.unwrap());
    let (status, _) = send(
        &app,
        a.browser
            .post(&format!("{PAGE}/recht/{user}/2"), &[("on", "1")]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(service_db::may_request(&pool, p).await.unwrap());
    let (_, html) = send(&app, a.browser.get(PAGE)).await;
    let row = html
        .split(&format!(r#"data-right="{user}:2""#))
        .nth(1)
        .unwrap();
    assert!(row.contains(r#"aria-checked="true""#), "{row}");

    // Profile 3 does not exist; `on` must be 0 or 1.
    let (status, _) = send(
        &app,
        a.browser
            .post(&format!("{PAGE}/recht/{user}/3"), &[("on", "1")]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        &app,
        a.browser
            .post(&format!("{PAGE}/recht/{user}/2"), &[("on", "ja")]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let audit = a.audit(&pool).await;
    assert_eq!(
        audit,
        vec![(
            "profile.request_right".to_owned(),
            format!("profile:{user}:2"),
            json!({"on": true})
        )]
    );

    let (status, _) = send(
        &app,
        a.browser
            .post(&format!("{PAGE}/recht/{user}/2"), &[("on", "0")]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(!service_db::may_request(&pool, p).await.unwrap());
}

#[tokio::test]
async fn deleting_a_profile_drops_its_request_right() {
    let Some(db_url) = common::db_url("deleting_a_profile_drops_its_request_right") else {
        return;
    };
    let pool = common::pool(&db_url).await;
    // Root's audit rows of this test must not show up in the others.
    let _a = root_admin(&pool).await;
    let (user, _) = common::create_user(&db_url).await;
    let p = profile(user, 2);
    create_profile(&pool, p).await;
    service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, p, true)
        .await
        .unwrap();
    assert!(service_db::may_request(&pool, p).await.unwrap());

    let admin = common::admin_pool(&db_url).await;
    sqlx::query("SELECT public.delete_profile_scoped_data($1, 2)")
        .bind(user)
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    assert!(!service_db::may_request(&pool, p).await.unwrap());
}

#[tokio::test]
async fn delete_service_writes_audit() {
    let Some((_db_url, _gotrue, state)) = setup("delete_service_writes_audit").await else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    store_service(&pool, ServiceKind::Sonarr, "http://sonarr.local:8989", "k").await;
    let since_store = a.audit(&pool).await.len();
    let app = app(state);

    let (_, html) = send(&app, a.browser.get(PAGE)).await;
    // Removing the service is a button of its own behind a confirmation
    // dialog, apart from the key field.
    assert!(html.contains(r#"popovertarget="sonarr-delete""#), "{html}");
    let dialog = html
        .split(r#"<div id="sonarr-delete" popover"#)
        .nth(1)
        .expect("dialog")
        .split("</div>")
        .next()
        .unwrap();
    assert!(
        dialog.contains(r#"action="/manage/verwaltung/anfragen/sonarr/loeschen#dienste""#),
        "{dialog}"
    );
    let (status, _) = send(
        &app,
        a.browser.post(&format!("{PAGE}/sonarr/loeschen"), &[]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Sonarr)
            .await
            .unwrap()
            .is_none()
    );
    let audit = a.audit(&pool).await;
    assert_eq!(
        audit[since_store..],
        [(
            "request_service.delete".to_owned(),
            "request_service:sonarr".to_owned(),
            json!({"kind": "sonarr"})
        )]
    );
}

/// Without a name (e.g. saved before the test listed the profiles) the
/// profile shows by its id.
#[tokio::test]
async fn profile_without_name_shows_its_id() {
    let Some((_db_url, _gotrue, state)) = setup("profile_without_name_shows_its_id").await else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Radarr).await;
    service_db::save_request_service(
        &pool,
        &common::SECRET_KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        ServiceUpdate {
            url: "http://radarr.local:7878".to_owned(),
            api_key: Some("k".to_owned()),
            quality_profile_id: Some(4),
            quality_profile_name: None,
            root_folder_path: Some("/movies".to_owned()),
            minimum_availability: Some("released".to_owned()),
        },
    )
    .await
    .unwrap();
    let app = app(state);
    let (_, html) = send(&app, a.browser.get(PAGE)).await;
    assert!(html.contains(">#4</dd>"), "{html}");
    clear_service(&pool, ServiceKind::Radarr).await;
}

/// The stored key only ever goes to the stored address: a changed address
/// without a typed key asks for the key and sends nothing.
#[tokio::test]
async fn stored_key_only_goes_to_the_stored_address() {
    let Some((_db_url, _gotrue, state)) = setup("stored_key_only_goes_to_the_stored_address").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    let old = MockServer::start().await;
    let new = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"appName": "Radarr"})))
        .mount(&new)
        .await;
    store_service(&pool, ServiceKind::Radarr, &old.uri(), "geheim-alt").await;
    let app = app(state);
    let hint = "Für eine geänderte Adresse bitte den API-Schlüssel erneut eingeben.";

    let (status, html) = send(
        &app,
        a.browser.post(
            &format!("{PAGE}/radarr/test"),
            &[("url", &new.uri()), ("api_key", "")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(hint), "{html}");

    let (status, html) = send(
        &app,
        a.browser.post(
            &format!("{PAGE}/radarr"),
            &[("url", &new.uri()), ("api_key", "")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(hint), "{html}");
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.url, old.uri());

    let received = new.received_requests().await.unwrap();
    assert!(
        received
            .iter()
            .all(|r| r.headers.get("x-api-key").is_none_or(|v| v != "geheim-alt")),
        "{received:?}"
    );
    assert!(received.is_empty(), "{received:?}");

    // The stored address with a trailing slash is the same address.
    let (status, _) = send(
        &app,
        a.browser.post(
            &format!("{PAGE}/radarr"),
            &[("url", &format!("{}/", old.uri())), ("api_key", "")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    clear_service(&pool, ServiceKind::Radarr).await;
}

/// A key that no longer opens: the page still renders and asks for the key
/// again, the service counts as incomplete (no add-on row for rights only)
/// until a new key is saved.
#[tokio::test]
async fn unreadable_key_marks_the_service_unusable() {
    let Some((db_url, _gotrue, state)) = setup("unreadable_key_marks_the_service_unusable").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    sqlx::query("DELETE FROM tivio.request_services")
        .execute(&pool)
        .await
        .unwrap();
    let complete = |key: Option<&str>| ServiceUpdate {
        url: "http://radarr.local:7878".to_owned(),
        api_key: key.map(str::to_owned),
        quality_profile_id: Some(4),
        quality_profile_name: Some("1080p eigen".to_owned()),
        root_folder_path: Some("/movies".to_owned()),
        minimum_availability: Some("released".to_owned()),
    };
    service_db::save_request_service(
        &pool,
        &common::SECRET_KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        complete(Some("k")),
    )
    .await
    .unwrap();
    let (user, _) = common::create_user(&db_url).await;
    let p = profile(user, 1);
    service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, p, true)
        .await
        .unwrap();
    let managed = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.addons
              WHERE user_id = $1 AND profile_id = 1 AND managed_by = 'tivio'",
        )
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(managed().await, 1);
    assert!(service_db::any_service_complete(&pool).await.unwrap());

    sqlx::query(
        "UPDATE tivio.request_services SET api_key_enc = '\\x000102030405060708090a0b0c0d0e0f'::bytea
          WHERE kind = 'radarr'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let app = app(state);
    let (status, html) = send(&app, a.browser.get(PAGE)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains("Nicht nutzbar – bitte den API-Schlüssel neu eingeben."),
        "{html}"
    );
    assert!(html.contains("data-secret-unreadable"), "{html}");
    assert!(!service_db::any_service_complete(&pool).await.unwrap());
    assert_eq!(managed().await, 0);

    // Neither the test nor saving uses the broken key.
    let (_, html) = send(
        &app,
        a.browser.post(
            &format!("{PAGE}/radarr/test"),
            &[("url", "http://radarr.local:7878"), ("api_key", "")],
        ),
    )
    .await;
    assert!(
        html.contains("Nicht nutzbar – bitte den API-Schlüssel neu eingeben."),
        "{html}"
    );
    let (status, _) = send(
        &app,
        a.browser.post(
            &format!("{PAGE}/radarr"),
            &[("url", "http://radarr.local:7878"), ("api_key", "")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A new key makes it usable again.
    service_db::save_request_service(
        &pool,
        &common::SECRET_KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        complete(Some("neu")),
    )
    .await
    .unwrap();
    assert!(service_db::any_service_complete(&pool).await.unwrap());
    assert_eq!(managed().await, 1);
    service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, p, false)
        .await
        .unwrap();
    clear_service(&pool, ServiceKind::Radarr).await;
}

/// A profile with the right but no TMDB key to use (none of its own or of
/// profile 1, none on the server) gets a hint: it would never see request
/// entries. With `TMDB_API_KEY` set, no profile needs one.
#[tokio::test]
async fn rights_list_marks_profiles_without_tmdb_key() {
    let Some((db_url, _gotrue, state)) = setup("rights_list_marks_profiles_without_tmdb_key").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    // Without any key: profile 1 may request, profile 2 not.
    let (bare, _) = common::create_user(&db_url).await;
    create_profile(&pool, profile(bare, 2)).await;
    // Profile 1's key also serves profile 2.
    let (keyed, _) = common::create_user(&db_url).await;
    create_profile(&pool, profile(keyed, 2)).await;
    common::set_tmdb_key(&db_url, keyed, 1, "tmdb-key").await;
    for p in [profile(bare, 1), profile(keyed, 2)] {
        service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, p, true)
            .await
            .unwrap();
    }
    let row = |html: &str, user: UserId, index: i16| -> String {
        html.split(&format!(r#"data-right="{user}:{index}""#))
            .nth(1)
            .unwrap()
            .split("</tr>")
            .next()
            .unwrap()
            .to_owned()
    };
    let hint = "Kein TMDB-Schlüssel – keine Anfrage-Einträge";

    let (_, html) = send(&app(state.clone()), a.browser.get(PAGE)).await;
    assert!(row(&html, bare, 1).contains(hint), "{html}");
    assert!(!row(&html, bare, 2).contains(hint), "{html}");
    assert!(!row(&html, keyed, 1).contains(hint), "{html}");
    assert!(!row(&html, keyed, 2).contains(hint), "{html}");

    let mut with_server_key = state;
    with_server_key.tmdb = std::sync::Arc::new(tivio::tmdb::Tmdb::new(Some("server-key".into())));
    let (_, html) = send(&app(with_server_key), a.browser.get(PAGE)).await;
    assert!(!html.contains(hint), "{html}");
}

/// Root's standard TMDB key serves every profile: no hint for it, also
/// without a key of its own.
#[tokio::test]
async fn requests_hint_counts_central_key() {
    let Some((db_url, _gotrue, state)) = setup("requests_hint_counts_central_key").await else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    let (bare, _) = common::create_user(&db_url).await;
    service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, profile(bare, 1), true)
        .await
        .unwrap();
    let hint = "Kein TMDB-Schlüssel – keine Anfrage-Einträge";
    let row = |html: &str| -> String {
        html.split(&format!(r#"data-right="{bare}:1""#))
            .nth(1)
            .unwrap()
            .split("</tr>")
            .next()
            .unwrap()
            .to_owned()
    };
    let (_, html) = send(&app(state.clone()), a.browser.get(PAGE)).await;
    assert!(row(&html).contains(hint), "{html}");

    tivio::integrations::store::save_key(
        &pool,
        &common::SECRET_KEY,
        "tmdb",
        "api_key",
        Some("central"),
    )
    .await
    .unwrap();
    let (_, html) = send(&app(state.clone()), a.browser.get(PAGE)).await;
    let counted = !row(&html).contains(hint);
    tivio::integrations::store::save_key(&pool, &common::SECRET_KEY, "tmdb", "api_key", None)
        .await
        .unwrap();
    assert!(counted, "{html}");
}

/// The page has two tabs, "Dienste" and "Rechte"; the tab "Rechte" counts
/// the profiles that may request. Without script they are anchors and both
/// parts are shown one below the other.
#[tokio::test]
async fn page_has_tabs_and_counts_rights() {
    let Some((db_url, _gotrue, state)) = setup("page_has_tabs_and_counts_rights").await else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    let (user, _) = common::create_user(&db_url).await;
    create_profile(&pool, profile(user, 2)).await;
    for index in [1, 2] {
        service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, profile(user, index), true)
            .await
            .unwrap();
    }
    let on = service_db::request_rights(&pool, &common::SECRET_KEY)
        .await
        .unwrap()
        .iter()
        .filter(|r| r.on)
        .count();
    assert!(on >= 2);
    let app = app(state);

    let (status, html) = send(&app, a.browser.get(PAGE)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r##"href="#dienste""##), "{html}");
    assert!(html.contains(r#"data-tab="dienste""#), "{html}");
    assert!(html.contains(r##"href="#rechte""##), "{html}");
    assert!(html.contains(r#"data-tab="rechte""#), "{html}");
    assert!(html.contains(r#"<section id="dienste""#), "{html}");
    assert!(html.contains(r#"<section id="rechte""#), "{html}");
    assert!(
        html.contains(&format!("data-rights-count>{on}</span>")),
        "{html}"
    );
    assert!(html.contains("/tabs.js?v="), "{html}");
    // Saving goes through the bar of unsaved changes; without script the
    // form has its own button.
    assert!(html.contains("data-unsaved-bar"), "{html}");
    assert!(
        html.contains(
            r#"<form id="settings-form" method="post" action="/manage/verwaltung/anfragen""#
        ),
        "{html}"
    );
    assert!(html.contains("<noscript>"), "{html}");
    // A switch saves at once, back on the tab "Rechte".
    assert!(
        html.contains(&format!(
            r#"action="/manage/verwaltung/anfragen/recht/{user}/2#rechte""#
        )),
        "{html}"
    );
    for index in [1, 2] {
        service_db::set_may_request(&pool, PUBLIC_URL, &Actor::Root, profile(user, index), false)
            .await
            .unwrap();
    }
}

/// A stored key shows only its last four characters; the key field never
/// carries the key, also not after a refused save.
#[tokio::test]
async fn key_field_shows_only_the_last_four() {
    let Some((_db_url, _gotrue, state)) = setup("key_field_shows_only_the_last_four").await else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Sonarr).await;
    store_service(
        &pool,
        ServiceKind::Radarr,
        "http://radarr.local:7878",
        "abcdGEHEIMwxyz",
    )
    .await;
    let app = app(state);

    let (_, html) = send(&app, a.browser.get(PAGE)).await;
    let radarr = html
        .split(r#"data-service="radarr""#)
        .nth(1)
        .expect("radarr row")
        .split(r#"data-service="sonarr""#)
        .next()
        .unwrap();
    assert!(radarr.contains("data-secret-tail>wxyz<"), "{radarr}");
    assert!(radarr.contains(r#"name="k:radarr""#), "{radarr}");
    assert!(radarr.contains(r#"maxlength="1000""#), "{radarr}");
    // The whole key and its head never show (profile ids may contain "abcd").
    assert!(!html.contains("abcdGEHEIM"), "{html}");
    assert!(!html.contains("GEHEIM"), "{html}");
    // The key of a service is required: it can be changed, not removed
    // (removing the service is its own action).
    assert!(radarr.contains("data-secret-change"), "{radarr}");
    assert!(!radarr.contains("data-secret-remove"), "{radarr}");
    // Sonarr is not set up: no key, nothing to remove.
    let sonarr = html.split(r#"data-service="sonarr""#).nth(1).unwrap();
    assert!(sonarr.contains("data-secret-missing"), "{sonarr}");
    assert!(
        !sonarr.contains("popovertarget=\"sonarr-delete\""),
        "{sonarr}"
    );

    // A refused save does not show the typed key again.
    let (status, html) = send(
        &app,
        a.browser.post(
            PAGE,
            &[
                ("radarr.url", "ftp://radarr.local"),
                ("k:radarr", "neuerSCHLUESSEL99"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!html.contains("neuerSCHLUESSEL99"), "{html}");
    assert!(!html.contains("GEHEIM"), "{html}");
    clear_service(&pool, ServiceKind::Radarr).await;
}

/// The page's form holds both services; saving stores only a service whose
/// fields changed (each with its own audit entry), both when both changed,
/// nothing when nothing changed.
#[tokio::test]
async fn saving_the_page_stores_only_changed_services() {
    let Some((_db_url, _gotrue, state)) =
        setup("saving_the_page_stores_only_changed_services").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Sonarr).await;
    clear_service(&pool, ServiceKind::Radarr).await;
    service_db::save_request_service(
        &pool,
        &common::SECRET_KEY,
        PUBLIC_URL,
        &Actor::Root,
        ServiceKind::Radarr,
        ServiceUpdate {
            url: "http://radarr.local:7878".to_owned(),
            api_key: Some("radarr-alt-1".to_owned()),
            quality_profile_id: Some(4),
            quality_profile_name: Some("1080p eigen".to_owned()),
            root_folder_path: Some("/movies".to_owned()),
            minimum_availability: Some("released".to_owned()),
        },
    )
    .await
    .unwrap();
    let before = a.audit(&pool).await.len();
    let app = app(state);
    // The form as the page sends it: Radarr as stored, Sonarr empty.
    let unchanged: Vec<(&str, &str)> = vec![
        ("radarr.url", "http://radarr.local:7878"),
        ("k:radarr", ""),
        ("radarr.quality_profile_id", "4"),
        ("radarr.quality_profile_name", "1080p eigen"),
        ("radarr.root_folder_path", "/movies"),
        ("radarr.minimum_availability", "released"),
        ("sonarr.url", ""),
        ("k:sonarr", ""),
    ];
    let with = |changes: &[(&'static str, &'static str)]| -> Vec<(&'static str, &'static str)> {
        let mut fields: Vec<(&str, &str)> = unchanged
            .iter()
            .filter(|(name, _)| !changes.iter().any(|(n, _)| n == name))
            .copied()
            .collect();
        fields.extend_from_slice(changes);
        fields
    };
    let targets = |audit: &[(String, String, Value)]| -> Vec<String> {
        audit[before..]
            .iter()
            .map(|(_, target, _)| target.clone())
            .collect()
    };

    // Nothing changed: nothing stored.
    let (status, _) = send(&app, a.browser.post(PAGE, &unchanged)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(targets(&a.audit(&pool).await).is_empty());

    // Only Radarr changed.
    let fields = with(&[("radarr.root_folder_path", "/filme")]);
    let (status, _) = send(&app, a.browser.post(PAGE, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let audit = a.audit(&pool).await;
    assert_eq!(targets(&audit), ["request_service:radarr"]);
    assert_eq!(audit.last().unwrap().2["key_changed"], json!(false));
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.root_folder_path.as_deref(), Some("/filme"));
    assert_eq!(stored.api_key, "radarr-alt-1");
    assert!(
        service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Sonarr)
            .await
            .unwrap()
            .is_none()
    );

    // Only Sonarr changed (set up anew); Radarr as stored now.
    let fields: Vec<(&str, &str)> = with(&[
        ("radarr.root_folder_path", "/filme"),
        ("sonarr.url", "http://sonarr.local:8989"),
        ("k:sonarr", "sonarr-schluessel-1"),
    ]);
    let (status, _) = send(&app, a.browser.post(PAGE, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let audit = a.audit(&pool).await;
    assert_eq!(
        targets(&audit),
        ["request_service:radarr", "request_service:sonarr"]
    );
    let sonarr = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Sonarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sonarr.api_key, "sonarr-schluessel-1");

    // Both changed: both stored, each with its own entry.
    let fields: Vec<(&str, &str)> = vec![
        ("radarr.url", "http://radarr.local:7878"),
        ("k:radarr", "radarr-neu-22"),
        ("radarr.root_folder_path", "/filme"),
        ("sonarr.url", "http://sonarr.local:8989"),
        ("k:sonarr", ""),
        ("sonarr.root_folder_path", "/tv"),
    ];
    let (status, _) = send(&app, a.browser.post(PAGE, &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let audit = a.audit(&pool).await;
    assert_eq!(
        targets(&audit)[2..],
        ["request_service:radarr", "request_service:sonarr"]
    );
    for (_, _, details) in &audit[before..] {
        let text = details.to_string();
        assert!(!text.contains("radarr-"), "{text}");
        assert!(!text.contains("sonarr-schluessel"), "{text}");
    }
    let radarr = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(radarr.api_key, "radarr-neu-22");
    let sonarr = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Sonarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sonarr.api_key, "sonarr-schluessel-1");
    assert_eq!(sonarr.root_folder_path.as_deref(), Some("/tv"));

    // Values no page offers are refused, as on the service's own route.
    let (status, _) = send(
        &app,
        a.browser
            .post(PAGE, &with(&[("radarr.minimum_availability", "bald")])),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    clear_service(&pool, ServiceKind::Radarr).await;
    clear_service(&pool, ServiceKind::Sonarr).await;
}

/// A refused service stops the whole save: nothing is stored, the page
/// shows the message at the service and keeps what was typed (but no key).
#[tokio::test]
async fn saving_the_page_stores_nothing_when_a_service_is_refused() {
    let Some((_db_url, _gotrue, state)) =
        setup("saving_the_page_stores_nothing_when_a_service_is_refused").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Sonarr).await;
    clear_service(&pool, ServiceKind::Radarr).await;
    let before = a.audit(&pool).await.len();
    let app = app(state);

    let (status, html) = send(
        &app,
        a.browser.post(
            PAGE,
            &[
                ("radarr.url", "http://radarr.local:7878"),
                ("k:radarr", "radarr-geheim-1"),
                ("sonarr.url", "http://sonarr.local:8989"),
                ("k:sonarr", ""),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let sonarr = html.split(r#"data-service="sonarr""#).nth(1).unwrap();
    assert!(
        sonarr.contains("Bitte den API-Schlüssel angeben."),
        "{sonarr}"
    );
    assert!(
        html.contains(r#"value="http://radarr.local:7878""#),
        "{html}"
    );
    assert!(
        html.contains(r#"value="http://sonarr.local:8989""#),
        "{html}"
    );
    assert!(html.contains("data-unsaved-initial"), "{html}");
    assert!(!html.contains("radarr-geheim-1"), "{html}");
    assert_eq!(a.audit(&pool).await.len(), before);
    for kind in [ServiceKind::Radarr, ServiceKind::Sonarr] {
        assert!(
            service_db::request_service(&pool, &common::SECRET_KEY, kind)
                .await
                .unwrap()
                .is_none()
        );
    }
}

/// A key typed for a service that was not refused is not saved either (one
/// service was): it is asked for again, with the field open, and never
/// shown.
#[tokio::test]
async fn refused_save_asks_again_for_a_typed_key() {
    let Some((_db_url, _gotrue, state)) = setup("refused_save_asks_again_for_a_typed_key").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Sonarr).await;
    store_service(
        &pool,
        ServiceKind::Radarr,
        "http://radarr.local:7878",
        "radarr-alt-1",
    )
    .await;
    let app = app(state);

    let (status, html) = send(
        &app,
        a.browser.post(
            PAGE,
            &[
                ("radarr.url", "http://radarr.local:7878"),
                ("k:radarr", "radarr-neu-99"),
                ("sonarr.url", "http://sonarr.local:8989"),
                ("k:sonarr", ""),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let radarr = html
        .split(r#"data-service="radarr""#)
        .nth(1)
        .unwrap()
        .split(r#"data-service="sonarr""#)
        .next()
        .unwrap();
    assert!(
        radarr.contains("Bitte den API-Schlüssel erneut eingeben – er wurde nicht gespeichert."),
        "{radarr}"
    );
    assert!(
        radarr.contains(r#"class="secret-field is-editing""#),
        "{radarr}"
    );
    assert!(!html.contains("radarr-neu-99"), "{html}");
    let sonarr = html.split(r#"data-service="sonarr""#).nth(1).unwrap();
    assert!(
        sonarr.contains("Bitte den API-Schlüssel angeben."),
        "{sonarr}"
    );
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.api_key, "radarr-alt-1");
    clear_service(&pool, ServiceKind::Radarr).await;
}

/// Several services are saved in one transaction: one refused, none saved.
#[tokio::test]
async fn services_are_saved_together_or_not_at_all() {
    let Some((_db_url, _gotrue, state)) = setup("services_are_saved_together_or_not_at_all").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    clear_service(&pool, ServiceKind::Radarr).await;
    clear_service(&pool, ServiceKind::Sonarr).await;
    let before = a.audit(&pool).await.len();
    let update = |key: Option<&str>| ServiceUpdate {
        url: "http://arr.local:1".to_owned(),
        api_key: key.map(str::to_owned),
        quality_profile_id: None,
        quality_profile_name: None,
        root_folder_path: None,
        minimum_availability: None,
    };
    let saved = service_db::save_request_services(
        &pool,
        &common::SECRET_KEY,
        PUBLIC_URL,
        &Actor::Root,
        vec![
            (ServiceKind::Radarr, update(Some("k"))),
            (ServiceKind::Sonarr, update(None)),
        ],
    )
    .await;
    assert!(
        matches!(saved, Err(tivio::db::Error::Invalid(_))),
        "{saved:?}"
    );
    for kind in [ServiceKind::Radarr, ServiceKind::Sonarr] {
        assert!(
            service_db::request_service(&pool, &common::SECRET_KEY, kind)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(a.audit(&pool).await.len(), before);
}

/// The stored key never goes to a changed address, neither through the
/// test nor through saving the page: both ask for the key, nothing is sent.
#[tokio::test]
async fn changed_address_without_key_sends_nothing() {
    let Some((_db_url, _gotrue, state)) = setup("changed_address_without_key_sends_nothing").await
    else {
        return;
    };
    let pool = state.db.clone();
    let a = root_admin(&pool).await;
    let other = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"appName": "Radarr"})))
        .expect(0)
        .mount(&other)
        .await;
    clear_service(&pool, ServiceKind::Sonarr).await;
    store_service(
        &pool,
        ServiceKind::Radarr,
        "http://radarr.local:7878",
        "geheim-alt",
    )
    .await;
    let app = app(state);
    let hint = "Für eine geänderte Adresse bitte den API-Schlüssel erneut eingeben.";
    let fields = [("radarr.url", other.uri()), ("k:radarr", String::new())];
    let fields: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (*n, v.as_str())).collect();

    let (status, html) = send(
        &app,
        a.browser.post(&format!("{PAGE}/radarr/test"), &fields),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(hint), "{html}");

    let (status, html) = send(&app, a.browser.post(PAGE, &fields)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(hint), "{html}");
    let stored = service_db::request_service(&pool, &common::SECRET_KEY, ServiceKind::Radarr)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.url, "http://radarr.local:7878");
    other.verify().await;
    clear_service(&pool, ServiceKind::Radarr).await;
}
