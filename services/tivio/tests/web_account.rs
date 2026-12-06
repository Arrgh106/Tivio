//! Devices and advanced (Nuvio dashboard sections "Devices" and
//! "Advanced": sign-in e-mail, password, danger zone): the session list
//! through `list_my_sessions` / `revoke_my_session` and GoTrue's
//! `/logout?scope=others`, the `delete-account` edge function and the
//! password change through a GoTrue login and `PUT /user` — all with the
//! signed-in user's own access token —, and the e-mail change through a
//! GoTrue login and the admin API (`PUT /admin/users/{id}`). wiremock plays
//! gateway and GoTrue.

mod common;

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use jsonwebtoken::{EncodingKey, Header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::session::{self, SessionData, Tokens};
use tivio::{UserId, web};
use tower::ServiceExt;
use wiremock::matchers::{
    body_json, body_partial_json, header as has_header, method, path, query_param,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DEVICES: &str = "/manage/geraete";
const ADVANCED: &str = "/manage/erweitert";
/// The former password page; the form still posts here.
const PASSWORD: &str = "/manage/konto/passwort";
const EMAIL: &str = "/manage/erweitert/email";
const OWN_SESSION: &str = "0b6f1c2e-6a41-4c55-9d2a-3f0a1b2c3d4e";
const TV_SESSION: &str = "7d3e5a10-2b4c-4d6e-8f01-23456789abcd";
const PHONE_SESSION: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

fn clears_session(response: &Response) -> bool {
    set_cookies(response)
        .iter()
        .any(|c| c.starts_with("tivio_session=;") && c.contains("Max-Age=0"))
}

/// An access token like GoTrue issues, with the `session_id` claim.
fn token_with_session(user: UserId, session_id: &str) -> String {
    let claims = json!({
        "sub": user.to_string(),
        "aud": "authenticated",
        "role": "authenticated",
        "session_id": session_id,
        "exp": common::now() + 3600,
    });
    jsonwebtoken::encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(common::JWT_SECRET.as_bytes()),
    )
    .unwrap()
}

struct Browser {
    cookie: String,
    csrf: String,
    token: String,
}

fn browser(user: UserId) -> Browser {
    let token = token_with_session(user, OWN_SESSION);
    let session = SessionData::new(Tokens {
        access_token: token.clone(),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session);
    Browser {
        cookie: set_cookie.split(';').next().unwrap().to_owned(),
        csrf: session::csrf_token(&common::SECRET_KEY, &session.session_id),
        token,
    }
}

fn peer() -> SocketAddr {
    "192.0.2.44:40000".parse().unwrap()
}

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        let mut request = Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(peer()));
        request
    }

    fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", &self.csrf);
        for (name, value) in fields {
            form.append_pair(name, value);
        }
        let mut request = Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(peer()));
        request
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

struct Setup {
    app: Router,
    db: PgPool,
    gateway: MockServer,
    gotrue: MockServer,
    user: UserId,
    email: String,
    b: Browser,
}

async fn setup(test: &str) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let gotrue = MockServer::start().await;
    let mut config = common::config(&db_url, &gotrue.uri());
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let db = state.db.clone();
    let (user, email) = common::create_user(&db_url).await;
    Some(Setup {
        app: tivio::app(state, web::routes()),
        db,
        gateway,
        gotrue,
        user,
        email,
        b: browser(user),
    })
}

impl Setup {
    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// `list_my_sessions` answers this user's sessions as the RPC returns
    /// them (newest first, the current session on top).
    async fn sessions(&self, rows: Value) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/list_my_sessions"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .mount(&self.gateway)
            .await;
    }

    async fn audit(&self) -> Vec<(String, String, Value)> {
        sqlx::query_as(
            "SELECT action, target, details FROM tivio.audit_log
              WHERE actor_user_id = $1 ORDER BY id",
        )
        .bind(self.user)
        .fetch_all(&self.db)
        .await
        .unwrap()
    }
}

