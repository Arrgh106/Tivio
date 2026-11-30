//! The active profile: one profile of the signed-in account that every
//! profile-scoped page (sync data, settings, collections, the overview's
//! counters) works on, chosen in the account menu of the navigation pill –
//! like the Nuvio dashboard's profile switcher.
//!
//! The choice lives in its own cookie ([`COOKIE_NAME`]): the profile index
//! plus an HMAC over the session id and the index. It is only valid for the
//! session it was set in, so it never carries over to another login or
//! another account, and it cannot be forged. On every request the index must
//! also be one of the account's profiles ([`super::Account`] checks it);
//! otherwise the main profile (1) applies.
//!
//! Switching is a CSRF-protected `POST` ([`switch`]) that redirects back to
//! the page. Links and form actions with `?profil=N` keep working: they act
//! on that profile, and a full page shown that way makes it the active one
//! (see [`super::Account::remember_profile`]), so menu and page always agree.

use std::sync::Arc;
use std::sync::atomic::{AtomicI16, Ordering};

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Form, Router, routing::post};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

use super::Account;
use super::avatar::Avatar;
use crate::AppState;
use crate::db::{self, Actor, MAX_PROFILES};
use crate::i18n::Texts;
use crate::session;

/// Name of the cookie holding the choice.
pub const COOKIE_NAME: &str = "tivio_profile";
/// The switch endpoint of the account menu.
pub const SWITCH_PATH: &str = "/manage/profil-wechseln";

pub fn routes() -> Router<AppState> {
    Router::new().route(SWITCH_PATH, post(switch))
}

fn mac(key: &[u8; 32], session_id: &str, index: i16) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(b"active-profile\0");
    mac.update(session_id.as_bytes());
    mac.update(b"\0");
    mac.update(index.to_string().as_bytes());
    mac
}

/// `Set-Cookie` value choosing profile `index` for the session `session_id`.
pub fn cookie(key: &[u8; 32], session_id: &str, index: i16) -> String {
    let tag = hex::encode(mac(key, session_id, index).finalize().into_bytes());
    format!(
        "{COOKIE_NAME}={index}.{tag}; Max-Age={}; {}",
        session::SESSION_MAX_AGE_SECS,
        session::COOKIE_FLAGS
    )
}

/// The profile index of a valid cookie for the session `session_id`; `None`
/// without a cookie or for one of another session, a forged or a malformed
/// one. Whether the profile exists is the caller's check.
pub fn read(headers: &HeaderMap, key: &[u8; 32], session_id: &str) -> Option<i16> {
    let value = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('='))?;
    let (index, tag) = value.split_once('.')?;
    let index = index
        .parse::<i16>()
        .ok()
        .filter(|i| (1..=MAX_PROFILES).contains(i))?;
    let tag = hex::decode(tag).ok()?;
    mac(key, session_id, index)
        .verify_slice(&tag)
        .ok()
        .map(|()| index)
}

/// A profile as the account menu lists it.
#[derive(Debug, Clone)]
pub struct MenuProfile {
    pub index: i16,
    /// Display name: the stored one, or "Profil n".
    pub name: String,
    pub avatar: Avatar,
    /// Uses profile 1's add-ons in the apps (for the sidebar's add-on count).
    pub uses_primary_addons: bool,
}

/// The signed-in account's own profiles (never another account's), from the
/// database; empty when they cannot be loaded (the menu then only lacks the
/// list, the page still works). Root has no profiles.
pub async fn load(state: &AppState, actor: &Actor, t: &Texts) -> Vec<MenuProfile> {
    let Some(user) = actor.user_id() else {
        return Vec::new();
    };
    let profiles = match db::list_profiles(&state.db, actor, user).await {
        Ok(profiles) => profiles,
        Err(e) => {
            tracing::warn!(error = %e, "Profile für das Kontomenü nicht ladbar");
            return Vec::new();
        }
    };
    let catalog = crate::avatars::catalog_for(state, &profiles).await;
    profiles
        .into_iter()
        .map(|p| {
            let name = if p.name.trim().is_empty() {
                format!("{} {}", t.profile_fallback, p.profile_index)
            } else {
                p.name.trim().to_owned()
            };
            MenuProfile {
                index: p.profile_index,
                avatar: Avatar::new(
                    &name,
                    &p.avatar_color_hex,
                    p.avatar_id.as_deref(),
                    p.avatar_url.as_deref(),
                    &catalog,
                ),
                name,
                uses_primary_addons: p.uses_primary_addons,
            }
        })
        .collect()
}

