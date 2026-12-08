//! The collections JSON of a Nuvio profile (`collections.collections_json`,
//! read and written whole through `sync_pull_collections` /
//! `sync_push_collections`).
//!
//! The shape follows the public Nuvio clients: the account dashboard's
//! collection helpers (normalise/validate/import, `lib/collections`) and the
//! Kotlin models of NuvioMobile (`CollectionModels.kt`) and NuvioTV
//! (`domain/model/Collection.kt`):
//!
//! ```text
//! [{ id, title, backdropImageUrl?, focusGlowEnabled, pinToTop, viewMode, showAllTab,
//!    folders: [{ id, title, coverImageUrl?, tileShape, hideTitle, focusGifEnabled, …,
//!                sources: [Source], catalogSources: [{addonId, type, catalogId, genre?}] }] }]
//! Source = {provider: "addon", addonId, type, catalogId, genre?}
//!        | {provider: "tmdb", tmdbSourceType, title, tmdbId, mediaType, sortBy, filters}
//!        | {provider: "trakt", title, traktListId, mediaType, sortBy, sortHow}
//! ```
//!
//! `catalogSources` is the older add-on-only list; the clients use `sources`
//! when present and fall back to it. Tivio edits only the fields named here.
//! Everything else – fields of newer app versions included – is kept as it
//! was read (`extra`), so a save never drops data.

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Largest accepted import file.
pub const IMPORT_MAX_BYTES: usize = 1024 * 1024;

/// `tmdbSourceType` values the clients know.
pub const TMDB_SOURCE_TYPES: &[&str] = &[
    "LIST",
    "COLLECTION",
    "COMPANY",
    "NETWORK",
    "DISCOVER",
    "PERSON",
    "DIRECTOR",
];
/// `tileShape` values the dashboard writes.
pub const TILE_SHAPES: &[&str] = &["POSTER", "LANDSCAPE", "SQUARE"];

/// A collection: a browsing row with folders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    #[serde(default, deserialize_with = "lenient_string")]
    pub id: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub title: String,
    /// `null` reads as no folders (the clients tolerate it as well).
    #[serde(default, deserialize_with = "lenient_folders")]
    pub folders: Vec<Folder>,
    /// Every other field, unchanged (`backdropImageUrl`, `viewMode`, …).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A folder of a collection with its sources.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    #[serde(default, deserialize_with = "lenient_string")]
    pub id: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<Source>>,
    /// Every other field, unchanged (`catalogSources`, `tileShape`, …).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One source of a folder, kept exactly as it was read – normally an
/// object; anything else is carried along unchanged (not shown, no fields).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Source(pub Value);

/// What a source draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Addon,
    Tmdb,
    Trakt,
}

/// `"abc"` stays, numbers become their text, `null` the empty string (the
/// clients read ids and titles with `String(…)` as well).
fn lenient_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    match Value::deserialize(d)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(de::Error::custom("expected a string")),
    }
}

fn lenient_folders<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Folder>, D::Error> {
    Ok(Option::<Vec<Folder>>::deserialize(d)?.unwrap_or_default())
}

