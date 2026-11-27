mod common;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::routing::get;
use axum::{Form, Router};
use http_body_util::BodyExt;
use serde_json::json;
use tivio::db::BootstrapOutcome;
use tivio::session::{
    self, ClientIp, CsrfToken, CurrentUser, LoginLimiter, SESSION_MAX_AGE_SECS, SessionData, Tokens,
};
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

async fn ip(ClientIp(ip): ClientIp) -> String {
    ip.to_string()
}

fn app(state: AppState) -> Router {
    let routes = Router::new()
        .route("/manage/test", get(whoami).post(echo))
        .route("/manage/test/csrf", get(token))
        .route("/manage/test/ip", get(ip));
    tivio::app(state, routes)
}

fn cookie(session: &SessionData) -> String {
    let set_cookie = session::session_cookie(&common::SECRET_KEY, session);
    set_cookie.split(';').next().unwrap().to_owned()
}

fn tokens(access_token: String, refresh_token: &str, expires_at: i64) -> Tokens {
    Tokens {
        access_token,
        refresh_token: refresh_token.to_owned(),
        expires_at,
    }
}

fn session(access_token: String, refresh_token: &str) -> SessionData {
    SessionData::new(tokens(access_token, refresh_token, 0))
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

fn assert_redirects_to_login(response: &axum::response::Response) {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/manage/anmelden");
}

fn assert_cookie_cleared(response: &axum::response::Response) {
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.starts_with("tivio_session=;"), "{set_cookie}");
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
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
        // Dropping the attempt without `succeeded` counts it as a failure.
        drop(limiter.try_begin_at(ip, "a@b.de", start).expect("allowed"));
    }
    // 6th attempt within 5 minutes is refused, also with different spelling.
    let soon = start + Duration::from_secs(299);
    assert!(limiter.try_begin_at(ip, "a@b.de", soon).is_none());
    assert!(limiter.try_begin_at(ip, " A@B.de ", start).is_none());
    // Other e-mail or other IP is unaffected.
    assert!(limiter.try_begin_at(ip, "c@b.de", start).is_some());
    let other_ip = "192.0.2.2".parse().unwrap();
    assert!(limiter.try_begin_at(other_ip, "a@b.de", start).is_some());
    // After the window the attempts expire.
    let later = start + Duration::from_secs(301);
    assert!(limiter.try_begin_at(ip, "a@b.de", later).is_some());
}

#[test]
fn csrf_token_depends_on_session_id_and_key() {
    let a = session("x".into(), "rt");
    let b = session("x".into(), "rt");
    assert_ne!(a.session_id, b.session_id);
    assert_eq!(a.session_id.len(), 32);
    let ta = session::csrf_token(&common::SECRET_KEY, &a.session_id);
    assert_eq!(ta, session::csrf_token(&common::SECRET_KEY, &a.session_id));
    assert_ne!(ta, session::csrf_token(&common::SECRET_KEY, &b.session_id));
    assert_ne!(ta, session::csrf_token(&[1u8; 32], &a.session_id));
    assert!(session::verify_csrf(
        &common::SECRET_KEY,
        &a.session_id,
        &ta
    ));
    assert!(!session::verify_csrf(
        &common::SECRET_KEY,
        &b.session_id,
        &ta
    ));
    assert!(!session::verify_csrf(
        &common::SECRET_KEY,
        &a.session_id,
        "not-hex"
    ));
}

#[test]
fn debug_hides_secrets() {
    let s = session("secret-access".into(), "secret-refresh");
    for debug in [format!("{:?}", s.tokens), format!("{s:?}")] {
        assert!(!debug.contains("secret-access"));
        assert!(!debug.contains("secret-refresh"));
        assert!(!debug.contains(&s.session_id));
    }
}

#[test]
fn session_cookie_flags() {
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &session("a".into(), "r"));
    assert!(set_cookie.starts_with("tivio_session="));
    assert!(set_cookie.ends_with(EXPECTED_COOKIE_FLAGS), "{set_cookie}");
    assert!(set_cookie.contains("; Max-Age=1209600;"), "{set_cookie}");
    assert!(!set_cookie.contains("\"r\""), "cookie must be sealed");

    // Max-Age counts down to the end of the 14 days, not from the refresh.
    let mut older = session("a".into(), "r");
    older.issued_at -= 1000;
    let set_cookie = session::session_cookie(&common::SECRET_KEY, &older);
    assert!(set_cookie.contains("; Max-Age=1208600;"), "{set_cookie}");
}