/// The active profile among `profiles` for a stored choice: the stored one
/// while it exists, otherwise the main profile.
pub fn resolve(profiles: &[MenuProfile], stored: Option<i16>) -> i16 {
    stored
        .filter(|i| profiles.iter().any(|p| p.index == *i))
        .unwrap_or(1)
}

/// Hands the add-on list of the active profile (its own, or profile 1's when
/// it uses the primary add-ons) from [`super::Account`] to the sidebar's
/// count ([`super::nav_count`]) without a second profile query: the
/// middleware puts an empty slot into the request, the extractor fills it.
#[derive(Clone, Default)]
pub struct AddonSourceSlot(Arc<AtomicI16>);

impl AddonSourceSlot {
    pub fn set(&self, profile: i16) {
        self.0.store(profile, Ordering::Relaxed);
    }

    /// The filled-in profile; 1 when no extractor ran.
    pub fn get(&self) -> i16 {
        match self.0.load(Ordering::Relaxed) {
            0 => 1,
            profile => profile,
        }
    }
}

/// The add-on list of profile `active` among `profiles`.
pub fn addon_source(profiles: &[MenuProfile], active: i16) -> i16 {
    profiles
        .iter()
        .find(|p| p.index == active && !p.uses_primary_addons)
        .map_or(1, |p| p.index)
}

/// `Set-Cookie` value removing the choice (logout).
pub fn clear_cookie() -> String {
    format!("{COOKIE_NAME}=; Max-Age=0; {}", session::COOKIE_FLAGS)
}

/// Query parameters that only make sense for the profile a page showed;
/// the page after a switch drops them.
const PROFILE_PARAMS: &[&str] = &["profil", "hinweis"];

