//! Seasonal collections (`tivio.central_collections`): a titled group of
//! folders that is active inside a yearly window (`MM-DD`, inclusive, may
//! span the year change; no window = always). A folder has a tile (picture,
//! shape, color) and rows (`tivio.central_collection_rows`, migration 40);
//! each row of an active collection is one catalog of the add-on manifest
//! (`tivio-collrow-<row id>`), served only while Root's switch "Infos
//! liefern" is on. The older folder catalog `tivio-coll-<folder id>` stays
//! and serves the folder's first row (for app versions that know no rows);
//! a folder without rows serves nothing.
//!
//! A row page is built from the row's source (its rule, a TMDB discover
//! query stored as JSON, or a list kept elsewhere) and two lists of
//! Stremio ids: `include` titles come first, in their order; the source's
//! titles follow without the `exclude` titles and without anything already
//! listed. The row's filters apply to the source's titles only, never to
//! the included ones. The rule's pages and the last good
//! state use the cache of [`crate::catalog`] (3 h, last good 7 days); a TMDB
//! failure gives `{"metas": []}`, never an error status.
//!
//! [`deliver`] puts the active collections into every profile that has the
//! Tivio add-on row: as the entries of its `collections_json` whose id
//! starts with `tivio-` (Tivio owns them, an app's change to one is replaced
//! in the next round); the profile's own entries stay as they are.

use std::time::Instant;

use jiff::civil::Date;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::AppState;
use crate::catalog;
use crate::catalog_list::{FILTERED_MAX_PAGES, Origin, RowKind};
use crate::collections_model as model;
use crate::db::Error;
use crate::home_source;
use crate::tmdb_discover::{self as discover, DiscoverQuery, Item, Kind, Source, TmdbError};

/// The first part of a folder's catalog id (serves the folder's first row).
pub const FOLDER_PREFIX: &str = "tivio-coll-";
/// The first part of a row's catalog id. Not a [`FOLDER_PREFIX`] id:
/// `"tivio-collrow-…".strip_prefix(FOLDER_PREFIX)` is `None`.
pub const ROW_PREFIX: &str = "tivio-collrow-";
/// `view_mode` of a collection whose folders open as home pages of their own.
pub const VIEW_HOME: &str = "HOME";
/// `view_mode` of a collection as the apps showed it so far.
pub const VIEW_TABBED_GRID: &str = "TABBED_GRID";
/// The first part of the ids of the collections and folders Tivio delivers
/// into the profiles (`tivio-<id>`).
pub const MANAGED_PREFIX: &str = "tivio-";
/// Included titles looked up at the same time.
const MAX_CONCURRENT: usize = 8;

/// One collection of `tivio.central_collections` with its folders.
#[derive(Debug, Clone, PartialEq)]
pub struct Collection {
    pub id: Uuid,
    pub title: String,
    pub backdrop_url: Option<String>,
    pub window_start: Option<String>,
    pub window_end: Option<String>,
    pub position: i32,
    pub enabled: bool,
    /// `viewMode` of the delivered collection: [`VIEW_TABBED_GRID`] or
    /// [`VIEW_HOME`].
    pub view_mode: String,
    pub folders: Vec<Folder>,
}

/// One folder (`tivio.central_collection_folders`) with its rows in
/// `position` order.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Folder {
    pub id: Uuid,
    pub collection_id: Uuid,
    pub title: String,
    pub position: i32,
    /// `coverImageUrl`: an absolute https address, `None` = no picture.
    pub cover_url: Option<String>,
    /// `tileShape`: `POSTER` or `LANDSCAPE`.
    pub tile_shape: String,
    /// `tileColor`: `#RRGGBB`, `None` = no color.
    pub tile_color: Option<String>,
    /// A logo on TMDB's image server (migration 41): when set, the folder's
    /// `coverImageUrl` is the tile picture Tivio makes from it
    /// ([`crate::tile_image::tile_url`]) and `cover_url` is not used.
    pub tile_logo: Option<String>,
    #[sqlx(skip)]
    pub rows: Vec<Row>,
}

impl Folder {
    /// The folder's older catalog id in the manifest (serves
    /// [`Folder::first_row`]).
    pub fn catalog_id(&self) -> String {
        format!("{FOLDER_PREFIX}{}", self.id)
    }

    /// The row the folder's catalog serves: the first one.
    pub fn first_row(&self) -> Option<&Row> {
        self.rows.first()
    }
}

