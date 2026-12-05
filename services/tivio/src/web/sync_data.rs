//! Watch progress, library and watched history of a profile (Nuvio dashboard
//! sections "Watch Progress", "Library" and "Watched") and the sync counters
//! of the overview.
//!
//! Every call is one the Nuvio dashboard makes, with the user's own access
//! token through the gateway (spec 7.9, ruling R28); the RPCs record the sync
//! events, so the apps pick the changes up:
//!
//! - Progress: `sync_pull_watch_progress` (`p_limit` 50 for the list, without
//!   a limit for "delete all"), `sync_push_watch_progress` (`p_entries`),
//!   `sync_delete_watch_progress` (`p_keys`: the stored key, the content id
//!   and for episodes `{id}_s{n}e{m}`, as the dashboard sends them). "Edit"
//!   pushes the entry again under its stored key with the new position and
//!   duration (and the current time as `last_watched`).
//! - Library: `sync_pull_library` in steps of 500 (`p_limit`, `p_offset`),
//!   `sync_push_library_items` (`p_items`), `sync_delete_library_items`
//!   (`p_keys` of `{content_id, content_type}`, at most 500 per call).
//! - Watched: `sync_pull_watched_items` (`p_page`, `p_page_size` 50), the
//!   exact count of `watched_items` (`select=id`, `Prefer: count=exact`),
//!   `sync_push_watched_items` (`p_items`), `sync_delete_watched_items`
//!   (`p_keys` of `{content_id[, season, episode][, video_id]}`: a record
//!   with a fixed episode id is deleted by it); "delete all" takes pages of
//!   1000 from the start until none are left.
//! - Progress and watched rows with a fixed episode id
//!   (`<series>:tvdb:<episode>`, newer apps) show the episode's title and
//!   numbers from Tivio's cached series `meta` when it has one
//!   ([`crate::series_meta::cached_episode`]), otherwise the stored
//!   numbers.
//! - Overview: `get_sync_overview` (counts per profile),
//!   `sync_pull_collections` (number of collections) and `list_my_sessions`
//!   (last activity of a Nuvio app on another device).
//!
//! "Delete all" deletes the stored keys unchanged and in rounds until a read
//! finds nothing; a round that brings no key not already deleted, or too
//! many rounds, is reported as incomplete instead of succeeding silently.
//!
//! Entries are shown as cards with poster, title and overview, looked up at
//! TMDB (`tt…` and `tmdb:…` ids, with the TMDB key of the profile, cached
//! in memory by [`crate::tmdb::Tmdb`] per language) like the apps do. The
//! language is the profile's TMDB setting (`tmdb_settings.tmdb_language`,
//! „Sprache“ of the integrations: the first valid one of the mobile and the TV
//! snapshot, read only when TMDB is on and the page has cards to look
//! up), otherwise the UI language.
//! Progress and watched rows only carry ids (watched rows sometimes a
//! title, which wins over TMDB's). Library rows carry name, poster and
//! description from the add-on; TMDB's title, poster and overview are shown
//! instead, the stored ones only when TMDB has none (no API key, no answer
//! in time, unknown id, not a TMDB id). Only the display changes: stored
//! library rows are never rewritten. A page waits at most [`META_WAIT`] for
//! TMDB; an entry without any metadata shows its id.
//!
//! The progress list hides completed entries (≥ 85 %) by default like the
//! dashboard; `?ausblenden=0` shows them.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use askama::Template;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};

use super::layout;
use super::settings::Snapshot;
use super::sync::{self, SyncPage, SyncRequest, UserApi};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::settings_schema::{self as schema, Platform};
use crate::sync_api::SyncError;
use crate::time::{self, LocalTimeError};
use crate::tmdb::{MediaKind, ScopedTmdb, TitleId, TitleMeta};

/// The dashboard lists the latest 50 progress entries.
const PROGRESS_LIMIT: usize = 50;
/// From this share an entry counts as completed (dashboard: 85 %).
const COMPLETED_PERCENT: i64 = 85;
/// Step of `sync_pull_library` and largest `sync_delete_library_items` batch.
const LIBRARY_BATCH: usize = 500;
/// Library items per page (the dashboard pages its grid by 60).
const LIBRARY_PAGE: usize = 60;
const WATCHED_PAGE: usize = 50;
const WATCHED_CLEAR_BATCH: usize = 1000;
/// Upper bound for the paging loops (the dashboard stops at 1000 rounds).
const MAX_ROUNDS: usize = 1000;
const MAX_PAGE: usize = 100_000;
const ID_MAX_LEN: usize = 200;
const KEY_MAX_LEN: usize = 300;
const TITLE_MAX_CHARS: usize = 200;
const MAX_SEASON: i64 = 10_000;
const MAX_EPISODE: i64 = 100_000;
/// 100 hours.
const MAX_DURATION_MS: i64 = 100 * 3600 * 1000;
/// Longest wait of the progress page for TMDB; lookups still running then
/// finish in the background and fill the cache for the next load.
const META_WAIT: Duration = Duration::from_millis(1500);
/// `?hinweis=` after saving an entry that is completed and therefore hidden.
const SAVED_COMPLETED: &str = "abgeschlossen";
/// Longest library description kept (characters).
const DESCRIPTION_MAX_CHARS: usize = 1000;
const POSTER_URL_MAX_LEN: usize = 2048;

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Progress,
    Library,
    Watched,
}

impl Section {
    fn base(self) -> &'static str {
        match self {
            Section::Progress => "/manage/fortschritt",
            Section::Library => "/manage/bibliothek",
            Section::Watched => "/manage/gesehen",
        }
    }

    fn nav(self) -> layout::Nav {
        match self {
            Section::Progress => layout::Nav::Progress,
            Section::Library => layout::Nav::Library,
            Section::Watched => layout::Nav::Watched,
        }
    }

    fn title(self, t: &'static Texts) -> &'static str {
        match self {
            Section::Progress => t.progress_title,
            Section::Library => t.library_title,
            Section::Watched => t.watched_title,
        }
    }
}

/// What a request does.
enum Op {
    Show(View),
    Add(ItemForm),
    Delete(ItemForm),
    /// Progress only: new position and duration of an entry.
    Edit(ItemForm),
    DeleteAll,
}

/// `GET base`, `POST base/hinzufuegen`, `POST base/loeschen`,
/// `POST base/alle-loeschen` for each section, `POST base/bearbeiten` for
/// the progress.
pub fn routes() -> Router<AppState> {
    [Section::Progress, Section::Library, Section::Watched]
        .into_iter()
        .fold(Router::new(), |router, section| {
            router.merge(section_routes(section))
        })
}

fn section_routes(section: Section) -> Router<AppState> {
    let base = section.base();
    let router = if section == Section::Progress {
        Router::new().route(
            &format!("{base}/bearbeiten"),
            post(move |req: SyncRequest, Form(form): Form<ItemForm>| {
                handle(section, req, Op::Edit(form))
            }),
        )
    } else {
        Router::new()
    };
    router
        .route(
            base,
            get(move |req: SyncRequest, Query(view): Query<View>| {
                handle(section, req, Op::Show(view))
            }),
        )
        .route(
            &format!("{base}/hinzufuegen"),
            post(move |req: SyncRequest, Form(form): Form<ItemForm>| {
                handle(section, req, Op::Add(form))
            }),
        )
        .route(
            &format!("{base}/loeschen"),
            post(move |req: SyncRequest, Form(form): Form<ItemForm>| {
                handle(section, req, Op::Delete(form))
            }),
        )
        .route(
            &format!("{base}/alle-loeschen"),
            post(move |req: SyncRequest| handle(section, req, Op::DeleteAll)),
        )
}

/// Runs `op` with the user's gateway access and adds a renewed session cookie.
async fn handle(section: Section, req: SyncRequest, op: Op) -> Response {
    let api = req.api();
    let response = run(section, &req, &api, op).await;
    api.finish(response)
}

async fn run(section: Section, req: &SyncRequest, api: &UserApi<'_>, op: Op) -> Response {
    let title = section.title(req.lang.texts());
    let page = match SyncPage::load(req, api, section.nav(), title).await {
        Ok(page) => page,
        Err(response) => return *response,
    };
    // Once per page load: the TMDB key of the shown profile.
    let tmdb = req
        .state
        .tmdb
        .for_profile(
            &req.state.db,
            &req.state.config.secret_key,
            req.account.user_id,
            page.profil,
        )
        .await;
    let ctx = Ctx {
        section,
        page,
        tz: &req.state.config.timezone,
        tmdb,
        language: tokio::sync::OnceCell::new(),
    };
    match op {
        Op::Show(view) => {
            ctx.show(StatusCode::OK, None, &view, &FormState::default())
                .await
        }
        Op::Add(form) => ctx.add(form).await,
        Op::Delete(form) => ctx.delete(form).await,
        Op::Edit(form) => ctx.edit(form).await,
        Op::DeleteAll => ctx.delete_all().await,
    }
}

