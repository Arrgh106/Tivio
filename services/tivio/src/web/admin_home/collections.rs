//! The tab "Sammlungen" of Root's page "Startseite" ([`COLLECTIONS_PATH`]):
//! the collections ([`crate::central_collections`], tables
//! `tivio.central_collections`, `.central_collection_folders` and
//! `.central_collection_rows`).
//!
//! One form holds every collection (title, picture, yearly window `MM-DD`
//! to `MM-DD`, view in the apps, switch), every folder (title and its tile:
//! picture address, a TMDB provider logo to fill it, shape, color, with a
//! preview of the tile) and every row of a folder (title; for a TMDB rule
//! years, order, genres and keywords; for a list its address; the filters
//! of [`super::filter_form`], which never apply to added titles); it
//! saves through the bar of unsaved changes (`settings-form.js`; without
//! script it has a save button of its own). All other buttons (`step`:
//! move, delete, choose or drop a keyword or title, search, preview, add)
//! submit the same form: the edits are saved first, then the step is taken,
//! so nothing typed is lost. A search leads to the page again with its
//! results; choosing a result stores a number (keyword) or a Stremio id
//! (`tt...`, `tmdb:<id>`; titles) together with its name, kept in the
//! row's rule (`labels`) so the page needs no lookup to show it.
//!
//! A row's source is chosen when it is added: a TMDB rule (filled from
//! TMDB as before) or a list address (MDBList, Trakt, TMDB), checked at its
//! provider; a list can be shown as movies, series, both as two rows or
//! both in one (mixed). A new folder gets its first row (two for "apart")
//! the same way.
//!
//! The tile's picture comes one of three ways (`fmode:<id>`): a logo
//! (`flogo:<id>`, an address on TMDB's image server, kept in `tile_logo`:
//! Tivio makes the picture, [`crate::tile_image`]), a picture address of
//! one's own (`fcover:<id>`, kept in `cover_url`) or none (the app shows
//! the title). The logos to pick from ([`network_logos::search_logos`]):
//! without a search term the streaming services of the server's country
//! with their networks' wordmarks, else the networks and services whose
//! name holds the term, A–Z, networks first. `collection-tiles.js` searches
//! as one types (Root's JSON route [`LOGOS_PATH`]) and suggests the brand's
//! color when a logo is picked; without script the search button
//! (`step=logos:<folder>`) saves the edits and shows the page again with
//! the hits as choices. The preview shows the real picture: the saved one
//! from `/tiles/…`, unsaved changes from Root's route [`TILE_PREVIEW_PATH`]
//! (drawn, not kept); a picture address of one's own as the apps show it.
//!
//! Deleting asks first (`confirm()` with script, else a confirmation step on
//! the page). Every change has an audit entry (`central_collection.create`,
//! `.update`, `.delete`, `.folder_create`, `.folder_update`,
//! `.folder_delete`, `.row_create`, `.row_update`, `.row_delete`; target
//! `central_collection:{id}`, `central_collection_folder:{id}` or
//! `central_collection_row:{id}`); a changed row drops its folder's cached
//! pages ([`central_collections::forget_folder`]) and a save puts the
//! collections into the profiles at once ([`central_collections::deliver_now`]).
//! Every write to a folder or its rows locks the folder first, so a folder
//! deleted meanwhile gives the message "gone", never a half write.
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
use url::Url;
use uuid::Uuid;

use super::filter_form::{self, Shape};
use super::{COLLECTIONS_PATH, CheckedList, KindChoice, PreviewItem, Tab, check_list};
use crate::AppState;
use crate::catalog;
use crate::central_collections::{self, Folder, Row, VIEW_HOME, VIEW_TABBED_GRID};
use crate::db;
use crate::home_source::{ListProvider, Source};
use crate::i18n::{Lang, Texts};
use crate::network_logos::{self, LogoChoice, LogoOrigin};
use crate::tile_image;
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
/// Rows a folder may have at most.
const MAX_ROWS: usize = 20;
/// Keywords a row may have at most.
const MAX_KEYWORDS: usize = 20;
/// Included titles, and excluded titles, a row may have at most.
const MAX_TITLES: usize = 100;
/// Longest title (characters; the tables allow the same).
const MAX_TITLE_CHARS: usize = 100;
/// Longest name kept for a keyword or title.
const MAX_LABEL_CHARS: usize = 100;
/// Longest Stremio id taken.
const MAX_REF_CHARS: usize = 40;
/// Longest tile picture address (the table allows the same).
const MAX_COVER_CHARS: usize = 2000;
/// Form fields a request may carry at most.
const MAX_FIELDS: usize = 6000;
/// Years a row accepts.
const YEARS: std::ops::RangeInclusive<u16> = 1900..=2100;
/// The tile shapes (`tileShape`).
const SHAPE_POSTER: &str = "POSTER";
const SHAPE_LANDSCAPE: &str = "LANDSCAPE";
/// The ways to a tile picture (`fmode:<id>`).
const MODE_LOGO: &str = "logo";
const MODE_URL: &str = "url";
const MODE_NONE: &str = "none";
/// Root's logo search as JSON (`?q=`), for `collection-tiles.js`.
pub const LOGOS_PATH: &str = "/manage/verwaltung/startseite/sammlungen/logos";
/// Root's preview of a tile picture (`?logo=&color=&shape=`): drawn now,
/// nothing kept.
pub const TILE_PREVIEW_PATH: &str = "/manage/verwaltung/startseite/sammlungen/kachel";

const AUDIT_CREATE: &str = "central_collection.create";
const AUDIT_UPDATE: &str = "central_collection.update";
const AUDIT_DELETE: &str = "central_collection.delete";
const AUDIT_FOLDER_CREATE: &str = "central_collection.folder_create";
const AUDIT_FOLDER_UPDATE: &str = "central_collection.folder_update";
const AUDIT_FOLDER_DELETE: &str = "central_collection.folder_delete";
const AUDIT_ROW_CREATE: &str = "central_collection.row_create";
const AUDIT_ROW_UPDATE: &str = "central_collection.row_update";
const AUDIT_ROW_DELETE: &str = "central_collection.row_delete";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(COLLECTIONS_PATH, get(page).post(save))
        .route(LOGOS_PATH, get(logos_json))
        .route(TILE_PREVIEW_PATH, get(tile_preview))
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
    /// A search's list and row: `kw:<row>`, `in:<row>`, `ex:<row>`.
    #[serde(default)]
    suche: String,
    #[serde(default)]
    q: String,
    /// The row whose preview to show.
    #[serde(default)]
    vorschau: String,
    /// The collection, folder or row to show open.
    #[serde(default)]
    offen: String,
    /// The folder whose logo search to show (the search without script).
    #[serde(default)]
    logos: String,
    /// Its search term.
    #[serde(default)]
    lq: String,
    /// A row whose stored settings could not be read (its edits were not
    /// saved).
    #[serde(default)]
    unlesbar: String,
}

// --- What a request may do -----------------------------------------------------

/// The three lists of a row that are chosen from search results.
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

/// What a move or a delete is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Collection,
    Folder,
    Row,
}

impl Target {
    fn of(key: &str) -> Option<Target> {
        match key {
            "c" => Some(Target::Collection),
            "f" => Some(Target::Folder),
            "r" => Some(Target::Row),
            _ => None,
        }
    }

