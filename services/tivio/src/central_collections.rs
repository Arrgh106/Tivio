//! Seasonal collections (`tivio.central_collections`): a titled group of
//! folders that is active inside a yearly window (`MM-DD`, inclusive, may
//! span the year change; no window = always). Each folder of an active
//! collection is one catalog of the add-on manifest (`tivio-coll-<folder
//! id>`), served only with Root's catalogs switch.
//!
//! A folder page is built from the folder's rule (a TMDB discover query
//! stored as JSON) and two lists of Stremio ids: `include` titles come first,
//! in their order; the rule's result follows without the `exclude` titles
//! and without anything already listed. The rule's pages and the last good
//! state use the cache of [`crate::catalog`] (3 h, last good 7 days); a TMDB
//! failure gives `{"metas": []}`, never an error status.

use std::time::Instant;

use jiff::civil::Date;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::AppState;
use crate::catalog::{self, PageKey};
use crate::tmdb_discover::{self as discover, DiscoverQuery, Item, Kind, Source, TmdbError};

/// The first part of a folder's catalog id.
pub const FOLDER_PREFIX: &str = "tivio-coll-";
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
    /// `movie` or `series`.
    pub kind: String,
    /// A [`DiscoverQuery`] as JSON.
    pub rule: Value,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub position: i32,
}

impl Folder {
    fn kind(&self) -> Option<Kind> {
        match self.kind.as_str() {
            "movie" => Some(Kind::Movie),
            "series" => Some(Kind::Series),
            _ => None,
        }
    }

    /// The folder's catalog id in the manifest.
    pub fn catalog_id(&self) -> String {
        format!("{FOLDER_PREFIX}{}", self.id)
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
        "SELECT id, collection_id, title, kind, rule, include, exclude, position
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
        .filter(|f| f.kind().is_some())
        .map(|f| {
            json!({
                "type": f.kind,
                "id": f.catalog_id(),
                "name": f.title,
                "extra": [{"name": "skip"}],
            })
        })
        .collect()
}

/// The folder `id` of an active collection, when it is of `kind`.
pub async fn active_folder(
    state: &AppState,
    id: Uuid,
    kind: Kind,
) -> Result<Option<Folder>, sqlx::Error> {
    Ok(active(&state.db, today(state))
        .await?
        .into_iter()
        .flat_map(|c| c.folders)
        .find(|f| f.id == id && f.kind == kind.as_stremio()))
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
    }
}

/// One page (100 titles, from `skip`) of a folder as `{"metas": [...]}`.
/// The included titles come with the first page (`skip` 0) and are not
/// counted in the rule's `skip` of the later ones.
pub async fn page(state: &AppState, folder: &Folder, skip: u32, lang: &str) -> Value {
    page_at(state, folder, skip, lang, Instant::now()).await
}

/// [`page`] at the time `now`.
pub async fn page_at(
    state: &AppState,
    folder: &Folder,
    skip: u32,
    lang: &str,
    now: Instant,
) -> Value {
    let Some(kind) = folder.kind() else {
        return catalog::empty();
    };
    let first = skip == 0;
    // The apps count the included titles in their `skip`.
    let included = u32::try_from(distinct(&folder.include).len()).unwrap_or(u32::MAX);
    let rule_skip = skip.saturating_sub(included);
    // TMDB pages hold 20 titles; a skip between two of them rounds down.
    let rule_skip = rule_skip / catalog::TMDB_PAGE_SIZE * catalog::TMDB_PAGE_SIZE;
    if rule_skip / catalog::TMDB_PAGE_SIZE + 1 > discover::MAX_PAGE {
        return catalog::empty();
    }
    let key: PageKey = (
        cache_name(folder.id),
        folder.kind.clone(),
        if first { "folder-first" } else { "folder" }.to_owned(),
        json!([folder.rule, folder.include, folder.exclude]).to_string(),
        rule_skip,
        String::new(),
        lang.to_owned(),
    );
    catalog::cached_page(
        key,
        now,
        &cache_name(folder.id),
        fetch_page(state, folder, kind, rule_skip, first, lang),
    )
    .await
}

/// The ids once each, in order.
fn distinct(ids: &[String]) -> Vec<&str> {
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .map(String::as_str)
        .filter(|id| seen.insert(*id))
        .collect()
}

/// Asks TMDB; `true` when every id lookup (of the page and of the included
/// titles) was conclusive.
async fn fetch_page(
    state: &AppState,
    folder: &Folder,
    kind: Kind,
    rule_skip: u32,
    first: bool,
    lang: &str,
) -> Result<(Value, bool), TmdbError> {
    let source = Source::Discover(query_of(&folder.rule));
    let found = catalog::fetch_items(state, kind, &source, rule_skip, lang).await?;
    let mut conclusive = true;
    let mut included: Vec<Item> = Vec::new();
    if first {
        let lookups = futures_util::stream::iter(
            distinct(&folder.include)
                .into_iter()
                .map(|id| discover::item_of_stremio_id(state, kind, id, lang))
                .collect::<Vec<_>>(),
        )
        .buffered(MAX_CONCURRENT);
        use futures_util::StreamExt;
        for lookup in lookups.collect::<Vec<_>>().await {
            match lookup {
                Ok(Some(item)) => included.push(item),
                // TMDB does not know the title: it is left out.
                Ok(None) => {}
                // The key does not work: nothing can be served.
                Err(TmdbError::Unauthorized) => return Err(TmdbError::Unauthorized),
                // Left out for now; the page is not kept.
                Err(_) => conclusive = false,
            }
        }
    }
    let included_count = included.len();
    let mut items = included;
    items.extend(found);
    let (ids, ids_conclusive) = discover::stremio_ids_checked(state, &items).await;
    conclusive &= ids_conclusive;

    let listed = |id: &str| folder.include.iter().any(|i| i == id);
    let excluded = |id: &str| folder.exclude.iter().any(|e| e == id);
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_tmdb = std::collections::HashSet::new();
    let metas: Vec<Value> = items
        .iter()
        .zip(&ids)
        .enumerate()
        .filter(|(i, (item, id))| {
            let by_tmdb = format!("tmdb:{}", item.tmdb);
            let from_rule = *i >= included_count;
            // The rule's titles give way to the included and excluded ones.
            if from_rule && (excluded(id) || excluded(&by_tmdb)) {
                return false;
            }
            if from_rule && !first && (listed(id) || listed(&by_tmdb)) {
                return false;
            }
            seen_ids.insert((*id).clone()) && seen_tmdb.insert(item.tmdb)
        })
        .map(|(_, (item, id))| catalog::meta_preview(item, id))
        .collect();
    Ok((json!({ "metas": metas }), conclusive))
}
