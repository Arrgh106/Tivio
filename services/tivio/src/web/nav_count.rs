//! The add-on count next to "Add-ons" in the sidebar, as the Nuvio dashboard
//! shows it ("Addons 3").
//!
//! The page frame ([`super::layout::page`]) is rendered synchronously and
//! leaves a placeholder ([`SLOT`]) in the add-ons link; [`middleware`] fills
//! it in once the response is known. That way only full pages pay for the
//! count: redirects, htmx partials and other responses carry no placeholder
//! (and a request with `HX-Request` never gets a count), and the page tells
//! the middleware what it already knows through an [`AddonBadge`] response
//! extension:
//!
//! - sync pages with a profile selector: the selected profile's list
//!   ([`AddonBadge::Profile`], set by [`super::sync::SyncPage`]);
//! - pages that loaded the list or its count anyway (the add-ons page, the
//!   overview): the number itself ([`AddonBadge::Known`]), no second request;
//! - every other page: profile 1, the account's main profile (the default of
//!   `?profil=N` on the sync pages).
//!
//! The count is the PostgREST count the Nuvio dashboard uses, through Kong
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
    let session = session::session_of(&parts.extensions)
        .map(|(user, data)| (user, data.tokens.access_token.clone()));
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
        Ok(page) if page.contains(SLOT) => page,
        _ => return Response::from_parts(parts, Body::from(bytes)),
    };
    let count = if htmx || parts.status.is_server_error() {
        None
    } else {
        match parts.extensions.get::<AddonBadge>().copied() {
            Some(AddonBadge::Known(n)) => Some(n),
            Some(AddonBadge::Profile(profile)) => fetch(&state, session, profile).await,
            None => fetch(&state, session, 1).await,
        }
    };
    let html = count.map_or_else(String::new, |n| badge(lang.texts(), n));
    let filled = page.replacen(SLOT, &html, 1);
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(filled))
}

/// The visible add-ons of `profile` through Kong; `None` on any failure.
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