fn text(map: &Map<String, Value>, key: &str) -> String {
    match map.get(key) {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// The last group of digits in `value` as a positive id (the dashboard's
/// `traktListId` / `tmdbId` reading).
fn numeric_id(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64().filter(|&n| n > 0),
        Value::String(s) => last_digits(s),
        _ => None,
    }
}

fn last_digits(s: &str) -> Option<u64> {
    s.split(|c: char| !c.is_ascii_digit())
        .rfind(|part| !part.is_empty())
        .and_then(|d| d.parse().ok())
        .filter(|&n| n > 0)
}

impl Source {
    pub fn provider(&self) -> Provider {
        match self.text("provider").to_ascii_lowercase().as_str() {
            "tmdb" => Provider::Tmdb,
            "trakt" => Provider::Trakt,
            _ => Provider::Addon,
        }
    }

    /// A field as trimmed text (empty when missing).
    pub fn text(&self, key: &str) -> String {
        match &self.0 {
            Value::Object(map) => text(map, key),
            _ => String::new(),
        }
    }

    /// A regular source (an object); anything else is only carried along.
    pub fn is_object(&self) -> bool {
        self.0.is_object()
    }

    pub fn tmdb_id(&self) -> Option<u64> {
        numeric_id(self.0.get("tmdbId"))
    }

    pub fn trakt_list_id(&self) -> Option<u64> {
        numeric_id(self.0.get("traktListId"))
    }

    /// The `catalogSources` entry of an add-on source.
    fn catalog_entry(&self) -> Option<Value> {
        if self.provider() != Provider::Addon {
            return None;
        }
        let (addon, kind, catalog) = (
            self.text("addonId"),
            self.text("type"),
            self.text("catalogId"),
        );
        if addon.is_empty() || kind.is_empty() || catalog.is_empty() {
            return None;
        }
        let mut entry = json!({"addonId": addon, "type": kind, "catalogId": catalog});
        let genre = self.text("genre");
        if !genre.is_empty() {
            entry["genre"] = json!(genre);
        }
        Some(entry)
    }

    /// An installed add-on's catalog.
    pub fn addon(addon_id: &str, kind: &str, catalog_id: &str) -> Source {
        Source::from_value(json!({
            "provider": "addon",
            "addonId": addon_id,
            "type": kind,
            "catalogId": catalog_id,
        }))
    }

    /// The same source with `title` (a Tivio collection row's title, shown
    /// by the apps above the row; `catalogSources` never carries it).
    pub fn with_title(mut self, title: &str) -> Source {
        if let Value::Object(map) = &mut self.0 {
            map.insert("title".into(), json!(title));
        }
        self
    }

    /// A TMDB feed, normalised like the dashboard saves it: networks are
    /// series, lists and movie collections are movies in their own order.
    pub fn tmdb(source_type: &str, id: Option<u64>, media: &str, title: &str) -> Source {
        let media = match source_type {
            "NETWORK" => "TV",
            "LIST" | "COLLECTION" => "MOVIE",
            _ if media == "TV" => "TV",
            _ => "MOVIE",
        };
        let sort = match source_type {
            "LIST" | "COLLECTION" => "original",
            _ => "popularity.desc",
        };
        let title = if title.is_empty() {
            tmdb_default_title(source_type)
        } else {
            title
        };
        Source::from_value(json!({
            "provider": "tmdb",
            "tmdbSourceType": source_type,
            "title": title,
            "tmdbId": id,
            "mediaType": media,
            "sortBy": sort,
            "filters": {},
        }))
    }

    /// A public Trakt list.
    pub fn trakt(list_id: u64, media: &str, title: &str) -> Source {
        let title = if title.is_empty() {
            format!("Trakt List {list_id}")
        } else {
            title.to_owned()
        };
        Source::from_value(json!({
            "provider": "trakt",
            "title": title,
            "traktListId": list_id,
            "mediaType": if media == "TV" { "TV" } else { "MOVIE" },
            "sortBy": "rank",
            "sortHow": "asc",
        }))
    }

    fn from_value(value: Value) -> Source {
        debug_assert!(value.is_object());
        Source(value)
    }
}

/// The dashboard's default titles of TMDB sources (stored data, so not
/// translated).
fn tmdb_default_title(source_type: &str) -> &'static str {
    match source_type {
        "LIST" => "TMDB List",
        "COLLECTION" => "TMDB Movie Collection",
        "COMPANY" => "Production",
        "NETWORK" => "Network",
        "PERSON" => "Person Credits",
        "DIRECTOR" => "Director Credits",
        _ => "TMDB Discover",
    }
}

impl Folder {
    /// A new folder as the dashboard creates it.
    pub fn new(title: &str, tile_shape: &str, sources: Vec<Source>) -> Folder {
        let mut folder = Folder {
            id: new_id("folder"),
            title: title.to_owned(),
            sources: None,
            extra: Map::new(),
        };
        folder.set_tile_shape(tile_shape);
        folder.extra.insert("hideTitle".into(), json!(false));
        folder.extra.insert("focusGifEnabled".into(), json!(false));
        folder.set_sources(sources);
        folder
    }

