//! The tab "Sammlungen" of Root's page "Startseite" ([`COLLECTIONS_PATH`]):
//! the seasonal collections ([`crate::central_collections`], tables
//! `tivio.central_collections` and `.central_collection_folders`).
//!
//! One form holds every collection (title, picture, yearly window `MM-DD`
//! to `MM-DD`, switch) and every folder (title; for a TMDB rule years, order,
//! genres and keywords; for a list its address; the filters of
//! [`super::filter_form`], which never apply to added titles); it
//! saves through the bar of unsaved changes (`settings-form.js`; without
//! script it has a save button of its own). All other buttons (`step`:
//! move, delete, choose or drop a keyword or title, search, preview, add)
//! submit the same form: the edits are saved first, then the step is taken,
//! so nothing typed is lost. A search leads to the page again with its
//! results; choosing a result stores a number (keyword) or a Stremio id
//! (`tt...`, `tmdb:<id>`; titles) together with its name, kept in the
//! folder's rule (`labels`) so the page needs no lookup to show it.
//!
//! A folder's source is chosen when it is added: a TMDB rule (filled from
//! TMDB as before) or a list address (MDBList, Trakt, TMDB), checked at its
//! provider; a list can be shown as movies, series, both as two folders or
//! both in one (mixed).
//!
//! Deleting asks first (`confirm()` with script, else a confirmation step on
//! the page). Every change has an audit entry (`central_collection.create`,
//! `.update`, `.delete`, `.folder_create`, `.folder_update`,
//! `.folder_delete`; target `central_collection:{id}` or
//! `central_collection_folder:{id}`); a changed folder drops its cached
//! pages ([`central_collections::forget_folder`]) and a save puts the
//! collections into the profiles at once ([`central_collections::deliver_now`]).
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
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::filter_form::{self, FilterView, Shape};
use super::{COLLECTIONS_PATH, CheckedList, KindChoice, PreviewItem, Tab, check_list};
use crate::AppState;
use crate::catalog;
use crate::central_collections;
use crate::db;
use crate::home_source::{Filters, Source};
use crate::i18n::{Lang, Texts};
use crate::tivio_settings;
use crate::tmdb_discover::{self as discover, Kind};
use crate::web::admin::{Admin, internal};
use crate::web::layout::{self, Nav};
use crate::web::sources::see_other;
use crate::web::sync_list::valid_url;
use crate::web::{STATIC_PREFIX, asset_version};

/// Collections the page allows at most.
const MAX_COLLECTIONS: usize = 50;
/// Folders a collection may have at most.
const MAX_FOLDERS: usize = 30;
/// Keywords a folder may have at most.
const MAX_KEYWORDS: usize = 20;
/// Included titles, and excluded titles, a folder may have at most.
const MAX_TITLES: usize = 100;
/// Longest title (characters; the tables allow the same).
const MAX_TITLE_CHARS: usize = 100;
/// Longest name kept for a keyword or title.
const MAX_LABEL_CHARS: usize = 100;
/// Longest Stremio id taken.
const MAX_REF_CHARS: usize = 40;
/// Form fields a request may carry at most.
const MAX_FIELDS: usize = 4000;
/// Years a folder accepts.
const YEARS: std::ops::RangeInclusive<u16> = 1900..=2100;

const AUDIT_CREATE: &str = "central_collection.create";
const AUDIT_UPDATE: &str = "central_collection.update";
const AUDIT_DELETE: &str = "central_collection.delete";
const AUDIT_FOLDER_CREATE: &str = "central_collection.folder_create";
const AUDIT_FOLDER_UPDATE: &str = "central_collection.folder_update";
const AUDIT_FOLDER_DELETE: &str = "central_collection.folder_delete";

pub fn routes() -> Router<AppState> {
    Router::new().route(COLLECTIONS_PATH, get(page).post(save))
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    /// What the request this page follows did: `saved`, `moved`, ...
    #[serde(default)]
    hinweis: String,
    #[serde(default)]
    n: Option<u32>,
    /// Delivering to the profiles failed (`1`).
    #[serde(default)]
    warn: Option<u8>,
    /// A search's list and folder: `kw:<folder>`, `in:<folder>`, `ex:<folder>`.
    #[serde(default)]
    suche: String,
    #[serde(default)]
    q: String,
    /// The folder whose preview to show.
    #[serde(default)]
    vorschau: String,
    /// The collection or folder to show open.
    #[serde(default)]
    offen: String,
    /// A folder whose stored settings could not be read (its edits were not
    /// saved).
    #[serde(default)]
    unlesbar: String,
}

// --- What a request may do -----------------------------------------------------

/// The three lists of a folder that are chosen from search results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Keywords,
    Include,
    Exclude,
}

impl List {
    fn key(self) -> &'static str {
        match self {
            List::Keywords => "kw",
            List::Include => "in",
            List::Exclude => "ex",
        }
    }

    fn of(key: &str) -> Option<List> {
        match key {
            "kw" => Some(List::Keywords),
            "in" => Some(List::Include),
            "ex" => Some(List::Exclude),
            _ => None,
        }
    }
}

/// The button of a request (`step`).
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Only the edits.
    Save,
    AddCollection,
    AddFolder(Uuid),
    Move {
        folder: bool,
        up: bool,
        id: Uuid,
    },
    Delete {
        folder: bool,
        id: Uuid,
    },
    Add {
        list: List,
        folder: Uuid,
        item: String,
    },
    Remove {
        list: List,
        folder: Uuid,
        item: String,
    },
    Search {
        list: List,
        folder: Uuid,
    },
    Preview(Uuid),
}

/// `kw:<folder>:<item>` as (list, folder, item).
fn list_item(value: &str) -> Option<(List, Uuid, String)> {
    let mut parts = value.splitn(3, ':');
    let list = List::of(parts.next()?)?;
    let folder = Uuid::parse_str(parts.next()?).ok()?;
    let item = parts.next()?;
    (!item.is_empty()).then(|| (list, folder, item.to_owned()))
}

fn parse_step(value: &str) -> Option<Step> {
    if value.is_empty() {
        return Some(Step::Save);
    }
    if value == "addcoll" {
        return Some(Step::AddCollection);
    }
    let (head, rest) = value.split_once(':')?;
    match head {
        "addfolder" => Uuid::parse_str(rest).ok().map(Step::AddFolder),
        "preview" => Uuid::parse_str(rest).ok().map(Step::Preview),
        "up" | "down" | "del" => {
            let (what, id) = rest.split_once(':')?;
            let folder = match what {
                "c" => false,
                "f" => true,
                _ => return None,
            };
            let id = Uuid::parse_str(id).ok()?;
            Some(match head {
                "del" => Step::Delete { folder, id },
                _ => Step::Move {
                    folder,
                    up: head == "up",
                    id,
                },
            })
        }
        "add" | "rm" => {
            let (list, folder, item) = list_item(rest)?;
            Some(if head == "add" {
                Step::Add { list, folder, item }
            } else {
                Step::Remove { list, folder, item }
            })
        }
        "search" => {
            let (key, folder) = rest.split_once(':')?;
            Some(Step::Search {
                list: List::of(key)?,
                folder: Uuid::parse_str(folder).ok()?,
            })
        }
        _ => None,
    }
}

/// Why a request stops: a message to show, or a database failure.
enum Fail {
    Refuse(&'static str),
    Db(String),
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Fail::Db(e.to_string())
    }
}

impl From<db::Error> for Fail {
    fn from(e: db::Error) -> Self {
        Fail::Db(e.to_string())
    }
}

// --- Reading the stored state --------------------------------------------------

/// A collection as this page edits it.
#[derive(Debug, Clone)]
struct Collection {
    id: Uuid,
    title: String,
    backdrop_url: Option<String>,
    window_start: Option<String>,
    window_end: Option<String>,
    enabled: bool,
    folders: Vec<Folder>,
}

/// A folder as this page edits it: the folder with the values of its first
/// row (`tivio.central_collection_rows`, migration 40), which this page
/// reads and writes where the folder held them before. A folder without a
/// row shows an empty movie rule; saving it gives it its row.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Folder {
    id: Uuid,
    collection_id: Uuid,
    title: String,
    /// The first row; `None` for a folder without rows.
    row_id: Option<Uuid>,
    kind: String,
    rule: Value,
    include: Vec<String>,
    exclude: Vec<String>,
    source: Option<Value>,
    filters: Value,
}

impl Folder {
    /// The first row as [`central_collections`] serves it.
    fn row(&self) -> central_collections::Row {
        central_collections::Row {
            id: self.row_id.unwrap_or(self.id),
            folder_id: self.id,
            title: self.title.clone(),
            kind: self.kind.clone(),
            rule: self.rule.clone(),
            include: self.include.clone(),
            exclude: self.exclude.clone(),
            position: 0,
            source: self.source.clone(),
            filters: self.filters.clone(),
        }
    }

