//! Watch progress, library and watched history of a profile (Nuvio dashboard
//! sections "Watch Progress", "Library" and "Watched") and the sync counters
//! of the overview.
//!
//! Every call is one the Nuvio dashboard makes, with the user's own access
//! token through Kong (spec 7.9, ruling R28); the RPCs record the sync
//! events, so the apps pick the changes up:
//!
//! - Progress: `sync_pull_watch_progress` (`p_limit` 50 for the list, without
//!   a limit for "delete all"), `sync_push_watch_progress` (`p_entries`),
//!   `sync_delete_watch_progress` (`p_keys`: the stored key, the content id
//!   and for episodes `{id}_s{n}e{m}`, as the dashboard sends them).
//! - Library: `sync_pull_library` in steps of 500 (`p_limit`, `p_offset`),
//!   `sync_push_library_items` (`p_items`), `sync_delete_library_items`
//!   (`p_keys` of `{content_id, content_type}`, at most 500 per call).
//! - Watched: `sync_pull_watched_items` (`p_page`, `p_page_size` 50), the
//!   exact count of `watched_items` (`select=id`, `Prefer: count=exact`),
//!   `sync_push_watched_items` (`p_items`), `sync_delete_watched_items`
//!   (`p_keys` of `{content_id[, season, episode]}`); "delete all" takes
//!   pages of 1000 from the start until none are left.
//! - Overview: `get_sync_overview` (counts per profile),
//!   `sync_pull_collections` (number of collections) and `list_my_sessions`
//!   (last activity of a Nuvio app).
//!
//! The rows only carry ids; titles are not looked up (no TMDB calls here).

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::sync::{self, ProfileParam, ProfileTab, SyncProfile, UserApi};
use super::{Account, layout};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::nuvio::NuvioError;
use crate::session::{SessionData, UserSession};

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
    DeleteAll,
}

/// `GET base`, `POST base/hinzufuegen`, `POST base/loeschen`,
/// `POST base/alle-loeschen` for each section.
pub fn routes() -> Router<AppState> {
    [Section::Progress, Section::Library, Section::Watched]
        .into_iter()
        .fold(Router::new(), |router, section| {
            router.merge(section_routes(section))
        })
}

fn section_routes(section: Section) -> Router<AppState> {
    let base = section.base();
    Router::new()
        .route(
            base,
            get(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      UserSession(session): UserSession,
                      profil: ProfileParam,
                      Query(view): Query<View>| async move {
                    handle(
                        section,
                        &state,
                        lang,
                        &account,
                        session,
                        profil,
                        Op::Show(view),
                    )
                    .await
                },
            ),
        )
        .route(
            &format!("{base}/hinzufuegen"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      UserSession(session): UserSession,
                      profil: ProfileParam,
                      Form(form): Form<ItemForm>| async move {
                    handle(
                        section,
                        &state,
                        lang,
                        &account,
                        session,
                        profil,
                        Op::Add(form),
                    )
                    .await
                },
            ),
        )
        .route(
            &format!("{base}/loeschen"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      UserSession(session): UserSession,
                      profil: ProfileParam,
                      Form(form): Form<ItemForm>| async move {
                    let op = Op::Delete(form);
                    handle(section, &state, lang, &account, session, profil, op).await
                },
            ),
        )
        .route(
            &format!("{base}/alle-loeschen"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      UserSession(session): UserSession,
                      profil: ProfileParam| async move {
                    handle(
                        section,
                        &state,
                        lang,
                        &account,
                        session,
                        profil,
                        Op::DeleteAll,
                    )
                    .await
                },
            ),
        )
}

/// Runs `op` with the user's Kong access and adds a renewed session cookie.
async fn handle(
    section: Section,
    state: &AppState,
    lang: Lang,
    account: &Account,
    session: SessionData,
    ProfileParam(profil): ProfileParam,
    op: Op,
) -> Response {
    let api = UserApi::new(state, session);
    let response = run(section, lang, account, &api, profil, op).await;
    api.finish(response)
}