    /// The sources the apps use: `sources`, else the older `catalogSources`.
    pub fn effective_sources(&self) -> Vec<Source> {
        if let Some(sources) = &self.sources {
            return sources.clone();
        }
        match self.extra.get("catalogSources") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_object())
                .map(|item| {
                    let mut source = Map::new();
                    source.insert("provider".into(), json!("addon"));
                    for (k, v) in item {
                        source.insert(k.clone(), v.clone());
                    }
                    Source(Value::Object(source))
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn source_count(&self) -> usize {
        match (&self.sources, self.extra.get("catalogSources")) {
            (Some(sources), _) => sources.len(),
            (None, Some(Value::Array(items))) => items.len(),
            _ => 0,
        }
    }

    /// Replaces the sources; `catalogSources` follows as the dashboard
    /// derives it (the add-on sources only).
    pub fn set_sources(&mut self, sources: Vec<Source>) {
        let catalog: Vec<Value> = sources.iter().filter_map(Source::catalog_entry).collect();
        self.extra
            .insert("catalogSources".into(), Value::Array(catalog));
        self.sources = Some(sources);
    }

    /// `coverImageUrl` (empty when unset).
    pub fn cover(&self) -> String {
        text(&self.extra, "coverImageUrl")
    }

    pub fn set_cover(&mut self, url: Option<String>) {
        set_optional(&mut self.extra, "coverImageUrl", url);
    }

    /// `tileColor` (`#RRGGBB`; empty when unset).
    pub fn tile_color(&self) -> String {
        text(&self.extra, "tileColor")
    }

    /// Sets `tileColor`; `None` or empty removes the field (never `null`).
    pub fn set_tile_color(&mut self, color: Option<String>) {
        set_optional(&mut self.extra, "tileColor", color);
    }

    /// The tile shape as the dashboard reads it (`LANDSCAPE` when unknown).
    pub fn tile_shape(&self) -> &'static str {
        normalise_tile_shape(&text(&self.extra, "tileShape")).unwrap_or("LANDSCAPE")
    }

    /// Sets the shape, keeping the stored spelling when it means the same.
    pub fn set_tile_shape(&mut self, shape: &str) {
        let stored = text(&self.extra, "tileShape");
        if !stored.is_empty() && normalise_tile_shape(&stored) == Some(shape) {
            return;
        }
        self.extra.insert("tileShape".into(), json!(shape));
    }
}

/// The dashboard's tile shape aliases (`poster`, `wide`, …).
fn normalise_tile_shape(value: &str) -> Option<&'static str> {
    match value {
        "POSTER" | "poster" => Some("POSTER"),
        "LANDSCAPE" | "landscape" | "wide" => Some("LANDSCAPE"),
        "SQUARE" | "square" => Some("SQUARE"),
        _ => None,
    }
}

impl Collection {
    /// A new collection as the dashboard creates it.
    pub fn new(title: &str, folders: Vec<Folder>) -> Collection {
        let mut extra = Map::new();
        extra.insert("focusGlowEnabled".into(), json!(false));
        extra.insert("pinToTop".into(), json!(false));
        extra.insert("viewMode".into(), json!("TABBED_GRID"));
        extra.insert("showAllTab".into(), json!(true));
        Collection {
            id: new_id("collection"),
            title: title.to_owned(),
            folders,
            extra,
        }
    }

    pub fn source_count(&self) -> usize {
        self.folders.iter().map(Folder::source_count).sum()
    }

    /// `backdropImageUrl` (empty when unset).
    pub fn backdrop(&self) -> String {
        text(&self.extra, "backdropImageUrl")
    }

    pub fn set_backdrop(&mut self, url: Option<String>) {
        set_optional(&mut self.extra, "backdropImageUrl", url);
    }

    pub fn view_mode(&self) -> String {
        let mode = text(&self.extra, "viewMode");
        if mode.is_empty() {
            "TABBED_GRID".to_owned()
        } else {
            mode
        }
    }

    pub fn set_view_mode(&mut self, mode: &str) {
        self.extra.insert("viewMode".into(), json!(mode));
    }

