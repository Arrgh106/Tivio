//! Cookie session, silent refresh, CSRF protection and login rate limit.
//!
//! The session cookie holds the GoTrue tokens, sealed with `secret_key`
//! (AAD `session`). [`middleware`] opens it, checks CSRF on state-changing
//! requests, renews an expired access token through the refresh token and
//! stores the session in the request; [`CurrentUser`] then loads the actor.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use jsonwebtoken::errors::ErrorKind;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::db::{self, Actor, UserId};
use crate::gotrue::GoTrueError;
use crate::{AppState, crypto};

pub const COOKIE_NAME: &str = "tivio_session";
pub const LOGIN_PATH: &str = "/manage/anmelden";
const COOKIE_FLAGS: &str = "HttpOnly; Secure; SameSite=Lax; Path=/manage";
const COOKIE_AAD: &str = "session";
pub const CSRF_FIELD: &str = "csrf";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// POST targets reachable without a session (the login form itself).
const CSRF_EXEMPT: &[&str] = &[LOGIN_PATH];
/// Largest form body buffered to look for the CSRF field.
const MAX_FORM_BYTES: usize = 1024 * 1024;

/// GoTrue session tokens.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: i64,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `Set-Cookie` value carrying the sealed tokens.
pub fn session_cookie(key: &[u8; 32], tokens: &Tokens) -> String {
    let json = serde_json::to_vec(tokens).expect("tokens serialize");
    let value = URL_SAFE_NO_PAD.encode(crypto::seal(key, COOKIE_AAD, &json));
    format!("{COOKIE_NAME}={value}; {COOKIE_FLAGS}")
}

/// `Set-Cookie` value that removes the session cookie.
pub fn clear_cookie() -> String {
    format!("{COOKIE_NAME}=; Max-Age=0; {COOKIE_FLAGS}")
}

fn cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('='))
}

fn open_cookie(key: &[u8; 32], value: &str) -> Option<Tokens> {
    let sealed = URL_SAFE_NO_PAD.decode(value).ok()?;
    let json = crypto::open(key, COOKIE_AAD, &sealed).ok()?;
    serde_json::from_slice(&json).ok()
}

fn csrf_mac(key: &[u8; 32], tokens: &Tokens) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(tokens.refresh_token.as_bytes());
    mac
}

/// CSRF token for forms of this session: HMAC-SHA256 over the refresh token, hex.
pub fn csrf_token(key: &[u8; 32], tokens: &Tokens) -> String {
    hex::encode(csrf_mac(key, tokens).finalize().into_bytes())
}

/// Constant-time check of a presented CSRF token.
pub fn verify_csrf(key: &[u8; 32], tokens: &Tokens, presented: &str) -> bool {
    match hex::decode(presented) {
        Ok(bytes) => csrf_mac(key, tokens).verify_slice(&bytes).is_ok(),
        Err(_) => false,
    }
}

/// The authenticated session of a request, put there by [`middleware`].
#[derive(Clone)]
struct Session {
    user_id: UserId,
    tokens: Tokens,
}

enum Auth {
    Valid(Session),
    Refreshed(Session),
    /// The cookie is useless (forged, wrong key, refresh refused): remove it.
    Invalid,
    /// GoTrue unreachable: no session for this request, but keep the cookie.
    Unavailable,
}

#[derive(Deserialize)]
struct Claims {
    sub: UserId,
}

fn decode_access(secret: &str, token: &str) -> Result<UserId, ErrorKind> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&["authenticated"]);
    validation.set_required_spec_claims(&["exp", "sub", "aud"]);
    validation.leeway = 5;
    jsonwebtoken::decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map(|data| data.claims.sub)
    .map_err(|e| e.into_kind())
}

async fn authenticate(state: &AppState, tokens: Tokens) -> Auth {
    let secret = &state.config.jwt_secret;
    match decode_access(secret, &tokens.access_token) {
        Ok(user_id) => return Auth::Valid(Session { user_id, tokens }),
        Err(ErrorKind::ExpiredSignature) => {}
        Err(_) => return Auth::Invalid,
    }
    match state.gotrue.refresh(&tokens.refresh_token).await {
        Ok(renewed) => match decode_access(secret, &renewed.access_token) {
            Ok(user_id) => Auth::Refreshed(Session {
                user_id,
                tokens: renewed,
            }),
            Err(_) => {
                tracing::warn!("GoTrue lieferte ein ungültiges Access-Token");
                Auth::Invalid
            }
        },
        Err(GoTrueError::Rejected(_)) => Auth::Invalid,
        Err(e) => {
            tracing::warn!(error = %e, "Sitzung konnte nicht erneuert werden");
            Auth::Unavailable
        }
    }
}

fn is_manage_path(path: &str) -> bool {
    path == "/manage" || path.starts_with("/manage/")
}

fn forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Ungültiges oder fehlendes Formular-Token.",
    )
        .into_response()
}