/// The view state of a list: `?seite=P`, `?ausblenden=0` (progress: show
/// completed entries too; hiding them is the default) and
/// `?hinweis=abgeschlossen` (progress: the saved entry counts as completed
/// and is hidden).
#[derive(Debug, Default, Deserialize)]
struct View {
    #[serde(default)]
    seite: Option<String>,
    #[serde(default)]
    ausblenden: Option<String>,
    #[serde(default)]
    hinweis: Option<String>,
}

impl View {
    fn page(&self) -> usize {
        parse_page(self.seite.as_deref().unwrap_or(""))
    }

    fn hide_completed(&self) -> bool {
        self.ausblenden.as_deref().map(str::trim) != Some("0")
    }

    fn saved_completed(&self) -> bool {
        self.hinweis.as_deref() == Some(SAVED_COMPLETED)
    }
}

/// `1..=MAX_PAGE`; anything else is page 1.
fn parse_page(value: &str) -> usize {
    value
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|p| (1..=MAX_PAGE).contains(p))
        .unwrap_or(1)
}

/// Add and delete forms of all three sections; unused fields stay empty.
/// `seite` and `ausblenden` carry the view state back to the list.
#[derive(Debug, Default, Deserialize)]
struct ItemForm {
    #[serde(default)]
    content_id: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    season: String,
    #[serde(default)]
    episode: String,
    #[serde(default)]
    position: String,
    #[serde(default)]
    duration: String,
    /// Library: the name; watched history: the title.
    #[serde(default)]
    name: String,
    #[serde(default)]
    watched_at: String,
    #[serde(default)]
    progress_key: String,
    /// Progress edit: the stored `video_id` of the entry (may be empty);
    /// watched delete: the record's fixed episode id, if any. `None` when
    /// the form has no such field.
    #[serde(default)]
    video_id: Option<String>,
    #[serde(default)]
    seite: String,
    #[serde(default)]
    ausblenden: String,
}

impl ItemForm {
    fn view(&self) -> View {
        View {
            seite: Some(self.seite.clone()),
            ausblenden: Some(self.ausblenden.clone()),
            hinweis: None,
        }
    }
}

/// Values a failed add keeps in its dialog.
#[derive(Default)]
struct FormState {
    content_id: String,
    content_type: String,
    season: String,
    episode: String,
    position: String,
    duration: String,
    name: String,
    watched_at: String,
}

impl FormState {
    fn of(form: &ItemForm) -> FormState {
        FormState {
            content_id: form.content_id.trim().to_owned(),
            content_type: form.content_type.trim().to_owned(),
            season: form.season.trim().to_owned(),
            episode: form.episode.trim().to_owned(),
            position: form.position.trim().to_owned(),
            duration: form.duration.trim().to_owned(),
            name: form.name.trim().to_owned(),
            watched_at: form.watched_at.trim().to_owned(),
        }
    }

    fn is_series(&self) -> bool {
        self.content_type == "series"
    }
}