    pub fn pinned(&self) -> bool {
        self.extra.get("pinToTop") == Some(&Value::Bool(true))
    }
}

/// Empty or missing values are not stored (as in the dashboard).
fn set_optional(map: &mut Map<String, Value>, key: &str, value: Option<String>) {
    match value {
        Some(v) if !v.is_empty() => {
            map.insert(key.to_owned(), json!(v));
        }
        _ => {
            map.remove(key);
        }
    }
}

/// `prefix-` and 8 hex digits, like the dashboard's ids.
pub fn new_id(prefix: &str) -> String {
    let uuid = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &uuid[..8])
}

/// Totals over all collections: (collections, folders, sources).
pub fn totals(collections: &[Collection]) -> (usize, usize, usize) {
    (
        collections.len(),
        collections.iter().map(|c| c.folders.len()).sum(),
        collections.iter().map(Collection::source_count).sum(),
    )
}

/// Short hash of the stored JSON. Forms carry it; a write is refused when
/// the collections changed in between (an app synced meanwhile).
pub fn fingerprint(collections_json: &Value) -> String {
    let text = serde_json::to_string(collections_json).unwrap_or_default();
    hex::encode(&Sha256::digest(text.as_bytes())[..12])
}

/// Reads stored collections leniently (as the clients do); `None` when the
/// value is not a list of collection objects.
pub fn read_stored(value: &Value) -> Option<Vec<Collection>> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::Array(_) => serde_json::from_value(value.clone()).ok(),
        _ => None,
    }
}

/// The JSON to push.
pub fn to_value(collections: &[Collection]) -> Value {
    serde_json::to_value(collections).expect("collections serialise")
}

/// Why an import file was refused. Positions count from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// Not UTF-8 or not JSON.
    NotJson,
    /// JSON, but not an array.
    NotArray,
    /// An empty array.
    Empty,
    /// A field is missing or invalid at `at`.
    Invalid { at: Position, problem: Problem },
}

/// Where in the file a problem is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub collection: usize,
    pub folder: Option<usize>,
    pub source: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NotObject,
    Id,
    Title,
    Folders,
    Sources,
    TileShape,
    TmdbType,
    TraktId,
    Catalog,
}

/// Checks an import file like the dashboard's import does (required ids,
/// titles, folder and source fields) and reads it. The collections are
/// taken as they are – no field is added, changed or dropped.
pub fn parse_import(bytes: &[u8]) -> Result<Vec<Collection>, ImportError> {
    let text = std::str::from_utf8(bytes).map_err(|_| ImportError::NotJson)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(text).map_err(|_| ImportError::NotJson)?;
    let Value::Array(items) = &value else {
        return Err(ImportError::NotArray);
    };
    if items.is_empty() {
        return Err(ImportError::Empty);
    }
    for (c, item) in items.iter().enumerate() {
        check_collection(item, c + 1)?;
    }
    serde_json::from_value(value).map_err(|_| ImportError::NotJson)
}

fn check_collection(item: &Value, collection: usize) -> Result<(), ImportError> {
    let at = Position {
        collection,
        folder: None,
        source: None,
    };
    let fail = |problem| Err(ImportError::Invalid { at, problem });
    let Value::Object(map) = item else {
        return fail(Problem::NotObject);
    };
    if !is_text(map.get("id")) {
        return fail(Problem::Id);
    }
    if !is_text(map.get("title")) {
        return fail(Problem::Title);
    }
    let Some(Value::Array(folders)) = map.get("folders") else {
        return fail(Problem::Folders);
    };
    for (f, folder) in folders.iter().enumerate() {
        check_folder(
            folder,
            Position {
                folder: Some(f + 1),
                ..at
            },
        )?;
    }
    Ok(())
}