    fn home_source(&self) -> Result<Source, serde_json::Error> {
        self.row().home_source()
    }

    fn home_filters(&self) -> Result<Filters, serde_json::Error> {
        self.row().home_filters()
    }
}

/// The first row of `folder` (locked), created when the folder has none:
/// an empty movie rule titled like the folder.
async fn first_row(tx: &mut PgConnection, folder: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    let row: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM tivio.central_collection_rows WHERE folder_id = $1
          ORDER BY position, id LIMIT 1 FOR UPDATE",
    )
    .bind(folder)
    .fetch_optional(&mut *tx)
    .await?;
    if row.is_some() {
        return Ok(row);
    }
    sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_rows (folder_id, title, kind, rule, source)
         SELECT id, title, 'movie', '{}'::jsonb, $2 FROM tivio.central_collection_folders
          WHERE id = $1
         RETURNING id",
    )
    .bind(folder)
    .bind(Source::of_folder(&json!({})).to_json())
    .fetch_optional(&mut *tx)
    .await
}

type CollectionRow = (
    Uuid,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i32,
    bool,
);

/// Every collection with its folders, in their order.
async fn load(db: &PgPool) -> Result<Vec<Collection>, sqlx::Error> {
    let rows: Vec<CollectionRow> = sqlx::query_as(
        "SELECT id, title, backdrop_url, window_start, window_end, position, enabled
           FROM tivio.central_collections ORDER BY position, id",
    )
    .fetch_all(db)
    .await?;
    let folders: Vec<Folder> = sqlx::query_as(
        "SELECT f.id, f.collection_id, f.title, r.id AS row_id,
                coalesce(r.kind, 'movie') AS kind, coalesce(r.rule, '{}'::jsonb) AS rule,
                coalesce(r.include, '{}') AS include, coalesce(r.exclude, '{}') AS exclude,
                r.source, coalesce(r.filters, '{}'::jsonb) AS filters
           FROM tivio.central_collection_folders AS f
           LEFT JOIN LATERAL (
                SELECT * FROM tivio.central_collection_rows AS x
                 WHERE x.folder_id = f.id ORDER BY x.position, x.id LIMIT 1
           ) AS r ON true
          ORDER BY f.position, f.id",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, title, backdrop_url, window_start, window_end, _position, enabled)| Collection {
                folders: folders
                    .iter()
                    .filter(|f| f.collection_id == id)
                    .cloned()
                    .collect(),
                id,
                title,
                backdrop_url,
                window_start,
                window_end,
                enabled,
            },
        )
        .collect())
}

fn find_folder(collections: &[Collection], id: Uuid) -> Option<(&Collection, &Folder)> {
    collections
        .iter()
        .find_map(|c| c.folders.iter().find(|f| f.id == id).map(|f| (c, f)))
}

fn form_value<'a>(form: &'a [(String, String)], name: &str) -> Option<&'a str> {
    form.iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn form_has(form: &[(String, String)], name: &str) -> bool {
    form.iter().any(|(n, _)| n == name)
}

// --- Checking input ------------------------------------------------------------

/// A title as stored: trimmed, 1 to [`MAX_TITLE_CHARS`] characters, no
/// control characters.
fn clean_title(title: &str) -> Option<String> {
    let title = title.trim();
    let ok = !title.is_empty()
        && title.chars().count() <= MAX_TITLE_CHARS
        && !title.chars().any(char::is_control);
    ok.then(|| title.to_owned())
}

/// The name kept for a keyword or title: trimmed, without control
/// characters, cut at [`MAX_LABEL_CHARS`]; `None` when nothing is left.
fn clean_label(label: &str) -> Option<String> {
    let label: String = label
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect();
    (!label.is_empty()).then_some(label)
}

/// A Stremio id: `tt` and letters or digits, or `tmdb:` and a number.
fn valid_ref(item: &str) -> bool {
    if item.chars().count() > MAX_REF_CHARS {
        return false;
    }
    if let Some(number) = item.strip_prefix("tmdb:") {
        return !number.is_empty()
            && number.len() <= 10
            && number.bytes().all(|b| b.is_ascii_digit());
    }
    item.strip_prefix("tt")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// A keyword's TMDB number.
fn keyword_id(item: &str) -> Option<u64> {
    item.parse::<u64>().ok().filter(|n| *n > 0)
}

/// A day typed as `TT.MM.` (also `1.12.`, `01.12`, `1.12`) as the stored
/// `MM-DD`; `None` unless it is a real day of the yearly window.
fn day_of_input(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('.');
    let (d, m) = text.split_once('.')?;
    let part = |p: &str| {
        (!p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse::<u8>().ok())
            .flatten()
    };
    let stored = format!("{:02}-{:02}", part(m)?, part(d)?);
    central_collections::is_month_day(&stored).then_some(stored)
}

/// A stored `MM-DD` as the field shows it (`01.12.`); `short` without the
/// leading zeros (`1.12.`).
fn day_for_input(stored: &str, short: bool) -> String {
    match stored.split_once('-') {
        Some((m, d)) if short => format!(
            "{}.{}.",
            d.trim_start_matches('0'),
            m.trim_start_matches('0')
        ),
        Some((m, d)) => format!("{d}.{m}."),
        None => stored.to_owned(),
    }
}

/// The yearly window of a collection from its two fields: both empty
/// (always), or two real days (`TT.MM.`), stored as `MM-DD`.
fn window(
    t: &'static Texts,
    from: &str,
    to: &str,
) -> Result<(Option<String>, Option<String>), &'static str> {
    let (from, to) = (from.trim(), to.trim());
    match (from.is_empty(), to.is_empty()) {
        (true, true) => Ok((None, None)),
        (false, false) => match (day_of_input(from), day_of_input(to)) {
            (Some(from), Some(to)) => Ok((Some(from), Some(to))),
            _ => Err(t.ccoll_err_window_bad),
        },
        _ => Err(t.ccoll_err_window_half),
    }
}

/// The TMDB `sort_by` of a choice (`popularity`, `rating`, `new`) for `kind`.
fn sort_of(choice: &str, kind: &str) -> Option<&'static str> {
    Some(match (choice, kind) {
        ("popularity", _) => "popularity.desc",
        ("rating", _) => "vote_average.desc",
        ("new", "series") => "first_air_date.desc",
        ("new", _) => "primary_release_date.desc",
        _ => return None,
    })
}

/// The choice a stored `sort_by` stands for.
fn choice_of(sort: &str) -> &'static str {
    if sort.starts_with("vote_average") {
        "rating"
    } else if sort.starts_with("primary_release_date") || sort.starts_with("first_air_date") {
        "new"
    } else {
        "popularity"
    }
}

