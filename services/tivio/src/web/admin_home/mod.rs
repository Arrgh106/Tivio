//! Root's page "Startseite" (administration): what the apps show on their
//! home screen, in three tabs, each its own address (they work without
//! script):
//!
//! - "Reihen" ([`rows`], [`HOME_PATH`]): the catalog rows
//!   (`tivio.catalog_rows`), their source and filters;
//! - "Sammlungen" ([`collections`], [`COLLECTIONS_PATH`]): the seasonal
//!   collections and their folders;
//! - "Ohne Freigabe" ([`ratings`], [`RATINGS_PATH`]): titles left out of
//!   age-filtered rows for want of any rating, and Root's own ratings.
//!
//! The page replaces "Kataloge" and "Sammlungen"; their old addresses lead
//! to the new tabs. Root only ([`Admin`]): `404` for user sessions.

use std::time::{Duration, Instant};

use askama::Template;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Router, extract::Request};
use serde_json::Value;

use super::admin::Admin;
use crate::AppState;
use crate::home_source::{self, ListProvider};
use crate::i18n::Texts;
use crate::lists::{self, ListError};
use crate::tmdb_discover::Kind;

pub mod collections;
pub(crate) mod filter_form;
pub mod ratings;
pub mod rows;

/// The tab "Reihen" (and the page's address).
pub const HOME_PATH: &str = "/manage/verwaltung/startseite";
/// The tab "Sammlungen".
pub const COLLECTIONS_PATH: &str = "/manage/verwaltung/startseite/sammlungen";
/// The tab "Ohne Freigabe".
pub const RATINGS_PATH: &str = "/manage/verwaltung/startseite/ohne-freigabe";
/// The former page "Kataloge" (leads to "Reihen").
pub const OLD_CATALOGS_PATH: &str = "/manage/verwaltung/kataloge";
/// The former page "Sammlungen" (leads to the tab "Sammlungen").
pub const OLD_COLLECTIONS_PATH: &str = "/manage/verwaltung/sammlungen";
/// Where the keys for lists are entered.
pub const ACCESS_PATH: &str = "/manage/verwaltung/integrationen#zugaenge";

/// How long saving a list address waits for the list.
const LIST_CHECK_WAIT: Duration = Duration::from_secs(6);
/// How long a preview waits for its titles.
const PREVIEW_WAIT: Duration = Duration::from_secs(10);
/// Titles of a preview.
const PREVIEW_TITLES: usize = 20;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(rows::routes())
        .merge(collections::routes())
        .merge(ratings::routes())
        .route(OLD_CATALOGS_PATH, get(old_catalogs).post(old_catalogs))
        .route(
            OLD_COLLECTIONS_PATH,
            get(old_collections).post(old_collections),
        )
}

/// The old address of "Kataloge": `308` to "Reihen" (with the query) for a
/// page request, `303` for a form sent there (nothing is written).
async fn old_catalogs(Admin(_): Admin, request: Request) -> Response {
    moved(request.method(), request.uri(), HOME_PATH)
}

/// The old address of "Sammlungen": to the tab "Sammlungen".
async fn old_collections(Admin(_): Admin, request: Request) -> Response {
    moved(request.method(), request.uri(), COLLECTIONS_PATH)
}

fn moved(method: &axum::http::Method, uri: &Uri, to: &str) -> Response {
    if method == axum::http::Method::GET || method == axum::http::Method::HEAD {
        let location = match uri.query() {
            Some(query) if !query.is_empty() => format!("{to}?{query}"),
            _ => to.to_owned(),
        };
        (
            StatusCode::PERMANENT_REDIRECT,
            [(header::LOCATION, location)],
        )
            .into_response()
    } else {
        (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_owned())]).into_response()
    }
}

// --- Tabs ------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Rows,
    Collections,
    Ratings,
}

pub(crate) struct TabView {
    href: &'static str,
    label: &'static str,
    active: bool,
    /// The count shown on the tab (titles without a rating).
    badge: Option<usize>,
}

/// The page head with the three tabs, `active` marked.
#[derive(Template)]
#[template(path = "admin_home_head.html")]
pub(crate) struct Head {
    t: &'static Texts,
    tabs: Vec<TabView>,
}

pub(crate) fn head(t: &'static Texts, active: Tab) -> String {
    let unrated = crate::title_facts::unrated().len();
    let tabs = [
        (Tab::Rows, HOME_PATH, t.home_tab_rows, None),
        (
            Tab::Collections,
            COLLECTIONS_PATH,
            t.home_tab_collections,
            None,
        ),
        (
            Tab::Ratings,
            RATINGS_PATH,
            t.home_tab_ratings,
            Some(unrated).filter(|n| *n > 0),
        ),
    ]
    .into_iter()
    .map(|(tab, href, label, badge)| TabView {
        href,
        label,
        active: tab == active,
        badge,
    })
    .collect();
    super::layout::render(&Head { t, tabs })
}

// --- Shared form helpers -----------------------------------------------------------

pub(crate) fn form_value<'a>(form: &'a [(String, String)], name: &str) -> Option<&'a str> {
    form.iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn form_has(form: &[(String, String)], name: &str) -> bool {
    form.iter().any(|(n, _)| n == name)
}

/// What a list row or folder shows: movies, series, both as two rows
/// (`split`, not stored: two rows are made), or both in one (`mixed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KindChoice {
    Movie,
    Series,
    Split,
    Mixed,
}

impl KindChoice {
    pub(crate) fn parse(value: &str) -> Option<KindChoice> {
        Some(match value {
            "movie" => KindChoice::Movie,
            "series" => KindChoice::Series,
            "split" => KindChoice::Split,
            "mixed" => KindChoice::Mixed,
            _ => return None,
        })
    }
}

