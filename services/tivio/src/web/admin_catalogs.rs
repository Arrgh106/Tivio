//! Root's page "Kataloge" under `/manage/verwaltung/kataloge`: the rows of the
//! add-on's home screen ([`crate::catalog`], table `tivio.catalog_rows`).
//!
//! Every row can be renamed and switched on or off; the form saves through the
//! bar of unsaved changes (`settings-form.js`; without script it has a save
//! button of its own). The buttons "up", "down" and "delete" of a row submit
//! the same form: the rows' edits are saved first, then the step is taken, so
//! nothing typed is lost. Builtin rows cannot be deleted (only switched off).
//! A second form adds a row from a template: `year` (from/to), `language`
//! (original language), `provider` (TMDB list, region DE) or `genre` (TMDB
//! list) for movies or series.
//!
//! The rows are listed in two cards (movies, series), each in its own
//! order; the arrows move a row within its card. Deleting asks first
//! (`confirm()` with script, else a confirmation step on the page).
//!
//! Every change drops the cached pages of its row and has an audit entry
//! (`catalog_row.update`, `.create`, `.delete`; target `catalog_row:{id}`).
//! Nothing is written unless the whole request is valid; an invalid request
//! shows the page again (status 400) with a message and the entered values.
//! Root only ([`Admin`]): `404` for user sessions.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::admin::{Admin, internal};
use super::layout::{self, Nav};
use super::sources::see_other;
use super::{STATIC_PREFIX, asset_version};
use crate::AppState;
use crate::catalog::{self, CatalogRow};
use crate::db;
use crate::i18n::{Lang, Texts};
use crate::tmdb_discover::{self as discover, Kind};

pub const CATALOGS_PATH: &str = "/manage/verwaltung/kataloge";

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
    Router::new().route(CATALOGS_PATH, get(page).post(save))
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    /// What the request this page follows did: `saved`, `moved`, `added`,
    /// `deleted`.
    #[serde(default)]
    hinweis: String,
    #[serde(default)]
    n: Option<u32>,
}

struct RowView {
    id: String,
    name: String,
    enabled: bool,
    builtin: bool,
    /// "Im Trend · Standard", "Jahr · 1990–1999".
    summary: String,
    first: bool,
    last: bool,
    /// Question of the delete confirmation.
    confirm: String,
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
            template: or(get("template"), "year"),
            year_from: get("year_from"),
            year_to: get("year_to"),
            language: get("language"),
            provider: get("provider"),
            genre: get("genre"),
        }
    }
}

/// A delete waiting for its confirmation (the no-script step).
struct ConfirmView {
    id: String,
    message: String,
}

#[derive(Template)]
#[template(path = "admin_catalogs.html")]
struct CatalogsTemplate<'a> {
    t: &'static Texts,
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
    /// "Nur für die Vorlage …" per field of the add form.
    hint_year: String,
    hint_language: String,
    hint_provider: String,
    hint_genre: String,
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
}

/// The TMDB lists (providers, genres) of both kinds.
struct Lists {
    providers: HashMap<&'static str, Vec<(u32, String)>>,
    genres: HashMap<&'static str, Vec<(u32, String)>>,
    /// Some list could not be read.
    incomplete: bool,
}

const KINDS: [Kind; 2] = [Kind::Movie, Kind::Series];

/// The four lists at once (each cached, a failure for two minutes, see
/// [`discover::providers`]), so a slow TMDB costs one wait, not four.
async fn lists(state: &AppState, lang: &str) -> Lists {
    let mut lists = Lists {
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
                tracing::debug!(error = %e, "Kataloge: Anbieter nicht lesbar");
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
                tracing::debug!(error = %e, "Kataloge: Genres nicht lesbar");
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
    if kind == "series" {
        t.catalogs_kind_series
    } else {
        t.catalogs_kind_movie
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
        _ => t.catalogs_tpl_genre,
    }
}

/// The parameters of a row in words ("1990–1999", "ko", "Netflix").
fn detail(row: &CatalogRow, lists: &Lists) -> Option<String> {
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
        "deleted" => Some(t.catalogs_deleted.to_owned()),
        _ => None,
    };
    render(
        &state,
        lang,
        &root,
        View {
            notice,
            ..View::default()
        },
    )
    .await
}

