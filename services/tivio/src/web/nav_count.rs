//! The count in Root's sidebar: the open submissions next to
//! "Einreichungen" ([`SUBMISSIONS_SLOT`], from the database).
//!
//! The page frame ([`super::layout::page`]) is rendered synchronously and
//! leaves a placeholder in the link; [`middleware`] fills it in once the
//! response is known. That way only full pages pay for the count:
//! redirects, htmx partials and other responses carry no placeholder (and a
//! request with `HX-Request` never gets a count). A user account never gets
//! the number. (Since part C the add-on count is gone with the add-ons page:
//! Tivio does not show or manage add-ons.)

use axum::body::{Body, to_bytes};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

use crate::AppState;
use crate::db::Actor;
use crate::i18n::{Lang, Texts};
use crate::session;

/// Placeholder in the submissions link of the sidebar (Root only).
pub const SUBMISSIONS_SLOT: &str = "<!--tivio:submission-count-->";

/// Fills in (or removes) [`SUBMISSIONS_SLOT`] in full HTML pages; see the
/// module docs.
pub async fn middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let Ok(lang) = Lang::from_request_parts(&mut parts, &state).await;
    let htmx = parts.headers.contains_key("hx-request");
    let root = session::is_root_request(&parts.extensions);
    let response = next.run(Request::from_parts(parts, body)).await;

    let html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if !html || !root {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    // Our pages are rendered strings already; reading them back is cheap.
    let bytes = match to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(error = %e, "Seite für die Zahl der Einreichungen nicht lesbar");
            return Response::from_parts(parts, Body::empty());
        }
    };
    let page = match std::str::from_utf8(&bytes) {
        Ok(page) if page.contains(SUBMISSIONS_SLOT) => page,
        _ => return Response::from_parts(parts, Body::from(bytes)),
    };
    let counted = !htmx && !parts.status.is_server_error();
    let count = if counted {
        submissions(&state).await
    } else {
        None
    };
    let html = count.map_or_else(String::new, |n| open_badge(lang.texts(), n));
    let filled = page.replacen(SUBMISSIONS_SLOT, &html, 1);
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(filled))
}

/// The badge HTML for `count` open submissions (nothing for 0), like the
/// other sidebar badges.
fn open_badge(t: &Texts, count: i64) -> String {
    if count <= 0 {
        return String::new();
    }
    format!(
        r#" <span class="side-badge" data-badge="{count}"><span class="sr-only">(</span>{count}<span class="sr-only"> {})</span></span>"#,
        t.badge_open_sr
    )
}

/// Open submissions (the caller checked the Root session); `None` on
/// failure.
async fn submissions(state: &AppState) -> Option<i64> {
    match crate::db::submitted_count(&state.db, &Actor::Root).await {
        Ok(count) => Some(count),
        Err(e) => {
            tracing::warn!(error = %e, "Zahl der Einreichungen nicht ladbar");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_badge_only_for_a_count() {
        let t = Lang::De.texts();
        assert_eq!(open_badge(t, 0), "");
        let html = open_badge(t, 2);
        assert!(
            html.contains(r#"class="side-badge" data-badge="2""#),
            "{html}"
        );
        assert!(
            html.contains(r#"<span class="sr-only"> offen)</span>"#),
            "{html}"
        );
    }
}
