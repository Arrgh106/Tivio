//! The page frame: floating navigation pill, sidebar for signed-in accounts,
//! theme handling and the static assets.
//!
//! Two frames: a user account gets its sections (overview, profiles, sync
//! data, system, sources, account) and the profile menu; Root gets only the
//! administration in the sidebar and a "Root" menu (administration, GitHub,
//! logout). Neither frame links the other's pages.

use std::sync::LazyLock;

use askama::Template;
use axum::http::{HeaderValue, header};
use axum::response::{Html, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use super::STATIC_PREFIX;
use super::avatar::Avatar;
use crate::avatars::Catalog;
use crate::db::Actor;
use crate::i18n::{Lang, Texts};

/// Sidebar entries; the current one is highlighted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Overview,
    Profiles,
    Addons,
    Progress,
    Library,
    Collections,
    Watched,
    Tracking,
    TvSettings,
    MobileSettings,
    Sources,
    AdminOverview,
    AdminAccounts,
    AdminSubmissions,
    AdminSources,
    AdminRequests,
    AdminIntegrations,
    AdminSeriesOrder,
    AdminCatalogs,
    AdminCollections,
    AdminAudit,
    Devices,
    Advanced,
}

/// The signed-in account (or Root) a page is rendered for.
pub struct Viewer<'a> {
    pub actor: &'a Actor,
    /// Shown in the navigation; may be empty.
    pub email: &'a str,
    /// For the logout form and htmx requests.
    pub csrf: &'a str,
    pub active: Nav,
    /// The account menu (own profiles, the active one); `None` for Root,
    /// which has no profiles.
    pub menu: Option<&'a super::Menu>,
    /// The profile the page shows when it shows one (it wins over the
    /// session's choice in the menu, see [`super::Account::viewer_for`]).
    pub shown_profile: Option<i16>,
}

struct NavLink {
    href: &'static str,
    label: &'static str,
    active: bool,
    /// Trusted HTML after the label: the add-on count's placeholder, filled
    /// in by [`super::nav_count::middleware`].
    slot: &'static str,
}

struct NavGroup {
    /// `data-nav-group` value.
    id: &'static str,
    label: &'static str,
    links: Vec<NavLink>,
}

fn groups(t: &'static Texts, is_root: bool, active: Nav) -> Vec<NavGroup> {
    let link = |nav, href, label| NavLink {
        href,
        label,
        active: nav == active,
        slot: match nav {
            Nav::Addons => super::nav_count::SLOT,
            Nav::AdminSubmissions => super::nav_count::SUBMISSIONS_SLOT,
            _ => "",
        },
    };
    // Root administers; it has no profiles, sync data or own account pages.
    if is_root {
        return vec![NavGroup {
            id: "admin",
            label: t.group_admin,
            links: admin_links()
                .into_iter()
                .map(|(nav, href, label)| link(nav, href, label(t)))
                .collect(),
        }];
    }
    vec![
        NavGroup {
            id: "general",
            label: t.group_general,
            links: vec![
                link(Nav::Overview, "/manage", t.nav_overview),
                link(Nav::Profiles, "/manage/profile", t.nav_profiles),
            ],
        },
        // Sync data, system and account as in the Nuvio dashboard; the
        // pages work on the signed-in account's own data.
        NavGroup {
            id: "sync",
            label: t.group_sync,
            links: vec![
                link(Nav::Addons, "/manage/addons", t.nav_addons),
                link(Nav::Progress, "/manage/fortschritt", t.nav_progress),
                link(Nav::Watched, "/manage/gesehen", t.nav_watched),
                link(Nav::Library, "/manage/bibliothek", t.nav_library),
                link(Nav::Collections, "/manage/sammlungen", t.nav_collections),
                link(Nav::Tracking, "/manage/tracking", t.nav_tracking),
            ],
        },
        NavGroup {
            id: "system",
            label: t.group_system,
            links: vec![
                link(
                    Nav::TvSettings,
                    "/manage/tv-einstellungen",
                    t.nav_tv_settings,
                ),
                link(
                    Nav::MobileSettings,
                    "/manage/mobil-einstellungen",
                    t.nav_mobile_settings,
                ),
            ],
        },
        NavGroup {
            id: "sources",
            label: t.group_sources,
            links: vec![link(Nav::Sources, "/manage/quellen", t.nav_sources)],
        },
        NavGroup {
            id: "account",
            label: t.group_account,
            links: vec![
                link(Nav::Devices, "/manage/geraete", t.nav_devices),
                link(Nav::Advanced, "/manage/erweitert", t.nav_advanced),
            ],
        },
    ]
}

