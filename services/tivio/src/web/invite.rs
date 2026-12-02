//! `/manage/einladung`: set a password from an invitation or reset link and
//! sign in.
//!
//! The link carries a GoTrue recovery `hashed_token` in `?token=`. The first
//! GET moves it into a short-lived sealed cookie (path `/manage/einladung`
//! only) and redirects to the bare path, so the token leaves the address bar
//! and history and never appears in the page or in a form. The form's POST
//! reads it from that cookie. The token is never logged.
//!
//! Public (no session), so the POST is exempt from the session's CSRF check
//! and checks the request's origin instead (R27). Failed attempts are
//! rate-limited with the login limiter per client and per token (R36).

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{OVERVIEW_PATH, layout, origin};
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session::{self, ClientIp, INVITE_PATH, SessionData, unix_now};
use crate::{AppState, crypto};

const PASSWORD_MIN_CHARS: usize = 10;
/// GoTrue hashes with bcrypt, which only uses the first 72 bytes.
const PASSWORD_MAX_BYTES: usize = 72;
const TOKEN_MAX_LEN: usize = 256;

pub const COOKIE_NAME: &str = "tivio_invite";
const COOKIE_AAD: &str = "invite";
/// How long the token cookie lives (GoTrue's own expiry still applies).
pub const COOKIE_MAX_AGE_SECS: i64 = 15 * 60;

/// Content of the sealed cookie.
#[derive(Serialize, Deserialize)]
struct InviteCookie {
    token: String,
    /// Unix seconds after which the cookie is ignored.
    expires_at: i64,
}

/// `SameSite=Lax`, not `Strict`: links are mostly clicked in a mail or chat
/// web app, i.e. cross-site, and browsers withhold `Strict` cookies on the
/// same-site redirect of such a navigation, so the form would never see the
/// token. `Lax` is still never sent with cross-site POSTs (and the POST also
/// checks the origin).
fn cookie_flags(max_age: i64) -> String {
    format!("Max-Age={max_age}; HttpOnly; Secure; SameSite=Lax; Path={INVITE_PATH}")
}

/// `Set-Cookie` value carrying `token`, sealed with the secret key.
fn token_cookie(key: &[u8; 32], token: &str, now: i64) -> String {
    let content = InviteCookie {
        token: token.to_owned(),
        expires_at: now + COOKIE_MAX_AGE_SECS,
    };
    let json = serde_json::to_vec(&content).expect("cookie serializes");
    let value = URL_SAFE_NO_PAD.encode(crypto::seal(key, COOKIE_AAD, &json));
    format!(
        "{COOKIE_NAME}={value}; {}",
        cookie_flags(COOKIE_MAX_AGE_SECS)
    )
}

fn clear_cookie() -> String {
    format!("{COOKIE_NAME}=; {}", cookie_flags(0))
}

fn append_cookie(response: &mut Response, cookie: &str) {
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(cookie).expect("cookie is ASCII"),
    );
}

/// The token from the request's invitation cookie, if it is ours, unexpired
/// and plausible.
fn cookie_token(key: &[u8; 32], headers: &HeaderMap, now: i64) -> Option<String> {
    let value = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('='))?;
    let sealed = URL_SAFE_NO_PAD.decode(value).ok()?;
    let json = crypto::open(key, COOKIE_AAD, &sealed).ok()?;
    let content: InviteCookie = serde_json::from_slice(&json).ok()?;
    if content.expires_at <= now {
        return None;
    }
    plausible(Some(&content.token)).map(str::to_owned)
}

/// The token if it has a plausible shape (GoTrue decides whether it is valid).
fn plausible(token: Option<&str>) -> Option<&str> {
    token.map(str::trim).filter(|t| {
        !t.is_empty() && t.len() <= TOKEN_MAX_LEN && t.bytes().all(|b| b.is_ascii_graphic())
    })
}

/// Limiter key of a token (R36): a short hash, never the token itself, so
/// guesses on one token cannot block the others.
fn limiter_key(token: &str) -> String {
    let digest = hex::encode(Sha256::digest(token.as_bytes()));
    format!("invite:{}", &digest[..16])
}

