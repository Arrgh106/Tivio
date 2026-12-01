//! Cookie session, silent refresh, CSRF protection, client IP and login rate limit.
//!
//! The session cookie holds a [`SessionData`] (GoTrue tokens, a random session
//! id and the login time), sealed with `secret_key` (AAD `session`).
//! [`middleware`] opens it, checks CSRF on state-changing requests, renews an
//! expired access token through the refresh token and stores the session in
//! the request; [`CurrentUser`] then loads the actor.
//!
//! Root (see [`root`]) has its own server-side session in the
//! [`root::COOKIE_NAME`] cookie. A live Root session wins over a user
//! session cookie in the same request (which is then removed): the request
//! carries [`RootSession`], every user extractor answers `404`. While no Root
//! exists, every page except the health check and the setup page redirects
//! to the setup page ([`SETUP_PATH`]).

mod limiter;
pub mod root;

use std::convert::Infallible;
use std::fmt;
use std::net::{IpAddr, SocketAddr};

use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, FromRequestParts, OptionalFromRequestParts, Request, State};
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

pub use self::limiter::{LoginAttempt, LoginLimiter};
use crate::db::{self, Actor, UserId};
use crate::gotrue::GoTrueError;
use crate::{AppState, crypto};

pub const COOKIE_NAME: &str = "tivio_session";
pub const LOGIN_PATH: &str = "/manage/anmelden";
/// The public invitation page (set a password from a recovery link).
pub const INVITE_PATH: &str = "/manage/einladung";
/// The setup page (create Root with the setup code); the only page while no
/// Root exists.
pub const SETUP_PATH: &str = "/manage/einrichtung";
/// The health check; answers in setup mode too.
pub const HEALTH_PATH: &str = "/manage/healthz";
pub const COOKIE_FLAGS: &str = "HttpOnly; Secure; SameSite=Lax; Path=/manage";
const COOKIE_AAD: &str = "session";
/// A session ends 14 days after login, refreshes do not extend it.
pub const SESSION_MAX_AGE_SECS: i64 = 14 * 24 * 60 * 60;
pub const CSRF_FIELD: &str = "csrf";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// POST targets reachable without a session (login, invitation and setup
/// forms); their handlers check the request's origin instead (`web::origin`).
const CSRF_EXEMPT: &[&str] = &[LOGIN_PATH, INVITE_PATH, SETUP_PATH];
/// Largest form body buffered to look for the CSRF field.
const MAX_FORM_BYTES: usize = 1024 * 1024;
/// Largest `multipart/form-data` body (file uploads): room for a 1 MB file,
/// so the page can answer a too-large file with its own message.
pub const MAX_UPLOAD_BYTES: usize = 2 * 1024 * 1024;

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

/// Content of the session cookie.
#[derive(Clone, Serialize, Deserialize)]
pub struct SessionData {
    pub tokens: Tokens,
    /// Random 128-bit id (hex), fixed for the whole session; basis of the CSRF token.
    pub session_id: String,
    /// Unix seconds of the login; kept across refreshes.
    pub issued_at: i64,
}

impl SessionData {
    /// A new session right after login.
    pub fn new(tokens: Tokens) -> SessionData {
        SessionData {
            tokens,
            session_id: hex::encode(rand::random::<[u8; 16]>()),
            issued_at: unix_now(),
        }
    }

    fn expired(&self, now: i64) -> bool {
        now - self.issued_at >= SESSION_MAX_AGE_SECS
    }
}