// ---------------------------------------------------------------------------
// Rows as the RPCs return them (only the fields used here)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct ProgressRow {
    #[serde(default)]
    progress_key: String,
    #[serde(default)]
    content_id: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    video_id: Option<String>,
    #[serde(default)]
    season: Option<i64>,
    #[serde(default)]
    episode: Option<i64>,
    #[serde(default)]
    position: Option<i64>,
    #[serde(default)]
    duration: Option<i64>,
    #[serde(default)]
    last_watched: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct LibraryRow {
    #[serde(default)]
    content_id: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    poster: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    added_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct WatchedRow {
    #[serde(default)]
    content_id: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    season: Option<i64>,
    #[serde(default)]
    episode: Option<i64>,
    #[serde(default)]
    watched_at: Option<i64>,
    /// The fixed episode id (`<series>:tvdb:<episode>`) of newer apps.
    #[serde(default)]
    video_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Request context
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    section: Section,
    page: SyncPage<'a>,
    /// Zone of the UI (`TIVIO_TIMEZONE`).
    tz: &'a TimeZone,
    /// TMDB with the key of the shown profile.
    tmdb: ScopedTmdb,
    /// TMDB's `language` for this page (see [`profile_language`]), read
    /// only when cards are looked up.
    language: tokio::sync::OnceCell<&'static str>,
}

/// Why "delete all" did not finish.
enum ClearError {
    Gateway(SyncError),
    /// Rows remain that the RPC does not remove.
    Incomplete,
}

/// A message above the list.
#[derive(Clone, Copy)]
enum Alert<'m> {
    Error(&'m str),
    Notice(&'m str),
}

impl<'a> Ctx<'a> {
    fn t(&self) -> &'static Texts {
        self.page.t()
    }

    fn lang(&self) -> Lang {
        self.page.lang
    }

    fn api(&self) -> &UserApi<'a> {
        self.page.api
    }

    fn profil(&self) -> i16 {
        self.page.profil
    }

    /// Back to the list, keeping the view state of `form`.
    fn back(&self, form: &ItemForm) -> Response {
        Redirect::to(&self.list_url(form)).into_response()
    }

    fn list_url(&self, form: &ItemForm) -> String {
        let mut url = format!("{}?profil={}", self.section.base(), self.profil());
        match self.section {
            Section::Progress if form.ausblenden.trim() == "0" => url.push_str("&ausblenden=0"),
            Section::Library | Section::Watched => {
                let page = parse_page(&form.seite);
                if page > 1 {
                    url.push_str(&format!("&seite={page}"));
                }
            }
            Section::Progress => {}
        }
        url
    }

    /// A write failed: back to the list with a friendly message.
    /// Only a refused refresh ends the session; a gateway `401` after a
    /// successful renewal is a sync error like any other (R38).
    async fn write_failed(&self, error: SyncError, view: &View, form: &FormState) -> Response {
        if error == SyncError::Unauthorized && self.api().session_ended() {
            return sync::session_rejected();
        }
        let (status, message) = sync::failure_parts(self.t(), error);
        self.show(status, Some(Alert::Error(message)), view, form)
            .await
    }

    /// Loads the list and renders the page.
    async fn show(
        &self,
        status: StatusCode,
        alert: Option<Alert<'_>>,
        view: &View,
        form: &FormState,
    ) -> Response {
        match self.section {
            Section::Progress => match self.pull_progress(Some(PROGRESS_LIMIT)).await {
                Ok(rows) => self.progress_page(status, alert, view, form, rows).await,
                Err(e) => self.page.fail(e),
            },
            Section::Library => match self.pull_library().await {
                Ok(rows) => self.library_page(status, alert, view, form, &rows).await,
                Err(e) => self.page.fail(e),
            },
            Section::Watched => {
                let page = view.page();
                match self.pull_watched(page, WATCHED_PAGE).await {
                    Ok(rows) => self.watched_page(status, alert, page, form, rows).await,
                    Err(e) => self.page.fail(e),
                }
            }
        }
    }

    async fn refuse(&self, message: &str, view: &View, form: &FormState) -> Response {
        self.show(
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(Alert::Error(message)),
            view,
            form,
        )
        .await
    }

    async fn add(&self, form: ItemForm) -> Response {
        let view = form.view();
        let state = FormState::of(&form);
        let now = now_ms();
        let checked = match self.section {
            Section::Progress => progress_entry(&form, self.t(), now),
            Section::Library => library_item(&form, self.t(), now),
            Section::Watched => watched_item(&form, self.t(), self.tz, now),
        };
        let item = match checked {
            Ok(item) => item,
            Err(message) => return self.refuse(message, &view, &state).await,
        };
        let result = match self.section {
            Section::Progress => {
                let args = json!({"p_entries": [&item], "p_profile_id": self.profil()});
                self.api()
                    .rpc::<Value>("sync_push_watch_progress", args)
                    .await
            }
            Section::Library => {
                // The push replaces an existing item's metadata (poster …)
                // with the empty form values; refuse instead.
                let rows = match self.pull_library().await {
                    Ok(rows) => rows,
                    Err(e) => return self.page.fail(e),
                };
                if rows.iter().any(|r| {
                    r.content_id == item["content_id"] && r.content_type == item["content_type"]
                }) {
                    return self
                        .library_page(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Some(Alert::Error(self.t().library_duplicate)),
                            &view,
                            &state,
                            &rows,
                        )
                        .await;
                }
                let args = json!({"p_items": [item], "p_profile_id": self.profil()});
                self.api()
                    .rpc::<Value>("sync_push_library_items", args)
                    .await
            }
            Section::Watched => {
                let args = json!({"p_items": [item], "p_profile_id": self.profil()});
                self.api()
                    .rpc::<Value>("sync_push_watched_items", args)
                    .await
            }
        };
        if let Err(e) = result {
            return self.write_failed(e, &view, &state).await;
        }
        if self.section == Section::Progress {
            return self.check_progress_applied(&form, &item, &view).await;
        }
        self.back(&form)
    }

    /// `sync_push_watch_progress` silently skips an entry when a newer
    /// watched record or a later deletion of the same key exists. Read the
    /// list again and say so instead of reporting success.
    async fn check_progress_applied(&self, form: &ItemForm, item: &Value, view: &View) -> Response {
        let rows = match self.pull_progress(Some(PROGRESS_LIMIT)).await {
            Ok(rows) => rows,
            Err(SyncError::Unauthorized) if self.api().session_ended() => {
                return sync::session_rejected();
            }
            // The push went through; the check is only a courtesy.
            Err(_) => return self.back(form),
        };
        let applied = rows.iter().any(|r| {
            item["progress_key"] == r.progress_key.as_str()
                && r.last_watched.unwrap_or(0) >= item["last_watched"].as_i64().unwrap_or(0)
                && item["position"].as_i64() == r.position
                && item["duration"].as_i64() == r.duration
        });
        if applied {
            let position = item["position"].as_i64().unwrap_or(0);
            let duration = item["duration"].as_i64().unwrap_or(0);
            if view.hide_completed() && percent(position, duration) >= COMPLETED_PERCENT {
                // Saved, but the list hides it: say where it went.
                let url = format!("{}&hinweis={SAVED_COMPLETED}", self.list_url(form));
                return Redirect::to(&url).into_response();
            }
            return self.back(form);
        }
        self.progress_page(
            StatusCode::OK,
            Some(Alert::Notice(self.t().progress_not_applied)),
            view,
            &FormState::default(),
            rows,
        )
        .await
    }

    async fn delete(&self, form: ItemForm) -> Response {
        let view = form.view();
        let keys = match self.section {
            Section::Progress => progress_delete_keys(&form).map(Value::from),
            Section::Library => library_delete_key(&form).map(|k| json!([k])),
            Section::Watched => watched_delete_key(&form).map(|k| json!([k])),
        };
        let Some(keys) = keys else {
            return self
                .refuse(self.t().error_sync_key, &view, &FormState::default())
                .await;
        };
        let rpc = match self.section {
            Section::Progress => "sync_delete_watch_progress",
            Section::Library => "sync_delete_library_items",
            Section::Watched => "sync_delete_watched_items",
        };
        let args = json!({"p_keys": keys, "p_profile_id": self.profil()});
        match self.api().rpc::<Value>(rpc, args).await {
            Ok(_) => self.back(&form),
            Err(e) => self.write_failed(e, &view, &FormState::default()).await,
        }
    }

    /// New position and duration of a progress entry: the entry is pushed
    /// again under its stored key (like an add), then checked like an add.
    async fn edit(&self, form: ItemForm) -> Response {
        let view = form.view();
        let item = match progress_edit_entry(&form, self.t(), now_ms()) {
            Ok(item) => item,
            Err(message) => return self.refuse(message, &view, &FormState::default()).await,
        };
        let args = json!({"p_entries": [&item], "p_profile_id": self.profil()});
        if let Err(e) = self
            .api()
            .rpc::<Value>("sync_push_watch_progress", args)
            .await
        {
            return self.write_failed(e, &view, &FormState::default()).await;
        }
        self.check_progress_applied(&form, &item, &view).await
    }

    async fn delete_all(&self) -> Response {
        let result = self.clear().await;
        let (view, form) = (View::default(), FormState::default());
        match result {
            Ok(()) => self.back(&ItemForm::default()),
            Err(ClearError::Gateway(e)) => self.write_failed(e, &view, &form).await,
            Err(ClearError::Incomplete) => {
                self.show(
                    StatusCode::CONFLICT,
                    Some(Alert::Error(self.t().error_sync_delete_incomplete)),
                    &view,
                    &form,
                )
                .await
            }
        }
    }

    // --- gateway calls -----------------------------------------------------

    async fn pull_progress(&self, limit: Option<usize>) -> Result<Vec<ProgressRow>, SyncError> {
        let mut args = json!({"p_profile_id": self.profil()});
        if let Some(limit) = limit {
            args["p_limit"] = json!(limit);
        }
        self.api().rpc("sync_pull_watch_progress", args).await
    }

    /// The whole library, newest first.
    async fn pull_library(&self) -> Result<Vec<LibraryRow>, SyncError> {
        let mut rows: Vec<LibraryRow> = Vec::new();
        for round in 0..MAX_ROUNDS {
            let batch = self.pull_library_batch(round * LIBRARY_BATCH).await?;
            let done = batch.len() < LIBRARY_BATCH;
            rows.extend(batch);
            if done {
                break;
            }
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.added_at.unwrap_or(0)));
        Ok(rows)
    }

    async fn pull_library_batch(&self, offset: usize) -> Result<Vec<LibraryRow>, SyncError> {
        let args =
            json!({"p_limit": LIBRARY_BATCH, "p_offset": offset, "p_profile_id": self.profil()});
        self.api().rpc("sync_pull_library", args).await
    }

    async fn pull_watched(&self, page: usize, size: usize) -> Result<Vec<WatchedRow>, SyncError> {
        let args = json!({"p_page": page, "p_page_size": size, "p_profile_id": self.profil()});
        self.api().rpc("sync_pull_watched_items", args).await
    }

    async fn delete_keys(&self, rpc: &str, keys: &[Value]) -> Result<(), SyncError> {
        let args = json!({"p_keys": keys, "p_profile_id": self.profil()});
        self.api().rpc::<Value>(rpc, args).await.map(drop)
    }

    /// "Delete all" in rounds: read what is left (stored keys, unchanged),
    /// delete it, until a read finds no rows. A round without a key that was
    /// not deleted before means the RPC does not remove these rows: that is
    /// reported, as is running out of rounds.
    async fn clear(&self) -> Result<(), ClearError> {
        let mut deleted: HashSet<String> = HashSet::new();
        for _ in 0..MAX_ROUNDS {
            let (left, keys) = self.clear_pull().await.map_err(ClearError::Gateway)?;
            if left == 0 {
                return Ok(());
            }
            let fresh: Vec<Value> = keys
                .into_iter()
                .filter(|k| deleted.insert(k.to_string()))
                .collect();
            if fresh.is_empty() {
                return Err(ClearError::Incomplete);
            }
            self.clear_delete(&fresh)
                .await
                .map_err(ClearError::Gateway)?;
        }
        Err(ClearError::Incomplete)
    }

    /// The rows left and their keys, read as the dashboard does: progress
    /// without a limit, the library's first 500, the history's first 1000.
    async fn clear_pull(&self) -> Result<(usize, Vec<Value>), SyncError> {
        Ok(match self.section {
            Section::Progress => {
                let rows = self.pull_progress(None).await?;
                let keys = rows
                    .iter()
                    .flat_map(|r| {
                        progress_keys(
                            &r.progress_key,
                            &r.content_id,
                            &r.content_type,
                            r.season,
                            r.episode,
                        )
                    })
                    .map(Value::from)
                    .collect();
                (rows.len(), keys)
            }
            Section::Library => {
                let rows = self.pull_library_batch(0).await?;
                let keys = rows
                    .iter()
                    .filter(|r| {
                        !r.content_id.trim().is_empty() && !r.content_type.trim().is_empty()
                    })
                    .map(|r| json!({"content_id": r.content_id, "content_type": r.content_type}))
                    .collect();
                (rows.len(), keys)
            }
            Section::Watched => {
                let rows = self.pull_watched(1, WATCHED_CLEAR_BATCH).await?;
                let keys = rows
                    .iter()
                    .filter(|r| !r.content_id.trim().is_empty())
                    .map(|r| watched_key(&r.content_id, r.season, r.episode))
                    .collect();
                (rows.len(), keys)
            }
        })
    }

    /// Progress and history in one call each (as the dashboard), the
    /// library in batches of at most 500.
    async fn clear_delete(&self, keys: &[Value]) -> Result<(), SyncError> {
        match self.section {
            Section::Progress => self.delete_keys("sync_delete_watch_progress", keys).await,
            Section::Watched => self.delete_keys("sync_delete_watched_items", keys).await,
            Section::Library => {
                for chunk in keys.chunks(LIBRARY_BATCH) {
                    self.delete_keys("sync_delete_library_items", chunk).await?;
                }
                Ok(())
            }
        }
    }

    // --- Pages -------------------------------------------------------------

    async fn progress_page(
        &self,
        status: StatusCode,
        alert: Option<Alert<'_>>,
        view: &View,
        form: &FormState,
        mut rows: Vec<ProgressRow>,
    ) -> Response {
        let t = self.t();
        rows.sort_by_key(|r| std::cmp::Reverse(r.last_watched.unwrap_or(0)));
        let loaded = rows.len();
        let hide = view.hide_completed();
        let mut visible: Vec<ProgressView> = rows
            .iter()
            .map(|r| ProgressView::new(r, self.lang(), self.tz))
            .filter(|v| !hide || v.percent < COMPLETED_PERCENT)
            .collect();
        self.fill_cards(visible.iter_mut().map(|v| &mut v.card))
            .await;
        let hidden = loaded - visible.len();
        let mut count_label = format!(
            "{} {}",
            visible.len(),
            plural(visible.len(), t.progress_count_one, t.progress_count_many)
        );
        if hide {
            count_label.push_str(&format!(
                " {} · {hidden} {}",
                t.progress_visible, t.progress_completed_hidden
            ));
        }
        let notice = match alert {
            None if hide && view.saved_completed() => Some(t.progress_saved_completed),
            _ => None,
        };
        // Like the dashboard: only the latest 50 are loaded; the total comes
        // from the overview counts.
        if loaded >= PROGRESS_LIMIT {
            match self.overview_count("watch_progress").await {
                Some(total) if total > loaded as i64 => count_label.push_str(&format!(
                    " · {} {loaded} {} {total}",
                    t.progress_latest, t.progress_of
                )),
                Some(_) => {}
                None => count_label.push_str(&format!(" · {} {loaded}", t.progress_latest)),
            }
        }
        let (error, alert_notice) = split_alert(alert);
        let notice = alert_notice.or(notice);
        let body = layout::render(&ProgressTemplate {
            t,
            csrf: &self.page.account.csrf,
            base: self.section.base(),
            profil: self.profil(),
            count_label,
            error,
            notice,
            hide,
            all_completed: hide && visible.is_empty() && loaded > 0,
            can_delete_all: loaded > 0,
            rows: visible,
            form,
        });
        self.page.frame(status, body)
    }

    async fn library_page(
        &self,
        status: StatusCode,
        alert: Option<Alert<'_>>,
        view: &View,
        form: &FormState,
        rows: &[LibraryRow],
    ) -> Response {
        let t = self.t();
        let total = rows.len();
        let pages = total.div_ceil(LIBRARY_PAGE).max(1);
        let page = view.page().min(pages);
        let start = (page - 1) * LIBRARY_PAGE;
        let end = (start + LIBRARY_PAGE).min(total);
        let mut count_label = format!(
            "{total} {}",
            plural(total, t.library_count_one, t.library_count_many)
        );
        if total > LIBRARY_PAGE {
            count_label.push_str(&format!(" · {} {}–{end}", t.library_showing, start + 1));
        }
        let mut views: Vec<LibraryView> = rows[start..end]
            .iter()
            .map(|r| LibraryView::new(r, self.lang()))
            .collect();
        self.fill_cards(views.iter_mut().map(|v| &mut v.card)).await;
        let (error, _) = split_alert(alert);
        let body = layout::render(&LibraryTemplate {
            t,
            csrf: &self.page.account.csrf,
            base: self.section.base(),
            profil: self.profil(),
            count_label,
            error,
            page,
            has_prev: page > 1,
            has_next: page < pages,
            rows: views,
            form,
        });
        self.page.frame(status, body)
    }

    async fn watched_page(
        &self,
        status: StatusCode,
        alert: Option<Alert<'_>>,
        page: usize,
        form: &FormState,
        rows: Vec<WatchedRow>,
    ) -> Response {
        let t = self.t();
        // The dashboard's exact count; without it, a full page means "more".
        let query = format!(
            "select=id&user_id=eq.{}&profile_id=eq.{}",
            self.page.account.user_id,
            self.profil()
        );
        let total = match self.api().count("watched_items", &query).await {
            Ok(total) => total,
            Err(SyncError::Unauthorized) if self.api().session_ended() => {
                return sync::session_rejected();
            }
            Err(_) => None,
        };
        let has_next = match total {
            Some(total) => (WATCHED_PAGE * page) < total as usize,
            None => rows.len() >= WATCHED_PAGE,
        };
        let titles: HashSet<(String, &str)> = rows
            .iter()
            .map(|r| (r.content_type.to_lowercase(), r.content_id.as_str()))
            .collect();
        let count_label = format!(
            "{} {} · {} {} {} {page}",
            rows.len(),
            plural(rows.len(), t.watched_records_one, t.watched_records_many),
            titles.len(),
            plural(titles.len(), t.watched_titles_one, t.watched_titles_many),
            t.watched_on_page,
        );
        let mut views: Vec<WatchedView> = rows
            .iter()
            .map(|r| WatchedView::new(r, self.lang(), self.tz))
            .collect();
        self.fill_cards(views.iter_mut().map(|v| &mut v.card)).await;
        let (error, _) = split_alert(alert);
        let body = layout::render(&WatchedTemplate {
            t,
            csrf: &self.page.account.csrf,
            base: self.section.base(),
            profil: self.profil(),
            count_label,
            error,
            page,
            has_prev: page > 1,
            has_next,
            can_delete_all: !rows.is_empty() || page > 1,
            rows: views,
            form,
        });
        self.page.frame(status, body)
    }

    /// TMDB metadata for the cards that want it (waits at most [`META_WAIT`]).
    async fn fill_cards<'c>(&self, cards: impl Iterator<Item = &'c mut Card>) {
        let mut cards: Vec<&mut Card> = cards.filter(|c| c.lookup.is_some()).collect();
        if cards.is_empty() || !self.tmdb.enabled() {
            return;
        }
        let wanted = cards.iter().filter_map(|c| c.lookup.clone()).collect();
        let language = *self
            .language
            .get_or_init(|| async {
                profile_language(self.api(), self.profil())
                    .await
                    .unwrap_or_else(|| tmdb_language(self.lang()))
            })
            .await;
        let metas = lookup_meta(&self.tmdb, wanted, language, META_WAIT).await;
        for card in &mut cards {
            if let Some(meta) = card.lookup.as_ref().and_then(|key| metas.get(key)) {
                card.apply(meta);
            }
        }
    }

    /// One count of `get_sync_overview` for this profile; `None` when it is
    /// not available.
    async fn overview_count(&self, key: &str) -> Option<i64> {
        let counts: Value = self.api().rpc("get_sync_overview", json!({})).await.ok()?;
        counts[key][self.profil().to_string()].as_i64()
    }
}

