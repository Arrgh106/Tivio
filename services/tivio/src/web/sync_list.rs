//! The add-on and plugin lists of a profile (Nuvio dashboard sections
//! "Addons" and "Plugins"), one implementation for both.
//!
//! Reading: the PostgREST table read the Nuvio dashboard makes,
//! `GET /rest/v1/{table}?select=*&user_id=eq.…&profile_id=eq.…&order=sort_order.asc,created_at.asc`
//! (row-level security limits it to the user's own rows). Writing: always
//! the complete list through `sync_push_{table}` (`p_{table}`,
//! `p_profile_id`), with the user's access token. Right before the push the
//! list is read again; if it changed since it was loaded (an app synced in
//! between), nothing is written (`409`).
//!
//! The managed Tivio add-on row (`managed_by = 'tivio'`) keeps its place
//! and travels along unchanged; `sync_push_addons` keeps it in any case.
//! Its URL carries the profile's add-on key, so it is never shown, put into
//! a form or logged.

use std::sync::LazyLock;
use std::time::Duration;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};

use super::sync::{self, ProfileParam, SyncProfile, UserApi};
use super::{Account, layout};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::net::{self, NetPolicy};
use crate::nuvio::NuvioError;
use crate::session::UserSession;

const URL_MAX_LEN: usize = 2048;
const NAME_MAX_CHARS: usize = 100;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(5);
const MANIFEST_MAX_BYTES: usize = 512 * 1024;

/// Per-list texts.
pub struct ListTexts {
    pub title: &'static str,
    pub count_one: &'static str,
    pub count_many: &'static str,
    pub add: &'static str,
    pub add_first: &'static str,
    pub edit_heading: &'static str,
    pub name_hint: &'static str,
    pub url_hint: &'static str,
    pub empty: &'static str,
    pub unnamed: &'static str,
    pub primary_notice: &'static str,
    pub delete_heading: &'static str,
    pub delete_text: &'static str,
    pub delete_all_heading: &'static str,
    pub delete_all_text: &'static str,
}