/// One row of a folder (`tivio.central_collection_rows`): one catalog.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Row {
    pub id: Uuid,
    pub folder_id: Uuid,
    pub title: String,
    /// `movie`, `series` or `mixed` (a list's movies and series).
    pub kind: String,
    /// A [`DiscoverQuery`] as JSON.
    pub rule: Value,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub position: i32,
    /// The stored [`home_source::Source`] as JSON (`NULL` for folders
    /// written without one); see [`Folder::home_source`].
    pub source: Option<Value>,
    /// The stored [`home_source::Filters`] as JSON (`{}` = none).
    pub filters: Value,
}

impl Row {
    fn kind(&self) -> Option<RowKind> {
        RowKind::parse(&self.kind)
    }

    /// The `type` of the row's catalog (a mixed row's is `movie`).
    pub fn catalog_type(&self) -> Option<&'static str> {
        self.kind().map(RowKind::catalog_type)
    }

    /// The row's catalog id in the manifest.
    pub fn catalog_id(&self) -> String {
        format!("{ROW_PREFIX}{}", self.id)
    }

    /// Whether the row's catalog answers `kind` (a mixed row answers
    /// either).
    fn serves(&self, kind: Kind) -> bool {
        self.kind().is_some_and(|k| k.serves(kind))
    }

    /// The row's source: a list when one is stored; else the TMDB source
    /// of `rule`, which stays authoritative for TMDB folders (Root's page
    /// writes it, a stored TMDB source is only its copy). An unreadable
    /// stored source is an error.
    pub fn home_source(&self) -> Result<home_source::Source, serde_json::Error> {
        let derived = || home_source::Source::of_folder(&self.rule);
        match home_source::stored_source(self.source.as_ref(), derived)? {
            list @ home_source::Source::List { .. } => Ok(list),
            home_source::Source::Tmdb { .. } => Ok(derived()),
        }
    }

    /// The row's filters (`{}` = none); they apply to the source's titles
    /// only, never to the included ones. Unreadable stored filters are an
    /// error, never "no filters".
    pub fn home_filters(&self) -> Result<home_source::Filters, serde_json::Error> {
        home_source::stored_filters(&self.filters)
    }
}

#[derive(sqlx::FromRow)]
struct CollectionRow {
    id: Uuid,
    title: String,
    backdrop_url: Option<String>,
    window_start: Option<String>,
    window_end: Option<String>,
    position: i32,
    enabled: bool,
    view_mode: String,
}

/// Whether `text` is a real day of the yearly window (`MM-DD`; 29 February
/// counts).
pub fn is_month_day(text: &str) -> bool {
    month_day(text).is_some()
}

/// `MM-DD` as (month, day); `None` for anything else (also a day the month
/// never has; 29 February counts).
fn month_day(text: &str) -> Option<(u8, u8)> {
    let (m, d) = text.split_once('-')?;
    if m.len() != 2 || d.len() != 2 || !(m.bytes().chain(d.bytes())).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (m, d): (u8, u8) = (m.parse().ok()?, d.parse().ok()?);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => return None,
    };
    (1..=days).contains(&d).then_some((m, d))
}

/// Whether `today` lies in the yearly window `start..=end` (`MM-DD`, both
/// ends inclusive). A window with `start` after `end` spans the year change
/// (`12-01`..`01-06`). Both `None`: always. Half a window or a malformed
/// date: never.
pub fn in_window(start: Option<&str>, end: Option<&str>, today: Date) -> bool {
    let (start, end) = match (start, end) {
        (None, None) => return true,
        (Some(start), Some(end)) => (start, end),
        _ => return false,
    };
    let (Some(start), Some(end)) = (month_day(start), month_day(end)) else {
        return false;
    };
    let now = (today.month().unsigned_abs(), today.day().unsigned_abs());
    if start <= end {
        start <= now && now <= end
    } else {
        now >= start || now <= end
    }
}

/// Today in the server's zone (`TIVIO_TIMEZONE`).
pub fn today(state: &AppState) -> Date {
    jiff::Timestamp::now()
        .to_zoned(state.config.timezone.clone())
        .date()
}

