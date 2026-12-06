//! `/manage/sammlungen?profil=N`: the collections of a profile (Nuvio
//! dashboard section "Collections").
//!
//! The collections are one JSON document per profile. Reading:
//! `sync_pull_collections {p_profile_id}` → `[{profile_id, collections_json,
//! updated_at}]`; writing: always the complete document through
//! `sync_push_collections {p_profile_id, p_collections_json}`, as the
//! dashboard does – with the user's own access token. Every form carries a
//! fingerprint of the document it was rendered from (`stand`); a write on a
//! changed document is refused (`409`), so an app's sync in between is never
//! overwritten.
//!
//! The document is read into [`crate::collections_model`], which keeps every
//! field Tivio does not edit. Sources only store references: Tivio never
//! fetches TMDB or Trakt here. Add-on catalogs come from the manifests of
//! the profile's installed add-ons (fetched like on the add-on page).
//!
//! Import: a JSON file (at most 1 MB) is checked like the dashboard's import
//! and shown with its counts; only the confirmation replaces the profile's
//! collections (ruling R41).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Multipart, Path};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::layout::{self, Nav};
use super::sync::{self, SyncPage, SyncRequest, UserApi};
use super::sync_list::{self, InstalledAddon};
use crate::AppState;
use crate::collections_model::{
    self as model, Collection, Folder, ImportError, Problem, Provider, Source,
};
use crate::i18n::Texts;
use crate::net::NetPolicy;
use crate::sync_api::SyncError;
use crate::time;

const BASE: &str = "/manage/sammlungen";

/// Whether Tivio manages the collection (`tivio-` id, delivered from Root's
/// page "Sammlungen"): shown read-only, never changed or deleted here, and
/// kept by "delete all" and by an import.
fn managed(id: &str) -> bool {
    id.starts_with(crate::central_collections::MANAGED_PREFIX)
}
const TITLE_MAX_CHARS: usize = 200;
/// Catalog ids and add-on ids of a source.
const REF_MAX_CHARS: usize = 300;
/// Manifests fetched for the catalog choice.
const MAX_ADDONS: usize = 20;
/// Folder chips shown per collection in the list.
const CHIPS: usize = 6;
/// The confirmation form sends the checked JSON again (compact, so never
/// much larger than the file was).
const CONFIRM_MAX_BYTES: usize = model::IMPORT_MAX_BYTES + 64 * 1024;

/// The dashboard's TMDB presets (slug, title, type, id, media type).
const PRESETS: &[(&str, &str, &str, u64, &str)] = &[
    ("marvel", "Marvel Studios", "COMPANY", 420, "MOVIE"),
    ("disney", "Walt Disney Pictures", "COMPANY", 2, "MOVIE"),
    ("pixar", "Pixar", "COMPANY", 3, "MOVIE"),
    ("lucasfilm", "Lucasfilm", "COMPANY", 1, "MOVIE"),
    ("warner", "Warner Bros.", "COMPANY", 174, "MOVIE"),
    ("netflix", "Netflix", "NETWORK", 213, "TV"),
    ("hbo", "HBO", "NETWORK", 49, "TV"),
    ("disneyplus", "Disney+", "NETWORK", 2739, "TV"),
    ("prime", "Prime Video", "NETWORK", 1024, "TV"),
    ("hulu", "Hulu", "NETWORK", 453, "TV"),
    ("appletv", "Apple TV+", "NETWORK", 2552, "TV"),
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(BASE, get(|req| handle(req, Op::List)))
        .route(
            &format!("{BASE}/export"),
            get(|req| handle(req, Op::Export)),
        )
        .route(
            &format!("{BASE}/import"),
            post(|req: SyncRequest, upload: Multipart| async move {
                let upload = Upload::read(upload).await;
                handle(req, Op::Import(upload)).await
            }),
        )
        .route(
            &format!("{BASE}/import/bestaetigen"),
            post(|req: SyncRequest, upload: Multipart| async move {
                let upload = Upload::read(upload).await;
                handle(req, Op::ImportConfirm(upload)).await
            }),
        )
        .route(
            &format!("{BASE}/alle-loeschen"),
            post(|req, Form(f): Form<Fields>| handle(req, Op::DeleteAll(f))),
        )
        .route(
            &format!("{BASE}/neu"),
            get(|req| handle(req, Op::New))
                .post(|req, Form(f): Form<Fields>| handle(req, Op::Create(f))),
        )
        .route(
            &format!("{BASE}/{{cid}}"),
            get(|req, Path(cid): Path<String>| handle(req, Op::Edit(cid))),
        )
        .route(
            &format!("{BASE}/{{cid}}/{{action}}"),
            post(
                |req, Path((cid, action)): Path<(String, String)>, Form(f): Form<Fields>| {
                    let op = match action.as_str() {
                        "bearbeiten" => Op::Change(cid, Change::Collection, f),
                        "loeschen" => Op::Change(cid, Change::DeleteCollection, f),
                        "ordner-neu" => Op::Change(cid, Change::AddFolder, f),
                        _ => Op::Missing(Missing::Action),
                    };
                    handle(req, op)
                },
            ),
        )
        .route(
            &format!("{BASE}/{{cid}}/ordner/{{fi}}/{{action}}"),
            post(
                |req,
                 Path((cid, fi, action)): Path<(String, String, String)>,
                 Form(f): Form<Fields>| {
                    let change = match action.as_str() {
                        "bearbeiten" => Some(FolderChange::Edit),
                        "loeschen" => Some(FolderChange::Delete),
                        "hoch" => Some(FolderChange::Up),
                        "runter" => Some(FolderChange::Down),
                        "quelle-neu" => Some(FolderChange::AddSource),
                        _ => None,
                    };
                    let op = match (fi.parse::<usize>(), change) {
                        (Ok(fi), Some(change)) => Op::Change(cid, Change::Folder(fi, change), f),
                        _ => Op::Missing(Missing::Folder),
                    };
                    handle(req, op)
                },
            ),
        )
        .route(
            &format!("{BASE}/{{cid}}/ordner/{{fi}}/quelle/{{si}}/loeschen"),
            post(
                |req,
                 Path((cid, fi, si)): Path<(String, String, String)>,
                 Form(f): Form<Fields>| {
                    let op = match (fi.parse::<usize>(), si.parse::<usize>()) {
                        (Ok(fi), Ok(si)) => Op::Change(cid, Change::DeleteSource(fi, si), f),
                        _ => Op::Missing(Missing::Folder),
                    };
                    handle(req, op)
                },
            ),
        )
}

