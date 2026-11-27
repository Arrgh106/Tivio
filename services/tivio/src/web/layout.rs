//! The page frame: floating navigation pill, sidebar for signed-in accounts,
//! theme handling and the static assets.

use askama::Template;
use axum::response::Html;

use super::STATIC_PREFIX;
use crate::db::Actor;
use crate::i18n::{Lang, Texts};

/// Sidebar entries; the current one is highlighted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Overview,
    Profiles,
    Sources,
    Offers,
    AdminAccounts,
    AdminSources,
    AdminAudit,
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
        NavGroup {
            id: "sources",
            label: t.group_sources,
            links: vec![
                link(Nav::Sources, "/manage/quellen", t.nav_sources),
                link(Nav::Offers, "/manage/angebote", t.nav_offers),
            ],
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
    groups
}

#[derive(Template)]
#[template(path = "base.html")]
struct Base<'a> {
    t: &'static Texts,
    title: &'a str,
    static_prefix: &'static str,
    wordmark: &'static str,
    /// `Some` for signed-in pages.
    email: Option<&'a str>,
    csrf: Option<&'a str>,
    groups: Vec<NavGroup>,
    body: String,
}

/// The Tivio wordmark, inlined so it takes the text colour.
const WORDMARK: &str = include_str!("../../assets/tivio-wordmark.svg");

/// A complete HTML page around `body` (already rendered, trusted HTML).
/// Without a viewer: the anonymous frame of the login page.
pub fn page(lang: Lang, title: &str, viewer: Option<Viewer<'_>>, body: String) -> Html<String> {
    let t = lang.texts();
    let base = Base {
        t,
        title,
        static_prefix: STATIC_PREFIX,
        wordmark: WORDMARK.trim_end(),
        email: viewer.as_ref().map(|v| v.email),
        csrf: viewer.as_ref().map(|v| v.csrf),
        groups: viewer
            .as_ref()
            .map(|v| groups(t, v.actor.is_admin, v.active))
            .unwrap_or_default(),
        body,
    };
    Html(render(&base))
}

/// Renders a template; templates only fail when a value's `Display` fails,
/// which ours never do.
pub fn render<T: Template>(template: &T) -> String {
    template.render().expect("template renders")
}