fn session_rows() -> Value {
    json!([
        {
            "session_id": TV_SESSION,
            "created_at": "2026-11-20T18:05:00+00:00",
            "last_active_at": "2026-11-27T19:17:00+00:00",
            "client_name": "Tivio TV",
            "client_version": "0.8.1",
            "platform": "Android TV",
            "device_name": "Wohnzimmer-Shield",
            "user_agent": "okhttp/4.12.0",
            "is_current": false
        },
        {
            "session_id": PHONE_SESSION,
            "created_at": "2026-07-01T10:00:00+00:00",
            "last_active_at": null,
            "client_name": "Tivio Mobile",
            "client_version": "",
            "platform": "iOS",
            "device_name": null,
            "user_agent": "Tivio/0.3.0",
            "is_current": false
        },
        {
            "session_id": "11111111-2222-4333-8444-555555555555",
            "created_at": "2026-11-01T10:00:00+00:00",
            "last_active_at": "2026-11-01T10:00:00+00:00",
            "client_name": "Fremder Client",
            "client_version": "1",
            "platform": "Linux",
            "device_name": "nicht zeigen",
            "user_agent": "curl/8",
            "is_current": false
        },
        {
            "session_id": "11111111-2222-4333-8444-666666666666",
            "created_at": "2026-11-01T10:00:00+00:00",
            "last_active_at": "2026-11-01T10:00:00+00:00",
            "client_name": "Nuvio TV",
            "client_version": "0.8.0",
            "platform": "Android TV",
            "device_name": "alte App nicht zeigen",
            "user_agent": "okhttp/4.12.0",
            "is_current": false
        }
    ])
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

#[tokio::test]
async fn devices_lists_the_sessions_like_the_dashboard() {
    let Some(s) = setup("devices_lists_the_sessions_like_the_dashboard").await else {
        return;
    };
    s.sessions(session_rows()).await;
    let response = s.send(s.b.get(DEVICES)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Geräte"), "{html}");
    assert!(html.contains("Kontosicherheit"), "{html}");
    // Only the Tivio apps (no foreign client, no Nuvio name).
    assert!(html.contains("2 Geräte"), "{html}");
    assert!(!html.contains("nicht zeigen"), "{html}");
    assert!(!html.contains("Nuvio TV"), "{html}");
    // Device name, then app · version · system.
    assert!(html.contains("Wohnzimmer-Shield"), "{html}");
    assert!(
        html.contains("Tivio TV · Version 0.8.1 · Android TV"),
        "{html}"
    );
    // Without a device name the app is the title.
    assert!(html.contains("Tivio Mobile"), "{html}");
    // Times in Europe/Berlin (R40).
    assert!(html.contains("Angemeldet seit 20.11.2026, 19:05"), "{html}");
    assert!(html.contains("Zuletzt aktiv"), "{html}");
    // Nuvio's hint.
    assert!(
        html.contains("bis sein aktuelles, kurzlebiges Zugriffstoken abläuft"),
        "{html}"
    );
    // Sign out per device and all others, each with a confirmation.
    assert!(html.contains("Alle anderen Geräte abmelden"), "{html}");
    assert!(html.contains(&format!("value=\"{TV_SESSION}\"")), "{html}");
    assert!(html.contains("popovertarget=\"geraete-andere\""), "{html}");
    // Tivio's own browser session is not registered (no row of its own).
    assert!(!html.contains("Dieses Gerät<"), "{html}");
    assert!(
        html.contains("Diese Tivio-Sitzung erscheint gerade nicht"),
        "{html}"
    );
    // Tokens never end up in the page.
    assert!(!html.contains(&s.b.token), "{html}");
}

#[tokio::test]
async fn the_current_session_is_marked_and_comes_first() {
    let Some(s) = setup("the_current_session_is_marked_and_comes_first").await else {
        return;
    };
    let mut rows = session_rows();
    rows.as_array_mut().unwrap().push(json!({
        "session_id": OWN_SESSION,
        "created_at": "2026-11-27T19:35:00+00:00",
        "last_active_at": "2026-11-27T19:36:00+00:00",
        "client_name": "Tivio Web",
        "client_version": "1.5.12",
        "platform": "Windows",
        "device_name": "Google Chrome on Windows",
        "user_agent": "Mozilla/5.0",
        "is_current": true
    }));
    s.sessions(rows).await;
    let html = body_text(s.send(s.b.get(DEVICES)).await).await;
    assert!(html.contains("Dieses Gerät<"), "{html}");
    assert!(html.contains("Wird gerade verwendet"), "{html}");
    assert!(html.contains("3 Geräte"), "{html}");
    let current = html.find("Google Chrome on Windows").unwrap();
    let tv = html.find("Wohnzimmer-Shield").unwrap();
    assert!(current < tv, "the current device comes first");
    assert!(
        !html.contains("Diese Tivio-Sitzung erscheint gerade nicht"),
        "{html}"
    );
}

#[tokio::test]
async fn no_devices_shows_the_empty_state() {
    let Some(s) = setup("no_devices_shows_the_empty_state").await else {
        return;
    };
    s.sessions(json!([])).await;
    let html = body_text(s.send(s.b.get(DEVICES)).await).await;
    assert!(
        html.contains("Keine registrierten Geräte gefunden"),
        "{html}"
    );
    assert!(html.contains("0 Geräte"), "{html}");
}

#[tokio::test]
async fn gateway_failures_are_framed_not_echoed() {
    let Some(s) = setup("gateway_failures_are_framed_not_echoed").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/list_my_sessions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("geheimer Stacktrace"))
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get(DEVICES)).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let html = body_text(response).await;
    assert!(!html.contains("geheimer Stacktrace"), "{html}");
    assert!(html.contains("Geräte"), "{html}");
}

const FIREFOX_WINDOWS: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0";
/// The browser's id in `tivio_device`.
const DEVICE_ID: &str = "Abcdefghijklmnopqrstu-";

/// The own session as `list_my_sessions` returns it once registered.
fn own_tivio_row() -> Value {
    json!({
        "session_id": OWN_SESSION,
        "created_at": "2026-11-27T19:35:00+00:00",
        "last_active_at": "2026-11-27T19:36:00+00:00",
        "client_name": "Tivio Web",
        "client_version": env!("CARGO_PKG_VERSION"),
        "platform": "Windows",
        "device_name": "Firefox",
        "user_agent": "Mozilla/5.0",
        "is_current": true
    })
}

