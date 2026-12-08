//! The tab "Reihen" of Root's page "Startseite" ([`HOME_PATH`]): the rows of
//! the add-on's home screen ([`crate::catalog`], table `tivio.catalog_rows`).
//!
//! Every row is a card that folds (closed unless it matters): name, switch,
//! source, kind and filters ([`super::filter_form`]), a preview of its first
//! titles. Builtin rows keep their TMDB source (only the filters change);
//! a list row's address can be changed. One form holds every card and saves
//! through the bar of unsaved changes (`settings-form.js`; without script it
//! has a save button of its own). The buttons "preview", "up", "down" and
//! "delete" of a row submit the same form: the edits are saved first, then
//! the step is taken, so nothing typed is lost. Builtin rows cannot be
//! deleted (only switched off).
//!
//! A second form adds a row: from a TMDB template (`year` from/to,
//! `language`, `provider` (the server's country) or `genre`) for movies or series, or
//! from a list address (MDBList, Trakt, TMDB) for movies, series, both as
//! two rows ("… (Filme)", "… (Serien)") or both in one (mixed). A list is
//! checked when it is saved: reachable within a few seconds, not empty,
//! holding titles of the chosen kind.
//!
//! The rows are listed in cards by kind (movies, series, mixed), each in its
//! own order; the arrows move a row within its kind. Deleting asks first
//! (`confirm()` with script, else a confirmation step on the page).
//!
//! Every change drops the cached pages of its row and has an audit entry
//! (`catalog_row.update`, `.create`, `.delete`; target `catalog_row:{id}`).
//! Nothing is written unless the whole request is valid; an invalid request
//! shows the page again (status 400) with a message and the entered values.
//! Root only ([`Admin`]): `404` for user sessions.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::filter_form::{self, FilterView, Shape};
use super::{
    CheckedList, HOME_PATH, KindChoice, PreviewItem, Tab, check_list, form_has, form_value,
};
use crate::AppState;
use crate::catalog::{self, CatalogRow};
use crate::db;
use crate::home_source::{Filters, Source};
use crate::i18n::{Lang, Texts};
use crate::tmdb_discover::{self as discover, Kind};
use crate::web::admin::{Admin, internal};
use crate::web::layout::{self, Nav};
use crate::web::sources::see_other;
use crate::web::{STATIC_PREFIX, asset_version};

/// Rows a save may carry at most.
const MAX_ROWS: usize = 200;
/// Rows the page allows at most (adding stops there).
const MAX_TOTAL_ROWS: usize = 100;
/// Longest row name (characters; the table allows the same).
const MAX_NAME_CHARS: usize = 100;
/// Years a year row accepts.
const YEARS: std::ops::RangeInclusive<u16> = 1900..=2100;
const AUDIT_UPDATE: &str = "catalog_row.update";
const AUDIT_CREATE: &str = "catalog_row.create";
const AUDIT_DELETE: &str = "catalog_row.delete";

pub fn routes() -> Router<AppState> {
    Router::new().route(HOME_PATH, get(page).post(save))
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    /// What the request this page follows did: `saved`, `moved`, `added`,
    /// `added_two`, `deleted`.
    #[serde(default)]
    hinweis: String,
    #[serde(default)]
    n: Option<u32>,
    /// The row whose preview to show.
    #[serde(default)]
    vorschau: String,
    /// The row to show open.
    #[serde(default)]
    offen: String,
    /// A row whose stored settings could not be read (its edits were not
    /// saved).
    #[serde(default)]
    unlesbar: String,
}

/// A list row's source as shown.
struct ListView {
    provider: &'static str,
    name: String,
    /// The address field's value.
    url: String,
    /// The stored address (a link to the list).
    link: String,
    /// The provider lacks its key.
    access_hint: Option<&'static str>,
}

struct RowView {
    /// The source's mark (trusted HTML, see [`super::source_logo`]).
    logo: String,
    /// The stored source or filters cannot be read (edits are not saved).
    unreadable: bool,
    id: String,
    /// The stored name (the card's head).
    heading: String,
    /// The name field's value.
    name: String,
    enabled: bool,
    builtin: bool,
    open: bool,
    /// "TMDB · Im Trend · Standard · Keine Filter · an".
    summary: String,
    kind_label: &'static str,
    mixed: bool,
    /// "TMDB-Vorlage „Jahr“ · 1990–1999".
    source_label: String,
    list: Option<ListView>,
    filters: FilterView,
    first: bool,
    last: bool,
    /// Question of the delete confirmation.
    confirm: String,
    preview_shown: bool,
    /// The preview took too long.
    preview_late: bool,
    preview: Vec<PreviewItem>,
}

/// One card: the rows of a kind.
struct RowGroup {
    id: &'static str,
    title: &'static str,
    rows: Vec<RowView>,
}

struct OptionView {
    value: String,
    label: String,
    selected: bool,
}

