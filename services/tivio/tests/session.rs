mod common;

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use axum::{Form, Router};
use http_body_util::BodyExt;
use serde_json::json;
use tivio::session::{self, CsrfToken, CurrentUser, LoginLimiter, Tokens};
use tivio::{AppState, crypto, db};
use tower::ServiceExt;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const EXPECTED_COOKIE_FLAGS: &str = "; HttpOnly; Secure; SameSite=Lax; Path=/manage";

async fn whoami(CurrentUser(actor): CurrentUser) -> String {
    format!("{} admin={}", actor.user_id, actor.is_admin)
}

async fn echo(
    CurrentUser(actor): CurrentUser,
    Form(form): Form<HashMap<String, String>>,
) -> String {
    format!(
        "{} x={}",
        actor.user_id,
        form.get("x").map_or("", String::as_str)
    )
}

async fn token(CsrfToken(token): CsrfToken) -> String {
    token
}

fn app(state: AppState) -> Router {
    let routes = Router::new()
        .route("/manage/test", get(whoami).post(echo))
        .route("/manage/test/csrf", get(token));
    tivio::app(state, routes)
}

fn cookie(tokens: &Tokens) -> String {
    let set_cookie = session::session_cookie(&common::SECRET_KEY, tokens);
    set_cookie.split(';').next().unwrap().to_owned()
}

fn tokens(access_token: String, refresh_token: &str, expires_at: i64) -> Tokens {
    Tokens {
        access_token,
        refresh_token: refresh_token.to_owned(),
        expires_at,
    }
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn get_with_cookie(uri: &str, cookie: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

fn post_form(cookie: &str) -> axum::http::request::Builder {
    Request::post("/manage/test")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
}

#[test]
fn crypto_roundtrip() {
    let k = [3u8; 32];
    let sealed = crypto::seal(&k, "source:1", b"x");
    assert_eq!(crypto::open(&k, "source:1", &sealed).unwrap(), b"x");
    assert!(crypto::open(&k, "source:2", &sealed).is_err());
    assert!(crypto::open(&[4u8; 32], "source:1", &sealed).is_err());
    assert!(crypto::open(&k, "source:1", &sealed[..5]).is_err());
    // A fresh nonce per seal: the same plaintext never yields the same bytes.
    assert_ne!(sealed, crypto::seal(&k, "source:1", b"x"));
    assert_eq!(sealed.len(), 12 + 1 + 16);
}

#[test]
fn addon_key_shape() {
    let (key, hash) = crypto::new_addon_key();
    assert_eq!(key.len(), 43);
    assert!(
        key.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    );
    assert_eq!(crypto::hash_addon_key(&key), hash);
    assert_eq!(hash.len(), 64);
    assert_ne!(crypto::new_addon_key().0, key);
}

#[test]
fn login_rate_limit() {
    let limiter = LoginLimiter::new();
    let ip: IpAddr = "192.0.2.1".parse().unwrap();
    let start = Instant::now();
    for _ in 0..5 {
        assert!(limiter.check_at(ip, "a@b.de", start));
        limiter.record_failure_at(ip, "a@b.de", start);
    }
    // 6th attempt within 5 minutes is refused, also with different spelling.
    assert!(!limiter.check_at(ip, "a@b.de", start + Duration::from_secs(299)));
    assert!(!limiter.check_at(ip, " A@B.de ", start));
    // Other e-mail or other IP is unaffected.
    assert!(limiter.check_at(ip, "c@b.de", start));
    assert!(limiter.check_at("192.0.2.2".parse().unwrap(), "a@b.de", start));
    // After the window the attempts expire.
    assert!(limiter.check_at(ip, "a@b.de", start + Duration::from_secs(301)));
    // A successful login clears the counter.
    limiter.clear(ip, "a@b.de");
    assert!(limiter.check_at(ip, "a@b.de", start));
    // The public API uses the real clock.
    assert!(limiter.check(ip, "a@b.de"));
}

#[test]
fn csrf_token_depends_on_refresh_token_and_key() {
    let a = tokens("x".into(), "rt-a", 0);
    let b = tokens("x".into(), "rt-b", 0);
    let ta = session::csrf_token(&common::SECRET_KEY, &a);
    assert_eq!(ta, session::csrf_token(&common::SECRET_KEY, &a));
    assert_ne!(ta, session::csrf_token(&common::SECRET_KEY, &b));
    assert_ne!(ta, session::csrf_token(&[1u8; 32], &a));
    assert!(session::verify_csrf(&common::SECRET_KEY, &a, &ta));
    assert!(!session::verify_csrf(&common::SECRET_KEY, &b, &ta));
    assert!(!session::verify_csrf(&common::SECRET_KEY, &a, "not-hex"));
}

#[test]
fn tokens_debug_hides_secrets() {
    let t = tokens("secret-access".into(), "secret-refresh", 1);
    let debug = format!("{t:?}");
    assert!(!debug.contains("secret-access"));
    assert!(!debug.contains("secret-refresh"));
}

#[test]
fn session_cookie_flags() {
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &tokens("a".into(), "r", 0));
    assert!(set_cookie.starts_with("tivio_session="));
    assert!(set_cookie.ends_with(EXPECTED_COOKIE_FLAGS), "{set_cookie}");
    assert!(!set_cookie.contains("\"r\""), "cookie must be sealed");
}

#[tokio::test]
async fn expired_access_refreshes_silently() {
    let Some(db_url) = common::db_url("expired_access_refreshes_silently") else {
        return;
    };
    let gotrue = MockServer::start().await;
    let (user, _) = common::create_user(&db_url).await;
    let fresh = common::access_token(user, 3600);
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .and(body_json(json!({ "refresh_token": "rt-old" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": fresh,
            "refresh_token": "rt-new",
            "expires_in": 3600,
            "expires_at": common::now() + 3600,
            "user": { "id": user },
        })))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::state(&db_url, &gotrue.uri()).await);

    let expired = tokens(
        common::access_token(user, -3600),
        "rt-old",
        common::now() - 3600,
    );
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&expired)))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.starts_with("tivio_session="), "{set_cookie}");
    assert!(set_cookie.ends_with(EXPECTED_COOKIE_FLAGS), "{set_cookie}");
    assert_eq!(body_text(response).await, format!("{user} admin=false"));

    // The renewed cookie works without another refresh (mock expects one call).
    let renewed = set_cookie.split(';').next().unwrap();
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", renewed))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(header::SET_COOKIE).is_none());

    // The CSRF token handed to forms follows the renewed refresh token.
    let response = app
        .oneshot(get_with_cookie("/manage/test/csrf", renewed))
        .await
        .unwrap();
    let expected = session::csrf_token(&common::SECRET_KEY, &tokens(String::new(), "rt-new", 0));
    assert_eq!(body_text(response).await, expected);
}

