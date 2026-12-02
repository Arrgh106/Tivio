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
//! The managed Tivio add-on row (`managed_by = 'tivio'`) always comes
//! first and is always enabled: the list is sorted that way when loaded and
//! pushed (`sync_push_addons` enforces the same). It cannot be changed here:
//! the page shows it as a fixed card on top, with its name only, without
//! URL, id or actions, and it is not counted. Its URL carries the profile's
//! add-on key, so it is never shown, put into a form or logged.

use std::sync::LazyLock;
use std::time::Duration;

use askama::Template;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};

use super::nav_count::AddonBadge;
use super::sync::{self, SyncPage, SyncProfile, SyncRequest, UserApi};
use super::{Account, layout};
use crate::AppState;
use crate::i18n::Texts;
use crate::net::{self, NetPolicy};
use crate::sync_api::SyncError;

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
            get(move |req: SyncRequest| handle(kind, req, Op::Show)),
        )
        .route(
            &format!("{base}/hinzufuegen"),
            post(move |req: SyncRequest, Form(form): Form<EntryForm>| {
                handle(kind, req, Op::Add(form))
            }),
        )
        .route(
            &format!("{base}/alle-loeschen"),
            post(move |req: SyncRequest| handle(kind, req, Op::DeleteAll)),
        )
        .route(
            &format!("{base}/{{id}}/{{action}}"),
            post(
                move |req: SyncRequest,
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
                        let t = req.lang.texts();
                        return sync::error_page(
                            req.lang,
                            &req.account,
                            kind.nav,
                            (kind.texts)(t).title,
                            StatusCode::NOT_FOUND,
                            t.error_sync_entry_missing,
                        );
                    };
                    handle(kind, req, Op::Change(id, action, form)).await
                },
            ),
        )
}

/// Runs `op` with the user's gateway access and adds a renewed session cookie.
async fn handle(kind: &'static ListKind, req: SyncRequest, op: Op) -> Response {
    let api = req.api();
    let response = run(kind, &req, &api, op).await;
    api.finish(response)
}

async fn run(kind: &'static ListKind, req: &SyncRequest, api: &UserApi<'_>, op: Op) -> Response {
    let t = req.lang.texts();
    let page = match SyncPage::load(req, api, kind.nav, (kind.texts)(t).title).await {
        Ok(page) => page,
        Err(response) => return *response,
    };
    // A new add-on's manifest is fetched before the list is loaded, so the
    // list that is checked again before the push is as fresh as possible.
    let mut prepared = None;
    if let Op::Add(form) = &op {
        prepared = Some(prepare_new(kind, &req.state, form, t).await);
    }
    let ctx = match Ctx::load(kind, page).await {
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
        Op::Change(id, action, form) => ctx.change(&req.state, &id, action, form).await,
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
    url: &str,
    name: Option<String>,
    t: &'static Texts,
) -> Result<Option<String>, &'static str> {
    // The account's own add-ons: never privileged (only Root sources are).
    let policy = NetPolicy::for_owner(false, state.config.allow_private_sources);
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
    form: &EntryForm,
    t: &'static Texts,
) -> Result<(String, Option<String>), &'static str> {
    let (url, name) = validate_form(kind, form, t)?;
    let name = if kind.manifest {
        manifest_name(state, &url, name, t).await?
    } else {
        name
    };
    Ok((url, name))
}

/// Everything a request on a list works with.
struct Ctx<'a> {
    kind: &'static ListKind,
    page: SyncPage<'a>,
    /// The profile shows profile 1's list and cannot change it.
    read_only: bool,
    rows: Vec<Row>,
}