/// What a request does.
enum Op {
    List,
    Export,
    New,
    Create(Fields),
    Edit(String),
    Change(String, Change, Fields),
    DeleteAll(Fields),
    Import(Upload),
    ImportConfirm(Upload),
    /// Unknown action or index in the path.
    Missing(Missing),
}

/// What an unknown path names.
#[derive(Clone, Copy)]
enum Missing {
    /// An action of a collection that does not exist.
    Action,
    /// A folder or source index that is not a number, or an unknown folder action.
    Folder,
}

/// A change of one collection.
#[derive(Clone, Copy)]
enum Change {
    Collection,
    DeleteCollection,
    AddFolder,
    Folder(usize, FolderChange),
    DeleteSource(usize, usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderChange {
    Edit,
    Delete,
    Up,
    Down,
    AddSource,
}

/// All form fields of the collection pages (each form sends its own).
#[derive(Default, Clone, Deserialize)]
struct Fields {
    #[serde(default)]
    stand: String,
    #[serde(default)]
    vorlage: String,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    titel: String,
    #[serde(default)]
    hintergrund: String,
    #[serde(default)]
    cover: String,
    #[serde(default)]
    kachel: String,
    #[serde(default)]
    art: String,
    #[serde(default)]
    tmdb_typ: String,
    #[serde(default)]
    tmdb_id: String,
    #[serde(default)]
    medium: String,
    #[serde(default)]
    trakt: String,
    #[serde(default)]
    katalog: String,
    #[serde(default)]
    quelle_titel: String,
}

/// A read `multipart/form-data` body.
#[derive(Default)]
struct Upload {
    fields: HashMap<String, String>,
    /// Name and content of the chosen file (`datei`).
    file: Option<(String, Vec<u8>)>,
    /// The file (or a field) was larger than allowed.
    too_large: bool,
    /// The body could not be read as multipart.
    broken: bool,
}

impl Upload {
    async fn read(mut multipart: Multipart) -> Upload {
        let mut upload = Upload::default();
        loop {
            let mut field = match multipart.next_field().await {
                Ok(Some(field)) => field,
                Ok(None) => break,
                Err(_) => {
                    upload.broken = true;
                    break;
                }
            };
            let name = field.name().unwrap_or("").to_owned();
            let file_name = field.file_name().map(str::to_owned);
            let limit = if name == "datei" {
                model::IMPORT_MAX_BYTES
            } else {
                CONFIRM_MAX_BYTES
            };
            let mut bytes = Vec::new();
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => {
                        if bytes.len() + chunk.len() > limit {
                            upload.too_large = true;
                            return upload;
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(_) => {
                        upload.broken = true;
                        return upload;
                    }
                }
            }
            if name == "datei" {
                let file_name = file_name.unwrap_or_default();
                if !file_name.is_empty() || !bytes.is_empty() {
                    upload.file = Some((file_name, bytes));
                }
            } else if let Ok(text) = String::from_utf8(bytes) {
                upload.fields.insert(name, text);
            }
        }
        upload
    }

    fn field(&self, name: &str) -> &str {
        self.fields.get(name).map_or("", String::as_str)
    }
}

/// Runs `op` with the user's gateway access and adds a renewed session cookie.
async fn handle(req: SyncRequest, op: Op) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api).await {
        Ok(ctx) => ctx.run(op).await,
        Err(response) => *response,
    };
    api.finish(response)
}

/// A path segment, percent-encoded (collection ids are free text).
fn segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Everything a request works with: the page frame and the profile's
/// collections as read right now.
struct Ctx<'a> {
    page: SyncPage<'a>,
    state: &'a AppState,
    /// `collections_json` as stored (`[]` without a row).
    raw: Value,
    /// `None`: the stored document is not a list of collections.
    collections: Option<Vec<Collection>>,
    updated: Option<i64>,
    stand: String,
}

impl<'a> Ctx<'a> {
    async fn load(req: &'a SyncRequest, api: &'a UserApi<'a>) -> Result<Ctx<'a>, Box<Response>> {
        let t = req.lang.texts();
        let page = SyncPage::load(req, api, Nav::Collections, t.collections_title).await?;
        let pulled: Value = api
            .rpc(
                "sync_pull_collections",
                json!({"p_profile_id": page.profil}),
            )
            .await
            .map_err(|e| Box::new(page.fail(e)))?;
        let row = match pulled {
            Value::Array(mut rows) if !rows.is_empty() => rows.swap_remove(0),
            Value::Object(row) => Value::Object(row),
            _ => Value::Null,
        };
        // Like the dashboard: anything but an array counts as none.
        let raw = match row.get("collections_json") {
            Some(v @ Value::Array(_)) => v.clone(),
            _ => json!([]),
        };
        let updated = row
            .get("updated_at")
            .and_then(Value::as_str)
            .and_then(time::parse_timestamp);
        Ok(Ctx {
            collections: model::read_stored(&raw),
            stand: model::fingerprint(&raw),
            raw,
            updated,
            state: &req.state,
            page,
        })
    }

    fn t(&self) -> &'static Texts {
        self.page.t()
    }

    fn profil(&self) -> i16 {
        self.page.profil
    }

    fn list_url(&self) -> String {
        format!("{BASE}?profil={}", self.profil())
    }

    fn edit_url(&self, id: &str) -> String {
        format!("{BASE}/{}?profil={}", segment(id), self.profil())
    }