impl fmt::Debug for SessionData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionData")
            .field("issued_at", &self.issued_at)
            .finish_non_exhaustive()
    }
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `Set-Cookie` value carrying the sealed session; expires with the session.
pub fn session_cookie(key: &[u8; 32], session: &SessionData) -> String {
    let json = serde_json::to_vec(session).expect("session serializes");
    let value = URL_SAFE_NO_PAD.encode(crypto::seal(key, COOKIE_AAD, &json));
    let max_age =
        (SESSION_MAX_AGE_SECS - (unix_now() - session.issued_at)).clamp(0, SESSION_MAX_AGE_SECS);
    format!("{COOKIE_NAME}={value}; Max-Age={max_age}; {COOKIE_FLAGS}")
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

fn open_cookie(key: &[u8; 32], value: &str) -> Option<SessionData> {
    let sealed = URL_SAFE_NO_PAD.decode(value).ok()?;
    let json = crypto::open(key, COOKIE_AAD, &sealed).ok()?;
    serde_json::from_slice(&json).ok()
}

fn csrf_mac(key: &[u8; 32], session_id: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(session_id.as_bytes());
    mac
}

/// CSRF token of a session: HMAC-SHA256 over the session id, hex.
pub fn csrf_token(key: &[u8; 32], session_id: &str) -> String {
    hex::encode(csrf_mac(key, session_id).finalize().into_bytes())
}

/// Constant-time check of a presented CSRF token.
pub fn verify_csrf(key: &[u8; 32], session_id: &str, presented: &str) -> bool {
    match hex::decode(presented) {
        Ok(bytes) => csrf_mac(key, session_id).verify_slice(&bytes).is_ok(),
        Err(_) => false,
    }
}

/// The client address behind `hops` reverse proxies.
///
/// Each proxy appends the address it received the request from to
/// `X-Forwarded-For`, so the client is the entry at position `hops - 1`
/// counted from the right; anything further left may be forged by the client.
/// The header is only believed when the peer is on the internal network
/// (loopback, private or link-local: where Caddy runs). Without proxies, from
/// any other peer, or when that entry is missing or malformed: the peer.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr, hops: u8) -> IpAddr {
    device_ip(headers, peer, hops).unwrap_or_else(|| peer.ip().to_canonical())
}

/// The device address of a request, strictly: like [`client_ip`], but `None`
/// when the peer is internal, `hops > 0` and the entry at position
/// `hops - 1` from the right of `X-Forwarded-For` is missing or malformed
/// (the request did not come through the expected proxies, e.g. straight to
/// the LAN port). Used where the address decides something in the client's
/// favour (home network): there the internal peer must never stand in for
/// the client.
pub fn device_ip(headers: &HeaderMap, peer: SocketAddr, hops: u8) -> Option<IpAddr> {
    let peer = peer.ip().to_canonical();
    if !is_internal(peer) {
        return Some(peer);
    }
    let Some(from_right) = usize::from(hops).checked_sub(1) else {
        return Some(peer);
    };
    let entries: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .collect();
    entries
        .iter()
        .rev()
        .nth(from_right)
        .and_then(|entry| entry.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
}

fn is_internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// The client address of a request, see [`client_ip`]. Needs the server to
/// run with `into_make_service_with_connect_info::<SocketAddr>()`.
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, StatusCode> {
        let Some(ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() else {
            tracing::error!("Verbindungsdaten fehlen (ConnectInfo nicht eingerichtet)");
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        };
        Ok(ClientIp(client_ip(
            &parts.headers,
            *peer,
            state.config.proxy_hops,
        )))
    }
}

/// The authenticated session of a request, put there by [`middleware`].
#[derive(Clone)]
struct Session {
    user_id: UserId,
    data: SessionData,
}

/// Marks a request whose session could not be checked because GoTrue is down.
#[derive(Clone)]
struct SessionUnavailable;

/// The live Root session of a request, put there by [`middleware`].
#[derive(Clone)]
struct RootAuth {
    token: String,
}

enum Auth {
    Valid(Session),
    Refreshed(Session),
    /// The cookie is useless (forged, too old, refresh refused): remove it.
    Invalid,
    /// GoTrue unreachable, timed out, overloaded or failing: keep the cookie, answer 503.
    Unavailable,
}

#[derive(Deserialize)]
struct Claims {
    sub: UserId,
    exp: i64,
}

/// An access token that expires within this many seconds is renewed before
/// the request runs, so calls made with it (gateway) do not hit its expiry.
pub const REFRESH_MARGIN_SECS: i64 = 60;

/// Subject and expiry (Unix seconds) of a valid access token.
fn decode_access(secret: &str, token: &str) -> Result<(UserId, i64), ErrorKind> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&["authenticated"]);
    validation.set_required_spec_claims(&["exp", "sub", "aud"]);
    validation.leeway = 5;
    jsonwebtoken::decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map(|data| (data.claims.sub, data.claims.exp))
    .map_err(|e| e.into_kind())
}

#[derive(Deserialize)]
struct SessionClaim {
    #[serde(default)]
    session_id: Option<String>,
}

