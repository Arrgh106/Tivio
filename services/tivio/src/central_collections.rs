//! Seasonal collections (`tivio.central_collections`): a titled group of
//! folders that is active inside a yearly window (`MM-DD`, inclusive, may
//! span the year change; no window = always). Each folder of an active
//! collection is one catalog of the add-on manifest (`tivio-coll-<folder
//! id>`), served only while Root's switch "Infos liefern" is on.
//!
//! A folder page is built from the folder's source (its rule, a TMDB
//! discover query stored as JSON, or a list kept elsewhere) and two lists of
//! Stremio ids: `include` titles come first, in their order; the source's
//! titles follow without the `exclude` titles and without anything already
//! listed. The folder's filters apply to the source's titles only, never to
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

/// The first part of a folder's catalog id.
pub const FOLDER_PREFIX: &str = "tivio-coll-";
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
    pub folders: Vec<Folder>,
}

/// One folder (`tivio.central_collection_folders`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Folder {
    pub id: Uuid,
    pub collection_id: Uuid,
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

impl Folder {
    fn kind(&self) -> Option<RowKind> {
        RowKind::parse(&self.kind)
    }

    /// The `type` of the folder's catalog (a mixed folder's is `movie`).
    fn catalog_type(&self) -> Option<&'static str> {
        self.kind().map(RowKind::catalog_type)
    }

    /// The folder's catalog id in the manifest.
    pub fn catalog_id(&self) -> String {
        format!("{FOLDER_PREFIX}{}", self.id)
    }

    /// The folder's source: a list when one is stored; else the TMDB source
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

    /// The folder's filters (`{}` = none); they apply to the source's titles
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
/// order, with their folders in `position` order.
pub async fn active(db: &PgPool, today: Date) -> Result<Vec<Collection>, sqlx::Error> {
    let collections: Vec<CollectionRow> = sqlx::query_as(
        "SELECT id, title, backdrop_url, window_start, window_end, position, enabled
           FROM tivio.central_collections WHERE enabled ORDER BY position, id",
    )
    .fetch_all(db)
    .await?;
    let active: Vec<CollectionRow> = collections
        .into_iter()
        .filter(|c| in_window(c.window_start.as_deref(), c.window_end.as_deref(), today))
        .collect();
    let ids: Vec<Uuid> = active.iter().map(|c| c.id).collect();
    let folders: Vec<Folder> = sqlx::query_as(
        "SELECT id, collection_id, title, kind, rule, include, exclude, position, source, filters
           FROM tivio.central_collection_folders
          WHERE collection_id = ANY($1) ORDER BY position, id",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?;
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
        })
        .collect())
}

/// The manifest entries of the folders of the active collections (type of
/// the folder, name = folder title, only `skip`).
pub async fn manifest_catalogs(state: &AppState) -> Vec<Value> {
    let collections = match active(&state.db, today(state)).await {
        Ok(collections) => collections,
        Err(_) => {
            tracing::warn!(error = "database", "Katalog: Sammlungen nicht lesbar");
            return Vec::new();
        }
    };
    collections
        .iter()
        .flat_map(|c| &c.folders)
        .filter_map(|f| Some((f, f.catalog_type()?)))
        .map(|(f, kind)| {
            json!({
                "type": kind,
                "id": f.catalog_id(),
                "name": f.title,
                "extra": [{"name": "skip"}],
            })
        })
        .collect()
}

/// The folder `id` of an active collection, when it serves `kind` (a mixed
/// folder serves either).
pub async fn active_folder(
    state: &AppState,
    id: Uuid,
    kind: Kind,
) -> Result<Option<Folder>, sqlx::Error> {
    Ok(active(&state.db, today(state))
        .await?
        .into_iter()
        .flat_map(|c| c.folders)
        .find(|f| f.id == id && f.kind().is_some_and(|k| k.serves(kind))))
}

