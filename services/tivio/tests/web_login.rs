mod common;

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::json;
use tivio::db::Actor;
use tivio::i18n::Lang;
use tivio::session::{self, SessionData, Tokens};
use tivio::web::{self, layout};
use tower::ServiceExt;
use wiremock::matchers::{body_json, header as has_header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn app(state: tivio::AppState) -> Router {
    tivio::app(state, web::routes())
}

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn peer() -> SocketAddr {
    "192.0.2.10:40000".parse().unwrap()
}

fn login_request(email: &str, password: &str) -> Request<Body> {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("email", email)
        .append_pair("password", password)
        .finish();
    let mut request = Request::post("/manage/anmelden")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(peer()));
    request
}

fn token_body(access_token: &str) -> serde_json::Value {
    json!({
        "access_token": access_token,
        "refresh_token": "rt",
        "expires_in": 3600,
        "expires_at": common::now() + 3600,
        "user": { "id": uuid::Uuid::nil() },
    })
}

fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

fn cookie(session: &SessionData) -> String {
    let set_cookie = session::session_cookie(&common::SECRET_KEY, session);
    set_cookie.split(';').next().unwrap().to_owned()
}

fn session_for(access_token: String, refresh_token: &str) -> SessionData {
    SessionData::new(Tokens {
        access_token,
        refresh_token: refresh_token.to_owned(),
        expires_at: 0,
    })
}

fn logout_request(cookie: &str, csrf: &str) -> Request<Body> {
    Request::post("/manage/abmelden")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("csrf={csrf}")))
        .unwrap()
}