    /// The page's anchor prefix (`coll-<id>`, `folder-<id>`, `row-<id>`).
    fn anchor(self) -> &'static str {
        match self {
            Target::Collection => "coll",
            Target::Folder => "folder",
            Target::Row => "row",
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
    AddRow(Uuid),
    Move {
        what: Target,
        up: bool,
        id: Uuid,
    },
    Delete {
        what: Target,
        id: Uuid,
    },
    Add {
        list: List,
        row: Uuid,
        item: String,
    },
    Remove {
        list: List,
        row: Uuid,
        item: String,
    },
    Search {
        list: List,
        row: Uuid,
    },
    Preview(Uuid),
    /// The logo search of a folder (without script).
    Logos(Uuid),
}

/// `kw:<row>:<item>` as (list, row, item).
fn list_item(value: &str) -> Option<(List, Uuid, String)> {
    let mut parts = value.splitn(3, ':');
    let list = List::of(parts.next()?)?;
    let row = Uuid::parse_str(parts.next()?).ok()?;
    let item = parts.next()?;
    (!item.is_empty()).then(|| (list, row, item.to_owned()))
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
        "addrow" => Uuid::parse_str(rest).ok().map(Step::AddRow),
        "preview" => Uuid::parse_str(rest).ok().map(Step::Preview),
        "logos" => Uuid::parse_str(rest).ok().map(Step::Logos),
        "up" | "down" | "del" => {
            let (what, id) = rest.split_once(':')?;
            let what = Target::of(what)?;
            let id = Uuid::parse_str(id).ok()?;
            Some(match head {
                "del" => Step::Delete { what, id },
                _ => Step::Move {
                    what,
                    up: head == "up",
                    id,
                },
            })
        }
        "add" | "rm" => {
            let (list, row, item) = list_item(rest)?;
            Some(if head == "add" {
                Step::Add { list, row, item }
            } else {
                Step::Remove { list, row, item }
            })
        }
        "search" => {
            let (key, row) = rest.split_once(':')?;
            Some(Step::Search {
                list: List::of(key)?,
                row: Uuid::parse_str(row).ok()?,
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

/// A collection as this page edits it, with its folders and their rows
/// ([`central_collections::folders_of`]).
#[derive(Debug, Clone)]
struct Collection {
    id: Uuid,
    title: String,
    backdrop_url: Option<String>,
    window_start: Option<String>,
    window_end: Option<String>,
    enabled: bool,
    view_mode: String,
    folders: Vec<Folder>,
}

type CollectionRow = (
    Uuid,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    String,
);

/// Every collection with its folders and rows, in their order.
async fn load(db: &PgPool) -> Result<Vec<Collection>, sqlx::Error> {
    let rows: Vec<CollectionRow> = sqlx::query_as(
        "SELECT id, title, backdrop_url, window_start, window_end, enabled, view_mode
           FROM tivio.central_collections ORDER BY position, id",
    )
    .fetch_all(db)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let folders = central_collections::folders_of(db, &ids).await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, title, backdrop_url, window_start, window_end, enabled, view_mode)| Collection {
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
                view_mode,
            },
        )
        .collect())
}

fn find_folder(collections: &[Collection], id: Uuid) -> Option<(&Collection, &Folder)> {
    collections
        .iter()
        .find_map(|c| c.folders.iter().find(|f| f.id == id).map(|f| (c, f)))
}

fn find_row(collections: &[Collection], id: Uuid) -> Option<(&Folder, &Row)> {
    collections
        .iter()
        .flat_map(|c| &c.folders)
        .find_map(|f| f.rows.iter().find(|r| r.id == id).map(|r| (f, r)))
}

/// Locks the folder `id` for the rest of the transaction, before its rows
/// are read or written; a folder deleted meanwhile is "gone".
async fn lock_folder(tx: &mut PgConnection, t: &'static Texts, id: Uuid) -> Result<(), Fail> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM tivio.central_collection_folders WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    found.map(|_| ()).ok_or(Fail::Refuse(t.ccoll_err_gone))
}

/// The folder of the row `id` (`None`: the row is gone).
async fn folder_of_row(tx: &mut PgConnection, id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT folder_id FROM tivio.central_collection_rows WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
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

/// A tile picture address as stored: trimmed, at most [`MAX_COVER_CHARS`],
/// starting with `https://`, without spaces or control characters, a real
/// address with a host and without user or password.
fn valid_cover(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() > MAX_COVER_CHARS
        || !text.starts_with("https://")
        // `https:///a.png` would be read as the host `a.png`.
        || text["https://".len()..].starts_with(['/', '\\'])
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    let ok = url.scheme() == "https"
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none();
    ok.then(|| text.to_owned())
}

/// A tile color as stored: `#RRGGBB` in capitals (also typed without `#`).
fn valid_color(text: &str) -> Option<String> {
    let text = text.trim();
    let hex = text.strip_prefix('#').unwrap_or(text);
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_uppercase()))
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

fn shape_label(t: &'static Texts, shape: &str) -> &'static str {
    if shape == SHAPE_LANDSCAPE {
        t.ccoll_shape_landscape
    } else {
        t.ccoll_shape_poster
    }
}

fn kind_of(row: &Row) -> Kind {
    if row.kind == "series" {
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

/// The TMDB provider ids of a rule (`with_watch_providers`).
fn rule_providers(rule: &Value) -> Vec<u32> {
    rule.get("providers")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_u64)
                .filter_map(|n| u32::try_from(n).ok())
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
    view_mode: &'static str,
}

struct FolderEdit {
    id: Uuid,
    title: String,
    /// `tile_logo`: the logo Tivio makes the picture from.
    logo: Option<String>,
    cover: Option<String>,
    shape: &'static str,
    color: Option<String>,
}

struct RowEdit {
    id: Uuid,
    folder: Uuid,
    title: String,
    rule: Value,
    filters: crate::home_source::Filters,
    /// A new list address (checked in [`save`] before anything is written).
    list_url: Option<String>,
    list: Option<CheckedList>,
}

/// The checked edits of a request, and the first entry (if known) that
/// failed with its message. An entry that fails is left out.
struct Edits {
    collections: Vec<CollectionEdit>,
    folders: Vec<FolderEdit>,
    rows: Vec<RowEdit>,
    /// Rows whose stored source or filters cannot be read: never
    /// overwritten, left out (the other edits save).
    unreadable: Vec<Uuid>,
    error: Option<(Option<Uuid>, &'static str)>,
}

/// The submitted collections, folders and rows, checked. Entries the form
/// does not carry are left alone. `genres` holds the TMDB lists by kind (a
/// kind without a list keeps its rows' stored genres).
fn read_edits(
    t: &'static Texts,
    form: &[(String, String)],
    stored: &[Collection],
    genres: &HashMap<&'static str, Vec<(u32, String)>>,
    providers: &HashMap<&'static str, Vec<(u32, String)>>,
    ratings: &filter_form::Ratings,
) -> Edits {
    let mut edits = Edits {
        collections: Vec::new(),
        folders: Vec::new(),
        rows: Vec::new(),
        unreadable: Vec::new(),
        error: None,
    };
    let mut seen = HashSet::new();
    for (name, value) in form {
        if !matches!(name.as_str(), "coll" | "folder" | "row") {
            continue;
        }
        let Ok(id) = Uuid::parse_str(value) else {
            edits.error.get_or_insert((None, t.ccoll_err_bad));
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let read = match name.as_str() {
            "coll" => match stored.iter().find(|c| c.id == id) {
                Some(c) => read_collection(t, form, c).map(|e| edits.collections.push(e)),
                None => {
                    edits.error.get_or_insert((None, t.ccoll_err_gone));
                    continue;
                }
            },
            "folder" => match find_folder(stored, id) {
                Some((_, f)) => read_folder(t, form, f).map(|e| edits.folders.push(e)),
                None => {
                    edits.error.get_or_insert((None, t.ccoll_err_gone));
                    continue;
                }
            },
            _ => match find_row(stored, id) {
                Some((_, row)) if unreadable(row) => {
                    edits.unreadable.push(id);
                    continue;
                }
                Some((_, row)) => {
                    read_row(t, form, row, genres, providers, ratings).map(|e| edits.rows.push(e))
                }
                None => {
                    edits.error.get_or_insert((None, t.ccoll_err_gone));
                    continue;
                }
            },
        };
        if let Err(message) = read {
            edits.error.get_or_insert((Some(id), message));
        }
    }
    edits
}

/// One submitted collection: title, picture, window, view and switch.
fn read_collection(
    t: &'static Texts,
    form: &[(String, String)],
    stored: &Collection,
) -> Result<CollectionEdit, &'static str> {
    let id = stored.id;
    let text = |name: &str| form_value(form, name).map(str::trim).unwrap_or_default();
    let title = clean_title(text(&format!("ctitle:{id}"))).ok_or(t.ccoll_err_title)?;
    let backdrop = match text(&format!("cimg:{id}")) {
        "" => None,
        url => Some(valid_url(url, false).ok_or(t.ccoll_err_backdrop)?),
    };
    let (start, end) = window(t, text(&format!("cfrom:{id}")), text(&format!("cto:{id}")))?;
    // The view: a form without the field keeps the stored one.
    let view_mode = match form_value(form, &format!("cview:{id}")) {
        None if stored.view_mode == VIEW_HOME => VIEW_HOME,
        None => VIEW_TABBED_GRID,
        Some(VIEW_HOME) => VIEW_HOME,
        Some(VIEW_TABBED_GRID) => VIEW_TABBED_GRID,
        Some(_) => return Err(t.ccoll_err_view),
    };
    Ok(CollectionEdit {
        id,
        title,
        backdrop,
        start,
        end,
        enabled: form_has(form, &format!("con:{id}")),
        view_mode,
    })
}

/// One submitted folder: its title and its tile. A field the form does not
/// carry keeps the stored value. The way to the picture (`fmode:<id>`):
/// `logo` keeps the chosen logo (`flogo:<id>`) and drops the address (no
/// logo chosen: the stored picture stays), `url` the address (`fcover:<id>`)
/// and drops the logo, `none` drops both. Without the field (an older form) a chosen logo wins,
/// else the address decides.
fn read_folder(
    t: &'static Texts,
    form: &[(String, String)],
    stored: &Folder,
) -> Result<FolderEdit, &'static str> {
    let id = stored.id;
    let field = |name: &str| form_value(form, &format!("{name}:{id}")).map(str::trim);
    let title = clean_title(field("ftitle").unwrap_or_default()).ok_or(t.ccoll_err_title)?;
    let chosen = match field("flogo") {
        None | Some("") => None,
        Some(url) if tile_image::is_logo_url(url) => Some(url.to_owned()),
        // The value of older pages: a TMDB logo path.
        Some(path) if discover::is_logo_path(path) => {
            Some(format!("{}{path}", discover::LOGO_BASE))
        }
        Some(_) => return Err(t.ccoll_err_logo),
    };
    let address = || -> Result<Option<String>, &'static str> {
        match field("fcover") {
            None | Some("") => Ok(None),
            Some(text) => Ok(Some(valid_cover(text).ok_or(t.ccoll_err_cover)?)),
        }
    };
    let (logo, cover) = match field("fmode") {
        Some(MODE_LOGO) => match chosen {
            Some(logo) => (Some(logo), None),
            // No logo chosen (yet): the stored picture stays, so switching
            // to the logo search never drops an address of one's own.
            None => (stored.tile_logo.clone(), stored.cover_url.clone()),
        },
        Some(MODE_URL) => (None, address()?),
        Some(MODE_NONE) => (None, None),
        Some(_) => return Err(t.ccoll_err_mode),
        None => match (chosen, field("fcover")) {
            (Some(logo), _) => (Some(logo), None),
            (None, None) => (stored.tile_logo.clone(), stored.cover_url.clone()),
            (None, Some(_)) => (None, address()?),
        },
    };
    let shape = match field("fshape") {
        None if stored.tile_shape == SHAPE_LANDSCAPE => SHAPE_LANDSCAPE,
        None => SHAPE_POSTER,
        Some(SHAPE_POSTER) => SHAPE_POSTER,
        Some(SHAPE_LANDSCAPE) => SHAPE_LANDSCAPE,
        Some(_) => return Err(t.ccoll_err_shape),
    };
    let color = match field("fcolor") {
        None => stored.tile_color.clone(),
        Some("") => None,
        Some(text) => Some(valid_color(text).ok_or(t.ccoll_err_color)?),
    };
    Ok(FolderEdit {
        id,
        title,
        logo,
        cover,
        shape,
        color,
    })
}

/// One submitted row: its title and its rule with the years, the order
/// and the genres of the form, its filters, a list's new address.
fn read_row(
    t: &'static Texts,
    form: &[(String, String)],
    row: &Row,
    genres: &HashMap<&'static str, Vec<(u32, String)>>,
    providers: &HashMap<&'static str, Vec<(u32, String)>>,
    ratings: &filter_form::Ratings,
) -> Result<RowEdit, &'static str> {
    let id = row.id;
    let text = |name: &str| form_value(form, name).map(str::trim).unwrap_or_default();
    let title = match form_value(form, &format!("rtitle:{id}")) {
        Some(typed) => clean_title(typed).ok_or(t.ccoll_err_title)?,
        None => row.title.clone(),
    };
    let key = id.to_string();
    let stored_filters = row.home_filters().unwrap_or_default();
    let mut filters = if form_has(form, &format!("ff:{id}")) {
        let list = genres_of(genres, &row.kind);
        filter_form::read(
            t,
            form,
            &key,
            &stored_filters,
            shape_of(row),
            list.as_deref(),
            ratings,
            &row.kind,
        )?
    } else {
        stored_filters
    };
    let edit = |rule: Value, filters, list_url| RowEdit {
        id,
        folder: row.folder_id,
        title: title.clone(),
        rule,
        filters,
        list_url,
        list: None,
    };
    // A list row: its address (checked later), the rule stays.
    if let Some(url) = list_url_of(row) {
        let list_url = form_value(form, &format!("furl:{id}"))
            .map(str::trim)
            .filter(|new| *new != url)
            .map(str::to_owned);
        return Ok(edit(row.rule.clone(), filters, list_url));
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
    let mut rule = row.rule.as_object().cloned().unwrap_or_default();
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
        let new = sort_of(sort, &row.kind).ok_or(t.ccoll_err_bad)?;
        let stored = rule.get("sort").and_then(Value::as_str).unwrap_or_default();
        if choice_of(stored) != sort {
            rule.insert("sort".to_owned(), json!(new));
        }
    }
    // The streaming provider (only when the form showed the list): one of
    // TMDB's list for the server's country, or none. A choice that is in the
    // stored rule keeps the stored list as it is.
    if form_has(form, &format!("fprovs:{id}")) {
        match text(&format!("fprov:{id}")) {
            "" => {
                rule.remove("providers");
            }
            value => {
                let stored = rule_providers(&Value::Object(rule.clone()));
                let chosen: u32 = value.parse().map_err(|_| t.catalogs_err_provider)?;
                let listed = providers
                    .get(row.kind.as_str())
                    .is_some_and(|l| l.iter().any(|(p, _)| *p == chosen));
                if !stored.contains(&chosen) {
                    // Without TMDB's list nothing can be checked: the stored
                    // provider stays (the page says why).
                    if !providers.contains_key(row.kind.as_str()) {
                        return Err(t.ccoll_providers_unavailable);
                    }
                    if !listed {
                        return Err(t.catalogs_err_provider);
                    }
                    rule.insert("providers".to_owned(), json!([chosen]));
                }
            }
        }
    }
    // Genres: only what the form showed, only what TMDB lists. A choice per
    // genre (`fgsel:<row>:<genre>`: `in` → the rule's wanted genres, `out`
    // → the filters' excluded ones); the older ticks (`fgenre:<row>`,
    // wanted only) are still read.
    if form_has(form, &format!("fgenres:{id}"))
        && let Some(list) = genres.get(row.kind.as_str())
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
            return Ok(edit(Value::Object(rule), filters, None));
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
    Ok(edit(Value::Object(rule), filters, None))
}

/// Whether a row's stored source or filters cannot be read.
fn unreadable(row: &Row) -> bool {
    row.home_filters().is_err() || row.home_source().is_err()
}

/// The stored address of a list row; `None` for a TMDB rule.
fn list_url_of(row: &Row) -> Option<String> {
    match row.home_source() {
        Ok(Source::List { url, .. }) => Some(url),
        _ => None,
    }
}

/// The filter fields a row offers: a TMDB rule has its own years, order
/// and genres; the order is only a rule's.
fn shape_of(row: &Row) -> Shape {
    let list = list_url_of(row).is_some();
    Shape {
        release: row.kind != "series",
        sort: false,
        years: list,
        genres: list,
        genres_in: list,
    }
}

/// The genres a row of `kind` can filter by (both lists for a mixed one).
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

/// A choice of a select with a value of its own.
struct OptionView {
    value: String,
    label: String,
    selected: bool,
}

struct GenreView {
    id: u32,
    name: String,
    /// `in` (the rule's), `out` (the filters' excluded) or empty.
    state: &'static str,
}

/// One row of a folder.
struct RowView {
    /// The source's mark (trusted HTML, see [`super::source_logo`]).
    logo: String,
    /// The stored source or filters cannot be read (edits are not saved).
    unreadable: bool,
    id: String,
    kind_label: &'static str,
    heading: String,
    /// "Filme · Bewertung · 1 Stichwort, ...", the line of the folded row.
    summary: String,
    open: bool,
    title: String,
    year_from: String,
    year_to: String,
    sorts: Vec<ChoiceView>,
    /// The streaming-provider choice of a TMDB rule; `None` when TMDB did
    /// not deliver the list (the stored choice stays).
    providers: Option<Vec<OptionView>>,
    genres: Vec<GenreView>,
    /// The genre list was read (the form then submits the genres).
    genres_shown: bool,
    genres_unavailable: bool,
    lists: Vec<ListView>,
    first: bool,
    last: bool,
    confirm: String,
    /// A list row's source.
    list: Option<RowList>,
    mixed: bool,
    filters: filter_form::FilterView,
    preview_shown: bool,
    /// The preview took too long.
    preview_late: bool,
    preview: Vec<PreviewItem>,
}

/// A list row's source as shown.
struct RowList {
    provider: &'static str,
    name: String,
    /// The address field's value.
    url: String,
    /// The stored address (a link to the list).
    link: String,
    /// The provider lacks its key.
    access_hint: Option<&'static str>,
}

/// A provider logo to choose for a tile.
/// One logo to pick for a tile.
struct LogoView {
    name: String,
    /// The logo's address (the choice's value).
    url: String,
    /// A smaller rendition for the grid.
    thumb: String,
    /// "Netzwerk" or "Anbieter".
    origin: &'static str,
    /// A network's country, else empty.
    country: String,
    /// The brand color suggested with it (`#RRGGBB`), else empty.
    color: String,
    selected: bool,
}

/// The fields of a new row (or of a new folder's first row).
struct NewRowView {
    title: String,
    kind: String,
    src: String,
    url: String,
}

struct FolderView {
    id: String,
    heading: String,
    /// "2 Reihen · Querformat (16:9) · #E50914", the line of the folded folder.
    summary: String,
    open: bool,
    title: String,
    /// The picture address field's value.
    cover: String,
    /// The ways to the picture (logo, address, none).
    modes: Vec<ChoiceView>,
    /// The logos to choose from (the chosen one first when not among them).
    logos: Vec<LogoView>,
    /// TMDB did not deliver the logos.
    logos_failed: bool,
    /// The search term shown in the field.
    logo_query: String,
    /// "Treffer für …" after a search.
    logo_heading: Option<String>,
    /// The preview is a picture Tivio makes (edge to edge).
    generated: bool,
    /// The preview's saved picture and what it was made of
    /// (`logo|color|shape`), for `collection-tiles.js`.
    saved_src: String,
    saved_key: String,
    shapes: Vec<ChoiceView>,
    /// The color field's value.
    color: String,
    /// The color picker's value (`#rrggbb`; black when none is set).
    picker: String,
    /// The preview: `poster` or `landscape`, the fill (`none` without a
    /// color), the picture (only a valid address).
    tile_shape: &'static str,
    tile_fill: String,
    tile_image: String,
    rows: Vec<RowView>,
    first: bool,
    last: bool,
    confirm: String,
    can_add_row: bool,
    new_row: NewRowView,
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
    views: Vec<ChoiceView>,
    first: bool,
    last: bool,
    confirm: String,
    folders: Vec<FolderView>,
    can_add_folder: bool,
    new_folder: NewRowView,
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
    /// Root's logo search ([`LOGOS_PATH`]) and tile preview
    /// ([`TILE_PREVIEW_PATH`]).
    logos_path: &'static str,
    preview_path: &'static str,
    /// "Treffer für „{q}“" for the script.
    logo_heading_template: &'static str,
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

/// A search asked for: its list and row, and what was typed.
struct SearchAsk {
    list: List,
    row: Uuid,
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
    /// The folder whose logo search to show, and its term.
    logo_search: Option<(Uuid, String)>,
    /// Collections, folders and rows shown open (the rest is folded).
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
        "added_row" => Some(t.ccoll_added_row.to_owned()),
        "deleted_coll" => Some(t.ccoll_deleted_coll.to_owned()),
        "deleted_folder" => Some(t.ccoll_deleted_folder.to_owned()),
        "deleted_row" => Some(t.ccoll_deleted_row.to_owned()),
        "changed" => Some(t.ccoll_changed.to_owned()),
        _ => None,
    };
    if params.warn == Some(1) {
        notice = Some(t.ccoll_delivery_failed.to_owned());
    }
    let search = params.suche.split_once(':').and_then(|(key, row)| {
        Some(SearchAsk {
            list: List::of(key)?,
            row: Uuid::parse_str(row).ok()?,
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
            logo_search: Uuid::parse_str(&params.logos)
                .ok()
                .map(|id| (id, params.lq.trim().chars().take(100).collect())),
            open: [&params.offen, &params.unlesbar, &params.logos]
                .into_iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect(),
            error: (!params.unlesbar.is_empty()).then_some(t.ccoll_err_unreadable_row),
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
    if c.view_mode == VIEW_HOME {
        format!("{when} · {folders} · {on} · {}", t.ccoll_view_home)
    } else {
        format!("{when} · {folders} · {on}")
    }
}

fn folder_summary(t: &'static Texts, f: &Folder) -> String {
    let rows = match f.rows.len() {
        1 => t.ccoll_rows_count_one.to_owned(),
        n => t.ccoll_rows_count.replace("{n}", &n.to_string()),
    };
    let mut parts = vec![rows, shape_label(t, &f.tile_shape).to_owned()];
    if let Some(color) = &f.tile_color {
        parts.push(color.clone());
    }
    parts.join(" · ")
}

/// The streaming providers of the server's country
/// ([`discover::providers`]) for the kinds of the TMDB-rule rows (a kind
/// that fails is missing).
async fn provider_lists(
    state: &AppState,
    collections: &[Collection],
) -> HashMap<&'static str, Vec<(u32, String)>> {
    let used = |kind: Kind| {
        collections
            .iter()
            .flat_map(|c| &c.folders)
            .flat_map(|f| &f.rows)
            .any(|r| r.kind == kind.as_stremio() && list_url_of(r).is_none())
    };
    let list_of = |kind: Kind| async move {
        if used(kind) {
            Some(discover::providers(state, kind).await)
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
            Some(Err(e)) => tracing::debug!(error = %e, "Sammlungen: Anbieter nicht lesbar"),
            None => {}
        }
    }
    lists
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
            .flat_map(|f| &f.rows)
            .any(|r| r.kind == kind.as_stremio() || r.kind == "mixed")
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

/// The logos for the tiles without a search term (only when there is a
/// folder); `None` when TMDB did not deliver them.
async fn logo_list(state: &AppState, collections: &[Collection]) -> Option<Vec<LogoChoice>> {
    if collections.iter().all(|c| c.folders.is_empty()) {
        return Some(Vec::new());
    }
    logo_search(state, None).await
}

/// [`network_logos::search_logos`]; `None` when TMDB did not deliver.
async fn logo_search(state: &AppState, q: Option<&str>) -> Option<Vec<LogoChoice>> {
    match network_logos::search_logos(state, q).await {
        Ok(list) => Some(list),
        Err(e) => {
            tracing::debug!(error = %e, "Sammlungen: Logos nicht lesbar");
            None
        }
    }
}

/// A smaller rendition of a logo on TMDB's image server for the grid (an
/// SVG stays as it is).
fn logo_thumb(url: &str) -> String {
    match url.strip_prefix("https://image.tmdb.org/t/p/original/") {
        Some(file) if !file.ends_with(".svg") => format!("https://image.tmdb.org/t/p/w300/{file}"),
        _ => url.to_owned(),
    }
}

fn origin_label(t: &'static Texts, origin: LogoOrigin) -> &'static str {
    match origin {
        LogoOrigin::Network => t.ccoll_logo_network,
        LogoOrigin::Provider => t.ccoll_logo_provider,
    }
}

#[derive(Deserialize)]
struct LogoQuery {
    #[serde(default)]
    q: String,
}

/// Root's logo search as JSON: `{"failed": bool, "logos": [{name, url,
/// thumb, origin, country, color}]}` (see [`network_logos::search_logos`]).
async fn logos_json(
    State(state): State<AppState>,
    lang: Lang,
    Admin(_root): Admin,
    Query(query): Query<LogoQuery>,
) -> Response {
    let t = lang.texts();
    let q: String = query.q.trim().chars().take(100).collect();
    let found = logo_search(&state, Some(q.as_str()).filter(|q| !q.is_empty())).await;
    let logos: Vec<Value> = found
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "url": c.url,
                "thumb": logo_thumb(&c.url),
                "origin": origin_label(t, c.origin),
                "country": c.country.clone().unwrap_or_default(),
                "color": c.suggested_color.clone().unwrap_or_default(),
            })
        })
        .collect();
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        axum::Json(json!({"failed": found.is_none(), "logos": logos})),
    )
        .into_response()
}

#[derive(Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    logo: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    shape: String,
}

/// Root's preview of a tile picture: the logo (an address on TMDB's image
/// server only) drawn on the color (empty: automatic) in the shape; `400`
/// for anything else, `502` when the logo cannot be loaded.
async fn tile_preview(
    State(state): State<AppState>,
    Admin(_root): Admin,
    Query(query): Query<PreviewQuery>,
) -> Response {
    use axum::http::header;
    let logo = query.logo.trim();
    let color = match query.color.trim() {
        "" => None,
        text => match valid_color(text)
            .as_deref()
            .and_then(tile_image::parse_color)
        {
            Some(rgb) => Some(rgb),
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    let shape = match query.shape.as_str() {
        SHAPE_LANDSCAPE => tile_image::Shape::Landscape,
        SHAPE_POSTER | "" => tile_image::Shape::Poster,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    if !tile_image::is_logo_url(logo) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match state.tiles.preview(logo, color, shape).await {
        Ok(png) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "private, max-age=600"),
            ],
            png,
        )
            .into_response(),
        Err(e) => {
            tracing::debug!(error = %e, "Sammlungen: Kachelvorschau nicht erzeugt");
            (
                StatusCode::BAD_GATEWAY,
                [(header::CACHE_CONTROL, "no-store")],
            )
                .into_response()
        }
    }
}

/// The address of the preview of `logo` on `color` in `shape`.
fn preview_src(logo: &str, color: Option<&str>, shape: &str) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("logo", logo);
    query.append_pair("color", color.unwrap_or_default());
    query.append_pair("shape", shape);
    format!("{TILE_PREVIEW_PATH}?{}", query.finish())
}