/// The GoTrue session (`session_id` claim) of a valid access token: the row
/// in `auth.sessions` that `list_my_sessions` marks as `is_current`. `None`
/// for invalid tokens or tokens without the claim.
pub fn access_session_id(secret: &str, token: &str) -> Option<uuid::Uuid> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&["authenticated"]);
    validation.set_required_spec_claims(&["exp", "sub", "aud"]);
    validation.leeway = 5;
    let data = jsonwebtoken::decode::<SessionClaim>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .ok()?;
    uuid::Uuid::parse_str(data.claims.session_id?.trim()).ok()
}

/// Why a session could not be renewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshError {
    /// GoTrue refused the refresh token (or answered nonsense): the session
    /// is over.
    Rejected,
    /// GoTrue is unreachable, timed out or failing: try again later.
    Unavailable,
}

/// Renews the session's tokens through GoTrue; the session id and login
/// time stay. Used by the middleware and by handlers whose upstream call
/// was refused with the current access token (see `web::sync`).
pub async fn refresh_session(
    state: &AppState,
    data: &SessionData,
) -> Result<SessionData, RefreshError> {
    match state.gotrue.refresh(&data.tokens.refresh_token).await {
        Ok(renewed) => match decode_access(&state.config.jwt_secret, &renewed.access_token) {
            Ok(_) => Ok(SessionData {
                tokens: renewed,
                ..data.clone()
            }),
            Err(_) => {
                tracing::warn!("GoTrue lieferte ein ungültiges Access-Token");
                Err(RefreshError::Rejected)
            }
        },
        Err(e @ (GoTrueError::Rejected(_) | GoTrueError::Decode)) => {
            tracing::info!(error = %e, "Sitzung von GoTrue nicht erneuert, Abmeldung");
            Err(RefreshError::Rejected)
        }
        Err(e) => {
            tracing::warn!(error = %e, "Sitzung konnte nicht erneuert werden");
            Err(RefreshError::Unavailable)
        }
    }
}