struct GroupView {
    label: &'static str,
    options: Vec<OptionView>,
}

/// The values of the add form (kept when it is shown again).
#[derive(Default)]
struct AddValues {
    name: String,
    kind: String,
    template: String,
    year_from: String,
    year_to: String,
    language: String,
    provider: String,
    genre: String,
    url: String,
}

impl AddValues {
    fn from_form(form: &[(String, String)]) -> Self {
        let get = |name: &str| form_value(form, name).unwrap_or_default().to_owned();
        let or = |value: String, default: &str| {
            if value.is_empty() {
                default.to_owned()
            } else {
                value
            }
        };
        AddValues {
            name: get("name"),
            kind: or(get("kind"), "movie"),
            template: or(get("template"), "list"),
            year_from: get("year_from"),
            year_to: get("year_to"),
            language: get("language"),
            provider: get("provider"),
            genre: get("genre"),
            url: get("url"),
        }
    }
}

/// A delete waiting for its confirmation (the no-script step).
struct ConfirmView {
    id: String,
    message: String,
}

#[derive(Template)]
#[template(path = "admin_home_rows.html")]
struct RowsTemplate<'a> {
    t: &'static Texts,
    head: String,
    csrf: &'a str,
    action: &'static str,
    static_prefix: &'static str,
    asset_version: &'static str,
    groups: Vec<RowGroup>,
    providers: Vec<GroupView>,
    genres: Vec<GroupView>,
    add: AddValues,
    /// A TMDB list could not be read.
    lists_unavailable: bool,
    can_add: bool,
    notice: Option<String>,
    error: Option<&'static str>,
    confirm: Option<ConfirmView>,
    /// The rows' form shows values of a refused request.
    refused: bool,
    /// Providers whose key is missing.
    access_hints: Vec<&'static str>,
    access_path: &'static str,
    /// "Nur für die Vorlage …" per field of the add form.
    hint_year: String,
    hint_language: String,
    hint_provider: String,
    hint_genre: String,
    hint_list: String,
}

/// What a page shows besides the rows.
#[derive(Default)]
struct View<'a> {
    notice: Option<String>,
    error: Option<&'static str>,
    add: AddValues,
    /// The submitted form of a refused request: its edits stay on the page.
    submitted: Option<&'a [(String, String)]>,
    confirm: Option<String>,
    status: Option<StatusCode>,
    preview: Option<String>,
    /// Rows shown open (the rest is folded).
    open: Vec<String>,
}

/// The TMDB lists (providers, genres) of both kinds.
struct TmdbLists {
    providers: HashMap<&'static str, Vec<(u32, String)>>,
    genres: HashMap<&'static str, Vec<(u32, String)>>,
    /// Some list could not be read.
    incomplete: bool,
}

impl TmdbLists {
    /// The genres a row of `kind` can filter by (both lists for a mixed row).
    fn genres_of(&self, kind: &str) -> Option<Vec<(u32, String)>> {
        if kind != "mixed" {
            return self.genres.get(kind).cloned();
        }
        let mut all: Vec<(u32, String)> = Vec::new();
        for kind in ["movie", "series"] {
            for (id, name) in self.genres.get(kind)? {
                if !all.iter().any(|(i, _)| i == id) {
                    all.push((*id, name.clone()));
                }
            }
        }
        Some(all)
    }
}

const KINDS: [Kind; 2] = [Kind::Movie, Kind::Series];

/// The four lists at once (each cached, a failure for two minutes, see
/// [`discover::providers`]), so a slow TMDB costs one wait, not four.
async fn tmdb_lists(state: &AppState, lang: &str) -> TmdbLists {
    let mut lists = TmdbLists {
        providers: HashMap::new(),
        genres: HashMap::new(),
        incomplete: false,
    };
    let [movie, series] = KINDS;
    let (movie_providers, series_providers, movie_genres, series_genres) = tokio::join!(
        discover::providers(state, movie),
        discover::providers(state, series),
        discover::genres(state, movie, lang),
        discover::genres(state, series, lang),
    );
    for (kind, list) in [(movie, movie_providers), (series, series_providers)] {
        match list {
            Ok(list) => {
                lists.providers.insert(kind.as_stremio(), list);
            }
            Err(e) => {
                tracing::debug!(error = %e, "Startseite: Anbieter nicht lesbar");
                lists.incomplete = true;
            }
        }
    }
    for (kind, list) in [(movie, movie_genres), (series, series_genres)] {
        match list {
            Ok(list) => {
                lists.genres.insert(kind.as_stremio(), list);
            }
            Err(e) => {
                tracing::debug!(error = %e, "Startseite: Genres nicht lesbar");
                lists.incomplete = true;
            }
        }
    }
    lists
}

fn only_for(t: &'static Texts, template: &str) -> String {
    t.catalogs_only_for.replace("{template}", template)
}

