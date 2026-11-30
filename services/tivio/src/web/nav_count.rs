//! The counts in the sidebar: the add-ons next to "Add-ons", as the Nuvio
//! dashboard shows it ("Addons 3"), and for admins the open submissions next
//! to "Einreichungen" ([`SUBMISSIONS_SLOT`], from the database).
//!
//! The page frame ([`super::layout::page`]) is rendered synchronously and
//! leaves a placeholder ([`SLOT`]) in the add-ons link; [`middleware`] fills
//! it in once the response is known. That way only full pages pay for the
//! count: redirects, htmx partials and other responses carry no placeholder
//! (and a request with `HX-Request` never gets a count), and the page tells
//! the middleware what it already knows through an [`AddonBadge`] response
//! extension:
//!
//! - sync pages: the shown profile's list
//!   ([`AddonBadge::Profile`], set by [`super::sync::SyncPage`]);
//! - pages that loaded the list or its count anyway (the add-ons page, the
//!   overview): the number itself ([`AddonBadge::Known`]), no second request;
//! - every other page: the active profile of the account menu (see
//!   [`super::active_profile`]), profile 1 without a choice.
//!
//! The count is the PostgREST count the Nuvio dashboard uses, through the gateway
//! with the user's own access token (R28), for the add-ons the add-ons page
//! lists (not the managed one). The session middleware has already renewed
//! an expiring token; no refresh happens here, so it cannot race the
//! handler's own. Any failure or a slow answer only drops the number.

use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

use crate::AppState;
use crate::db::UserId;
use crate::i18n::{Lang, Texts};
use crate::session;

/// Placeholder in the add-ons link of the sidebar.
pub const SLOT: &str = "<!--tivio:addon-count-->";
/// Placeholder in the submissions link of the sidebar (admins only).
pub const SUBMISSIONS_SLOT: &str = "<!--tivio:submission-count-->";

/// How long a page waits for the count at most.
const TIMEOUT: Duration = Duration::from_secs(2);

/// What a page knows about the sidebar's add-on count (response extension).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddonBadge {
    /// Count the list of this profile (already resolved for profiles that
    /// use profile 1's add-ons).
    Profile(i16),
    /// The page counted them already.
    Known(u64),
}

/// The badge HTML for `count` (nothing for 0), styled like the sidebar badges.
fn badge(t: &Texts, count: u64) -> String {
    if count == 0 {
        return String::new();
    }
    format!(
        r#" <span class="side-badge" data-addon-badge="{count}"><span class="sr-only">(</span>{count}<span class="sr-only"> {})</span></span>"#,
        t.addons_installed_sr
    )
}

/// Fills in (or removes) [`SLOT`] in full HTML pages; see the module docs.
pub async fn middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let Ok(lang) = Lang::from_request_parts(&mut parts, &state).await;
    let htmx = parts.headers.contains_key("hx-request");
    let session = session::session_of(&parts.extensions).map(|(user, data)| {
        (
            user,
            data.tokens.access_token.clone(),
            data.session_id.clone(),
        )
    });
    let stored = session.as_ref().and_then(|(_, _, sid)| {
        super::active_profile::read(&parts.headers, &state.config.secret_key, sid)
    });
    let session = session.map(|(user, token, _)| (user, token));
    let response = next.run(Request::from_parts(parts, body)).await;

    let html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if !html || session.is_none() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    // Our pages are rendered strings already; reading them back is cheap.
    let bytes = match to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(error = %e, "Seite für die Add-on-Zahl nicht lesbar");
            return Response::from_parts(parts, Body::empty());
        }
    };
    let page = match std::str::from_utf8(&bytes) {
        Ok(page) if page.contains(SLOT) || page.contains(SUBMISSIONS_SLOT) => page,
        _ => return Response::from_parts(parts, Body::from(bytes)),
    };
    let counted = !htmx && !parts.status.is_server_error();
    let mut filled = page.to_owned();
    if filled.contains(SUBMISSIONS_SLOT) {
        let user = session.as_ref().map(|(user, _)| *user);
        let count = match user {
            Some(user) if counted => submissions(&state, user).await,
            _ => None,
        };
        let html = count.map_or_else(String::new, |n| open_badge(lang.texts(), n));
        filled = filled.replacen(SUBMISSIONS_SLOT, &html, 1);
    }
    if filled.contains(SLOT) {
        let count = if counted {
            match parts.extensions.get::<AddonBadge>().copied() {
                Some(AddonBadge::Known(n)) => Some(n),
                Some(AddonBadge::Profile(profile)) => fetch(&state, session, profile).await,
                None => {
                    let user = session.as_ref().map(|(user, _)| *user);
                    let source = match user {
                        Some(user) => {
                            super::active_profile::addon_source(&state, user, stored).await
                        }
                        None => 1,
                    };
                    fetch(&state, session, source).await
                }
            }
        } else {
            None
        };
        let html = count.map_or_else(String::new, |n| badge(lang.texts(), n));
        filled = filled.replacen(SLOT, &html, 1);
    }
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

/// Open submissions, for an admin only; `None` for anyone else or on failure.
async fn submissions(state: &AppState, user: UserId) -> Option<i64> {
    let actor = match crate::db::load_actor(&state.db, user).await {
        Ok(Some(actor)) if actor.is_admin => actor,
        Ok(_) => return None,
        Err(e) => {
            tracing::warn!(error = %e, "Zahl der Einreichungen nicht ladbar");
            return None;
        }
    };
    match crate::db::submitted_count(&state.db, &actor).await {
        Ok(count) => Some(count),
        Err(e) => {
            tracing::warn!(error = %e, "Zahl der Einreichungen nicht ladbar");
            None
        }
    }
}

/// The visible add-ons of `profile` through the gateway; `None` on any failure.
async fn fetch(state: &AppState, session: Option<(UserId, String)>, profile: i16) -> Option<u64> {
    let (user, token) = session?;
    let query = super::sync_list::visible_addons_query(user, profile);
    match tokio::time::timeout(TIMEOUT, state.sync_api.count(&token, "addons", &query)).await {
        Ok(Ok(count)) => count,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "Add-on-Zahl der Seitenleiste nicht ladbar");
            None
        }
        Err(_) => {
            tracing::warn!("Add-on-Zahl der Seitenleiste: Zeitüberschreitung");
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

    #[test]
    fn badge_only_for_a_count() {
        let t = Lang::De.texts();
        assert_eq!(badge(t, 0), "");
        let html = badge(t, 3);
        assert!(html.contains(r#"data-addon-badge="3""#), "{html}");
        assert!(
            html.contains(r#"<span class="sr-only"> installiert)</span>"#),
            "{html}"
        );
    }
}