fn split_alert(alert: Option<Alert<'_>>) -> (Option<&str>, Option<&str>) {
    match alert {
        Some(Alert::Error(m)) => (Some(m), None),
        Some(Alert::Notice(m)) => (None, Some(m)),
        None => (None, None),
    }
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

// ---------------------------------------------------------------------------
// Validation and payloads
// ---------------------------------------------------------------------------

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// `tt` + digits, or `prefix:value` (`tmdb:603`, `kitsu:1`); no whitespace.
fn valid_content_id(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > ID_MAX_LEN
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    if let Some(digits) = value.strip_prefix("tt")
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(value.to_owned());
    }
    let (prefix, rest) = value.split_once(':')?;
    let prefix_ok = !prefix.is_empty()
        && prefix.len() <= 20
        && prefix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    (prefix_ok && !rest.is_empty()).then(|| value.to_owned())
}

/// A stored key sent back by a delete form: any non-empty text without
/// control characters (rows written by the apps may use other id schemes).
fn valid_key(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= KEY_MAX_LEN && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

/// A stored value sent back by the edit form, unchanged (not trimmed: the
/// push must hit the stored key exactly).
fn stored_value(value: &str) -> Option<String> {
    (!value.trim().is_empty() && value.len() <= KEY_MAX_LEN && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn valid_type(value: &str) -> Option<&'static str> {
    match value.trim() {
        "movie" => Some("movie"),
        "series" => Some("series"),
        _ => None,
    }
}

/// Empty → `None`; a whole number in `0..=max` → `Some`; otherwise `Err`.
fn parse_index(value: &str, max: i64) -> Result<Option<i64>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<i64>()
        .ok()
        .filter(|n| (0..=max).contains(n))
        .map(Some)
        .ok_or(())
}

/// Season and episode: both or neither.
fn parse_episode(form: &ItemForm) -> Result<Option<(i64, i64)>, ()> {
    match (
        parse_index(&form.season, MAX_SEASON)?,
        parse_index(&form.episode, MAX_EPISODE)?,
    ) {
        (Some(s), Some(e)) => Ok(Some((s, e))),
        (None, None) => Ok(None),
        _ => Err(()),
    }
}

/// Minutes (`47`), `m:ss` or `h:mm:ss`, in milliseconds.
fn parse_time_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() || value.len() > 12 {
        return None;
    }
    let parts: Vec<&str> = value.split(':').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let n = |i: usize| parts[i].parse::<i64>().ok();
    let seconds = match parts.len() {
        1 => n(0)?.checked_mul(60)?,
        2 if n(1)? < 60 => n(0)? * 60 + n(1)?,
        3 if n(1)? < 60 && n(2)? < 60 => n(0)?.checked_mul(3600)? + n(1)? * 60 + n(2)?,
        _ => return None,
    };
    let ms = seconds.checked_mul(1000)?;
    (ms <= MAX_DURATION_MS).then_some(ms)
}