async fn run(
    section: Section,
    lang: Lang,
    account: &Account,
    api: &UserApi<'_>,
    profil: Option<i16>,
    op: Op,
) -> Response {
    let t = lang.texts();
    let Some(profil) = profil else {
        return sync::error_page(
            lang,
            account,
            section.nav(),
            section.title(t),
            StatusCode::BAD_REQUEST,
            t.error_sync_profile,
        );
    };
    let ctx = match Ctx::load(section, lang, account, api, profil).await {
        Ok(ctx) => ctx,
        Err(response) => return *response,
    };
    match op {
        Op::Show(view) => {
            ctx.show(StatusCode::OK, None, &view, &FormState::default())
                .await
        }
        Op::Add(form) => ctx.add(form).await,
        Op::Delete(form) => ctx.delete(form).await,
        Op::DeleteAll => ctx.delete_all().await,
    }
}

/// The view state of a list: `?seite=P` and `?ausblenden=1`.
#[derive(Debug, Default, Deserialize)]
struct View {
    #[serde(default)]
    seite: Option<String>,
    #[serde(default)]
    ausblenden: Option<String>,
}

impl View {
    fn page(&self) -> usize {
        parse_page(self.seite.as_deref().unwrap_or(""))
    }

    fn hide_completed(&self) -> bool {
        self.ausblenden.as_deref() == Some("1")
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
}

// ---------------------------------------------------------------------------
// Request context
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    section: Section,
    lang: Lang,
    account: &'a Account,
    api: &'a UserApi<'a>,
    profil: i16,
    profiles: Vec<SyncProfile>,
}