fn kind_label(t: &'static Texts, kind: &str) -> &'static str {
    match kind {
        "series" => t.catalogs_kind_series,
        "mixed" => t.home_kind_mixed,
        _ => t.catalogs_kind_movie,
    }
}

fn template_label(t: &'static Texts, template: &str) -> &'static str {
    match template {
        "trending" => t.catalogs_tpl_trending,
        "popular" => t.catalogs_tpl_popular,
        "now_playing" => t.catalogs_tpl_now_playing,
        "upcoming" => t.catalogs_tpl_upcoming,
        "top_rated" => t.catalogs_tpl_top_rated,
        "airing_today" => t.catalogs_tpl_airing_today,
        "on_the_air" => t.catalogs_tpl_on_the_air,
        "year" => t.catalogs_tpl_year,
        "language" => t.catalogs_tpl_language,
        "provider" => t.catalogs_tpl_provider,
        "list" => t.home_source_list,
        _ => t.catalogs_tpl_genre,
    }
}

/// Whether a row's TMDB template is a discover query (its order can be set).
fn is_discover(template: &str) -> bool {
    matches!(template, "year" | "language" | "provider" | "genre")
}

/// The filter fields a row offers.
fn shape_of(row: &CatalogRow) -> Shape {
    Shape {
        release: row.kind != "series",
        sort: is_discover(&row.template),
        years: true,
        genres: true,
        genres_in: true,
    }
}

/// The parameters of a row in words ("1990–1999", "ko", "Netflix").
fn detail(row: &CatalogRow, lists: &TmdbLists) -> Option<String> {
    let number = |name: &str| row.params.get(name).and_then(Value::as_u64);
    let named = |name: &str, list: &HashMap<&'static str, Vec<(u32, String)>>| {
        let names: Vec<String> = row
            .params
            .get(name)
            .and_then(Value::as_array)?
            .iter()
            .filter_map(Value::as_u64)
            .map(|id| {
                list.get(row.kind.as_str())
                    .and_then(|l| l.iter().find(|(i, _)| u64::from(*i) == id))
                    .map_or_else(|| format!("#{id}"), |(_, n)| n.clone())
            })
            .collect();
        (!names.is_empty()).then(|| names.join(", "))
    };
    match row.template.as_str() {
        "year" => match (number("year_from"), number("year_to")) {
            (Some(a), Some(b)) => Some(format!("{a}–{b}")),
            (Some(a), None) => Some(format!("{a}–")),
            (None, Some(b)) => Some(format!("–{b}")),
            (None, None) => None,
        },
        "language" => row
            .params
            .get("language")
            .and_then(Value::as_str)
            .map(str::to_owned),
        "provider" => named("providers", &lists.providers),
        "genre" => named("genres", &lists.genres),
        _ => None,
    }
}

fn groups_of(
    t: &'static Texts,
    lists: &HashMap<&'static str, Vec<(u32, String)>>,
    selected: &str,
) -> Vec<GroupView> {
    KINDS
        .iter()
        .filter_map(|kind| {
            let key = kind.as_stremio();
            let list = lists.get(key)?;
            Some(GroupView {
                label: kind_label(t, key),
                options: list
                    .iter()
                    .map(|(id, name)| {
                        let value = format!("{key}:{id}");
                        OptionView {
                            selected: value == selected,
                            value,
                            label: name.clone(),
                        }
                    })
                    .collect(),
            })
        })
        .collect()
}

async fn page(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Query(params): Query<PageQuery>,
) -> Response {
    let t = lang.texts();
    let notice = match params.hinweis.as_str() {
        "saved" => Some(match params.n.unwrap_or(0) {
            0 => t.catalogs_unchanged.to_owned(),
            n => t.catalogs_saved.replace("{n}", &n.to_string()),
        }),
        "moved" => Some(t.catalogs_moved.to_owned()),
        "added" => Some(t.catalogs_added.to_owned()),
        "added_two" => Some(t.home_added_two.to_owned()),
        "deleted" => Some(t.catalogs_deleted.to_owned()),
        _ => None,
    };
    let error = (!params.unlesbar.is_empty()).then_some(t.home_err_unreadable);
    let open: Vec<String> = [&params.offen, &params.vorschau, &params.unlesbar]
        .into_iter()
        .filter(|id| !id.is_empty())
        .cloned()
        .collect();
    render(
        &state,
        lang,
        &root,
        View {
            notice,
            error,
            preview: Some(params.vorschau).filter(|v| !v.is_empty()),
            open,
            ..View::default()
        },
    )
    .await
}

/// The page with `view`.
async fn render(state: &AppState, lang: Lang, root: &crate::web::Root, view: View<'_>) -> Response {
    let t = lang.texts();
    let rows = match catalog::rows(&state.db).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let tmdb_lang = discover::central_language(state).await;
    let (lists, missing, ratings) = tokio::join!(
        tmdb_lists(state, &tmdb_lang),
        super::missing_access(state, t),
        filter_form::Ratings::load(state)
    );
    let count = rows.len();
    let form = view.submitted;
    let submitted = |id: &str| form.filter(|f| f.iter().any(|(n, v)| n == "row" && v == id));
    let mut groups = Vec::new();
    for (kind, title) in [
        ("movie", t.catalogs_kind_movie),
        ("series", t.catalogs_kind_series),
        ("mixed", t.home_kind_mixed),
    ] {
        let of_kind: Vec<&CatalogRow> = rows.iter().filter(|r| r.kind == kind).collect();
        if of_kind.is_empty() && kind == "mixed" {
            continue;
        }
        let last = of_kind.len().saturating_sub(1);
        let mut views = Vec::new();
        for (i, row) in of_kind.iter().enumerate() {
            let sent = submitted(&row.id);
            let stored_filters = row.home_filters().unwrap_or_default();
            let genres = lists.genres_of(&row.kind);
            let filters = filter_form::view(
                t,
                &row.id,
                &stored_filters,
                shape_of(row),
                genres.as_deref(),
                sent,
                &ratings,
                ratings.of_card(&row.kind),
            );
            let list = match row.home_source() {
                Ok(Source::List {
                    provider,
                    url,
                    name,
                    ..
                }) => Some(ListView {
                    provider: super::provider_label(provider),
                    name,
                    url: match sent {
                        Some(f) => form_value(f, &format!("url:{}", row.id))
                            .unwrap_or(&url)
                            .to_owned(),
                        None => url.clone(),
                    },
                    link: if url.starts_with("http") {
                        url
                    } else {
                        format!("https://{url}")
                    },
                    access_hint: missing
                        .iter()
                        .find(|(p, _)| *p == provider)
                        .map(|(_, m)| *m),
                }),
                _ => None,
            };
            let mut source_label = match &list {
                Some(l) => format!("{} · {}", t.home_source_list, l.provider),
                None => format!(
                    "{} „{}“",
                    t.home_source_tmdb,
                    template_label(t, &row.template)
                ),
            };
            if let Some(detail) = detail(row, &lists) {
                source_label.push_str(" · ");
                source_label.push_str(&detail);
            }
            let mut summary = match &list {
                Some(l) if !l.name.is_empty() => format!("{} · {}", l.provider, l.name),
                Some(l) => l.provider.to_owned(),
                None => format!("TMDB · {}", template_label(t, &row.template)),
            };
            if row.builtin {
                summary.push_str(" · ");
                summary.push_str(t.catalogs_builtin);
            }
            summary.push_str(" · ");
            summary.push_str(&filters.summary);
            summary.push_str(" · ");
            summary.push_str(if row.enabled {
                t.settings_switch_on
            } else {
                t.settings_switch_off
            });
            let (name, enabled) = match sent {
                Some(f) => (
                    form_value(f, &format!("name:{}", row.id))
                        .unwrap_or_default()
                        .to_owned(),
                    form_has(f, &format!("on:{}", row.id)),
                ),
                None => (row.name.clone(), row.enabled),
            };
            let preview_asked = view.preview.as_deref() == Some(row.id.as_str());
            let preview = if preview_asked {
                super::preview(
                    t,
                    row.kind == "mixed",
                    catalog::page_at(state, row, 0, None, &tmdb_lang, Instant::now()),
                )
                .await
            } else {
                None
            };
            let logo = super::source_logo(match row.home_source() {
                Ok(Source::List { provider, .. }) => Some(provider),
                _ => None,
            });
            views.push(RowView {
                logo,
                unreadable: row.home_filters().is_err() || row.home_source().is_err(),
                id: row.id.clone(),
                heading: row.name.clone(),
                confirm: t.catalogs_delete_confirm.replace("{name}", &row.name),
                name,
                enabled,
                builtin: row.builtin,
                open: view.open.contains(&row.id),
                summary,
                kind_label: kind_label(t, &row.kind),
                mixed: row.kind == "mixed",
                source_label,
                list,
                filters,
                first: i == 0,
                last: i == last,
                preview_shown: preview_asked,
                preview_late: preview_asked && preview.is_none(),
                preview: preview.unwrap_or_default(),
            });
        }
        groups.push(RowGroup {
            id: kind,
            title,
            rows: views,
        });
    }
    let confirm = view.confirm.as_ref().and_then(|id| {
        let row = rows.iter().find(|r| r.id == *id)?;
        Some(ConfirmView {
            id: row.id.clone(),
            message: t.catalogs_delete_confirm.replace("{name}", &row.name),
        })
    });
    let body = layout::render(&RowsTemplate {
        t,
        head: super::head(t, Tab::Rows),
        csrf: &root.csrf,
        action: HOME_PATH,
        static_prefix: STATIC_PREFIX,
        asset_version: asset_version(),
        groups,
        providers: groups_of(t, &lists.providers, &view.add.provider),
        genres: groups_of(t, &lists.genres, &view.add.genre),
        add: view.add,
        lists_unavailable: lists.incomplete,
        can_add: count < MAX_TOTAL_ROWS,
        notice: view.notice,
        error: view.error,
        confirm,
        refused: form.is_some_and(|f| !form_has(f, "aktion")),
        access_hints: missing.iter().map(|(_, m)| *m).collect(),
        access_path: super::ACCESS_PATH,
        hint_year: only_for(t, t.catalogs_tpl_year),
        hint_language: only_for(t, t.catalogs_tpl_language),
        hint_provider: only_for(t, t.catalogs_tpl_provider),
        hint_genre: only_for(t, t.catalogs_tpl_genre),
        hint_list: only_for(t, t.home_source_list),
    });
    (
        view.status.unwrap_or(StatusCode::OK),
        layout::page(
            lang,
            t.nav_admin_home,
            Some(root.viewer(Nav::AdminHome)),
            body,
        ),
    )
        .into_response()
}

/// The page again (status 400) with `error`, the entered values kept and
/// the rows in `open` shown open.
async fn refuse(
    state: &AppState,
    lang: Lang,
    root: &crate::web::Root,
    form: &[(String, String)],
    error: &'static str,
    open: Vec<String>,
) -> Response {
    render(
        state,
        lang,
        root,
        View {
            error: Some(error),
            add: AddValues::from_form(form),
            submitted: Some(form),
            status: Some(StatusCode::BAD_REQUEST),
            open,
            ..View::default()
        },
    )
    .await
}

/// A row name as stored: trimmed, 1 to [`MAX_NAME_CHARS`] characters, no
/// control characters.
fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    let ok = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control);
    ok.then(|| name.to_owned())
}