/// The optional title of a library item or watched record.
fn valid_title(value: &str, t: &'static Texts) -> Result<String, &'static str> {
    let value = value.trim();
    if value.chars().count() > TITLE_MAX_CHARS || value.chars().any(char::is_control) {
        return Err(t.error_title);
    }
    Ok(value.to_owned())
}

/// The `p_entries` element of `sync_push_watch_progress` (as the dashboard's
/// form sends it; the key is the one the RPC would derive).
fn progress_entry(form: &ItemForm, t: &'static Texts, now: i64) -> Result<Value, &'static str> {
    let id = valid_content_id(&form.content_id).ok_or(t.error_content_id)?;
    let kind = valid_type(&form.content_type).ok_or(t.error_content_type)?;
    let episode = if kind == "series" {
        Some(parse_episode(form).ok().flatten().ok_or(t.error_episode)?)
    } else {
        None
    };
    let duration = parse_time_ms(&form.duration)
        .filter(|d| *d > 0)
        .ok_or(t.error_progress_time)?;
    let position = if form.position.trim().is_empty() {
        0
    } else {
        parse_time_ms(&form.position).ok_or(t.error_progress_time)?
    };
    if position > duration {
        return Err(t.error_progress_time);
    }
    let (key, video_id, season, episode) = match episode {
        Some((s, e)) => (
            format!("{id}_s{s}e{e}"),
            format!("{id}:{s}:{e}"),
            json!(s),
            json!(e),
        ),
        None => (id.clone(), id.clone(), Value::Null, Value::Null),
    };
    Ok(json!({
        "progress_key": key,
        "content_id": id,
        "content_type": kind,
        "video_id": video_id,
        "season": season,
        "episode": episode,
        "position": position,
        "duration": duration,
        "last_watched": now,
    }))
}

/// The entry "Edit" pushes: the stored key, id, type, episode and video id
/// (sent back unchanged, also an empty video id, as an app may have written
/// other id schemes) with the new position and duration, validated like an
/// add.
fn progress_edit_entry(
    form: &ItemForm,
    t: &'static Texts,
    now: i64,
) -> Result<Value, &'static str> {
    let key = stored_value(&form.progress_key).ok_or(t.error_sync_key)?;
    let id = stored_value(&form.content_id).ok_or(t.error_sync_key)?;
    let kind = stored_value(&form.content_type).ok_or(t.error_sync_key)?;
    let season = parse_index(&form.season, MAX_SEASON).map_err(|()| t.error_sync_key)?;
    let episode = parse_index(&form.episode, MAX_EPISODE).map_err(|()| t.error_sync_key)?;
    let video_id = match form.video_id.as_deref() {
        // Sent back exactly as stored, also when empty (the RPC stores a
        // missing one as '').
        Some("") => String::new(),
        Some(stored) => stored_value(stored).ok_or(t.error_sync_key)?,
        // No such field (a form of an older page): as an add would send it.
        None => match (season, episode) {
            (Some(s), Some(e)) => format!("{id}:{s}:{e}"),
            _ => id.clone(),
        },
    };
    let duration = parse_time_ms(&form.duration)
        .filter(|d| *d > 0)
        .ok_or(t.error_progress_time)?;
    let position = if form.position.trim().is_empty() {
        0
    } else {
        parse_time_ms(&form.position).ok_or(t.error_progress_time)?
    };
    if position > duration {
        return Err(t.error_progress_time);
    }
    Ok(json!({
        "progress_key": key,
        "content_id": id,
        "content_type": kind,
        "video_id": video_id,
        "season": season,
        "episode": episode,
        "position": position,
        "duration": duration,
        "last_watched": now,
    }))
}

/// The `p_items` element of `sync_push_library_items` with the dashboard's
/// defaults for the metadata the form does not ask for.
fn library_item(form: &ItemForm, t: &'static Texts, now: i64) -> Result<Value, &'static str> {
    let id = valid_content_id(&form.content_id).ok_or(t.error_content_id)?;
    let kind = valid_type(&form.content_type).ok_or(t.error_content_type)?;
    let name = valid_title(&form.name, t)?;
    Ok(json!({
        "content_id": id,
        "content_type": kind,
        "name": name,
        "poster": null,
        "poster_shape": "POSTER",
        "background": null,
        "description": null,
        "release_info": null,
        "imdb_rating": null,
        "genres": [],
        "addon_base_url": null,
        "added_at": now,
    }))
}

/// The `p_items` element of `sync_push_watched_items`.
fn watched_item(
    form: &ItemForm,
    t: &'static Texts,
    tz: &TimeZone,
    now: i64,
) -> Result<Value, &'static str> {
    let id = valid_content_id(&form.content_id).ok_or(t.error_content_id)?;
    let kind = valid_type(&form.content_type).ok_or(t.error_content_type)?;
    let title = valid_title(&form.name, t)?;
    let episode = if kind == "series" {
        parse_episode(form).map_err(|()| t.error_episode)?
    } else {
        None
    };
    let watched_at = if form.watched_at.trim().is_empty() {
        now
    } else {
        time::parse_local(tz, &form.watched_at).map_err(|e| match e {
            LocalTimeError::Invalid => t.error_watched_at,
            LocalTimeError::Gap => t.error_watched_at_gap,
        })?
    };
    Ok(json!({
        "content_id": id,
        "content_type": kind,
        "title": title,
        "season": episode.map(|(s, _)| s),
        "episode": episode.map(|(_, e)| e),
        "watched_at": watched_at,
    }))
}

/// Keys in first-seen order without repeats.
#[derive(Default)]
struct Keys {
    list: Vec<String>,
    seen: HashSet<String>,
}

impl Keys {
    fn push(&mut self, key: String) {
        if !key.trim().is_empty() && self.seen.insert(key.clone()) {
            self.list.push(key);
        }
    }
}

/// The keys the dashboard deletes for a progress row: the stored key, the
/// content id, and for episodes also `{id}_s{n}e{m}`. Stored values are sent
/// unchanged (a trimmed key would not match a stored one with spaces).
fn progress_keys(
    key: &str,
    content_id: &str,
    content_type: &str,
    season: Option<i64>,
    episode: Option<i64>,
) -> Vec<String> {
    let mut keys = Keys::default();
    keys.push(key.to_owned());
    let id = content_id;
    if !id.trim().is_empty() {
        keys.push(id.to_owned());
        if !content_type.trim().eq_ignore_ascii_case("movie")
            && let (Some(s), Some(e)) = (season, episode)
        {
            keys.push(format!("{id}_s{s}e{e}"));
        }
    }
    keys.list
}

fn progress_delete_keys(form: &ItemForm) -> Option<Vec<String>> {
    let key = valid_key(&form.progress_key)?;
    let id = valid_key(&form.content_id)?;
    let kind = valid_key(&form.content_type)?;
    let season = parse_index(&form.season, MAX_SEASON).ok()?;
    let episode = parse_index(&form.episode, MAX_EPISODE).ok()?;
    Some(progress_keys(&key, &id, &kind, season, episode))
}

fn library_delete_key(form: &ItemForm) -> Option<Value> {
    let id = valid_key(&form.content_id)?;
    let kind = valid_key(&form.content_type)?;
    Some(json!({"content_id": id, "content_type": kind}))
}

/// `{content_id[, season][, episode]}` as the dashboard builds it.
fn watched_key(content_id: &str, season: Option<i64>, episode: Option<i64>) -> Value {
    let mut key = json!({"content_id": content_id});
    if let Some(s) = season {
        key["season"] = json!(s);
    }
    if let Some(e) = episode {
        key["episode"] = json!(e);
    }
    key
}

/// The key of one watched record; with the record's fixed episode id
/// (`video_id`, newer apps) the RPC deletes exactly that record, not every
/// record with the same numbers.
fn watched_delete_key(form: &ItemForm) -> Option<Value> {
    let id = valid_key(&form.content_id)?;
    let season = parse_index(&form.season, MAX_SEASON).ok()?;
    let episode = parse_index(&form.episode, MAX_EPISODE).ok()?;
    let mut key = watched_key(&id, season, episode);
    if let Some(video_id) = form.video_id.as_deref().filter(|v| !v.trim().is_empty()) {
        key["video_id"] = json!(valid_key(video_id)?);
    }
    Some(key)
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// A stored epoch time in the UI zone, or `–` for none.
fn format_opt(tz: &TimeZone, lang: Lang, ms: Option<i64>) -> String {
    match ms {
        Some(ms) if ms > 0 => time::format_minutes(tz, lang, ms),
        _ => "–".to_owned(),
    }
}

/// `h:mm:ss` or `m:ss`, as the dashboard shows positions.
fn format_clock(ms: i64) -> String {
    let total = ms.max(0) / 1000;
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Watched share in percent, 0..=100 (dashboard: rounded).
fn percent(position: i64, duration: i64) -> i64 {
    if duration <= 0 {
        return 0;
    }
    ((position as f64 / duration as f64 * 100.0).round() as i64).clamp(0, 100)
}

// ---------------------------------------------------------------------------
// Views and templates
// ---------------------------------------------------------------------------

fn type_label(t: &'static Texts, content_type: &str) -> String {
    match content_type.trim() {
        "movie" => t.type_movie.to_owned(),
        "series" => t.type_series.to_owned(),
        other => other.to_owned(),
    }
}

/// How a row's episode is shown: for a fixed episode id
/// (`<series>:tvdb:<episode>`) whose series' `meta` Tivio has cached, its
/// numbers in Tivio's order and its title
/// ([`crate::series_meta::cached_episode`], never a network call);
/// otherwise the stored numbers without a title.
struct EpisodeShown {
    label: Option<String>,
    title: Option<String>,
}

impl EpisodeShown {
    fn new(
        t: &'static Texts,
        video_id: Option<&str>,
        season: Option<i64>,
        episode: Option<i64>,
    ) -> EpisodeShown {
        match video_id.and_then(crate::series_meta::cached_episode) {
            Some(cached) => EpisodeShown {
                label: episode_label(
                    t,
                    Some(i64::from(cached.season)),
                    Some(i64::from(cached.episode)),
                ),
                title: Some(cached.title).filter(|title| !title.trim().is_empty()),
            },
            None => EpisodeShown {
                label: episode_label(t, season, episode),
                title: None,
            },
        }
    }
}

fn episode_label(t: &'static Texts, season: Option<i64>, episode: Option<i64>) -> Option<String> {
    match (season, episode) {
        (Some(s), Some(e)) => Some(format!("{}{s:02}{}{e:02}", t.season_short, t.episode_short)),
        (Some(s), None) => Some(format!("{}{s:02}", t.season_short)),
        _ => None,
    }
}

fn opt_number(n: Option<i64>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

/// TMDB's `language` for the UI language.
fn tmdb_language(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "de-DE",
        Lang::En => "en-US",
    }
}

/// Where the apps store the TMDB language (TV and mobile alike).
const TMDB_LANGUAGE_PATH: &str = "tmdb_settings.tmdb_language";

/// The profile's TMDB language: the one stored in the mobile snapshot, else
/// in the TV one ([`normal_language`]); `None` when neither stores one, it
/// is not valid or the snapshots cannot be read.
async fn profile_language(api: &UserApi<'_>, profil: i16) -> Option<&'static str> {
    let (mobile, tv) = tokio::join!(
        Snapshot::pull(api, Platform::Mobile, profil),
        Snapshot::pull(api, Platform::Tv, profil),
    );
    stored_language(
        mobile.ok().map(|s| s.blob).as_ref(),
        tv.ok().map(|s| s.blob).as_ref(),
    )
}

/// The TMDB language of the snapshots: the first valid one, mobile before
/// TV ([`normal_language`]).
pub(crate) fn stored_language(mobile: Option<&Value>, tv: Option<&Value>) -> Option<&'static str> {
    [(Platform::Mobile, mobile), (Platform::Tv, tv)]
        .into_iter()
        .find_map(|(platform, blob)| {
            match schema::stored(platform.schema(), TMDB_LANGUAGE_PATH, blob?)? {
                Value::String(s) => normal_language(&s),
                _ => None,
            }
        })
}

/// The TMDB languages a profile setting may ask for, in TMDB's form: the
/// languages and regions the apps offer (`languages` and `languages_tmdb`
/// of the settings schema, normalized), and `es-MX` for Latin American
/// Spanish (`es-419`), which TMDB does not have as such. A test keeps this
/// in step with the schema.
const TMDB_LANGUAGES: &[&str] = &[
    "af", "am", "ar", "az", "be", "bg", "bn", "bs", "ca", "cs", "cy", "da", "de", "el", "en",
    "en-AU", "en-CA", "en-GB", "es", "es-MX", "et", "eu", "fa", "fi", "fr", "ga", "gl", "gu", "he",
    "hi", "hr", "hu", "hy", "id", "is", "it", "ja", "ka", "kk", "km", "kn", "ko", "lo", "lt", "lv",
    "mk", "ml", "mn", "mr", "ms", "mt", "my", "ne", "nl", "no", "pa", "pl", "pt", "pt-BR", "ro",
    "ru", "si", "sk", "sl", "sq", "sr", "sv", "sw", "ta", "te", "th", "tl", "tr", "uk", "ur", "uz",
    "vi", "zh", "zh-CN", "zh-TW", "zu",
];

/// `value` as TMDB expects it, if its language is one of
/// [`TMDB_LANGUAGES`]: `xx`, `xx-YY` (`pt_br` → `pt-BR`; a region not in
/// the list → `xx`), or a numeric region (`es-419` → `es-MX`, others →
/// `xx`).
fn normal_language(value: &str) -> Option<&'static str> {
    let known = |form: &str| {
        TMDB_LANGUAGES
            .iter()
            .copied()
            .find(|l| l.eq_ignore_ascii_case(form))
    };
    match language_form(value)? {
        LanguageForm::Numeric(language, region) => match (language.as_str(), region.as_str()) {
            ("es", "419") => Some("es-MX"),
            _ => known(&language),
        },
        LanguageForm::Plain(form) => known(&form).or_else(|| known(form.split('-').next()?)),
    }
}

/// A language setting in TMDB's form.
enum LanguageForm {
    /// `xx` or `xx-YY`.
    Plain(String),
    /// `xx` and a numeric region (`419`).
    Numeric(String, String),
}

/// Two letters, optionally `-` (or `_`) and a region of two letters or
/// three digits.
fn language_form(value: &str) -> Option<LanguageForm> {
    let value = value.trim();
    let (language, region) = match value.split_once(['-', '_']) {
        Some((language, region)) => (language, Some(region)),
        None => (value, None),
    };
    let letters = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic());
    let digits = |s: &str| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit());
    if !letters(language) {
        return None;
    }
    let language = language.to_ascii_lowercase();
    match region {
        None => Some(LanguageForm::Plain(language)),
        Some(r) if letters(r) => Some(LanguageForm::Plain(format!(
            "{language}-{}",
            r.to_ascii_uppercase()
        ))),
        Some(r) if digits(r) => Some(LanguageForm::Numeric(language, r.to_owned())),
        Some(_) => None,
    }
}