async fn authenticate(state: &AppState, data: SessionData) -> Auth {
    let now = unix_now();
    if data.expired(now) {
        return Auth::Invalid;
    }
    let secret = &state.config.jwt_secret;
    // Still valid, but about to expire: renew now; if GoTrue is merely
    // unreachable, the current token still works for this request.
    let fallback = match decode_access(secret, &data.tokens.access_token) {
        Ok((user_id, exp)) if exp - now > REFRESH_MARGIN_SECS => {
            return Auth::Valid(Session { user_id, data });
        }
        Ok((user_id, _)) => Some(user_id),
        Err(ErrorKind::ExpiredSignature) => None,
        Err(_) => return Auth::Invalid,
    };
    match refresh_session(state, &data).await {
        Ok(renewed) => match decode_access(secret, &renewed.tokens.access_token) {
            Ok((user_id, _)) => Auth::Refreshed(Session {
                user_id,
                data: renewed,
            }),
            Err(_) => Auth::Invalid,
        },
        Err(RefreshError::Rejected) => Auth::Invalid,
        Err(RefreshError::Unavailable) => match fallback {
            Some(user_id) => Auth::Valid(Session { user_id, data }),
            None => Auth::Unavailable,
        },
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
    session_id: &str,
    request: Request,
) -> Result<Request, StatusCode> {
    if let Some(presented) = request.headers().get(CSRF_HEADER) {
        let ok = presented
            .to_str()
            .is_ok_and(|p| verify_csrf(key, session_id, p));
        return if ok {
            Ok(request)
        } else {
            Err(StatusCode::FORBIDDEN)
        };
    }
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if content_type.starts_with("multipart/form-data") {
        return check_multipart_csrf(key, session_id, request, content_type).await;
    }
    if !content_type.starts_with("application/x-www-form-urlencoded") {
        return Err(StatusCode::FORBIDDEN);
    }
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, MAX_FORM_BYTES)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let ok = form_urlencoded::parse(&bytes)
        .find(|(name, _)| name == CSRF_FIELD)
        .is_some_and(|(_, value)| verify_csrf(key, session_id, &value));
    if !ok {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

/// The CSRF field of a `multipart/form-data` body (file uploads, which a
/// plain form without script cannot send with a header).
async fn check_multipart_csrf(
    key: &[u8; 32],
    session_id: &str,
    request: Request,
    content_type: String,
) -> Result<Request, StatusCode> {
    use axum::extract::{FromRequest, Multipart};

    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, MAX_UPLOAD_BYTES)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let copy = Request::builder()
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(bytes.clone()))
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let mut multipart = Multipart::from_request(copy, &())
        .await
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let mut ok = false;
    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some(CSRF_FIELD) {
            ok = field
                .text()
                .await
                .is_ok_and(|value| verify_csrf(key, session_id, &value));
            break;
        }
    }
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
    let path = request.uri().path().to_owned();
    if !is_manage_path(&path) {
        return next.run(request).await;
    }
    // Setup mode: nothing but the setup page until Root exists. A database
    // error does not lock the service: the pages report it themselves.
    if path != HEALTH_PATH && path != SETUP_PATH {
        match state.root.is_set_up(&state.db).await {
            Ok(true) => {}
            Ok(false) => return Redirect::to(SETUP_PATH).into_response(),
            Err(e) => tracing::warn!(error = %e, "Root-Konto konnte nicht geprüft werden"),
        }
    }
    let key = &state.config.secret_key;
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    let csrf_checked = !safe && !CSRF_EXEMPT.contains(&path.as_str());
    let mut set_cookies = Vec::new();

    if let Some(token) = root::cookie_value(request.headers()).map(str::to_owned) {
        match root::touch_session(&state.db, &token).await {
            Ok(true) => {
                if csrf_checked {
                    request = match check_csrf(key, &root::csrf_basis(&token), request).await {
                        Ok(request) => request,
                        Err(StatusCode::FORBIDDEN) => return forbidden(),
                        Err(status) => return status.into_response(),
                    };
                }
                // Root and user sessions exclude each other in one browser.
                // Only the cookie goes here (both cookies at once means a
                // crafted request); logins and the setup end the GoTrue
                // session of a replaced user session as well.
                if cookie_value(request.headers()).is_some() {
                    set_cookies.push(clear_cookie());
                }
                request.extensions_mut().insert(RootAuth { token });
                let response = next.run(request).await;
                return with_cookies(response, set_cookies);
            }
            Ok(false) => set_cookies.push(root::clear_cookie()),
            Err(e) => {
                tracing::error!(error = %e, "Root-Sitzung konnte nicht geprüft werden");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
    }

    let cookie = cookie_value(request.headers()).map(|value| open_cookie(key, value));
    if csrf_checked {
        let Some(Some(data)) = &cookie else {
            return forbidden();
        };
        request = match check_csrf(key, &data.session_id, request).await {
            Ok(request) => request,
            Err(StatusCode::FORBIDDEN) => return forbidden(),
            Err(status) => return status.into_response(),
        };
    }

    match cookie {
        None => {}
        Some(None) => set_cookies.push(clear_cookie()),
        Some(Some(data)) => match authenticate(&state, data).await {
            Auth::Valid(session) => {
                request.extensions_mut().insert(session);
            }
            Auth::Refreshed(session) => {
                set_cookies.push(session_cookie(key, &session.data));
                request.extensions_mut().insert(session);
            }
            Auth::Invalid => set_cookies.push(clear_cookie()),
            Auth::Unavailable => {
                request.extensions_mut().insert(SessionUnavailable);
            }
        },
    }

    let response = next.run(request).await;
    with_cookies(response, set_cookies)
}

/// Appends the middleware's cookies. A handler that sets a cookie itself
/// (login, logout) has the last word on it; appending the refreshed cookie
/// after it would undo a logout.
fn with_cookies(mut response: Response, cookies: Vec<String>) -> Response {
    for value in cookies {
        let name = value.split('=').next().unwrap_or_default();
        let prefix = format!("{name}=");
        let handler_set = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|v| v.as_bytes().starts_with(prefix.as_bytes()));
        if !handler_set {
            let value = HeaderValue::from_str(&value).expect("cookie is ASCII");
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// Answer of the user extractors to a Root session: user pages do not exist
/// for Root.
fn root_not_user() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn is_root(parts: &Parts) -> bool {
    parts.extensions.get::<RootAuth>().is_some()
}

/// Rejection when the request has no usable session: `303` to the login page,
/// or `503` when the session could not be checked because GoTrue is down.
fn no_session(parts: &Parts) -> Response {
    if parts.extensions.get::<SessionUnavailable>().is_some() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Die Anmeldung ist gerade nicht erreichbar. Bitte später erneut versuchen.",
        )
            .into_response();
    }
    Redirect::to(LOGIN_PATH).into_response()
}

/// Loads the signed-in, not banned account of the request: `Ok(None)` without
/// a usable session or when the account is gone or banned.
async fn load_account(
    parts: &Parts,
    state: &AppState,
) -> Result<Option<(Actor, String)>, StatusCode> {
    let Some(session) = parts.extensions.get::<Session>() else {
        return Ok(None);
    };
    db::load_account(&state.db, session.user_id)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "Konto konnte nicht geladen werden");
            StatusCode::INTERNAL_SERVER_ERROR
        })
}