impl<'a> Ctx<'a> {
    async fn load(kind: &'static ListKind, page: SyncPage<'a>) -> Result<Ctx<'a>, Box<Response>> {
        let read_only = (kind.uses_primary)(page.profile());
        let source = if read_only { 1 } else { page.profil };
        let mut rows = read_rows(kind, page.api, page.account, source)
            .await
            .map_err(|e| Box::new(page.fail(e)))?;
        managed_first(&mut rows);
        Ok(Ctx {
            kind,
            page,
            read_only,
            rows,
        })
    }

    fn texts(&self) -> (&'static Texts, ListTexts) {
        let t = self.page.t();
        (t, (self.kind.texts)(t))
    }

    fn back(&self) -> Response {
        Redirect::to(&format!("{}?profil={}", self.kind.base, self.page.profil)).into_response()
    }

    fn framed(&self, status: StatusCode, message: &str) -> Response {
        self.page.error_page(status, message)
    }

    fn page(
        &self,
        status: StatusCode,
        error: Option<&str>,
        list: &[Row],
        form: &FormState,
    ) -> Response {
        let (t, lt) = self.texts();
        // The managed add-on is the fixed card on top (name only).
        let fixed = (self.kind.table == "addons")
            .then(|| list.iter().find(|r| r.managed()))
            .flatten()
            .map(FixedView::new);
        // Only the other rows are listed and counted; `i` stays the index in
        // the full list, as the move actions use it.
        let movable: Vec<usize> = movable_positions(list);
        let rows: Vec<RowView> = list
            .iter()
            .enumerate()
            .filter(|(_, row)| !row.managed())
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
            csrf: &self.page.account.csrf,
            base: self.kind.base,
            id_prefix: self.kind.id_prefix,
            profil: self.page.profil,
            read_only: self.read_only,
            can_delete_all: !self.read_only && list.iter().any(|r| !r.managed()),
            count_label,
            error,
            new_url: if form.row.is_none() { &form.url } else { "" },
            new_name: if form.row.is_none() { &form.name } else { "" },
            new_enabled: !new_form || form.enabled,
            fixed,
            rows,
            lt,
        });
        let mut response = self.page.frame(status, body);
        if self.kind.table == "addons" {
            // The sidebar shows this count too; no second request for it.
            response
                .extensions_mut()
                .insert(AddonBadge::Known(count as u64));
        }
        response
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
        let t = self.page.t();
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
        let t = self.page.t();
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
                // Reorder rule: moves act on the listed rows. A listed row
                // swaps with its listed neighbour; managed rows stay first
                // (neighbours skip over them), so they are never lost or
                // duplicated. `push` sends the full list with `sort_order`
                // renumbered 0..n in this order, as the apps push it.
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
                    match manifest_name(state, &url, name, t).await {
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

    /// Replaces the profile's list with `rows` (in this order, managed rows
    /// first and enabled) through `sync_push_{table}` – unless the list
    /// changed since it was loaded.
    async fn push(&self, mut rows: Vec<Row>) -> Response {
        let t = self.page.t();
        if self.read_only {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_primary);
        }
        // Only a refused refresh ends the session (R38).
        let fail = |e| match e {
            SyncError::Unauthorized if self.page.api.session_ended() => sync::session_rejected(),
            e => {
                let (status, message) = sync::failure_parts(t, e);
                self.refuse(status, message)
            }
        };
        let mut current = match read_rows(
            self.kind,
            self.page.api,
            self.page.account,
            self.page.profil,
        )
        .await
        {
            Ok(current) => current,
            Err(e) => return fail(e),
        };
        // Compared (and shown) in the order `load` gives the list.
        managed_first(&mut current);
        if fingerprint(&current) != fingerprint(&self.rows) {
            return self.page(
                StatusCode::CONFLICT,
                Some(t.error_sync_changed),
                &current,
                &FormState::default(),
            );
        }
        managed_first(&mut rows);
        for row in rows.iter_mut().filter(|r| r.managed()) {
            row.enabled = true;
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
            "p_profile_id": self.page.profil,
        });
        let rpc = format!("sync_push_{}", self.kind.table);
        match self.page.api.rpc::<Value>(&rpc, args).await {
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
) -> Result<Vec<Row>, SyncError> {
    let query = format!(
        "select=*&user_id=eq.{}&profile_id=eq.{source}&order=sort_order.asc,created_at.asc",
        account.user_id
    );
    api.select(kind.table, &query).await
}

/// PostgREST query counting the add-ons of profile `source` that the
/// add-ons page lists: all but the managed ones (see the module docs). The
/// overview tile and the sidebar count use it, so all three numbers agree.
pub(super) fn visible_addons_query(user: crate::db::UserId, source: i16) -> String {
    format!("select=id&user_id=eq.{user}&profile_id=eq.{source}&managed_by=is.null")
}

/// An add-on of a profile's list (for the collections' catalog sources).
pub(super) struct InstalledAddon {
    pub url: String,
    pub name: Option<String>,
    pub enabled: bool,
}

