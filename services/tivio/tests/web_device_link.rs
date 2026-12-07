//! The public addresses the apps link (`/terms`, `/privacy`, `/link`,
//! `/tv-login`) and the confirmation pages of the sign-in by code
//! (`/manage/verbinden`, `/manage/verbinden/tv`): login first and back,
//! Root's explanation, the RPCs with the user's own token (wiremock plays
//! the gateway) and their answers.

mod common;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::json;
use tivio::UserId;
use tivio::session::{self, SessionData, Tokens};
use tivio::web;
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as has_header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

fn app_without_db() -> Router {
    tivio::app(common::lazy_state("http://127.0.0.1:9"), web::routes())
}

#[tokio::test]
async fn terms_and_privacy_redirect_to_the_configured_pages() {
    let app = app_without_db();
    let response = app.clone().oneshot(get("/terms")).await.unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), tivio::config::DEFAULT_TERMS_URL);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let response = app.oneshot(get("/privacy")).await.unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), tivio::config::DEFAULT_PRIVACY_URL);

    let url = "postgres://nobody:nothing@127.0.0.1:9/none";
    let mut config = common::config(url, "http://127.0.0.1:9");
    config.terms_url = "https://betreiber.example/agb".to_owned();
    config.privacy_url = "https://betreiber.example/datenschutz".to_owned();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy(url)
        .unwrap();
    let state = common::set_up(tivio::AppState::new(config, pool));
    let app = tivio::app(state, web::routes());
    let response = app.clone().oneshot(get("/terms")).await.unwrap();
    assert_eq!(location(&response), "https://betreiber.example/agb");
    let response = app.oneshot(get("/privacy")).await.unwrap();
    assert_eq!(location(&response), "https://betreiber.example/datenschutz");
}

#[tokio::test]
async fn link_and_tv_login_lead_to_the_pages_with_the_code() {
    let app = app_without_db();
    let cases = [
        ("/link?code=abc-def", "/manage/verbinden?code=ABCDEF"),
        ("/link?code=K7M2QX", "/manage/verbinden?code=K7M2QX"),
        ("/link", "/manage/verbinden"),
        // Not a code: dropped, the page asks for it.
        ("/link?code=%2F%2Fevil.example", "/manage/verbinden"),
        (
            "/link?code=abc&next=https://evil.example",
            "/manage/verbinden",
        ),
        (
            "/tv-login?code=00112233445566778899AABBCCDDEEFF",
            "/manage/verbinden/tv?code=00112233445566778899aabbccddeeff",
        ),
        ("/tv-login?code=zz", "/manage/verbinden/tv"),
        ("/tv-login", "/manage/verbinden/tv"),
    ];
    for (from, to) in cases {
        let response = app.clone().oneshot(get(from)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{from}");
        assert_eq!(location(&response), to, "{from}");
    }
}

#[tokio::test]
async fn without_session_the_login_comes_first_and_keeps_the_code() {
    let app = app_without_db();
    let response = app
        .clone()
        .oneshot(get("/manage/verbinden?code=abc-def"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/anmelden?weiter=%2Fmanage%2Fverbinden%3Fcode%3DABCDEF"
    );
    let mut request = get("/manage/anmelden?weiter=%2Fmanage%2Fverbinden%3Fcode%3DABCDEF");
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "de".parse().unwrap());
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(
            r#"<input type="hidden" name="weiter" value="/manage/verbinden?code=ABCDEF">"#
        ),
        "{html}"
    );
    assert!(html.contains("Root kann keine Geräte anmelden."), "{html}");

    // Anything but the link pages is dropped.
    for weiter in [
        "https%3A%2F%2Fevil.example",
        "%2Fmanage%2Fverwaltung",
        "%2F%2Fevil",
    ] {
        let response = app
            .clone()
            .oneshot(get(&format!("/manage/anmelden?weiter={weiter}")))
            .await
            .unwrap();
        let html = body_text(response).await;
        assert!(!html.contains(r#"name="weiter""#), "{weiter}");
    }
}

fn login_request(fields: &[(&str, &str)]) -> Request<Body> {
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    let mut request = Request::post("/manage/anmelden")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form.finish()))
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(
        "192.0.2.10:40000".parse::<std::net::SocketAddr>().unwrap(),
    ));
    request
}