/// The signed-in, not banned account; otherwise a `303` to the login page
/// (`404` for a Root session).
pub struct CurrentUser(pub Actor);

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let CurrentAccount { actor, .. } = CurrentAccount::from_request_parts(parts, state).await?;
        Ok(CurrentUser(actor))
    }
}

/// `Option<CurrentUser>`: `None` instead of the redirect (e.g. for the login
/// page), also for a Root session (Root is no user account).
impl OptionalFromRequestParts<AppState> for CurrentUser {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, Self::Rejection> {
        if is_root(parts) {
            return Ok(None);
        }
        Ok(load_account(parts, state)
            .await
            .map_err(IntoResponse::into_response)?
            .map(|(actor, _)| CurrentUser(actor)))
    }
}

/// Like [`CurrentUser`], with the account's id and e-mail address from
/// `auth.users`. A GoTrue session always belongs to a user account, so
/// `actor` is `Actor::User(user_id)`. A Root session gets `404`.
pub struct CurrentAccount {
    pub actor: Actor,
    pub user_id: crate::db::UserId,
    pub email: String,
}

impl FromRequestParts<AppState> for CurrentAccount {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if is_root(parts) {
            return Err(root_not_user());
        }
        if parts.extensions.get::<Session>().is_none() {
            return Err(no_session(parts));
        }
        match load_account(parts, state)
            .await
            .map_err(IntoResponse::into_response)?
        {
            Some((actor, email)) => match actor.user_id() {
                Some(user_id) => Ok(CurrentAccount {
                    actor,
                    user_id,
                    email,
                }),
                None => Err(Redirect::to(LOGIN_PATH).into_response()),
            },
            None => Err(Redirect::to(LOGIN_PATH).into_response()),
        }
    }
}

/// CSRF token to embed in forms (`csrf` field) or send as `X-CSRF-Token`;
/// of the Root session or the user session, whichever the request has.
pub struct CsrfToken(pub String);

impl FromRequestParts<AppState> for CsrfToken {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(root) = parts.extensions.get::<RootAuth>() {
            return Ok(CsrfToken(csrf_token(
                &state.config.secret_key,
                &root::csrf_basis(&root.token),
            )));
        }
        let Some(session) = parts.extensions.get::<Session>() else {
            return Err(no_session(parts));
        };
        Ok(CsrfToken(csrf_token(
            &state.config.secret_key,
            &session.data.session_id,
        )))
    }
}

/// The GoTrue tokens of the request's session, if it has a valid one (for
/// logout). Never rejects.
pub struct SessionTokens(pub Option<Tokens>);

impl<S: Send + Sync> FromRequestParts<S> for SessionTokens {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        Ok(SessionTokens(
            parts
                .extensions
                .get::<Session>()
                .map(|session| session.data.tokens.clone()),
        ))
    }
}

/// The user and session of a request the [`middleware`] authenticated
/// (`None` without a usable session), for code outside the extractors such
/// as [`crate::web::nav_count`]. Never log the tokens.
pub fn session_of(extensions: &axum::http::Extensions) -> Option<(UserId, &SessionData)> {
    extensions
        .get::<Session>()
        .map(|session| (session.user_id, &session.data))
}

/// Whether the request carries a live Root session (for code outside the
/// extractors such as [`crate::web::nav_count`]).
pub fn is_root_request(extensions: &axum::http::Extensions) -> bool {
    extensions.get::<RootAuth>().is_some()
}

/// The session of the request (GoTrue tokens, session id, login time), for
/// calls to the Supabase interfaces on the user's behalf (see
/// [`crate::sync_api`]). The middleware has already renewed a token that was
/// expired or about to expire. Rejects like [`CurrentAccount`] without a
/// usable session or with a Root session. Never log the tokens.
pub struct UserSession(pub SessionData);