/// The page with `view`.
async fn render(state: &AppState, lang: Lang, root: &super::Root, view: View<'_>) -> Response {
    let t = lang.texts();
    let rows = match catalog::rows(&state.db).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let tmdb_lang = discover::central_language(state).await;
    let lists = lists(state, &tmdb_lang).await;
    let count = rows.len();
    let submitted = |id: &str| -> Option<(String, bool)> {
        let form = view.submitted?;
        form.iter().any(|(n, v)| n == "row" && v == id).then(|| {
            let name = form_value(form, &format!("name:{id}")).unwrap_or_default();
            (
                name.to_owned(),
                form.iter().any(|(n, _)| *n == format!("on:{id}")),
            )
        })
    };
    let groups = [
        ("movie", t.catalogs_kind_movie),
        ("series", t.catalogs_kind_series),
    ]
    .into_iter()
    .map(|(kind, title)| {
        let of_kind: Vec<&CatalogRow> = rows.iter().filter(|r| r.kind == kind).collect();
        let last = of_kind.len().saturating_sub(1);
        let views = of_kind
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mut summary = template_label(t, &row.template).to_owned();
                if let Some(detail) = detail(row, &lists) {
                    summary.push_str(" · ");
                    summary.push_str(&detail);
                }
                if row.builtin {
                    summary.push_str(" · ");
                    summary.push_str(t.catalogs_builtin);
                }
                let (name, enabled) =
                    submitted(&row.id).unwrap_or_else(|| (row.name.clone(), row.enabled));
                RowView {
                    id: row.id.clone(),
                    confirm: t.catalogs_delete_confirm.replace("{name}", &row.name),
                    name,
                    enabled,
                    builtin: row.builtin,
                    summary,
                    first: i == 0,
                    last: i == last,
                }
            })
            .collect();
        RowGroup {
            id: kind,
            title,
            rows: views,
        }
    })
    .collect();
    let confirm = view.confirm.as_ref().and_then(|id| {
        let row = rows.iter().find(|r| r.id == *id)?;
        Some(ConfirmView {
            id: row.id.clone(),
            message: t.catalogs_delete_confirm.replace("{name}", &row.name),
        })
    });
    let body = layout::render(&CatalogsTemplate {
        t,
        csrf: &root.csrf,
        action: CATALOGS_PATH,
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
        hint_year: only_for(t, t.catalogs_tpl_year),
        hint_language: only_for(t, t.catalogs_tpl_language),
        hint_provider: only_for(t, t.catalogs_tpl_provider),
        hint_genre: only_for(t, t.catalogs_tpl_genre),
    });
    (
        view.status.unwrap_or(StatusCode::OK),
        layout::page(
            lang,
            t.nav_admin_catalogs,
            Some(root.viewer(Nav::AdminCatalogs)),
            body,
        ),
    )
        .into_response()
}