/// Returns the request (body restored) if it carries a valid CSRF token.
async fn check_csrf(
    key: &[u8; 32],
    tokens: &Tokens,
    request: Request,
) -> Result<Request, StatusCode> {
    if let Some(presented) = request.headers().get(CSRF_HEADER) {
        let ok = presented
            .to_str()
            .is_ok_and(|p| verify_csrf(key, tokens, p));
        return if ok {
            Ok(request)
        } else {
            Err(StatusCode::FORBIDDEN)
        };
    }
    let is_form = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/x-www-form-urlencoded"));
    if !is_form {
        return Err(StatusCode::FORBIDDEN);
    }
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, MAX_FORM_BYTES)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let ok = form_urlencoded::parse(&bytes)
        .find(|(name, _)| name == CSRF_FIELD)
        .is_some_and(|(_, value)| verify_csrf(key, tokens, &value));
    if !ok {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

/// Session handling for everything under `/manage`; see the module docs.
pub async fn middleware(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if !is_manage_path(path) {
        return next.run(request).await;
    }
    let key = &state.config.secret_key;
    let cookie = cookie_value(request.headers()).map(|value| open_cookie(key, value));

    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    if !safe && !CSRF_EXEMPT.contains(&path) {
        let Some(Some(tokens)) = &cookie else {
            return forbidden();
        };
        request = match check_csrf(key, tokens, request).await {
            Ok(request) => request,
            Err(StatusCode::FORBIDDEN) => return forbidden(),
            Err(status) => return status.into_response(),
        };
    }

    let mut set_cookie = None;
    let auth = match cookie {
        None => Auth::Unavailable,
        Some(None) => Auth::Invalid,
        Some(Some(tokens)) => authenticate(&state, tokens).await,
    };
    match auth {
        Auth::Valid(session) => {
            request.extensions_mut().insert(session);
        }
        Auth::Refreshed(session) => {
            set_cookie = Some(session_cookie(key, &session.tokens));
            request.extensions_mut().insert(session);
        }
        Auth::Invalid => set_cookie = Some(clear_cookie()),
        Auth::Unavailable => {}
    }

    let mut response = next.run(request).await;
    if let Some(value) = set_cookie {
        let value = HeaderValue::from_str(&value).expect("cookie is ASCII");
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn to_login() -> Response {
    Redirect::to(LOGIN_PATH).into_response()
}

/// The signed-in, not banned account; otherwise a `303` to the login page.
pub struct CurrentUser(pub Actor);

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let Some(session) = parts.extensions.get::<Session>() else {
            return Err(to_login());
        };
        match db::load_actor(&state.db, session.user_id).await {
            Ok(Some(actor)) => Ok(CurrentUser(actor)),
            Ok(None) => Err(to_login()),
            Err(e) => {
                tracing::error!(error = %e, "Konto konnte nicht geladen werden");
                Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
            }
        }
    }
}

/// CSRF token to embed in forms (`csrf` field) or send as `X-CSRF-Token`.
pub struct CsrfToken(pub String);

impl FromRequestParts<AppState> for CsrfToken {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let Some(session) = parts.extensions.get::<Session>() else {
            return Err(to_login());
        };
        Ok(CsrfToken(csrf_token(
            &state.config.secret_key,
            &session.tokens,
        )))
    }
}

const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Above this many tracked (IP, e-mail) pairs, expired ones are swept.
const SWEEP_THRESHOLD: usize = 1024;

/// In-memory limit of failed logins: at most 5 per (IP, e-mail) in 5 minutes.
#[derive(Default)]
pub struct LoginLimiter {
    failures: Mutex<HashMap<(IpAddr, String), Vec<Instant>>>,
}

fn limiter_key(ip: IpAddr, email: &str) -> (IpAddr, String) {
    (ip, email.trim().to_lowercase())
}

fn recent(attempts: &[Instant], now: Instant) -> usize {
    attempts
        .iter()
        .filter(|t| now.saturating_duration_since(**t) < FAILURE_WINDOW)
        .count()
}

impl LoginLimiter {
    pub fn new() -> LoginLimiter {
        LoginLimiter::default()
    }

    /// Whether another login attempt is allowed.
    pub fn check(&self, ip: IpAddr, email: &str) -> bool {
        self.check_at(ip, email, Instant::now())
    }

    pub fn record_failure(&self, ip: IpAddr, email: &str) {
        self.record_failure_at(ip, email, Instant::now());
    }

    /// Forgets the failures after a successful login.
    pub fn clear(&self, ip: IpAddr, email: &str) {
        self.lock().remove(&limiter_key(ip, email));
    }

    pub fn check_at(&self, ip: IpAddr, email: &str, now: Instant) -> bool {
        self.lock()
            .get(&limiter_key(ip, email))
            .is_none_or(|a| recent(a, now) < MAX_FAILURES)
    }

    pub fn record_failure_at(&self, ip: IpAddr, email: &str, now: Instant) {
        let mut failures = self.lock();
        if failures.len() >= SWEEP_THRESHOLD {
            failures.retain(|_, attempts| recent(attempts, now) > 0);
        }
        let attempts = failures.entry(limiter_key(ip, email)).or_default();
        attempts.retain(|t| now.saturating_duration_since(*t) < FAILURE_WINDOW);
        attempts.push(now);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(IpAddr, String), Vec<Instant>>> {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
