//! Root account: setup with the setup code, Root login and sessions, the
//! password reset (`tivio root-password`) and the separation from user
//! sessions.
//!
//! Root is a singleton in the shared test database, so every test here
//! takes [`LOCK`] and starts without Root and without Root sessions. Other
//! test binaries do not need a Root row (their state counts Root as
//! existing, see `common::state`); cargo runs test binaries one at a time.

mod common;

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::PgPool;
use tivio::session::{self, RootSession, SessionData, Tokens, root};
use tivio::{AppState, web};
use tokio::sync::{Mutex, MutexGuard};
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static LOCK: Mutex<()> = Mutex::const_new(());

const PASSWORD: &str = "richtig-und-lang";

struct Env {
    _guard: MutexGuard<'static, ()>,
    state: AppState,
    app: Router,
    pool: PgPool,
    code_file: PathBuf,
    gotrue: MockServer,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.code_file);
    }
}

/// A service without Root (setup mode, code written to `code_file`).
async fn env(test: &str) -> Option<Env> {
    env_with(test, true).await
}

/// Like [`env`]; `prepare: false` skips the startup check (as when the
/// database was not migrated yet at startup).
async fn env_with(test: &str, prepare: bool) -> Option<Env> {
    let db_url = common::db_url(test)?;
    let guard = LOCK.lock().await;
    let pool = common::pool(&db_url).await;
    sqlx::query("DELETE FROM tivio_private.root_sessions")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio_private.root_account")
        .execute(&pool)
        .await
        .unwrap();
    let gotrue = MockServer::start().await;
    let code_file = std::env::temp_dir().join(format!("tivio-setup-code-{}", uuid::Uuid::new_v4()));
    let mut config = common::config(&db_url, &gotrue.uri());
    config.setup_code_file = Some(code_file.clone());
    let state = AppState::new(config, pool.clone());
    if prepare {
        root::prepare_setup(&state.root, &state.db).await.unwrap();
    }
    let probe = Router::new().route(
        "/manage/root-probe",
        get(|root: RootSession| async move { format!("root {}", root.csrf.len()) }),
    );
    let app = tivio::app(state.clone(), web::routes().merge(probe));
    Some(Env {
        _guard: guard,
        state,
        app,
        pool,
        code_file,
        gotrue,
    })
}

/// Like [`env`], with Root `admin` / [`PASSWORD`].
async fn env_with_root(test: &str) -> Option<Env> {
    let env = env(test).await?;
    assert!(
        root::create(&env.pool, "admin", &root::hash_password(PASSWORD))
            .await
            .unwrap()
    );
    Some(env)
}

fn peer(ip: &str) -> SocketAddr {
    format!("{ip}:40000").parse().unwrap()
}

fn form(fields: &[(&str, &str)]) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in fields {
        form.append_pair(name, value);
    }
    form.finish()
}

fn post(uri: &str, ip: &str, cookie: Option<&str>, fields: &[(&str, &str)]) -> Request<Body> {
    let mut request =
        Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let mut request = request.body(Body::from(form(fields))).unwrap();
    request.extensions_mut().insert(ConnectInfo(peer(ip)));
    request
}

fn get_req(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut request = Request::get(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let mut request = request.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(peer("192.0.2.1")));
    request
}

fn setup_request(
    ip: &str,
    code: &str,
    username: &str,
    password: &str,
    confirm: &str,
) -> Request<Body> {
    post(
        session::SETUP_PATH,
        ip,
        None,
        &[
            ("code", code),
            ("username", username),
            ("password", password),
            ("password_confirm", confirm),
        ],
    )
}

fn login_request(ip: &str, login: &str, password: &str) -> Request<Body> {
    post(
        session::LOGIN_PATH,
        ip,
        None,
        &[("email", login), ("password", password)],
    )
}

async fn body_text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