    async fn run(self, op: Op) -> Response {
        let t = self.t();
        // Export, import and deleting all work without reading the stored
        // document: they are the way out of an unreadable one.
        let op = match op {
            Op::Export => return self.export(),
            Op::Import(upload) => return self.import(upload),
            Op::ImportConfirm(upload) => return self.import_confirm(upload).await,
            Op::DeleteAll(fields) => {
                if let Some(response) = self.stale(&fields.stand) {
                    return response;
                }
                // Tivio's own collections stay.
                let kept: Vec<Collection> = self
                    .collections
                    .iter()
                    .flatten()
                    .filter(|c| managed(&c.id))
                    .cloned()
                    .collect();
                return self.push(&kept, self.list_url()).await;
            }
            Op::Missing(missing) => {
                let message = match missing {
                    Missing::Action => t.error_action_unknown,
                    Missing::Folder => t.error_folder_missing,
                };
                return self.page.error_page(StatusCode::NOT_FOUND, message);
            }
            op => op,
        };
        let Some(collections) = self.collections.clone() else {
            let status = match op {
                Op::List => StatusCode::OK,
                _ => StatusCode::BAD_GATEWAY,
            };
            return self.list_page(status, Some(t.error_collections_format));
        };
        match op {
            Op::List => self.list_page(StatusCode::OK, None),
            Op::New => self.new_page(StatusCode::OK, None, None).await,
            Op::Edit(cid) | Op::Change(cid, ..) if managed(&cid) => {
                Redirect::to(&self.list_url()).into_response()
            }
            Op::Edit(cid) => match position(&collections, &cid) {
                Some(ci) => self.edit_page(ci, StatusCode::OK, None, &Kept::None).await,
                None => self
                    .page
                    .error_page(StatusCode::NOT_FOUND, t.error_collection_missing),
            },
            Op::Create(fields) => {
                if let Some(response) = self.stale(&fields.stand) {
                    return response;
                }
                match create(&fields, t) {
                    Ok(collection) => {
                        let back = self.edit_url(&collection.id);
                        let mut all = collections;
                        all.push(collection);
                        self.push(&all, back).await
                    }
                    Err(message) => {
                        self.new_page(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Some(message),
                            Some(&fields),
                        )
                        .await
                    }
                }
            }
            Op::Change(cid, change, fields) => self.change(collections, &cid, change, fields).await,
            Op::Export
            | Op::Import(_)
            | Op::ImportConfirm(_)
            | Op::DeleteAll(_)
            | Op::Missing(_) => unreachable!("handled above"),
        }
    }

    /// `409` with the current state when `stand` is not the document read now.
    fn stale(&self, stand: &str) -> Option<Response> {
        (stand.trim() != self.stand).then(|| {
            self.list_page(
                StatusCode::CONFLICT,
                Some(self.t().error_collections_changed),
            )
        })
    }

    /// Replaces the profile's collections with `collections`, then `303` to `back`.
    async fn push(&self, collections: &[Collection], back: String) -> Response {
        let args = json!({
            "p_profile_id": self.profil(),
            "p_collections_json": model::to_value(collections),
        });
        match self
            .page
            .api
            .rpc::<Value>("sync_push_collections", args)
            .await
        {
            Ok(_) => Redirect::to(&back).into_response(),
            Err(SyncError::Unauthorized) if self.page.api.session_ended() => {
                sync::session_rejected()
            }
            Err(e) => {
                let (status, message) = sync::failure_parts(self.t(), e);
                self.list_page(status, Some(message))
            }
        }
    }

    async fn change(
        &self,
        mut all: Vec<Collection>,
        cid: &str,
        change: Change,
        fields: Fields,
    ) -> Response {
        let t = self.t();
        let Some(ci) = position(&all, cid) else {
            return self
                .page
                .error_page(StatusCode::NOT_FOUND, t.error_collection_missing);
        };
        if let Some(response) = self.stale(&fields.stand) {
            return response;
        }
        let back = self.edit_url(cid);
        let refuse = |message, kept| async move {
            self.edit_page(ci, StatusCode::UNPROCESSABLE_ENTITY, Some(message), &kept)
                .await
        };
        let collection = &mut all[ci];
        match change {
            Change::DeleteCollection => {
                all.remove(ci);
                return self.push(&all, self.list_url()).await;
            }
            Change::Collection => {
                let Some(title) = valid_title(&fields.titel) else {
                    return refuse(t.error_collection_title, Kept::Collection(fields)).await;
                };
                let Ok(backdrop) = artwork(&fields.hintergrund) else {
                    return refuse(t.error_artwork_url, Kept::Collection(fields)).await;
                };
                collection.title = title;
                collection.set_backdrop(backdrop);
            }
            Change::AddFolder => {
                let Some(title) = valid_title(&fields.titel) else {
                    return refuse(t.error_collection_title, Kept::NewFolder(fields)).await;
                };
                collection.folders.push(Folder::new(
                    &title,
                    tile_shape(&fields.kachel),
                    Vec::new(),
                ));
            }
            Change::Folder(fi, folder_change) => {
                if fi >= collection.folders.len() {
                    return self
                        .page
                        .error_page(StatusCode::NOT_FOUND, t.error_folder_missing);
                }
                match folder_change {
                    FolderChange::Delete => {
                        collection.folders.remove(fi);
                    }
                    FolderChange::Up | FolderChange::Down => {
                        let other = match folder_change {
                            FolderChange::Up => fi.checked_sub(1),
                            _ => Some(fi + 1).filter(|&n| n < collection.folders.len()),
                        };
                        let Some(other) = other else {
                            return Redirect::to(&back).into_response();
                        };
                        collection.folders.swap(fi, other);
                    }
                    FolderChange::Edit => {
                        let Some(title) = valid_title(&fields.titel) else {
                            return refuse(t.error_collection_title, Kept::Folder(fi, fields))
                                .await;
                        };
                        let Ok(cover) = artwork(&fields.cover) else {
                            return refuse(t.error_artwork_url, Kept::Folder(fi, fields)).await;
                        };
                        let folder = &mut collection.folders[fi];
                        folder.title = title;
                        folder.set_cover(cover);
                        folder.set_tile_shape(tile_shape(&fields.kachel));
                    }
                    FolderChange::AddSource => {
                        let source = match source_from(&fields, t) {
                            Ok(source) => source,
                            Err(message) => {
                                return refuse(message, Kept::Source(fi, fields)).await;
                            }
                        };
                        let folder = &mut collection.folders[fi];
                        let mut sources = folder.effective_sources();
                        sources.push(source);
                        folder.set_sources(sources);
                    }
                }
            }
            Change::DeleteSource(fi, si) => {
                let Some(folder) = collection.folders.get_mut(fi) else {
                    return self
                        .page
                        .error_page(StatusCode::NOT_FOUND, t.error_folder_missing);
                };
                let mut sources = folder.effective_sources();
                if si >= sources.len() {
                    return self
                        .page
                        .error_page(StatusCode::NOT_FOUND, t.error_folder_missing);
                }
                sources.remove(si);
                folder.set_sources(sources);
            }
        }
        self.push(&all, back).await
    }

