//! `/manage/verbinden` and `/manage/verbinden/tv`: the confirmation pages of
//! the sign-in by code. The apps open `<backend_url>/link?code=…` (mobile
//! app, `start_device_login_session`) or `<backend_url>/tv-login?code=…` (TV
//! app, `start_tv_login_session`); [`super::public`] sends those here, where
//! the session cookie is valid.
//!
//! The page shows the code (and, for the mobile app, the device from
//! `get_device_login_session`) and confirms with
//! `approve_device_login_session` / `approve_tv_login_session`, all called
//! with the signed-in user's own token (the RPCs are granted to
//! `authenticated`; R28). Without a session the login comes first and leads
//! back here with the code ([`return_target`]). Root is no account of the
//! apps: its session gets an explanation and a way to switch.
//!
//! `get_device_login_session` and `approve_device_login_session` answer an
//! unknown, expired or used code alike (`success: false`) and refuse more
//! than five wrong codes per account in five minutes (an exception:
//! PostgREST `400`).

use askama::Template;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::json;

use super::sync::{self, SyncRequest, UserApi};
use super::{OVERVIEW_PATH, layout};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::session::RootSession;
use crate::sync_api::SyncError;

/// The page of the mobile app's code.
pub const DEVICE_PATH: &str = "/manage/verbinden";
/// The page of the TV app's code.
pub const TV_PATH: &str = "/manage/verbinden/tv";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(DEVICE_PATH, get(device_page).post(device_approve))
        .route(TV_PATH, get(tv_page).post(tv_approve))
}

/// Which sign-in a code belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `start_device_login_session`: six characters of
    /// `23456789ABCDEFGHJKMNPQRSTUVWXYZ`, shown with or without a dash.
    Device,
    /// `start_tv_login_session`: 32 hex digits.
    Tv,
}

impl Kind {
    fn path(self) -> &'static str {
        match self {
            Kind::Device => DEVICE_PATH,
            Kind::Tv => TV_PATH,
        }
    }

    /// The page of this kind, with `code` (already normalized).
    pub fn page(self, code: Option<&str>) -> String {
        match code {
            Some(code) => format!("{}?code={code}", self.path()),
            None => self.path().to_owned(),
        }
    }

    /// The code in the form the RPC compares (device: upper case without
    /// separators, like `normalize_device_login_user_code`; TV: lower-case
    /// hex), or `None` when it cannot be one.
    pub fn normalize(self, code: &str) -> Option<String> {
        let code = code.trim();
        match self {
            Kind::Device => {
                if code.len() > 16
                    || !code
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b' ')
                {
                    return None;
                }
                let code: String = code
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_uppercase())
                    .collect();
                (4..=12).contains(&code.len()).then_some(code)
            }
            Kind::Tv => {
                let ok =
                    (16..=64).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_hexdigit());
                ok.then(|| code.to_ascii_lowercase())
            }
        }
    }
}

/// Where the login may lead back to (the `weiter` field): one of these pages,
/// with a code of its form. Anything else is ignored (no open redirect).
pub fn return_target(value: &str) -> Option<String> {
    let (path, query) = value.split_once('?').unwrap_or((value, ""));
    let kind = match path {
        DEVICE_PATH => Kind::Device,
        TV_PATH => Kind::Tv,
        _ => return None,
    };
    if query.is_empty() {
        return Some(kind.page(None));
    }
    let code = query.strip_prefix("code=")?;
    let code = kind.normalize(code)?;
    Some(kind.page(Some(&code)))
}

/// The login page that leads back to `target` afterwards.
fn login_with_return(target: &str) -> Response {
    Redirect::to(&super::login::login_path(target)).into_response()
}

/// What the page shows.
enum View {
    /// The form for the code (`error`: why the last one was not taken).
    Enter {
        code: String,
        error: Option<&'static str>,
    },
    /// The code and the device, with the buttons.
    Confirm {
        code: String,
        shown_code: String,
        device: String,
        detail: Option<&'static str>,
        expires: Option<String>,
        question: String,
    },
    Approved {
        device: Option<String>,
    },
    Cancelled,
    /// A Root session: Root cannot sign in devices.
    Root {
        weiter: String,
    },
}