#[derive(Template)]
#[template(path = "invite.html")]
struct InviteTemplate<'a> {
    t: &'static Texts,
    /// Whether the form is shown (otherwise only the message).
    form: bool,
    error: Option<&'a str>,
}

fn invite_page(lang: Lang, status: StatusCode, form: bool, error: Option<&str>) -> Response {
    let t = lang.texts();
    let body = layout::render(&InviteTemplate { t, form, error });
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        layout::page(lang, t.invite_title, None, body),
    )
        .into_response()
}

/// The friendly "link invalid or expired" page; drops the cookie.
fn invalid_link(lang: Lang) -> Response {
    let mut response = invite_page(
        lang,
        StatusCode::BAD_REQUEST,
        false,
        Some(lang.texts().invite_invalid),
    );
    append_cookie(&mut response, &clear_cookie());
    response
}

#[derive(Deserialize)]
pub struct TokenQuery {
    token: Option<String>,
}

/// With `?token=`: moves the token into the cookie and redirects to the bare
/// path. Without: the form, if a usable cookie is there.
pub async fn form(
    State(state): State<AppState>,
    lang: Lang,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    let key = &state.config.secret_key;
    if query.token.is_some() {
        let Some(token) = plausible(query.token.as_deref()) else {
            return invalid_link(lang);
        };
        let mut response = Redirect::to(INVITE_PATH).into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        append_cookie(&mut response, &token_cookie(key, token, unix_now()));
        return response;
    }
    match cookie_token(key, &headers, unix_now()) {
        Some(_) => invite_page(lang, StatusCode::OK, true, None),
        None => invalid_link(lang),
    }
}

#[derive(Deserialize)]
pub struct InviteForm {
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_confirm: String,
}

pub(super) fn check_password(
    t: &'static Texts,
    password: &str,
    confirm: &str,
) -> Result<(), &'static str> {
    if password.chars().count() < PASSWORD_MIN_CHARS || password.len() > PASSWORD_MAX_BYTES {
        return Err(t.error_password_length);
    }
    if password != confirm {
        return Err(t.error_password_mismatch);
    }
    Ok(())
}