    fn export(&self) -> Response {
        let body = serde_json::to_string_pretty(&self.raw).unwrap_or_else(|_| "[]".to_owned());
        let disposition = format!(
            "attachment; filename=\"tivio-sammlungen-profil-{}.json\"",
            self.profil()
        );
        let mut response = (
            [
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response();
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&disposition).expect("ASCII header"),
        );
        response
    }

    /// Step 1: check the file and show what it would replace.
    fn import(&self, upload: Upload) -> Response {
        let t = self.t();
        if upload.too_large {
            return self.list_page(StatusCode::PAYLOAD_TOO_LARGE, Some(t.error_import_size));
        }
        let Some((file_name, bytes)) = upload.file.as_ref().filter(|_| !upload.broken) else {
            return self.list_page(StatusCode::UNPROCESSABLE_ENTITY, Some(t.error_import_file));
        };
        let imported = match model::parse_import(bytes) {
            Ok(imported) => imported,
            Err(e) => {
                let message = import_message(t, &e);
                return self.list_page(StatusCode::UNPROCESSABLE_ENTITY, Some(&message));
            }
        };
        let (collections, folders, sources) = model::totals(&imported);
        let replaces = match self.collections.as_ref().map(Vec::len) {
            None => t.collections_import_replaces_unknown.to_owned(),
            Some(0) => t.collections_import_replaces_none.to_owned(),
            Some(1) => t.collections_import_replaces_one.to_owned(),
            Some(n) => t.collections_import_replaces.replace("{n}", &n.to_string()),
        };
        let file_name: String = file_name
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        let body = layout::render(&ImportTemplate {
            t,
            csrf: &self.page.account.csrf,
            back: self.list_url(),
            action: format!("{BASE}/import/bestaetigen?profil={}", self.profil()),
            file_name,
            collections,
            folders,
            sources,
            replaces,
            data: model::to_value(&imported).to_string(),
            stand: self.stand.clone(),
        });
        self.page.frame(StatusCode::OK, body)
    }

    /// Step 2: replace the collections with the confirmed data.
    async fn import_confirm(&self, upload: Upload) -> Response {
        let t = self.t();
        if upload.too_large {
            return self.list_page(StatusCode::PAYLOAD_TOO_LARGE, Some(t.error_import_size));
        }
        if upload.broken {
            return self.list_page(StatusCode::UNPROCESSABLE_ENTITY, Some(t.error_import_file));
        }
        if let Some(response) = self.stale(upload.field("stand")) {
            return response;
        }
        match model::parse_import(upload.field("daten").as_bytes()) {
            Ok(imported) => {
                // Tivio's own collections stay; the file cannot bring any.
                let mut all: Vec<Collection> = self
                    .collections
                    .iter()
                    .flatten()
                    .filter(|c| managed(&c.id))
                    .cloned()
                    .collect();
                all.extend(imported.into_iter().filter(|c| !managed(&c.id)));
                self.push(&all, self.list_url()).await
            }
            Err(e) => {
                let message = import_message(t, &e);
                self.list_page(StatusCode::UNPROCESSABLE_ENTITY, Some(&message))
            }
        }
    }

    // -----------------------------------------------------------------------
    // Pages
    // -----------------------------------------------------------------------

    fn list_page(&self, status: StatusCode, error: Option<&str>) -> Response {
        let t = self.t();
        let empty = Vec::new();
        let collections = self.collections.as_ref().unwrap_or(&empty);
        // An unreadable document has no numbers to show.
        let (count, folders, sources) = match &self.collections {
            Some(c) => {
                let (a, b, c) = model::totals(c);
                (a.to_string(), b.to_string(), c.to_string())
            }
            None => ("–".to_owned(), "–".to_owned(), "–".to_owned()),
        };
        let cards = collections
            .iter()
            .enumerate()
            .map(|(index, c)| CollectionCard {
                index,
                title: display_title(&c.title, &c.id),
                id: c.id.clone(),
                href: self.edit_url(&c.id),
                managed: managed(&c.id),
                delete_action: format!(
                    "{BASE}/{}/loeschen?profil={}",
                    segment(&c.id),
                    self.profil()
                ),
                counts: counts_label(t, c.folders.len(), c.source_count()),
                chips: c
                    .folders
                    .iter()
                    .take(CHIPS)
                    .map(|f| display_title(&f.title, &f.id))
                    .collect(),
                more: c.folders.len().saturating_sub(CHIPS),
                pinned: c.pinned(),
            })
            .collect();
        let body = layout::render(&ListTemplate {
            t,
            csrf: &self.page.account.csrf,
            profil: self.profil(),
            subtitle: t
                .collections_subtitle
                .replace("{name}", &self.page.profile().name),
            updated: self.updated.map_or_else(
                || t.overview_never.to_owned(),
                |ms| time::format_minutes(&self.state.config.timezone, self.page.lang, ms),
            ),
            count,
            folders,
            sources,
            cards,
            unreadable: self.collections.is_none(),
            error,
            stand: &self.stand,
        });
        self.page.frame(status, body)
    }