/// The add-ons `profile` uses: its own list, or profile 1's when it shares
/// the primary add-ons.
pub(super) async fn installed_addons(
    api: &UserApi<'_>,
    account: &Account,
    profile: &SyncProfile,
) -> Result<Vec<InstalledAddon>, SyncError> {
    let source = if profile.uses_primary_addons {
        1
    } else {
        profile.index
    };
    let kind = &super::addons::ADDONS;
    Ok(read_rows(kind, api, account, source)
        .await?
        .into_iter()
        .map(|row| InstalledAddon {
            url: row.url,
            name: row.name,
            enabled: row.enabled,
        })
        .collect())
}

/// Names of the enabled entries of the add-on (`plugins = false`) or plugin
/// list `profile` uses, as the dashboard offers them for the auto-play
/// filters.
pub(super) async fn enabled_names(
    api: &UserApi<'_>,
    account: &Account,
    profile: &SyncProfile,
    plugins: bool,
) -> Result<Vec<String>, SyncError> {
    let kind = if plugins {
        &super::plugins::PLUGINS
    } else {
        &super::addons::ADDONS
    };
    let source = if (kind.uses_primary)(profile) {
        1
    } else {
        profile.index
    };
    Ok(read_rows(kind, api, account, source)
        .await?
        .into_iter()
        .filter(|row| row.enabled)
        .filter_map(|row| row.name.map(|n| n.trim().to_owned()))
        .filter(|n| !n.is_empty())
        .collect())
}

/// Puts the managed rows first, keeping the order within both groups.
fn managed_first(rows: &mut [Row]) {
    rows.sort_by_key(|r| !r.managed());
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
pub(super) fn valid_url(value: &str, manifest: bool) -> Option<String> {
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

pub(super) enum ManifestError {
    /// The address is not allowed for this account (SSRF guard).
    Blocked,
    /// Not reachable, not 2xx, too large or not a JSON object.
    Failed,
}

static MANIFEST_CLIENTS: LazyLock<net::Clients> =
    LazyLock::new(|| net::Clients::new(MANIFEST_TIMEOUT));

/// Loads an add-on manifest and returns its `name` (trimmed, at most 100
/// characters).
async fn fetch_manifest_name(
    url: &str,
    policy: NetPolicy,
) -> Result<Option<String>, ManifestError> {
    let manifest = fetch_manifest(url, policy).await?;
    Ok(manifest
        .get("name")
        .and_then(Value::as_str)
        .map(clean_name)
        .filter(|n| !n.is_empty()))
}

/// `value` without control characters, at most 100 characters, trimmed.
pub(super) fn clean_name(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Loads an add-on manifest (a JSON object). The URL may carry the add-on's
/// configuration and secrets, so it is never logged; neither is anything
/// the server answered.
pub(super) async fn fetch_manifest(
    url: &str,
    policy: NetPolicy,
) -> Result<serde_json::Map<String, Value>, ManifestError> {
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
    Ok(manifest)
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

struct RowView {
    id: String,
    name: String,
    url: String,
    enabled: bool,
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
            url: row.url.clone(),
            enabled: row.enabled,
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

/// The managed add-on as the fixed card shows it: never its URL or id (the
/// URL carries the profile's add-on key).
struct FixedView {
    name: String,
    enabled: bool,
}

impl FixedView {
    fn new(row: &Row) -> FixedView {
        let name = row.name.as_deref().unwrap_or("").trim();
        FixedView {
            name: if name.is_empty() { "Tivio" } else { name }.to_owned(),
            enabled: row.enabled,
        }
    }
}

/// The host without `www.`, as the Nuvio dashboard shows unnamed add-ons.
fn host_label(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?;
    Some(host.strip_prefix("www.").unwrap_or(host).to_owned())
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
    read_only: bool,
    can_delete_all: bool,
    count_label: String,
    error: Option<&'a str>,
    /// Kept in the add dialog after a failed attempt.
    new_url: &'a str,
    new_name: &'a str,
    new_enabled: bool,
    /// The managed add-on, shown fixed on top (add-ons only).
    fixed: Option<FixedView>,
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
    fn host_label_drops_www() {
        assert_eq!(
            host_label("https://www.a.example/x").as_deref(),
            Some("a.example")
        );
        assert_eq!(host_label("kaputt"), None);
    }
}