fn forwarded(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-for", value.parse().unwrap());
    headers
}

fn peer() -> SocketAddr {
    "172.18.0.3:5000".parse().unwrap()
}

fn addr(ip: &str) -> IpAddr {
    ip.parse().unwrap()
}

#[test]
fn client_ip_one_hop_takes_rightmost_entry() {
    // Caddy appended the real client; the client forged the entries before it.
    let headers = forwarded("198.51.100.66, 203.0.113.9");
    assert_eq!(session::client_ip(&headers, peer(), 1), addr("203.0.113.9"));
    // Several header lines count as one list.
    let mut headers = forwarded("198.51.100.66");
    headers.append("x-forwarded-for", "203.0.113.9".parse().unwrap());
    assert_eq!(session::client_ip(&headers, peer(), 1), addr("203.0.113.9"));
}

#[test]
fn client_ip_two_hops_skips_forged_entries() {
    let headers = forwarded("198.51.100.66, 203.0.113.9, 172.18.0.2");
    assert_eq!(session::client_ip(&headers, peer(), 2), addr("203.0.113.9"));
    // Malformed entries count as entries but are never returned.
    let headers = forwarded("unsinn, 172.18.0.2");
    assert_eq!(session::client_ip(&headers, peer(), 2), addr("172.18.0.3"));
    let headers = forwarded("203.0.113.9, unsinn");
    assert_eq!(session::client_ip(&headers, peer(), 2), addr("203.0.113.9"));
}

#[test]
fn client_ip_ignores_forwarded_for_from_public_peer() {
    let headers = forwarded("198.51.100.66, 203.0.113.9");
    for public in ["203.0.113.7:5000", "[2001:db8::7]:5000"] {
        let peer: SocketAddr = public.parse().unwrap();
        assert_eq!(session::client_ip(&headers, peer, 1), peer.ip());
        assert_eq!(session::client_ip(&headers, peer, 2), peer.ip());
    }
    // Internal peers of every kind are believed.
    for internal in [
        "127.0.0.1:1",
        "10.0.0.2:1",
        "192.168.1.2:1",
        "169.254.0.2:1",
        "[::1]:1",
        "[fd00::2]:1",
        "[fe80::2]:1",
    ] {
        let peer: SocketAddr = internal.parse().unwrap();
        assert_eq!(
            session::client_ip(&headers, peer, 1),
            addr("203.0.113.9"),
            "{internal}"
        );
    }
}

#[test]
fn client_ip_falls_back_to_peer() {
    // No header, too few entries, or no proxies at all.
    assert_eq!(
        session::client_ip(&HeaderMap::new(), peer(), 1),
        addr("172.18.0.3")
    );
    let headers = forwarded("203.0.113.9");
    assert_eq!(session::client_ip(&headers, peer(), 2), addr("172.18.0.3"));
    assert_eq!(session::client_ip(&headers, peer(), 0), addr("172.18.0.3"));
    // IPv4-mapped IPv6 addresses are treated as IPv4.
    let mapped: SocketAddr = "[::ffff:10.0.0.5]:5000".parse().unwrap();
    assert_eq!(
        session::client_ip(&HeaderMap::new(), mapped, 0),
        addr("10.0.0.5")
    );
}