/// The enabled collections whose window contains `today`, in `position`
/// order, with their folders and the folders' rows in `position` order.
pub async fn active(db: &PgPool, today: Date) -> Result<Vec<Collection>, sqlx::Error> {
    let collections: Vec<CollectionRow> = sqlx::query_as(
        "SELECT id, title, backdrop_url, window_start, window_end, position, enabled, view_mode
           FROM tivio.central_collections WHERE enabled ORDER BY position, id",
    )
    .fetch_all(db)
    .await?;
    let active: Vec<CollectionRow> = collections
        .into_iter()
        .filter(|c| in_window(c.window_start.as_deref(), c.window_end.as_deref(), today))
        .collect();
    let ids: Vec<Uuid> = active.iter().map(|c| c.id).collect();
    let folders = folders_of(db, &ids).await?;
    Ok(active
        .into_iter()
        .map(|c| Collection {
            folders: folders
                .iter()
                .filter(|f| f.collection_id == c.id)
                .cloned()
                .collect(),
            id: c.id,
            title: c.title,
            backdrop_url: c.backdrop_url,
            window_start: c.window_start,
            window_end: c.window_end,
            position: c.position,
            enabled: c.enabled,
            view_mode: c.view_mode,
        })
        .collect())
}

/// The folders of the collections `ids` with their rows, each in
/// `position` order.
pub async fn folders_of(db: &PgPool, ids: &[Uuid]) -> Result<Vec<Folder>, sqlx::Error> {
    let mut folders: Vec<Folder> = sqlx::query_as(
        "SELECT id, collection_id, title, position, cover_url, tile_shape, tile_color, tile_logo
           FROM tivio.central_collection_folders
          WHERE collection_id = ANY($1) ORDER BY position, id",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    let folder_ids: Vec<Uuid> = folders.iter().map(|f| f.id).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, folder_id, title, kind, rule, include, exclude, position, source, filters
           FROM tivio.central_collection_rows
          WHERE folder_id = ANY($1) ORDER BY position, id",
    )
    .bind(&folder_ids)
    .fetch_all(db)
    .await?;
    for folder in &mut folders {
        folder.rows = rows
            .iter()
            .filter(|r| r.folder_id == folder.id)
            .cloned()
            .collect();
    }
    Ok(folders)
}

/// The manifest entries of the active collections, only `skip`: per folder
/// its older catalog (type of the first row, name = folder title; none
/// without a row), then one per row (type of the row, name = row title,
/// with the folder title before it when the two differ).
pub async fn manifest_catalogs(state: &AppState) -> Vec<Value> {
    let collections = match active(&state.db, today(state)).await {
        Ok(collections) => collections,
        Err(_) => {
            tracing::warn!(error = "database", "Katalog: Sammlungen nicht lesbar");
            return Vec::new();
        }
    };
    let entry = |kind: &str, id: String, name: &str| {
        json!({
            "type": kind,
            "id": id,
            "name": name,
            "extra": [{"name": "skip"}],
        })
    };
    let mut catalogs = Vec::new();
    for folder in collections.iter().flat_map(|c| &c.folders) {
        if let Some(kind) = folder.first_row().and_then(Row::catalog_type) {
            catalogs.push(entry(kind, folder.catalog_id(), &folder.title));
        }
        for row in &folder.rows {
            let Some(kind) = row.catalog_type() else {
                continue;
            };
            let name = if row.title == folder.title {
                row.title.clone()
            } else {
                format!("{} – {}", folder.title, row.title)
            };
            catalogs.push(entry(kind, row.catalog_id(), &name));
        }
    }
    catalogs
}

/// The first row of the folder `id` of an active collection, when it
/// serves `kind` (a mixed row serves either): what `tivio-coll-<id>`
/// serves. `None` also for a folder without rows.
pub async fn active_folder(
    state: &AppState,
    id: Uuid,
    kind: Kind,
) -> Result<Option<Row>, sqlx::Error> {
    Ok(active(&state.db, today(state))
        .await?
        .into_iter()
        .flat_map(|c| c.folders)
        .find(|f| f.id == id)
        .and_then(|f| f.rows.into_iter().next())
        .filter(|r| r.serves(kind)))
}

/// The row `id` of a folder of an active collection, when it serves `kind`
/// (a mixed row serves either): what `tivio-collrow-<id>` serves.
pub async fn active_row(
    state: &AppState,
    id: Uuid,
    kind: Kind,
) -> Result<Option<Row>, sqlx::Error> {
    Ok(active(&state.db, today(state))
        .await?
        .into_iter()
        .flat_map(|c| c.folders)
        .flat_map(|f| f.rows)
        .find(|r| r.id == id && r.serves(kind)))
}