/// A list address checked at its provider.
pub(crate) struct CheckedList {
    pub provider: ListProvider,
    pub id: String,
    pub url: String,
    pub name: String,
}

impl CheckedList {
    /// The source as stored.
    pub(crate) fn source(&self) -> home_source::Source {
        home_source::Source::List {
            provider: self.provider,
            id: self.id.clone(),
            url: self.url.clone(),
            name: self.name.clone(),
        }
    }
}

/// The marks of the list providers, inline (they take the text colour).
const MDBLIST_LOGO: &str = include_str!("../../../assets/logos/mdblist.svg");
const TRAKT_LOGO: &str = include_str!("../../../assets/logos/trakt.svg");

/// The mark of a card's source as HTML: the list's provider, else TMDB
/// (templates and rules). TMDB's own colours come as an image file (its SVG
/// has ids, which inline copies would repeat on the page).
pub(crate) fn source_logo(provider: Option<ListProvider>) -> String {
    match provider {
        Some(ListProvider::Mdblist) => MDBLIST_LOGO.to_owned(),
        Some(ListProvider::Trakt) => TRAKT_LOGO.to_owned(),
        Some(ListProvider::Tmdb) | None => format!(
            r#"<img class="home-logo" src="{}/logos/tmdb.svg" alt="" width="80" height="16">"#,
            super::STATIC_PREFIX
        ),
    }
}

/// The provider's name as shown.
pub(crate) fn provider_label(provider: ListProvider) -> &'static str {
    match provider {
        ListProvider::Mdblist => "MDBList",
        ListProvider::Trakt => "Trakt",
        ListProvider::Tmdb => "TMDB",
    }
}

/// Checks a list address: known form, reachable within [`LIST_CHECK_WAIT`],
/// not empty, and holding titles of `kind`. `Err` is the message to show.
pub(crate) async fn check_list(
    state: &AppState,
    t: &'static Texts,
    url: &str,
    kind: KindChoice,
) -> Result<CheckedList, &'static str> {
    let url = url.trim();
    if url.is_empty() {
        return Err(t.home_list_err_missing);
    }
    let (provider, id) = home_source::parse_list_url(url).ok_or(t.home_list_err_url)?;
    let deadline = Instant::now() + LIST_CHECK_WAIT;
    let page = lists::fetch(state, provider, &id, deadline)
        .await
        .map_err(|e| match (e, provider) {
            (ListError::NoAccess, ListProvider::Mdblist) => t.home_list_err_access_mdblist,
            (ListError::NoAccess, ListProvider::Trakt) => t.home_list_err_access_trakt,
            (ListError::NoAccess, ListProvider::Tmdb) => t.home_list_err_access_tmdb,
            (ListError::NotFound, _) => t.home_list_err_not_found,
            (ListError::Unreachable, _) => t.home_list_err_unreachable,
        })?;
    if page.items.is_empty() {
        return Err(t.home_list_err_empty);
    }
    let movies = page.items.iter().filter(|i| i.kind == Kind::Movie).count();
    let series = page.items.len() - movies;
    match kind {
        KindChoice::Movie if movies == 0 => return Err(t.home_list_err_no_movies),
        KindChoice::Series if series == 0 => return Err(t.home_list_err_no_series),
        KindChoice::Split if movies == 0 => return Err(t.home_list_err_no_movies),
        KindChoice::Split if series == 0 => return Err(t.home_list_err_no_series),
        _ => {}
    }
    let url: String = url.chars().take(500).collect();
    Ok(CheckedList {
        provider,
        id,
        url,
        name: page
            .name
            .chars()
            .take(100)
            .collect::<String>()
            .trim()
            .to_owned(),
    })
}

/// The hints for lists whose provider lacks its key: (provider, message).
pub(crate) async fn missing_access(
    state: &AppState,
    t: &'static Texts,
) -> Vec<(ListProvider, &'static str)> {
    let (mdblist, trakt) = tokio::join!(
        lists::has_key(state, ListProvider::Mdblist),
        lists::has_key(state, ListProvider::Trakt),
    );
    let mut missing = Vec::new();
    if !mdblist {
        missing.push((ListProvider::Mdblist, t.home_access_mdblist));
    }
    if !trakt {
        missing.push((ListProvider::Trakt, t.home_access_trakt));
    }
    missing
}

/// One title of a preview.
pub(crate) struct PreviewItem {
    pub name: String,
    /// Year, and for a mixed list the kind ("1999 · Serie").
    pub detail: String,
}

/// The first [`PREVIEW_TITLES`] titles of a catalog answer (`{"metas":
/// [...]}`) built within [`PREVIEW_WAIT`]; `None` when it took too long.
pub(crate) async fn preview<F>(t: &'static Texts, mixed: bool, build: F) -> Option<Vec<PreviewItem>>
where
    F: std::future::Future<Output = Value>,
{
    let page = tokio::time::timeout(PREVIEW_WAIT, build).await.ok()?;
    Some(
        page.get("metas")
            .and_then(Value::as_array)
            .map(|metas| {
                metas
                    .iter()
                    .take(PREVIEW_TITLES)
                    .filter_map(|m| {
                        let name = m.get("name")?.as_str()?.to_owned();
                        let mut detail: Vec<&str> = Vec::new();
                        if let Some(year) = m.get("releaseInfo").and_then(Value::as_str)
                            && !year.is_empty()
                        {
                            detail.push(year);
                        }
                        if mixed {
                            detail.push(match m.get("type").and_then(Value::as_str) {
                                Some("series") => t.home_kind_one_series,
                                _ => t.home_kind_one_movie,
                            });
                        }
                        Some(PreviewItem {
                            name,
                            detail: detail.join(" · "),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    )
}