#[tokio::test]
async fn client_ip_extractor_uses_connect_info() {
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let peer: SocketAddr = "127.0.0.1:4000".parse().unwrap();
    let request = Request::get("/manage/test/ip")
        .header("x-forwarded-for", "203.0.113.9")
        .extension(ConnectInfo(peer))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(body_text(response).await, "203.0.113.9");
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

    let expired = session(common::access_token(user, -3600), "rt-old");
    let csrf_before = session::csrf_token(&common::SECRET_KEY, &expired.session_id);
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

    // The CSRF token survives the refresh: forms open in other tabs stay valid.
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test/csrf", renewed))
        .await
        .unwrap();
    assert_eq!(body_text(response).await, csrf_before);
    let response = app
        .oneshot(
            post_form(renewed)
                .body(Body::from(format!("x=7&csrf={csrf_before}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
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

    let expired = session(common::access_token(user, -3600), "rt-bad");
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&expired)))
        .await
        .unwrap();
    assert_redirects_to_login(&response);
    assert_cookie_cleared(&response);

    // No cookie, a forged cookie, or a token with a wrong signature: same redirect.
    let wrong_key = session::session_cookie(&[9u8; 32], &session("x".into(), "y"));
    for request in [
        Request::get("/manage/test").body(Body::empty()).unwrap(),
        get_with_cookie("/manage/test", "tivio_session=bm9wZQ"),
        get_with_cookie("/manage/test", wrong_key.split(';').next().unwrap()),
        get_with_cookie("/manage/test", &cookie(&session("not.a.jwt".into(), "rt"))),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_redirects_to_login(&response);
    }
}

#[tokio::test]
async fn refused_or_garbled_refresh_logs_out() {
    let responses = [
        ResponseTemplate::new(401),
        ResponseTemplate::new(404),
        ResponseTemplate::new(422),
        ResponseTemplate::new(200).set_body_string("kein json"),
    ];
    for template in responses {
        let gotrue = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(template)
            .expect(1)
            .mount(&gotrue)
            .await;
        let app = app(common::lazy_state(&gotrue.uri()));
        let expired = session(common::access_token(uuid::Uuid::new_v4(), -3600), "rt");
        let response = app
            .oneshot(get_with_cookie("/manage/test", &cookie(&expired)))
            .await
            .unwrap();
        assert_redirects_to_login(&response);
        assert_cookie_cleared(&response);
    }
}

#[tokio::test]
async fn gotrue_outage_keeps_session() {
    for code in [408u16, 429, 500, 503] {
        let gotrue = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(code))
            .expect(1)
            .mount(&gotrue)
            .await;
        let app = app(common::lazy_state(&gotrue.uri()));
        let expired = session(common::access_token(uuid::Uuid::new_v4(), -3600), "rt");
        let response = app
            .oneshot(get_with_cookie("/manage/test", &cookie(&expired)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{code}");
        assert!(
            response.headers().get(header::SET_COOKIE).is_none(),
            "{code}"
        );
    }

    // GoTrue not reachable at all.
    let app = app(common::lazy_state("http://127.0.0.1:9"));
    let expired = session(common::access_token(uuid::Uuid::new_v4(), -3600), "rt");
    let response = app
        .oneshot(get_with_cookie("/manage/test", &cookie(&expired)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.headers().get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn session_older_than_14_days_is_rejected() {
    let gotrue = MockServer::start().await;
    // Must not even try to refresh.
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&gotrue)
        .await;
    let app = app(common::lazy_state(&gotrue.uri()));
    let user = uuid::Uuid::new_v4();

    let mut old = session(common::access_token(user, 3600), "rt");
    old.issued_at = common::now() - SESSION_MAX_AGE_SECS - 1;
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&old)))
        .await
        .unwrap();
    assert_redirects_to_login(&response);
    assert_cookie_cleared(&response);

    let mut old = session(common::access_token(user, -3600), "rt");
    old.issued_at = common::now() - SESSION_MAX_AGE_SECS - 1;
    let response = app
        .oneshot(get_with_cookie("/manage/test", &cookie(&old)))
        .await
        .unwrap();
    assert_redirects_to_login(&response);
}

#[tokio::test]
async fn banned_user_redirects_to_login() {
    let Some(db_url) = common::db_url("banned_user_redirects_to_login") else {
        return;
    };
    let app = app(common::state(&db_url, "http://127.0.0.1:9").await);
    let (user, _) = common::create_user(&db_url).await;
    common::ban_user(&db_url, user).await;

    let valid = session(common::access_token(user, 3600), "rt");
    let response = app
        .oneshot(get_with_cookie("/manage/test", &cookie(&valid)))
        .await
        .unwrap();
    assert_redirects_to_login(&response);
}

#[tokio::test]
async fn post_without_csrf_is_rejected() {
    let Some(db_url) = common::db_url("post_without_csrf_is_rejected") else {
        return;
    };
    let app = app(common::state(&db_url, "http://127.0.0.1:9").await);
    let (user, _) = common::create_user(&db_url).await;
    let valid = session(common::access_token(user, 3600), "rt-1");
    let cookie = cookie(&valid);
    let csrf = session::csrf_token(&common::SECRET_KEY, &valid.session_id);
    let other_session = session(String::new(), "rt-1");
    let other = session::csrf_token(&common::SECRET_KEY, &other_session.session_id);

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

    let outcome = db::bootstrap_admin(&state.db, "nobody@tivio.test").await;
    assert_eq!(outcome.unwrap(), BootstrapOutcome::NotFound);
    let outcome = db::bootstrap_admin(&state.db, &email.to_uppercase()).await;
    assert_eq!(outcome.unwrap(), BootstrapOutcome::Promoted);
    let outcome = db::bootstrap_admin(&state.db, &email).await;
    assert_eq!(outcome.unwrap(), BootstrapOutcome::Promoted);

    let app = app(state);
    let valid = session(common::access_token(user, 3600), "rt");
    let response = app
        .oneshot(get_with_cookie("/manage/test", &cookie(&valid)))
        .await
        .unwrap();
    assert_eq!(body_text(response).await, format!("{user} admin=true"));
}

#[tokio::test]
async fn bootstrap_admin_skips_ineligible_accounts() {
    let Some(db_url) = common::db_url("bootstrap_admin_skips_ineligible_accounts") else {
        return;
    };
    let state = common::state(&db_url, "http://127.0.0.1:9").await;
    let is_admin = |user| {
        let db = state.db.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM tivio.instance_admins WHERE user_id = $1)",
            )
            .bind(user)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };

    let (unconfirmed, email) = common::create_user_with(&db_url, false).await;
    let outcome = db::bootstrap_admin(&state.db, &email).await.unwrap();
    assert_eq!(outcome, BootstrapOutcome::NotEligible);
    assert!(!is_admin(unconfirmed).await);

    let (banned, email) = common::create_user(&db_url).await;
    common::ban_user(&db_url, banned).await;
    let outcome = db::bootstrap_admin(&state.db, &email).await.unwrap();
    assert_eq!(outcome, BootstrapOutcome::NotEligible);
    assert!(!is_admin(banned).await);
}