pub async fn submit(
    State(state): State<AppState>,
    lang: Lang,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(form): Form<InviteForm>,
) -> Response {
    let t = lang.texts();
    if !origin::is_same_origin(&headers, &state.config.public_url) {
        tracing::info!(%ip, "Einladung von fremder Seite abgewiesen");
        return invite_page(lang, StatusCode::FORBIDDEN, false, Some(t.request_rejected));
    }
    let Some(token) = cookie_token(&state.config.secret_key, &headers, unix_now()) else {
        return invalid_link(lang);
    };
    if let Err(message) = check_password(t, &form.password, &form.password_confirm) {
        return invite_page(lang, StatusCode::UNPROCESSABLE_ENTITY, true, Some(message));
    }
    // Reserve before asking GoTrue, so parallel guesses cannot pass the limit.
    let Some(attempt) = state.login_limiter.try_begin(ip, &limiter_key(&token)) else {
        return invite_page(
            lang,
            StatusCode::TOO_MANY_REQUESTS,
            true,
            Some(t.login_rate_limited),
        );
    };
    let tokens = match state.gotrue.verify_recovery(&token).await {
        Ok(tokens) => tokens,
        Err(GoTrueError::Rejected(status)) => {
            // Dropping the reservation counts it as a failed attempt.
            drop(attempt);
            tracing::info!(%ip, %status, "Einladungslink abgelehnt");
            return invalid_link(lang);
        }
        Err(e) => {
            attempt.succeeded();
            tracing::warn!(error = %e, "Einladung: GoTrue nicht verfügbar");
            return invite_page(
                lang,
                StatusCode::SERVICE_UNAVAILABLE,
                true,
                Some(t.login_unavailable),
            );
        }
    };
    // The token was valid (and is used up now).
    attempt.succeeded();
    if let Err(e) = state
        .gotrue
        .set_password(&tokens.access_token, &form.password)
        .await
    {
        tracing::warn!(error = %e, "Einladung: Passwort nicht gesetzt");
        if let Err(e) = state.gotrue.logout(&tokens.access_token).await {
            tracing::info!(error = %e, "Einladung: Sitzung nicht beendet");
        }
        let (status, message) = match e {
            GoTrueError::Rejected(_) => (StatusCode::UNPROCESSABLE_ENTITY, t.invite_rejected),
            _ => (StatusCode::SERVICE_UNAVAILABLE, t.login_unavailable),
        };
        let mut response = invite_page(lang, status, false, Some(message));
        append_cookie(&mut response, &clear_cookie());
        return response;
    }
    // The new session appears as this browser on the devices page.
    let device =
        super::browser_device::register_login(&state, &tokens.access_token, &headers).await;
    let session = session::session_cookie(&state.config.secret_key, &SessionData::new(tokens));
    // A user session replaces a Root session in this browser.
    session::root::end_browser_session(&state.db, &headers).await;
    let mut response = Redirect::to(OVERVIEW_PATH).into_response();
    append_cookie(&mut response, &session);
    append_cookie(&mut response, &clear_cookie());
    append_cookie(&mut response, &session::root::clear_cookie());
    super::browser_device::append_cookie(&mut response, device);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [3u8; 32];

    fn with_cookie(set_cookie: &str) -> HeaderMap {
        let pair = set_cookie.split(';').next().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(pair).unwrap());
        headers
    }

    #[test]
    fn passwords_are_checked() {
        let t = Lang::De.texts();
        assert!(check_password(t, "zehn-zeich", "zehn-zeich").is_ok());
        assert_eq!(
            check_password(t, "neun-zeic", "neun-zeic"),
            Err(t.error_password_length)
        );
        let long = "x".repeat(73);
        assert_eq!(
            check_password(t, &long, &long),
            Err(t.error_password_length)
        );
        // Ten characters, more bytes: fine.
        assert!(check_password(t, "ääääääääää", "ääääääääää").is_ok());
        assert_eq!(
            check_password(t, "zehn-zeich", "zehn-zeichX"),
            Err(t.error_password_mismatch)
        );
    }

    #[test]
    fn token_shape() {
        assert_eq!(plausible(Some(" abc ")), Some("abc"));
        assert_eq!(plausible(Some("")), None);
        assert_eq!(plausible(Some("a b")), None);
        assert_eq!(plausible(Some(&"a".repeat(257))), None);
        assert_eq!(plausible(None), None);
    }

    #[test]
    fn cookie_round_trip_expiry_and_flags() {
        let set = token_cookie(&KEY, "tok-123", 1_000);
        assert!(!set.contains("tok-123"), "{set}");
        for flag in [
            "Max-Age=900",
            "HttpOnly",
            "Secure",
            "SameSite=Lax",
            "Path=/manage/einladung",
        ] {
            assert!(set.contains(flag), "{flag}: {set}");
        }
        let headers = with_cookie(&set);
        assert_eq!(
            cookie_token(&KEY, &headers, 1_000).as_deref(),
            Some("tok-123")
        );
        // Expired, other key, tampered: ignored.
        assert_eq!(cookie_token(&KEY, &headers, 1_000 + 900), None);
        assert_eq!(cookie_token(&[4u8; 32], &headers, 1_000), None);
        let tampered = set.replacen("tivio_invite=", "tivio_invite=A", 1);
        assert_eq!(cookie_token(&KEY, &with_cookie(&tampered), 1_000), None);
    }

    #[test]
    fn limiter_key_hides_the_token() {
        let key = limiter_key("geheimer-token");
        assert!(key.starts_with("invite:"));
        assert_eq!(key.len(), "invite:".len() + 16);
        assert!(!key.contains("geheim"));
        assert_ne!(key, limiter_key("anderer-token"));
    }
}