/// The profile entries for `collections` in the shape of
/// [`crate::collections_model`]: ids `tivio-<id>`, the collection's
/// `viewMode`, each folder with its tile (`tileShape`; `coverImageUrl` and
/// `tileColor` only when set, never `null`) and one source per row, in
/// order: the row's catalog of the Tivio add-on with the row's `title`
/// (`catalogSources` the same without `title`). Rows of an unknown kind are
/// left out, so are folders without rows and collections without folders.
/// A folder with a logo gets the address of its tile picture under
/// `public_url` (`TIVIO_PUBLIC_URL`) as `coverImageUrl`.
pub fn managed_entries(collections: &[Collection], public_url: &str) -> Value {
    let entries: Vec<model::Collection> = collections
        .iter()
        .filter_map(|c| {
            let folders: Vec<model::Folder> = c
                .folders
                .iter()
                .filter_map(|f| {
                    let sources: Vec<model::Source> = f
                        .rows
                        .iter()
                        .filter_map(|r| {
                            let kind = r.catalog_type()?;
                            let source =
                                model::Source::addon(crate::addon::ADDON_ID, kind, &r.catalog_id());
                            Some(source.with_title(&r.title))
                        })
                        .collect();
                    if sources.is_empty() {
                        return None;
                    }
                    let mut folder = model::Folder::new(&f.title, &f.tile_shape, sources);
                    folder.id = format!("{MANAGED_PREFIX}{}", f.id);
                    folder.set_cover(match &f.tile_logo {
                        Some(logo) => Some(crate::tile_image::tile_url(
                            public_url,
                            f.id,
                            logo,
                            f.tile_color.as_deref(),
                            &f.tile_shape,
                        )),
                        None => f.cover_url.clone(),
                    });
                    folder.set_tile_color(f.tile_color.clone());
                    Some(folder)
                })
                .collect();
            if folders.is_empty() {
                return None;
            }
            let mut entry = model::Collection::new(&c.title, folders);
            entry.id = format!("{MANAGED_PREFIX}{}", c.id);
            entry.set_backdrop(c.backdrop_url.clone());
            entry.set_view_mode(&c.view_mode);
            Some(entry)
        })
        .collect();
    model::to_value(&entries)
}

/// Whether the add-on serves catalogs now: Root's switch "Infos liefern"
/// (the catalogs come with it). Unlike [`crate::tivio_settings::enabled`] a
/// database error is an error here, so a failed read never removes the
/// collections from the profiles.
async fn serving_catalogs(db: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tivio.tivio_settings
                         WHERE name = $1 AND value = 'true'::jsonb)",
    )
    .bind(crate::tivio_settings::SERVE_SERIES_META)
    .fetch_one(db)
    .await
}

/// Puts the collections active on `today` into every profile with an
/// enabled Tivio add-on row (`tivio.collections_set_managed`): its `tivio-`
/// entries become [`managed_entries`], in the place of the earlier ones
/// (else at the front); without catalogs (see [`serving_catalogs`]) they are
/// removed. Profiles not served (no enabled Tivio row) that still hold
/// `tivio-` entries (`tivio.collections_with_managed`) lose them. A
/// profile is written only when its list changes. Returns the profiles
/// written. One profile failing does not stop the others; the first error
/// is returned after all were tried.
///
/// The caller holds the turn of the rounds
/// ([`crate::integrations::reconcile::lock_rounds`]), so an older list
/// never overwrites a newer one. `public_url` is `TIVIO_PUBLIC_URL` (see
/// [`managed_entries`]).
pub async fn deliver(db: &PgPool, today: Date, public_url: &str) -> Result<u32, Error> {
    let managed = if serving_catalogs(db).await? {
        managed_entries(&active(db, today).await?, public_url)
    } else {
        Value::Array(Vec::new())
    };
    let served: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT DISTINCT user_id, profile_id FROM public.addons
          WHERE managed_by = 'tivio' AND enabled AND profile_id BETWEEN 1 AND 6
          ORDER BY user_id, profile_id",
    )
    .fetch_all(db)
    .await?;
    let holding: Vec<(Uuid, i32)> =
        sqlx::query_as("SELECT user_id, profile_id FROM tivio.collections_with_managed()")
            .fetch_all(db)
            .await?;
    let none = Value::Array(Vec::new());
    let stale = holding.into_iter().filter(|p| !served.contains(p));
    let profiles = served
        .iter()
        .map(|&p| (p, &managed))
        .chain(stale.map(|p| (p, &none)))
        .collect::<Vec<_>>();
    let mut written = 0;
    let mut first_error = None;
    for ((user, profile), entries) in profiles {
        let result: Result<bool, sqlx::Error> =
            sqlx::query_scalar("SELECT tivio.collections_set_managed($1, $2, $3)")
                .bind(user)
                .bind(profile)
                .bind(entries)
                .fetch_one(db)
                .await;
        match result {
            Ok(true) => written += 1,
            Ok(false) => {}
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) => Err(e.into()),
        None => Ok(written),
    }
}