    async fn new_page(
        &self,
        status: StatusCode,
        error: Option<&str>,
        kept: Option<&Fields>,
    ) -> Response {
        let t = self.t();
        let catalogs = self.catalogs().await;
        let kept_for = |v: &str| kept.filter(|k| k.vorlage == v);
        let preset = kept_for("tmdb").map_or("netflix", |k| k.preset.as_str());
        let trakt = kept_for("trakt");
        let addon = kept_for("addon");
        let body = layout::render(&NewTemplate {
            t,
            csrf: &self.page.account.csrf,
            back: self.list_url(),
            action: format!("{BASE}/neu?profil={}", self.profil()),
            error,
            stand: &self.stand,
            presets: PRESETS
                .iter()
                .map(|(slug, title, ..)| Choice::new(slug, title, *slug == preset))
                .collect(),
            tmdb_title: kept_for("tmdb").map_or("", |k| k.titel.as_str()),
            trakt_value: trakt.map_or("", |k| k.trakt.as_str()),
            trakt_title: trakt.map_or("", |k| k.titel.as_str()),
            trakt_media: media_choices(t, trakt.map_or("MOVIE", |k| k.medium.as_str())),
            catalogs: catalog_choices(&catalogs, addon.map_or("", |k| k.katalog.as_str())),
            addon_title: addon.map_or("", |k| k.titel.as_str()),
            blank_title: kept_for("leer").map_or("", |k| k.titel.as_str()),
        });
        self.page.frame(status, body)
    }

    async fn edit_page(
        &self,
        ci: usize,
        status: StatusCode,
        error: Option<&str>,
        kept: &Kept,
    ) -> Response {
        let t = self.t();
        let collection = &self.collections.as_ref().expect("checked in run")[ci];
        let catalogs = self.catalogs().await;
        let labels: HashMap<&str, &str> = catalogs
            .iter()
            .map(|c| (c.value.as_str(), c.label.as_str()))
            .collect();
        let base = format!("{BASE}/{}", segment(&collection.id));
        let count = collection.folders.len();
        let folders = collection
            .folders
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let edit = match kept {
                    Kept::Folder(k, fields) if *k == i => Some(fields),
                    _ => None,
                };
                let source = match kept {
                    Kept::Source(k, fields) if *k == i => Some(fields),
                    _ => None,
                };
                let shape = edit.map_or(f.tile_shape(), |k| tile_shape(&k.kachel));
                FolderView {
                    index: i,
                    title: display_title(&f.title, &f.id),
                    shape_label: shape_label(t, f.tile_shape()),
                    cover: f.cover(),
                    first: i == 0,
                    last: i + 1 == count,
                    sources: f
                        .effective_sources()
                        .iter()
                        .enumerate()
                        // Entries that are no objects are kept, not shown.
                        .filter(|(_, s)| s.is_object())
                        .map(|(si, s)| source_view(t, s, si, &labels))
                        .collect(),
                    edit_title: edit.map_or_else(|| f.title.clone(), |k| k.titel.clone()),
                    edit_cover: edit.map_or_else(|| f.cover(), |k| k.cover.clone()),
                    shapes: shape_choices(t, shape),
                    art: source.map_or("tmdb", |k| k.art.as_str()).to_owned(),
                    tmdb_types: tmdb_choices(t, source.map_or("LIST", |k| k.tmdb_typ.as_str())),
                    tmdb_id: source.map_or("", |k| k.tmdb_id.as_str()).to_owned(),
                    media: media_choices(t, source.map_or("MOVIE", |k| k.medium.as_str())),
                    trakt: source.map_or("", |k| k.trakt.as_str()).to_owned(),
                    catalogs: catalog_choices(&catalogs, source.map_or("", |k| k.katalog.as_str())),
                    source_title: source.map_or("", |k| k.quelle_titel.as_str()).to_owned(),
                }
            })
            .collect();
        let basics = match kept {
            Kept::Collection(fields) => Some(fields),
            _ => None,
        };
        let new_folder = match kept {
            Kept::NewFolder(fields) => Some(fields),
            _ => None,
        };
        let body = layout::render(&EditTemplate {
            t,
            csrf: &self.page.account.csrf,
            profil: self.profil(),
            back: self.list_url(),
            base,
            error,
            stand: &self.stand,
            title: display_title(&collection.title, &collection.id),
            id: collection.id.clone(),
            pinned: collection.pinned(),
            view_mode: collection.view_mode(),
            counts: counts_label(t, count, collection.source_count()),
            edit_title: basics.map_or_else(|| collection.title.clone(), |k| k.titel.clone()),
            edit_backdrop: basics.map_or_else(|| collection.backdrop(), |k| k.hintergrund.clone()),
            folders,
            new_folder_title: new_folder.map_or("", |k| k.titel.as_str()).to_owned(),
            new_folder_shapes: shape_choices(
                t,
                new_folder.map_or("LANDSCAPE", |k| tile_shape(&k.kachel)),
            ),
        });
        self.page.frame(status, body)
    }

    /// The browsable catalogs of the profile's enabled add-ons, from their
    /// manifests. A failure only means fewer choices.
    async fn catalogs(&self) -> Vec<Catalog> {
        let addons = match sync_list::installed_addons(
            self.page.api,
            self.page.account,
            self.page.profile(),
        )
        .await
        {
            Ok(addons) => addons,
            Err(_) => return Vec::new(),
        };
        // The account's own add-ons: never privileged (only Root sources are).
        let policy = NetPolicy::for_owner(false, self.state.config.allow_private_sources);
        let enabled: Vec<&InstalledAddon> = addons
            .iter()
            .filter(|a| a.enabled)
            .take(MAX_ADDONS)
            .collect();
        let manifests = join_all(enabled.iter().map(|a| cached_manifest(&a.url, policy))).await;
        let mut catalogs: Vec<Catalog> = Vec::new();
        for (addon, manifest) in enabled.iter().zip(manifests) {
            let Some(manifest) = manifest else {
                continue;
            };
            let Some(addon_id) = manifest
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| valid_ref(id))
            else {
                continue;
            };
            let addon_name = addon
                .name
                .as_deref()
                .map(sync_list::clean_name)
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    manifest
                        .get("name")
                        .and_then(Value::as_str)
                        .map(sync_list::clean_name)
                })
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| addon_id.to_owned());
            let Some(Value::Array(items)) = manifest.get("catalogs") else {
                continue;
            };
            for item in items {
                let field = |k: &str| item.get(k).and_then(Value::as_str).map_or("", str::trim);
                let (kind, id) = (field("type"), field("id"));
                if !valid_ref(kind) || !valid_ref(id) || needs_search(item) {
                    continue;
                }
                let name = sync_list::clean_name(field("name"));
                let value = format!("{addon_id}::{kind}::{id}");
                if catalogs.iter().any(|c| c.value == value) {
                    continue;
                }
                let catalog = if name.is_empty() { id } else { &name };
                catalogs.push(Catalog {
                    label: format!("{addon_name} · {catalog} ({})", kind_label(self.t(), kind)),
                    value,
                });
            }
        }
        catalogs
    }
}