/// R38: a token that expires within the margin is renewed before the
/// request runs, so the handler's upstream calls never use it.
#[tokio::test]
async fn near_expiry_access_refreshes_proactively() {
    let Some(db_url) = common::db_url("near_expiry_access_refreshes_proactively") else {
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

    let soon = session(common::access_token(user, 30), "rt-old");
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&soon)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.starts_with("tivio_session="), "{set_cookie}");
    assert!(!set_cookie.contains("Max-Age=0"), "{set_cookie}");

    // Far from expiry: no refresh (the mock allows exactly one).
    let renewed = set_cookie.split(';').next().unwrap().to_owned();
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &renewed))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(header::SET_COOKIE).is_none());
}

/// A near-expiry token that GoTrue cannot renew right now still serves the
/// request (it is valid); a rejected refresh ends the session.
#[tokio::test]
async fn near_expiry_refresh_failure() {
    let Some(db_url) = common::db_url("near_expiry_refresh_failure") else {
        return;
    };
    let gotrue = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_json(json!({ "refresh_token": "rt-down" })))
        .respond_with(ResponseTemplate::new(503))
        .mount(&gotrue)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_json(json!({ "refresh_token": "rt-revoked" })))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})))
        .mount(&gotrue)
        .await;
    let (user, _) = common::create_user(&db_url).await;
    let app = app(common::state(&db_url, &gotrue.uri()).await);

    let down = session(common::access_token(user, 30), "rt-down");
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&down)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(header::SET_COOKIE).is_none());

    let revoked = session(common::access_token(user, 30), "rt-revoked");
    let response = app
        .clone()
        .oneshot(get_with_cookie("/manage/test", &cookie(&revoked)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
}