/// A submitted row, checked.
struct RowEdit<'a> {
    row: &'a CatalogRow,
    name: String,
    enabled: bool,
    filters: Filters,
    /// A new list address, checked.
    list: Option<CheckedList>,
}

async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    if form_value(&form, "aktion") == Some("hinzufuegen") {
        return add(&state, lang, &root, &form).await;
    }
    let refuse = |error, open| refuse(&state, lang, &root, &form, error, open);
    let rows = match catalog::rows(&state.db).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let stored: HashMap<&str, &CatalogRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    // The step (if any) is checked before anything is written.
    let step_move = match form_value(&form, "move") {
        None => None,
        Some(value) => match value.split_once(':') {
            Some((dir @ ("up" | "down"), id)) if stored.contains_key(id) => {
                Some((dir == "up", id.to_owned()))
            }
            Some(("up" | "down", _)) => return refuse(t.catalogs_err_row_gone, Vec::new()).await,
            _ => return refuse(t.catalogs_err_bad, Vec::new()).await,
        },
    };
    let step_delete = match form_value(&form, "delete") {
        None => None,
        Some(id) => match stored.get(id) {
            Some(row) if !row.builtin => Some(id.to_owned()),
            Some(_) => return refuse(t.catalogs_err_builtin, Vec::new()).await,
            None => return refuse(t.catalogs_err_row_gone, Vec::new()).await,
        },
    };
    let step_preview = match form_value(&form, "preview") {
        None => None,
        Some(id) if stored.contains_key(id) => Some(id.to_owned()),
        Some(_) => return refuse(t.catalogs_err_row_gone, Vec::new()).await,
    };
    // A move or a delete does not wait for an invalid edit elsewhere on the
    // form: that edit is simply not saved.
    let lenient = step_move.is_some() || step_delete.is_some();
    // The genre lists, when a submitted card carries genre filters.
    let lists = if form.iter().any(|(n, _)| n.starts_with("fgs:")) {
        let tmdb_lang = discover::central_language(&state).await;
        Some(tmdb_lists(&state, &tmdb_lang).await)
    } else {
        None
    };
    // The server's country and its age ratings (the filters' choice).
    let ratings = filter_form::Ratings::load(&state).await;
    // The submitted rows: name, switch, filters and list address.
    let mut wanted: Vec<RowEdit> = Vec::new();
    // Rows whose stored source or filters cannot be read: never overwritten
    // (not with "no filters", not with a derived source); the others save.
    let mut unreadable: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for (name, id) in &form {
        if name != "row" {
            continue;
        }
        let Some(row) = stored.get(id.as_str()) else {
            return refuse(t.catalogs_err_row_gone, Vec::new()).await;
        };
        if !seen.insert(id.as_str()) {
            continue;
        }
        if row.home_filters().is_err() || row.home_source().is_err() {
            unreadable.push(id.clone());
            continue;
        }
        let open = vec![id.clone()];
        let Some(new_name) = form_value(&form, &format!("name:{id}")).and_then(clean_name) else {
            if lenient {
                continue;
            }
            return refuse(t.catalogs_err_name, open).await;
        };
        let enabled = form_has(&form, &format!("on:{id}"));
        let stored_filters = row.home_filters().unwrap_or_default();
        let filters = if form_has(&form, &format!("ff:{id}")) {
            let genres = lists.as_ref().and_then(|l| l.genres_of(&row.kind));
            match filter_form::read(
                t,
                &form,
                id,
                &stored_filters,
                shape_of(row),
                genres.as_deref(),
                &ratings,
                ratings.of_card(&row.kind),
            ) {
                Ok(filters) => filters,
                Err(_) if lenient => continue,
                Err(message) => return refuse(message, open).await,
            }
        } else {
            stored_filters
        };
        // A changed list address is checked at its provider.
        let mut list = None;
        if let Ok(Source::List { url, .. }) = row.home_source()
            && let Some(new_url) = form_value(&form, &format!("url:{id}"))
            && new_url.trim() != url
            && !lenient
        {
            let kind = KindChoice::parse(&row.kind).unwrap_or(KindChoice::Mixed);
            match check_list(&state, t, new_url, kind).await {
                Ok(checked) => list = Some(checked),
                Err(message) => return refuse(message, open).await,
            }
        }
        wanted.push(RowEdit {
            row,
            name: new_name,
            enabled,
            filters,
            list,
        });
    }
    if wanted.len() > MAX_ROWS {
        return refuse(t.catalogs_err_bad, Vec::new()).await;
    }
    // Deleting asks first: without the confirmation nothing is written and
    // the page shows the question (script asks itself and confirms for us).
    if let Some(id) = &step_delete
        && form_value(&form, "confirmed") != Some("1")
    {
        return render(
            &state,
            lang,
            &root,
            View {
                confirm: Some(id.clone()),
                ..View::default()
            },
        )
        .await;
    }
    let mut changed = 0u32;
    for edit in wanted {
        match update_row(&state, &root, &edit).await {
            Ok(true) => changed += 1,
            Ok(false) => {}
            Err(e) => return internal(lang, e),
        }
    }
    // The first unreadable row is named to the page (shown open, with the
    // reason).
    let flag = |location: String| match unreadable.first() {
        Some(id) => {
            let (path, anchor) = location.split_once('#').unwrap_or((&location, ""));
            let anchor = if anchor.is_empty() {
                format!("row-{id}")
            } else {
                anchor.to_owned()
            };
            format!("{path}&unlesbar={id}#{anchor}")
        }
        None => location,
    };
    if let Some(id) = step_delete {
        if let Err(e) = delete_row(&state, &root, &id).await {
            return internal(lang, e);
        }
        return see_other(&flag(format!("{HOME_PATH}?hinweis=deleted")));
    }
    if let Some((up, id)) = step_move {
        return match move_row(&state, &root, &rows, &id, up).await {
            // Back to the row, so the page keeps its place.
            Ok(_) => see_other(&flag(format!("{HOME_PATH}?hinweis=moved#row-{id}"))),
            Err(e) => internal(lang, e),
        };
    }
    if let Some(id) = step_preview {
        return see_other(&flag(format!("{HOME_PATH}?vorschau={id}#row-{id}")));
    }
    see_other(&flag(format!("{HOME_PATH}?hinweis=saved&n={changed}")))
}