impl<'a> Ctx<'a> {
    async fn load(
        section: Section,
        lang: Lang,
        account: &'a Account,
        api: &'a UserApi<'a>,
        profil: i16,
    ) -> Result<Ctx<'a>, Box<Response>> {
        let t = lang.texts();
        let title = section.title(t);
        let profiles = sync::load_profiles(api, t)
            .await
            .map_err(|e| Box::new(sync::failure(lang, account, section.nav(), title, e)))?;
        if !profiles.iter().any(|p| p.index == profil) {
            return Err(Box::new(sync::error_page(
                lang,
                account,
                section.nav(),
                title,
                StatusCode::NOT_FOUND,
                t.error_sync_profile_missing,
            )));
        }
        Ok(Ctx {
            section,
            lang,
            account,
            api,
            profil,
            profiles,
        })
    }

    fn t(&self) -> &'static Texts {
        self.lang.texts()
    }

    /// The page cannot be shown at all (list not loadable).
    fn fail(&self, error: NuvioError) -> Response {
        sync::failure(
            self.lang,
            self.account,
            self.section.nav(),
            self.section.title(self.t()),
            error,
        )
    }

    /// Back to the list, keeping the view state of `form`.
    fn back(&self, form: &ItemForm) -> Response {
        let mut url = format!("{}?profil={}", self.section.base(), self.profil);
        match self.section {
            Section::Progress if form.ausblenden == "1" => url.push_str("&ausblenden=1"),
            Section::Library | Section::Watched => {
                let page = parse_page(&form.seite);
                if page > 1 {
                    url.push_str(&format!("&seite={page}"));
                }
            }
            Section::Progress => {}
        }
        Redirect::to(&url).into_response()
    }

    /// A write failed: back to the list with a friendly message.
    async fn write_failed(&self, error: NuvioError, view: &View, form: &FormState) -> Response {
        if error == NuvioError::Unauthorized {
            return sync::session_rejected();
        }
        let (status, message) = sync::failure_parts(self.t(), error);
        self.show(status, Some(message), view, form).await
    }

    fn frame(&self, status: StatusCode, body: String) -> Response {
        let title = self.section.title(self.t());
        (
            status,
            layout::page(
                self.lang,
                title,
                Some(self.account.viewer(self.section.nav())),
                body,
            ),
        )
            .into_response()
    }

    fn tabs(&self) -> Vec<ProfileTab> {
        sync::tabs(self.section.base(), &self.profiles, self.profil)
    }

    /// Loads the list and renders the page.
    async fn show(
        &self,
        status: StatusCode,
        error: Option<&str>,
        view: &View,
        form: &FormState,
    ) -> Response {
        match self.section {
            Section::Progress => match self.pull_progress(Some(PROGRESS_LIMIT)).await {
                Ok(rows) => self.progress_page(status, error, view, form, rows).await,
                Err(e) => self.fail(e),
            },
            Section::Library => match self.pull_library().await {
                Ok(rows) => self.library_page(status, error, view, form, &rows),
                Err(e) => self.fail(e),
            },
            Section::Watched => {
                let page = view.page();
                match self.pull_watched(page, WATCHED_PAGE).await {
                    Ok(rows) => self.watched_page(status, error, page, form, rows).await,
                    Err(e) => self.fail(e),
                }
            }
        }
    }

    async fn add(&self, form: ItemForm) -> Response {
        let view = form.view();
        let state = FormState::of(&form);
        let checked = match self.section {
            Section::Progress => progress_entry(&form, self.t(), now_ms()),
            Section::Library => library_item(&form, self.t(), now_ms()),
            Section::Watched => watched_item(&form, self.t(), now_ms()),
        };
        let item = match checked {
            Ok(item) => item,
            Err(message) => {
                return self
                    .show(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Some(message),
                        &view,
                        &state,
                    )
                    .await;
            }
        };
        let result = match self.section {
            Section::Progress => {
                let args = json!({"p_entries": [item], "p_profile_id": self.profil});
                self.api
                    .rpc::<Value>("sync_push_watch_progress", args)
                    .await
            }
            Section::Library => {
                // The push replaces an existing item's metadata (poster …)
                // with the empty form values; refuse instead.
                let rows = match self.pull_library().await {
                    Ok(rows) => rows,
                    Err(e) => return self.fail(e),
                };
                if rows.iter().any(|r| {
                    r.content_id == item["content_id"] && r.content_type == item["content_type"]
                }) {
                    return self.library_page(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Some(self.t().library_duplicate),
                        &view,
                        &state,
                        &rows,
                    );
                }
                let args = json!({"p_items": [item], "p_profile_id": self.profil});
                self.api.rpc::<Value>("sync_push_library_items", args).await
            }
            Section::Watched => {
                let args = json!({"p_items": [item], "p_profile_id": self.profil});
                self.api.rpc::<Value>("sync_push_watched_items", args).await
            }
        };
        match result {
            Ok(_) => self.back(&form),
            Err(e) => self.write_failed(e, &view, &state).await,
        }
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
                .show(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Some(self.t().error_sync_key),
                    &view,
                    &FormState::default(),
                )
                .await;
        };
        let rpc = match self.section {
            Section::Progress => "sync_delete_watch_progress",
            Section::Library => "sync_delete_library_items",
            Section::Watched => "sync_delete_watched_items",
        };
        let args = json!({"p_keys": keys, "p_profile_id": self.profil});
        match self.api.rpc::<Value>(rpc, args).await {
            Ok(_) => self.back(&form),
            Err(e) => self.write_failed(e, &view, &FormState::default()).await,
        }
    }

    async fn delete_all(&self) -> Response {
        let result = match self.section {
            Section::Progress => self.clear_progress().await,
            Section::Library => self.clear_library().await,
            Section::Watched => self.clear_watched().await,
        };
        match result {
            Ok(()) => self.back(&ItemForm::default()),
            Err(e) => {
                self.write_failed(e, &View::default(), &FormState::default())
                    .await
            }
        }
    }

    // --- Kong calls --------------------------------------------------------

    async fn pull_progress(&self, limit: Option<usize>) -> Result<Vec<ProgressRow>, NuvioError> {
        let mut args = json!({"p_profile_id": self.profil});
        if let Some(limit) = limit {
            args["p_limit"] = json!(limit);
        }
        self.api.rpc("sync_pull_watch_progress", args).await
    }

    /// The whole library, newest first.
    async fn pull_library(&self) -> Result<Vec<LibraryRow>, NuvioError> {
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

    async fn pull_library_batch(&self, offset: usize) -> Result<Vec<LibraryRow>, NuvioError> {
        let args =
            json!({"p_limit": LIBRARY_BATCH, "p_offset": offset, "p_profile_id": self.profil});
        self.api.rpc("sync_pull_library", args).await
    }

    async fn pull_watched(&self, page: usize, size: usize) -> Result<Vec<WatchedRow>, NuvioError> {
        let args = json!({"p_page": page, "p_page_size": size, "p_profile_id": self.profil});
        self.api.rpc("sync_pull_watched_items", args).await
    }

    async fn clear_progress(&self) -> Result<(), NuvioError> {
        let rows = self.pull_progress(None).await?;
        let mut keys = Keys::default();
        for row in &rows {
            for key in progress_keys(
                &row.progress_key,
                &row.content_id,
                &row.content_type,
                row.season,
                row.episode,
            ) {
                keys.push(key);
            }
        }
        if keys.list.is_empty() {
            return Ok(());
        }
        let args = json!({"p_keys": keys.list, "p_profile_id": self.profil});
        self.api
            .rpc::<Value>("sync_delete_watch_progress", args)
            .await
            .map(drop)
    }

    async fn clear_library(&self) -> Result<(), NuvioError> {
        for _ in 0..MAX_ROUNDS {
            let batch = self.pull_library_batch(0).await?;
            let mut seen = HashSet::new();
            let keys: Vec<Value> = batch
                .iter()
                .filter(|r| !r.content_id.trim().is_empty() && !r.content_type.trim().is_empty())
                .filter(|r| {
                    seen.insert(format!(
                        "{}:{}",
                        r.content_type.trim().to_lowercase(),
                        r.content_id.trim()
                    ))
                })
                .map(|r| json!({"content_id": r.content_id.trim(), "content_type": r.content_type.trim()}))
                .collect();
            if keys.is_empty() {
                return Ok(());
            }
            for chunk in keys.chunks(LIBRARY_BATCH) {
                let args = json!({"p_keys": chunk, "p_profile_id": self.profil});
                self.api
                    .rpc::<Value>("sync_delete_library_items", args)
                    .await?;
            }
            if batch.len() < LIBRARY_BATCH {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn clear_watched(&self) -> Result<(), NuvioError> {
        for _ in 0..MAX_ROUNDS {
            let batch = self.pull_watched(1, WATCHED_CLEAR_BATCH).await?;
            let mut seen = HashSet::new();
            let keys: Vec<Value> = batch
                .iter()
                .filter(|r| !r.content_id.trim().is_empty())
                .filter(|r| seen.insert((r.content_id.trim().to_owned(), r.season, r.episode)))
                .map(|r| watched_key(r.content_id.trim(), r.season, r.episode))
                .collect();
            if keys.is_empty() {
                return Ok(());
            }
            let args = json!({"p_keys": keys, "p_profile_id": self.profil});
            self.api
                .rpc::<Value>("sync_delete_watched_items", args)
                .await?;
            if batch.len() < WATCHED_CLEAR_BATCH {
                return Ok(());
            }
        }
        Ok(())
    }

    // --- Pages -------------------------------------------------------------

    async fn progress_page(
        &self,
        status: StatusCode,
        error: Option<&str>,
        view: &View,
        form: &FormState,
        mut rows: Vec<ProgressRow>,
    ) -> Response {
        let t = self.t();
        rows.sort_by_key(|r| std::cmp::Reverse(r.last_watched.unwrap_or(0)));
        let loaded = rows.len();
        let hide = view.hide_completed();
        let views: Vec<ProgressView> = rows
            .iter()
            .map(|r| ProgressView::new(r, self.lang))
            .collect();
        let visible: Vec<ProgressView> = views
            .into_iter()
            .filter(|v| !hide || v.percent < COMPLETED_PERCENT)
            .collect();
        let hidden = loaded - visible.len();
        let mut count_label = format!(
            "{} {}",
            visible.len(),
            plural(visible.len(), t.progress_count_one, t.progress_count_many)
        );
        if hide && hidden > 0 {
            count_label.push_str(&format!(
                " {} · {hidden} {}",
                t.progress_visible, t.progress_completed_hidden
            ));
        }
        // Like the dashboard: only the latest 50 are loaded; the total comes
        // from the overview counts.
        if loaded >= PROGRESS_LIMIT {
            let total = self.overview_count("watch_progress", self.profil).await;
            match total {
                Some(total) if total > loaded as i64 => count_label.push_str(&format!(
                    " · {} {loaded} {} {total}",
                    t.progress_latest, t.progress_of
                )),
                Some(_) => {}
                None => count_label.push_str(&format!(" · {} {loaded}", t.progress_latest)),
            }
        }
        let body = layout::render(&ProgressTemplate {
            t,
            csrf: &self.account.csrf,
            base: self.section.base(),
            profil: self.profil,
            tabs: self.tabs(),
            count_label,
            error,
            hide,
            all_completed: hide && visible.is_empty() && loaded > 0,
            can_delete_all: loaded > 0,
            rows: visible,
            form,
        });
        self.frame(status, body)
    }

    fn library_page(
        &self,
        status: StatusCode,
        error: Option<&str>,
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
        let body = layout::render(&LibraryTemplate {
            t,
            csrf: &self.account.csrf,
            base: self.section.base(),
            profil: self.profil,
            tabs: self.tabs(),
            count_label,
            error,
            page,
            has_prev: page > 1,
            has_next: page < pages,
            rows: rows[start..end]
                .iter()
                .map(|r| LibraryView::new(r, self.lang))
                .collect(),
            form,
        });
        self.frame(status, body)
    }

    async fn watched_page(
        &self,
        status: StatusCode,
        error: Option<&str>,
        page: usize,
        form: &FormState,
        rows: Vec<WatchedRow>,
    ) -> Response {
        let t = self.t();
        // The dashboard's exact count; without it, a full page means "more".
        let query = format!(
            "select=id&user_id=eq.{}&profile_id=eq.{}",
            self.account.actor.user_id, self.profil
        );
        let total = match self.api.count("watched_items", &query).await {
            Ok(total) => total,
            Err(NuvioError::Unauthorized) => return sync::session_rejected(),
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
        let body = layout::render(&WatchedTemplate {
            t,
            csrf: &self.account.csrf,
            base: self.section.base(),
            profil: self.profil,
            tabs: self.tabs(),
            count_label,
            error,
            page,
            has_prev: page > 1,
            has_next,
            can_delete_all: !rows.is_empty() || page > 1,
            rows: rows
                .iter()
                .map(|r| WatchedView::new(r, self.lang))
                .collect(),
            form,
        });
        self.frame(status, body)
    }

    /// One count of `get_sync_overview`; `None` when it is not available.
    async fn overview_count(&self, key: &str, profile: i16) -> Option<i64> {
        let counts: Value = self.api.rpc("get_sync_overview", json!({})).await.ok()?;
        counts[key][profile.to_string()].as_i64()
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
fn watched_item(form: &ItemForm, t: &'static Texts, now: i64) -> Result<Value, &'static str> {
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
        parse_datetime_local(&form.watched_at).ok_or(t.error_watched_at)?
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
        if !key.is_empty() && self.seen.insert(key.clone()) {
            self.list.push(key);
        }
    }
}

/// The keys the dashboard deletes for a progress row: the stored key, the
/// content id, and for episodes also `{id}_s{n}e{m}`.
fn progress_keys(
    key: &str,
    content_id: &str,
    content_type: &str,
    season: Option<i64>,
    episode: Option<i64>,
) -> Vec<String> {
    let mut keys = Keys::default();
    keys.push(key.trim().to_owned());
    let id = content_id.trim();
    if !id.is_empty() {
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

fn watched_delete_key(form: &ItemForm) -> Option<Value> {
    let id = valid_key(&form.content_id)?;
    let season = parse_index(&form.season, MAX_SEASON).ok()?;
    let episode = parse_index(&form.episode, MAX_EPISODE).ok()?;
    Some(watched_key(&id, season, episode))
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number from [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    days_from_civil(
        if month == 12 { year + 1 } else { year },
        if month == 12 { 1 } else { month + 1 },
        1,
    ) - days_from_civil(year, month, 1)
}

/// Milliseconds of a UTC date and time, after range checks.
fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> Option<i64> {
    let valid = (1970..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month)
        && (0..24).contains(&hour)
        && (0..60).contains(&minute)
        && (0..60).contains(&second);
    valid.then(|| {
        ((days_from_civil(year, month, day) * 24 + hour) * 60 + minute) * 60_000 + second * 1000
    })
}

/// Fixed-width decimal field of `s` at `range`.
fn field(s: &str, range: std::ops::Range<usize>) -> Option<i64> {
    let part = s.get(range)?;
    part.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| part.parse().ok())?
}

/// `YYYY-MM-DDTHH:MM[:SS]` (the value of `<input type="datetime-local">`),
/// read as UTC.
fn parse_datetime_local(value: &str) -> Option<i64> {
    let s = value.trim();
    if !(s.len() == 16 || s.len() == 19) || &s[4..5] != "-" || &s[7..8] != "-" {
        return None;
    }
    if !matches!(&s[10..11], "T" | " ") || &s[13..14] != ":" {
        return None;
    }
    let second = if s.len() == 19 {
        if &s[16..17] != ":" {
            return None;
        }
        field(s, 17..19)?
    } else {
        0
    };
    utc_ms(
        field(s, 0..4)?,
        field(s, 5..7)?,
        field(s, 8..10)?,
        field(s, 11..13)?,
        field(s, 14..16)?,
        second,
    )
}

/// A PostgREST `timestamptz` (`2026-11-27T19:17:38.5+00:00`, `…Z`) in ms.
fn parse_timestamp(value: &str) -> Option<i64> {
    let s = value.trim();
    if !s.is_ascii() || s.len() < 19 {
        return None;
    }
    let base = parse_datetime_local(&s[..19])?;
    let mut rest = &s[19..];
    let mut millis = 0;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let ms: String = frac[..digits]
            .chars()
            .chain("000".chars())
            .take(3)
            .collect();
        millis = ms.parse::<i64>().ok()?;
        rest = &frac[digits..];
    }
    let offset_min = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match &rest[..1] {
                "+" => 1,
                "-" => -1,
                _ => return None,
            };
            let digits = rest[1..].replace(':', "");
            if !(digits.len() == 2 || digits.len() == 4)
                || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let hours: i64 = digits[..2].parse().ok()?;
            let minutes: i64 = if digits.len() == 4 {
                digits[2..].parse().ok()?
            } else {
                0
            };
            sign * (hours * 60 + minutes)
        }
    };
    Some(base + millis - offset_min * 60_000)
}

/// `27.11.2026, 19:17 UTC` (de) or `2026-11-27 19:17 UTC` (en).
pub(super) fn format_ms(lang: Lang, ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    let (days, minute_of_day) = (minutes.div_euclid(1440), minutes.rem_euclid(1440));
    let (year, month, day) = civil_from_days(days);
    let (hour, minute) = (minute_of_day / 60, minute_of_day % 60);
    let utc = lang.texts().utc;
    match lang {
        Lang::De => format!("{day:02}.{month:02}.{year}, {hour:02}:{minute:02} {utc}"),
        Lang::En => format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02} {utc}"),
    }
}

/// A stored epoch time, or `–` for none.
fn format_opt(lang: Lang, ms: Option<i64>) -> String {
    match ms {
        Some(ms) if ms > 0 => format_ms(lang, ms),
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

fn episode_label(t: &'static Texts, season: Option<i64>, episode: Option<i64>) -> Option<String> {
    match (season, episode) {
        (Some(s), Some(e)) => Some(format!("{}{s} · {}{e}", t.season_short, t.episode_short)),
        (Some(s), None) => Some(format!("{}{s}", t.season_short)),
        _ => None,
    }
}

fn opt_number(n: Option<i64>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

struct ProgressView {
    key: String,
    content_id: String,
    content_type: String,
    type_label: String,
    episode_label: Option<String>,
    season: String,
    episode: String,
    clock: String,
    percent: i64,
    last_watched: String,
}

impl ProgressView {
    fn new(row: &ProgressRow, lang: Lang) -> ProgressView {
        let t = lang.texts();
        let position = row.position.unwrap_or(0);
        let duration = row.duration.unwrap_or(0);
        ProgressView {
            key: row.progress_key.clone(),
            content_id: row.content_id.clone(),
            content_type: row.content_type.clone(),
            type_label: type_label(t, &row.content_type),
            episode_label: episode_label(t, row.season, row.episode),
            season: opt_number(row.season),
            episode: opt_number(row.episode),
            clock: format!("{} / {}", format_clock(position), format_clock(duration)),
            percent: percent(position, duration),
            last_watched: format_opt(lang, row.last_watched),
        }
    }
}

struct LibraryView {
    content_id: String,
    content_type: String,
    type_label: String,
    name: String,
    added: String,
}

impl LibraryView {
    fn new(row: &LibraryRow, lang: Lang) -> LibraryView {
        LibraryView {
            content_id: row.content_id.clone(),
            content_type: row.content_type.clone(),
            type_label: type_label(lang.texts(), &row.content_type),
            name: row.name.as_deref().unwrap_or("").trim().to_owned(),
            added: format_opt(lang, row.added_at),
        }
    }
}

struct WatchedView {
    content_id: String,
    title: String,
    type_label: String,
    episode_label: Option<String>,
    season: String,
    episode: String,
    watched: String,
}

impl WatchedView {
    fn new(row: &WatchedRow, lang: Lang) -> WatchedView {
        let t = lang.texts();
        WatchedView {
            content_id: row.content_id.clone(),
            title: row.title.as_deref().unwrap_or("").trim().to_owned(),
            type_label: type_label(t, &row.content_type),
            episode_label: episode_label(t, row.season, row.episode),
            season: opt_number(row.season),
            episode: opt_number(row.episode),
            watched: format_opt(lang, row.watched_at),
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
    tabs: Vec<ProfileTab>,
    count_label: String,
    error: Option<&'a str>,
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
    tabs: Vec<ProfileTab>,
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
    tabs: Vec<ProfileTab>,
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
    pub tabs: Vec<ProfileTab>,
    pub profile_name: String,
    pub profile_initial: String,
    pub profile_color: String,
    pub last_sync: String,
    pub counters: Vec<Counter>,
}

#[derive(Deserialize)]
struct SessionRow {
    #[serde(default)]
    last_active_at: Option<String>,
}

/// Counters of profile `requested` (profile 1 when the account has no such
/// profile), as the Nuvio dashboard's overview shows them: plugins and
/// add-ons of the profile whose lists apply, the rest of the profile itself.
/// "Last sync" is the latest activity of a Nuvio app (`list_my_sessions`);
/// the dashboard shows the time of its own last action instead, which has no
/// meaning for a server-rendered page.
pub async fn overview_summary(
    api: &UserApi<'_>,
    lang: Lang,
    requested: i16,
) -> Result<SyncSummary, NuvioError> {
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
            .filter_map(|r| r.last_active_at.as_deref().and_then(parse_timestamp))
            .max()
            .map_or_else(|| t.overview_never.to_owned(), |ms| format_ms(lang, ms)),
        Err(NuvioError::Unauthorized) => return Err(NuvioError::Unauthorized),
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
    let plugins_of = if profile.uses_primary_plugins {
        1
    } else {
        index
    };
    let addons_of = if profile.uses_primary_addons {
        1
    } else {
        index
    };
    let link = |path: &str| format!("{path}?profil={index}");
    let counters = vec![
        Counter {
            label: t.nav_plugins,
            value: count("plugins", plugins_of),
            href: link("/manage/plugins"),
        },
        Counter {
            label: t.nav_addons,
            value: count("addons", addons_of),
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
        tabs: sync::tabs(super::OVERVIEW_PATH, &profiles, index),
        profile_initial: profile
            .name
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default(),
        profile_name: profile.name,
        profile_color: profile.color,
        last_sync,
        counters,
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
    fn dates() {
        assert_eq!(
            parse_datetime_local("2026-11-20T20:15"),
            Some(1_795_205_700_000)
        );
        assert_eq!(parse_datetime_local("1970-01-01T00:00:01"), Some(1000));
        for bad in [
            "",
            "2026-02-30T10:00",
            "2026-11-20",
            "2026-13-01T00:00",
            "20261120T2015",
            "2026-11-20T24:00",
            "1969-12-31T23:59",
        ] {
            assert_eq!(parse_datetime_local(bad), None, "{bad}");
        }
        assert!(parse_datetime_local("2024-02-29T12:00").is_some());
        assert_eq!(
            parse_timestamp("2026-11-27T19:17:38.5+00:00"),
            Some(parse_datetime_local("2026-11-27T19:17:38").unwrap() + 500)
        );
        assert_eq!(
            parse_timestamp("2026-11-27T20:17:38+01:00"),
            parse_datetime_local("2026-11-27T19:17:38")
        );
        assert_eq!(
            parse_timestamp("2026-11-27 19:17:38.123456Z"),
            Some(parse_datetime_local("2026-11-27T19:17:38").unwrap() + 123)
        );
        assert_eq!(parse_timestamp("gestern"), None);
        assert_eq!(parse_timestamp("2026-11-27T19:17:38+1"), None);
        let ms = parse_datetime_local("2026-11-27T19:17").unwrap();
        assert_eq!(format_ms(Lang::De, ms), "27.11.2026, 19:17 UTC");
        assert_eq!(format_ms(Lang::En, ms), "2026-11-27 19:17 UTC");
        for days in [-1, 0, 59, 60, 365, 11_016, 20_784, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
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
    fn titles_are_limited() {
        assert_eq!(valid_title(" Matrix ", t()).as_deref(), Ok("Matrix"));
        assert!(valid_title(&"x".repeat(201), t()).is_err());
        assert!(valid_title("a\u{7}b", t()).is_err());
    }
}