fn check_folder(item: &Value, at: Position) -> Result<(), ImportError> {
    let fail = |problem| Err(ImportError::Invalid { at, problem });
    let Value::Object(map) = item else {
        return fail(Problem::NotObject);
    };
    if !is_text(map.get("id")) {
        return fail(Problem::Id);
    }
    if !is_text(map.get("title")) {
        return fail(Problem::Title);
    }
    match map.get("tileShape") {
        None | Some(Value::Null) => {}
        Some(Value::String(s))
            if s.trim().is_empty() || normalise_tile_shape(s.trim()).is_some() => {}
        Some(_) => return fail(Problem::TileShape),
    }
    let sources = match (map.get("sources"), map.get("catalogSources")) {
        (Some(Value::Array(s)), _) => s,
        (None | Some(Value::Null), Some(Value::Array(s))) => s,
        _ => return fail(Problem::Sources),
    };
    for (s, source) in sources.iter().enumerate() {
        check_source(
            source,
            Position {
                source: Some(s + 1),
                ..at
            },
        )?;
    }
    Ok(())
}

fn check_source(item: &Value, at: Position) -> Result<(), ImportError> {
    let fail = |problem| Err(ImportError::Invalid { at, problem });
    let Value::Object(map) = item else {
        return fail(Problem::NotObject);
    };
    let source = Source(Value::Object(map.clone()));
    match source.provider() {
        Provider::Tmdb => {
            let mut kind = source.text("tmdbSourceType");
            if kind.is_empty() {
                kind = source.text("sourceType");
            }
            if !TMDB_SOURCE_TYPES.contains(&kind.to_ascii_uppercase().as_str()) {
                return fail(Problem::TmdbType);
            }
        }
        Provider::Trakt => {
            if source.trakt_list_id().is_none() {
                return fail(Problem::TraktId);
            }
        }
        Provider::Addon => {
            if source.catalog_entry().is_none() {
                return fail(Problem::Catalog);
            }
        }
    }
    Ok(())
}

fn is_text(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Number(_)) => true,
        _ => false,
    }
}

/// A Trakt list id: the number itself, or a `trakt.tv` list URL whose
/// segment after `lists/` starts with it (`…/lists/123456-name`).
pub fn parse_trakt_list(input: &str) -> Option<u64> {
    let input = input.trim();
    if !input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()) {
        return input.parse().ok().filter(|&n| n > 0);
    }
    let url = url::Url::parse(input).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(url.scheme(), "http" | "https")
        || !(host == "trakt.tv" || host.ends_with(".trakt.tv"))
    {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.collect();
    let i = segments.iter().position(|s| *s == "lists")?;
    leading_digits(segments.get(i + 1)?)
}

/// A TMDB id: the number itself, or a `themoviedb.org` URL whose first
/// numeric segment carries it (`/list/8204859-oscars`, `/network/213`).
pub fn parse_tmdb_id(input: &str) -> Option<u64> {
    let input = input.trim();
    if !input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()) {
        return input.parse().ok().filter(|&n| n > 0);
    }
    let url = url::Url::parse(input).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(url.scheme(), "http" | "https")
        || !(host == "themoviedb.org" || host.ends_with(".themoviedb.org"))
    {
        return None;
    }
    url.path_segments()?.find_map(leading_digits)
}