/// Writes a row's edits when they change it; `true` when they did.
async fn update_row(
    state: &AppState,
    root: &crate::web::Root,
    edit: &RowEdit<'_>,
) -> Result<bool, sqlx::Error> {
    let row = edit.row;
    let filters = edit.filters.to_json();
    let filters_changed = row.home_filters().map(|f| f.to_json()).ok() != Some(filters.clone());
    if row.name == edit.name
        && row.enabled == edit.enabled
        && !filters_changed
        && edit.list.is_none()
    {
        return Ok(false);
    }
    // TMDB rows keep their source; its stored copy is written along. (A row
    // whose source cannot be read never gets here, see `save`.)
    let source = match (&edit.list, row.home_source()) {
        (Some(list), _) => list.source(),
        (None, Ok(source)) => source,
        (None, Err(_)) => return Ok(false),
    };
    let id = &row.id;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE tivio.catalog_rows SET name = $2, enabled = $3, filters = $4, source = $5
          WHERE id = $1",
    )
    .bind(id)
    .bind(&edit.name)
    .bind(edit.enabled)
    .bind(&filters)
    .bind(source.to_json())
    .execute(&mut *tx)
    .await?;
    let mut details = json!({"name": edit.name, "enabled": edit.enabled});
    if filters_changed {
        details["filters"] = filters;
    }
    if edit.list.is_some() {
        details["source"] = source.to_json();
    }
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_UPDATE,
        &format!("catalog_row:{id}"),
        details,
    )
    .await
    .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    tx.commit().await?;
    catalog::forget_row(id);
    Ok(true)
}