impl Setup {
    /// `list_my_sessions` answers `rows` for at most `times` calls (mocks
    /// mounted earlier answer first) and expects exactly that many.
    async fn sessions_times(&self, rows: Value, times: u64) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/list_my_sessions"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows))
            .up_to_n_times(times)
            .expect(times)
            .mount(&self.gateway)
            .await;
    }

    /// `register_current_device` answers `response` and expects `times`
    /// calls with this browser's token, id and the Firefox/Windows arguments.
    async fn registration(&self, response: ResponseTemplate, times: u64) {
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/register_current_device"))
            .and(has_header("apikey", "anon-key"))
            .and(has_header("authorization", self.b.bearer().as_str()))
            .and(body_json(json!({
                "p_installation_id": format!("tivio-web-{DEVICE_ID}"),
                "p_client_name": "Tivio Web",
                "p_client_version": env!("CARGO_PKG_VERSION"),
                "p_platform": "Windows",
                "p_device_name": "Firefox",
            })))
            .respond_with(response)
            .expect(times)
            .mount(&self.gateway)
            .await;
    }

    /// A page request of Firefox on Windows with its browser id.
    fn get_with_firefox(&self, uri: &str) -> Request<Body> {
        let mut request = self.b.get(uri);
        let cookie = format!("{}; tivio_device={DEVICE_ID}", self.b.cookie);
        let headers = request.headers_mut();
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        headers.insert(header::USER_AGENT, FIREFOX_WINDOWS.parse().unwrap());
        request
    }
}

#[tokio::test]
async fn a_missing_own_session_is_registered_and_marked() {
    let Some(s) = setup("a_missing_own_session_is_registered_and_marked").await else {
        return;
    };
    // First without the own session, after the registration with it.
    s.sessions_times(session_rows(), 1).await;
    let mut rows = session_rows();
    rows.as_array_mut().unwrap().insert(0, own_tivio_row());
    s.sessions_times(rows, 1).await;
    s.registration(ResponseTemplate::new(200).set_body_json(json!(true)), 1)
        .await;
    let response = s.send(s.get_with_firefox(DEVICES)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("3 Geräte"), "{html}");
    assert!(html.contains("Dieses Gerät<"), "{html}");
    assert!(html.contains("Wird gerade verwendet"), "{html}");
    // Browser as title, then Tivio Web · version · system, with a screen icon.
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        html.contains(&format!("Tivio Web · Version {version} · Windows")),
        "{html}"
    );
    let own = html
        .find(">Firefox</h3>")
        .expect("own session titled Firefox");
    let tv = html.find("Wohnzimmer-Shield").unwrap();
    assert!(own < tv, "the current device comes first");
    assert!(
        !html.contains("Diese Tivio-Sitzung erscheint gerade nicht"),
        "{html}"
    );
}