impl FromRequestParts<AppState> for UserSession {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, Self::Rejection> {
        if is_root(parts) {
            return Err(root_not_user());
        }
        match parts.extensions.get::<Session>() {
            Some(session) => Ok(UserSession(session.data.clone())),
            None => Err(no_session(parts)),
        }
    }
}

/// `Option<UserSession>`: `None` without a user session or with a Root
/// session; never rejects.
impl OptionalFromRequestParts<AppState> for UserSession {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _: &AppState,
    ) -> Result<Option<Self>, Infallible> {
        if is_root(parts) {
            return Ok(None);
        }
        Ok(parts
            .extensions
            .get::<Session>()
            .map(|session| UserSession(session.data.clone())))
    }
}

/// The signed-in Root (for the administration pages). Without any session:
/// `303` to the login page; with a user session: `404` (administration does
/// not exist for user accounts).
///
/// Tests get a Root session with [`root::create_session`]: send
/// `tivio_root=<token>` as cookie and
/// `csrf_token(key, &root::csrf_basis(&token))` as CSRF token (see
/// `root_browser` in `tests/common`).
pub struct RootSession {
    token: String,
    /// CSRF token of the session, for forms and htmx requests.
    pub csrf: String,
}

impl RootSession {
    fn of(state: &AppState, root: &RootAuth) -> RootSession {
        RootSession {
            csrf: csrf_token(&state.config.secret_key, &root::csrf_basis(&root.token)),
            token: root.token.clone(),
        }
    }

    /// Root acts as [`Actor::Root`].
    pub fn actor(&self) -> Actor {
        Actor::Root
    }

    /// Ends this session (logout).
    pub async fn end(&self, pool: &sqlx::PgPool) -> sqlx::Result<()> {
        root::delete_session(pool, &self.token).await
    }
}

impl FromRequestParts<AppState> for RootSession {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        match parts.extensions.get::<RootAuth>() {
            Some(root) => Ok(RootSession::of(state, root)),
            None if parts.extensions.get::<Session>().is_some() => {
                Err(StatusCode::NOT_FOUND.into_response())
            }
            None => Err(no_session(parts)),
        }
    }
}

/// `Option<RootSession>`: `None` without a Root session; never rejects.
impl OptionalFromRequestParts<AppState> for RootSession {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, Infallible> {
        Ok(parts
            .extensions
            .get::<RootAuth>()
            .map(|root| RootSession::of(state, root)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forwarded(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", value.parse().unwrap());
        headers
    }

    fn sock(addr: &str) -> SocketAddr {
        SocketAddr::new(addr.parse().unwrap(), 5000)
    }

    fn ip(addr: &str) -> Option<IpAddr> {
        Some(addr.parse().unwrap())
    }

    #[test]
    fn forged_leading_forwarded_for_is_ignored() {
        // NPM -> AIO Caddy -> tivio: the client forged 192.168.1.5 in front.
        let headers = forwarded("192.168.1.5, 84.1.2.3, 172.17.0.1");
        assert_eq!(device_ip(&headers, sock("172.17.0.5"), 2), ip("84.1.2.3"));
    }

    #[test]
    fn missing_forwarded_entry_is_not_home() {
        // Only Caddy's entry: the request bypassed the outer proxy.
        let headers = forwarded("172.17.0.1");
        assert_eq!(device_ip(&headers, sock("172.17.0.5"), 2), None);
        assert_eq!(device_ip(&HeaderMap::new(), sock("172.17.0.5"), 2), None);
        // A malformed entry at the client's position is no address either.
        let headers = forwarded("unsinn, 172.17.0.1");
        assert_eq!(device_ip(&headers, sock("172.17.0.5"), 2), None);
        // A public peer is the device itself, whatever it claims.
        let headers = forwarded("192.168.1.5, 172.17.0.1");
        assert_eq!(device_ip(&headers, sock("8.8.8.8"), 2), ip("8.8.8.8"));
        // Without proxies the peer is the device.
        assert_eq!(
            device_ip(&HeaderMap::new(), sock("192.168.1.20"), 0),
            ip("192.168.1.20")
        );
        // client_ip keeps falling back to the peer.
        assert_eq!(
            client_ip(&HeaderMap::new(), sock("172.17.0.5"), 2),
            "172.17.0.5".parse::<IpAddr>().unwrap()
        );
    }
}