/// A label from the texts.
type Label = fn(&'static Texts) -> &'static str;

/// The administration's pages, in the sidebar and in the Root menu.
fn admin_links() -> [(Nav, &'static str, Label); 10] {
    [
        (Nav::AdminOverview, super::ROOT_HOME, |t| {
            t.nav_admin_overview
        }),
        (Nav::AdminAccounts, super::admin::ACCOUNTS_PATH, |t| {
            t.nav_admin_accounts
        }),
        (
            Nav::AdminSubmissions,
            "/manage/verwaltung/einreichungen",
            |t| t.nav_admin_submissions,
        ),
        (Nav::AdminSources, "/manage/verwaltung/quellen", |t| {
            t.nav_admin_sources
        }),
        (
            Nav::AdminRequests,
            super::admin_requests::REQUESTS_PATH,
            |t| t.nav_admin_requests,
        ),
        (
            Nav::AdminIntegrations,
            super::admin_integrations::INTEGRATIONS_PATH,
            |t| t.nav_admin_integrations,
        ),
        (
            Nav::AdminSeriesOrder,
            super::admin_series_order::SERIES_ORDER_PATH,
            |t| t.nav_admin_series_order,
        ),
        (
            Nav::AdminCatalogs,
            super::admin_catalogs::CATALOGS_PATH,
            |t| t.nav_admin_catalogs,
        ),
        (
            Nav::AdminCollections,
            super::admin_central_collections::COLLECTIONS_PATH,
            |t| t.nav_admin_ccoll,
        ),
        (Nav::AdminAudit, "/manage/verwaltung/protokoll", |t| {
            t.nav_admin_audit
        }),
    ]
}

/// The menu behind the "Root" button: the administration's pages, GitHub
/// and logout.
struct RootMenu {
    links: Vec<RootMenuLink>,
}

struct RootMenuLink {
    href: &'static str,
    label: &'static str,
    current: bool,
}

impl RootMenu {
    fn new(t: &'static Texts, active: Nav) -> RootMenu {
        RootMenu {
            links: admin_links()
                .into_iter()
                .map(|(nav, href, label)| RootMenuLink {
                    href,
                    label: label(t),
                    current: nav == active,
                })
                .collect(),
        }
    }
}

#[derive(Template)]
#[template(path = "base.html")]
struct Base<'a> {
    t: &'static Texts,
    title: &'a str,
    static_prefix: &'static str,
    /// Content hash of the assets, appended as `?v=` (see [`super::asset_version`]).
    asset_version: &'static str,
    wordmark: &'static str,
    theme_script: &'static str,
    /// `Some` for signed-in pages.
    email: Option<&'a str>,
    csrf: Option<&'a str>,
    /// The account menu of a user account's pages.
    menu: Option<AccountMenu>,
    /// The menu of Root's pages.
    root_menu: Option<RootMenu>,
    /// Where the wordmark leads: the overview, for Root the administration.
    home: &'static str,
    groups: Vec<NavGroup>,
    body: String,
}

/// A profile in the account menu.
struct MenuEntry {
    index: i16,
    name: String,
    /// Trusted HTML.
    avatar: String,
    active: bool,
}

/// The account menu at the right end of the pill (Nuvio's profile menu):
/// the active profile, the account's profiles, account, GitHub and logout.
struct AccountMenu {
    name: String,
    /// Trusted HTML of the active profile's avatar in the pill and in the
    /// menu's head.
    avatar_button: String,
    avatar_head: String,
    profiles: Vec<MenuEntry>,
    /// Hidden field of the switch form (a local `/manage` path).
    return_to: String,
    /// The overview (the "Konto" entry) is the current page.
    account_current: bool,
}

impl AccountMenu {
    fn new(
        t: &Texts,
        viewer: &Viewer<'_>,
        menu: &super::Menu,
        section_href: Option<&str>,
    ) -> AccountMenu {
        let active = viewer.shown_profile.unwrap_or(menu.active);
        let current = menu.profiles.iter().find(|p| p.index == active);
        let (name, avatar) = match current {
            Some(p) => (p.name.clone(), p.avatar.clone()),
            None => {
                let name = format!("{} {active}", t.profile_fallback);
                let avatar = Avatar::new(&name, "", None, None, &Catalog::default());
                (name, avatar)
            }
        };
        let return_to = menu
            .return_to
            .as_deref()
            .or(section_href)
            .map_or(super::OVERVIEW_PATH, super::active_profile::safe_return)
            .to_owned();
        AccountMenu {
            avatar_button: avatar.html("avatar-xs"),
            avatar_head: avatar.html("avatar"),
            name,
            profiles: menu
                .profiles
                .iter()
                .map(|p| MenuEntry {
                    index: p.index,
                    name: p.name.clone(),
                    avatar: p.avatar.html("avatar-sm"),
                    active: p.index == active,
                })
                .collect(),
            return_to,
            account_current: viewer.active == Nav::Overview,
        }
    }
}

/// The Tivio wordmark, inlined so it takes the text colour.
const WORDMARK: &str = include_str!("../../assets/tivio-wordmark.svg");

/// A complete HTML page around `body` (already rendered, trusted HTML).
/// Without a viewer: the anonymous frame (login, setup, invitation): a pill
/// as wide as the form column with the GitHub link.
pub fn page(lang: Lang, title: &str, viewer: Option<Viewer<'_>>, body: String) -> Html<String> {
    let t = lang.texts();
    let groups = viewer
        .as_ref()
        .map(|v| groups(t, v.actor.is_root(), v.active))
        .unwrap_or_default();
    let current = groups.iter().flat_map(|g| &g.links).find(|l| l.active);
    let is_root = viewer.as_ref().is_some_and(|v| v.actor.is_root());
    let menu = viewer.as_ref().and_then(|v| {
        let menu = v.menu.filter(|_| !is_root)?;
        Some(AccountMenu::new(t, v, menu, current.map(|l| l.href)))
    });
    let root_menu = viewer
        .as_ref()
        .filter(|_| is_root)
        .map(|v| RootMenu::new(t, v.active));
    let base = Base {
        t,
        title,
        static_prefix: STATIC_PREFIX,
        asset_version: super::asset_version(),
        wordmark: WORDMARK.trim_end(),
        theme_script: THEME_SCRIPT,
        email: viewer.as_ref().map(|v| v.email),
        csrf: viewer.as_ref().map(|v| v.csrf),
        menu,
        root_menu,
        home: if is_root {
            super::ROOT_HOME
        } else {
            super::OVERVIEW_PATH
        },
        groups,
        body,
    };
    Html(render(&base))
}

/// Renders a template; templates only fail when a value's `Display` fails,
/// which ours never do.
pub fn render<T: Template>(template: &T) -> String {
    template.render().expect("template renders")
}

/// The inline `<head>` script: applies a stored theme before the first paint
/// (no flash of the wrong theme) and handles the toggle. Its hash goes into
/// the Content-Security-Policy, so it is defined once, here.
pub const THEME_SCRIPT: &str = r#"(function () {
  var root = document.documentElement, key = "tivio-theme";
  try {
    var stored = localStorage.getItem(key);
    if (stored === "light" || stored === "dark") root.setAttribute("data-theme", stored);
  } catch (e) {}
  document.addEventListener("click", function (event) {
    var button = event.target.closest && event.target.closest("[data-theme-toggle]");
    if (!button) return;
    var current = root.getAttribute("data-theme") ||
      (window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
    var next = current === "dark" ? "light" : "dark";
    root.setAttribute("data-theme", next);
    try { localStorage.setItem(key, next); } catch (e) {}
  });
})();"#;