/// What differs between the add-on and the plugin list.
pub struct ListKind {
    /// PostgREST table, also the suffix of `sync_push_*` and its `p_*` parameter.
    pub table: &'static str,
    /// Page URL, e.g. `/manage/addons`.
    pub base: &'static str,
    /// Prefix of element ids in the page (`addon-delete-…`).
    pub id_prefix: &'static str,
    pub nav: layout::Nav,
    /// Add-ons: the manifest is fetched (validation, name) and the URL
    /// normalised to `…/manifest.json`. Plugins keep the URL as entered.
    pub manifest: bool,
    /// Plugins carry a `repo_type` that is passed through unchanged.
    pub repo_type: bool,
    pub uses_primary: fn(&SyncProfile) -> bool,
    pub texts: fn(&'static Texts) -> ListTexts,
}

/// What a request does with the list.
enum Op {
    Show,
    Add(EntryForm),
    DeleteAll,
    Change(String, Action, EntryForm),
}

#[derive(Clone, Copy)]
enum Action {
    Edit,
    Delete,
    Up,
    Down,
}

/// Routes of a list: `GET base`, `POST base/hinzufuegen`,
/// `POST base/alle-loeschen`, `POST base/{id}/{bearbeiten|loeschen|hoch|runter}`.
pub fn routes(kind: &'static ListKind) -> Router<AppState> {
    let base = kind.base;
    Router::new()
        .route(
            base,
            get(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      UserSession(session): UserSession,
                      profil: ProfileParam| async move {
                    handle(kind, &state, lang, &account, session, profil, Op::Show).await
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
                      Form(form): Form<EntryForm>| async move {
                    handle(kind, &state, lang, &account, session, profil, Op::Add(form)).await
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
                    handle(kind, &state, lang, &account, session, profil, Op::DeleteAll).await
                },
            ),
        )
        .route(
            &format!("{base}/{{id}}/{{action}}"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      UserSession(session): UserSession,
                      profil: ProfileParam,
                      Path((id, action)): Path<(String, String)>,
                      Form(form): Form<EntryForm>| async move {
                    let action = match action.as_str() {
                        "bearbeiten" => Some(Action::Edit),
                        "loeschen" => Some(Action::Delete),
                        "hoch" => Some(Action::Up),
                        "runter" => Some(Action::Down),
                        _ => None,
                    };
                    let Some(action) = action else {
                        let t = lang.texts();
                        return sync::error_page(
                            lang,
                            &account,
                            kind.nav,
                            (kind.texts)(t).title,
                            StatusCode::NOT_FOUND,
                            t.error_sync_entry_missing,
                        );
                    };
                    let op = Op::Change(id, action, form);
                    handle(kind, &state, lang, &account, session, profil, op).await
                },
            ),
        )
}

/// Runs `op` with the user's Kong access and adds a renewed session cookie.
async fn handle(
    kind: &'static ListKind,
    state: &AppState,
    lang: Lang,
    account: &Account,
    session: crate::session::SessionData,
    ProfileParam(profil): ProfileParam,
    op: Op,
) -> Response {
    let api = UserApi::new(state, session);
    let response = run(kind, state, lang, account, &api, profil, op).await;
    api.finish(response)
}

async fn run(
    kind: &'static ListKind,
    state: &AppState,
    lang: Lang,
    account: &Account,
    api: &UserApi<'_>,
    profil: Option<i16>,
    op: Op,
) -> Response {
    let t = lang.texts();
    let framed = |status, message| {
        sync::error_page(
            lang,
            account,
            kind.nav,
            (kind.texts)(t).title,
            status,
            message,
        )
    };
    let Some(profil) = profil else {
        return framed(StatusCode::BAD_REQUEST, t.error_sync_profile);
    };
    // A new add-on's manifest is fetched before the list is loaded, so the
    // list that is checked again before the push is as fresh as possible.
    let mut prepared = None;
    if let Op::Add(form) = &op {
        prepared = Some(prepare_new(kind, state, account, form, t).await);
    }
    let ctx = match Ctx::load(kind, lang, account, api, profil).await {
        Ok(ctx) => ctx,
        Err(response) => return *response,
    };
    match op {
        Op::Show => ctx.page(StatusCode::OK, None, &ctx.rows, &FormState::default()),
        Op::Add(form) => {
            let prepared = prepared.expect("prepared for Op::Add");
            ctx.add(form, prepared).await
        }
        Op::DeleteAll => {
            let kept: Vec<Row> = ctx.rows.iter().filter(|r| r.managed()).cloned().collect();
            ctx.push(kept).await
        }
        Op::Change(id, action, form) => ctx.change(state, &id, action, form).await,
    }
}

/// A row as PostgREST returns it (`select=*`, only the fields used here).
#[derive(Clone, Deserialize)]
struct Row {
    id: String,
    url: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default = "enabled_default")]
    enabled: bool,
    #[serde(default)]
    sort_order: i64,
    #[serde(default)]
    managed_by: Option<String>,
    #[serde(default)]
    repo_type: Option<String>,
}

fn enabled_default() -> bool {
    true
}

impl Row {
    /// Rows with any `managed_by` (Tivio writes `tivio`) are not ours to change.
    fn managed(&self) -> bool {
        self.managed_by.is_some()
    }
}

/// What the lost-update check compares: the list as the apps see it.
fn fingerprint(rows: &[Row]) -> Vec<(&str, Option<&str>, bool, i64)> {
    rows.iter()
        .map(|r| (r.url.as_str(), r.name.as_deref(), r.enabled, r.sort_order))
        .collect()
}

/// Add and edit form; a missing `enabled` is an unticked checkbox.
#[derive(Default, Deserialize)]
pub struct EntryForm {
    #[serde(default)]
    url: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    enabled: Option<String>,
}

/// Values a failed add or edit keeps in its dialog.
#[derive(Default)]
struct FormState {
    /// `None`: the add dialog; `Some(id)`: the edit dialog of that row.
    row: Option<String>,
    url: String,
    name: String,
    enabled: bool,
}

impl FormState {
    fn of(row: Option<&str>, form: &EntryForm) -> FormState {
        FormState {
            row: row.map(str::to_owned),
            url: form.url.trim().to_owned(),
            name: form.name.trim().to_owned(),
            enabled: form.enabled.is_some(),
        }
    }
}