#[tokio::test]
async fn invalid_refresh_redirects_to_login() {
    let Some(db_url) = common::db_url("invalid_refresh_redirects_to_login") else {
        return;
    };
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant", "error_description": "Invalid Refresh Token"
        })))
        .expect(1)
        .mount(&gotrue)
        .await;
    let app = app(common::state(&db_url, &gotrue.uri()).await);
    let (user, _) = common::create_user(&db_url).await;

    let expired = tokens(
        common::access_token(user, -3600),
        "rt-bad",
        common::now() - 3600,
    );
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&expired)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage/anmelden");
    // The dead session cookie is removed.
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.starts_with("tivio_session=;"), "{set_cookie}");
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");

    // No cookie, a forged cookie, or a token with a wrong signature: same redirect.
    let forged = tokens("x".into(), "y", 0);
    let wrong_key = session::session_cookie(&[9u8; 32], &forged);
    for request in [
        Request::get("/manage/test").body(Body::empty()).unwrap(),
        get_with_cookie("/manage/test", "tivio_session=bm9wZQ"),
        get_with_cookie("/manage/test", wrong_key.split(';').next().unwrap()),
        get_with_cookie(
            "/manage/test",
            &cookie(&tokens("not.a.jwt".into(), "rt", 0)),
        ),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/manage/anmelden");
    }
}

#[tokio::test]
async fn banned_user_redirects_to_login() {
    let Some(db_url) = common::db_url("banned_user_redirects_to_login") else {
        return;
    };
    let app = app(common::state(&db_url, "http://127.0.0.1:9").await);
    let (user, _) = common::create_user(&db_url).await;
    common::ban_user(&db_url, user).await;

    let valid = tokens(common::access_token(user, 3600), "rt", common::now() + 3600);
    let response = app
        .oneshot(get_with_cookie("/manage/test", &cookie(&valid)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage/anmelden");
}

#[tokio::test]
async fn post_without_csrf_is_rejected() {
    let Some(db_url) = common::db_url("post_without_csrf_is_rejected") else {
        return;
    };
    let app = app(common::state(&db_url, "http://127.0.0.1:9").await);
    let (user, _) = common::create_user(&db_url).await;
    let valid = tokens(
        common::access_token(user, 3600),
        "rt-1",
        common::now() + 3600,
    );
    let cookie = cookie(&valid);
    let csrf = session::csrf_token(&common::SECRET_KEY, &valid);
    let other = session::csrf_token(&common::SECRET_KEY, &tokens(String::new(), "rt-2", 0));

    let send = |request: Request<Body>| app.clone().oneshot(request);

    let response = send(post_form(&cookie).body(Body::from("x=1")).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = send(
        post_form(&cookie)
            .body(Body::from(format!("x=1&csrf={other}")))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = send(
        Request::post("/manage/test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("x=1&csrf={csrf}")))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "no session, no CSRF pass"
    );

    // Form field: the handler still receives the full body.
    let response = send(
        post_form(&cookie)
            .body(Body::from(format!("x=1&csrf={csrf}")))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, format!("{user} x=1"));

    // htmx header.
    let response = send(
        post_form(&cookie)
            .header("X-CSRF-Token", &csrf)
            .body(Body::from("x=2"))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, format!("{user} x=2"));
}

#[tokio::test]
async fn healthz_checks_database() {
    let Some(db_url) = common::db_url("healthz_checks_database") else {
        return;
    };
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let app = tivio::app(state.clone(), Router::new());
    let request = || Request::get("/manage/healthz").body(Body::empty()).unwrap();

    let response = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, "ok");

    state.db.close().await;
    let response = app.oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn bootstrap_admin_is_idempotent() {
    let Some(db_url) = common::db_url("bootstrap_admin_is_idempotent") else {
        return;
    };
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let (user, email) = common::create_user(&db_url).await;

    assert!(
        !db::bootstrap_admin(&state.db, "nobody@tivio.test")
            .await
            .unwrap()
    );
    assert!(
        db::bootstrap_admin(&state.db, &email.to_uppercase())
            .await
            .unwrap()
    );
    assert!(db::bootstrap_admin(&state.db, &email).await.unwrap());

    let app = app(state);
    let valid = tokens(common::access_token(user, 3600), "rt", common::now() + 3600);
    let response = app
        .oneshot(get_with_cookie("/manage/test", &cookie(&valid)))
        .await
        .unwrap();
    assert_eq!(body_text(response).await, format!("{user} admin=true"));
}