/// The profile entries for `collections` in the shape of
/// [`crate::collections_model`]: ids `tivio-<id>`, poster tiles, each
/// folder with its catalog of the Tivio add-on as its one source. Folders of
/// an unknown kind are left out, and so are collections without folders.
pub fn managed_entries(collections: &[Collection]) -> Value {
    let entries: Vec<model::Collection> = collections
        .iter()
        .filter_map(|c| {
            let folders: Vec<model::Folder> = c
                .folders
                .iter()
                .filter_map(|f| Some((f, f.catalog_type()?)))
                .map(|(f, kind)| {
                    let source =
                        model::Source::addon(crate::addon::ADDON_ID, kind, &f.catalog_id());
                    let mut folder = model::Folder::new(&f.title, "POSTER", vec![source]);
                    folder.id = format!("{MANAGED_PREFIX}{}", f.id);
                    folder
                })
                .collect();
            if folders.is_empty() {
                return None;
            }
            let mut entry = model::Collection::new(&c.title, folders);
            entry.id = format!("{MANAGED_PREFIX}{}", c.id);
            entry.set_backdrop(c.backdrop_url.clone());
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
/// never overwrites a newer one.
pub async fn deliver(db: &PgPool, today: Date) -> Result<u32, Error> {
    let managed = if serving_catalogs(db).await? {
        managed_entries(&active(db, today).await?)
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
    deliver(&state.db, today(state)).await
}

/// Drops the cached pages of a folder (also the last good ones): called
/// when Root changes or deletes the folder.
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

/// Titles of a whole folder: the included ones, then the rule's result.
const MAX_TITLES: usize = 300;
/// Included titles taken into account (the rest is ignored; saving a folder
/// refuses more).
const MAX_INCLUDE: usize = 100;

/// One page (100 titles, from `skip`) of a folder as `{"metas": [...]}`.
/// The folder is one ordered list (see [`page_at`]); `skip` counts into it,
/// so a page is exactly `[skip, skip + 100)`, empty past the end.
pub async fn page(state: &AppState, folder: &Folder, skip: u32, lang: &str) -> Value {
    page_at(state, folder, skip, lang, Instant::now()).await
}

/// [`page`] at the time `now`. The folder is at most [`MAX_TITLES`] titles:
/// the included ones in their order, then the source's titles (passing the
/// folder's filters, at most `limit` of them) without excluded titles and
/// without duplicates, built lazily and kept as described in
/// [`crate::catalog_list`] (an included title that cannot be looked up
/// fails the build: the last list is served, else the empty one). A source
/// or filters that cannot be read, and filters no title can pass, leave
/// the included titles only.
pub async fn page_at(
    state: &AppState,
    folder: &Folder,
    skip: u32,
    lang: &str,
    now: Instant,
) -> Value {
    let Some(row_kind) = folder.kind() else {
        return catalog::empty();
    };
    let (source, filters, readable) = match (folder.home_source(), folder.home_filters()) {
        (Ok(source), Ok(filters)) => (source, filters, true),
        _ => {
            tracing::warn!(folder = %folder.id, "Sammlung: Quelle oder Filter des Ordners nicht lesbar");
            let none = home_source::Filters::default();
            (home_source::Source::of_folder(&folder.rule), none, false)
        }
    };
    let included = distinct(&folder.include).len();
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
            let mut tmdb = Source::Discover(query_of(&folder.rule));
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
                    folder.rule.clone(),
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
                    json!([folder.rule, filters.to_json()]),
                )
            }
        }
    };
    let key: crate::catalog_list::ListKey = (
        cache_name(folder.id),
        folder.kind.clone(),
        "folder".to_owned(),
        json!([part, folder.include, folder.exclude]).to_string(),
        0,
        String::new(),
        lang.to_owned(),
    );
    let spec = crate::catalog_list::Spec {
        origin,
        check,
        lang,
        max,
        include: &folder.include,
        exclude: &folder.exclude,
    };
    // Owned: a rebuild may run in the background ([`crate::catalog_list`]).
    let (owned_state, owned_folder, owned_lang) = (state.clone(), folder.clone(), lang.to_owned());
    crate::catalog_list::page(state, key, &spec, skip as usize, now, move || async move {
        included_items(&owned_state, &owned_folder, row_kind, &owned_lang, now).await
    })
    .await
}

/// The first page of every folder of the active collections (see
/// [`catalog::warm_up`]); the number of folders.
pub(crate) async fn warm_up(state: &AppState, lang: &str) -> u32 {
    let collections = match active(&state.db, today(state)).await {
        Ok(collections) => collections,
        Err(_) => {
            tracing::warn!(error = "database", "Sammlungen nicht lesbar");
            return 0;
        }
    };
    let mut count = 0;
    for folder in collections.iter().flat_map(|c| &c.folders) {
        page(state, folder, 0, lang).await;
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
/// in a mixed folder the movie of that id, else the series.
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
/// out); any failure fails the folder's build: a list without an included
/// title would be wrong.
async fn included_items(
    state: &AppState,
    folder: &Folder,
    kind: RowKind,
    lang: &str,
    now: Instant,
) -> Result<Vec<Item>, TmdbError> {
    use futures_util::StreamExt;
    let lookups = futures_util::stream::iter(
        distinct(&folder.include)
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