/// How long a fetched manifest (or a failed fetch) is reused.
const MANIFEST_TTL: Duration = Duration::from_secs(10 * 60);
/// Most cached manifests; expired entries are dropped first.
const MANIFEST_CACHE_MAX: usize = 256;

type ManifestCache = HashMap<(String, NetPolicy), (Instant, Option<Arc<Map<String, Value>>>)>;

/// Manifests by URL and network policy, so re-rendering the edit page
/// does not fetch every add-on again. Only in memory; URLs are not logged.
static MANIFESTS: LazyLock<Mutex<ManifestCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The manifest of `url`, from the cache when fetched in the last 10 minutes.
async fn cached_manifest(url: &str, policy: NetPolicy) -> Option<Arc<Map<String, Value>>> {
    let key = (url.to_owned(), policy);
    if let Some((at, manifest)) = MANIFESTS.lock().expect("manifest cache").get(&key)
        && at.elapsed() < MANIFEST_TTL
    {
        return manifest.clone();
    }
    let manifest = sync_list::fetch_manifest(url, policy)
        .await
        .ok()
        .map(Arc::new);
    let mut cache = MANIFESTS.lock().expect("manifest cache");
    cache.retain(|_, (at, _)| at.elapsed() < MANIFEST_TTL);
    if cache.len() >= MANIFEST_CACHE_MAX {
        cache.clear();
    }
    cache.insert(key, (Instant::now(), manifest.clone()));
    manifest
}

/// A catalog that only answers searches cannot fill a row.
fn needs_search(catalog: &Value) -> bool {
    let required = catalog
        .get("extraRequired")
        .and_then(Value::as_array)
        .is_some_and(|r| r.iter().any(|v| v.as_str() == Some("search")));
    let extra = catalog
        .get("extra")
        .and_then(Value::as_array)
        .is_some_and(|e| {
            e.iter().any(|x| {
                x.get("isRequired").and_then(Value::as_bool) == Some(true)
                    && x.get("name").and_then(Value::as_str) == Some("search")
            })
        });
    required || extra
}

fn position(collections: &[Collection], id: &str) -> Option<usize> {
    collections.iter().position(|c| c.id == id)
}

/// Input kept in the dialog of a failed change.
enum Kept {
    None,
    Collection(Fields),
    NewFolder(Fields),
    Folder(usize, Fields),
    Source(usize, Fields),
}

/// A trimmed title of 1–200 characters without control characters.
fn valid_title(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()
        && value.chars().count() <= TITLE_MAX_CHARS
        && !value.chars().any(char::is_control))
    .then(|| value.to_owned())
}

/// An optional title: empty is fine.
fn optional_title(value: &str, t: &'static Texts) -> Result<String, &'static str> {
    if value.trim().is_empty() {
        return Ok(String::new());
    }
    valid_title(value).ok_or(t.error_collection_title)
}

/// An artwork address: empty (`None`) or an http(s) URL.
fn artwork(value: &str) -> Result<Option<String>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    sync_list::valid_url(value, false).map(Some).ok_or(())
}

fn tile_shape(value: &str) -> &'static str {
    model::TILE_SHAPES
        .iter()
        .find(|s| **s == value.trim())
        .copied()
        .unwrap_or("LANDSCAPE")
}

fn media(value: &str) -> &'static str {
    if value.trim() == "TV" { "TV" } else { "MOVIE" }
}

fn valid_ref(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= REF_MAX_CHARS
        && !value.chars().any(char::is_control)
}

/// `addonId::type::catalogId` (the dashboard's catalog key).
fn parse_catalog(value: &str) -> Option<(String, String, String)> {
    let parts: Vec<&str> = value.split("::").map(str::trim).collect();
    match parts.as_slice() {
        [addon, kind, catalog] if [addon, kind, catalog].iter().all(|p| valid_ref(p)) => Some((
            (*addon).to_owned(),
            (*kind).to_owned(),
            (*catalog).to_owned(),
        )),
        _ => None,
    }
}