/// [`deliver`] right away (after Root saved a collection), in the turn of
/// the rounds.
pub async fn deliver_now(state: &AppState) -> Result<u32, Error> {
    let _turn = crate::integrations::reconcile::lock_rounds().await;
    deliver(&state.db, today(state), &state.config.public_url).await
}

/// Drops the cached pages of every row of a folder (also the last good
/// ones): called when Root changes or deletes the folder or one of its rows.
pub fn forget_folder(id: Uuid) {
    catalog::forget_row(&cache_name(id));
}

fn cache_name(id: Uuid) -> String {
    format!("coll-{id}")
}

/// The discover query a folder's `rule` JSON stands for; unknown or
/// malformed parts are left out.
pub fn query_of(rule: &Value) -> DiscoverQuery {
    fn ids<T: TryFrom<u64>>(rule: &Value, name: &str) -> Vec<T> {
        rule.get(name)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_u64)
                    .filter_map(|n| T::try_from(n).ok())
                    .collect()
            })
            .unwrap_or_default()
    }
    let year = |name: &str| {
        rule.get(name)
            .and_then(Value::as_u64)
            .and_then(|y| u16::try_from(y).ok())
    };
    DiscoverQuery {
        genres: ids(rule, "genres"),
        keywords: ids(rule, "keywords"),
        year_from: year("year_from"),
        year_to: year("year_to"),
        language: rule
            .get("language")
            .and_then(Value::as_str)
            .map(str::to_owned),
        providers: ids(rule, "providers"),
        sort: rule
            .get("sort")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        ..DiscoverQuery::default()
    }
}

/// Titles of a whole row: the included ones, then the rule's result.
const MAX_TITLES: usize = 300;
/// Included titles taken into account (the rest is ignored; saving a row
/// refuses more).
const MAX_INCLUDE: usize = 100;

/// One page (100 titles, from `skip`) of a row as `{"metas": [...]}`.
/// The row is one ordered list (see [`page_at`]); `skip` counts into it,
/// so a page is exactly `[skip, skip + 100)`, empty past the end.
pub async fn page(state: &AppState, row: &Row, skip: u32, lang: &str) -> Value {
    page_at(state, row, skip, lang, Instant::now()).await
}

/// [`page`] at the time `now`. The row is at most [`MAX_TITLES`] titles:
/// the included ones in their order, then the source's titles (passing the
/// row's filters, at most `limit` of them) without excluded titles and
/// without duplicates, built lazily and kept as described in
/// [`crate::catalog_list`] (an included title that cannot be looked up
/// fails the build: the last list is served, else the empty one). A source
/// or filters that cannot be read, and filters no title can pass, leave
/// the included titles only.
pub async fn page_at(state: &AppState, row: &Row, skip: u32, lang: &str, now: Instant) -> Value {
    let Some(row_kind) = row.kind() else {
        return catalog::empty();
    };
    let (source, filters, readable) = match (row.home_source(), row.home_filters()) {
        (Ok(source), Ok(filters)) => (source, filters, true),
        _ => {
            tracing::warn!(row = %row.id, "Sammlung: Quelle oder Filter der Reihe nicht lesbar");
            let none = home_source::Filters::default();
            (home_source::Source::of_folder(&row.rule), none, false)
        }
    };
    let included = distinct(&row.include).len();
    let max = filters.limit.map_or(MAX_TITLES, |l| {
        (l as usize).saturating_add(included).min(MAX_TITLES)
    });
    let (origin, check, part) = match &source {
        home_source::Source::List { provider, id, .. } => (
            Origin::List {
                provider: *provider,
                id: id.clone(),
                kind: row_kind.only(),
            },
            crate::catalog_list::list_check(&filters),
            json!([source.to_json(), filters.to_json()]),
        ),
        home_source::Source::Tmdb { .. } => {
            let RowKind::One(kind) = row_kind else {
                return catalog::empty();
            };
            let mut tmdb = Source::Discover(query_of(&row.rule));
            if !readable {
                // Nothing of the source: the included titles only.
                (
                    Origin::Tmdb {
                        kind,
                        source: tmdb,
                        max_pages: 0,
                    },
                    None,
                    json!("unreadable"),
                )
            } else if filters.is_empty() {
                (
                    Origin::Tmdb {
                        kind,
                        source: tmdb,
                        max_pages: discover::MAX_PAGE,
                    },
                    None,
                    row.rule.clone(),
                )
            } else {
                let rest = crate::catalog_list::push_filters(kind, &mut tmdb, &filters);
                // Filters no title passes: the included titles only.
                let pages = if rest.is_some() {
                    FILTERED_MAX_PAGES
                } else {
                    0
                };
                (
                    Origin::Tmdb {
                        kind,
                        source: tmdb,
                        max_pages: pages,
                    },
                    rest.filter(|r| !r.is_empty()),
                    json!([row.rule, filters.to_json()]),
                )
            }
        }
    };
    // Under the folder's name, so [`forget_folder`] reaches every row.
    let key: crate::catalog_list::ListKey = (
        cache_name(row.folder_id),
        row.kind.clone(),
        format!("row-{}", row.id),
        json!([part, row.include, row.exclude]).to_string(),
        0,
        String::new(),
        lang.to_owned(),
    );
    let spec = crate::catalog_list::Spec {
        origin,
        check,
        lang,
        max,
        include: &row.include,
        exclude: &row.exclude,
    };
    // Owned: a rebuild may run in the background ([`crate::catalog_list`]).
    let (owned_state, owned_row, owned_lang) = (state.clone(), row.clone(), lang.to_owned());
    crate::catalog_list::page(state, key, &spec, skip as usize, now, move || async move {
        included_items(&owned_state, &owned_row, row_kind, &owned_lang, now).await
    })
    .await
}