/// `tivio_root=<token>` from a response that signs Root in.
fn root_cookie(response: &Response) -> String {
    set_cookies(response)
        .into_iter()
        .find(|c| c.starts_with("tivio_root=") && !c.contains("Max-Age=0"))
        .expect("root cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

fn clears(response: &Response, name: &str) -> bool {
    set_cookies(response)
        .iter()
        .any(|c| c.starts_with(&format!("{name}=;")) && c.contains("Max-Age=0"))
}

fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

fn read_code(env: &Env) -> String {
    std::fs::read_to_string(&env.code_file)
        .expect("code file")
        .trim()
        .to_owned()
}

async fn root_rows(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT username FROM tivio_private.root_account")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn session_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tivio_private.root_sessions")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A user session cookie and its CSRF token, like a GoTrue login leaves.
fn user_browser(user: uuid::Uuid) -> (String, String) {
    let data = SessionData::new(Tokens {
        access_token: common::access_token(user, 3600),
        refresh_token: "rt".to_owned(),
        expires_at: 0,
    });
    let cookie = session::session_cookie(&common::SECRET_KEY, &data);
    (
        cookie.split(';').next().unwrap().to_owned(),
        session::csrf_token(&common::SECRET_KEY, &data.session_id),
    )
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

#[tokio::test]
async fn setup_mode_sends_every_page_to_setup() {
    let Some(env) = env("setup_mode_sends_every_page_to_setup").await else {
        return;
    };
    for uri in [
        "/manage",
        "/manage/anmelden",
        "/manage/verwaltung",
        "/manage/einladung",
    ] {
        let response = env.app.clone().oneshot(get_req(uri, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(location(&response), session::SETUP_PATH, "{uri}");
    }
    let response = env
        .app
        .clone()
        .oneshot(post(
            session::LOGIN_PATH,
            "192.0.2.1",
            None,
            &[("email", "a@b.de")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), session::SETUP_PATH);
    // Health check and static assets still answer.
    let response = env
        .app
        .clone()
        .oneshot(get_req(session::HEALTH_PATH, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let css = format!("{}/app.css", web::STATIC_PREFIX);
    let response = env.app.clone().oneshot(get_req(&css, None)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = env
        .app
        .clone()
        .oneshot(get_req(session::SETUP_PATH, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    assert!(html.contains("Tivio einrichten."), "{html}");
    assert!(html.contains(r#"name="code""#), "{html}");
    assert!(html.contains(r#"value="root""#), "{html}");
    // No "Anmelden" pill: logging in needs Root first.
    assert!(!html.contains("nav-current"), "{html}");
    assert!(!html.contains(r#"href="/manage/anmelden""#), "{html}");
    assert!(
        !html.contains(&read_code(&env)),
        "the page never shows the code"
    );
}

#[tokio::test]
async fn setup_code_appears_with_the_first_request_if_startup_missed_it() {
    let Some(env) = env_with(
        "setup_code_appears_with_the_first_request_if_startup_missed_it",
        false,
    )
    .await
    else {
        return;
    };
    assert!(!env.code_file.exists(), "no startup check");
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/anmelden", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), session::SETUP_PATH);
    let code = read_code(&env);
    // Further requests keep the same code.
    for _ in 0..3 {
        env.app
            .clone()
            .oneshot(get_req(session::SETUP_PATH, None))
            .await
            .unwrap();
    }
    assert_eq!(read_code(&env), code);
    let response = env
        .app
        .clone()
        .oneshot(setup_request(
            "192.0.2.1",
            &code,
            "root",
            PASSWORD,
            PASSWORD,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::ROOT_HOME);
}

#[tokio::test]
async fn setup_with_wrong_and_right_code() {
    let Some(env) = env("setup_with_wrong_and_right_code").await else {
        return;
    };
    let code = read_code(&env);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&env.code_file)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    }
    assert_eq!(code.len(), 39, "{code}");

    let wrong = root::generate_code();
    let response = env
        .app
        .clone()
        .oneshot(setup_request(
            "192.0.2.1",
            &wrong,
            "root",
            PASSWORD,
            PASSWORD,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(set_cookies(&response).is_empty());
    let html = body_text(response).await;
    assert!(
        html.contains("Der Einrichtungscode stimmt nicht."),
        "{html}"
    );
    assert!(!html.contains(PASSWORD));
    assert!(root_rows(&env.pool).await.is_empty());

    // Spaces and lower case in the code do not matter.
    let typed = code.to_lowercase().replace('-', " ");
    let response = env
        .app
        .clone()
        .oneshot(setup_request(
            "192.0.2.1",
            &typed,
            " Root ",
            PASSWORD,
            PASSWORD,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::ROOT_HOME);
    assert!(clears(&response, "tivio_session"));
    let cookie = root_cookie(&response);
    let set = set_cookies(&response);
    let flags = set.iter().find(|c| c.starts_with(&cookie)).unwrap();
    assert!(
        flags.contains("HttpOnly; Secure; SameSite=Lax; Path=/manage"),
        "{flags}"
    );
    assert_eq!(root_rows(&env.pool).await, ["root"]);
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM tivio_private.root_account")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert!(hash.starts_with("$argon2id$"), "{hash}");
    assert!(!env.code_file.exists(), "code file removed after setup");
    assert!(
        !env.state.root.check_code(&code),
        "code invalid after setup"
    );

    // The setup page is gone; a second setup gets the message.
    let response = env
        .app
        .clone()
        .oneshot(get_req(session::SETUP_PATH, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = env
        .app
        .clone()
        .oneshot(setup_request(
            "192.0.2.1",
            &code,
            "zweiter",
            PASSWORD,
            PASSWORD,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(body_text(response).await.contains("bereits eingerichtet"));

    // Root is signed in: the login page sends it to the administration,
    // user pages do not exist for it.
    let response = env
        .app
        .clone()
        .oneshot(get_req(session::LOGIN_PATH, Some(&cookie)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::ROOT_HOME);
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage", Some(&cookie)))
        .await
        .unwrap();
    // `/manage` is the entry: Root goes to the administration.
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::ROOT_HOME);
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", Some(&cookie)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // A restart with Root removes a leftover code file (and a temporary copy
    // of it) and makes no new code.
    std::fs::write(&env.code_file, "alt\n").unwrap();
    let tmp = PathBuf::from(format!("{}.tmp", env.code_file.display()));
    std::fs::write(&tmp, "alt\n").unwrap();
    let mut config = common::config("postgres://unused", "http://127.0.0.1:9");
    config.setup_code_file = Some(env.code_file.clone());
    let restarted = AppState::new(config, env.pool.clone());
    root::prepare_setup(&restarted.root, &env.pool)
        .await
        .unwrap();
    assert!(!env.code_file.exists());
    assert!(!tmp.exists());
}

#[tokio::test]
async fn setup_checks_user_name_and_password() {
    let Some(env) = env("setup_checks_user_name_and_password").await else {
        return;
    };
    let code = read_code(&env);
    let long = "x".repeat(33);
    for (name, password, confirm, message) in [
        ("ro@t", PASSWORD, PASSWORD, "Der Benutzername muss"),
        ("ab", PASSWORD, PASSWORD, "Der Benutzername muss"),
        (long.as_str(), PASSWORD, PASSWORD, "Der Benutzername muss"),
        ("ro ot", PASSWORD, PASSWORD, "Der Benutzername muss"),
        (
            "root",
            "elf-zeichen",
            "elf-zeichen",
            "mindestens 12 Zeichen",
        ),
        (
            "root",
            PASSWORD,
            "richtig-und-lang!",
            "stimmen nicht überein",
        ),
    ] {
        let response = env
            .app
            .clone()
            .oneshot(setup_request("192.0.2.1", &code, name, password, confirm))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name}"
        );
        let html = body_text(response).await;
        assert!(html.contains(message), "{name}: {html}");
        assert!(!html.contains(&code));
    }
    // The database refuses an @ as well.
    assert!(
        root::create(&env.pool, "ro@t", &root::hash_password(PASSWORD))
            .await
            .is_err()
    );
    assert!(root_rows(&env.pool).await.is_empty());
    // Invalid forms do not count against the brake for wrong codes. A user
    // session of the browser ends with the setup, in GoTrue too.
    Mock::given(method("POST"))
        .and(path("/logout"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&env.gotrue)
        .await;
    let (user_cookie, _) = user_browser(uuid::Uuid::new_v4());
    let response = env
        .app
        .clone()
        .oneshot(post(
            session::SETUP_PATH,
            "192.0.2.1",
            Some(&user_cookie),
            &[
                ("code", &code),
                ("username", "root"),
                ("password", PASSWORD),
                ("password_confirm", PASSWORD),
            ],
        ))
        .await
        .unwrap();
    assert!(clears(&response, "tivio_session"));
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_setups_create_exactly_one_root() {
    let Some(env) = env("concurrent_setups_create_exactly_one_root").await else {
        return;
    };
    let code = read_code(&env);
    let tasks: Vec<_> = ["erster", "zweiter", "dritter"]
        .into_iter()
        .map(|name| {
            let app = env.app.clone();
            let request = setup_request("192.0.2.1", &code, name, PASSWORD, PASSWORD);
            tokio::spawn(async move { app.oneshot(request).await.unwrap() })
        })
        .collect();
    let mut won = 0;
    let mut lost = 0;
    for task in tasks {
        let response = task.await.unwrap();
        match response.status() {
            StatusCode::SEE_OTHER => {
                won += 1;
                root_cookie(&response);
            }
            StatusCode::CONFLICT => {
                lost += 1;
                assert!(
                    set_cookies(&response)
                        .iter()
                        .all(|c| !c.starts_with("tivio_root=") || c.contains("Max-Age=0"))
                );
                assert!(body_text(response).await.contains("bereits eingerichtet"));
            }
            other => panic!("unexpected {other}"),
        }
    }
    assert_eq!((won, lost), (1, 2));
    assert_eq!(root_rows(&env.pool).await.len(), 1);
    assert_eq!(
        session_count(&env.pool).await,
        1,
        "only the winner is signed in"
    );
}

#[tokio::test]
async fn wrong_setup_codes_are_braked() {
    let Some(env) = env("wrong_setup_codes_are_braked").await else {
        return;
    };
    let code = read_code(&env);
    let wrong = root::generate_code();
    let attempt = |ip: &str, code: &str| {
        env.app
            .clone()
            .oneshot(setup_request(ip, code, "root", PASSWORD, PASSWORD))
    };
    // Per client: 5 wrong codes, then even the right one waits.
    for _ in 0..5 {
        assert_eq!(
            attempt("192.0.2.1", &wrong).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let response = attempt("192.0.2.1", &code).await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(body_text(response).await.contains("Zu viele Versuche"));
    // No counter over all clients: many wrong codes from elsewhere do not
    // lock the operator out (160 bits need no global brake).
    for i in 0..60 {
        let ip = format!("198.51.100.{}", i / 4);
        assert_eq!(
            attempt(&ip, &wrong).await.unwrap().status(),
            StatusCode::FORBIDDEN,
            "{ip}"
        );
    }
    assert!(root_rows(&env.pool).await.is_empty());
    let response = attempt("203.0.113.7", &code).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(root_rows(&env.pool).await, ["root"]);
}

#[tokio::test]
async fn setup_logs_the_code_once_and_never_the_password() {
    if common::db_url("setup_logs_the_code_once_and_never_the_password").is_none() {
        return;
    }
    #[derive(Clone, Default)]
    struct Captured(Arc<StdMutex<Vec<u8>>>);
    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer({
            let captured = captured.clone();
            move || captured.clone()
        })
        .finish();
    let _log = tracing::subscriber::set_default(subscriber);
    // Other tests run in parallel threads without a subscriber. With only
    // one dispatcher registered, tracing caches a callsite's interest from
    // whichever thread reaches it first (theirs: never); a second, idle
    // dispatcher makes it ask every registered one.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    tracing::callsite::rebuild_interest_cache();
    let env = env("setup_logs_the_code_once_and_never_the_password")
        .await
        .unwrap();
    let code = read_code(&env);
    let response = env
        .app
        .clone()
        .oneshot(setup_request(
            "192.0.2.1",
            "FALSCH",
            "root",
            PASSWORD,
            PASSWORD,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = env
        .app
        .clone()
        .oneshot(setup_request(
            "192.0.2.1",
            &code,
            "root",
            PASSWORD,
            PASSWORD,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.1", "root", PASSWORD))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.1", "root", "falsch-aber-lang"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert_eq!(
        log.matches(&code).count(),
        1,
        "{code}
{log}"
    );
    let line = log.lines().find(|l| l.contains(&code)).unwrap();
    assert!(line.contains("TIVIO EINRICHTUNGSCODE"), "{line}");
    assert!(line.contains("WARN"), "{line}");
    assert!(!log.contains(PASSWORD), "{log}");
    assert!(!log.contains("falsch-aber-lang"), "{log}");
    assert!(log.contains("Root-Konto eingerichtet"), "{log}");
}

// ---------------------------------------------------------------------------
// Login, logout, sessions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn root_login_and_logout() {
    let Some(env) = env_with_root("root_login_and_logout").await else {
        return;
    };
    // Wrong password and unknown name: the same answer as a failed user login.
    let wrong_password = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.1", "admin", "falsch-aber-lang"))
        .await
        .unwrap();
    let unknown_name = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.2", "admim", PASSWORD))
        .await
        .unwrap();
    assert_eq!(wrong_password.status(), StatusCode::OK);
    assert_eq!(unknown_name.status(), StatusCode::OK);
    assert!(set_cookies(&wrong_password).is_empty());
    assert!(set_cookies(&unknown_name).is_empty());
    let a = body_text(wrong_password).await;
    let b = body_text(unknown_name).await;
    assert!(
        a.contains("E-Mail, Benutzername oder Passwort falsch."),
        "{a}"
    );
    assert_eq!(a.replace("admin", "NAME"), b.replace("admim", "NAME"));
    assert!(!a.contains("falsch-aber-lang"));

    // The right login (name case and spaces do not matter).
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.1", " Admin ", PASSWORD))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::ROOT_HOME);
    assert!(clears(&response, "tivio_session"));
    assert!(clears(&response, "tivio_profile"));
    let cookie = root_cookie(&response);
    assert_eq!(session_count(&env.pool).await, 1);
    let token = cookie.strip_prefix("tivio_root=").unwrap();
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM tivio_private.root_sessions")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(stored, root::token_hash(token), "only the hash is stored");
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", Some(&cookie)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Logout needs the session's CSRF token.
    let response = env
        .app
        .clone()
        .oneshot(post("/manage/abmelden", "192.0.2.1", Some(&cookie), &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let (_, user_csrf) = user_browser(uuid::Uuid::new_v4());
    let response = env
        .app
        .clone()
        .oneshot(post(
            "/manage/abmelden",
            "192.0.2.1",
            Some(&cookie),
            &[("csrf", &user_csrf)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let csrf = session::csrf_token(&common::SECRET_KEY, &root::csrf_basis(token));
    let response = env
        .app
        .clone()
        .oneshot(post(
            "/manage/abmelden",
            "192.0.2.1",
            Some(&cookie),
            &[("csrf", &csrf)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), session::LOGIN_PATH);
    assert!(clears(&response, "tivio_root"));
    assert_eq!(session_count(&env.pool).await, 0);

    // The old cookie is worthless now.
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", Some(&cookie)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), session::LOGIN_PATH);
    assert!(clears(&response, "tivio_root"));
}

#[tokio::test]
async fn root_login_is_braked() {
    let Some(env) = env_with_root("root_login_is_braked").await else {
        return;
    };
    for _ in 0..5 {
        let response = env
            .app
            .clone()
            .oneshot(login_request("192.0.2.1", "admin", "falsch-aber-lang"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.1", "admin", PASSWORD))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(set_cookies(&response).is_empty());
    assert_eq!(session_count(&env.pool).await, 0);
}

#[tokio::test]
async fn strangers_cannot_lock_root_out_and_a_reset_clears_the_brake() {
    let Some(env) =
        env_with_root("strangers_cannot_lock_root_out_and_a_reset_clears_the_brake").await
    else {
        return;
    };
    let login = |ip: String, password: &str| {
        env.app
            .clone()
            .oneshot(login_request(&ip, "admin", password))
    };
    // Many wrong passwords for the Root name from many clients (four each,
    // below the per-client limits): no counter over all clients blocks ...
    let failures = root::SOFT_BRAKE_AFTER + 4;
    for i in 0..failures {
        let response = login(format!("198.51.100.{}", i / 4), "falsch-aber-lang")
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{i}");
    }
    // ... but Root password checks are now queued (the soft brake):
    // concurrent attempts take one slot each.
    let spacing = root::SOFT_BRAKE_STEP * 5;
    assert_eq!(env.state.root.soft_brake.delay(), spacing);
    let started = std::time::Instant::now();
    let attempts: Vec<_> = (0..4)
        .map(|i| login(format!("203.0.113.{i}"), PASSWORD))
        .collect();
    for response in futures_util::future::join_all(attempts).await {
        assert_eq!(response.unwrap().status(), StatusCode::SEE_OTHER);
    }
    assert!(started.elapsed() >= spacing * 4, "{:?}", started.elapsed());

    // A client that is braked stays braked until the password is reset
    // (`tivio root-password`, another process: the database carries it).
    for _ in 0..5 {
        login("192.0.2.9".to_owned(), "falsch-aber-lang")
            .await
            .unwrap();
    }
    let response = login("192.0.2.9".to_owned(), PASSWORD).await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let new_password = root::generate_code();
    assert!(
        root::reset_password(&env.pool, &root::hash_password(&new_password))
            .await
            .unwrap()
    );
    let response = login("192.0.2.9".to_owned(), &new_password).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    root_cookie(&response);
    assert_eq!(
        env.state.root.soft_brake.delay(),
        std::time::Duration::ZERO,
        "the reset clears the soft brake too"
    );
}

#[tokio::test]
async fn root_logins_use_the_client_budget_of_the_login_brake() {
    let Some(env) = env_with_root("root_logins_use_the_client_budget_of_the_login_brake").await
    else {
        return;
    };
    // 46 failed user logins (wrong e-mails, below the per-pair limit) and
    // four failed Root logins exhaust the client's 50 attempts.
    for i in 0..46 {
        let attempt = env
            .state
            .login_limiter
            .try_begin("192.0.2.33".parse().unwrap(), &format!("u{i}@b.de"))
            .expect("allowed");
        drop(attempt);
    }
    for _ in 0..4 {
        let response = env
            .app
            .clone()
            .oneshot(login_request("192.0.2.33", "admin", "falsch-aber-lang"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.33", "admin", PASSWORD))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    // Another client is not affected; a success gives its attempt back.
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.34", "admin", PASSWORD))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn login_racing_a_reset_gets_no_session() {
    let Some(env) = env_with_root("login_racing_a_reset_gets_no_session").await else {
        return;
    };
    // The login checked the old password ...
    let marker = root::check_login(&env.pool, "admin", PASSWORD)
        .await
        .unwrap()
        .expect("right password");
    // ... then `tivio root-password` commits before the session is created.
    assert!(
        root::reset_password(&env.pool, &root::hash_password("ganz-neues-passwort"))
            .await
            .unwrap()
    );
    assert_eq!(
        root::create_session_if_unchanged(&env.pool, &marker)
            .await
            .unwrap(),
        None
    );
    assert_eq!(session_count(&env.pool).await, 0);
    // With the current marker it works; too long passwords are not hashed.
    let marker = root::password_marker(&env.pool).await.unwrap().unwrap();
    assert!(
        root::create_session_if_unchanged(&env.pool, &marker)
            .await
            .unwrap()
            .is_some()
    );
    let long = "x".repeat(root::PASSWORD_MAX + 1);
    assert_eq!(
        root::check_login(&env.pool, "admin", &long).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn root_sessions_expire() {
    let Some(env) = env_with_root("root_sessions_expire").await else {
        return;
    };
    for (column, value) in [
        ("expires_at", "now() - interval '1 second'"),
        ("last_seen_at", "now() - interval '2 hours 1 second'"),
    ] {
        let browser = common::root_browser(&env.pool).await;
        let response = env
            .app
            .clone()
            .oneshot(get_req("/manage/root-probe", Some(&browser.cookie)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{column}");
        sqlx::query(&format!(
            "UPDATE tivio_private.root_sessions SET {column} = {value} WHERE token_hash = $1"
        ))
        .bind(root::token_hash(&browser.token).as_slice())
        .execute(&env.pool)
        .await
        .unwrap();
        let response = env
            .app
            .clone()
            .oneshot(get_req("/manage/root-probe", Some(&browser.cookie)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{column}");
        assert_eq!(location(&response), session::LOGIN_PATH);
        assert!(clears(&response, "tivio_root"), "{column}");
    }
    // A request within the idle time keeps the session alive.
    let browser = common::root_browser(&env.pool).await;
    sqlx::query(
        "UPDATE tivio_private.root_sessions SET last_seen_at = now() - interval '1 hour 59 minutes'
          WHERE token_hash = $1",
    )
    .bind(root::token_hash(&browser.token).as_slice())
    .execute(&env.pool)
    .await
    .unwrap();
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", Some(&browser.cookie)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let idle: bool = sqlx::query_scalar(
        "SELECT last_seen_at > now() - interval '1 minute' FROM tivio_private.root_sessions
          WHERE token_hash = $1",
    )
    .bind(root::token_hash(&browser.token).as_slice())
    .fetch_one(&env.pool)
    .await
    .unwrap();
    assert!(idle, "the request renewed last_seen_at");
}

#[tokio::test]
async fn password_reset_ends_root_sessions() {
    let Some(env) = env("password_reset_ends_root_sessions").await else {
        return;
    };
    // Without Root the reset changes nothing.
    assert!(
        !root::reset_password(&env.pool, &root::hash_password(PASSWORD))
            .await
            .unwrap()
    );
    assert!(
        root::create(&env.pool, "admin", &root::hash_password(PASSWORD))
            .await
            .unwrap()
    );

    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.1", "admin", PASSWORD))
        .await
        .unwrap();
    let cookie = root_cookie(&response);
    let other = common::root_browser(&env.pool).await;
    for cookie in [cookie.as_str(), other.cookie.as_str()] {
        let response = env
            .app
            .clone()
            .oneshot(get_req("/manage/root-probe", Some(cookie)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    // `tivio root-password` while Root is signed in.
    let new_password = root::generate_code();
    assert!(
        root::reset_password(&env.pool, &root::hash_password(&new_password))
            .await
            .unwrap()
    );
    assert_eq!(session_count(&env.pool).await, 0);
    for cookie in [cookie.as_str(), other.cookie.as_str()] {
        let response = env
            .app
            .clone()
            .oneshot(get_req("/manage/root-probe", Some(cookie)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), session::LOGIN_PATH);
    }
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.2", "admin", PASSWORD))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "old password refused");
    let response = env
        .app
        .clone()
        .oneshot(login_request("192.0.2.2", "admin", &new_password))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn root_and_user_sessions_exclude_each_other() {
    let Some(env) = env_with_root("root_and_user_sessions_exclude_each_other").await else {
        return;
    };
    let Some(db_url) = common::db_url("root_and_user_sessions_exclude_each_other") else {
        return;
    };
    let (user, _) = common::create_user(&db_url).await;
    let (user_cookie, user_csrf) = user_browser(user);

    // The extractors: Root only for Root, user pages only for users.
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), session::LOGIN_PATH);
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", Some(&user_cookie)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let root_browser = common::root_browser(&env.pool).await;
    for uri in ["/manage/quellen", "/manage/geraete", "/manage/erweitert"] {
        let response = env
            .app
            .clone()
            .oneshot(get_req(uri, Some(&root_browser.cookie)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }

    // Both cookies at once: Root wins, the user cookie goes.
    let both = format!("{}; {}", user_cookie, root_browser.cookie);
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/quellen", Some(&both)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(clears(&response, "tivio_session"));
    // ... and only Root's CSRF token counts.
    let response = env
        .app
        .clone()
        .oneshot(post(
            "/manage/abmelden",
            "192.0.2.1",
            Some(&both),
            &[("csrf", &user_csrf)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // A user login in a Root browser ends the Root session.
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": common::access_token(user, 3600),
            "refresh_token": "rt",
            "expires_in": 3600,
            "expires_at": common::now() + 3600,
            "user": { "id": user },
        })))
        .mount(&env.gotrue)
        .await;
    let response = env
        .app
        .clone()
        .oneshot(post(
            session::LOGIN_PATH,
            "192.0.2.1",
            Some(&root_browser.cookie),
            &[("email", "anna@tivio.test"), ("password", "pw")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::OVERVIEW_PATH);
    assert!(clears(&response, "tivio_root"));
    assert!(
        set_cookies(&response)
            .iter()
            .any(|c| c.starts_with("tivio_session=") && !c.contains("Max-Age=0"))
    );
    let response = env
        .app
        .clone()
        .oneshot(get_req("/manage/root-probe", Some(&root_browser.cookie)))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::SEE_OTHER,
        "Root session ended"
    );

    // A Root login in a user browser removes the user cookie (and ends the
    // GoTrue session, best effort).
    Mock::given(method("POST"))
        .and(path("/logout"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&env.gotrue)
        .await;
    let response = env
        .app
        .clone()
        .oneshot(post(
            session::LOGIN_PATH,
            "192.0.2.1",
            Some(&user_cookie),
            &[("email", "admin"), ("password", PASSWORD)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), web::ROOT_HOME);
    assert!(clears(&response, "tivio_session"));
    root_cookie(&response);
}