/// What a content type is looked up as; other types are not looked up.
fn media_kind(content_type: &str) -> Option<MediaKind> {
    match content_type.trim().to_ascii_lowercase().as_str() {
        "movie" => Some(MediaKind::Movie),
        "series" | "tv" => Some(MediaKind::Series),
        _ => None,
    }
}

/// The metadata of `wanted` (repeats looked up once) that is cached or
/// arrives within `wait`. Each lookup runs as its own task, so one still
/// running when the wait ends completes in the background and fills the
/// cache for the next load. Without an API key nothing is looked up.
async fn lookup_meta(
    tmdb: &ScopedTmdb,
    wanted: Vec<(TitleId, MediaKind)>,
    language: &'static str,
    wait: Duration,
) -> HashMap<(TitleId, MediaKind), TitleMeta> {
    let mut found = HashMap::new();
    if !tmdb.enabled() {
        return found;
    }
    let mut tasks = tokio::task::JoinSet::new();
    let mut seen = HashSet::new();
    for (id, kind) in wanted {
        if !seen.insert((id.clone(), kind)) {
            continue;
        }
        match tmdb.cached_meta(&id, kind, language) {
            Some(Some(meta)) => {
                found.insert((id, kind), meta);
            }
            Some(None) => {}
            None => {
                let tmdb = tmdb.clone();
                tasks.spawn(async move {
                    let meta = tmdb.meta(&id, kind, language).await;
                    ((id, kind), meta)
                });
            }
        }
    }
    let deadline = tokio::time::Instant::now() + wait;
    while !tasks.is_empty() {
        match tokio::time::timeout_at(deadline, tasks.join_next()).await {
            Ok(Some(Ok((key, Some(meta))))) => {
                found.insert(key, meta);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {
                tasks.detach_all();
                break;
            }
        }
    }
    found
}

/// What a card shows besides the row's own fields: heading, poster and
/// overview, from the stored row or TMDB.
struct Card {
    /// The title, or the id when there is none.
    heading: String,
    /// Whether the heading is a title (the id then follows the type).
    has_title: bool,
    poster: Option<String>,
    overview: String,
    /// TMDB's year (rows store none); `None` without TMDB or a date.
    year: Option<u16>,
    /// The TMDB lookup this card wants, if any.
    lookup: Option<(TitleId, MediaKind)>,
    /// TMDB's title, poster and overview win over the stored ones.
    tmdb_first: bool,
}

impl Card {
    /// A card for `content_id` with the stored title, poster and overview
    /// (empty when the row has none). `look_up` says whether TMDB is asked
    /// (only possible for `tt…`/`tmdb:…` ids of movies and series).
    fn new(
        content_id: &str,
        content_type: &str,
        title: &str,
        poster: Option<String>,
        overview: String,
        look_up: bool,
    ) -> Card {
        let title = title.trim();
        let lookup = if look_up {
            TitleId::parse(content_id).zip(media_kind(content_type))
        } else {
            None
        };
        Card {
            heading: if title.is_empty() {
                content_id.to_owned()
            } else {
                title.to_owned()
            },
            has_title: !title.is_empty(),
            poster,
            overview,
            year: None,
            lookup,
            tmdb_first: false,
        }
    }

    /// Shows TMDB's metadata instead of the stored one, as far as TMDB has
    /// it.
    fn tmdb_first(mut self) -> Card {
        self.tmdb_first = true;
        self
    }

    /// Fills what the row does not have from TMDB (stored values win), or
    /// with [`Card::tmdb_first`] replaces what TMDB has.
    fn apply(&mut self, meta: &TitleMeta) {
        self.year = meta.year;
        if self.tmdb_first {
            if !meta.title.trim().is_empty() {
                self.heading = meta.title.clone();
                self.has_title = true;
            }
            if meta.poster.is_some() {
                self.poster = meta.poster.clone();
            }
            if !meta.overview.trim().is_empty() {
                self.overview = meta.overview.clone();
            }
            return;
        }
        if !self.has_title {
            self.heading = meta.title.clone();
            self.has_title = true;
        }
        if self.poster.is_none() {
            self.poster = meta.poster.clone();
        }
        if self.overview.is_empty() {
            self.overview = meta.overview.clone();
        }
    }
}

/// A stored poster the page may show: an `https://` URL without whitespace,
/// quotes or angle brackets (the CSP allows `https:` images only).
fn stored_poster(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    let ok = value.len() <= POSTER_URL_MAX_LEN
        && value.len() > "https://".len()
        && value
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        && !value.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '\\')
        });
    ok.then(|| value.to_owned())
}