/// The first page of every row of the active collections (see
/// [`catalog::warm_up`]); the number of rows.
pub(crate) async fn warm_up(state: &AppState, lang: &str) -> u32 {
    let collections = match active(&state.db, today(state)).await {
        Ok(collections) => collections,
        Err(_) => {
            tracing::warn!(error = "database", "Sammlungen nicht lesbar");
            return 0;
        }
    };
    let mut count = 0;
    for row in collections
        .iter()
        .flat_map(|c| &c.folders)
        .flat_map(|f| &f.rows)
    {
        page(state, row, 0, lang).await;
        count += 1;
    }
    count
}

/// The ids once each, in order, at most [`MAX_INCLUDE`].
fn distinct(ids: &[String]) -> Vec<&str> {
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .map(String::as_str)
        .filter(|id| seen.insert(*id))
        .take(MAX_INCLUDE)
        .collect()
}

/// An included title (details cached, see [`crate::catalog_list::item_of`]);
/// in a mixed row the movie of that id, else the series.
async fn include_item(
    state: &AppState,
    kind: RowKind,
    id: &str,
    lang: &str,
    now: Instant,
) -> Result<Option<Item>, TmdbError> {
    let item_of = |kind| crate::catalog_list::item_of(state, kind, id.to_owned(), lang, now);
    match kind {
        RowKind::One(kind) => item_of(kind).await,
        RowKind::Mixed => match item_of(Kind::Movie).await? {
            Some(item) => Ok(Some(item)),
            None => item_of(Kind::Series).await,
        },
    }
}