/// A search's results for the page: (results, failed).
async fn search_results(
    state: &AppState,
    lang: &str,
    ask: &SearchAsk,
    row: &Row,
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
            let answer = catalog::search(state, kind_of(row), q, lang).await;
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

/// What every row of the page is shown with.
struct Shown<'a> {
    state: &'a AppState,
    t: &'static Texts,
    tmdb_lang: &'a str,
    genres: &'a HashMap<&'static str, Vec<(u32, String)>>,
    /// The streaming providers by kind ([`provider_lists`]).
    providers: &'a HashMap<&'static str, Vec<(u32, String)>>,
    missing: &'a [(ListProvider, &'static str)],
    ratings: &'a filter_form::Ratings,
    /// The submitted form of a refused request.
    form: Option<&'a [(String, String)]>,
}

impl Shown<'_> {
    /// The value of the field `name`: the refused request's (empty when it
    /// lacks it) when `submitted`, else `stored`.
    fn field(&self, submitted: bool, name: &str, stored: &str) -> String {
        match self.form {
            Some(form) if submitted => form_value(form, name).unwrap_or_default().to_owned(),
            _ => stored.to_owned(),
        }
    }

    /// Whether the refused request carried `marker=<id>`.
    fn submitted(&self, marker: &str, id: Uuid) -> bool {
        self.form.is_some_and(|f| form_value_is(f, marker, id))
    }

    /// The fields of a new row with `prefix` (`newf`, `newr`) of `id`.
    fn new_row(&self, prefix: &str, id: Uuid) -> NewRowView {
        let value = |name: &str, default: &str| {
            self.form
                .and_then(|f| form_value(f, &format!("{prefix}_{name}:{id}")))
                .unwrap_or(default)
                .to_owned()
        };
        NewRowView {
            title: value("title", ""),
            kind: value("kind", "movie"),
            src: value("src", "tmdb"),
            url: value("url", ""),
        }
    }
}