fn kind_label(t: &'static Texts, kind: &str) -> &'static str {
    match kind {
        "series" => t.catalogs_kind_series,
        "mixed" => t.home_kind_mixed,
        _ => t.catalogs_kind_movie,
    }
}

fn kind_of(folder: &Folder) -> Kind {
    if folder.kind == "series" {
        Kind::Series
    } else {
        Kind::Movie
    }
}

fn labels_of(rule: &Value) -> HashMap<String, String> {
    rule.get("labels")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn rule_keywords(rule: &Value) -> Vec<u64> {
    rule.get("keywords")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

// --- The edits of a request ----------------------------------------------------

struct CollectionEdit {
    id: Uuid,
    title: String,
    backdrop: Option<String>,
    start: Option<String>,
    end: Option<String>,
    enabled: bool,
}

struct FolderEdit {
    id: Uuid,
    title: String,
    rule: Value,
    filters: Filters,
    /// A new list address (checked in [`save`] before anything is written).
    list_url: Option<String>,
    list: Option<CheckedList>,
}

/// The checked edits of a request, and the first row (if known) that failed
/// with its message. A row that fails is left out.
struct Edits {
    collections: Vec<CollectionEdit>,
    folders: Vec<FolderEdit>,
    /// Folders whose stored source or filters cannot be read: never
    /// overwritten, left out (the other edits save).
    unreadable: Vec<Uuid>,
    error: Option<(Option<Uuid>, &'static str)>,
}

/// The submitted collections and folders, checked. Rows the form does not
/// carry are left alone. `genres` holds the TMDB lists by kind (a kind
/// without a list keeps its folders' stored genres).
fn read_edits(
    t: &'static Texts,
    form: &[(String, String)],
    stored: &[Collection],
    genres: &HashMap<&'static str, Vec<(u32, String)>>,
    ratings: &filter_form::Ratings,
) -> Edits {
    let mut edits = Edits {
        collections: Vec::new(),
        folders: Vec::new(),
        unreadable: Vec::new(),
        error: None,
    };
    let mut seen = HashSet::new();
    for (name, value) in form {
        if name != "coll" && name != "folder" {
            continue;
        }
        let mut fail = |row: Option<Uuid>, message: &'static str| {
            edits.error.get_or_insert((row, message));
        };
        let Ok(id) = Uuid::parse_str(value) else {
            fail(None, t.ccoll_err_bad);
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        if name == "coll" {
            if !stored.iter().any(|c| c.id == id) {
                fail(None, t.ccoll_err_gone);
                continue;
            }
            match read_collection(t, form, id) {
                Ok(edit) => edits.collections.push(edit),
                Err(message) => {
                    edits.error.get_or_insert((Some(id), message));
                }
            }
        } else {
            let Some((_, folder)) = find_folder(stored, id) else {
                fail(None, t.ccoll_err_gone);
                continue;
            };
            if unreadable(folder) {
                edits.unreadable.push(id);
                continue;
            }
            match read_folder(t, form, folder, genres, ratings) {
                Ok(edit) => edits.folders.push(edit),
                Err(message) => {
                    edits.error.get_or_insert((Some(id), message));
                }
            }
        }
    }
    edits
}

/// One submitted collection: title, picture, window and switch.
fn read_collection(
    t: &'static Texts,
    form: &[(String, String)],
    id: Uuid,
) -> Result<CollectionEdit, &'static str> {
    let text = |name: &str| form_value(form, name).map(str::trim).unwrap_or_default();
    let title = clean_title(text(&format!("ctitle:{id}"))).ok_or(t.ccoll_err_title)?;
    let backdrop = match text(&format!("cimg:{id}")) {
        "" => None,
        url => Some(valid_url(url, false).ok_or(t.ccoll_err_backdrop)?),
    };
    let (start, end) = window(t, text(&format!("cfrom:{id}")), text(&format!("cto:{id}")))?;
    Ok(CollectionEdit {
        id,
        title,
        backdrop,
        start,
        end,
        enabled: form_has(form, &format!("con:{id}")),
    })
}

/// One submitted folder: its title and its rule with the years, the order
/// and the genres of the form.
fn read_folder(
    t: &'static Texts,
    form: &[(String, String)],
    folder: &Folder,
    genres: &HashMap<&'static str, Vec<(u32, String)>>,
    ratings: &filter_form::Ratings,
) -> Result<FolderEdit, &'static str> {
    let id = folder.id;
    let text = |name: &str| form_value(form, name).map(str::trim).unwrap_or_default();
    let title = clean_title(text(&format!("ftitle:{id}"))).ok_or(t.ccoll_err_title)?;
    let key = id.to_string();
    let stored_filters = folder.home_filters().unwrap_or_default();
    let mut filters = if form_has(form, &format!("ff:{id}")) {
        let list = genres_of(genres, &folder.kind);
        filter_form::read(
            t,
            form,
            &key,
            &stored_filters,
            shape_of(folder),
            list.as_deref(),
            ratings,
            &folder.kind,
        )?
    } else {
        stored_filters
    };
    // A list folder: its address (checked later), the rule stays.
    if let Some(url) = list_url_of(folder) {
        let list_url = form_value(form, &format!("furl:{id}"))
            .map(str::trim)
            .filter(|new| *new != url)
            .map(str::to_owned);
        return Ok(FolderEdit {
            id,
            title,
            rule: folder.rule.clone(),
            filters,
            list_url,
            list: None,
        });
    }
    let year = |name: &str| -> Result<Option<u16>, &'static str> {
        match text(&format!("{name}:{id}")) {
            "" => Ok(None),
            y => y
                .parse::<u16>()
                .ok()
                .filter(|y| YEARS.contains(y))
                .map(Some)
                .ok_or(t.ccoll_err_year),
        }
    };
    let (from, to) = (year("fyfrom")?, year("fyto")?);
    if from.zip(to).is_some_and(|(a, b)| a > b) {
        return Err(t.ccoll_err_year_order);
    }
    let mut rule = folder.rule.as_object().cloned().unwrap_or_default();
    for (key, year) in [("year_from", from), ("year_to", to)] {
        match year {
            Some(y) => rule.insert(key.to_owned(), json!(y)),
            None => rule.remove(key),
        };
    }
    // The order: a choice that is already the stored one keeps the stored
    // text (an empty sort is TMDB's default, the same as "popularity").
    let sort = text(&format!("fsort:{id}"));
    if !sort.is_empty() {
        let new = sort_of(sort, &folder.kind).ok_or(t.ccoll_err_bad)?;
        let stored = rule.get("sort").and_then(Value::as_str).unwrap_or_default();
        if choice_of(stored) != sort {
            rule.insert("sort".to_owned(), json!(new));
        }
    }
    // Genres: only what the form showed, only what TMDB lists. A choice per
    // genre (`fgsel:<folder>:<genre>`: `in` → the rule's wanted genres, `out`
    // → the filters' excluded ones); the older ticks (`fgenre:<folder>`,
    // wanted only) are still read.
    if form_has(form, &format!("fgenres:{id}"))
        && let Some(list) = genres.get(folder.kind.as_str())
    {
        let prefix = format!("fgsel:{id}:");
        if form.iter().any(|(n, _)| n.starts_with(&prefix)) {
            let (mut wanted, mut excluded) = (Vec::new(), Vec::new());
            for (genre, _) in list {
                match form_value(form, &format!("{prefix}{genre}")).unwrap_or_default() {
                    "" => {}
                    "in" => wanted.push(*genre),
                    "out" => excluded.push(*genre),
                    _ => return Err(t.ccoll_err_genre),
                }
            }
            if wanted.is_empty() {
                rule.remove("genres");
            } else {
                rule.insert("genres".to_owned(), json!(wanted));
            }
            filters.genres_out = excluded;
            return Ok(FolderEdit {
                id,
                title,
                rule: Value::Object(rule),
                filters,
                list_url: None,
                list: None,
            });
        }
        let mut chosen: Vec<u32> = Vec::new();
        for (name, value) in form {
            if *name != format!("fgenre:{id}") {
                continue;
            }
            let genre: u32 = value.parse().map_err(|_| t.ccoll_err_genre)?;
            if !list.iter().any(|(g, _)| *g == genre) {
                return Err(t.ccoll_err_genre);
            }
            if !chosen.contains(&genre) {
                chosen.push(genre);
            }
        }
        if chosen.is_empty() {
            rule.remove("genres");
        } else {
            rule.insert("genres".to_owned(), json!(chosen));
        }
    }
    Ok(FolderEdit {
        id,
        title,
        rule: Value::Object(rule),
        filters,
        list_url: None,
        list: None,
    })
}

/// Whether a folder's stored source or filters cannot be read.
fn unreadable(folder: &Folder) -> bool {
    folder.home_filters().is_err() || folder.home_source().is_err()
}

/// The stored address of a list folder; `None` for a TMDB rule.
fn list_url_of(folder: &Folder) -> Option<String> {
    match folder.home_source() {
        Ok(Source::List { url, .. }) => Some(url),
        _ => None,
    }
}

/// The filter fields a folder offers: a TMDB rule has its own years, order
/// and genres; the order is only a rule's.
fn shape_of(folder: &Folder) -> Shape {
    let list = list_url_of(folder).is_some();
    Shape {
        release: folder.kind != "series",
        sort: false,
        years: list,
        genres: list,
        genres_in: list,
    }
}

/// The genres a folder of `kind` can filter by (both lists for a mixed one).
fn genres_of(
    genres: &HashMap<&'static str, Vec<(u32, String)>>,
    kind: &str,
) -> Option<Vec<(u32, String)>> {
    if kind != "mixed" {
        return genres.get(kind).cloned();
    }
    let mut all: Vec<(u32, String)> = Vec::new();
    for kind in ["movie", "series"] {
        for (id, name) in genres.get(kind)? {
            if !all.iter().any(|(i, _)| i == id) {
                all.push((*id, name.clone()));
            }
        }
    }
    Some(all)
}

// --- Page ----------------------------------------------------------------------

struct Chip {
    item: String,
    label: String,
}

struct ResultView {
    item: String,
    label: String,
}

struct ListView {
    key: &'static str,
    label: &'static str,
    help: &'static str,
    search_label: &'static str,
    chips: Vec<Chip>,
    q: String,
    /// The results of the search that led here.
    results: Option<Vec<ResultView>>,
    results_heading: String,
    failed: bool,
}

struct ChoiceView {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct GenreView {
    id: u32,
    name: String,
    /// `in` (the rule's), `out` (the filters' excluded) or empty.
    state: &'static str,
}

struct FolderView {
    /// The source's mark (trusted HTML, see [`super::source_logo`]).
    logo: String,
    /// The stored source or filters cannot be read (edits are not saved).
    unreadable: bool,
    id: String,
    kind_label: &'static str,
    heading: String,
    /// "Filme · Bewertung · 1 Stichwort, ...", the line of the folded folder.
    summary: String,
    open: bool,
    title: String,
    year_from: String,
    year_to: String,
    sorts: Vec<ChoiceView>,
    genres: Vec<GenreView>,
    /// The genre list was read (the form then submits the genres).
    genres_shown: bool,
    genres_unavailable: bool,
    lists: Vec<ListView>,
    first: bool,
    last: bool,
    confirm: String,
    /// A list folder's source.
    list: Option<FolderList>,
    mixed: bool,
    filters: FilterView,
    preview_shown: bool,
    /// The preview took too long.
    preview_late: bool,
    preview: Vec<PreviewItem>,
}

/// A list folder's source as shown.
struct FolderList {
    provider: &'static str,
    name: String,
    /// The address field's value.
    url: String,
    /// The stored address (a link to the list).
    link: String,
    /// The provider lacks its key.
    access_hint: Option<&'static str>,
}

struct CollectionView {
    id: String,
    heading: String,
    summary: String,
    open: bool,
    title: String,
    backdrop: String,
    from: String,
    to: String,
    enabled: bool,
    first: bool,
    last: bool,
    confirm: String,
    folders: Vec<FolderView>,
    can_add_folder: bool,
    new_folder_title: String,
    new_folder_kind: String,
    new_folder_src: String,
    new_folder_url: String,
}

/// A delete waiting for its confirmation (the no-script step).
struct ConfirmView {
    step: String,
    message: String,
}

#[derive(Template)]
#[template(path = "admin_home_collections.html")]
struct CollectionsTemplate<'a> {
    t: &'static Texts,
    head: String,
    /// Providers whose key is missing.
    access_hints: Vec<&'static str>,
    access_path: &'static str,
    csrf: &'a str,
    action: &'static str,
    static_prefix: &'static str,
    asset_version: &'static str,
    collections: Vec<CollectionView>,
    notice: Option<String>,
    error: Option<&'static str>,
    confirm: Option<ConfirmView>,
    /// Catalogs are off: nothing of this reaches the apps.
    catalogs_off: bool,
    can_add: bool,
    new_title: String,
    /// The form shows values of a refused request.
    refused: bool,
}

/// A search asked for: its list and folder, and what was typed.
struct SearchAsk {
    list: List,
    folder: Uuid,
    q: String,
}

/// What a page shows besides the stored state.
#[derive(Default)]
struct View<'a> {
    notice: Option<String>,
    error: Option<&'static str>,
    /// The submitted form of a refused request: its edits stay on the page.
    submitted: Option<&'a [(String, String)]>,
    confirm: Option<String>,
    status: Option<StatusCode>,
    search: Option<SearchAsk>,
    preview: Option<Uuid>,
    /// Collections and folders shown open (the rest is folded).
    open: Vec<Uuid>,
}