/// A stored description: trimmed, without control characters, capped.
fn stored_text(value: Option<&str>, max: usize) -> String {
    value
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect()
}

struct ProgressView {
    key: String,
    content_id: String,
    content_type: String,
    video_id: String,
    type_label: String,
    episode_label: Option<String>,
    /// The episode's title from Tivio's cached `meta` ([`EpisodeShown`]).
    episode_title: Option<String>,
    season: String,
    episode: String,
    clock: String,
    /// Position and duration as the edit form takes them.
    position_input: String,
    duration_input: String,
    percent: i64,
    last_watched: String,
    card: Card,
}

impl ProgressView {
    fn new(row: &ProgressRow, lang: Lang, tz: &TimeZone) -> ProgressView {
        let t = lang.texts();
        let position = row.position.unwrap_or(0);
        let duration = row.duration.unwrap_or(0);
        let shown = EpisodeShown::new(t, row.video_id.as_deref(), row.season, row.episode);
        ProgressView {
            key: row.progress_key.clone(),
            content_id: row.content_id.clone(),
            content_type: row.content_type.clone(),
            video_id: row.video_id.clone().unwrap_or_default(),
            type_label: type_label(t, &row.content_type),
            episode_label: shown.label,
            episode_title: shown.title,
            season: opt_number(row.season),
            episode: opt_number(row.episode),
            clock: format!("{} / {}", format_clock(position), format_clock(duration)),
            position_input: format_clock(position),
            duration_input: format_clock(duration),
            percent: percent(position, duration),
            last_watched: format_opt(tz, lang, row.last_watched),
            card: Card::new(
                &row.content_id,
                &row.content_type,
                "",
                None,
                String::new(),
                true,
            ),
        }
    }
}

struct LibraryView {
    content_id: String,
    content_type: String,
    type_label: String,
    card: Card,
}

impl LibraryView {
    fn new(row: &LibraryRow, lang: Lang) -> LibraryView {
        let name = row.name.as_deref().unwrap_or("").trim();
        let poster = stored_poster(row.poster.as_deref());
        LibraryView {
            content_id: row.content_id.clone(),
            content_type: row.content_type.clone(),
            type_label: type_label(lang.texts(), &row.content_type),
            card: Card::new(
                &row.content_id,
                &row.content_type,
                name,
                poster,
                stored_text(row.description.as_deref(), DESCRIPTION_MAX_CHARS),
                true,
            )
            // Like progress and watched: what the apps show, in the
            // profile's language; the add-on's data only as a fallback.
            .tmdb_first(),
        }
    }
}

struct WatchedView {
    content_id: String,
    /// The stored fixed episode id; empty without one.
    video_id: String,
    type_label: String,
    episode_label: Option<String>,
    /// The episode's title from Tivio's cached `meta` ([`EpisodeShown`]).
    episode_title: Option<String>,
    season: String,
    episode: String,
    watched: String,
    card: Card,
}

impl WatchedView {
    fn new(row: &WatchedRow, lang: Lang, tz: &TimeZone) -> WatchedView {
        let t = lang.texts();
        let shown = EpisodeShown::new(t, row.video_id.as_deref(), row.season, row.episode);
        WatchedView {
            content_id: row.content_id.clone(),
            video_id: row.video_id.clone().unwrap_or_default(),
            type_label: type_label(t, &row.content_type),
            episode_label: shown.label,
            episode_title: shown.title,
            season: opt_number(row.season),
            episode: opt_number(row.episode),
            watched: format_opt(tz, lang, row.watched_at),
            card: Card::new(
                &row.content_id,
                &row.content_type,
                row.title.as_deref().unwrap_or(""),
                None,
                String::new(),
                true,
            ),
        }
    }
}

#[derive(Template)]
#[template(path = "progress.html")]
struct ProgressTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    base: &'static str,
    profil: i16,
    count_label: String,
    error: Option<&'a str>,
    /// A hint that is not an error (an entry the RPC skipped).
    notice: Option<&'a str>,
    hide: bool,
    all_completed: bool,
    can_delete_all: bool,
    rows: Vec<ProgressView>,
    form: &'a FormState,
}

#[derive(Template)]
#[template(path = "library.html")]
struct LibraryTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    base: &'static str,
    profil: i16,
    count_label: String,
    error: Option<&'a str>,
    page: usize,
    has_prev: bool,
    has_next: bool,
    rows: Vec<LibraryView>,
    form: &'a FormState,
}

#[derive(Template)]
#[template(path = "watched.html")]
struct WatchedTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    base: &'static str,
    profil: i16,
    count_label: String,
    error: Option<&'a str>,
    page: usize,
    has_prev: bool,
    has_next: bool,
    can_delete_all: bool,
    rows: Vec<WatchedView>,
    form: &'a FormState,
}

// ---------------------------------------------------------------------------
// Overview counters
// ---------------------------------------------------------------------------

/// A counter card of the overview, linking to its page.
pub struct Counter {
    pub label: &'static str,
    pub value: i64,
    pub href: String,
}

/// The sync part of the overview for one profile.
pub struct SyncSummary {
    /// The profile shown (the requested one, or 1 when it is gone).
    pub profile_index: i16,
    pub profile_name: String,
    pub profile_avatar: super::avatar::Avatar,
    pub last_sync: String,
    pub counters: Vec<Counter>,
    /// The profile whose add-on list applies and its add-on count (the
    /// visible ones, as on the add-ons page).
    pub addon_source: i16,
    pub addon_count: i64,
}

#[derive(Deserialize)]
struct SessionRow {
    #[serde(default)]
    last_active_at: Option<String>,
    /// The session of this request (Tivio's own, should it be listed).
    #[serde(default)]
    is_current: Option<bool>,
}