/// The included titles in their order (those TMDB does not know are left
/// out); any failure fails the row's build: a list without an included
/// title would be wrong.
async fn included_items(
    state: &AppState,
    row: &Row,
    kind: RowKind,
    lang: &str,
    now: Instant,
) -> Result<Vec<Item>, TmdbError> {
    use futures_util::StreamExt;
    let lookups = futures_util::stream::iter(
        distinct(&row.include)
            .into_iter()
            .map(|id| include_item(state, kind, id, lang, now))
            .collect::<Vec<_>>(),
    )
    .buffered(MAX_CONCURRENT);
    let mut included: Vec<Item> = Vec::new();
    for lookup in lookups.collect::<Vec<_>>().await {
        if let Some(item) = lookup? {
            included.push(item);
        }
    }
    Ok(included)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC_URL: &str = "https://tivio.example";

    fn uuid(text: &str) -> Uuid {
        text.parse().unwrap()
    }

    fn row(id: &str, folder: &str, title: &str, kind: &str, position: i32) -> Row {
        Row {
            id: uuid(id),
            folder_id: uuid(folder),
            title: title.to_owned(),
            kind: kind.to_owned(),
            rule: json!({}),
            include: Vec::new(),
            exclude: Vec::new(),
            position,
            source: None,
            filters: json!({}),
        }
    }

    fn folder(
        id: &str,
        title: &str,
        cover: Option<&str>,
        color: Option<&str>,
        shape: &str,
        rows: Vec<Row>,
    ) -> Folder {
        Folder {
            id: uuid(id),
            collection_id: uuid("6f1c2a8e-0000-4000-8000-000000000001"),
            title: title.to_owned(),
            position: 0,
            cover_url: cover.map(str::to_owned),
            tile_shape: shape.to_owned(),
            tile_color: color.map(str::to_owned),
            tile_logo: None,
            rows,
        }
    }

    /// The collection "Streamingdienste" of the answer to the apps
    /// (`nuvio/antwort-backend-sammlungen-startseiten.md`).
    fn streaming() -> Collection {
        let (netflix, prime) = (
            "6f1c2a8e-0000-4000-8000-0000000000a1",
            "6f1c2a8e-0000-4000-8000-0000000000a2",
        );
        Collection {
            id: uuid("6f1c2a8e-0000-4000-8000-000000000001"),
            title: "Streamingdienste".to_owned(),
            backdrop_url: None,
            window_start: None,
            window_end: None,
            position: 0,
            enabled: true,
            view_mode: VIEW_HOME.to_owned(),
            folders: vec![
                folder(
                    netflix,
                    "Netflix",
                    Some("https://image.tmdb.org/t/p/original/BEISPIEL-netflix-logo.png"),
                    Some("#E50914"),
                    "LANDSCAPE",
                    vec![
                        row(
                            "6f1c2a8e-0000-4000-8000-0000000001a1",
                            netflix,
                            "Filme",
                            "movie",
                            0,
                        ),
                        row(
                            "6f1c2a8e-0000-4000-8000-0000000001a2",
                            netflix,
                            "Serien",
                            "series",
                            1,
                        ),
                    ],
                ),
                folder(
                    prime,
                    "Prime Video",
                    Some("https://image.tmdb.org/t/p/original/BEISPIEL-prime-logo.png"),
                    Some("#00A8E1"),
                    "LANDSCAPE",
                    vec![
                        row(
                            "6f1c2a8e-0000-4000-8000-0000000002a1",
                            prime,
                            "Aktuell beliebt",
                            "movie",
                            0,
                        ),
                        row(
                            "6f1c2a8e-0000-4000-8000-0000000002a2",
                            prime,
                            "Bestbewertet",
                            "movie",
                            1,
                        ),
                    ],
                ),
            ],
        }
    }

    #[test]
    fn row_and_folder_catalogs_are_never_confused() {
        let id = "6f1c2a8e-0000-4000-8000-0000000001a1";
        let row_catalog = format!("{ROW_PREFIX}{id}");
        let folder_catalog = format!("{FOLDER_PREFIX}{id}");
        assert_eq!(row_catalog, format!("tivio-collrow-{id}"));
        assert_eq!(folder_catalog, format!("tivio-coll-{id}"));
        assert_eq!(row_catalog.strip_prefix(FOLDER_PREFIX), None);
        assert_eq!(folder_catalog.strip_prefix(ROW_PREFIX), None);
        assert_eq!(row_catalog.strip_prefix(crate::catalog::ROW_PREFIX), None);
        assert_eq!(
            folder_catalog.strip_prefix(crate::catalog::ROW_PREFIX),
            None
        );
    }

    #[test]
    fn managed_entries_match_the_answer_to_the_apps() {
        let expected = json!([{
          "id": "tivio-6f1c2a8e-0000-4000-8000-000000000001",
          "title": "Streamingdienste",
          "focusGlowEnabled": false,
          "pinToTop": false,
          "viewMode": "HOME",
          "showAllTab": true,
          "folders": [
            {
              "id": "tivio-6f1c2a8e-0000-4000-8000-0000000000a1",
              "title": "Netflix",
              "coverImageUrl": "https://image.tmdb.org/t/p/original/BEISPIEL-netflix-logo.png",
              "tileColor": "#E50914",
              "tileShape": "LANDSCAPE",
              "hideTitle": false,
              "focusGifEnabled": false,
              "sources": [
                { "provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000001a1", "title": "Filme" },
                { "provider": "addon", "addonId": "org.tivio.sources", "type": "series",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000001a2", "title": "Serien" }
              ],
              "catalogSources": [
                { "addonId": "org.tivio.sources", "type": "movie",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000001a1" },
                { "addonId": "org.tivio.sources", "type": "series",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000001a2" }
              ]
            },
            {
              "id": "tivio-6f1c2a8e-0000-4000-8000-0000000000a2",
              "title": "Prime Video",
              "coverImageUrl": "https://image.tmdb.org/t/p/original/BEISPIEL-prime-logo.png",
              "tileColor": "#00A8E1",
              "tileShape": "LANDSCAPE",
              "hideTitle": false,
              "focusGifEnabled": false,
              "sources": [
                { "provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000002a1", "title": "Aktuell beliebt" },
                { "provider": "addon", "addonId": "org.tivio.sources", "type": "movie",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000002a2", "title": "Bestbewertet" }
              ],
              "catalogSources": [
                { "addonId": "org.tivio.sources", "type": "movie",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000002a1" },
                { "addonId": "org.tivio.sources", "type": "movie",
                  "catalogId": "tivio-collrow-6f1c2a8e-0000-4000-8000-0000000002a2" }
              ]
            }
          ]
        }]);
        let got = managed_entries(&[streaming()], PUBLIC_URL);
        assert_eq!(got, expected);
        // Byte for byte the same in every round.
        assert_eq!(
            serde_json::to_string(&got).unwrap(),
            serde_json::to_string(&managed_entries(&[streaming()], PUBLIC_URL)).unwrap()
        );
    }

    #[test]
    fn unset_tile_fields_are_left_out_never_null() {
        let mut collection = streaming();
        collection.view_mode = VIEW_TABBED_GRID.to_owned();
        let netflix = &mut collection.folders[0];
        netflix.cover_url = None;
        netflix.tile_color = None;
        netflix.tile_shape = "POSTER".to_owned();
        // A row of an unknown kind is left out; a folder without rows too.
        netflix.rows[1].kind = "episode".to_owned();
        collection.folders[1].rows.clear();
        let got = managed_entries(&[collection], PUBLIC_URL);
        assert_eq!(got[0]["viewMode"], "TABBED_GRID");
        let folders = got[0]["folders"].as_array().unwrap();
        assert_eq!(folders.len(), 1, "{got}");
        let folder = folders[0].as_object().unwrap();
        assert!(!folder.contains_key("coverImageUrl"), "{got}");
        assert!(!folder.contains_key("tileColor"), "{got}");
        assert_eq!(folder["tileShape"], "POSTER");
        assert_eq!(folder["sources"].as_array().unwrap().len(), 1);
        // A collection without any served folder is left out.
        let mut empty = streaming();
        for f in &mut empty.folders {
            f.rows.clear();
        }
        assert_eq!(managed_entries(&[empty], PUBLIC_URL), json!([]));
    }

    #[test]
    fn a_folder_with_a_logo_gets_its_tile_picture() {
        let mut collection = streaming();
        let logo = "https://image.tmdb.org/t/p/original/wwemzKWzjKYJFfCeiB57q3r4Bcm.png";
        collection.folders[0].tile_logo = Some(logo.to_owned());
        let got = managed_entries(&[collection.clone()], PUBLIC_URL);
        let netflix = &collection.folders[0];
        assert_eq!(
            got[0]["folders"][0]["coverImageUrl"],
            crate::tile_image::tile_url(
                PUBLIC_URL,
                netflix.id,
                logo,
                netflix.tile_color.as_deref(),
                &netflix.tile_shape
            )
        );
        let url = got[0]["folders"][0]["coverImageUrl"].as_str().unwrap();
        assert!(
            url.starts_with("https://tivio.example/tiles/6f1c2a8e-0000-4000-8000-0000000000a1-")
                && url.ends_with(".png"),
            "{url}"
        );
        // The other folder keeps its own picture.
        assert_eq!(
            got[0]["folders"][1]["coverImageUrl"],
            "https://image.tmdb.org/t/p/original/BEISPIEL-prime-logo.png"
        );
    }

    #[test]
    fn a_folder_serves_its_first_row() {
        let collection = streaming();
        let netflix = &collection.folders[0];
        assert_eq!(netflix.first_row().unwrap().title, "Filme");
        assert_eq!(
            netflix.catalog_id(),
            "tivio-coll-6f1c2a8e-0000-4000-8000-0000000000a1"
        );
        let mut empty = netflix.clone();
        empty.rows.clear();
        assert!(empty.first_row().is_none());
        // A mixed row is a movie catalog and answers both types.
        let mut mixed = netflix.rows[0].clone();
        mixed.kind = "mixed".to_owned();
        assert_eq!(mixed.catalog_type(), Some("movie"));
        assert!(mixed.serves(Kind::Movie) && mixed.serves(Kind::Series));
        assert!(!netflix.rows[1].serves(Kind::Movie));
    }
}