async fn page(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Query(params): Query<PageQuery>,
) -> Response {
    let t = lang.texts();
    let mut notice = match params.hinweis.as_str() {
        "saved" => Some(match params.n.unwrap_or(0) {
            0 => t.ccoll_unchanged.to_owned(),
            n => t.ccoll_saved.replace("{n}", &n.to_string()),
        }),
        "moved" => Some(t.ccoll_moved.to_owned()),
        "added_coll" => Some(t.ccoll_added_coll.to_owned()),
        "added_folder" => Some(t.ccoll_added_folder.to_owned()),
        "deleted_coll" => Some(t.ccoll_deleted_coll.to_owned()),
        "deleted_folder" => Some(t.ccoll_deleted_folder.to_owned()),
        "changed" => Some(t.ccoll_changed.to_owned()),
        _ => None,
    };
    if params.warn == Some(1) {
        notice = Some(t.ccoll_delivery_failed.to_owned());
    }
    let search = params.suche.split_once(':').and_then(|(key, folder)| {
        Some(SearchAsk {
            list: List::of(key)?,
            folder: Uuid::parse_str(folder).ok()?,
            q: params.q.clone(),
        })
    });
    render(
        &state,
        lang,
        &root,
        View {
            notice,
            search,
            preview: Uuid::parse_str(&params.vorschau).ok(),
            open: [&params.offen, &params.unlesbar]
                .into_iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect(),
            error: (!params.unlesbar.is_empty()).then_some(t.home_err_unreadable_folder),
            ..View::default()
        },
    )
    .await
}

fn summary(t: &'static Texts, c: &Collection) -> String {
    let when = match (&c.window_start, &c.window_end) {
        (Some(from), Some(to)) => t
            .ccoll_window_range
            .replace("{from}", &day_for_input(from, true))
            .replace("{to}", &day_for_input(to, true)),
        _ => t.ccoll_always.to_owned(),
    };
    let folders = match c.folders.len() {
        1 => t.ccoll_folders_count_one.to_owned(),
        n => t.ccoll_folders_count.replace("{n}", &n.to_string()),
    };
    let on = if c.enabled {
        t.settings_switch_on
    } else {
        t.settings_switch_off
    };
    format!("{when} · {folders} · {on}")
}

/// The TMDB genre lists of the kinds in use (a kind that fails is missing).
async fn genre_lists(
    state: &AppState,
    lang: &str,
    collections: &[Collection],
) -> HashMap<&'static str, Vec<(u32, String)>> {
    let used = |kind: Kind| {
        collections
            .iter()
            .flat_map(|c| &c.folders)
            .any(|f| f.kind == kind.as_stremio() || f.kind == "mixed")
    };
    // Both kinds at once (each cached, a failure for two minutes).
    let list_of = |kind: Kind| async move {
        if used(kind) {
            Some(discover::genres(state, kind, lang).await)
        } else {
            None
        }
    };
    let (movie, series) = tokio::join!(list_of(Kind::Movie), list_of(Kind::Series));
    let mut lists = HashMap::new();
    for (kind, list) in [(Kind::Movie, movie), (Kind::Series, series)] {
        match list {
            Some(Ok(list)) => {
                lists.insert(kind.as_stremio(), list);
            }
            Some(Err(e)) => tracing::debug!(error = %e, "Sammlungen: Genres nicht lesbar"),
            None => {}
        }
    }
    lists
}

/// A search's results for the page: (results, failed).
async fn search_results(
    state: &AppState,
    lang: &str,
    ask: &SearchAsk,
    folder: &Folder,
) -> (Vec<ResultView>, bool) {
    let q = ask.q.trim();
    if q.is_empty() {
        return (Vec::new(), false);
    }
    match ask.list {
        List::Keywords => match discover::search_keywords(state, q).await {
            Ok(found) => (
                found
                    .into_iter()
                    .take(20)
                    .map(|(id, name)| ResultView {
                        item: id.to_string(),
                        label: name,
                    })
                    .collect(),
                false,
            ),
            Err(e) => {
                tracing::debug!(error = %e, "Sammlungen: Stichwortsuche ohne Ergebnis");
                (Vec::new(), true)
            }
        },
        List::Include | List::Exclude => {
            let answer = catalog::search(state, kind_of(folder), q, lang).await;
            let results = answer
                .get("metas")
                .and_then(Value::as_array)
                .map(|metas| {
                    metas
                        .iter()
                        .filter_map(|m| {
                            let item = m.get("id")?.as_str()?.to_owned();
                            let name = m.get("name")?.as_str()?;
                            let label = match m.get("releaseInfo").and_then(Value::as_str) {
                                Some(year) if !year.is_empty() => format!("{name} ({year})"),
                                _ => name.to_owned(),
                            };
                            Some(ResultView { item, label })
                        })
                        .collect()
                })
                .unwrap_or_default();
            (results, false)
        }
    }
}