#[tokio::test]
async fn login_page_has_no_signup_link() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(
            Request::get("/manage/anmelden")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let html = body_text(response).await;
    assert!(html.contains("Willkommen zurück."), "{html}");
    assert!(html.contains(r#"autocomplete="username""#));
    assert!(html.contains(r#"autocomplete="current-password""#));
    assert!(html.contains(&format!("/manage/static/{VERSION}/app.css")));
    assert!(html.contains(&format!("/manage/static/{VERSION}/htmx.min.js")));
    let lower = html.to_lowercase();
    assert!(!lower.contains("registr"), "{html}");
    assert!(!lower.contains("konto erstellen"), "{html}");
    assert!(!lower.contains("nuvio"), "{html}");
}

/// The pill of the login page: as wide as the form, no "Anmelden" pill,
/// GitHub only as its logo (an icon link like the theme toggle).
#[tokio::test]
async fn login_pill_has_github_instead_of_login() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(
            Request::get("/manage/anmelden")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html = body_text(response).await;
    let nav = &html[html.find("<nav").unwrap()..];
    let nav = &nav[..nav.find("</nav>").unwrap()];
    assert!(nav.contains(r#"class="nav-pill">"#), "{nav}");
    assert!(!nav.contains("/manage/anmelden"), "{nav}");
    assert!(!nav.contains("nav-current"), "{nav}");
    let start = nav
        .find(r#"<a href="https://github.com/Arrgh106/Tivio""#)
        .unwrap();
    let github = &nav[start..start + nav[start..].find("</a>").unwrap()];
    assert!(
        github.starts_with(r#"<a href="https://github.com/Arrgh106/Tivio" class="nav-icon nav-github" target="_blank" rel="noopener noreferrer" aria-label="GitHub" title="GitHub" data-nav-github>"#),
        "{github}"
    );
    // Only the logo: no visible text, no "external" arrow.
    assert!(github.contains("<svg"), "{github}");
    assert_eq!(github.matches("<svg").count(), 1, "{github}");
    assert!(!github.contains("<span"), "{github}");
    // The wordmark does not shrink and is not clipped.
    assert!(nav.contains(r#"class="nav-wordmark""#), "{nav}");
}

#[tokio::test]
async fn root_redirects_to_manage() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage");
}

#[tokio::test]
async fn unknown_paths_are_not_found() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(Request::get("/account/login").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn login_page_follows_accept_language() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let request = |lang: &str| {
        Request::get("/manage/anmelden")
            .header(header::ACCEPT_LANGUAGE, lang)
            .body(Body::empty())
            .unwrap()
    };
    let html = body_text(
        app.clone()
            .oneshot(request("en-US,en;q=0.9"))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("Welcome back."), "{html}");
    assert!(html.contains(r#"<html lang="en""#));
    let html = body_text(app.clone().oneshot(request("fr, de;q=0.5")).await.unwrap()).await;
    assert!(html.contains("Willkommen zurück."), "{html}");
    let html = body_text(app.oneshot(request("fr")).await.unwrap()).await;
    assert!(html.contains(r#"<html lang="de""#), "{html}");
}

#[test]
fn accept_language_parsing() {
    assert_eq!(Lang::from_accept_language(""), Lang::De);
    assert_eq!(Lang::from_accept_language("en"), Lang::En);
    assert_eq!(
        Lang::from_accept_language("en-GB;q=0.8, de;q=0.9"),
        Lang::De
    );
    assert_eq!(Lang::from_accept_language("de;q=0, en;q=0.1"), Lang::En);
    assert_eq!(Lang::from_accept_language("*"), Lang::De);
    assert_eq!(Lang::from_accept_language("EN-us"), Lang::En);
}

#[tokio::test]
async fn wrong_password_generic_message() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let response = app
        .oneshot(login_request("anna@tivio.test", "geheim-123"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(set_cookies(&response).is_empty());
    let html = body_text(response).await;
    assert!(
        html.contains("E-Mail, Benutzername oder Passwort falsch."),
        "{html}"
    );
    assert!(html.contains(r#"value="anna@tivio.test""#), "{html}");
    assert!(!html.contains("geheim-123"));
}

#[tokio::test]
async fn successful_login_sets_cookie_and_redirects_to_overview() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "password"))
        .and(body_json(
            json!({ "email": "anna@tivio.test", "password": "richtig" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("at")))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let response = app
        .oneshot(login_request(" anna@tivio.test ", "richtig"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage");
    let cookies = set_cookies(&response);
    // Session, Root cleared, and the new browser id (devices page).
    assert_eq!(cookies.len(), 3, "{cookies:?}");
    assert!(cookies[2].starts_with("tivio_device="), "{cookies:?}");
    assert!(cookies[0].starts_with("tivio_session="), "{cookies:?}");
    assert!(!cookies[0].contains("Max-Age=0"), "{cookies:?}");
    assert!(cookies[0].contains("HttpOnly"), "{cookies:?}");
    // A user login ends a Root session in this browser.
    assert!(
        cookies[1].starts_with("tivio_root=; Max-Age=0;"),
        "{cookies:?}"
    );
}

#[tokio::test]
async fn exhausted_rate_limit_answers_429() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400))
        .expect(5)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    for _ in 0..5 {
        let response = app
            .clone()
            .oneshot(login_request("anna@tivio.test", "falsch"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = app
        .oneshot(login_request("anna@tivio.test", "falsch"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let html = body_text(response).await;
    assert!(
        html.contains("Zu viele Versuche. Bitte später erneut versuchen."),
        "{html}"
    );
    assert!(html.contains(r#"value="anna@tivio.test""#));
}

#[tokio::test]
async fn gotrue_unavailable_answers_503_and_is_not_counted() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(6)
        .with_priority(1)
        .expect(6)
        .mount(&gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("at")))
        .with_priority(2)
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    for _ in 0..6 {
        let response = app
            .clone()
            .oneshot(login_request("anna@tivio.test", "richtig"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let html = body_text(response).await;
        assert!(
            html.contains("Anmeldung derzeit nicht möglich. Bitte später erneut versuchen."),
            "{html}"
        );
    }
    let response = app
        .oneshot(login_request("anna@tivio.test", "richtig"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn unreachable_gotrue_answers_503() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(login_request("anna@tivio.test", "pw"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn logout_calls_gotrue_and_clears_cookie() {
    let gotrue = MockServer::start().await;
    let user = uuid::Uuid::new_v4();
    let access = common::access_token(user, 3600);
    Mock::given(method("POST"))
        .and(path("/logout"))
        .and(query_param("scope", "local"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header(
            "authorization",
            format!("Bearer {access}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let valid = session_for(access, "rt");
    let csrf = session::csrf_token(&common::SECRET_KEY, &valid.session_id);
    let response = app
        .oneshot(logout_request(&cookie(&valid), &csrf))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage/anmelden");
    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 3, "{cookies:?}");
    assert!(cookies[0].starts_with("tivio_session=;"), "{cookies:?}");
    assert!(cookies[0].contains("Max-Age=0"), "{cookies:?}");
    // The active-profile choice goes with the session.
    assert!(
        cookies[1].starts_with("tivio_profile=; Max-Age=0;"),
        "{cookies:?}"
    );
    assert!(
        cookies[2].starts_with("tivio_root=; Max-Age=0;"),
        "{cookies:?}"
    );
}

#[tokio::test]
async fn logout_after_silent_refresh_still_clears_cookie() {
    let gotrue = MockServer::start().await;
    let user = uuid::Uuid::new_v4();
    let fresh = common::access_token(user, 3600);
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body(&fresh)))
        .expect(1)
        .mount(&gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/logout"))
        .and(has_header(
            "authorization",
            format!("Bearer {fresh}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let expired = session_for(common::access_token(user, -3600), "rt-old");
    let csrf = session::csrf_token(&common::SECRET_KEY, &expired.session_id);
    let response = app
        .oneshot(logout_request(&cookie(&expired), &csrf))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookies = set_cookies(&response);
    assert_eq!(cookies.len(), 3, "{cookies:?}");
    assert!(cookies[0].starts_with("tivio_session=;"), "{cookies:?}");
}

#[tokio::test]
async fn logout_survives_gotrue_errors() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/logout"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let valid = session_for(common::access_token(uuid::Uuid::new_v4(), 3600), "rt");
    let csrf = session::csrf_token(&common::SECRET_KEY, &valid.session_id);
    let response = app
        .oneshot(logout_request(&cookie(&valid), &csrf))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(set_cookies(&response)[0].contains("Max-Age=0"));
}

#[tokio::test]
async fn logout_needs_csrf_token() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/logout"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let valid = session_for(common::access_token(uuid::Uuid::new_v4(), 3600), "rt");
    let response = app
        .oneshot(logout_request(&cookie(&valid), "00"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn static_asset_served_without_session() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let get = |uri: String| {
        Request::get(uri)
            .header(header::COOKIE, "tivio_session=kaputt")
            .body(Body::empty())
            .unwrap()
    };
    for (file, content_type) in [
        ("app.css", "text/css"),
        ("htmx.min.js", "text/javascript"),
        ("tivio-icon.svg", "image/svg+xml"),
        ("tivio-icon.png", "image/png"),
        ("fonts/InterVariable.woff2", "font/woff2"),
    ] {
        let response = app
            .clone()
            .oneshot(get(format!("/manage/static/{VERSION}/{file}")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{file}");
        let headers = response.headers();
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with(content_type),
            "{file}"
        );
        assert!(
            headers[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        // Not behind the session middleware: a broken cookie is left alone.
        assert!(headers.get(header::SET_COOKIE).is_none(), "{file}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(body.len() > 100, "{file}");
    }
    for uri in [
        "/manage/static/0.0.0-alt/app.css".to_owned(),
        format!("/manage/static/{VERSION}/fehlt.css"),
        format!("/manage/static/{VERSION}/../Cargo.toml"),
    ] {
        let response = app.clone().oneshot(get(uri.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}

/// Root (`true`) or a user account (`false`).
fn actor(root: bool) -> Actor {
    if root {
        Actor::Root
    } else {
        Actor::User(uuid::Uuid::new_v4())
    }
}

fn menu_profile(index: i16, name: &str) -> web::active_profile::MenuProfile {
    web::active_profile::MenuProfile {
        index,
        name: name.to_owned(),
        avatar: web::avatar::Avatar {
            color: "#1E88E5".to_owned(),
            initial: name[..1].to_owned(),
            image: None,
        },
        uses_primary_addons: false,
    }
}

#[test]
fn layout_frames_of_accounts_and_root() {
    let menu = web::Menu::new(
        vec![menu_profile(1, "Niklas"), menu_profile(2, "Claudia")],
        2,
    );
    let render = |actor: &Actor, active: layout::Nav| {
        let viewer = layout::Viewer {
            actor,
            email: "anna@tivio.test",
            csrf: "tok",
            active,
            menu: Some(&menu),
            shown_profile: None,
        };
        layout::page(Lang::De, "Test", Some(viewer), String::from("<p>x</p>")).0
    };
    let user = render(&actor(false), layout::Nav::Sources);
    assert!(user.contains(r#"href="/manage/quellen""#), "{user}");
    assert!(user.contains("Abmelden"));
    assert!(user.contains("anna@tivio.test"));
    assert!(user.contains(r#"name="csrf" value="tok""#), "{user}");
    assert!(
        user.contains(
            r#"<a href="/manage/quellen" class="side-link side-link-active" aria-current="page">"#
        ),
        "{user}"
    );
    assert!(!user.contains(r#"data-nav-group="admin""#), "{user}");
    assert!(!user.contains("Verwaltung"), "{user}");
    assert!(!user.contains("/manage/verwaltung"), "{user}");
    assert!(!user.contains("data-menu-admin"), "{user}");

    // The pill: wordmark, theme toggle and the menu button with the active
    // profile; the old "Konto" pill, e-mail chip and logout button are gone.
    assert!(!user.contains("nav-current"), "{user}");
    assert!(!user.contains("nav-chip"), "{user}");
    assert!(
        user.contains(r#"popovertarget="account-menu" aria-controls="account-menu""#),
        "{user}"
    );
    let button = &user[user.find("data-account-menu-button").unwrap()..];
    let button = &button[..button.find("</button>").unwrap()];
    assert!(
        button.contains(r#"<span class="nav-profile-name">Claudia</span>"#),
        "{button}"
    );
    // The panel: head, all profiles with the active one marked, the switch
    // form (CSRF, return to the section), account, GitHub and logout.
    let panel = &user[user.find(r#"id="account-menu""#).unwrap()..];
    assert!(
        panel.contains(r#"popover aria-labelledby="account-menu-title""#),
        "{panel}"
    );
    assert!(panel.contains("Aktives Profil"), "{panel}");
    assert!(
        panel.contains(r#"action="/manage/profil-wechseln""#),
        "{panel}"
    );
    assert!(
        panel.contains(r#"<input type="hidden" name="zurueck" value="/manage/quellen">"#),
        "{panel}"
    );
    assert!(
        panel.contains(
            r#"name="profil" value="1" class="account-menu-profile" data-profile-index="1">"#
        ),
        "{panel}"
    );
    assert!(
        panel.contains(r#"name="profil" value="2" class="account-menu-profile account-menu-profile-active" aria-current="true" data-profile-index="2">"#),
        "{panel}"
    );
    assert!(panel.contains("Profile, Geräte und Sync"), "{panel}");
    assert!(
        panel.contains(r#"href="https://github.com/Arrgh106/Tivio" class="account-menu-item" target="_blank" rel="noopener noreferrer""#),
        "{panel}"
    );
    assert!(panel.contains(r#"action="/manage/abmelden""#), "{panel}");
    // "Konto" is only the current page on the overview.
    assert!(
        user.contains(r#"<a href="/manage" class="account-menu-card">"#),
        "{user}"
    );
    let on_overview = render(&actor(false), layout::Nav::Overview);
    assert!(
        on_overview.contains(r#"<a href="/manage" class="account-menu-card" aria-current="page">"#),
        "{on_overview}"
    );
    // A page that shows another profile (`?profil=N`) names that one.
    let shown = layout::page(
        Lang::En,
        "Test",
        Some(layout::Viewer {
            actor: &actor(false),
            email: "",
            csrf: "tok",
            active: layout::Nav::Progress,
            menu: Some(&menu),
            shown_profile: Some(1),
        }),
        String::new(),
    )
    .0;
    assert!(
        shown.contains(r#"<span class="nav-profile-name">Niklas</span>"#),
        "{shown}"
    );
    assert!(shown.contains("Active profile"), "{shown}");
    assert!(shown.contains(r#"value="/manage/fortschritt""#), "{shown}");

    assert!(
        user.contains(r#"<a href="/manage" class="nav-wordmark""#),
        "{user}"
    );

    // Root: only the administration, a "Root" menu, no profiles.
    let root = layout::page(
        Lang::De,
        "Test",
        Some(layout::Viewer {
            actor: &actor(true),
            email: "Root",
            csrf: "tok",
            active: layout::Nav::AdminSources,
            menu: None,
            shown_profile: None,
        }),
        String::new(),
    )
    .0;
    assert!(root.contains(r#"data-nav-group="admin""#), "{root}");
    for group in ["general", "sync", "system", "sources", "account"] {
        assert!(
            !root.contains(&format!(r#"data-nav-group="{group}""#)),
            "{group}: {root}"
        );
    }
    for user_page in [
        r#"href="/manage""#,
        "/manage/profile",
        "/manage/quellen\"",
        "/manage/fortschritt",
        "/manage/geraete",
        "/manage/konto/passwort",
        "/manage/profil-wechseln",
    ] {
        assert!(!root.contains(user_page), "{user_page}: {root}");
    }
    assert!(!root.contains("account-menu-profile"), "{root}");
    assert!(!root.contains("Aktives Profil"), "{root}");
    assert!(
        root.contains(r#"<a href="/manage/verwaltung" class="nav-wordmark""#),
        "{root}"
    );
    assert!(
        root.contains(
            r#"<a href="/manage/verwaltung/quellen" class="side-link side-link-active" aria-current="page">Alle Quellen"#
        ),
        "{root}"
    );
    let button = &root[root.find("data-root-menu-button").unwrap()..];
    let button = &button[..button.find("</button>").unwrap()];
    assert!(
        button.contains(r#"<span class="nav-profile-name">Root</span>"#),
        "{button}"
    );
    let panel = &root[root.find(r#"id="root-menu""#).unwrap()..];
    for (href, label) in [
        ("/manage/verwaltung", "Übersicht"),
        ("/manage/verwaltung/konten", "Konten"),
        ("/manage/verwaltung/einreichungen", "Einreichungen"),
        ("/manage/verwaltung/quellen", "Alle Quellen"),
        ("/manage/verwaltung/protokoll", "Protokoll"),
    ] {
        assert!(
            panel.contains(&format!(
                r#"href="{href}" class="account-menu-item" data-menu-admin"#
            )),
            "{href}: {panel}"
        );
        assert!(panel.contains(label), "{label}: {panel}");
    }
    assert!(
        panel.contains(r#"href="/manage/verwaltung/quellen" class="account-menu-item" data-menu-admin aria-current="page">"#),
        "{panel}"
    );
    assert!(
        panel.contains(r#"href="https://github.com/Arrgh106/Tivio""#),
        "{panel}"
    );
    assert!(panel.contains(r#"action="/manage/abmelden""#), "{panel}");
    assert!(panel.contains(r#"name="csrf" value="tok""#), "{panel}");
    let anonymous = layout::page(Lang::De, "Test", None, String::new()).0;
    assert!(!anonymous.contains("Abmelden"));
    assert!(!anonymous.contains("/manage/quellen"));
    assert!(!anonymous.contains("data-account-menu"));
    assert!(!anonymous.contains(r#"href="/manage/anmelden""#));
    assert!(anonymous.contains("data-nav-github"));

    // The pill is as wide as on the login page for everyone: the same class
    // (no extra class for anonymous pages), and the width is part of it.
    for html in [&user, &root, &anonymous] {
        assert!(
            html.contains(r#"<nav aria-label="Hauptnavigation" class="nav-pill">"#),
            "{html}"
        );
    }
    let css = include_str!("../tailwind.css");
    let pill = &css[css.find("  .nav-pill {").unwrap()..];
    let pill = &pill[..pill.find('}').unwrap()];
    assert!(pill.contains(" w-full "), "{pill}");
    assert!(pill.contains(" sm:max-w-md;"), "{pill}");
    assert!(!pill.contains("sm:w-auto"), "{pill}");
    assert!(!css.contains("nav-pill-auth"));

    // From 1280px the sidebar stays put while the page scrolls: sticky at
    // the top, one viewport high, scrolling in itself; in the source and in
    // the compiled stylesheet.
    let sidebar = &css[css
        .find(
            "  @media (min-width: 80rem) {
    .sidebar,",
        )
        .unwrap()..];
    let sidebar = &sidebar[..sidebar.find('}').unwrap()];
    for part in [" sticky ", " top-0 ", " h-dvh ", " overflow-y-auto "] {
        assert!(sidebar.contains(part), "{part}: {sidebar}");
    }
    let app = include_str!("../assets/app.css");
    let rule = &app[app
        .find(".sidebar:popover-open{top:calc(var(--spacing)*0)")
        .unwrap()..];
    let rule = &rule[..rule.find('}').unwrap()];
    for part in ["position:sticky", "height:100dvh", "overflow-y:auto"] {
        assert!(rule.contains(part), "{part}: {rule}");
    }

    // Favicon: the container's icon, SVG with a PNG fallback and the PNG as
    // the home-screen icon on every page (all pages use base.html).
    let version = web::asset_version();
    for html in [&user, &root, &anonymous] {
        for link in [
            format!(
                r#"<link rel="icon" type="image/png" sizes="512x512" href="/manage/static/{VERSION}/tivio-icon.png?v={version}">"#
            ),
            format!(
                r#"<link rel="icon" type="image/svg+xml" href="/manage/static/{VERSION}/tivio-icon.svg?v={version}">"#
            ),
            format!(
                r#"<link rel="apple-touch-icon" href="/manage/static/{VERSION}/tivio-icon.png?v={version}">"#
            ),
        ] {
            assert!(html.contains(&link), "{link}: {html}");
        }
        assert!(!html.contains("tivio-wordmark.svg"), "{html}");
    }
}

#[tokio::test]
async fn nav_shows_no_admin_to_accounts() {
    let Some(db_url) = common::db_url("nav_shows_no_admin_to_accounts") else {
        return;
    };
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let pool = state.db.clone();
    let (user, email) = common::create_user(&db_url).await;
    let app = app(state);
    let overview = |cookie: String| {
        Request::get("/manage")
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap()
    };
    let valid = session_for(common::access_token(user, 3600), "rt");

    let response = app.clone().oneshot(overview(cookie(&valid))).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Übersicht"), "{html}");
    assert!(html.contains(r#"href="/manage/profile""#), "{html}");
    assert!(!html.contains("/manage/verwaltung"), "{html}");
    assert!(!html.contains(r#"data-nav-group="admin""#), "{html}");
    // The e-mail from auth.users, in the sidebar and the nav pill.
    assert!(html.matches(email.as_str()).count() >= 2, "{html}");

    // Signed in: the login page forwards to the overview.
    let response = app
        .clone()
        .oneshot(
            Request::get("/manage/anmelden")
                .header(header::COOKIE, cookie(&valid))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage");

    // Root: the entry `/manage` leads to the administration, whose frame
    // has the "Root" menu and no profile menu.
    let root = common::root_browser(&pool).await;
    let response = app
        .clone()
        .oneshot(overview(root.cookie.clone()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage/verwaltung");
    let response = app
        .clone()
        .oneshot(
            Request::get("/manage/verwaltung")
                .header(header::COOKIE, &root.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("data-root-menu-button"), "{html}");
    assert!(html.contains(r#"data-nav-group="admin""#), "{html}");
    assert!(!html.contains("data-profile-index"), "{html}");
    assert!(!html.contains(r#"href="/manage/profile""#), "{html}");
}

#[tokio::test]
async fn overview_without_session_redirects_to_login() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let response = app
        .oneshot(Request::get("/manage").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage/anmelden");
}

fn with_header(mut request: Request<Body>, name: header::HeaderName, value: &str) -> Request<Body> {
    request
        .headers_mut()
        .insert(name, header::HeaderValue::from_str(value).unwrap());
    request
}

#[tokio::test]
async fn login_from_foreign_origin_is_rejected() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("at")))
        .expect(0)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    for (name, value) in [
        (header::ORIGIN, "https://evil.example"),
        (header::ORIGIN, "null"),
        (header::REFERER, "https://evil.example/login.html"),
    ] {
        let request = with_header(login_request("anna@tivio.test", "pw"), name.clone(), value);
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}: {value}");
        assert!(set_cookies(&response).is_empty());
        let html = body_text(response).await;
        assert!(
            html.contains("Die Anfrage kam nicht von dieser Seite."),
            "{html}"
        );
    }
}

#[tokio::test]
async fn login_from_own_origin_works() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("at")))
        .expect(3)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    // common::config uses https://tivio.example as public URL.
    for request in [
        with_header(
            login_request("anna@tivio.test", "pw"),
            header::ORIGIN,
            "https://tivio.example",
        ),
        with_header(
            login_request("anna@tivio.test", "pw"),
            header::REFERER,
            "https://tivio.example/manage/anmelden",
        ),
        // Neither header: not a browser form post, allowed.
        login_request("anna@tivio.test", "pw"),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }
}

#[tokio::test]
async fn pages_send_security_headers() {
    use base64::Engine;
    use sha2::Digest;

    let app = app(common::lazy_state("http://127.0.0.1:9"));
    for uri in ["/manage/anmelden", "/manage"] {
        let response = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let headers = response.headers();
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY", "{uri}");
        assert_eq!(headers[header::REFERRER_POLICY], "same-origin", "{uri}");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{uri}");
        assert_eq!(headers[header::VARY], "Accept-Language", "{uri}");
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
    }

    let response = app
        .oneshot(
            Request::get("/manage/anmelden")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        csp.starts_with("default-src 'self'; script-src 'self' 'sha256-"),
        "{csp}"
    );
    assert!(csp.contains("style-src 'self';"), "{csp}");
    assert!(!csp.contains("unsafe"), "{csp}");
    let html = body_text(response).await;
    // Every inline script must be covered by the policy.
    let inline: Vec<&str> = html
        .split("<script>")
        .skip(1)
        .map(|rest| rest.split("</script>").next().unwrap())
        .collect();
    assert_eq!(inline.len(), 1, "{html}");
    let hash = base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(inline[0]));
    assert!(csp.contains(&format!("'sha256-{hash}'")), "{csp}");
    assert!(!html.contains(" style="), "inline styles would be blocked");
}

// ---------------------------------------------------------------------------
// The new session registers itself as this browser (devices page)
// ---------------------------------------------------------------------------

const FIREFOX_WINDOWS: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0";
/// A browser id as Tivio sets it in `tivio_device`.
const DEVICE_ID: &str = "Abcdefghijklmnopqrstu-";

/// The `tivio_device` value a response sets, if any.
fn device_cookie(response: &Response) -> Option<String> {
    set_cookies(response).iter().find_map(|c| {
        let value = c.strip_prefix("tivio_device=")?.split(';').next()?;
        Some(value.to_owned())
    })
}

/// The `p_installation_id` of every registration the gateway received.
async fn installation_ids(gateway: &MockServer) -> Vec<String> {
    gateway
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/rest/v1/rpc/register_current_device")
        .map(|r| {
            let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
            body["p_installation_id"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// GoTrue accepts the login with the access token `at`.
async fn gotrue_accepting() -> MockServer {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "password"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("at")))
        .expect(1)
        .mount(&gotrue)
        .await;
    gotrue
}

fn assert_signed_in(response: &Response) {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage");
    let cookies = set_cookies(response);
    assert!(
        cookies
            .iter()
            .any(|c| c.starts_with("tivio_session=") && !c.contains("Max-Age=0")),
        "{cookies:?}"
    );
}

#[tokio::test]
async fn login_registers_the_session_as_tivio_web() {
    let gotrue = gotrue_accepting().await;
    let gateway = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .and(has_header("apikey", "anon-key"))
        .and(has_header("authorization", "Bearer at"))
        .and(body_json(json!({
            "p_installation_id": format!("tivio-web-{DEVICE_ID}"),
            "p_client_name": "Tivio Web",
            "p_client_version": VERSION,
            "p_platform": "Windows",
            "p_device_name": "Firefox",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(1)
        .mount(&gateway)
        .await;
    let app = app(common::lazy_state_with_gateway(
        &gotrue.uri(),
        &gateway.uri(),
    ));
    let request = with_header(
        with_header(
            login_request("anna@tivio.test", "richtig"),
            header::USER_AGENT,
            FIREFOX_WINDOWS,
        ),
        header::COOKIE,
        &format!("tivio_device={DEVICE_ID}"),
    );
    let response = app.oneshot(request).await.unwrap();
    assert_signed_in(&response);
    // The browser keeps its id; nothing new is set.
    assert_eq!(device_cookie(&response), None);
}

#[tokio::test]
async fn logins_of_one_browser_share_its_id_and_others_get_their_own() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token_body("at")))
        .expect(3)
        .mount(&gotrue)
        .await;
    let gateway = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(3)
        .mount(&gateway)
        .await;
    let app = app(common::lazy_state_with_gateway(
        &gotrue.uri(),
        &gateway.uri(),
    ));
    // First login without an id: a new one, set as long-lived cookie.
    let first = app
        .clone()
        .oneshot(login_request("anna@tivio.test", "richtig"))
        .await
        .unwrap();
    assert_signed_in(&first);
    let id = device_cookie(&first).expect("new browser id");
    let set = set_cookies(&first)
        .into_iter()
        .find(|c| c.starts_with("tivio_device="))
        .unwrap();
    assert!(set.contains("Max-Age=34560000"), "{set}");
    assert!(
        set.contains("HttpOnly; Secure; SameSite=Lax; Path=/manage"),
        "{set}"
    );
    // Second login in the same browser: the same installation id.
    let second = app
        .clone()
        .oneshot(with_header(
            login_request("anna@tivio.test", "richtig"),
            header::COOKIE,
            &format!("tivio_device={id}"),
        ))
        .await
        .unwrap();
    assert_signed_in(&second);
    assert_eq!(device_cookie(&second), None);
    // Another browser: its own id.
    let other = app
        .oneshot(login_request("anna@tivio.test", "richtig"))
        .await
        .unwrap();
    let other_id = device_cookie(&other).expect("new browser id");
    assert_ne!(other_id, id);
    assert_eq!(
        installation_ids(&gateway).await,
        [
            format!("tivio-web-{id}"),
            format!("tivio-web-{id}"),
            format!("tivio-web-{other_id}"),
        ]
    );
}

#[tokio::test]
async fn login_without_user_agent_registers_no_browser_or_system() {
    let gotrue = gotrue_accepting().await;
    let gateway = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .and(body_json(json!({
            "p_installation_id": format!("tivio-web-{DEVICE_ID}"),
            "p_client_name": "Tivio Web",
            "p_client_version": VERSION,
            "p_platform": null,
            "p_device_name": null,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(1)
        .mount(&gateway)
        .await;
    let app = app(common::lazy_state_with_gateway(
        &gotrue.uri(),
        &gateway.uri(),
    ));
    let response = app
        .oneshot(with_header(
            login_request("anna@tivio.test", "richtig"),
            header::COOKIE,
            &format!("tivio_device={DEVICE_ID}"),
        ))
        .await
        .unwrap();
    assert_signed_in(&response);
}

#[tokio::test]
async fn login_succeeds_when_the_registration_fails() {
    // An older database refuses the name (22023 → 400), or the gateway fails.
    for answer in [
        ResponseTemplate::new(400).set_body_json(json!({
            "code": "22023", "message": "Unsupported Nuvio client"
        })),
        ResponseTemplate::new(500),
    ] {
        let gotrue = gotrue_accepting().await;
        let gateway = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rest/v1/rpc/register_current_device"))
            .respond_with(answer)
            .expect(1)
            .mount(&gateway)
            .await;
        let app = app(common::lazy_state_with_gateway(
            &gotrue.uri(),
            &gateway.uri(),
        ));
        let request = with_header(
            login_request("anna@tivio.test", "richtig"),
            header::USER_AGENT,
            FIREFOX_WINDOWS,
        );
        let response = app.oneshot(request).await.unwrap();
        assert_signed_in(&response);
    }
}

#[tokio::test]
async fn login_does_not_wait_for_a_slow_registration() {
    let gotrue = gotrue_accepting().await;
    let gateway = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!(true))
                .set_delay(std::time::Duration::from_secs(30)),
        )
        .mount(&gateway)
        .await;
    let app = app(common::lazy_state_with_gateway(
        &gotrue.uri(),
        &gateway.uri(),
    ));
    let started = std::time::Instant::now();
    let response = app
        .oneshot(login_request("anna@tivio.test", "richtig"))
        .await
        .unwrap();
    assert_signed_in(&response);
    let waited = started.elapsed();
    assert!(
        waited < tivio::web::browser_device::TIMEOUT + std::time::Duration::from_secs(2),
        "{waited:?}"
    );
}

#[tokio::test]
async fn a_refused_login_registers_nothing() {
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .mount(&gotrue)
        .await;
    let gateway = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/v1/rpc/register_current_device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .expect(0)
        .mount(&gateway)
        .await;
    let app = app(common::lazy_state_with_gateway(
        &gotrue.uri(),
        &gateway.uri(),
    ));
    let response = app
        .oneshot(login_request("anna@tivio.test", "falsch"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}