#[tokio::test]
async fn a_browser_without_id_gets_one_with_the_page() {
    let Some(s) = setup("a_browser_without_id_gets_one_with_the_page").await else {
        return;
    };
    s.sessions_times(session_rows(), 1).await;
    let mut rows = session_rows();
    rows.as_array_mut().unwrap().insert(0, own_tivio_row());
    s.sessions_times(rows, 1).await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .and(body_partial_json(json!({ "p_client_name": "Tivio Web" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s.send(s.b.get(DEVICES)).await;
    assert_eq!(response.status(), StatusCode::OK);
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
    let sent: Vec<Value> = s
        .gateway
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/rest/v1/rpc/register_current_device")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["p_installation_id"], format!("tivio-web-{id}"));
    assert!(body_text(response).await.contains("Dieses Gerät<"));
}

#[tokio::test]
async fn a_failed_registration_is_not_repeated() {
    let Some(s) = setup("a_failed_registration_is_not_repeated").await else {
        return;
    };
    // The database refuses the name (an older database): one attempt, no
    // second list.
    s.sessions_times(session_rows(), 1).await;
    s.registration(
        ResponseTemplate::new(400).set_body_json(json!({
            "code": "22023", "message": "Unsupported Tivio client"
        })),
        1,
    )
    .await;
    let response = s.send(s.get_with_firefox(DEVICES)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("2 Geräte"), "{html}");
    assert!(!html.contains("Dieses Gerät<"), "{html}");
    assert!(
        html.contains("Diese Tivio-Sitzung erscheint gerade nicht"),
        "{html}"
    );
}

#[tokio::test]
async fn a_registration_that_does_not_show_is_tried_once() {
    let Some(s) = setup("a_registration_that_does_not_show_is_tried_once").await else {
        return;
    };
    // Registered, but the list still lacks the session: no second attempt.
    s.sessions_times(session_rows(), 2).await;
    s.registration(ResponseTemplate::new(200).set_body_json(json!(true)), 1)
        .await;
    let response = s.send(s.get_with_firefox(DEVICES)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("2 Geräte"), "{html}");
    assert!(
        html.contains("Diese Tivio-Sitzung erscheint gerade nicht"),
        "{html}"
    );
}

#[tokio::test]
async fn a_listed_own_session_is_not_registered_again() {
    let Some(s) = setup("a_listed_own_session_is_not_registered_again").await else {
        return;
    };
    let mut rows = session_rows();
    rows.as_array_mut().unwrap().insert(0, own_tivio_row());
    s.sessions_times(rows, 1).await;
    s.registration(ResponseTemplate::new(200).set_body_json(json!(true)), 0)
        .await;
    let html = body_text(s.send(s.get_with_firefox(DEVICES)).await).await;
    assert!(html.contains("Dieses Gerät<"), "{html}");
    assert!(html.contains("3 Geräte"), "{html}");
}

#[tokio::test]
async fn signing_out_a_device_revokes_its_session() {
    let Some(s) = setup("signing_out_a_device_revokes_its_session").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/revoke_my_session"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .and(body_json(json!({"p_session_id": TV_SESSION})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post("/manage/geraete/abmelden", &[("session_id", TV_SESSION)]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/geraete?abgemeldet=1");
    assert!(!clears_session(&response));

    // The notice after the redirect.
    s.sessions(json!([])).await;
    let html = body_text(s.send(s.b.get("/manage/geraete?abgemeldet=1")).await).await;
    assert!(html.contains("Gerät abgemeldet."), "{html}");
}

#[tokio::test]
async fn a_session_already_gone_is_reported() {
    let Some(s) = setup("a_session_already_gone_is_reported").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/revoke_my_session"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(false)))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post("/manage/geraete/abmelden", &[("session_id", PHONE_SESSION)]))
        .await;
    assert_eq!(location(&response), "/manage/geraete?schon-abgemeldet=1");
    s.sessions(json!([])).await;
    let html = body_text(s.send(s.b.get("/manage/geraete?schon-abgemeldet=1")).await).await;
    assert!(html.contains("bereits abgemeldet"), "{html}");
}

#[tokio::test]
async fn signing_out_this_session_logs_out_of_tivio() {
    let Some(s) = setup("signing_out_this_session_logs_out_of_tivio").await else {
        return;
    };
    // `revoke_my_session` refuses the current session; GoTrue's local
    // sign-out ends it.
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/revoke_my_session"))
        .respond_with(ResponseTemplate::new(400))
        .expect(0)
        .mount(&s.gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/logout"))
        .and(query_param("scope", "local"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    let response = s
        .send(s.b.post("/manage/geraete/abmelden", &[("session_id", OWN_SESSION)]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/anmelden");
    assert!(clears_session(&response), "{:?}", set_cookies(&response));
}

#[tokio::test]
async fn signing_out_all_other_devices_uses_scope_others() {
    let Some(s) = setup("signing_out_all_other_devices_uses_scope_others").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/logout"))
        .and(query_param("scope", "others"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    let response = s
        .send(s.b.post("/manage/geraete/andere-abmelden", &[]))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/geraete?andere-abgemeldet=1");
    assert!(!clears_session(&response));
    s.sessions(json!([])).await;
    let html = body_text(s.send(s.b.get("/manage/geraete?andere-abgemeldet=1")).await).await;
    assert!(html.contains("Andere Geräte abgemeldet."), "{html}");
}

#[tokio::test]
async fn invalid_session_ids_call_nothing() {
    let Some(s) = setup("invalid_session_ids_call_nothing").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/revoke_my_session"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(0)
        .mount(&s.gateway)
        .await;
    for bad in [
        "",
        "kaputt",
        "../auth",
        "7d3e5a10-2b4c-4d6e-8f01-23456789abcdX",
    ] {
        let response = s
            .send(s.b.post("/manage/geraete/abmelden", &[("session_id", bad)]))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn devices_need_csrf() {
    let Some(s) = setup("devices_need_csrf").await else {
        return;
    };
    let mut request = Request::post("/manage/geraete/andere-abmelden")
        .header(header::COOKIE, &s.b.cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("csrf=falsch"))
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(peer()));
    assert_eq!(s.send(request).await.status(), StatusCode::FORBIDDEN);
}

// ---------------------------------------------------------------------------
// Advanced: delete the account
// ---------------------------------------------------------------------------

async fn expect_delete_function(s: &Setup, times: u64) {
    Mock::given(method("POST"))
        .and(path("/functions/v1/delete-account"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
        .expect(times)
        .mount(&s.gateway)
        .await;
}

#[tokio::test]
async fn advanced_shows_the_danger_zone() {
    let Some(s) = setup("advanced_shows_the_danger_zone").await else {
        return;
    };
    let response = s.send(s.b.get(ADVANCED)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains("Deine Anmelde-E-Mail und Kontoaktionen"),
        "{html}"
    );
    assert!(
        html.contains(r#"<section id="gefahrenbereich" class="account-card danger-zone""#),
        "{html}"
    );
    assert!(html.contains("Gefahrenbereich"), "{html}");
    assert!(html.contains("Konto endgültig löschen"), "{html}");
    assert!(
        html.contains("alle synchronisierten Add-ons, Sammlungen"),
        "{html}"
    );
    // Plugins were removed (migration 26).
    assert!(!html.contains("Plugin"), "{html}");
    assert!(html.contains("popovertarget=\"konto-loeschen\""), "{html}");
    assert!(html.contains(&s.email), "{html}");
    assert!(
        html.contains("name=\"email\" type=\"text\" inputmode=\"email\""),
        "{html}"
    );
}

#[tokio::test]
async fn deleting_needs_the_exact_email() {
    let Some(s) = setup("deleting_needs_the_exact_email").await else {
        return;
    };
    expect_delete_function(&s, 0).await;
    for wrong in ["", "falsch@tivio.test", &format!("x{}", s.email), "DELETE"] {
        let response = s
            .send(s.b.post("/manage/erweitert/konto-loeschen", &[("email", wrong)]))
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{wrong}"
        );
        assert!(!clears_session(&response));
        let html = body_text(response).await;
        assert!(html.contains("stimmt nicht überein"), "{html}");
    }
    assert!(s.audit().await.is_empty());
}

#[tokio::test]
async fn deleting_calls_the_edge_function_and_says_goodbye() {
    let Some(s) = setup("deleting_calls_the_edge_function_and_says_goodbye").await else {
        return;
    };
    expect_delete_function(&s, 1).await;
    let response = s
        .send(s.b.post(
            "/manage/erweitert/konto-loeschen",
            // Blanks around it and the case do not matter.
            &[("email", &format!("  {}  ", s.email.to_uppercase()))],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(clears_session(&response), "{:?}", set_cookies(&response));
    let html = body_text(response).await;
    assert!(html.contains("Konto gelöscht"), "{html}");
    assert!(html.contains("/manage/anmelden"), "{html}");
    // No sidebar any more.
    assert!(!html.contains("data-nav-group"), "{html}");
    let audit = s.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "account.self_delete");
    assert_eq!(audit[0].1, format!("account:{}", s.user));
    assert_eq!(audit[0].2["email"], json!(s.email));
    assert!(audit[0].2.get("failed").is_none(), "{audit:?}");
}

#[tokio::test]
async fn a_failed_deletion_keeps_the_account_and_audits_it() {
    let Some(s) = setup("a_failed_deletion_keeps_the_account_and_audits_it").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/functions/v1/delete-account"))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({"error": "geheim"})))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s
        .send(s.b.post("/manage/erweitert/konto-loeschen", &[("email", &s.email)]))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(!clears_session(&response));
    let html = body_text(response).await;
    assert!(!html.contains("geheim"), "{html}");
    assert!(html.contains("nicht gelöscht"), "{html}");
    let audit = s.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "account.self_delete");
    assert_eq!(audit[0].2["failed"], json!(true), "{audit:?}");
}

// ---------------------------------------------------------------------------
// Password
// ---------------------------------------------------------------------------

fn token_body(access_token: &str) -> Value {
    json!({
        "access_token": access_token,
        "refresh_token": "rt-pruef",
        "expires_in": 3600,
        "expires_at": common::now() + 3600,
        "user": { "id": uuid::Uuid::nil() },
    })
}

/// The `<details>` of a card (`email` or `passwort`) and whether it is open.
fn fold<'a>(html: &'a str, card: &str) -> (&'a str, bool) {
    let start = html
        .find(&format!(r#"<section id="{card}""#))
        .unwrap_or_else(|| panic!("no card {card}: {html}"));
    let section = &html[start..start + html[start..].find("</section>").unwrap()];
    let at = section.find("<details").unwrap();
    let tag = &section[at..at + section[at..].find('>').unwrap()];
    (section, tag.contains(" open"))
}

#[tokio::test]
async fn advanced_has_the_email_and_password_cards() {
    let Some(s) = setup("advanced_has_the_email_and_password_cards").await else {
        return;
    };
    let html = body_text(s.send(s.b.get(ADVANCED)).await).await;
    let (email, open) = fold(&html, "email");
    assert!(!open, "{email}");
    assert!(email.contains("Anmelde-E-Mail"), "{email}");
    assert!(
        email.contains(&format!(
            "Du meldest dich mit <strong class=\"break-all font-semibold text-fg\">{}</strong> an.",
            s.email
        )),
        "{email}"
    );
    assert!(
        email.contains(r#"<summary class="btn account-fold-toggle">E-Mail ändern</summary>"#),
        "{email}"
    );
    assert!(
        email.contains(r#"action="/manage/erweitert/email""#),
        "{email}"
    );
    assert!(email.contains(r#"name="email" type="email""#), "{email}");
    assert!(email.contains(r#"placeholder="du@beispiel.de""#), "{email}");
    assert!(
        email.contains(r#"name="current_password" type="password""#),
        "{email}"
    );
    assert!(
        email.contains("Die Änderung gilt sofort – auch für die Anmeldung in den Apps."),
        "{email}"
    );
    assert!(email.contains(">Abbrechen</a>"), "{email}");
    let (password, open) = fold(&html, "passwort");
    assert!(!open, "{password}");
    assert!(
        password.contains("Ändere das Passwort für die Anmeldung im Web und in den Apps."),
        "{password}"
    );
    assert!(html.contains("account-forms.js"), "{html}");
    // `?aendern=…` unfolds one form.
    let html = body_text(s.send(s.b.get(&format!("{ADVANCED}?aendern=email"))).await).await;
    assert!(fold(&html, "email").1 && !fold(&html, "passwort").1);
}

#[tokio::test]
async fn password_card_has_the_form() {
    let Some(s) = setup("password_card_has_the_form").await else {
        return;
    };
    // The former page leads to the card, unfolded.
    let response = s.send(s.b.get(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/erweitert?aendern=passwort#passwort"
    );
    let response = s.send(s.b.get(&format!("{PASSWORD}?geaendert=1"))).await;
    assert_eq!(
        location(&response),
        "/manage/erweitert?geaendert=passwort#passwort"
    );

    let response = s
        .send(s.b.get(&format!("{ADVANCED}?aendern=passwort")))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    let (card, open) = fold(&html, "passwort");
    assert!(open, "{card}");
    assert!(!fold(&html, "email").1);
    assert!(card.contains("Passwort ändern"), "{card}");
    assert!(
        card.contains(r#"action="/manage/konto/passwort""#),
        "{card}"
    );
    for field in ["current_password", "password", "password_confirm"] {
        assert!(
            card.contains(&format!("name=\"{field}\"")),
            "{field}: {card}"
        );
    }
    assert!(card.contains("autocomplete=\"current-password\""), "{card}");
    assert!(card.contains("autocomplete=\"new-password\""), "{card}");
    // Changing it signs out the apps; the page says so before submitting.
    assert!(
        card.contains("alle anderen Geräte abgemeldet, auch die Tivio-Apps"),
        "{card}"
    );
    assert!(card.contains("Diese Sitzung bleibt angemeldet."), "{card}");
    // The sidebar has no entry of its own any more.
    let start = html.find(r#"data-nav-group="account""#).unwrap();
    let group = &html[start..start + html[start..].find("</div>").unwrap()];
    assert!(group.contains(r#"href="/manage/erweitert""#), "{group}");
    assert!(!group.contains("/manage/konto/passwort"), "{group}");
    assert!(!group.contains("Passwort ändern"), "{group}");
    assert!(!html.contains(r#"href="/manage/konto/passwort""#), "{html}");
}

#[tokio::test]
async fn a_wrong_current_password_changes_nothing() {
    let Some(s) = setup("a_wrong_current_password_changes_nothing").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "password"))
        .and(body_json(
            json!({"email": s.email, "password": "falsch-falsch"}),
        ))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    Mock::given(method("PUT"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    let response = s
        .send(s.b.post(
            PASSWORD,
            &[
                ("current_password", "falsch-falsch"),
                ("password", "ganz-neues-passwort"),
                ("password_confirm", "ganz-neues-passwort"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!clears_session(&response));
    let html = body_text(response).await;
    assert!(
        html.contains("Das aktuelle Passwort stimmt nicht."),
        "{html}"
    );
    // Passwords are never put back into the form.
    assert!(!html.contains("falsch-falsch"), "{html}");
    assert!(!html.contains("ganz-neues-passwort"), "{html}");
    assert!(s.audit().await.is_empty());
}

#[tokio::test]
async fn new_passwords_are_checked_before_gotrue() {
    let Some(s) = setup("new_passwords_are_checked_before_gotrue").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("x")))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    let long = "ä".repeat(37); // 74 bytes
    for (new, confirm, message) in [
        ("kurz", "kurz", "zwischen 10 und 72 Zeichen"),
        (long.as_str(), long.as_str(), "zwischen 10 und 72 Zeichen"),
        (
            "ganz-neues-passwort",
            "ganz-anderes-pw",
            "stimmen nicht überein",
        ),
        ("altes-passwort", "altes-passwort", "unterscheiden"),
    ] {
        let response = s
            .send(s.b.post(
                PASSWORD,
                &[
                    ("current_password", "altes-passwort"),
                    ("password", new),
                    ("password_confirm", confirm),
                ],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{new}");
        let html = body_text(response).await;
        assert!(html.contains(message), "{message}: {html}");
    }
    let response = s
        .send(s.b.post(
            PASSWORD,
            &[
                ("current_password", ""),
                ("password", "ganz-neues-passwort"),
                ("password_confirm", "ganz-neues-passwort"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn changing_the_password_keeps_the_session() {
    let Some(s) = setup("changing_the_password_keeps_the_session").await else {
        return;
    };
    let check_token = token_with_session(s.user, "99999999-8888-4777-8666-555555555555");
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "password"))
        .and(has_header("apikey", "anon-key"))
        .and(body_json(
            json!({"email": s.email, "password": "altes-passwort"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body(&check_token)))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    // The session of the check is ended right away.
    Mock::given(method("POST"))
        .and(path("/logout"))
        .and(query_param("scope", "local"))
        .and(has_header(
            "authorization",
            format!("Bearer {check_token}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    // The change itself with the session's own token.
    Mock::given(method("PUT"))
        .and(path("/user"))
        .and(has_header("authorization", s.b.bearer().as_str()))
        .and(has_header("apikey", "anon-key"))
        .and(body_json(json!({"password": "ganz-neues-passwort"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": s.user})))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    let response = s
        .send(s.b.post(
            PASSWORD,
            &[
                ("current_password", "altes-passwort"),
                ("password", "ganz-neues-passwort"),
                ("password_confirm", "ganz-neues-passwort"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/erweitert?geaendert=passwort#passwort"
    );
    assert!(!clears_session(&response));

    let audit = s.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "account.password_changed");
    assert_eq!(audit[0].1, format!("account:{}", s.user));
    let details = audit[0].2.to_string();
    assert!(!details.contains("passwort"), "{details}");

    let html = body_text(
        s.send(s.b.get("/manage/erweitert?geaendert=passwort"))
            .await,
    )
    .await;
    assert!(html.contains("Passwort geändert."), "{html}");
}

#[tokio::test]
async fn overlong_current_passwords_are_refused_early() {
    let Some(s) = setup("overlong_current_passwords_are_refused_early").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    let long = "x".repeat(1025);
    // More than the limiter allows: none of them takes a slot.
    for _ in 0..7 {
        let response = s
            .send(s.b.post(
                PASSWORD,
                &[
                    ("current_password", long.as_str()),
                    ("password", "ganz-neues-passwort"),
                    ("password_confirm", "ganz-neues-passwort"),
                ],
            ))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body_text(response).await;
        assert!(
            html.contains("Das aktuelle Passwort stimmt nicht."),
            "{html}"
        );
    }
}

#[tokio::test]
async fn password_checks_are_rate_limited() {
    let Some(s) = setup("password_checks_are_rate_limited").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .expect(5)
        .mount(&s.gotrue)
        .await;
    let fields = [
        ("current_password", "falsch-falsch"),
        ("password", "ganz-neues-passwort"),
        ("password_confirm", "ganz-neues-passwort"),
    ];
    for _ in 0..5 {
        let response = s.send(s.b.post(PASSWORD, &fields)).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = s.send(s.b.post(PASSWORD, &fields)).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn password_change_from_a_foreign_page_is_refused() {
    let Some(s) = setup("password_change_from_a_foreign_page_is_refused").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("x")))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    let mut request = s.b.post(
        PASSWORD,
        &[
            ("current_password", "altes-passwort"),
            ("password", "ganz-neues-passwort"),
            ("password_confirm", "ganz-neues-passwort"),
        ],
    );
    request
        .headers_mut()
        .insert(header::ORIGIN, "https://evil.example".parse().unwrap());
    let response = s.send(request).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

// ---------------------------------------------------------------------------
// Sign-in e-mail address
// ---------------------------------------------------------------------------

/// The check of the current password: a login with the current address
/// answers `status`, expected `times` times.
async fn expect_login(s: &Setup, password: &str, status: u16, check_token: &str, times: u64) {
    let response = if status == 200 {
        ResponseTemplate::new(200).set_body_json(token_body(check_token))
    } else {
        ResponseTemplate::new(status).set_body_json(json!({"error": "invalid_grant"}))
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "password"))
        .and(has_header("apikey", "anon-key"))
        .and(body_json(json!({"email": s.email, "password": password})))
        .respond_with(response)
        .expect(times)
        .mount(&s.gotrue)
        .await;
}

/// The admin API sets `email` confirmed, answering `status`.
async fn expect_admin_email(s: &Setup, email: &str, status: u16, times: u64) {
    Mock::given(method("PUT"))
        .and(path(format!("/admin/users/{}", s.user)))
        .and(has_header("apikey", "service-key"))
        .and(has_header("authorization", "Bearer service-key"))
        .and(body_json(json!({"email": email, "email_confirm": true})))
        .respond_with(ResponseTemplate::new(status).set_body_json(json!({"id": s.user})))
        .expect(times)
        .mount(&s.gotrue)
        .await;
}

/// Sets the address in `auth.users` like GoTrue would.
async fn set_auth_email(s: &Setup, email: &str) {
    let admin = common::admin_pool(&common::db_url("x").unwrap()).await;
    sqlx::query("UPDATE auth.users SET email = $1 WHERE id = $2")
        .bind(email)
        .bind(s.user)
        .execute(&admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn changing_the_email_checks_the_password_and_uses_the_admin_api() {
    let Some(s) = setup("changing_the_email_checks_the_password_and_uses_the_admin_api").await
    else {
        return;
    };
    // Unique: the test database keeps the address of earlier runs.
    let new = format!("neu-{}@tivio.test", s.user);
    let check_token = token_with_session(s.user, "99999999-8888-4777-8666-555555555555");
    expect_login(&s, "aktuelles-pw", 200, &check_token, 1).await;
    // The session of the check is ended right away.
    Mock::given(method("POST"))
        .and(path("/logout"))
        .and(query_param("scope", "local"))
        .and(has_header(
            "authorization",
            format!("Bearer {check_token}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    expect_admin_email(&s, &new, 200, 1).await;
    // No other session is ended, no mail flow through `PUT /user`.
    Mock::given(method("PUT"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    let response = s
        .send(s.b.post(
            EMAIL,
            &[
                ("email", &format!("  {new} ")),
                ("current_password", "aktuelles-pw"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/erweitert?geaendert=email#email"
    );
    assert!(!clears_session(&response));
    assert!(
        set_cookies(&response).is_empty(),
        "{:?}",
        set_cookies(&response)
    );

    let audit = s.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "account.email_changed");
    assert_eq!(audit[0].1, format!("account:{}", s.user));
    assert_eq!(audit[0].2, json!({"from": s.email, "to": new}));
    assert!(!audit[0].2.to_string().contains("aktuelles-pw"));

    // The page and the frame read the address from `auth.users`: the same
    // session shows the new one once GoTrue has it.
    set_auth_email(&s, &new).await;
    let html = body_text(s.send(s.b.get("/manage/erweitert?geaendert=email")).await).await;
    assert!(html.contains("Anmelde-E-Mail geändert."), "{html}");
    assert!(
        html.contains(&format!(
            "<strong class=\"break-all font-semibold text-fg\">{new}</strong>"
        )),
        "{html}"
    );
    assert!(
        html.contains(&format!(r#"<p class="sidebar-email" title="{new}">"#)),
        "{html}"
    );
    assert!(!html.contains(&s.email), "{html}");
}

#[tokio::test]
async fn a_wrong_password_does_not_change_the_email() {
    let Some(s) = setup("a_wrong_password_does_not_change_the_email").await else {
        return;
    };
    expect_login(&s, "falsch-falsch", 400, "", 1).await;
    expect_admin_email(&s, "neu@tivio.test", 200, 0).await;
    let response = s
        .send(s.b.post(
            EMAIL,
            &[
                ("email", "neu@tivio.test"),
                ("current_password", "falsch-falsch"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body_text(response).await;
    let (card, open) = fold(&html, "email");
    assert!(open, "{card}");
    // A field error below the password, the address kept, the password not.
    assert!(
        card.contains(r#"<p id="email-password-error" class="field-error">Das aktuelle Passwort stimmt nicht.</p>"#),
        "{card}"
    );
    assert!(card.contains(r#"value="neu@tivio.test""#), "{card}");
    assert!(!html.contains("falsch-falsch"), "{html}");
    assert!(s.audit().await.is_empty());
}

#[tokio::test]
async fn invalid_or_unchanged_addresses_ask_nobody() {
    let Some(s) = setup("invalid_or_unchanged_addresses_ask_nobody").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("x")))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    expect_admin_email(&s, "x", 200, 0).await;
    let same = format!(" {} ", s.email.to_uppercase());
    let long = format!("{}@tivio.test", "a".repeat(250));
    for (email, message) in [
        ("", "Bitte eine gültige E-Mail-Adresse angeben."),
        (
            "keine-adresse",
            "Bitte eine gültige E-Mail-Adresse angeben.",
        ),
        (
            "a b@tivio.test",
            "Bitte eine gültige E-Mail-Adresse angeben.",
        ),
        ("@tivio.test", "Bitte eine gültige E-Mail-Adresse angeben."),
        (long.as_str(), "Bitte eine gültige E-Mail-Adresse angeben."),
        (
            same.as_str(),
            "Mit dieser Adresse meldest du dich bereits an.",
        ),
    ] {
        let response = s
            .send(s.b.post(EMAIL, &[("email", email), ("current_password", "pw")]))
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{email}"
        );
        let html = body_text(response).await;
        let (card, open) = fold(&html, "email");
        assert!(open, "{card}");
        assert!(
            card.contains(&format!(
                r#"<p id="email-new-error" class="field-error">{message}</p>"#
            )),
            "{email}: {card}"
        );
        assert!(
            card.contains(r#"aria-invalid="true" aria-describedby="email-new-error""#),
            "{card}"
        );
    }
    // Without the current password: no GoTrue call either.
    let response = s
        .send(s.b.post(
            EMAIL,
            &[("email", "neu@tivio.test"), ("current_password", "")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(s.audit().await.is_empty());
}

#[tokio::test]
async fn an_address_of_another_account_is_refused() {
    let Some(s) = setup("an_address_of_another_account_is_refused").await else {
        return;
    };
    let db_url = common::db_url("x").unwrap();
    let (_, other) = common::create_user(&db_url).await;
    expect_login(&s, "aktuelles-pw", 200, "check", 2).await;
    Mock::given(method("POST"))
        .and(path("/logout"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&s.gotrue)
        .await;
    // Known to Tivio: refused before GoTrue's admin API is asked.
    expect_admin_email(&s, &other.to_uppercase(), 200, 0).await;
    let response = s
        .send(s.b.post(
            EMAIL,
            &[
                ("email", &other.to_uppercase()),
                ("current_password", "aktuelles-pw"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains("Diese E-Mail-Adresse gehört bereits zu einem anderen Konto."),
        "{html}"
    );
    // GoTrue refuses it (422 email_exists): the same kind of field error.
    Mock::given(method("PUT"))
        .and(path(format!("/admin/users/{}", s.user)))
        .respond_with(ResponseTemplate::new(422).set_body_json(
            json!({"code": 422, "error_code": "email_exists", "msg": "A user with this email address has already been registered"}),
        ))
        .expect(1)
        .mount(&s.gotrue)
        .await;
    let response = s
        .send(s.b.post(
            EMAIL,
            &[
                ("email", "vergeben@tivio.test"),
                ("current_password", "aktuelles-pw"),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body_text(response).await;
    assert!(
        html.contains(r#"<p id="email-new-error" class="field-error">Diese E-Mail-Adresse ist schon vergeben oder wurde nicht angenommen.</p>"#),
        "{html}"
    );
    assert!(!html.contains("already been registered"), "{html}");
    // Nothing changed, nothing audited.
    assert!(s.audit().await.is_empty());
}

#[tokio::test]
async fn email_checks_are_rate_limited() {
    let Some(s) = setup("email_checks_are_rate_limited").await else {
        return;
    };
    expect_login(&s, "falsch-falsch", 400, "", 5).await;
    let fields = [
        ("email", "neu@tivio.test"),
        ("current_password", "falsch-falsch"),
    ];
    for _ in 0..5 {
        let response = s.send(s.b.post(EMAIL, &fields)).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let response = s.send(s.b.post(EMAIL, &fields)).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let html = body_text(response).await;
    assert!(fold(&html, "email").0.contains(r#"role="alert""#), "{html}");
}

#[tokio::test]
async fn email_change_needs_csrf_and_the_own_origin() {
    let Some(s) = setup("email_change_needs_csrf_and_the_own_origin").await else {
        return;
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("x")))
        .expect(0)
        .mount(&s.gotrue)
        .await;
    expect_admin_email(&s, "neu@tivio.test", 200, 0).await;
    // Without the form token.
    let mut request = Request::post(EMAIL)
        .header(header::COOKIE, &s.b.cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("email=neu%40tivio.test&current_password=pw"))
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(peer()));
    assert_eq!(s.send(request).await.status(), StatusCode::FORBIDDEN);
    // From another site.
    let mut request = s.b.post(
        EMAIL,
        &[("email", "neu@tivio.test"), ("current_password", "pw")],
    );
    request
        .headers_mut()
        .insert(header::ORIGIN, "https://evil.example".parse().unwrap());
    assert_eq!(s.send(request).await.status(), StatusCode::FORBIDDEN);
    assert!(s.audit().await.is_empty());
}