/// The view of one row.
async fn row_view(s: &Shown<'_>, view: &View<'_>, r: &Row, first: bool, last: bool) -> RowView {
    let t = s.t;
    let rid = r.id;
    let submitted = s.submitted("row", rid);
    let form = s.form.filter(|_| submitted);
    let year = |name: &str| {
        r.rule
            .get(name)
            .and_then(Value::as_u64)
            .map(|y| y.to_string())
            .unwrap_or_default()
    };
    let stored_sort = r
        .rule
        .get("sort")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let sort = match form.map(|f| form_value(f, &format!("fsort:{rid}"))) {
        Some(Some("rating")) => "rating",
        Some(Some("new")) => "new",
        Some(Some(_)) => "popularity",
        _ => choice_of(stored_sort),
    };
    let stored_providers = rule_providers(&r.rule);
    let provider_list = s.providers.get(r.kind.as_str());
    let provider_name = |id: u32| {
        provider_list
            .and_then(|l| l.iter().find(|(p, _)| *p == id))
            .map_or_else(|| format!("#{id}"), |(_, name)| name.clone())
    };
    let provider_choice = match form.map(|f| form_value(f, &format!("fprov:{rid}"))) {
        Some(Some(value)) => value.to_owned(),
        _ => stored_providers
            .first()
            .map(u32::to_string)
            .unwrap_or_default(),
    };
    let providers = provider_list.map(|list| {
        let mut options = vec![OptionView {
            value: String::new(),
            label: t.ccoll_provider_any.to_owned(),
            selected: provider_choice.is_empty(),
        }];
        // A stored provider TMDB no longer lists stays choosable.
        for id in &stored_providers {
            if !list.iter().any(|(p, _)| p == id) {
                options.push(OptionView {
                    value: id.to_string(),
                    label: format!("#{id}"),
                    selected: provider_choice == id.to_string(),
                });
            }
        }
        options.extend(list.iter().map(|(id, name)| OptionView {
            selected: provider_choice == id.to_string(),
            value: id.to_string(),
            label: name.clone(),
        }));
        options
    });
    let provider_text = (!stored_providers.is_empty()).then(|| {
        stored_providers
            .iter()
            .map(|id| provider_name(*id))
            .collect::<Vec<_>>()
            .join(", ")
    });
    let list = s.genres.get(r.kind.as_str());
    let stored_genres: Vec<u64> = r
        .rule
        .get("genres")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let excluded = r.home_filters().unwrap_or_default().genres_out;
    let chosen = |genre: u32| -> &'static str {
        let value = match form.filter(|f| form_has(f, &format!("fgenres:{rid}"))) {
            Some(form) => form_value(form, &format!("fgsel:{rid}:{genre}")).unwrap_or_default(),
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
    let labels = labels_of(&r.rule);
    let chips = |list: List| -> Vec<Chip> {
        let items: Vec<String> = match list {
            List::Keywords => rule_keywords(&r.rule).iter().map(u64::to_string).collect(),
            List::Include => r.include.clone(),
            List::Exclude => r.exclude.clone(),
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
            .filter(|a| a.row == rid && a.list == list);
        let (results, failed) = match asked {
            Some(ask) => {
                let (found, failed) = search_results(s.state, s.tmdb_lang, ask, r).await;
                let have: HashSet<String> = chips(list).into_iter().map(|c| c.item).collect();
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
    let preview_asked = view.preview == Some(rid);
    let preview = if preview_asked {
        super::preview(
            t,
            r.kind == "mixed",
            central_collections::page_at(s.state, r, 0, s.tmdb_lang, Instant::now()),
        )
        .await
    } else {
        None
    };
    let kind_text = kind_label(t, &r.kind);
    let key = rid.to_string();
    let stored_filters = r.home_filters().unwrap_or_default();
    let filter_genres = genres_of(s.genres, &r.kind);
    let filters = filter_form::view(
        t,
        &key,
        &stored_filters,
        shape_of(r),
        filter_genres.as_deref(),
        form,
        s.ratings,
        &r.kind,
    );
    let list_view = match r.home_source() {
        Ok(Source::List {
            provider,
            url,
            name,
            ..
        }) => Some(RowList {
            provider: super::provider_label(provider),
            name,
            url: s.field(submitted, &format!("furl:{rid}"), &url),
            link: if url.starts_with("http") {
                url
            } else {
                format!("https://{url}")
            },
            access_hint: s
                .missing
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
        .replace("{k}", &rule_keywords(&r.rule).len().to_string())
        .replace("{i}", &r.include.len().to_string())
        .replace("{e}", &r.exclude.len().to_string());
    let summary = match &list_view {
        Some(l) => {
            let name = if l.name.is_empty() {
                l.provider.to_owned()
            } else {
                format!("{} · {}", l.provider, l.name)
            };
            format!("{kind_text} · {name} · {}", filters.summary)
        }
        None => match &provider_text {
            Some(names) => format!(
                "{kind_text} · {names} · {sort_text} · {counts} · {}",
                filters.summary
            ),
            None => format!("{kind_text} · {sort_text} · {counts} · {}", filters.summary),
        },
    };
    let logo = super::source_logo(match r.home_source() {
        Ok(Source::List { provider, .. }) => Some(provider),
        _ => None,
    });
    let field = |name: &str, stored: &str| s.field(submitted, &format!("{name}:{rid}"), stored);
    RowView {
        logo,
        unreadable: unreadable(r),
        summary,
        open: row_open(view, rid),
        id: key,
        kind_label: kind_text,
        mixed: r.kind == "mixed",
        list: list_view,
        filters,
        preview_shown: preview_asked,
        preview_late: preview_asked && preview.is_none(),
        heading: r.title.clone(),
        title: field("rtitle", &r.title),
        year_from: field("fyfrom", &year("year_from")),
        year_to: field("fyto", &year("year_to")),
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
        providers,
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
        first,
        last,
        confirm: t.ccoll_delete_row_confirm.replace("{name}", &r.title),
        preview: preview.unwrap_or_default(),
    }
}

/// Whether the page shows the row `id` open.
fn row_open(view: &View<'_>, id: Uuid) -> bool {
    view.open.contains(&id)
        || view.search.as_ref().is_some_and(|a| a.row == id)
        || view.preview == Some(id)
}

/// The view of one folder (its tile and rows).
async fn folder_view(
    s: &Shown<'_>,
    view: &View<'_>,
    f: &Folder,
    logos: Option<&[LogoChoice]>,
    first: bool,
    last: bool,
) -> FolderView {
    let t = s.t;
    let fid = f.id;
    let submitted = s.submitted("folder", fid);
    let field = |name: &str, stored: &str| s.field(submitted, &format!("{name}:{fid}"), stored);
    let cover = field("fcover", f.cover_url.as_deref().unwrap_or_default());
    let shape = match field("fshape", &f.tile_shape).as_str() {
        SHAPE_LANDSCAPE => SHAPE_LANDSCAPE,
        _ => SHAPE_POSTER,
    };
    let color = field("fcolor", f.tile_color.as_deref().unwrap_or_default());
    let valid = valid_color(&color);
    let stored_mode = match (&f.tile_logo, &f.cover_url) {
        (Some(_), _) => MODE_LOGO,
        (None, Some(_)) => MODE_URL,
        // The way offered first.
        (None, None) => MODE_LOGO,
    };
    let mode = match field("fmode", stored_mode).as_str() {
        MODE_URL => MODE_URL,
        MODE_NONE => MODE_NONE,
        _ => MODE_LOGO,
    };
    let logo = field("flogo", f.tile_logo.as_deref().unwrap_or_default());
    let logo = if tile_image::is_logo_url(&logo) {
        logo
    } else {
        String::new()
    };
    // The saved picture: the one Tivio made (from `/tiles/…`, the address
    // without the public origin) or the folder's own.
    let (saved_src, saved_key) = match &f.tile_logo {
        Some(l) => (
            tile_image::tile_url("", fid, l, f.tile_color.as_deref(), &f.tile_shape),
            format!(
                "{l}|{}|{}",
                f.tile_color.as_deref().unwrap_or_default(),
                f.tile_shape
            ),
        ),
        None => (String::new(), String::new()),
    };
    let (image, generated) = match mode {
        MODE_LOGO if !logo.is_empty() => {
            let key = format!("{logo}|{}|{shape}", valid.as_deref().unwrap_or_default());
            if key == saved_key {
                (saved_src.clone(), true)
            } else {
                (preview_src(&logo, valid.as_deref(), shape), true)
            }
        }
        MODE_URL => (valid_cover(&cover).unwrap_or_default(), false),
        _ => (String::new(), false),
    };
    let searched = view
        .logo_search
        .as_ref()
        .filter(|(id, _)| *id == fid)
        .map(|(_, q)| q.as_str());
    let mut choices: Vec<LogoView> = logos
        .unwrap_or_default()
        .iter()
        .map(|c| LogoView {
            name: c.name.clone(),
            thumb: logo_thumb(&c.url),
            url: c.url.clone(),
            origin: origin_label(t, c.origin),
            country: c.country.clone().unwrap_or_default(),
            color: c.suggested_color.clone().unwrap_or_default(),
            selected: !logo.is_empty() && c.url == logo,
        })
        .collect();
    if !logo.is_empty() && !choices.iter().any(|c| c.selected) {
        choices.insert(
            0,
            LogoView {
                name: t.ccoll_logo_current.to_owned(),
                thumb: logo_thumb(&logo),
                url: logo.clone(),
                origin: "",
                country: String::new(),
                color: String::new(),
                selected: true,
            },
        );
    }
    let mut rows = Vec::new();
    let count = f.rows.len();
    for (i, r) in f.rows.iter().enumerate() {
        rows.push(row_view(s, view, r, i == 0, i + 1 == count).await);
    }
    let open = view.open.contains(&fid) || rows.iter().any(|r| r.open);
    FolderView {
        id: fid.to_string(),
        heading: f.title.clone(),
        summary: folder_summary(t, f),
        open,
        title: field("ftitle", &f.title),
        modes: [
            (MODE_LOGO, t.ccoll_mode_logo),
            (MODE_URL, t.ccoll_mode_url),
            (MODE_NONE, t.ccoll_mode_none),
        ]
        .into_iter()
        .map(|(value, label)| ChoiceView {
            value,
            label,
            selected: value == mode,
        })
        .collect(),
        logos: choices,
        logos_failed: logos.is_none(),
        logo_query: searched.unwrap_or_default().to_owned(),
        logo_heading: searched
            .filter(|q| !q.is_empty())
            .map(|q| t.ccoll_logo_results_for.replace("{q}", q)),
        generated,
        saved_src,
        saved_key,
        cover,
        shapes: [
            (SHAPE_POSTER, t.ccoll_shape_poster),
            (SHAPE_LANDSCAPE, t.ccoll_shape_landscape),
        ]
        .into_iter()
        .map(|(value, label)| ChoiceView {
            value,
            label,
            selected: value == shape,
        })
        .collect(),
        picker: valid.as_deref().unwrap_or("#000000").to_ascii_lowercase(),
        tile_fill: valid.unwrap_or_else(|| "none".to_owned()),
        color,
        tile_shape: if shape == SHAPE_LANDSCAPE {
            "landscape"
        } else {
            "poster"
        },
        tile_image: image,
        rows,
        first,
        last,
        confirm: t.ccoll_delete_folder_confirm.replace("{name}", &f.title),
        can_add_row: count < MAX_ROWS,
        new_row: s.new_row("newr", fid),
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
    let searched = view
        .logo_search
        .as_ref()
        .filter(|(id, q)| !q.is_empty() && find_folder(&collections, *id).is_some());
    let (genres, providers, missing, ratings, logos, found) = tokio::join!(
        genre_lists(state, &tmdb_lang, &collections),
        provider_lists(state, &collections),
        super::missing_access(state, t),
        filter_form::Ratings::load(state),
        logo_list(state, &collections),
        async {
            match searched {
                Some((_, q)) => Some(logo_search(state, Some(q)).await),
                None => None,
            }
        },
    );
    let s = Shown {
        state,
        t,
        tmdb_lang: &tmdb_lang,
        genres: &genres,
        providers: &providers,
        missing: &missing,
        ratings: &ratings,
        form: view.submitted,
    };
    let mut views = Vec::new();
    let count = collections.len();
    for (ci, c) in collections.iter().enumerate() {
        let cid = c.id;
        let submitted = s.submitted("coll", cid);
        let folder_count = c.folders.len();
        let mut folders = Vec::new();
        for (fi, f) in c.folders.iter().enumerate() {
            folders.push(
                folder_view(
                    &s,
                    &view,
                    f,
                    match (&found, searched) {
                        (Some(found), Some((id, _))) if *id == f.id => found.as_deref(),
                        _ => logos.as_deref(),
                    },
                    fi == 0,
                    fi + 1 == folder_count,
                )
                .await,
            );
        }
        let field = |name: &str, stored: &str| s.field(submitted, &format!("{name}:{cid}"), stored);
        let (from, to, enabled) = if submitted {
            (
                field("cfrom", ""),
                field("cto", ""),
                s.form.is_some_and(|f| form_has(f, &format!("con:{cid}"))),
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
        let view_mode = field("cview", &c.view_mode);
        views.push(CollectionView {
            id: cid.to_string(),
            heading: c.title.clone(),
            summary: summary(t, c),
            open: folders.iter().any(|f| f.open) || view.open.contains(&cid),
            title: field("ctitle", &c.title),
            backdrop: field("cimg", c.backdrop_url.as_deref().unwrap_or_default()),
            from,
            to,
            enabled,
            views: [
                (VIEW_TABBED_GRID, t.ccoll_view_grid),
                (VIEW_HOME, t.ccoll_view_home),
            ]
            .into_iter()
            .map(|(value, label)| ChoiceView {
                value,
                label,
                selected: value == view_mode,
            })
            .collect(),
            first: ci == 0,
            last: ci + 1 == count,
            confirm: t.ccoll_delete_coll_confirm.replace("{name}", &c.title),
            can_add_folder: folder_count < MAX_FOLDERS,
            new_folder: s.new_row("newf", cid),
            folders,
        });
    }
    let confirm = view.confirm.as_ref().and_then(|step| {
        let message = match parse_step(step)? {
            Step::Delete {
                what: Target::Collection,
                id,
            } => {
                let c = collections.iter().find(|c| c.id == id)?;
                t.ccoll_delete_coll_confirm.replace("{name}", &c.title)
            }
            Step::Delete {
                what: Target::Folder,
                id,
            } => {
                let (_, f) = find_folder(&collections, id)?;
                t.ccoll_delete_folder_confirm.replace("{name}", &f.title)
            }
            Step::Delete {
                what: Target::Row,
                id,
            } => {
                let (_, r) = find_row(&collections, id)?;
                t.ccoll_delete_row_confirm.replace("{name}", &r.title)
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
        logos_path: LOGOS_PATH,
        preview_path: TILE_PREVIEW_PATH,
        logo_heading_template: t.ccoll_logo_results_for,
        collections: views,
        notice: view.notice,
        error: view.error,
        confirm,
        catalogs_off: !tivio_settings::enabled(&state.db, tivio_settings::SERVE_SERIES_META).await,
        can_add: count < MAX_COLLECTIONS,
        new_title: view
            .submitted
            .and_then(|f| form_value(f, "newc_title"))
            .unwrap_or_default()
            .to_owned(),
        refused: view.submitted.is_some(),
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

/// Whether the form carries `marker=<id>` (an entry it submits).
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
    /// The collection, folder or row the page shows open.
    open: Option<Uuid>,
    /// The edits or the step wrote something.
    wrote: bool,
    /// Folders whose cached pages are dropped.
    forget: Vec<Uuid>,
}

/// A new folder's first rows or a new row (two for "apart"): the source
/// asked for, checked before anything is written.
struct NewRows {
    title: String,
    rows: Vec<(String, &'static str, Source)>,
}

/// The rows asked for by the fields `<prefix>_title|src|url|kind:<id>`
/// (`newf` for a new folder, `newr` for a new row). A list is checked at its
/// provider; with no title typed a list gives its name. "Apart" makes a
/// movie row and a series row, titled with "(Filme)" and "(Serien)".
async fn new_rows(
    state: &AppState,
    t: &'static Texts,
    form: &[(String, String)],
    prefix: &str,
    id: Uuid,
) -> Result<NewRows, &'static str> {
    let value = |name: &str| form_value(form, &format!("{prefix}_{name}:{id}")).unwrap_or_default();
    let typed = value("title");
    if value("src") == "list" {
        let kind = KindChoice::parse(value("kind")).ok_or(t.ccoll_err_kind)?;
        let list = check_list(state, t, value("url"), kind).await?;
        let title = if typed.trim().is_empty() {
            clean_title(&list.name)
                .unwrap_or_else(|| format!("{} {}", super::provider_label(list.provider), list.id))
        } else {
            clean_title(typed).ok_or(t.ccoll_err_title)?
        };
        let source = list.source();
        let rows = match kind {
            KindChoice::Movie => vec![(title.clone(), "movie", source)],
            KindChoice::Series => vec![(title.clone(), "series", source)],
            KindChoice::Mixed => vec![(title.clone(), "mixed", source)],
            KindChoice::Split => vec![
                (
                    with_suffix(&title, t.home_suffix_movies),
                    "movie",
                    source.clone(),
                ),
                (with_suffix(&title, t.home_suffix_series), "series", source),
            ],
        };
        return Ok(NewRows { title, rows });
    }
    let title = clean_title(typed).ok_or(t.ccoll_err_title)?;
    let kind = match value("kind") {
        "movie" => "movie",
        "series" => "series",
        "split" | "mixed" => return Err(t.home_err_kind_list),
        _ => return Err(t.ccoll_err_kind),
    };
    Ok(NewRows {
        rows: vec![(title.clone(), kind, Source::of_folder(&json!({})))],
        title,
    })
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
    // The entries the step names must exist.
    let known = match &step {
        Step::Save | Step::AddCollection => true,
        Step::AddFolder(id)
        | Step::Move {
            what: Target::Collection,
            id,
            ..
        }
        | Step::Delete {
            what: Target::Collection,
            id,
        } => stored.iter().any(|c| c.id == *id),
        Step::AddRow(id)
        | Step::Logos(id)
        | Step::Move {
            what: Target::Folder,
            id,
            ..
        }
        | Step::Delete {
            what: Target::Folder,
            id,
        } => find_folder(&stored, *id).is_some(),
        Step::Move {
            what: Target::Row,
            id,
            ..
        }
        | Step::Delete {
            what: Target::Row,
            id,
        }
        | Step::Add { row: id, .. }
        | Step::Remove { row: id, .. }
        | Step::Search { row: id, .. }
        | Step::Preview(id) => find_row(&stored, *id).is_some(),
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
    let providers = if form.iter().any(|(n, _)| n.starts_with("fprovs:")) {
        provider_lists(&state, &stored).await
    } else {
        HashMap::new()
    };
    let ratings = filter_form::Ratings::load(&state).await;
    let mut edits = read_edits(t, &form, &stored, &genres, &providers, &ratings);
    // A move or a delete does not wait for an invalid edit elsewhere on the
    // form: that edit is simply not saved.
    let lenient = matches!(step, Step::Move { .. } | Step::Delete { .. });
    if let Some((entry, message)) = edits.error
        && !lenient
    {
        return refuse(message, entry.into_iter().collect()).await;
    }
    // Changed list addresses are checked at their provider (not for a move
    // or a delete: those keep the stored address).
    for edit in &mut edits.rows {
        let Some(url) = edit.list_url.take() else {
            continue;
        };
        if lenient {
            continue;
        }
        let kind = find_row(&stored, edit.id)
            .and_then(|(_, r)| KindChoice::parse(&r.kind))
            .unwrap_or(KindChoice::Mixed);
        match check_list(&state, t, &url, kind).await {
            Ok(checked) => edit.list = Some(checked),
            Err(message) => return refuse(message, vec![edit.id]).await,
        }
    }
    // A new folder's first rows or a new row: checked before anything is
    // written.
    let new = match &step {
        Step::AddFolder(id) => Some(new_rows(&state, t, &form, "newf", *id).await),
        Step::AddRow(id) => Some(new_rows(&state, t, &form, "newr", *id).await),
        _ => None,
    };
    let new = match new {
        Some(Ok(new)) => Some(new),
        Some(Err(message)) => return refuse(message, step_entries(&step)).await,
        None => None,
    };
    let result = write(
        &state,
        t,
        &root,
        &form,
        &stored,
        &edits,
        &step,
        new.as_ref(),
    )
    .await;
    let done = match result {
        Ok(done) => done,
        Err(Fail::Refuse(message)) => return refuse(message, step_entries(&step)).await,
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

/// The collection, folder or row a step is about (shown open).
fn step_entries(step: &Step) -> Vec<Uuid> {
    match step {
        Step::Save | Step::AddCollection => Vec::new(),
        Step::AddFolder(id) | Step::AddRow(id) | Step::Preview(id) | Step::Logos(id) => {
            vec![*id]
        }
        Step::Move { id, .. } | Step::Delete { id, .. } => vec![*id],
        Step::Add { row, .. } | Step::Remove { row, .. } | Step::Search { row, .. } => {
            vec![*row]
        }
    }
}

/// The keys of a row's rule the form sets (the rest, such as keywords and
/// their names, only the steps change).
const FORM_KEYS: [&str; 5] = ["year_from", "year_to", "sort", "genres", "providers"];

/// `fresh` (the rule as stored now) with the form's changes: each of
/// [`FORM_KEYS`] that `edited` has other than `old` (the rule the page was
/// sent from) is taken from `edited`.
fn merge_form_keys(fresh: &Value, old: &Value, edited: &Value) -> Value {
    let mut rule = fresh.as_object().cloned().unwrap_or_default();
    for key in FORM_KEYS {
        let new = edited.get(key);
        if new == old.get(key) {
            continue;
        }
        match new {
            Some(value) => rule.insert(key.to_owned(), value.clone()),
            None => rule.remove(key),
        };
    }
    Value::Object(rule)
}

/// The collections and folders a request writes to (or below), to be
/// locked at its start, in one order (see [`lock_all`]). A move locks all
/// its neighbours, a collection's delete its folders too.
fn entries_to_lock(stored: &[Collection], edits: &Edits, step: &Step) -> (Vec<Uuid>, Vec<Uuid>) {
    let mut collections: Vec<Uuid> = edits.collections.iter().map(|e| e.id).collect();
    let mut folders: Vec<Uuid> = edits.folders.iter().map(|e| e.id).collect();
    folders.extend(edits.rows.iter().map(|e| e.folder));
    let folder_of_row = |id: Uuid| find_row(stored, id).map(|(f, _)| f.id);
    match step {
        Step::Save
        | Step::AddCollection
        | Step::Search { .. }
        | Step::Preview(_)
        | Step::Logos(_) => {}
        Step::AddFolder(c) => collections.push(*c),
        Step::AddRow(f) => folders.push(*f),
        Step::Move {
            what: Target::Collection,
            ..
        } => collections.extend(stored.iter().map(|c| c.id)),
        Step::Delete {
            what: Target::Collection,
            id,
        } => {
            collections.push(*id);
            folders.extend(
                stored
                    .iter()
                    .filter(|c| c.id == *id)
                    .flat_map(|c| c.folders.iter().map(|f| f.id)),
            );
        }
        Step::Move {
            what: Target::Folder,
            id,
            ..
        } => folders.extend(
            find_folder(stored, *id)
                .into_iter()
                .flat_map(|(c, _)| c.folders.iter().map(|f| f.id)),
        ),
        Step::Delete {
            what: Target::Folder,
            id,
        } => folders.push(*id),
        Step::Move {
            what: Target::Row,
            id,
            ..
        }
        | Step::Delete {
            what: Target::Row,
            id,
        }
        | Step::Add { row: id, .. }
        | Step::Remove { row: id, .. } => folders.extend(folder_of_row(*id)),
    }
    for ids in [&mut collections, &mut folders] {
        ids.sort_unstable();
        ids.dedup();
    }
    (collections, folders)
}

/// Locks `collections`, then `folders`, each in the order of their ids
/// (two requests never wait for each other the other way round); one gone
/// meanwhile refuses the request.
async fn lock_all(
    tx: &mut PgConnection,
    t: &'static Texts,
    collections: &[Uuid],
    folders: &[Uuid],
) -> Result<(), Fail> {
    for (table, ids) in [
        ("tivio.central_collections", collections),
        ("tivio.central_collection_folders", folders),
    ] {
        if ids.is_empty() {
            continue;
        }
        let found: Vec<Uuid> = sqlx::query_scalar(&format!(
            "SELECT id FROM {table} WHERE id = ANY($1) ORDER BY id FOR UPDATE"
        ))
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        if found.len() != ids.len() {
            return Err(Fail::Refuse(t.ccoll_err_gone));
        }
    }
    Ok(())
}

/// The edits and the step in one transaction. A refusal rolls everything
/// back. `new` are the checked rows of a new folder or a new row.
#[allow(clippy::too_many_arguments)]
async fn write(
    state: &AppState,
    t: &'static Texts,
    root: &crate::web::Root,
    form: &[(String, String)],
    stored: &[Collection],
    edits: &Edits,
    step: &Step,
    new: Option<&NewRows>,
) -> Result<Done, Fail> {
    let mut tx = state.db.begin().await?;
    let (collections, folders) = entries_to_lock(stored, edits, step);
    lock_all(&mut tx, t, &collections, &folders).await?;
    let mut forget = Vec::new();
    let mut changed = 0u32;
    for edit in &edits.collections {
        let Some(old) = stored.iter().find(|c| c.id == edit.id) else {
            continue;
        };
        if old.title == edit.title
            && old.backdrop_url == edit.backdrop
            && old.window_start == edit.start
            && old.window_end == edit.end
            && old.enabled == edit.enabled
            && old.view_mode == edit.view_mode
        {
            continue;
        }
        let n = sqlx::query(
            "UPDATE tivio.central_collections
                SET title = $2, backdrop_url = $3, window_start = $4, window_end = $5,
                    enabled = $6, view_mode = $7
              WHERE id = $1",
        )
        .bind(edit.id)
        .bind(&edit.title)
        .bind(&edit.backdrop)
        .bind(&edit.start)
        .bind(&edit.end)
        .bind(edit.enabled)
        .bind(edit.view_mode)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(Fail::Refuse(t.ccoll_err_gone));
        }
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
                "view_mode": edit.view_mode,
            }),
        )
        .await?;
        changed += 1;
    }
    for edit in &edits.folders {
        let Some((_, old)) = find_folder(stored, edit.id) else {
            continue;
        };
        if old.title == edit.title
            && old.tile_logo == edit.logo
            && old.cover_url == edit.cover
            && old.tile_shape == edit.shape
            && old.tile_color == edit.color
        {
            continue;
        }
        lock_folder(&mut tx, t, edit.id).await?;
        sqlx::query(
            "UPDATE tivio.central_collection_folders
                SET title = $2, cover_url = $3, tile_shape = $4, tile_color = $5,
                    tile_logo = $6
              WHERE id = $1",
        )
        .bind(edit.id)
        .bind(&edit.title)
        .bind(&edit.cover)
        .bind(edit.shape)
        .bind(&edit.color)
        .bind(&edit.logo)
        .execute(&mut *tx)
        .await?;
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_FOLDER_UPDATE,
            &format!("central_collection_folder:{}", edit.id),
            json!({
                "title": edit.title,
                "tile_logo": edit.logo,
                "cover_url": edit.cover,
                "tile_shape": edit.shape,
                "tile_color": edit.color,
            }),
        )
        .await?;
        changed += 1;
    }
    for edit in &edits.rows {
        let Some((_, old)) = find_row(stored, edit.id) else {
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
        // Unreadable: left out in `read_edits`, never overwritten here.
        let Ok(old_source) = old.home_source() else {
            continue;
        };
        // The row as it is now (its folder is locked): what the form
        // changed against the page it was sent from goes onto it, so a
        // keyword or title chosen meanwhile stays.
        let fresh: Option<(String, Value, Value, Option<Value>)> = sqlx::query_as(
            "SELECT title, rule, filters, source FROM tivio.central_collection_rows
              WHERE id = $1 AND folder_id = $2 FOR UPDATE",
        )
        .bind(edit.id)
        .bind(edit.folder)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((fresh_title, fresh_rule, fresh_filters, fresh_source)) = fresh else {
            return Err(Fail::Refuse(t.ccoll_err_gone));
        };
        let title = if edit.title == old.title {
            fresh_title
        } else {
            edit.title.clone()
        };
        let rule = merge_form_keys(&fresh_rule, &old.rule, &edit.rule);
        let filters = if filters_changed {
            filters
        } else {
            fresh_filters
        };
        // A TMDB row keeps its rule as source; its stored copy is written
        // along.
        let source = match (&edit.list, old_source) {
            (Some(list), _) => list.source().to_json(),
            (None, Source::List { .. }) => fresh_source.unwrap_or(Value::Null),
            (None, Source::Tmdb { .. }) => Source::of_folder(&rule).to_json(),
        };
        sqlx::query(
            "UPDATE tivio.central_collection_rows
                SET title = $2, rule = $3, filters = $4, source = $5
              WHERE id = $1",
        )
        .bind(edit.id)
        .bind(&title)
        .bind(&rule)
        .bind(&filters)
        .bind(&source)
        .execute(&mut *tx)
        .await?;
        let mut details = json!({"folder": edit.folder, "title": title, "rule": rule});
        if filters_changed {
            details["filters"] = filters;
        }
        if edit.list.is_some() {
            details["source"] = source;
        }
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_ROW_UPDATE,
            &format!("central_collection_row:{}", edit.id),
            details,
        )
        .await?;
        forget.push(edit.folder);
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
            let new = new.ok_or(Fail::Refuse(t.ccoll_err_bad))?;
            let id = add_folder(&mut tx, t, root, *collection, new).await?;
            wrote = true;
            open = Some(id);
            format!("{COLLECTIONS_PATH}?hinweis=added_folder#folder-{id}")
        }
        Step::AddRow(folder) => {
            let new = new.ok_or(Fail::Refuse(t.ccoll_err_bad))?;
            lock_folder(&mut tx, t, *folder).await?;
            let id = add_rows(&mut tx, t, root, *folder, &new.rows).await?;
            forget.push(*folder);
            wrote = true;
            open = Some(id);
            format!("{COLLECTIONS_PATH}?hinweis=added_row#row-{id}")
        }
        Step::Move { what, up, id } => {
            let moved = move_entry(&mut tx, t, root, *what, *up, *id).await?;
            if moved && *what == Target::Row {
                forget.extend(find_row(stored, *id).map(|(f, _)| f.id));
            }
            wrote |= moved;
            open = Some(*id);
            format!("{COLLECTIONS_PATH}?hinweis=moved#{}-{id}", what.anchor())
        }
        Step::Delete { what, id } => {
            forget.extend(delete_entry(&mut tx, t, root, stored, *what, *id).await?);
            wrote = true;
            match what {
                Target::Collection => format!("{COLLECTIONS_PATH}?hinweis=deleted_coll"),
                Target::Folder => {
                    let collection = find_folder(stored, *id).map(|(c, _)| c.id);
                    open = collection;
                    match collection {
                        Some(c) => format!("{COLLECTIONS_PATH}?hinweis=deleted_folder#coll-{c}"),
                        None => format!("{COLLECTIONS_PATH}?hinweis=deleted_folder"),
                    }
                }
                Target::Row => {
                    let folder = find_row(stored, *id).map(|(f, _)| f.id);
                    open = folder;
                    match folder {
                        Some(f) => format!("{COLLECTIONS_PATH}?hinweis=deleted_row#folder-{f}"),
                        None => format!("{COLLECTIONS_PATH}?hinweis=deleted_row"),
                    }
                }
            }
        }
        Step::Add { list, row, item } => {
            let label =
                form_value(form, &format!("lbl:{}:{row}:{item}", list.key())).and_then(clean_label);
            let folder = change_list(&mut tx, t, root, *list, *row, item, label, true).await?;
            forget.push(folder);
            wrote = true;
            open = Some(*row);
            format!("{COLLECTIONS_PATH}?hinweis=changed#row-{row}")
        }
        Step::Remove { list, row, item } => {
            let folder = change_list(&mut tx, t, root, *list, *row, item, None, false).await?;
            forget.push(folder);
            wrote = true;
            open = Some(*row);
            format!("{COLLECTIONS_PATH}?hinweis=changed#row-{row}")
        }
        Step::Search { list, row } => {
            let q = form_value(form, &format!("q:{}:{row}", list.key()))
                .map(str::trim)
                .unwrap_or_default();
            if q.is_empty() {
                return Err(Fail::Refuse(t.ccoll_err_query));
            }
            let q: String = q.chars().take(100).collect();
            let q: String = form_urlencoded::byte_serialize(q.as_bytes()).collect();
            open = Some(*row);
            format!(
                "{COLLECTIONS_PATH}?suche={}:{row}&q={q}#row-{row}",
                list.key()
            )
        }
        Step::Preview(row) => {
            open = Some(*row);
            format!("{COLLECTIONS_PATH}?vorschau={row}#row-{row}")
        }
        Step::Logos(folder) => {
            let q = form_value(form, &format!("flq:{folder}"))
                .map(str::trim)
                .unwrap_or_default();
            let q: String = q.chars().take(100).collect();
            let q: String = form_urlencoded::byte_serialize(q.as_bytes()).collect();
            open = Some(*folder);
            format!("{COLLECTIONS_PATH}?logos={folder}&lq={q}#folder-{folder}")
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

/// "Ordner anlegen": a new folder at the end of `collection` with its
/// first rows (`new`). Returns the new folder.
async fn add_folder(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    collection: Uuid,
    new: &NewRows,
) -> Result<Uuid, Fail> {
    // The collection, locked: its folder count holds until the end.
    let found: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM tivio.central_collections WHERE id = $1 FOR UPDATE")
            .bind(collection)
            .fetch_optional(&mut *tx)
            .await?;
    if found.is_none() {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    }
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.central_collection_folders WHERE collection_id = $1",
    )
    .bind(collection)
    .fetch_one(&mut *tx)
    .await?;
    if usize::try_from(total).unwrap_or(usize::MAX) >= MAX_FOLDERS {
        return Err(Fail::Refuse(t.ccoll_err_limit_folder));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_folders (collection_id, title, position)
         VALUES ($1, $2,
                 (SELECT coalesce(max(position), 0) + 1
                    FROM tivio.central_collection_folders WHERE collection_id = $1))
         RETURNING id",
    )
    .bind(collection)
    .bind(&new.title)
    .fetch_one(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_FOLDER_CREATE,
        &format!("central_collection_folder:{id}"),
        json!({"collection": collection, "title": new.title}),
    )
    .await?;
    add_rows(tx, t, root, id, &new.rows).await?;
    Ok(id)
}

/// New rows at the end of `folder` (locked by the caller). Returns the
/// first new row.
async fn add_rows(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    folder: Uuid,
    rows: &[(String, &'static str, Source)],
) -> Result<Uuid, Fail> {
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tivio.central_collection_rows WHERE folder_id = $1",
    )
    .bind(folder)
    .fetch_one(&mut *tx)
    .await?;
    if usize::try_from(total).unwrap_or(usize::MAX) + rows.len() > MAX_ROWS {
        return Err(Fail::Refuse(t.ccoll_err_limit_row));
    }
    let mut first = None;
    for (title, kind, source) in rows {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO tivio.central_collection_rows
                    (folder_id, title, kind, rule, source, filters, position)
             VALUES ($1, $2, $3, '{}'::jsonb, $4, '{}'::jsonb,
                     (SELECT coalesce(max(position), 0) + 1
                        FROM tivio.central_collection_rows WHERE folder_id = $1))
             RETURNING id",
        )
        .bind(folder)
        .bind(title)
        .bind(kind)
        .bind(source.to_json())
        .fetch_one(&mut *tx)
        .await?;
        let mut details = json!({"folder": folder, "title": title, "kind": kind});
        if let Source::List { .. } = source {
            details["source"] = source.to_json();
        }
        db::audit(
            &mut *tx,
            &root.actor,
            AUDIT_ROW_CREATE,
            &format!("central_collection_row:{id}"),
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

/// Moves a collection, a folder within its collection or a row within its
/// folder one step and renumbers its neighbours 1..n. Returns whether the
/// order changed.
async fn move_entry(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    what: Target,
    up: bool,
    id: Uuid,
) -> Result<bool, Fail> {
    let (table, siblings): (&str, Vec<(Uuid, i32)>) = match what {
        Target::Collection => {
            let table = "tivio.central_collections";
            let rows = sqlx::query_as(&format!(
                "SELECT id, position FROM {table} ORDER BY position, id FOR UPDATE"
            ))
            .fetch_all(&mut *tx)
            .await?;
            (table, rows)
        }
        Target::Folder => {
            let table = "tivio.central_collection_folders";
            let collection: Option<Uuid> =
                sqlx::query_scalar(&format!("SELECT collection_id FROM {table} WHERE id = $1"))
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let rows = sqlx::query_as(&format!(
                "SELECT id, position FROM {table} WHERE collection_id = $1
                  ORDER BY position, id FOR UPDATE"
            ))
            .bind(collection)
            .fetch_all(&mut *tx)
            .await?;
            (table, rows)
        }
        Target::Row => {
            let table = "tivio.central_collection_rows";
            let Some(folder) = folder_of_row(tx, id).await? else {
                return Err(Fail::Refuse(t.ccoll_err_gone));
            };
            lock_folder(tx, t, folder).await?;
            let rows = sqlx::query_as(&format!(
                "SELECT id, position FROM {table} WHERE folder_id = $1
                  ORDER BY position, id FOR UPDATE"
            ))
            .bind(folder)
            .fetch_all(&mut *tx)
            .await?;
            (table, rows)
        }
    };
    let mut order = siblings;
    let Some(at) = order.iter().position(|(i, _)| *i == id) else {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    };
    let to = if up {
        at.checked_sub(1)
    } else {
        Some(at + 1).filter(|n| *n < order.len())
    };
    let Some(to) = to else { return Ok(false) };
    order.swap(at, to);
    let mut position_of_moved = 0;
    for (i, (entry, old)) in order.iter().enumerate() {
        let position = i32::try_from(i + 1).unwrap_or(i32::MAX);
        if *entry == id {
            position_of_moved = position;
        }
        if *old != position {
            sqlx::query(&format!("UPDATE {table} SET position = $2 WHERE id = $1"))
                .bind(entry)
                .bind(position)
                .execute(&mut *tx)
                .await?;
        }
    }
    let (action, target) = match what {
        Target::Collection => (AUDIT_UPDATE, format!("central_collection:{id}")),
        Target::Folder => (
            AUDIT_FOLDER_UPDATE,
            format!("central_collection_folder:{id}"),
        ),
        Target::Row => (AUDIT_ROW_UPDATE, format!("central_collection_row:{id}")),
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

/// Deletes a collection (with its folders), a folder (with its rows) or a
/// row. Returns the folders whose cached pages are to be dropped.
async fn delete_entry(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    stored: &[Collection],
    what: Target,
    id: Uuid,
) -> Result<Vec<Uuid>, Fail> {
    let (forget, deleted) = match what {
        Target::Collection => {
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
        }
        Target::Folder => {
            let n = sqlx::query("DELETE FROM tivio.central_collection_folders WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            (vec![id], n)
        }
        Target::Row => {
            let Some(folder) = folder_of_row(tx, id).await? else {
                return Err(Fail::Refuse(t.ccoll_err_gone));
            };
            lock_folder(tx, t, folder).await?;
            let n = sqlx::query(
                "DELETE FROM tivio.central_collection_rows WHERE id = $1 AND folder_id = $2",
            )
            .bind(id)
            .bind(folder)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            (vec![folder], n)
        }
    };
    if deleted == 0 {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    }
    let (action, target) = match what {
        Target::Collection => (AUDIT_DELETE, format!("central_collection:{id}")),
        Target::Folder => (
            AUDIT_FOLDER_DELETE,
            format!("central_collection_folder:{id}"),
        ),
        Target::Row => (AUDIT_ROW_DELETE, format!("central_collection_row:{id}")),
    };
    db::audit(&mut *tx, &root.actor, action, &target, json!({})).await?;
    Ok(forget)
}

/// Chooses (`add`) or drops a keyword, an included or an excluded title of
/// a row. A title is in one of the two lists only: choosing it for one
/// takes it out of the other. Keywords are stored as numbers, titles as
/// Stremio ids; `label` is the name kept for the page. Returns the row's
/// folder.
#[allow(clippy::too_many_arguments)]
async fn change_list(
    tx: &mut PgConnection,
    t: &'static Texts,
    root: &crate::web::Root,
    list: List,
    row: Uuid,
    item: &str,
    label: Option<String>,
    add: bool,
) -> Result<Uuid, Fail> {
    let Some(folder) = folder_of_row(tx, row).await? else {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    };
    lock_folder(tx, t, folder).await?;
    let stored: Option<(Value, Vec<String>, Vec<String>)> = sqlx::query_as(
        "SELECT rule, include, exclude FROM tivio.central_collection_rows
          WHERE id = $1 AND folder_id = $2 FOR UPDATE",
    )
    .bind(row)
    .bind(folder)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((rule, mut include, mut exclude)) = stored else {
        return Err(Fail::Refuse(t.ccoll_err_gone));
    };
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
    .bind(row)
    .bind(&rule)
    .bind(&include)
    .bind(&exclude)
    .execute(&mut *tx)
    .await?;
    db::audit(
        &mut *tx,
        &root.actor,
        AUDIT_ROW_UPDATE,
        &format!("central_collection_row:{row}"),
        json!({"folder": folder, "list": list.key(), "item": item, "added": add}),
    )
    .await?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_must_be_a_full_https_address() {
        assert_eq!(
            valid_cover(" https://image.tmdb.org/t/p/original/a.png "),
            Some("https://image.tmdb.org/t/p/original/a.png".to_owned())
        );
        for bad in [
            "http://img.example/a.png",
            "https://",
            "https:///a.png",
            "https:img.example/a.png",
            "HTTPS://img.example/a.png",
            "https://img.example/a b.png",
            "https://user:pw@img.example/a.png",
            "javascript:alert(1)",
            "//img.example/a.png",
        ] {
            assert_eq!(valid_cover(bad), None, "{bad}");
        }
        let long = format!("https://img.example/{}", "a".repeat(2000));
        assert_eq!(valid_cover(&long), None);
    }

    #[test]
    fn form_keys_merge_onto_the_fresh_rule() {
        // The page was sent from `old`; meanwhile a keyword was chosen
        // (`fresh`); the form changed the years and dropped the order.
        let old = json!({"year_from": 1990, "sort": "vote_average.desc", "genres": [35]});
        let fresh = json!({"year_from": 1990, "sort": "vote_average.desc", "genres": [35],
                           "keywords": [207317], "labels": {"k:207317": "christmas"}});
        let edited = json!({"year_from": 2000, "year_to": 2010, "genres": [35]});
        assert_eq!(
            merge_form_keys(&fresh, &old, &edited),
            json!({"year_from": 2000, "year_to": 2010, "genres": [35],
                   "keywords": [207317], "labels": {"k:207317": "christmas"}})
        );
        // Keys the form left alone keep a value changed meanwhile.
        let fresh = json!({"year_from": 1995, "providers": [8]});
        assert_eq!(
            merge_form_keys(&fresh, &old, &old),
            json!({"year_from": 1995, "providers": [8]})
        );
    }

    #[test]
    fn color_is_six_hex_digits() {
        assert_eq!(valid_color("#e50914"), Some("#E50914".to_owned()));
        assert_eq!(valid_color("00A8E1"), Some("#00A8E1".to_owned()));
        for bad in ["#E5091", "#E509144", "#GGGGGG", "red", "#E50914FF", ""] {
            assert_eq!(valid_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn steps_name_their_target() {
        let id = Uuid::nil();
        assert_eq!(
            parse_step(&format!("up:r:{id}")),
            Some(Step::Move {
                what: Target::Row,
                up: true,
                id
            })
        );
        assert_eq!(
            parse_step(&format!("del:f:{id}")),
            Some(Step::Delete {
                what: Target::Folder,
                id
            })
        );
        assert_eq!(parse_step(&format!("addrow:{id}")), Some(Step::AddRow(id)));
        assert_eq!(parse_step(&format!("up:x:{id}")), None);
    }
}
