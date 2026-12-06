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
//! Every change drops the cached pages of its row and has an audit entry
//! (`catalog_row.update`, `.create`, `.delete`; target `catalog_row:{id}`).
//! Nothing is written unless the whole request is valid. Root only
//! ([`Admin`]): `404` for user sessions.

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
    /// "Filme · Jahr · 1990–1999".
    summary: String,
    first: bool,
    last: bool,
}

struct OptionView {
    value: String,
    label: String,
}

struct GroupView {
    label: &'static str,
    options: Vec<OptionView>,
}

#[derive(Template)]
#[template(path = "admin_catalogs.html")]
struct CatalogsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    action: &'static str,
    static_prefix: &'static str,
    asset_version: &'static str,
    rows: Vec<RowView>,
    providers: Vec<GroupView>,
    genres: Vec<GroupView>,
    /// A TMDB list could not be read.
    lists_unavailable: bool,
    can_add: bool,
    notice: Option<String>,
    error: Option<&'static str>,
}

/// The TMDB lists (providers, genres) of both kinds.
struct Lists {
    providers: HashMap<&'static str, Vec<(u32, String)>>,
    genres: HashMap<&'static str, Vec<(u32, String)>>,
    /// Some list could not be read.
    incomplete: bool,
}

const KINDS: [Kind; 2] = [Kind::Movie, Kind::Series];

async fn lists(state: &AppState, lang: &str) -> Lists {
    let mut lists = Lists {
        providers: HashMap::new(),
        genres: HashMap::new(),
        incomplete: false,
    };
    for kind in KINDS {
        match discover::providers(state, kind).await {
            Ok(list) => {
                lists.providers.insert(kind.as_stremio(), list);
            }
            Err(e) => {
                tracing::debug!(error = %e, "Kataloge: Anbieter nicht lesbar");
                lists.incomplete = true;
            }
        }
        match discover::genres(state, kind, lang).await {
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

fn groups(t: &'static Texts, lists: &HashMap<&'static str, Vec<(u32, String)>>) -> Vec<GroupView> {
    KINDS
        .iter()
        .filter_map(|kind| {
            let key = kind.as_stremio();
            let list = lists.get(key)?;
            Some(GroupView {
                label: kind_label(t, key),
                options: list
                    .iter()
                    .map(|(id, name)| OptionView {
                        value: format!("{key}:{id}"),
                        label: name.clone(),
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
    let rows = match catalog::rows(&state.db).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let tmdb_lang = discover::central_language(&state).await;
    let lists = lists(&state, &tmdb_lang).await;
    let count = rows.len();
    let views = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut summary = format!(
                "{} · {}",
                kind_label(t, &row.kind),
                template_label(t, &row.template)
            );
            if let Some(detail) = detail(row, &lists) {
                summary.push_str(" · ");
                summary.push_str(&detail);
            }
            RowView {
                id: row.id.clone(),
                name: row.name.clone(),
                enabled: row.enabled,
                builtin: row.builtin,
                summary,
                first: i == 0,
                last: i + 1 == count,
            }
        })
        .collect();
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
    let body = layout::render(&CatalogsTemplate {
        t,
        csrf: &root.csrf,
        action: CATALOGS_PATH,
        static_prefix: STATIC_PREFIX,
        asset_version: asset_version(),
        rows: views,
        providers: groups(t, &lists.providers),
        genres: groups(t, &lists.genres),
        lists_unavailable: lists.incomplete,
        can_add: count < MAX_TOTAL_ROWS,
        notice,
        error: None,
    });
    (
        StatusCode::OK,
        layout::page(
            lang,
            t.nav_admin_catalogs,
            Some(root.viewer(Nav::AdminCatalogs)),
            body,
        ),
    )
        .into_response()
}

fn bad() -> Response {
    StatusCode::BAD_REQUEST.into_response()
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
    if form_value(&form, "aktion") == Some("hinzufuegen") {
        return add(&state, lang, &root, &form).await;
    }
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
            _ => return bad(),
        },
    };
    let step_delete = match form_value(&form, "delete") {
        None => None,
        Some(id) => match stored.get(id) {
            Some(row) if !row.builtin => Some(id.to_owned()),
            _ => return bad(),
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
            return bad();
        };
        if !seen.insert(id.as_str()) {
            continue;
        }
        let Some(new_name) = form_value(&form, &format!("name:{id}")).and_then(clean_name) else {
            return bad();
        };
        let enabled = form.iter().any(|(n, _)| *n == format!("on:{id}"));
        wanted.push((row, new_name, enabled));
    }
    if wanted.len() > MAX_ROWS {
        return bad();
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
            Ok(_) => see_other(&format!("{CATALOGS_PATH}?hinweis=moved")),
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

/// Moves row `id` one step (`up` or down) and renumbers the rows 1..n.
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
    let to = if up {
        at.checked_sub(1)
    } else {
        Some(at + 1).filter(|n| *n < order.len())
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
/// carries and the TMDB lists. `None`: invalid.
fn new_params(
    form: &[(String, String)],
    kind: &str,
    template: &str,
    lists: &Lists,
) -> Option<Value> {
    let text = |name: &str| form_value(form, name).map(str::trim).unwrap_or_default();
    let year = |name: &str| -> Option<Option<u16>> {
        match text(name) {
            "" => Some(None),
            y => y
                .parse::<u16>()
                .ok()
                .filter(|y| YEARS.contains(y))
                .map(Some),
        }
    };
    // "movie:8" -> 8, when the TMDB list of the kind has it.
    let listed = |name: &str, list: &HashMap<&'static str, Vec<(u32, String)>>| -> Option<u32> {
        let (k, id) = text(name).split_once(':')?;
        let id: u32 = id.parse().ok()?;
        (k == kind && list.get(k)?.iter().any(|(i, _)| *i == id)).then_some(id)
    };
    match template {
        "year" => {
            let (from, to) = (year("year_from")?, year("year_to")?);
            if from.is_none() && to.is_none() || from.zip(to).is_some_and(|(a, b)| a > b) {
                return None;
            }
            let mut params = serde_json::Map::new();
            if let Some(from) = from {
                params.insert("year_from".to_owned(), json!(from));
            }
            if let Some(to) = to {
                params.insert("year_to".to_owned(), json!(to));
            }
            Some(Value::Object(params))
        }
        "language" => {
            let code = text("language");
            let ok = (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase());
            ok.then(|| json!({"language": code}))
        }
        "provider" => Some(json!({"providers": [listed("provider", &lists.providers)?]})),
        "genre" => Some(json!({"genres": [listed("genre", &lists.genres)?]})),
        _ => None,
    }
}

/// "Hinzufügen": a new row at the end of the list.
async fn add(
    state: &AppState,
    lang: Lang,
    root: &super::Root,
    form: &[(String, String)],
) -> Response {
    let kind = form_value(form, "kind").unwrap_or_default();
    let template = form_value(form, "template").unwrap_or_default();
    if !matches!(kind, "movie" | "series") {
        return bad();
    }
    let Some(name) = form_value(form, "name").and_then(clean_name) else {
        return bad();
    };
    let tmdb_lang = discover::central_language(state).await;
    let lists = lists(state, &tmdb_lang).await;
    let Some(params) = new_params(form, kind, template, &lists) else {
        return bad();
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
        Ok(true) => see_other(&format!("{CATALOGS_PATH}?hinweis=added")),
        Ok(false) => bad(),
        Err(e) => internal(lang, e),
    }
}
