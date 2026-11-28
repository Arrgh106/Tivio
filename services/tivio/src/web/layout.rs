//! The page frame: floating navigation pill, sidebar for signed-in accounts,
//! theme handling and the static assets.

use std::sync::LazyLock;

use askama::Template;
use axum::http::{HeaderValue, header};
use axum::response::{Html, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use super::STATIC_PREFIX;
use crate::db::Actor;
use crate::i18n::{Lang, Texts};

/// Sidebar entries; the current one is highlighted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Overview,
    Profiles,
    Plugins,
    Addons,
    Progress,
    Library,
    Collections,
    Watched,
    TvSettings,
    MobileSettings,
    Sources,
    AdminAccounts,
    AdminSubmissions,
    AdminSources,
    AdminAudit,
    Devices,
    Advanced,
    Password,
}

/// The signed-in account a page is rendered for.
pub struct Viewer<'a> {
    pub actor: &'a Actor,
    /// Shown in the navigation; may be empty.
    pub email: &'a str,
    /// For the logout form and htmx requests.
    pub csrf: &'a str,
    pub active: Nav,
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

fn groups(t: &'static Texts, is_admin: bool, active: Nav) -> Vec<NavGroup> {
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
    let mut groups = vec![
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
                link(Nav::Plugins, "/manage/plugins", t.nav_plugins),
                link(Nav::Addons, "/manage/addons", t.nav_addons),
                link(Nav::Progress, "/manage/fortschritt", t.nav_progress),
                link(Nav::Library, "/manage/bibliothek", t.nav_library),
                link(Nav::Collections, "/manage/sammlungen", t.nav_collections),
                link(Nav::Watched, "/manage/gesehen", t.nav_watched),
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
    ];
    if is_admin {
        groups.push(NavGroup {
            id: "admin",
            label: t.group_admin,
            links: vec![
                link(
                    Nav::AdminAccounts,
                    "/manage/verwaltung",
                    t.nav_admin_accounts,
                ),
                link(
                    Nav::AdminSubmissions,
                    "/manage/verwaltung/einreichungen",
                    t.nav_admin_submissions,
                ),
                link(
                    Nav::AdminSources,
                    "/manage/verwaltung/quellen",
                    t.nav_admin_sources,
                ),
                link(
                    Nav::AdminAudit,
                    "/manage/verwaltung/protokoll",
                    t.nav_admin_audit,
                ),
            ],
        });
    }
    groups.push(NavGroup {
        id: "account",
        label: t.group_account,
        links: vec![
            link(Nav::Devices, "/manage/geraete", t.nav_devices),
            link(Nav::Advanced, "/manage/erweitert", t.nav_advanced),
            link(Nav::Password, "/manage/konto/passwort", t.nav_password),
        ],
    });
    groups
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
    /// Whether the overview (the "Konto" pill) is the current page.
    account_current: bool,
    /// `Some` for signed-in pages.
    email: Option<&'a str>,
    csrf: Option<&'a str>,
    /// First letter of the e-mail for the account chip in the pill.
    email_initial: String,
    groups: Vec<NavGroup>,
    /// Label of the current section, shown next to the menu button on
    /// narrow screens (falls back to the page title).
    current_label: &'a str,
    body: String,
}

/// The Tivio wordmark, inlined so it takes the text colour.
const WORDMARK: &str = include_str!("../../assets/tivio-wordmark.svg");

/// A complete HTML page around `body` (already rendered, trusted HTML).
/// Without a viewer: the anonymous frame of the login page.
pub fn page(lang: Lang, title: &str, viewer: Option<Viewer<'_>>, body: String) -> Html<String> {
    let t = lang.texts();
    let groups = viewer
        .as_ref()
        .map(|v| groups(t, v.actor.is_admin, v.active))
        .unwrap_or_default();
    let current_label = groups
        .iter()
        .flat_map(|g| &g.links)
        .find(|l| l.active)
        .map_or(title, |l| l.label);
    let email_initial = viewer
        .as_ref()
        .and_then(|v| v.email.chars().next())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    let base = Base {
        t,
        title,
        static_prefix: STATIC_PREFIX,
        asset_version: super::asset_version(),
        wordmark: WORDMARK.trim_end(),
        theme_script: THEME_SCRIPT,
        account_current: viewer.as_ref().is_some_and(|v| v.active == Nav::Overview),
        email: viewer.as_ref().map(|v| v.email),
        csrf: viewer.as_ref().map(|v| v.csrf),
        email_initial,
        groups,
        current_label,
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