/// The page again (status 400) with `error`, the entered values kept.
async fn refuse(
    state: &AppState,
    lang: Lang,
    root: &super::Root,
    form: &[(String, String)],
    error: &'static str,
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

fn form_value<'a>(form: &'a [(String, String)], name: &str) -> Option<&'a str> {
    form.iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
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
    let refuse = |error| refuse(&state, lang, &root, &form, error);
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
            Some(("up" | "down", _)) => return refuse(t.catalogs_err_row_gone).await,
            _ => return refuse(t.catalogs_err_bad).await,
        },
    };
    let step_delete = match form_value(&form, "delete") {
        None => None,
        Some(id) => match stored.get(id) {
            Some(row) if !row.builtin => Some(id.to_owned()),
            Some(_) => return refuse(t.catalogs_err_builtin).await,
            None => return refuse(t.catalogs_err_row_gone).await,
        },
    };
    // The submitted rows: name and switch.
    let mut wanted: Vec<(&CatalogRow, String, bool)> = Vec::new();
    let mut seen = HashSet::new();
    for (name, id) in &form {
        if name != "row" {
            continue;
        }
        let Some(row) = stored.get(id.as_str()) else {
            return refuse(t.catalogs_err_row_gone).await;
        };
        if !seen.insert(id.as_str()) {
            continue;
        }
        let Some(new_name) = form_value(&form, &format!("name:{id}")).and_then(clean_name) else {
            return refuse(t.catalogs_err_name).await;
        };
        let enabled = form.iter().any(|(n, _)| *n == format!("on:{id}"));
        wanted.push((row, new_name, enabled));
    }
    if wanted.len() > MAX_ROWS {
        return refuse(t.catalogs_err_bad).await;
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
    for (row, name, enabled) in wanted {
        if row.name == name && row.enabled == enabled {
            continue;
        }
        if let Err(e) = update_row(&state, &root, &row.id, &name, enabled).await {
            return internal(lang, e);
        }
        changed += 1;
    }
    if let Some(id) = step_delete {
        if let Err(e) = delete_row(&state, &root, &id).await {
            return internal(lang, e);
        }
        return see_other(&format!("{CATALOGS_PATH}?hinweis=deleted"));
    }
    if let Some((up, id)) = step_move {
        return match move_row(&state, &root, &rows, &id, up).await {
            // Back to the row, so the page keeps its place.
            Ok(_) => see_other(&format!("{CATALOGS_PATH}?hinweis=moved#row-{id}")),
            Err(e) => internal(lang, e),
        };
    }
    see_other(&format!("{CATALOGS_PATH}?hinweis=saved&n={changed}"))
}

async fn update_row(
    state: &AppState,
    root: &super::Root,
    id: &str,
    name: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE tivio.catalog_rows SET name = $2, enabled = $3 WHERE id = $1")
        .bind(id)
        .bind(name)
        .bind(enabled)
        .execute(&mut *tx)
        .await?;
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_UPDATE,
        &format!("catalog_row:{id}"),
        json!({"name": name, "enabled": enabled}),
    )
    .await
    .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    tx.commit().await?;
    catalog::forget_row(id);
    Ok(())
}

async fn delete_row(state: &AppState, root: &super::Root, id: &str) -> Result<(), sqlx::Error> {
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
    root: &super::Root,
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
    lists: &Lists,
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

/// "Hinzufügen": a new row at the end of the list.
async fn add(
    state: &AppState,
    lang: Lang,
    root: &super::Root,
    form: &[(String, String)],
) -> Response {
    let t = lang.texts();
    let refuse = |error| refuse(state, lang, root, form, error);
    let kind = form_value(form, "kind").unwrap_or_default();
    let template = form_value(form, "template").unwrap_or_default();
    if !matches!(kind, "movie" | "series") {
        return refuse(t.catalogs_err_kind).await;
    }
    let Some(name) = form_value(form, "name").and_then(clean_name) else {
        return refuse(t.catalogs_err_name).await;
    };
    let tmdb_lang = discover::central_language(state).await;
    let lists = lists(state, &tmdb_lang).await;
    let params = match new_params(t, form, kind, template, &lists) {
        Ok(params) => params,
        Err(message) => return refuse(message).await,
    };
    let id = format!(
        "{template}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let result = async {
        let mut tx = state.db.begin().await?;
        let total: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.catalog_rows")
            .fetch_one(&mut *tx)
            .await?;
        if usize::try_from(total).unwrap_or(usize::MAX) >= MAX_TOTAL_ROWS {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO tivio.catalog_rows (id, kind, template, params, name, position, builtin)
             VALUES ($1, $2, $3, $4, $5,
                     (SELECT coalesce(max(position), 0) + 1 FROM tivio.catalog_rows), false)",
        )
        .bind(&id)
        .bind(kind)
        .bind(template)
        .bind(&params)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_CREATE,
            &format!("catalog_row:{id}"),
            json!({"kind": kind, "template": template, "params": params, "name": name}),
        )
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(true)
    }
    .await;
    match result {
        Ok(true) => see_other(&format!("{CATALOGS_PATH}?hinweis=added#row-{id}")),
        Ok(false) => refuse(t.catalogs_err_limit).await,
        Err(e) => internal(lang, e),
    }
}