fn leading_digits(segment: &str) -> Option<u64> {
    let digits: String = segment.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|&n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!([{
            "id": "c1", "title": "A", "neu": {"tief": [1, null]}, "backdropImageUrl": null,
            "folders": [
                {"id": "f1", "title": "F", "unbekannt": true,
                 "sources": [{"provider": "tmdb", "tmdbSourceType": "LIST", "tmdbId": "12", "x": 1}],
                 "catalogSources": []},
                {"id": 7, "title": "Alt", "catalogSources": [{"addonId": "a", "type": "movie", "catalogId": "c"}]}
            ]
        }])
    }

    #[test]
    fn unknown_fields_survive_a_roundtrip() {
        let collections = read_stored(&sample()).unwrap();
        let mut back = to_value(&collections);
        // Numbers in ids are read as text (as the clients do).
        back[0]["folders"][1]["id"] = json!(7);
        assert_eq!(back, sample());
        assert_eq!(totals(&collections), (1, 2, 2));
    }

    #[test]
    fn null_folders_and_odd_sources_are_read_and_kept() {
        let stored = json!([
            {"id": "a", "title": "A", "folders": null},
            {"id": "b", "title": "B", "folders": [
                {"id": "f", "title": "F", "sources": ["kaputt", 7, {"provider": "trakt", "traktListId": 3}]}
            ]}
        ]);
        let collections = read_stored(&stored).unwrap();
        assert!(collections[0].folders.is_empty());
        let sources = collections[1].folders[0].effective_sources();
        assert_eq!(sources.len(), 3);
        assert!(!sources[0].is_object());
        assert_eq!(sources[0].provider(), Provider::Addon);
        assert_eq!(sources[0].text("title"), "");
        assert_eq!(sources[2].trakt_list_id(), Some(3));
        // The odd entries travel along unchanged.
        let back = to_value(&collections);
        assert_eq!(back[1], stored[1]);
        assert_eq!(back[0]["folders"], json!([]));
        // A source change keeps them; catalogSources only lists add-on objects.
        let mut folder = collections[1].folders[0].clone();
        folder.set_sources(sources);
        let value = serde_json::to_value(&folder).unwrap();
        assert_eq!(value["sources"][0], "kaputt");
        assert_eq!(value["catalogSources"], json!([]));
    }

    #[test]
    fn set_sources_derives_catalog_sources() {
        let mut collections = read_stored(&sample()).unwrap();
        let folder = &mut collections[0].folders[1];
        let mut sources = folder.effective_sources();
        assert_eq!(sources[0].provider(), Provider::Addon);
        sources.push(Source::trakt(5, "TV", ""));
        folder.set_sources(sources);
        let value = serde_json::to_value(&*folder).unwrap();
        assert_eq!(
            value["catalogSources"],
            json!([{"addonId": "a", "type": "movie", "catalogId": "c"}])
        );
        assert_eq!(value["sources"][1]["title"], "Trakt List 5");
        assert_eq!(value["sources"][0]["provider"], "addon");
    }

    #[test]
    fn import_checks_like_the_dashboard() {
        assert_eq!(parse_import(b"nope"), Err(ImportError::NotJson));
        assert_eq!(parse_import(b"{}"), Err(ImportError::NotArray));
        assert_eq!(parse_import(b"[]"), Err(ImportError::Empty));
        let at = |c, f, s| Position {
            collection: c,
            folder: f,
            source: s,
        };
        let cases = [
            (json!([1]), at(1, None, None), Problem::NotObject),
            (
                json!([{"title": "x", "folders": []}]),
                at(1, None, None),
                Problem::Id,
            ),
            (
                json!([{"id": "a", "title": "x"}]),
                at(1, None, None),
                Problem::Folders,
            ),
            (
                json!([{"id": "a", "title": "x", "folders": [{"id": "f", "title": " "}]}]),
                at(1, Some(1), None),
                Problem::Title,
            ),
            (
                json!([{"id": "a", "title": "x", "folders": [{"id": "f", "title": "t"}]}]),
                at(1, Some(1), None),
                Problem::Sources,
            ),
            (
                json!([{"id": "a", "title": "x", "folders": [{"id": "f", "title": "t",
                    "sources": [{"provider": "tmdb", "tmdbSourceType": "NOPE"}]}]}]),
                at(1, Some(1), Some(1)),
                Problem::TmdbType,
            ),
            (
                json!([{"id": "a", "title": "x", "folders": [{"id": "f", "title": "t",
                    "sources": [{"addonId": "a", "type": "movie"}]}]}]),
                at(1, Some(1), Some(1)),
                Problem::Catalog,
            ),
        ];
        for (value, at, problem) in cases {
            assert_eq!(
                parse_import(value.to_string().as_bytes()),
                Err(ImportError::Invalid { at, problem }),
                "{value}"
            );
        }
        let ok = parse_import(sample().to_string().as_bytes()).unwrap();
        assert_eq!(to_value(&ok)[0]["neu"], json!({"tief": [1, null]}));
        // A byte order mark is fine.
        let mut bom = "\u{feff}".as_bytes().to_vec();
        bom.extend_from_slice(sample().to_string().as_bytes());
        assert!(parse_import(&bom).is_ok());
    }

    #[test]
    fn trakt_and_tmdb_ids() {
        assert_eq!(parse_trakt_list("123456"), Some(123456));
        assert_eq!(
            parse_trakt_list("https://trakt.tv/lists/123456"),
            Some(123456)
        );
        assert_eq!(
            parse_trakt_list("https://app.trakt.tv/users/x/lists/42-name?sort=rank"),
            Some(42)
        );
        for bad in [
            "",
            "0",
            "https://trakt.tv/users/x/lists/name-2024",
            "https://evil.example/lists/12",
            "javascript:12",
            "abc",
        ] {
            assert_eq!(parse_trakt_list(bad), None, "{bad}");
        }
        assert_eq!(parse_tmdb_id("213"), Some(213));
        assert_eq!(
            parse_tmdb_id("https://www.themoviedb.org/list/8204859-oscars"),
            Some(8204859)
        );
        assert_eq!(
            parse_tmdb_id("https://www.themoviedb.org/network/213"),
            Some(213)
        );
        assert_eq!(parse_tmdb_id("https://example.org/network/213"), None);
        assert_eq!(parse_tmdb_id(""), None);
    }

    #[test]
    fn new_items_look_like_the_dashboard_s() {
        let id = new_id("collection");
        assert!(id.starts_with("collection-") && id.len() == 19, "{id}");
        let folder = Folder::new("F", "POSTER", vec![Source::addon("a", "movie", "c")]);
        let value = serde_json::to_value(&folder).unwrap();
        assert_eq!(value["tileShape"], "POSTER");
        assert_eq!(value["hideTitle"], false);
        assert_eq!(value["catalogSources"][0]["catalogId"], "c");
        assert_eq!(
            serde_json::to_value(Source::tmdb("NETWORK", Some(213), "MOVIE", "")).unwrap(),
            json!({"provider": "tmdb", "tmdbSourceType": "NETWORK", "title": "Network",
                   "tmdbId": 213, "mediaType": "TV", "sortBy": "popularity.desc", "filters": {}})
        );
        // A stored lowercase shape stays when it means the same.
        let mut folder = read_stored(&json!([{"id": "c", "title": "t", "folders": [
            {"id": "f", "title": "t", "tileShape": "poster"}]}]))
        .unwrap()
        .remove(0)
        .folders
        .remove(0);
        assert_eq!(folder.tile_shape(), "POSTER");
        folder.set_tile_shape("POSTER");
        assert_eq!(folder.extra["tileShape"], "poster");
        folder.set_tile_shape("SQUARE");
        assert_eq!(folder.extra["tileShape"], "SQUARE");
    }

    #[test]
    fn tile_color_view_mode_and_row_title() {
        let source = Source::addon("a", "movie", "c").with_title("Filme");
        let mut folder = Folder::new("F", "LANDSCAPE", vec![source]);
        let value = serde_json::to_value(&folder).unwrap();
        assert_eq!(value["sources"][0]["title"], "Filme");
        // catalogSources is the older form: no title.
        assert_eq!(
            value["catalogSources"],
            json!([{"addonId": "a", "type": "movie", "catalogId": "c"}])
        );
        // Unset: the field is missing, never null.
        assert!(!value.as_object().unwrap().contains_key("tileColor"));
        folder.set_tile_color(Some("#E50914".to_owned()));
        assert_eq!(folder.tile_color(), "#E50914");
        folder.set_tile_color(None);
        assert!(!folder.extra.contains_key("tileColor"));
        folder.set_tile_color(Some(String::new()));
        assert!(!folder.extra.contains_key("tileColor"));
        let mut collection = Collection::new("C", vec![folder]);
        assert_eq!(collection.view_mode(), "TABBED_GRID");
        collection.set_view_mode("HOME");
        assert_eq!(collection.view_mode(), "HOME");
    }

    #[test]
    fn fingerprint_is_stable() {
        assert_eq!(fingerprint(&sample()), fingerprint(&sample()));
        assert_ne!(fingerprint(&sample()), fingerprint(&json!([])));
        assert_eq!(fingerprint(&json!([])).len(), 24);
    }
}