/// Content-Security-Policy of all pages. htmx runs with `allowEval` and
/// `includeIndicatorStyles` off (see `base.html`), so it needs no
/// `unsafe-eval` and no inline styles.
///
/// Images: catalog avatars are same-origin (`'self'`); an own avatar URL is
/// an `https:` image on any host, which the apps show too. Images cannot run
/// script, Tivio never fetches those URLs itself, `Referrer-Policy:
/// same-origin` (and `referrerpolicy="no-referrer"` on the tag) keeps the
/// page address from those hosts; plain `http:` stays blocked.
pub static CONTENT_SECURITY_POLICY: LazyLock<String> = LazyLock::new(|| {
    let hash = STANDARD.encode(Sha256::digest(THEME_SCRIPT.as_bytes()));
    format!(
        "default-src 'self'; script-src 'self' 'sha256-{hash}'; style-src 'self';          img-src 'self' data: https:; font-src 'self'; frame-ancestors 'none';          base-uri 'none'; form-action 'self'"
    )
});

/// Security headers for every page response under `/manage`.
pub async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    let csp = HeaderValue::from_str(&CONTENT_SECURITY_POLICY).expect("CSP is ASCII");
    headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.append(header::VARY, HeaderValue::from_static("Accept-Language"));
    response
}

#[cfg(test)]
mod tests {
    use super::WORDMARK;

    /// The strokes of the wordmark stay inside its box with room to spare:
    /// the „o“ (centre 55.5, radius 6.5, stroke 4) ends at 64, the box at
    /// 65; the bar of the „t“ starts at 0, the box at -1. Touching the edge
    /// clipped the „o“ at fractional widths.
    #[test]
    fn wordmark_keeps_a_margin() {
        assert!(
            WORDMARK.contains(r#"viewBox="-1 0 66 28" width="66" height="28""#),
            "{WORDMARK}"
        );
        assert!(WORDMARK.contains(r#"<circle cx="55.5" cy="17.5" r="6.5"/>"#));
        assert!(WORDMARK.contains(r#"stroke-width="4""#));
    }
}