/// A source from the "Quelle hinzufügen" form.
fn source_from(fields: &Fields, t: &'static Texts) -> Result<Source, &'static str> {
    match fields.art.as_str() {
        "addon" => parse_catalog(&fields.katalog)
            .map(|(a, k, c)| Source::addon(&a, &k, &c))
            .ok_or(t.error_catalog),
        "tmdb" => {
            let kind = fields.tmdb_typ.trim();
            if !model::TMDB_SOURCE_TYPES.contains(&kind) {
                return Err(t.error_tmdb_type);
            }
            let id = if kind == "DISCOVER" && fields.tmdb_id.trim().is_empty() {
                None
            } else {
                Some(model::parse_tmdb_id(&fields.tmdb_id).ok_or(t.error_tmdb_id)?)
            };
            let title = optional_title(&fields.quelle_titel, t)?;
            Ok(Source::tmdb(kind, id, media(&fields.medium), &title))
        }
        "trakt" => {
            let id = model::parse_trakt_list(&fields.trakt).ok_or(t.error_trakt_list)?;
            let title = optional_title(&fields.quelle_titel, t)?;
            Ok(Source::trakt(id, media(&fields.medium), &title))
        }
        _ => Err(t.error_collection_source_kind),
    }
}

/// A new collection from a template.
fn create(fields: &Fields, t: &'static Texts) -> Result<Collection, &'static str> {
    let title = optional_title(&fields.titel, t)?;
    let or = |default: &str| {
        if title.is_empty() {
            default.to_owned()
        } else {
            title.clone()
        }
    };
    match fields.vorlage.as_str() {
        "tmdb" => {
            let &(_, name, kind, id, medium) = PRESETS
                .iter()
                .find(|p| p.0 == fields.preset)
                .ok_or(t.error_template)?;
            let shape = if medium == "TV" {
                "LANDSCAPE"
            } else {
                "POSTER"
            };
            let source = Source::tmdb(kind, Some(id), medium, name);
            Ok(Collection::new(
                &or(name),
                vec![Folder::new(name, shape, vec![source])],
            ))
        }
        "trakt" => {
            let id = model::parse_trakt_list(&fields.trakt).ok_or(t.error_trakt_list)?;
            let source = Source::trakt(id, media(&fields.medium), "");
            Ok(Collection::new(
                &or("Trakt Collection"),
                vec![Folder::new("Trakt List", "LANDSCAPE", vec![source])],
            ))
        }
        "addon" => {
            let (addon, kind, catalog) = parse_catalog(&fields.katalog).ok_or(t.error_catalog)?;
            let name = or(&catalog);
            let source = Source::addon(&addon, &kind, &catalog);
            Ok(Collection::new(
                &name,
                vec![Folder::new(&name, "LANDSCAPE", vec![source])],
            ))
        }
        "leer" => {
            if title.is_empty() {
                return Err(t.error_collection_title);
            }
            Ok(Collection::new(&title, Vec::new()))
        }
        _ => Err(t.error_template),
    }
}

/// The friendly text of an import problem, e.g. "Sammlung 1, Ordner 2: Titel fehlt".
fn import_message(t: &'static Texts, error: &ImportError) -> String {
    match error {
        ImportError::NotJson => t.error_import_json.to_owned(),
        ImportError::NotArray => t.error_import_array.to_owned(),
        ImportError::Empty => t.error_import_empty.to_owned(),
        ImportError::Invalid { at, problem } => {
            let mut place = format!("{} {}", t.import_at_collection, at.collection);
            if let Some(folder) = at.folder {
                place.push_str(&format!(", {} {folder}", t.import_at_folder));
            }
            if let Some(source) = at.source {
                place.push_str(&format!(", {} {source}", t.import_at_source));
            }
            let problem = match problem {
                Problem::NotObject => t.problem_not_object,
                Problem::Id => t.problem_id,
                Problem::Title => t.problem_title,
                Problem::Folders => t.problem_folders,
                Problem::Sources => t.problem_sources,
                Problem::TileShape => t.problem_tile_shape,
                Problem::TmdbType => t.problem_tmdb_type,
                Problem::TraktId => t.problem_trakt_id,
                Problem::Catalog => t.problem_catalog,
            };
            format!("{place}: {problem}")
        }
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

fn display_title(title: &str, id: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        id.to_owned()
    } else {
        title.to_owned()
    }
}

/// "2 Ordner · 3 Quellen".
fn counts_label(t: &Texts, folders: usize, sources: usize) -> String {
    format!(
        "{folders} {} · {sources} {}",
        if folders == 1 {
            t.folder_one
        } else {
            t.folder_many
        },
        if sources == 1 {
            t.source_one
        } else {
            t.source_many
        }
    )
}

fn kind_label(t: &Texts, kind: &str) -> String {
    match kind {
        "movie" => t.media_movie.to_owned(),
        "series" => t.media_tv.to_owned(),
        other => other.to_owned(),
    }
}

fn shape_label(t: &Texts, shape: &str) -> &'static str {
    match shape {
        "POSTER" => t.tile_poster,
        "SQUARE" => t.tile_square,
        _ => t.tile_landscape,
    }
}

fn tmdb_type_label(t: &Texts, kind: &str) -> &'static str {
    match kind {
        "LIST" => t.tmdb_list,
        "COLLECTION" => t.tmdb_collection,
        "COMPANY" => t.tmdb_company,
        "NETWORK" => t.tmdb_network,
        "PERSON" => t.tmdb_person,
        "DIRECTOR" => t.tmdb_director,
        _ => t.tmdb_discover,
    }
}

fn source_view(
    t: &Texts,
    source: &Source,
    index: usize,
    catalogs: &HashMap<&str, &str>,
) -> SourceView {
    let title = source.text("title");
    let media = match source.text("mediaType").to_ascii_uppercase().as_str() {
        "TV" | "SERIES" => t.media_tv.to_owned(),
        _ => t.media_movie.to_owned(),
    };
    let (provider, label, media) = match source.provider() {
        Provider::Tmdb => {
            let mut kind = source.text("tmdbSourceType").to_ascii_uppercase();
            if kind.is_empty() {
                kind = source.text("sourceType").to_ascii_uppercase();
            }
            let mut label = tmdb_type_label(t, &kind).to_owned();
            if !title.is_empty() {
                label.push_str(&format!(" · {title}"));
            }
            if let Some(id) = source.tmdb_id() {
                label.push_str(&format!(" · TMDB {id}"));
            }
            ("TMDB", label, media)
        }
        Provider::Trakt => {
            let mut label = t.source_kind_trakt.to_owned();
            if !title.is_empty() {
                label.push_str(&format!(" · {title}"));
            }
            if let Some(id) = source.trakt_list_id() {
                label.push_str(&format!(" · {id}"));
            }
            ("Trakt", label, media)
        }
        Provider::Addon => {
            let (addon, kind, catalog) = (
                source.text("addonId"),
                source.text("type"),
                source.text("catalogId"),
            );
            let key = format!("{addon}::{kind}::{catalog}");
            let label = catalogs
                .get(key.as_str())
                .map_or_else(|| format!("{addon} · {catalog}"), |l| (*l).to_owned());
            ("Add-on", label, kind_label(t, &kind))
        }
    };
    SourceView {
        index,
        provider,
        label,
        media,
    }
}

/// A catalog of an installed add-on.
struct Catalog {
    /// `addonId::type::catalogId`.
    value: String,
    label: String,
}

/// An `<option>`.
struct Choice {
    value: String,
    label: String,
    selected: bool,
}

impl Choice {
    fn new(value: &str, label: &str, selected: bool) -> Choice {
        Choice {
            value: value.to_owned(),
            label: label.to_owned(),
            selected,
        }
    }
}

fn media_choices(t: &Texts, selected: &str) -> Vec<Choice> {
    let selected = media(selected);
    vec![
        Choice::new("MOVIE", t.media_movie, selected == "MOVIE"),
        Choice::new("TV", t.media_tv, selected == "TV"),
    ]
}

fn shape_choices(t: &Texts, selected: &str) -> Vec<Choice> {
    model::TILE_SHAPES
        .iter()
        .map(|s| Choice::new(s, shape_label(t, s), *s == selected))
        .collect()
}

fn tmdb_choices(t: &Texts, selected: &str) -> Vec<Choice> {
    [
        "LIST",
        "COLLECTION",
        "COMPANY",
        "NETWORK",
        "PERSON",
        "DIRECTOR",
        "DISCOVER",
    ]
    .iter()
    .map(|k| Choice::new(k, tmdb_type_label(t, k), *k == selected))
    .collect()
}

fn catalog_choices(catalogs: &[Catalog], selected: &str) -> Vec<Choice> {
    catalogs
        .iter()
        .map(|c| Choice::new(&c.value, &c.label, c.value == selected))
        .collect()
}

struct CollectionCard {
    /// Delivered by Tivio: read-only.
    managed: bool,
    index: usize,
    title: String,
    id: String,
    href: String,
    delete_action: String,
    counts: String,
    chips: Vec<String>,
    more: usize,
    pinned: bool,
}

#[derive(Template)]
#[template(path = "collections.html")]
struct ListTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    profil: i16,
    subtitle: String,
    updated: String,
    count: String,
    folders: String,
    sources: String,
    cards: Vec<CollectionCard>,
    /// The stored document is not readable: only export, import and
    /// deleting all are offered.
    unreadable: bool,
    error: Option<&'a str>,
    stand: &'a str,
}