async fn delete_row(
    state: &AppState,
    root: &crate::web::Root,
    id: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = state.db.begin().await?;
    // Builtin rows stay (the check above, again where it counts).
    let deleted = sqlx::query("DELETE FROM tivio.catalog_rows WHERE id = $1 AND NOT builtin")
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted > 0 {
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_DELETE,
            &format!("catalog_row:{id}"),
            json!({}),
        )
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    }
    tx.commit().await?;
    catalog::forget_row(id);
    Ok(())
}

/// Moves row `id` one step (`up` or down) within its kind (it trades places
/// with the neighbour of the same kind) and renumbers the rows 1..n.
/// Returns whether the order changed.
async fn move_row(
    state: &AppState,
    root: &crate::web::Root,
    rows: &[CatalogRow],
    id: &str,
    up: bool,
) -> Result<bool, sqlx::Error> {
    let mut order: Vec<&CatalogRow> = rows.iter().collect();
    let Some(at) = order.iter().position(|r| r.id == id) else {
        return Ok(false);
    };
    let kind = order[at].kind.clone();
    let same_kind = |i: &usize| order[*i].kind == kind;
    let to = if up {
        (0..at).rev().find(same_kind)
    } else {
        (at + 1..order.len()).find(same_kind)
    };
    let Some(to) = to else { return Ok(false) };
    order.swap(at, to);
    let mut tx = state.db.begin().await?;
    let mut position_of_moved = 0;
    for (i, row) in order.iter().enumerate() {
        let position = i32::try_from(i + 1).unwrap_or(i32::MAX);
        if row.id == id {
            position_of_moved = position;
        }
        if row.position != position {
            sqlx::query("UPDATE tivio.catalog_rows SET position = $2 WHERE id = $1")
                .bind(&row.id)
                .bind(position)
                .execute(&mut *tx)
                .await?;
        }
    }
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_UPDATE,
        &format!("catalog_row:{id}"),
        json!({"position": position_of_moved}),
    )
    .await
    .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    tx.commit().await?;
    Ok(true)
}