#[derive(Template)]
#[template(path = "device_link.html")]
struct LinkTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    action: &'static str,
    tv: bool,
    view: View,
}

#[derive(Deserialize)]
struct PageQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    abgebrochen: Option<String>,
}

#[derive(Deserialize)]
struct ApproveForm {
    #[serde(default)]
    code: String,
}

/// A row of `get_device_login_session`.
#[derive(Deserialize)]
struct SessionRow {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    device_type: Option<String>,
    #[serde(default)]
    expires_at: Option<String>,
}

/// A row of `approve_device_login_session` / `approve_tv_login_session`.
#[derive(Deserialize)]
struct ApproveRow {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    device_name: Option<String>,
}

fn title(t: &'static Texts, kind: Kind) -> &'static str {
    match kind {
        Kind::Device => t.link_title,
        Kind::Tv => t.link_tv_title,
    }
}

/// The page for a signed-in account.
fn render(req: &SyncRequest, kind: Kind, status: StatusCode, view: View) -> Response {
    let t = req.lang.texts();
    let body = layout::render(&LinkTemplate {
        t,
        csrf: &req.account.csrf,
        action: kind.path(),
        tv: kind == Kind::Tv,
        view,
    });
    let viewer = req.account.viewer(layout::Nav::Devices);
    (
        status,
        layout::page(req.lang, title(t, kind), Some(viewer), body),
    )
        .into_response()
}

/// The page for Root: an explanation and the switch to an account.
fn root_page(lang: Lang, root: &RootSession, kind: Kind, weiter: String) -> Response {
    let t = lang.texts();
    let body = layout::render(&LinkTemplate {
        t,
        csrf: &root.csrf,
        action: kind.path(),
        tv: kind == Kind::Tv,
        view: View::Root { weiter },
    });
    // No frame (Root's frame would offer the administration): the login's.
    let body = format!(r#"<div class="auth-page">{body}</div>"#);
    layout::page(lang, title(t, kind), None, body).into_response()
}

/// The device of a code as the page names it: its name (else "unknown") and
/// its kind.
fn device_text(
    t: &'static Texts,
    name: Option<&str>,
    kind: Option<&str>,
) -> (String, Option<&'static str>) {
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    let detail = match kind.map(str::trim) {
        Some("mobile" | "phone" | "tablet") => Some(t.link_type_mobile),
        Some("tv") => Some(t.link_type_tv),
        _ => None,
    };
    (name.unwrap_or(t.link_device_unknown).to_owned(), detail)
}

/// A device code as people read it: `ABC-DEF`.
fn shown_code(kind: Kind, code: &str) -> String {
    match kind {
        Kind::Device if code.len() == 6 => format!("{}-{}", &code[..3], &code[3..]),
        _ => code.to_owned(),
    }
}

/// The message of a failed RPC: a refusal is the brake on wrong codes (the
/// RPC's only exception for a signed-in caller).
fn rpc_failure(
    req: &SyncRequest,
    api: &UserApi<'_>,
    kind: Kind,
    code: String,
    error: SyncError,
) -> Response {
    match error {
        SyncError::Rejected(_) => render(
            req,
            kind,
            StatusCode::TOO_MANY_REQUESTS,
            View::Enter {
                code,
                error: Some(req.lang.texts().link_rate_limited),
            },
        ),
        error => sync::failure(
            req.lang,
            &req.account,
            layout::Nav::Devices,
            title(req.lang.texts(), kind),
            api,
            error,
        ),
    }
}

async fn device_page(
    lang: Lang,
    root: Option<RootSession>,
    Query(query): Query<PageQuery>,
    req: Result<SyncRequest, Response>,
) -> Response {
    page(Kind::Device, lang, root, query, req).await
}

async fn tv_page(
    lang: Lang,
    root: Option<RootSession>,
    Query(query): Query<PageQuery>,
    req: Result<SyncRequest, Response>,
) -> Response {
    page(Kind::Tv, lang, root, query, req).await
}

/// `GET`: the code form, the confirmation or the explanation for Root;
/// without a session the login, which leads back here.
async fn page(
    kind: Kind,
    lang: Lang,
    root: Option<RootSession>,
    query: PageQuery,
    req: Result<SyncRequest, Response>,
) -> Response {
    let given = query.code.as_deref().map(str::trim).unwrap_or("");
    let code = (!given.is_empty()).then(|| kind.normalize(given)).flatten();
    let here = kind.page(code.as_deref());
    if let Some(root) = root {
        return root_page(lang, &root, kind, here);
    }
    let req = match req {
        Ok(req) => req,
        // No usable session: the login, and back here afterwards.
        Err(response) if response.status() == StatusCode::SEE_OTHER => {
            return login_with_return(&here);
        }
        Err(response) => return response,
    };
    let t = lang.texts();
    if query.abgebrochen.is_some() {
        return render(&req, kind, StatusCode::OK, View::Cancelled);
    }
    let Some(code) = code else {
        let error = (!given.is_empty()).then_some(t.link_malformed);
        let status = if error.is_some() {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        };
        let code = if error.is_some() { given } else { "" };
        let code: String = code.chars().take(64).collect();
        return render(&req, kind, status, View::Enter { code, error });
    };
    let question = t.link_question.replace("{email}", &req.account.email);
    if kind == Kind::Tv {
        // The TV sign-in has no lookup: the code alone.
        let view = View::Confirm {
            shown_code: shown_code(kind, &code),
            code,
            device: t.link_tv_device.to_owned(),
            detail: None,
            expires: None,
            question,
        };
        return render(&req, kind, StatusCode::OK, view);
    }
    let api = req.api();
    let rows = api
        .rpc::<Vec<SessionRow>>("get_device_login_session", json!({ "p_user_code": code }))
        .await;
    let response = match rows {
        Ok(rows) => match rows.into_iter().next().filter(|r| r.success) {
            Some(row) => {
                let (device, detail) =
                    device_text(t, row.device_name.as_deref(), row.device_type.as_deref());
                let expires = row
                    .expires_at
                    .as_deref()
                    .and_then(crate::time::parse_timestamp)
                    .map(|ms| {
                        t.link_expires.replace(
                            "{when}",
                            &crate::time::format_minutes(&req.state.config.timezone, lang, ms),
                        )
                    });
                let view = View::Confirm {
                    shown_code: shown_code(kind, &code),
                    code,
                    device,
                    detail,
                    expires,
                    question,
                };
                render(&req, kind, StatusCode::OK, view)
            }
            None => render(
                &req,
                kind,
                StatusCode::NOT_FOUND,
                View::Enter {
                    code: String::new(),
                    error: Some(t.link_invalid),
                },
            ),
        },
        Err(e) => rpc_failure(&req, &api, kind, code, e),
    };
    api.finish(response)
}

async fn device_approve(
    lang: Lang,
    root: Option<RootSession>,
    req: Result<SyncRequest, Response>,
    Form(form): Form<ApproveForm>,
) -> Response {
    approve(Kind::Device, lang, root, req, form).await
}

async fn tv_approve(
    lang: Lang,
    root: Option<RootSession>,
    req: Result<SyncRequest, Response>,
    Form(form): Form<ApproveForm>,
) -> Response {
    approve(Kind::Tv, lang, root, req, form).await
}

/// `POST` (CSRF checked by the middleware): confirms the code.
async fn approve(
    kind: Kind,
    lang: Lang,
    root: Option<RootSession>,
    req: Result<SyncRequest, Response>,
    form: ApproveForm,
) -> Response {
    let code = kind.normalize(&form.code);
    if let Some(root) = root {
        return root_page(lang, &root, kind, kind.page(code.as_deref()));
    }
    let req = match req {
        Ok(req) => req,
        Err(response) if response.status() == StatusCode::SEE_OTHER => {
            return login_with_return(&kind.page(code.as_deref()));
        }
        Err(response) => return response,
    };
    let t = lang.texts();
    let Some(code) = code else {
        let code: String = form.code.trim().chars().take(64).collect();
        return render(
            &req,
            kind,
            StatusCode::BAD_REQUEST,
            View::Enter {
                code,
                error: Some(t.link_malformed),
            },
        );
    };
    let api = req.api();
    let (rpc, args) = match kind {
        Kind::Device => (
            "approve_device_login_session",
            json!({ "p_user_code": code }),
        ),
        Kind::Tv => ("approve_tv_login_session", json!({ "p_code": code })),
    };
    let response = match api.rpc::<Vec<ApproveRow>>(rpc, args).await {
        Ok(rows) => match rows.into_iter().next().filter(|r| r.success) {
            Some(row) => {
                let device = row
                    .device_name
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty());
                tracing::info!(kind = ?kind, "Gerät per Code angemeldet");
                render(&req, kind, StatusCode::OK, View::Approved { device })
            }
            None => render(
                &req,
                kind,
                StatusCode::NOT_FOUND,
                View::Enter {
                    code: String::new(),
                    error: Some(t.link_invalid),
                },
            ),
        },
        Err(e) => rpc_failure(&req, &api, kind, code, e),
    };
    api.finish(response)
}

/// Where "Cancel" leads: the page saying nothing was signed in.
fn cancel_href(action: &str) -> String {
    format!("{action}?abgebrochen=1")
}

/// Askama helpers of the template.
impl LinkTemplate<'_> {
    fn cancel_href(&self) -> String {
        cancel_href(self.action)
    }

    fn overview(&self) -> &'static str {
        OVERVIEW_PATH
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_codes_are_normalized_like_the_rpc() {
        let n = |c| Kind::Device.normalize(c);
        assert_eq!(n("abc-def").as_deref(), Some("ABCDEF"));
        assert_eq!(n(" ABC DEF ").as_deref(), Some("ABCDEF"));
        assert_eq!(n("K7M2QX").as_deref(), Some("K7M2QX"));
        for bad in [
            "",
            "ab",
            "abc/def",
            "abc%def",
            "ABCDEFGHJKMNPQ",
            "äbcdef",
            "a<b>cd",
        ] {
            assert_eq!(n(bad), None, "{bad}");
        }
    }

    #[test]
    fn tv_codes_are_hex() {
        let code = "0123456789abcdef0123456789ABCDEF";
        assert_eq!(
            Kind::Tv.normalize(code).as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        for bad in ["", "abc", "0123456789abcdefg123456789abcdef", "ABC-DEF"] {
            assert_eq!(Kind::Tv.normalize(bad), None, "{bad}");
        }
    }

    #[test]
    fn return_targets_are_only_the_link_pages() {
        assert_eq!(
            return_target("/manage/verbinden?code=abc-def").as_deref(),
            Some("/manage/verbinden?code=ABCDEF")
        );
        assert_eq!(
            return_target("/manage/verbinden").as_deref(),
            Some("/manage/verbinden")
        );
        assert_eq!(
            return_target("/manage/verbinden/tv?code=00112233445566778899aabbccddeeff").as_deref(),
            Some("/manage/verbinden/tv?code=00112233445566778899aabbccddeeff")
        );
        for bad in [
            "",
            "/manage",
            "https://evil.example/manage/verbinden",
            "//evil.example",
            "/manage/verbinden?code=abc&x=1",
            "/manage/verbinden?next=/x",
            "/manage/verbinden/../abmelden",
            "/manage/verbinden?code=%2F%2Fevil",
        ] {
            assert_eq!(return_target(bad), None, "{bad}");
        }
    }

    #[test]
    fn device_codes_are_shown_with_a_dash() {
        assert_eq!(shown_code(Kind::Device, "ABCDEF"), "ABC-DEF");
        assert_eq!(shown_code(Kind::Device, "ABCDEFG"), "ABCDEFG");
    }
}