#[derive(Template)]
#[template(path = "collections_new.html")]
struct NewTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    back: String,
    action: String,
    error: Option<&'a str>,
    stand: &'a str,
    presets: Vec<Choice>,
    tmdb_title: &'a str,
    trakt_value: &'a str,
    trakt_title: &'a str,
    trakt_media: Vec<Choice>,
    catalogs: Vec<Choice>,
    addon_title: &'a str,
    blank_title: &'a str,
}

struct SourceView {
    index: usize,
    provider: &'static str,
    label: String,
    media: String,
}

struct FolderView {
    index: usize,
    title: String,
    shape_label: &'static str,
    cover: String,
    first: bool,
    last: bool,
    sources: Vec<SourceView>,
    edit_title: String,
    edit_cover: String,
    shapes: Vec<Choice>,
    /// The new-source dialog (kept after a failed attempt).
    art: String,
    tmdb_types: Vec<Choice>,
    tmdb_id: String,
    media: Vec<Choice>,
    trakt: String,
    catalogs: Vec<Choice>,
    source_title: String,
}

#[derive(Template)]
#[template(path = "collections_edit.html")]
struct EditTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    profil: i16,
    back: String,
    /// `/manage/sammlungen/{id}` (forms append their action).
    base: String,
    error: Option<&'a str>,
    stand: &'a str,
    title: String,
    id: String,
    pinned: bool,
    view_mode: String,
    counts: String,
    edit_title: String,
    edit_backdrop: String,
    folders: Vec<FolderView>,
    new_folder_title: String,
    new_folder_shapes: Vec<Choice>,
}

#[derive(Template)]
#[template(path = "collections_import.html")]
struct ImportTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    back: String,
    action: String,
    file_name: String,
    collections: usize,
    folders: usize,
    sources: usize,
    replaces: String,
    data: String,
    stand: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_percent_encoded() {
        assert_eq!(segment("collection-ab12"), "collection-ab12");
        assert_eq!(segment("a b/ä?"), "a%20b%2F%C3%A4%3F");
    }

    #[test]
    fn catalog_keys() {
        assert_eq!(
            parse_catalog("com.demo::movie::top"),
            Some(("com.demo".into(), "movie".into(), "top".into()))
        );
        for bad in ["", "a::b", "a::b::c::d", "a::::c", "a::b\u{7}::c"] {
            assert_eq!(parse_catalog(bad), None, "{bad}");
        }
    }

    #[test]
    fn titles_and_artwork() {
        assert_eq!(valid_title("  Kino "), Some("Kino".into()));
        assert_eq!(valid_title(" "), None);
        assert_eq!(valid_title("a\u{0}b"), None);
        assert_eq!(valid_title(&"x".repeat(201)), None);
        assert_eq!(artwork(""), Ok(None));
        assert_eq!(
            artwork(" https://img.example/a.jpg "),
            Ok(Some("https://img.example/a.jpg".into()))
        );
        assert_eq!(artwork("javascript:alert(1)"), Err(()));
        assert_eq!(artwork("data:image/png;base64,AA"), Err(()));
    }

    #[test]
    fn search_only_catalogs_are_skipped() {
        assert!(needs_search(
            &json!({"extra": [{"name": "search", "isRequired": true}]})
        ));
        assert!(needs_search(&json!({"extraRequired": ["search"]})));
        assert!(!needs_search(&json!({"extra": [{"name": "search"}]})));
    }
}