/// Where the menu's switch returns to for a request: the same page for a
/// plain `GET` (without the profile-bound parameters; a single collection
/// belongs to one profile, so its pages return to the list), `None` for
/// anything else (the frame then uses the current section).
pub fn return_path(method: &Method, uri: &Uri) -> Option<String> {
    if method != Method::GET {
        return None;
    }
    let path = uri.path();
    if path.starts_with("/manage/sammlungen/") {
        return Some("/manage/sammlungen".to_owned());
    }
    let query: Vec<(String, String)> = form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .filter(|(k, _)| !PROFILE_PARAMS.contains(&k.as_ref()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let target = if query.is_empty() {
        path.to_owned()
    } else {
        let mut q = form_urlencoded::Serializer::new(String::new());
        for (k, v) in &query {
            q.append_pair(k, v);
        }
        format!("{path}?{}", q.finish())
    };
    Some(safe_return(&target).to_owned())
}

/// `target` when it is a local page under `/manage`, otherwise the overview
/// (no open redirect through the switch form).
pub fn safe_return(target: &str) -> &str {
    let local =
        (target == "/manage" || target.starts_with("/manage/") || target.starts_with("/manage?"))
            && !target.contains("//")
            && !target.contains('\\')
            && !target.chars().any(char::is_control);
    if local { target } else { super::OVERVIEW_PATH }
}

#[derive(Deserialize)]
pub struct SwitchForm {
    profil: String,
    #[serde(default)]
    zurueck: String,
}

/// `POST` [`SWITCH_PATH`]: makes one of the account's own profiles the
/// active one and returns to the page (CSRF is checked by the session
/// middleware). `404` for an index the account does not have.
pub async fn switch(
    State(state): State<AppState>,
    account: Account,
    Form(form): Form<SwitchForm>,
) -> Response {
    let Some(index) = form
        .profil
        .trim()
        .parse::<i16>()
        .ok()
        .filter(|i| account.menu.profiles.iter().any(|p| p.index == *i))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let value = cookie(&state.config.secret_key, &account.menu.session_id, index);
    // A local page only, and without a `?profil=` that would undo the switch.
    let target = safe_return(&form.zurueck)
        .parse::<Uri>()
        .ok()
        .and_then(|uri| return_path(&Method::GET, &uri))
        .unwrap_or_else(|| super::OVERVIEW_PATH.to_owned());
    let mut response = Redirect::to(&target).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&value).expect("cookie is ASCII"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    fn headers(cookie_header: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(cookie_header).unwrap(),
        );
        headers
    }

    fn value(set_cookie: &str) -> &str {
        set_cookie.split(';').next().unwrap()
    }

    #[test]
    fn cookie_is_bound_to_the_session() {
        let set = cookie(&KEY, "s1", 3);
        assert!(
            set.contains("HttpOnly; Secure; SameSite=Lax; Path=/manage"),
            "{set}"
        );
        let h = headers(&format!("a=b; {}", value(&set)));
        assert_eq!(read(&h, &KEY, "s1"), Some(3));
        // Another session (another login, another account) ignores it.
        assert_eq!(read(&h, &KEY, "s2"), None);
        assert_eq!(read(&h, &[8; 32], "s1"), None);
    }

    #[test]
    fn forged_or_broken_cookies_are_ignored() {
        let set = cookie(&KEY, "s1", 3);
        let tag = value(&set).split_once('.').unwrap().1;
        for bad in [
            format!("{COOKIE_NAME}=4.{tag}"),
            format!("{COOKIE_NAME}=3"),
            format!("{COOKIE_NAME}=3.zz"),
            format!("{COOKIE_NAME}=9.{tag}"),
            format!("{COOKIE_NAME}="),
        ] {
            assert_eq!(read(&headers(&bad), &KEY, "s1"), None, "{bad}");
        }
        assert_eq!(read(&HeaderMap::new(), &KEY, "s1"), None);
    }

    fn profile(index: i16) -> MenuProfile {
        MenuProfile {
            index,
            name: format!("P{index}"),
            avatar: Avatar {
                color: "#000000".to_owned(),
                initial: "P".to_owned(),
                image: None,
            },
            uses_primary_addons: false,
        }
    }

    #[test]
    fn missing_profiles_fall_back_to_the_main_one() {
        let profiles = [profile(1), profile(2)];
        assert_eq!(resolve(&profiles, Some(2)), 2);
        assert_eq!(resolve(&profiles, Some(4)), 1);
        assert_eq!(resolve(&profiles, None), 1);
        assert_eq!(resolve(&[], Some(2)), 1);
    }

    #[test]
    fn return_path_drops_profile_parameters() {
        let get = |uri: &str| return_path(&Method::GET, &uri.parse().unwrap());
        assert_eq!(
            get("/manage/fortschritt").as_deref(),
            Some("/manage/fortschritt")
        );
        assert_eq!(
            get("/manage/fortschritt?profil=2&ausblenden=0&hinweis=abgeschlossen").as_deref(),
            Some("/manage/fortschritt?ausblenden=0")
        );
        assert_eq!(
            get("/manage/sammlungen/abc?profil=2").as_deref(),
            Some("/manage/sammlungen")
        );
        assert_eq!(
            return_path(&Method::POST, &"/manage/profile".parse().unwrap()),
            None
        );
    }

    #[test]
    fn only_local_manage_pages_are_targets() {
        for ok in ["/manage", "/manage/gesehen", "/manage?x=1"] {
            assert_eq!(safe_return(ok), ok);
        }
        for bad in [
            "",
            "https://evil.example/manage",
            "//evil.example",
            "/manage//evil",
            "/managex",
            "/manage/\\evil",
            "/manage/a\nb",
            "/other",
        ] {
            assert_eq!(safe_return(bad), "/manage", "{bad:?}");
        }
    }
}