/// The checked URL and name of a form, without the list (no duplicate check).
fn validate_form(
    kind: &ListKind,
    form: &EntryForm,
    t: &'static Texts,
) -> Result<(String, Option<String>), &'static str> {
    let url = valid_url(&form.url, kind.manifest).ok_or(t.error_sync_url)?;
    let name = form.name.trim();
    if name.chars().count() > NAME_MAX_CHARS || name.chars().any(char::is_control) {
        return Err(t.error_sync_name);
    }
    Ok((url, (!name.is_empty()).then(|| name.to_owned())))
}

/// Loads the manifest of an add-on URL and returns the name to store: the
/// entered one, else the manifest's.
async fn manifest_name(
    state: &AppState,
    account: &Account,
    url: &str,
    name: Option<String>,
    t: &'static Texts,
) -> Result<Option<String>, &'static str> {
    let policy = NetPolicy::for_owner(account.actor.is_admin, state.config.allow_private_sources);
    let fetched = fetch_manifest_name(url, policy)
        .await
        .map_err(|e| match e {
            ManifestError::Blocked => t.error_manifest_blocked,
            ManifestError::Failed => t.error_manifest,
        })?;
    Ok(name.or(fetched))
}

/// A new entry checked and, for add-ons, its manifest loaded.
async fn prepare_new(
    kind: &ListKind,
    state: &AppState,
    account: &Account,
    form: &EntryForm,
    t: &'static Texts,
) -> Result<(String, Option<String>), &'static str> {
    let (url, name) = validate_form(kind, form, t)?;
    let name = if kind.manifest {
        manifest_name(state, account, &url, name, t).await?
    } else {
        name
    };
    Ok((url, name))
}

/// Everything a request on a list works with.
struct Ctx<'a> {
    kind: &'static ListKind,
    lang: Lang,
    account: &'a Account,
    api: &'a UserApi<'a>,
    profil: i16,
    profiles: Vec<SyncProfile>,
    /// The profile shows profile 1's list and cannot change it.
    read_only: bool,
    rows: Vec<Row>,
}