/// The parameters of a new row of `template`, checked against what the form
/// carries and the TMDB lists; `Err` is the message to show.
fn new_params(
    t: &'static Texts,
    form: &[(String, String)],
    kind: &str,
    template: &str,
    lists: &TmdbLists,
) -> Result<Value, &'static str> {
    let text = |name: &str| form_value(form, name).map(str::trim).unwrap_or_default();
    let year = |name: &str| -> Result<Option<u16>, &'static str> {
        match text(name) {
            "" => Ok(None),
            y => y
                .parse::<u16>()
                .ok()
                .filter(|y| YEARS.contains(y))
                .map(Some)
                .ok_or(t.catalogs_err_year),
        }
    };
    // "movie:8" -> 8, when the TMDB list of the kind has it.
    let listed = |name: &str,
                  list: &HashMap<&'static str, Vec<(u32, String)>>,
                  missing: &'static str|
     -> Result<u32, &'static str> {
        if !list.contains_key(kind) {
            return Err(t.catalogs_lists_unavailable);
        }
        let (k, id) = text(name).split_once(':').ok_or(missing)?;
        let id: u32 = id.parse().map_err(|_| missing)?;
        if k == kind && list.get(k).is_some_and(|l| l.iter().any(|(i, _)| *i == id)) {
            Ok(id)
        } else {
            Err(missing)
        }
    };
    match template {
        "year" => {
            let (from, to) = (year("year_from")?, year("year_to")?);
            if from.is_none() && to.is_none() {
                return Err(t.catalogs_err_year_none);
            }
            if from.zip(to).is_some_and(|(a, b)| a > b) {
                return Err(t.catalogs_err_year_order);
            }
            let mut params = serde_json::Map::new();
            if let Some(from) = from {
                params.insert("year_from".to_owned(), json!(from));
            }
            if let Some(to) = to {
                params.insert("year_to".to_owned(), json!(to));
            }
            Ok(Value::Object(params))
        }
        "language" => {
            // ISO 639-1: exactly two letters (TMDB's `with_original_language`).
            let code = text("language").to_lowercase();
            let ok = code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase());
            if ok {
                Ok(json!({"language": code}))
            } else {
                Err(t.catalogs_err_language)
            }
        }
        "provider" => Ok(
            json!({"providers": [listed("provider", &lists.providers, t.catalogs_err_provider)?]}),
        ),
        "genre" => Ok(json!({"genres": [listed("genre", &lists.genres, t.catalogs_err_genre)?]})),
        _ => Err(t.catalogs_err_template),
    }
}

/// A new row as inserted.
struct NewRow {
    id: String,
    kind: &'static str,
    template: String,
    params: Value,
    source: Source,
    name: String,
}

/// `name` and `suffix`, the name cut so that both fit [`MAX_NAME_CHARS`].
fn with_suffix(name: &str, suffix: &str) -> String {
    let room = MAX_NAME_CHARS.saturating_sub(suffix.chars().count() + 1);
    let head: String = name.chars().take(room).collect();
    format!("{} {suffix}", head.trim_end())
}