#[tokio::test]
async fn login_leads_back_to_the_link_page() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at", "refresh_token": "rt", "expires_in": 3600,
            "expires_at": common::now() + 3600, "user": { "id": uuid::Uuid::nil() },
        })))
        .expect(2)
        .mount(&gotrue)
        .await;
    let app = tivio::app(common::lazy_state(&gotrue.uri()), web::routes());
    let response = app
        .clone()
        .oneshot(login_request(&[
            ("email", "anna@tivio.test"),
            ("password", "richtig"),
            ("weiter", "/manage/verbinden?code=ABCDEF"),
        ]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/manage/verbinden?code=ABCDEF");
    // A foreign target is ignored: the overview as always.
    let response = app
        .oneshot(login_request(&[
            ("email", "anna@tivio.test"),
            ("password", "richtig"),
            ("weiter", "https://evil.example/"),
        ]))
        .await
        .unwrap();
    assert_eq!(location(&response), "/manage");
}

#[tokio::test]
async fn root_gets_the_explanation_and_the_switch() {
    let Some(url) = common::db_url("root_gets_the_explanation_and_the_switch") else {
        return;
    };
    let state = common::state(&url, "http://127.0.0.1:9").await;
    let root = common::root_browser(&state.db).await;
    let app = tivio::app(state, web::routes());
    let mut request = get("/manage/verbinden?code=ABCDEF");
    request
        .headers_mut()
        .insert(header::COOKIE, root.cookie.parse().unwrap());
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "de".parse().unwrap());
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("kein Konto der Apps"), "{html}");
    assert!(
        html.contains(
            r#"<input type="hidden" name="weiter" value="/manage/verbinden?code=ABCDEF">"#
        ),
        "{html}"
    );
    assert!(html.contains(r#"action="/manage/abmelden""#), "{html}");

    // The switch: signed out, on to the login with the code.
    let body = format!(
        "csrf={}&weiter=%2Fmanage%2Fverbinden%3Fcode%3DABCDEF",
        root.csrf
    );
    let request = Request::post("/manage/abmelden")
        .header(header::COOKIE, &root.cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&response),
        "/manage/anmelden?weiter=%2Fmanage%2Fverbinden%3Fcode%3DABCDEF"
    );
}

/// A signed-in browser: session cookie, its CSRF token and the access token.
struct Browser {
    cookie: String,
    csrf: String,
    token: String,
}