impl<'a> Ctx<'a> {
    async fn load(
        kind: &'static ListKind,
        lang: Lang,
        account: &'a Account,
        api: &'a UserApi<'a>,
        profil: i16,
    ) -> Result<Ctx<'a>, Box<Response>> {
        let t = lang.texts();
        let title = (kind.texts)(t).title;
        let fail = |e| Box::new(sync::failure(lang, account, kind.nav, title, e));
        let profiles = sync::load_profiles(api, t).await.map_err(fail)?;
        let Some(profile) = profiles.iter().find(|p| p.index == profil) else {
            return Err(Box::new(sync::error_page(
                lang,
                account,
                kind.nav,
                title,
                StatusCode::NOT_FOUND,
                t.error_sync_profile_missing,
            )));
        };
        let read_only = (kind.uses_primary)(profile);
        let source = if read_only { 1 } else { profil };
        let rows = read_rows(kind, api, account, source).await.map_err(fail)?;
        Ok(Ctx {
            kind,
            lang,
            account,
            api,
            profil,
            profiles,
            read_only,
            rows,
        })
    }

    fn texts(&self) -> (&'static Texts, ListTexts) {
        let t = self.lang.texts();
        (t, (self.kind.texts)(t))
    }

    fn back(&self) -> Response {
        Redirect::to(&format!("{}?profil={}", self.kind.base, self.profil)).into_response()
    }

    fn framed(&self, status: StatusCode, message: &str) -> Response {
        let (_, lt) = self.texts();
        sync::error_page(
            self.lang,
            self.account,
            self.kind.nav,
            lt.title,
            status,
            message,
        )
    }

    fn page(
        &self,
        status: StatusCode,
        error: Option<&str>,
        list: &[Row],
        form: &FormState,
    ) -> Response {
        let (t, lt) = self.texts();
        let title = lt.title;
        let movable: Vec<usize> = movable_positions(list);
        let rows: Vec<RowView> = list
            .iter()
            .enumerate()
            .map(|(i, row)| RowView::new(self.kind, &lt, row, i, &movable, form))
            .collect();
        let count = rows.len();
        let count_label = format!(
            "{count} {}",
            if count == 1 {
                lt.count_one
            } else {
                lt.count_many
            }
        );
        let new_form = form.row.is_none() && (!form.url.is_empty() || !form.name.is_empty());
        let body = layout::render(&ListTemplate {
            t,
            csrf: &self.account.csrf,
            base: self.kind.base,
            id_prefix: self.kind.id_prefix,
            profil: self.profil,
            tabs: sync::tabs(self.kind.base, &self.profiles, self.profil),
            read_only: self.read_only,
            can_delete_all: !self.read_only && list.iter().any(|r| !r.managed()),
            count_label,
            error,
            new_url: if form.row.is_none() { &form.url } else { "" },
            new_name: if form.row.is_none() { &form.name } else { "" },
            new_enabled: !new_form || form.enabled,
            rows,
            lt,
        });
        (
            status,
            layout::page(
                self.lang,
                title,
                Some(self.account.viewer(self.kind.nav)),
                body,
            ),
        )
            .into_response()
    }

    fn refuse(&self, status: StatusCode, message: &str) -> Response {
        self.page(status, Some(message), &self.rows, &FormState::default())
    }

    fn refuse_form(&self, message: &str, form: FormState) -> Response {
        self.page(
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(message),
            &self.rows,
            &form,
        )
    }

    fn duplicate(&self, url: &str, except: Option<&str>) -> bool {
        self.rows
            .iter()
            .filter(|r| except.is_none_or(|id| r.id != id))
            .any(|r| r.url == url)
    }

    async fn add(
        &self,
        form: EntryForm,
        prepared: Result<(String, Option<String>), &'static str>,
    ) -> Response {
        let t = self.lang.texts();
        if self.read_only {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_primary);
        }
        let (url, name) = match prepared {
            Ok(entry) => entry,
            Err(message) => return self.refuse_form(message, FormState::of(None, &form)),
        };
        if self.duplicate(&url, None) {
            return self.refuse_form(t.error_sync_duplicate, FormState::of(None, &form));
        }
        let mut rows = self.rows.clone();
        rows.push(Row {
            id: String::new(),
            url,
            name,
            enabled: form.enabled.is_some(),
            sort_order: 0,
            managed_by: None,
            repo_type: None,
        });
        self.push(rows).await
    }

    async fn change(
        &self,
        state: &AppState,
        id: &str,
        action: Action,
        form: EntryForm,
    ) -> Response {
        let t = self.lang.texts();
        let Some(index) = self.rows.iter().position(|r| r.id == id) else {
            return self.framed(StatusCode::NOT_FOUND, t.error_sync_entry_missing);
        };
        if self.read_only {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_primary);
        }
        if self.rows[index].managed() {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_managed);
        }
        let mut rows = self.rows.clone();
        match action {
            Action::Delete => {
                rows.remove(index);
            }
            Action::Up | Action::Down => {
                // Managed rows keep their place: neighbours skip over them.
                let movable = movable_positions(&rows);
                let k = movable
                    .iter()
                    .position(|&i| i == index)
                    .expect("movable row");
                let other = match action {
                    Action::Up => k.checked_sub(1),
                    _ => Some(k + 1).filter(|&n| n < movable.len()),
                };
                let Some(other) = other else {
                    return self.back();
                };
                rows.swap(index, movable[other]);
            }
            Action::Edit => {
                let state_of = || FormState::of(Some(id), &form);
                let (url, name) = match validate_form(self.kind, &form, t) {
                    Ok(entry) => entry,
                    Err(message) => return self.refuse_form(message, state_of()),
                };
                if self.duplicate(&url, Some(id)) {
                    return self.refuse_form(t.error_sync_duplicate, state_of());
                }
                let name = if self.kind.manifest && url != rows[index].url {
                    match manifest_name(state, self.account, &url, name, t).await {
                        Ok(name) => name,
                        Err(message) => return self.refuse_form(message, state_of()),
                    }
                } else {
                    name
                };
                let row = &mut rows[index];
                row.url = url;
                row.name = name;
                row.enabled = form.enabled.is_some();
            }
        }
        self.push(rows).await
    }

    /// Replaces the profile's list with `rows` (in this order) through
    /// `sync_push_{table}` – unless the list changed since it was loaded.
    async fn push(&self, rows: Vec<Row>) -> Response {
        let t = self.lang.texts();
        if self.read_only {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_primary);
        }
        let fail = |e| match e {
            NuvioError::Unauthorized => sync::session_rejected(),
            e => {
                let (status, message) = sync::failure_parts(t, e);
                self.refuse(status, message)
            }
        };
        let current = match read_rows(self.kind, self.api, self.account, self.profil).await {
            Ok(current) => current,
            Err(e) => return fail(e),
        };
        if fingerprint(&current) != fingerprint(&self.rows) {
            return self.page(
                StatusCode::CONFLICT,
                Some(t.error_sync_changed),
                &current,
                &FormState::default(),
            );
        }
        let items: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mut item = json!({
                    "url": row.url,
                    "name": row.name,
                    "enabled": row.enabled,
                    "sort_order": i,
                });
                if self.kind.repo_type {
                    item["repo_type"] = json!(row.repo_type);
                }
                item
            })
            .collect();
        let args = json!({
            format!("p_{}", self.kind.table): items,
            "p_profile_id": self.profil,
        });
        let rpc = format!("sync_push_{}", self.kind.table);
        match self.api.rpc::<Value>(&rpc, args).await {
            Ok(_) => self.back(),
            Err(e) => fail(e),
        }
    }
}