/// Counters of profile `requested` (profile 1 when the account has no such
/// profile), as the Nuvio dashboard's overview shows them: the add-ons of
/// the profile whose list applies, the rest of the profile itself.
/// "Letzte App-Aktivität" is the latest activity of a Nuvio app session other
/// than the current one (`list_my_sessions`); the dashboard's "Last Sync" is
/// the time of its own last action, which means nothing here.
pub async fn overview_summary(
    api: &UserApi<'_>,
    user: crate::db::UserId,
    lang: Lang,
    tz: &TimeZone,
    requested: i16,
) -> Result<SyncSummary, SyncError> {
    let t = lang.texts();
    let profiles = sync::load_profiles(api, t).await?;
    let profile = profiles
        .iter()
        .find(|p| p.index == requested)
        .unwrap_or(&profiles[0])
        .clone();
    let index = profile.index;
    let counts: Value = api.rpc("get_sync_overview", json!({})).await?;
    let collections: Value = api
        .rpc("sync_pull_collections", json!({"p_profile_id": index}))
        .await?;
    let last_sync = match api
        .rpc::<Vec<SessionRow>>("list_my_sessions", json!({}))
        .await
    {
        Ok(rows) => rows
            .iter()
            .filter(|r| r.is_current != Some(true))
            .filter_map(|r| r.last_active_at.as_deref().and_then(time::parse_timestamp))
            .max()
            .map_or_else(
                || t.overview_never.to_owned(),
                |ms| time::format_minutes(tz, lang, ms),
            ),
        Err(SyncError::Unauthorized) => return Err(SyncError::Unauthorized),
        Err(_) => "–".to_owned(),
    };
    let count = |key: &str, profile: i16| counts[key][profile.to_string()].as_i64().unwrap_or(0);
    let collection_rows = match &collections {
        Value::Array(rows) => rows.first().cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    let collection_count = collection_rows["collections_json"]
        .as_array()
        .map_or(0, |c| c.len() as i64);
    let addons_of = if profile.uses_primary_addons {
        1
    } else {
        index
    };
    // `get_sync_overview` counts the managed Tivio add-on too, which the
    // add-ons page does not list; count the visible ones instead.
    let addon_count = api
        .count(
            "addons",
            &super::sync_list::visible_addons_query(user, addons_of),
        )
        .await?
        .map_or(0, |n| i64::try_from(n).unwrap_or(i64::MAX));
    // The pages show the active profile, which this one is (or becomes).
    let link = |path: &str| path.to_owned();
    let counters = vec![
        Counter {
            label: t.nav_addons,
            value: addon_count,
            href: link("/manage/addons"),
        },
        Counter {
            label: t.nav_progress,
            value: count("watch_progress", index),
            href: link(Section::Progress.base()),
        },
        Counter {
            label: t.nav_library,
            value: count("library_items", index),
            href: link(Section::Library.base()),
        },
        Counter {
            label: t.nav_collections,
            value: collection_count,
            href: link("/manage/sammlungen"),
        },
        Counter {
            label: t.nav_watched,
            value: count("watched_items", index),
            href: link(Section::Watched.base()),
        },
    ];
    Ok(SyncSummary {
        profile_index: index,
        profile_avatar: profile.avatar,
        profile_name: profile.name,
        last_sync,
        counters,
        addon_source: addons_of,
        addon_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> &'static Texts {
        Lang::De.texts()
    }

    #[test]
    fn content_ids() {
        for ok in [
            "tt0133093",
            "tmdb:603",
            "kitsu:1",
            "tvdb:81189",
            "mal:anime-1",
        ] {
            assert_eq!(valid_content_id(ok).as_deref(), Some(ok), "{ok}");
        }
        assert_eq!(valid_content_id(" tt1 ").as_deref(), Some("tt1"));
        for bad in [
            "", "tt", "ttabc", "603", "tmdb:", ":603", "TMDB:603", "tt 1", "a b:c", "x\u{0}:1",
        ] {
            assert_eq!(valid_content_id(bad), None, "{bad}");
        }
        assert_eq!(valid_content_id(&format!("tt{}", "1".repeat(300))), None);
    }

    #[test]
    fn times() {
        assert_eq!(parse_time_ms("47"), Some(47 * 60_000));
        assert_eq!(parse_time_ms("12:30"), Some(750_000));
        assert_eq!(parse_time_ms("1:00:00"), Some(3_600_000));
        assert_eq!(parse_time_ms("100:00:00"), Some(MAX_DURATION_MS));
        for bad in [
            "",
            "x",
            "1:60",
            "1:2:60",
            "-5",
            "1.5",
            "1::2",
            "100:00:01",
            "99999999999",
        ] {
            assert_eq!(parse_time_ms(bad), None, "{bad}");
        }
        assert_eq!(format_clock(2_520_000), "42:00");
        assert_eq!(format_clock(8_160_000), "2:16:00");
        assert_eq!(format_clock(-1), "0:00");
        assert_eq!(percent(2_520_000, 8_160_000), 31);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(10, 5), 100);
    }

    #[test]
    fn progress_keys_like_the_dashboard() {
        assert_eq!(progress_keys("tt1", "tt1", "movie", None, None), ["tt1"]);
        assert_eq!(
            progress_keys("tt2_s1e2", "tt2", "series", Some(1), Some(2)),
            ["tt2_s1e2", "tt2"]
        );
        assert_eq!(
            progress_keys("eigener", "tt2", "series", Some(1), Some(2)),
            ["eigener", "tt2", "tt2_s1e2"]
        );
        assert_eq!(
            progress_keys("tt3", "tt3", "Movie", Some(1), Some(1)),
            ["tt3"]
        );
    }

    #[test]
    fn progress_entry_requires_episode_for_series() {
        let form = ItemForm {
            content_id: "tt1".into(),
            content_type: "series".into(),
            season: "1".into(),
            duration: "10".into(),
            ..ItemForm::default()
        };
        assert_eq!(progress_entry(&form, t(), 0), Err(t().error_episode));
        let form = ItemForm {
            episode: "0".into(),
            ..form
        };
        let entry = progress_entry(&form, t(), 7).unwrap();
        assert_eq!(entry["progress_key"], "tt1_s1e0");
        assert_eq!(entry["position"], 0);
        assert_eq!(entry["last_watched"], 7);
    }

    #[test]
    fn tmdb_language_from_the_snapshots() {
        let typed = |v: &str| json!({"features": {"tmdb_settings": {"tmdb_language": {"type": "string", "value": v}}}});
        let (de, en) = (typed("de"), typed("en"));
        assert_eq!(stored_language(Some(&de), Some(&en)), Some("de"));
        assert_eq!(stored_language(Some(&json!({})), Some(&en)), Some("en"));
        assert_eq!(stored_language(None, Some(&en)), Some("en"));
        assert_eq!(stored_language(Some(&json!({})), None), None);
        assert_eq!(stored_language(Some(&typed("pt_br")), None), Some("pt-BR"));
        assert_eq!(
            stored_language(Some(&typed(" EN-gb ")), None),
            Some("en-GB")
        );
        // Latin American Spanish: TMDB knows it as es-MX.
        assert_eq!(stored_language(Some(&typed("es-419")), None), Some("es-MX"));
        // Another numeric region: the language.
        assert_eq!(stored_language(Some(&typed("fr-150")), None), Some("fr"));
        // A region the list does not have: the language.
        assert_eq!(stored_language(Some(&typed("fr-fr")), None), Some("fr"));
        // The first valid one: mobile invalid or empty, TV used.
        let gb = typed("en-GB");
        for bad in [" ", "deu", "de-DEU", "xx", "de-", "d1", "es-41", "xx-XX"] {
            assert_eq!(
                stored_language(Some(&typed(bad)), Some(&gb)),
                Some("en-GB"),
                "{bad}"
            );
            assert_eq!(stored_language(Some(&typed(bad)), None), None, "{bad}");
        }
    }

    /// Every language the apps offer has its TMDB form in the list.
    #[test]
    fn tmdb_languages_cover_the_apps_choices() {
        for platform in [Platform::Mobile, Platform::Tv] {
            let field = platform.schema().field(TMDB_LANGUAGE_PATH).unwrap();
            for choice in &field.options {
                let value = choice.value.as_str().unwrap();
                if value == "none" || value.is_empty() {
                    continue;
                }
                let normal = normal_language(value).unwrap_or_else(|| panic!("{value}"));
                assert!(
                    normal.eq_ignore_ascii_case(&value.replace('_', "-"))
                        || (value == "es-419" && normal == "es-MX"),
                    "{value} → {normal}"
                );
            }
        }
    }

    #[test]
    fn titles_are_limited() {
        assert_eq!(valid_title(" Matrix ", t()).as_deref(), Ok("Matrix"));
        assert!(valid_title(&"x".repeat(201), t()).is_err());
        assert!(valid_title("a\u{7}b", t()).is_err());
    }
}