fn browser(user: UserId) -> Browser {
    let token = common::access_token(user, 3600);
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

impl Browser {
    fn get(&self, uri: &str) -> Request<Body> {
        Request::get(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::ACCEPT_LANGUAGE, "de")
            .body(Body::empty())
            .unwrap()
    }

    fn post(&self, uri: &str, code: &str) -> Request<Body> {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", &self.csrf);
        form.append_pair("code", code);
        Request::post(uri)
            .header(header::COOKIE, &self.cookie)
            .header(header::ACCEPT_LANGUAGE, "de")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap()
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

struct Setup {
    app: Router,
    gateway: MockServer,
    b: Browser,
}

async fn setup(test: &str) -> Option<Setup> {
    let db_url = common::db_url(test)?;
    let gateway = MockServer::start().await;
    let mut config = common::config(&db_url, "http://127.0.0.1:9");
    config.gateway_url = gateway.uri();
    let state = common::set_up(tivio::AppState::new(config, common::pool(&db_url).await));
    let (user, _) = common::create_user(&db_url).await;
    Some(Setup {
        app: tivio::app(state, web::routes()),
        gateway,
        b: browser(user),
    })
}

fn rpc(name: &str) -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path(format!("/rest/v1/rpc/{name}")))
        .and(has_header("apikey", "anon-key"))
}

#[tokio::test]
async fn signed_in_account_sees_the_device_and_approves_it() {
    let Some(s) = setup("signed_in_account_sees_the_device_and_approves_it").await else {
        return;
    };
    rpc("get_device_login_session")
        .and(has_header("authorization", s.b.bearer().as_str()))
        .and(body_json(json!({"p_user_code": "ABCDEF"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "success": true, "message": "Device is ready to link", "user_code": "ABCDEF",
            "device_name": "Tivio Mobile", "device_type": "mobile",
            "expires_at": "2026-12-07T18:05:00+00:00"
        }])))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s
        .app
        .clone()
        .oneshot(s.b.get("/manage/verbinden?code=abc-def"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("ABC-DEF"), "{html}");
    assert!(html.contains("Tivio Mobile"), "{html}");
    assert!(html.contains("Handy oder Tablet"), "{html}");
    assert!(html.contains("Code gültig bis 07.12.2026, 19:05"), "{html}");
    assert!(html.contains("Anmelden erlauben"), "{html}");
    assert!(
        html.contains(r#"href="/manage/verbinden?abgebrochen=1""#),
        "{html}"
    );
    assert!(
        html.contains(r#"<input type="hidden" name="code" value="ABCDEF">"#),
        "{html}"
    );

    rpc("approve_device_login_session")
        .and(has_header("authorization", s.b.bearer().as_str()))
        .and(body_json(json!({"p_user_code": "ABCDEF"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "success": true, "message": "Device login approved",
            "device_name": "Tivio Mobile", "device_type": "mobile"
        }])))
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s
        .app
        .clone()
        .oneshot(s.b.post("/manage/verbinden", "ABCDEF"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Das Gerät ist angemeldet."), "{html}");

    // Cancel: nothing is called.
    let response = s
        .app
        .oneshot(s.b.get("/manage/verbinden?abgebrochen=1"))
        .await
        .unwrap();
    let html = body_text(response).await;
    assert!(html.contains("Nicht angemeldet."), "{html}");
}

#[tokio::test]
async fn unknown_expired_or_used_codes_and_the_brake_are_explained() {
    let Some(s) = setup("unknown_expired_or_used_codes_and_the_brake_are_explained").await else {
        return;
    };
    rpc("get_device_login_session")
        .and(body_json(json!({"p_user_code": "ZZZZZZ"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "success": false, "message": "Invalid or expired device code",
            "user_code": null, "device_name": null, "device_type": null, "expires_at": null
        }])))
        .mount(&s.gateway)
        .await;
    rpc("get_device_login_session")
        .and(body_json(json!({"p_user_code": "YYYYYY"})))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "code": "P0001",
            "message": "Too many device code attempts. Try again in five minutes."
        })))
        .mount(&s.gateway)
        .await;
    rpc("approve_device_login_session")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "success": false, "message": "Invalid or expired device code",
            "device_name": null, "device_type": null
        }])))
        .mount(&s.gateway)
        .await;

    let response = s
        .app
        .clone()
        .oneshot(s.b.get("/manage/verbinden?code=ZZZZZZ"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let html = body_text(response).await;
    assert!(
        html.contains("unbekannt, abgelaufen oder wurde schon benutzt"),
        "{html}"
    );
    assert!(html.contains(r#"name="code""#), "{html}");

    let response = s
        .app
        .clone()
        .oneshot(s.b.get("/manage/verbinden?code=YYYYYY"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(body_text(response).await.contains("Zu viele Versuche"));

    // Used meanwhile: the approval says so.
    let response = s
        .app
        .clone()
        .oneshot(s.b.post("/manage/verbinden", "ABCDEF"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        body_text(response)
            .await
            .contains("unbekannt, abgelaufen oder wurde schon benutzt")
    );

    // A malformed code never reaches the gateway; no code: the form.
    let response = s
        .app
        .clone()
        .oneshot(s.b.get("/manage/verbinden?code=ab%2Fcd"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(body_text(response).await.contains("kein gültiger Code"));
    let response = s.app.oneshot(s.b.get("/manage/verbinden")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(
        html.contains(r#"method="get" action="/manage/verbinden""#),
        "{html}"
    );
    assert!(html.contains(r#"autocomplete="one-time-code""#), "{html}");
}

#[tokio::test]
async fn tv_code_is_approved_with_approve_tv_login_session() {
    let Some(s) = setup("tv_code_is_approved_with_approve_tv_login_session").await else {
        return;
    };
    let code = "00112233445566778899aabbccddeeff";
    rpc("approve_tv_login_session")
        .and(has_header("authorization", s.b.bearer().as_str()))
        .and(body_json(json!({"p_code": code})))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"success": true, "message": "TV login approved"}])),
        )
        .expect(1)
        .mount(&s.gateway)
        .await;
    let response = s
        .app
        .clone()
        .oneshot(s.b.get(&format!("/manage/verbinden/tv?code={code}")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Fernseher verbinden"), "{html}");
    assert!(html.contains(code), "{html}");
    assert!(html.contains(r#"action="/manage/verbinden/tv""#), "{html}");
    let response = s
        .app
        .oneshot(s.b.post("/manage/verbinden/tv", code))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        body_text(response)
            .await
            .contains("Das Gerät ist angemeldet.")
    );
}

#[tokio::test]
async fn approving_needs_the_csrf_token() {
    let Some(s) = setup("approving_needs_the_csrf_token").await else {
        return;
    };
    rpc("approve_device_login_session")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&s.gateway)
        .await;
    let request = Request::post("/manage/verbinden")
        .header(header::COOKIE, &s.b.cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("code=ABCDEF"))
        .unwrap();
    let response = s.app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