/// The list of profile `source`, as the Nuvio dashboard reads it.
async fn read_rows(
    kind: &ListKind,
    api: &UserApi<'_>,
    account: &Account,
    source: i16,
) -> Result<Vec<Row>, NuvioError> {
    let query = format!(
        "select=*&user_id=eq.{}&profile_id=eq.{source}&order=sort_order.asc,created_at.asc",
        account.actor.user_id
    );
    api.select(kind.table, &query).await
}

/// Indices of the rows that can be moved (all but the managed ones), in order.
fn movable_positions(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| !r.managed())
        .map(|(i, _)| i)
        .collect()
}

/// An http(s) URL with a host, without credentials or fragment. Add-on URLs
/// are normalised like the Nuvio dashboard does: `/manifest.json` is
/// appended when the path does not end with it.
fn valid_url(value: &str, manifest: bool) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > URL_MAX_LEN {
        return None;
    }
    let mut url = Url::parse(value).ok()?;
    let ok = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    if !ok {
        return None;
    }
    if !manifest {
        return Some(value.to_owned());
    }
    if !url.path().to_ascii_lowercase().ends_with("/manifest.json") {
        let path = format!("{}/manifest.json", url.path().trim_end_matches('/'));
        url.set_path(&path);
    }
    let normalised = url.to_string();
    (normalised.len() <= URL_MAX_LEN).then_some(normalised)
}

enum ManifestError {
    /// The address is not allowed for this account (SSRF guard).
    Blocked,
    /// Not reachable, not 2xx, too large or not a JSON object.
    Failed,
}

static MANIFEST_CLIENTS: LazyLock<net::Clients> =
    LazyLock::new(|| net::Clients::new(MANIFEST_TIMEOUT));

/// Loads an add-on manifest and returns its `name` (trimmed, at most 100
/// characters). The URL may carry the add-on's configuration and secrets,
/// so it is never logged; neither is anything the server answered.
async fn fetch_manifest_name(
    url: &str,
    policy: NetPolicy,
) -> Result<Option<String>, ManifestError> {
    let parsed = Url::parse(url).map_err(|_| ManifestError::Failed)?;
    net::check_url(&parsed, policy).map_err(|_| ManifestError::Blocked)?;
    let mut response = MANIFEST_CLIENTS
        .get(policy)
        .get(parsed)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| {
            if net::is_blocked_error(&e) {
                ManifestError::Blocked
            } else {
                tracing::info!(timeout = e.is_timeout(), "Manifest nicht erreichbar");
                ManifestError::Failed
            }
        })?;
    if !response.status().is_success() {
        tracing::info!(status = response.status().as_u16(), "Manifest abgelehnt");
        return Err(ManifestError::Failed);
    }
    if response
        .content_length()
        .is_some_and(|len| len > MANIFEST_MAX_BYTES as u64)
    {
        return Err(ManifestError::Failed);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ManifestError::Failed)? {
        if body.len() + chunk.len() > MANIFEST_MAX_BYTES {
            return Err(ManifestError::Failed);
        }
        body.extend_from_slice(&chunk);
    }
    let Ok(Value::Object(manifest)) = serde_json::from_slice::<Value>(&body) else {
        return Err(ManifestError::Failed);
    };
    Ok(manifest
        .get("name")
        .and_then(Value::as_str)
        .map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(NAME_MAX_CHARS)
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .filter(|n| !n.is_empty()))
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