/// The page with `view`.
async fn render(state: &AppState, lang: Lang, root: &crate::web::Root, view: View<'_>) -> Response {
    let t = lang.texts();
    let collections = match load(&state.db).await {
        Ok(collections) => collections,
        Err(e) => return internal(lang, e),
    };
    let tmdb_lang = discover::central_language(state).await;
    let (genres, missing, ratings) = tokio::join!(
        genre_lists(state, &tmdb_lang, &collections),
        super::missing_access(state, t),
        filter_form::Ratings::load(state)
    );
    let form = view.submitted;
    // The value a field shows: the one of a refused request, else the stored.
    let shown = |name: &str, stored: &str| -> String {
        form.and_then(|f| form_value(f, name))
            .unwrap_or(stored)
            .to_owned()
    };
    let in_form = |marker: &str, id: Uuid| form.is_some_and(|f| form_value_is(f, marker, id));
    let mut views = Vec::new();
    let count = collections.len();
    for (ci, c) in collections.iter().enumerate() {
        let cid = c.id;
        let submitted = in_form("coll", cid);
        let folder_count = c.folders.len();
        let mut folders = Vec::new();
        let mut folder_open = false;
        for (fi, f) in c.folders.iter().enumerate() {
            let fid = f.id;
            let submitted = in_form("folder", fid);
            let show = |name: &str, stored: &str| {
                if submitted {
                    shown(&format!("{name}:{fid}"), "")
                } else {
                    stored.to_owned()
                }
            };
            let year = |name: &str| {
                f.rule
                    .get(name)
                    .and_then(Value::as_u64)
                    .map(|y| y.to_string())
                    .unwrap_or_default()
            };
            let stored_sort = f
                .rule
                .get("sort")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let sort = if submitted {
                match form.and_then(|f| form_value(f, &format!("fsort:{fid}"))) {
                    Some("rating") => "rating",
                    Some("new") => "new",
                    Some(_) => "popularity",
                    None => choice_of(stored_sort),
                }
            } else {
                choice_of(stored_sort)
            };
            let list = genres.get(f.kind.as_str());
            let stored_genres: Vec<u64> = f
                .rule
                .get("genres")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            let excluded = f.home_filters().unwrap_or_default().genres_out;
            let chosen = |genre: u32| -> &'static str {
                let value =
                    match form.filter(|f| submitted && form_has(f, &format!("fgenres:{fid}"))) {
                        Some(form) => {
                            form_value(form, &format!("fgsel:{fid}:{genre}")).unwrap_or_default()
                        }
                        None if stored_genres.contains(&u64::from(genre)) => "in",
                        None if excluded.contains(&genre) => "out",
                        None => "",
                    };
                match value {
                    "in" => "in",
                    "out" => "out",
                    _ => "",
                }
            };
            let labels = labels_of(&f.rule);
            let chips = |list: List| -> Vec<Chip> {
                let items: Vec<String> = match list {
                    List::Keywords => rule_keywords(&f.rule).iter().map(u64::to_string).collect(),
                    List::Include => f.include.clone(),
                    List::Exclude => f.exclude.clone(),
                };
                items
                    .into_iter()
                    .map(|item| {
                        let key = match list {
                            List::Keywords => format!("k:{item}"),
                            _ => item.clone(),
                        };
                        Chip {
                            label: labels.get(&key).cloned().unwrap_or_else(|| item.clone()),
                            item,
                        }
                    })
                    .collect()
            };
            let mut lists = Vec::new();
            for (list, label, help, search_label) in [
                (
                    List::Keywords,
                    t.ccoll_keywords,
                    t.ccoll_keywords_help,
                    t.ccoll_search_kw,
                ),
                (
                    List::Include,
                    t.ccoll_include,
                    t.ccoll_include_help,
                    t.ccoll_search_title,
                ),
                (
                    List::Exclude,
                    t.ccoll_exclude,
                    t.ccoll_exclude_help,
                    t.ccoll_search_title,
                ),
            ] {
                let asked = view
                    .search
                    .as_ref()
                    .filter(|a| a.folder == fid && a.list == list);
                let (results, failed) = match asked {
                    Some(ask) => {
                        let (found, failed) = search_results(state, &tmdb_lang, ask, f).await;
                        let have: HashSet<String> =
                            chips(list).into_iter().map(|c| c.item).collect();
                        let found: Vec<ResultView> = found
                            .into_iter()
                            .filter(|r| !have.contains(&r.item))
                            .collect();
                        (Some(found), failed)
                    }
                    None => (None, false),
                };
                lists.push(ListView {
                    key: list.key(),
                    label,
                    help,
                    search_label,
                    chips: chips(list),
                    q: asked.map(|a| a.q.clone()).unwrap_or_default(),
                    results,
                    results_heading: asked
                        .map(|a| t.ccoll_results.replace("{q}", a.q.trim()))
                        .unwrap_or_default(),
                    failed,
                });
            }
            let preview_asked = view.preview == Some(fid);
            let preview = if preview_asked {
                let row = f.row();
                super::preview(
                    t,
                    f.kind == "mixed",
                    central_collections::page_at(state, &row, 0, &tmdb_lang, Instant::now()),
                )
                .await
            } else {
                None
            };
            let kind_text = kind_label(t, &f.kind);
            let key = fid.to_string();
            let stored_filters = f.home_filters().unwrap_or_default();
            let filter_genres = genres_of(&genres, &f.kind);
            let filters = filter_form::view(
                t,
                &key,
                &stored_filters,
                shape_of(f),
                filter_genres.as_deref(),
                form.filter(|_| submitted),
                &ratings,
                &f.kind,
            );
            let list_view = match f.home_source() {
                Ok(Source::List {
                    provider,
                    url,
                    name,
                    ..
                }) => Some(FolderList {
                    provider: super::provider_label(provider),
                    name,
                    url: if submitted {
                        shown(&format!("furl:{fid}"), &url)
                    } else {
                        url.clone()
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
            let sort_text = match sort {
                "rating" => t.ccoll_sort_rating,
                "new" => t.ccoll_sort_new,
                _ => t.ccoll_sort_popularity,
            };
            let counts = t
                .ccoll_sum_counts
                .replace("{k}", &rule_keywords(&f.rule).len().to_string())
                .replace("{i}", &f.include.len().to_string())
                .replace("{e}", &f.exclude.len().to_string());
            let open = view.open.contains(&fid)
                || view.search.as_ref().is_some_and(|a| a.folder == fid)
                || view.preview == Some(fid);
            folder_open |= open;
            let summary = match &list_view {
                Some(l) => {
                    let name = if l.name.is_empty() {
                        l.provider.to_owned()
                    } else {
                        format!("{} · {}", l.provider, l.name)
                    };
                    format!("{kind_text} · {name} · {}", filters.summary)
                }
                None => format!("{kind_text} · {sort_text} · {counts} · {}", filters.summary),
            };
            let logo = super::source_logo(match f.home_source() {
                Ok(Source::List { provider, .. }) => Some(provider),
                _ => None,
            });
            folders.push(FolderView {
                logo,
                unreadable: unreadable(f),
                summary,
                open,
                id: key,
                kind_label: kind_text,
                mixed: f.kind == "mixed",
                list: list_view,
                filters,
                preview_shown: preview_asked,
                preview_late: preview_asked && preview.is_none(),
                heading: f.title.clone(),
                title: show("ftitle", &f.title),
                year_from: show("fyfrom", &year("year_from")),
                year_to: show("fyto", &year("year_to")),
                sorts: [
                    ("popularity", t.ccoll_sort_popularity),
                    ("rating", t.ccoll_sort_rating),
                    ("new", t.ccoll_sort_new),
                ]
                .into_iter()
                .map(|(value, label)| ChoiceView {
                    value,
                    label,
                    selected: value == sort,
                })
                .collect(),
                genres: list
                    .map(|l| {
                        l.iter()
                            .map(|(id, name)| GenreView {
                                id: *id,
                                name: name.clone(),
                                state: chosen(*id),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                genres_shown: list.is_some(),
                genres_unavailable: list.is_none(),
                lists,
                first: fi == 0,
                last: fi + 1 == folder_count,
                confirm: t.ccoll_delete_folder_confirm.replace("{name}", &f.title),
                preview: preview.unwrap_or_default(),
            });
        }
        let (from, to, enabled) = if submitted {
            (
                shown(&format!("cfrom:{cid}"), ""),
                shown(&format!("cto:{cid}"), ""),
                form.is_some_and(|f| form_has(f, &format!("con:{cid}"))),
            )
        } else {
            (
                c.window_start
                    .as_deref()
                    .map(|d| day_for_input(d, false))
                    .unwrap_or_default(),
                c.window_end
                    .as_deref()
                    .map(|d| day_for_input(d, false))
                    .unwrap_or_default(),
                c.enabled,
            )
        };
        views.push(CollectionView {
            id: cid.to_string(),
            heading: c.title.clone(),
            summary: summary(t, c),
            open: folder_open || view.open.contains(&cid),
            title: if submitted {
                shown(&format!("ctitle:{cid}"), "")
            } else {
                c.title.clone()
            },
            backdrop: if submitted {
                shown(&format!("cimg:{cid}"), "")
            } else {
                c.backdrop_url.clone().unwrap_or_default()
            },
            from,
            to,
            enabled,
            first: ci == 0,
            last: ci + 1 == count,
            confirm: t.ccoll_delete_coll_confirm.replace("{name}", &c.title),
            can_add_folder: folder_count < MAX_FOLDERS,
            new_folder_title: shown(&format!("newf_title:{cid}"), ""),
            new_folder_kind: shown(&format!("newf_kind:{cid}"), "movie"),
            new_folder_src: shown(&format!("newf_src:{cid}"), "tmdb"),
            new_folder_url: shown(&format!("newf_url:{cid}"), ""),
            folders,
        });
    }
    let confirm = view.confirm.as_ref().and_then(|step| {
        let message = match parse_step(step)? {
            Step::Delete { folder: false, id } => {
                let c = collections.iter().find(|c| c.id == id)?;
                t.ccoll_delete_coll_confirm.replace("{name}", &c.title)
            }
            Step::Delete { folder: true, id } => {
                let (_, f) = find_folder(&collections, id)?;
                t.ccoll_delete_folder_confirm.replace("{name}", &f.title)
            }
            _ => return None,
        };
        Some(ConfirmView {
            step: step.clone(),
            message,
        })
    });
    let body = layout::render(&CollectionsTemplate {
        t,
        head: super::head(t, Tab::Collections),
        access_hints: missing.iter().map(|(_, m)| *m).collect(),
        access_path: super::ACCESS_PATH,
        csrf: &root.csrf,
        action: COLLECTIONS_PATH,
        static_prefix: STATIC_PREFIX,
        asset_version: asset_version(),
        collections: views,
        notice: view.notice,
        error: view.error,
        confirm,
        catalogs_off: !tivio_settings::enabled(&state.db, tivio_settings::SERVE_SERIES_META).await,
        can_add: count < MAX_COLLECTIONS,
        new_title: form
            .and_then(|f| form_value(f, "newc_title"))
            .unwrap_or_default()
            .to_owned(),
        refused: form.is_some(),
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

/// Whether the form carries `marker=<id>` (a row it submits).
fn form_value_is(form: &[(String, String)], marker: &str, id: Uuid) -> bool {
    let id = id.to_string();
    form.iter().any(|(n, v)| n == marker && *v == id)
}

/// The page again (status 400) with `error`, the entered values kept.
async fn refuse(
    state: &AppState,
    lang: Lang,
    root: &crate::web::Root,
    form: &[(String, String)],
    error: &'static str,
    open: Vec<Uuid>,
) -> Response {
    render(
        state,
        lang,
        root,
        View {
            open,
            error: Some(error),
            submitted: Some(form),
            status: Some(StatusCode::BAD_REQUEST),
            ..View::default()
        },
    )
    .await
}

// --- Saving --------------------------------------------------------------------

/// What a request did besides the edits: where to go, and what to drop.
struct Done {
    /// `hinweis` and anchor of the page that follows.
    location: String,
    /// The collection or folder the page shows open.
    open: Option<Uuid>,
    /// The edits or the step wrote something.
    wrote: bool,
    /// Folders whose cached pages are dropped.
    forget: Vec<Uuid>,
}

async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let refuse = |error, open| refuse(&state, lang, &root, &form, error, open);
    if form.len() > MAX_FIELDS {
        return refuse(t.ccoll_err_bad, Vec::new()).await;
    }
    let Some(step) = parse_step(form_value(&form, "step").unwrap_or_default()) else {
        return refuse(t.ccoll_err_bad, Vec::new()).await;
    };
    let stored = match load(&state.db).await {
        Ok(stored) => stored,
        Err(e) => return internal(lang, e),
    };
    // The rows the step names must exist.
    let known = match &step {
        Step::Save | Step::AddCollection => true,
        Step::AddFolder(id) => stored.iter().any(|c| c.id == *id),
        Step::Move {
            folder: false, id, ..
        }
        | Step::Delete { folder: false, id } => stored.iter().any(|c| c.id == *id),
        Step::Move {
            folder: true, id, ..
        }
        | Step::Delete { folder: true, id } => find_folder(&stored, *id).is_some(),
        Step::Add { folder, .. }
        | Step::Remove { folder, .. }
        | Step::Search { folder, .. }
        | Step::Preview(folder) => find_folder(&stored, *folder).is_some(),
    };
    if !known {
        return refuse(t.ccoll_err_gone, Vec::new()).await;
    }
    // Deleting asks first: without the confirmation nothing is written and
    // the page shows the question (script asks itself and confirms for us).
    if let Step::Delete { .. } = step
        && form_value(&form, "confirmed") != Some("1")
    {
        return render(
            &state,
            lang,
            &root,
            View {
                confirm: Some(form_value(&form, "step").unwrap_or_default().to_owned()),
                ..View::default()
            },
        )
        .await;
    }
    let tmdb_lang = discover::central_language(&state).await;
    let genres = if form
        .iter()
        .any(|(n, _)| n.starts_with("fgenres:") || n.starts_with("fgs:"))
    {
        genre_lists(&state, &tmdb_lang, &stored).await
    } else {
        HashMap::new()
    };
    let ratings = filter_form::Ratings::load(&state).await;
    let mut edits = read_edits(t, &form, &stored, &genres, &ratings);
    // A move or a delete does not wait for an invalid edit elsewhere on the
    // form: that edit is simply not saved.
    let lenient = matches!(step, Step::Move { .. } | Step::Delete { .. });
    if let Some((row, message)) = edits.error
        && !lenient
    {
        return refuse(message, row.into_iter().collect()).await;
    }
    // Changed list addresses are checked at their provider (not for a move
    // or a delete: those keep the stored address).
    for edit in &mut edits.folders {
        let Some(url) = edit.list_url.take() else {
            continue;
        };
        if lenient {
            continue;
        }
        let kind = find_folder(&stored, edit.id)
            .and_then(|(_, f)| KindChoice::parse(&f.kind))
            .unwrap_or(KindChoice::Mixed);
        match check_list(&state, t, &url, kind).await {
            Ok(checked) => edit.list = Some(checked),
            Err(message) => return refuse(message, vec![edit.id]).await,
        }
    }
    // A new folder from a list: the list is checked before anything is
    // written.
    let new_list = match &step {
        Step::AddFolder(collection)
            if form_value(&form, &format!("newf_src:{collection}")) == Some("list") =>
        {
            let kind =
                form_value(&form, &format!("newf_kind:{collection}")).and_then(KindChoice::parse);
            let Some(kind) = kind else {
                return refuse(t.ccoll_err_kind, vec![*collection]).await;
            };
            let url = form_value(&form, &format!("newf_url:{collection}")).unwrap_or_default();
            match check_list(&state, t, url, kind).await {
                Ok(checked) => Some((checked, kind)),
                Err(message) => return refuse(message, vec![*collection]).await,
            }
        }
        _ => None,
    };
    let result = write(
        &state,
        t,
        &root,
        &form,
        &stored,
        (&edits.collections, &edits.folders),
        &step,
        new_list.as_ref(),
    )
    .await;
    let done = match result {
        Ok(done) => done,
        Err(Fail::Refuse(message)) => return refuse(message, step_rows(&step)).await,
        Err(Fail::Db(e)) => return internal(lang, e),
    };
    for id in &done.forget {
        central_collections::forget_folder(*id);
    }
    let mut location = done.location;
    if let Some(open) = done.open {
        location = with_param(&location, "offen", &open.to_string());
    }
    if let Some(id) = edits.unreadable.first() {
        location = with_param(&location, "unlesbar", &id.to_string());
    }
    if done.wrote
        && let Err(e) = central_collections::deliver_now(&state).await
    {
        tracing::warn!(error = %e, "Sammlungen: Verteilung fehlgeschlagen");
        location = with_param(&location, "warn", "1");
    }
    see_other(&location)
}

/// `path?a=b#anchor` with `name=value` among the parameters.
fn with_param(location: &str, name: &str, value: &str) -> String {
    let (path, anchor) = match location.split_once('#') {
        Some((path, anchor)) => (path, format!("#{anchor}")),
        None => (location, String::new()),
    };
    let join = if path.contains('?') { '&' } else { '?' };
    format!("{path}{join}{name}={value}{anchor}")
}

/// The collection or folder a step is about (shown open).
fn step_rows(step: &Step) -> Vec<Uuid> {
    match step {
        Step::Save | Step::AddCollection => Vec::new(),
        Step::AddFolder(id) | Step::Preview(id) => vec![*id],
        Step::Move { id, .. } | Step::Delete { id, .. } => vec![*id],
        Step::Add { folder, .. } | Step::Remove { folder, .. } | Step::Search { folder, .. } => {
            vec![*folder]
        }
    }
}

/// The edits and the step in one transaction. A refusal rolls everything
/// back. `new_list` is the checked list of a new folder from a list.
#[allow(clippy::too_many_arguments)]
async fn write(
    state: &AppState,
    t: &'static Texts,
    root: &crate::web::Root,
    form: &[(String, String)],
    stored: &[Collection],
    (collection_edits, folder_edits): (&[CollectionEdit], &[FolderEdit]),
    step: &Step,
    new_list: Option<&(CheckedList, KindChoice)>,
) -> Result<Done, Fail> {
    let mut tx = state.db.begin().await?;
    let mut forget = Vec::new();
    let mut changed = 0u32;
    for edit in collection_edits {
        let Some(old) = stored.iter().find(|c| c.id == edit.id) else {
            continue;
        };
        if old.title == edit.title
            && old.backdrop_url == edit.backdrop
            && old.window_start == edit.start
            && old.window_end == edit.end
            && old.enabled == edit.enabled
        {
            continue;
        }
        sqlx::query(
            "UPDATE tivio.central_collections
                SET title = $2, backdrop_url = $3, window_start = $4, window_end = $5, enabled = $6
              WHERE id = $1",
        )
        .bind(edit.id)
        .bind(&edit.title)
        .bind(&edit.backdrop)
        .bind(&edit.start)
        .bind(&edit.end)
        .bind(edit.enabled)
        .execute(&mut *tx)
        .await?;
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_UPDATE,
            &format!("central_collection:{}", edit.id),
            json!({
                "title": edit.title,
                "backdrop_url": edit.backdrop,
                "window": [edit.start, edit.end],
                "enabled": edit.enabled,
            }),
        )
        .await?;
        changed += 1;
    }
    for edit in folder_edits {
        let Some((_, old)) = find_folder(stored, edit.id) else {
            continue;
        };
        let filters = edit.filters.to_json();
        let filters_changed = old.home_filters().map(|f| f.to_json()).ok() != Some(filters.clone());
        if old.title == edit.title
            && old.rule == edit.rule
            && !filters_changed
            && edit.list.is_none()
        {
            continue;
        }
        // A TMDB folder keeps its rule as source; its stored copy is written
        // along.
        let source = match (&edit.list, old.home_source()) {
            (Some(list), _) => list.source(),
            (None, Ok(list @ Source::List { .. })) => list,
            (None, Ok(Source::Tmdb { .. })) => Source::of_folder(&edit.rule),
            // Unreadable: left out in `read_edits`, never overwritten here.
            (None, Err(_)) => continue,
        };
        sqlx::query("UPDATE tivio.central_collection_folders SET title = $2 WHERE id = $1")
            .bind(edit.id)
            .bind(&edit.title)
            .execute(&mut *tx)
            .await?;
        // The values of the first row (its title follows the folder's).
        let Some(row) = first_row(&mut tx, edit.id).await? else {
            return Err(Fail::Refuse(t.ccoll_err_gone));
        };
        sqlx::query(
            "UPDATE tivio.central_collection_rows
                SET title = $2, rule = $3, filters = $4, source = $5
              WHERE id = $1",
        )
        .bind(row)
        .bind(&edit.title)
        .bind(&edit.rule)
        .bind(&filters)
        .bind(source.to_json())
        .execute(&mut *tx)
        .await?;
        let mut details = json!({"title": edit.title, "rule": edit.rule});
        if filters_changed {
            details["filters"] = filters;
        }
        if edit.list.is_some() {
            details["source"] = source.to_json();
        }
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_FOLDER_UPDATE,
            &format!("central_collection_folder:{}", edit.id),
            details,
        )
        .await?;
        forget.push(edit.id);
        changed += 1;
    }
    let mut wrote = changed > 0;
    let mut open = None;
    let location = match step {
        Step::Save => format!("{COLLECTIONS_PATH}?hinweis=saved&n={changed}"),
        Step::AddCollection => {
            let id = add_collection(&mut tx, t, root, form).await?;
            wrote = true;
            open = Some(id);
            format!("{COLLECTIONS_PATH}?hinweis=added_coll#coll-{id}")
        }
        Step::AddFolder(collection) => {
            let id = add_folder(&mut tx, t, root, form, *collection, new_list).await?;
            wrote = true;
            open = Some(id);
            format!("{COLLECTIONS_PATH}?hinweis=added_folder#folder-{id}")
        }
        Step::Move { folder, up, id } => {
            let moved = move_row(&mut tx, root, *folder, *up, *id).await?;
            wrote |= moved;
            open = Some(*id);
            let anchor = if *folder { "folder" } else { "coll" };
            format!("{COLLECTIONS_PATH}?hinweis=moved#{anchor}-{id}")
        }
        Step::Delete { folder, id } => {
            forget.extend(delete_row(&mut tx, t, root, stored, *folder, *id).await?);
            wrote = true;
            if *folder {
                let collection = find_folder(stored, *id).map(|(c, _)| c.id);
                open = collection;
                match collection {
                    Some(c) => format!("{COLLECTIONS_PATH}?hinweis=deleted_folder#coll-{c}"),
                    None => format!("{COLLECTIONS_PATH}?hinweis=deleted_folder"),
                }
            } else {
                format!("{COLLECTIONS_PATH}?hinweis=deleted_coll")
            }
        }
        Step::Add { list, folder, item } => {
            let label = form_value(form, &format!("lbl:{}:{folder}:{item}", list.key()))
                .and_then(clean_label);
            change_list(&mut tx, t, root, *list, *folder, item, label, true).await?;
            forget.push(*folder);
            wrote = true;
            open = Some(*folder);
            format!("{COLLECTIONS_PATH}?hinweis=changed#folder-{folder}")
        }
        Step::Remove { list, folder, item } => {
            change_list(&mut tx, t, root, *list, *folder, item, None, false).await?;
            forget.push(*folder);
            wrote = true;
            open = Some(*folder);
            format!("{COLLECTIONS_PATH}?hinweis=changed#folder-{folder}")
        }
        Step::Search { list, folder } => {
            let q = form_value(form, &format!("q:{}:{folder}", list.key()))
                .map(str::trim)
                .unwrap_or_default();
            if q.is_empty() {
                return Err(Fail::Refuse(t.ccoll_err_query));
            }
            let q: String = q.chars().take(100).collect();
            let q: String = form_urlencoded::byte_serialize(q.as_bytes()).collect();
            open = Some(*folder);
            format!(
                "{COLLECTIONS_PATH}?suche={}:{folder}&q={q}#folder-{folder}",
                list.key()
            )
        }
        Step::Preview(folder) => {
            open = Some(*folder);
            format!("{COLLECTIONS_PATH}?vorschau={folder}#folder-{folder}")
        }
    };
    tx.commit().await?;
    Ok(Done {
        location,
        open,
        wrote,
        forget,
    })
}

/// "Sammlung anlegen": a new collection at the end, on, always active.
async fn add_collection(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    form: &[(String, String)],
) -> Result<Uuid, Fail> {
    let title = form_value(form, "newc_title")
        .and_then(clean_title)
        .ok_or(Fail::Refuse(t.ccoll_err_title))?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM tivio.central_collections")
        .fetch_one(&mut *tx)
        .await?;
    if usize::try_from(total).unwrap_or(usize::MAX) >= MAX_COLLECTIONS {
        return Err(Fail::Refuse(t.ccoll_err_limit_coll));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collections (title, position)
         VALUES ($1, (SELECT coalesce(max(position), 0) + 1 FROM tivio.central_collections))
         RETURNING id",
    )
    .bind(&title)
    .fetch_one(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_CREATE,
        &format!("central_collection:{id}"),
        json!({"title": title}),
    )
    .await?;
    Ok(id)
}

/// "Ordner anlegen": a new folder at the end of `collection`, with an empty
/// rule (TMDB's default order), or from the checked list `new_list` (two
/// folders, "… (Filme)" and "… (Serien)", for a list shown as both apart).
/// Returns the (first) new folder.
async fn add_folder(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    form: &[(String, String)],
    collection: Uuid,
    new_list: Option<&(CheckedList, KindChoice)>,
) -> Result<Uuid, Fail> {
    let typed = form_value(form, &format!("newf_title:{collection}")).unwrap_or_default();
    let new: Vec<(String, &str, Source)> = match new_list {
        Some((list, kind)) => {
            // No title typed: the list's name.
            let title = if typed.trim().is_empty() {
                clean_title(&list.name).unwrap_or_else(|| {
                    format!("{} {}", super::provider_label(list.provider), list.id)
                })
            } else {
                clean_title(typed).ok_or(Fail::Refuse(t.ccoll_err_title))?
            };
            let source = list.source();
            match kind {
                KindChoice::Movie => vec![(title, "movie", source)],
                KindChoice::Series => vec![(title, "series", source)],
                KindChoice::Mixed => vec![(title, "mixed", source)],
                KindChoice::Split => vec![
                    (
                        with_suffix(&title, t.home_suffix_movies),
                        "movie",
                        source.clone(),
                    ),
                    (with_suffix(&title, t.home_suffix_series), "series", source),
                ],
            }
        }
        None => {
            let title = clean_title(typed).ok_or(Fail::Refuse(t.ccoll_err_title))?;
            let kind = form_value(form, &format!("newf_kind:{collection}")).unwrap_or_default();
            let kind = match kind {
                "movie" => "movie",
                "series" => "series",
                "split" | "mixed" => return Err(Fail::Refuse(t.home_err_kind_list)),
                _ => return Err(Fail::Refuse(t.ccoll_err_kind)),
            };
            vec![(title, kind, Source::of_folder(&json!({})))]
        }
    };
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.central_collection_folders WHERE collection_id = $1",
    )
    .bind(collection)
    .fetch_one(&mut *tx)
    .await?;
    if usize::try_from(total).unwrap_or(usize::MAX) + new.len() > MAX_FOLDERS {
        return Err(Fail::Refuse(t.ccoll_err_limit_folder));
    }
    let mut first = None;
    for (title, kind, source) in new {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO tivio.central_collection_folders (collection_id, title, position)
             VALUES ($1, $2,
                     (SELECT coalesce(max(position), 0) + 1
                        FROM tivio.central_collection_folders WHERE collection_id = $1))
             RETURNING id",
        )
        .bind(collection)
        .bind(&title)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO tivio.central_collection_rows (folder_id, title, kind, rule, source, filters)
             VALUES ($1, $2, $3, '{}'::jsonb, $4, '{}'::jsonb)",
        )
        .bind(id)
        .bind(&title)
        .bind(kind)
        .bind(source.to_json())
        .execute(&mut *tx)
        .await?;
        let mut details = json!({"collection": collection, "title": title, "kind": kind});
        if let Source::List { .. } = source {
            details["source"] = source.to_json();
        }
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_FOLDER_CREATE,
            &format!("central_collection_folder:{id}"),
            details,
        )
        .await?;
        first.get_or_insert(id);
    }
    first.ok_or(Fail::Refuse(t.ccoll_err_bad))
}

/// `title` and `suffix`, the title cut so that both fit [`MAX_TITLE_CHARS`].
fn with_suffix(title: &str, suffix: &str) -> String {
    let room = MAX_TITLE_CHARS.saturating_sub(suffix.chars().count() + 1);
    let head: String = title.chars().take(room).collect();
    format!("{} {suffix}", head.trim_end())
}

/// Moves a collection (or a folder within its collection) one step and
/// renumbers its neighbours 1..n. Returns whether the order changed.
async fn move_row(
    tx: &mut PgConnection,
    root: &crate::web::Root,
    folder: bool,
    up: bool,
    id: Uuid,
) -> Result<bool, Fail> {
    let (table, group): (&str, Option<Uuid>) = if folder {
        let collection: Option<Uuid> = sqlx::query_scalar(
            "SELECT collection_id FROM tivio.central_collection_folders WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        ("tivio.central_collection_folders", collection)
    } else {
        ("tivio.central_collections", None)
    };
    let rows: Vec<(Uuid, i32)> = if folder {
        sqlx::query_as(&format!(
            "SELECT id, position FROM {table} WHERE collection_id = $1 ORDER BY position, id FOR UPDATE"
        ))
        .bind(group)
        .fetch_all(&mut *tx)
        .await?
    } else {
        sqlx::query_as(&format!(
            "SELECT id, position FROM {table} ORDER BY position, id FOR UPDATE"
        ))
        .fetch_all(&mut *tx)
        .await?
    };
    let mut order: Vec<(Uuid, i32)> = rows;
    let Some(at) = order.iter().position(|(i, _)| *i == id) else {
        return Ok(false);
    };
    let to = if up {
        at.checked_sub(1)
    } else {
        Some(at + 1).filter(|n| *n < order.len())
    };
    let Some(to) = to else { return Ok(false) };
    order.swap(at, to);
    let mut position_of_moved = 0;
    for (i, (row, old)) in order.iter().enumerate() {
        let position = i32::try_from(i + 1).unwrap_or(i32::MAX);
        if *row == id {
            position_of_moved = position;
        }
        if *old != position {
            sqlx::query(&format!("UPDATE {table} SET position = $2 WHERE id = $1"))
                .bind(row)
                .bind(position)
                .execute(&mut *tx)
                .await?;
        }
    }
    let (action, target) = if folder {
        (
            AUDIT_FOLDER_UPDATE,
            format!("central_collection_folder:{id}"),
        )
    } else {
        (AUDIT_UPDATE, format!("central_collection:{id}"))
    };
    db::audit(
        &mut *tx,
        &root.actor,
        action,
        &target,
        json!({"position": position_of_moved}),
    )
    .await?;
    Ok(true)
}

/// Deletes a collection (with its folders) or a folder. Returns the folders
/// gone, whose cached pages are to be dropped.
async fn delete_row(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    stored: &[Collection],
    folder: bool,
    id: Uuid,
) -> Result<Vec<Uuid>, Fail> {
    let (gone, deleted) = if folder {
        let n = sqlx::query("DELETE FROM tivio.central_collection_folders WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        (vec![id], n)
    } else {
        let n = sqlx::query("DELETE FROM tivio.central_collections WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let gone = stored
            .iter()
            .filter(|c| c.id == id)
            .flat_map(|c| c.folders.iter().map(|f| f.id))
            .collect();
        (gone, n)
    };
    if deleted == 0 {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    }
    let (action, target) = if folder {
        (
            AUDIT_FOLDER_DELETE,
            format!("central_collection_folder:{id}"),
        )
    } else {
        (AUDIT_DELETE, format!("central_collection:{id}"))
    };
    db::audit(&mut *tx, &root.actor, action, &target, json!({})).await?;
    Ok(gone)
}

/// Chooses (`add`) or drops a keyword, an included or an excluded title of
/// a folder. A title is in one of the two lists only: choosing it for one
/// takes it out of the other. Keywords are stored as numbers, titles as
/// Stremio ids; `label` is the name kept for the page.
#[allow(clippy::too_many_arguments)]
async fn change_list(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    list: List,
    folder: Uuid,
    item: &str,
    label: Option<String>,
    add: bool,
) -> Result<(), Fail> {
    let Some(row_id) = first_row(&mut *tx, folder).await? else {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    };
    let (rule, mut include, mut exclude): (Value, Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT rule, include, exclude FROM tivio.central_collection_rows WHERE id = $1",
    )
    .bind(row_id)
    .fetch_one(&mut *tx)
    .await?;
    let mut rule = rule.as_object().cloned().unwrap_or_default();
    let mut labels: Map<String, Value> = rule
        .get("labels")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut keywords: Vec<u64> = rule_keywords(&Value::Object(rule.clone()));
    match list {
        List::Keywords => {
            let id = keyword_id(item).ok_or(Fail::Refuse(t.ccoll_err_ref))?;
            let key = format!("k:{id}");
            if add {
                if !keywords.contains(&id) {
                    if keywords.len() >= MAX_KEYWORDS {
                        return Err(Fail::Refuse(t.ccoll_err_limit_kw));
                    }
                    keywords.push(id);
                }
                labels.insert(key, json!(label.unwrap_or_else(|| id.to_string())));
            } else {
                keywords.retain(|k| *k != id);
                labels.remove(&key);
            }
        }
        List::Include | List::Exclude => {
            if !valid_ref(item) {
                return Err(Fail::Refuse(t.ccoll_err_ref));
            }
            let (mine, other) = match list {
                List::Include => (&mut include, &mut exclude),
                _ => (&mut exclude, &mut include),
            };
            if add {
                if !mine.iter().any(|i| i == item) {
                    if mine.len() >= MAX_TITLES {
                        return Err(Fail::Refuse(t.ccoll_err_limit_list));
                    }
                    mine.push(item.to_owned());
                }
                other.retain(|i| i != item);
                if let Some(label) = label {
                    labels.insert(item.to_owned(), json!(label));
                }
            } else {
                mine.retain(|i| i != item);
                if !other.iter().any(|i| i == item) {
                    labels.remove(item);
                }
            }
        }
    }
    rule.insert("keywords".to_owned(), json!(keywords));
    if labels.is_empty() {
        rule.remove("labels");
    } else {
        rule.insert("labels".to_owned(), Value::Object(labels));
    }
    let rule = Value::Object(rule);
    sqlx::query(
        "UPDATE tivio.central_collection_rows SET rule = $2, include = $3, exclude = $4
          WHERE id = $1",
    )
    .bind(row_id)
    .bind(&rule)
    .bind(&include)
    .bind(&exclude)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_FOLDER_UPDATE,
        &format!("central_collection_folder:{folder}"),
        json!({"list": list.key(), "item": item, "added": add}),
    )
    .await?;
    Ok(())
}