fn new_id(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

/// "Hinzufügen": a new row (two for a list shown as movies and series) at
/// the end of the list.
async fn add(
    state: &AppState,
    lang: Lang,
    root: &crate::web::Root,
    form: &[(String, String)],
) -> Response {
    let t = lang.texts();
    let refuse = |error| refuse(state, lang, root, form, error, Vec::new());
    let template = form_value(form, "template").unwrap_or_default();
    let Some(kind) = KindChoice::parse(form_value(form, "kind").unwrap_or_default()) else {
        return refuse(t.catalogs_err_kind).await;
    };
    let typed_name = form_value(form, "name").unwrap_or_default();
    let new_rows: Vec<NewRow> = if template == "list" {
        // A name typed must be valid; none takes the list's name.
        if !typed_name.trim().is_empty() && clean_name(typed_name).is_none() {
            return refuse(t.catalogs_err_name).await;
        }
        let url = form_value(form, "url").unwrap_or_default();
        let checked = match check_list(state, t, url, kind).await {
            Ok(checked) => checked,
            Err(message) => return refuse(message).await,
        };
        let name = clean_name(typed_name)
            .or_else(|| clean_name(&checked.name))
            .unwrap_or_else(|| {
                format!("{} {}", super::provider_label(checked.provider), checked.id)
            });
        let row = |kind: &'static str, name: String| NewRow {
            id: new_id("list"),
            kind,
            template: "list".to_owned(),
            params: json!({}),
            source: checked.source(),
            name,
        };
        match kind {
            KindChoice::Movie => vec![row("movie", name)],
            KindChoice::Series => vec![row("series", name)],
            KindChoice::Mixed => vec![row("mixed", name)],
            KindChoice::Split => vec![
                row("movie", with_suffix(&name, t.home_suffix_movies)),
                row("series", with_suffix(&name, t.home_suffix_series)),
            ],
        }
    } else {
        let kind = match kind {
            KindChoice::Movie => "movie",
            KindChoice::Series => "series",
            KindChoice::Split | KindChoice::Mixed => return refuse(t.home_err_kind_list).await,
        };
        let Some(name) = clean_name(typed_name) else {
            return refuse(t.catalogs_err_name).await;
        };
        let tmdb_lang = discover::central_language(state).await;
        let lists = tmdb_lists(state, &tmdb_lang).await;
        let params = match new_params(t, form, kind, template, &lists) {
            Ok(params) => params,
            Err(message) => return refuse(message).await,
        };
        vec![NewRow {
            id: new_id(template),
            kind,
            template: template.to_owned(),
            source: Source::of_row(template, &params),
            params,
            name,
        }]
    };
    let result = async {
        let mut tx = state.db.begin().await?;
        let total: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.catalog_rows")
            .fetch_one(&mut *tx)
            .await?;
        if usize::try_from(total).unwrap_or(usize::MAX) + new_rows.len() > MAX_TOTAL_ROWS {
            return Ok(false);
        }
        for row in &new_rows {
            sqlx::query(
                "INSERT INTO tivio.catalog_rows
                        (id, kind, template, params, name, position, builtin, source, filters)
                 VALUES ($1, $2, $3, $4, $5,
                         (SELECT coalesce(max(position), 0) + 1 FROM tivio.catalog_rows),
                         false, $6, '{}'::jsonb)",
            )
            .bind(&row.id)
            .bind(row.kind)
            .bind(&row.template)
            .bind(&row.params)
            .bind(&row.name)
            .bind(row.source.to_json())
            .execute(&mut *tx)
            .await?;
            let mut details = json!({
                "kind": row.kind, "template": row.template, "params": row.params, "name": row.name,
            });
            if row.template == "list" {
                details["source"] = row.source.to_json();
            }
            db::audit(
                &mut *tx,
                &root.actor,
                AUDIT_CREATE,
                &format!("catalog_row:{}", row.id),
                details,
            )
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        }
        tx.commit().await?;
        Ok::<_, sqlx::Error>(true)
    }
    .await;
    let first = &new_rows[0].id;
    let hint = if new_rows.len() > 1 {
        "added_two"
    } else {
        "added"
    };
    match result {
        Ok(true) => see_other(&format!(
            "{HOME_PATH}?hinweis={hint}&offen={first}#row-{first}"
        )),
        Ok(false) => refuse(t.catalogs_err_limit).await,
        Err(e) => internal(lang, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_fits_the_name_length() {
        assert_eq!(with_suffix("Oscars", "(Filme)"), "Oscars (Filme)");
        let named = with_suffix(&"x".repeat(150), "(Serien)");
        assert_eq!(named.chars().count(), MAX_NAME_CHARS);
        assert!(named.ends_with("x (Serien)"));
    }
}