struct RowView {
    id: String,
    name: String,
    /// Shown address; the managed row's key is masked.
    url: String,
    enabled: bool,
    managed: bool,
    /// First / last of the movable rows ("Hoch" / "Runter" disabled).
    first: bool,
    last: bool,
    /// Values of the edit dialog: the stored ones, or what a failed edit sent.
    edit_url: String,
    edit_name: String,
    edit_enabled: bool,
}

impl RowView {
    fn new(
        kind: &ListKind,
        lt: &ListTexts,
        row: &Row,
        i: usize,
        movable: &[usize],
        form: &FormState,
    ) -> RowView {
        let raw_name = row.name.as_deref().unwrap_or("").trim().to_owned();
        let name = if !raw_name.is_empty() {
            raw_name.clone()
        } else if kind.manifest {
            host_label(&row.url).unwrap_or_else(|| lt.unnamed.to_owned())
        } else {
            lt.unnamed.to_owned()
        };
        let failed_edit = form.row.as_deref() == Some(row.id.as_str());
        RowView {
            id: row.id.clone(),
            name,
            url: if row.managed() {
                mask_managed_url(&row.url)
            } else {
                row.url.clone()
            },
            enabled: row.enabled,
            managed: row.managed(),
            first: movable.first() == Some(&i),
            last: movable.last() == Some(&i),
            edit_url: if failed_edit {
                form.url.clone()
            } else {
                row.url.clone()
            },
            edit_name: if failed_edit {
                form.name.clone()
            } else {
                raw_name
            },
            edit_enabled: if failed_edit {
                form.enabled
            } else {
                row.enabled
            },
        }
    }
}

/// The host without `www.`, as the Nuvio dashboard shows unnamed add-ons.
fn host_label(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?;
    Some(host.strip_prefix("www.").unwrap_or(host).to_owned())
}

/// `https://tivio.example/addon/…/manifest.json`: the key stays hidden.
fn mask_managed_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(url) => format!(
            "{}/addon/…/manifest.json",
            url.origin().ascii_serialization()
        ),
        Err(_) => "…".to_owned(),
    }
}

#[derive(Template)]
#[template(path = "sync_list.html")]
struct ListTemplate<'a> {
    t: &'static Texts,
    lt: ListTexts,
    csrf: &'a str,
    base: &'static str,
    id_prefix: &'static str,
    profil: i16,
    tabs: Vec<sync::ProfileTab>,
    read_only: bool,
    can_delete_all: bool,
    count_label: String,
    error: Option<&'a str>,
    /// Kept in the add dialog after a failed attempt.
    new_url: &'a str,
    new_name: &'a str,
    new_enabled: bool,
    rows: Vec<RowView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_validated_and_add_on_urls_normalised() {
        assert_eq!(
            valid_url(" https://a.example/manifest.json ", true).as_deref(),
            Some("https://a.example/manifest.json")
        );
        assert_eq!(
            valid_url("https://a.example/cfg/abc/", true).as_deref(),
            Some("https://a.example/cfg/abc/manifest.json")
        );
        assert_eq!(
            valid_url("http://192.168.3.28:7000", true).as_deref(),
            Some("http://192.168.3.28:7000/manifest.json")
        );
        assert_eq!(
            valid_url("https://repo.example/plugins.json", false).as_deref(),
            Some("https://repo.example/plugins.json")
        );
        for bad in [
            "",
            "ftp://a.example/manifest.json",
            "https://u:p@a.example/manifest.json",
            "https://u@a.example/manifest.json",
            "https://a.example/manifest.json#x",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "a.example/manifest.json",
        ] {
            assert_eq!(valid_url(bad, true), None, "{bad}");
            assert_eq!(valid_url(bad, false), None, "{bad}");
        }
        assert_eq!(
            valid_url(&format!("https://a.example/{}", "x".repeat(3000)), false),
            None
        );
    }

    #[test]
    fn managed_url_is_masked() {
        let masked = mask_managed_url("https://tivio.example/addon/SECRET/manifest.json");
        assert_eq!(masked, "https://tivio.example/addon/…/manifest.json");
        assert!(!mask_managed_url("kaputt").contains("kaputt"));
    }

    #[test]
    fn host_label_drops_www() {
        assert_eq!(
            host_label("https://www.a.example/x").as_deref(),
            Some("a.example")
        );
        assert_eq!(host_label("kaputt"), None);
    }
}
