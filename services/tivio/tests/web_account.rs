//! Devices, advanced and password (Nuvio dashboard sections "Devices" and
//! "Advanced", plus "Passwort ändern"): the session list through
//! `list_my_sessions` / `revoke_my_session` and GoTrue's
//! `/logout?scope=others`, the `delete-account` edge function, and the
//! password change through a GoTrue login and `PUT /user` — all with the
//! signed-in user's own access token. wiremock plays gateway and GoTrue.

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
const PASSWORD: &str = "/manage/konto/passwort";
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
            "client_name": "Nuvio TV",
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
            "client_name": "Nuvio Mobile",
            "client_version": "",
            "platform": "iOS",
            "device_name": null,
            "user_agent": "NuvioMobile/0.3.0",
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
    // Only Nuvio clients, as in the dashboard.
    assert!(html.contains("2 Geräte"), "{html}");
    assert!(!html.contains("nicht zeigen"), "{html}");
    // Device name, then app · version · system.
    assert!(html.contains("Wohnzimmer-Shield"), "{html}");
    assert!(
        html.contains("Nuvio TV · Version 0.8.1 · Android TV"),
        "{html}"
    );
    // Without a device name the app is the title.
    assert!(html.contains("Nuvio Mobile"), "{html}");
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
    // Tivio's own browser session is no registered Nuvio client.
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
        "client_name": "Nuvio Web",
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
    // The database refuses the name (before migration 23): one attempt, no
    // second list.
    s.sessions_times(session_rows(), 1).await;
    s.registration(
        ResponseTemplate::new(400).set_body_json(json!({
            "code": "22023", "message": "Unsupported Nuvio client"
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
    assert!(html.contains("Gefahrenzone"), "{html}");
    assert!(html.contains("Konto endgültig löschen"), "{html}");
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

#[tokio::test]
async fn password_page_has_the_form() {
    let Some(s) = setup("password_page_has_the_form").await else {
        return;
    };
    let response = s.send(s.b.get(PASSWORD)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Passwort ändern"), "{html}");
    for field in ["current_password", "password", "password_confirm"] {
        assert!(
            html.contains(&format!("name=\"{field}\"")),
            "{field}: {html}"
        );
    }
    assert!(html.contains("autocomplete=\"current-password\""), "{html}");
    assert!(html.contains("autocomplete=\"new-password\""), "{html}");
    // Changing it signs out the apps; the page says so before submitting.
    assert!(
        html.contains("alle anderen Geräte abgemeldet, auch die Nuvio-Apps"),
        "{html}"
    );
    assert!(html.contains("Diese Sitzung bleibt angemeldet."), "{html}");
    // The sidebar links it under "Konto".
    assert!(html.contains("href=\"/manage/konto/passwort\""), "{html}");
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
    assert_eq!(location(&response), "/manage/konto/passwort?geaendert=1");
    assert!(!clears_session(&response));

    let audit = s.audit().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "account.password_changed");
    assert_eq!(audit[0].1, format!("account:{}", s.user));
    let details = audit[0].2.to_string();
    assert!(!details.contains("passwort"), "{details}");

    let html = body_text(s.send(s.b.get("/manage/konto/passwort?geaendert=1")).await).await;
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
