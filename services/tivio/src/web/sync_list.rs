//! The add-on and plugin lists of a profile (Nuvio dashboard sections
//! "Addons" and "Plugins"), one implementation for both.
//!
//! Reading: the PostgREST table read the Nuvio dashboard makes,
//! `GET /rest/v1/{table}?select=*&user_id=eq.…&profile_id=eq.…&order=sort_order.asc,created_at.asc`
//! (row-level security limits it to the user's own rows). Writing: always
//! the complete list through `sync_push_{table}` (`p_{table}`,
//! `p_profile_id`), with the user's access token. The managed Tivio add-on row
//! (`managed_by = 'tivio'`) travels along unchanged; `sync_push_addons` keeps
//! it in any case. Its URL carries the profile's add-on key, so it is never
//! shown, put into a form or logged.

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

use super::sync::{self, ProfileParam, SyncProfile};
use super::{Account, layout};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::net::{self, NetPolicy};
use crate::nuvio::NuvioError;
use crate::session::AccessToken;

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
                      AccessToken(token): AccessToken,
                      ProfileParam(profil): ProfileParam| async move {
                    let ctx = match Ctx::load(kind, &state, lang, &account, &token, profil).await {
                        Ok(ctx) => ctx,
                        Err(response) => return *response,
                    };
                    ctx.page(StatusCode::OK, None, &EntryForm::default())
                },
            ),
        )
        .route(
            &format!("{base}/hinzufuegen"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      AccessToken(token): AccessToken,
                      ProfileParam(profil): ProfileParam,
                      Form(form): Form<EntryForm>| async move {
                    let ctx = match Ctx::load(kind, &state, lang, &account, &token, profil).await {
                        Ok(ctx) => ctx,
                        Err(response) => return *response,
                    };
                    ctx.add(&state, form).await
                },
            ),
        )
        .route(
            &format!("{base}/alle-loeschen"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      AccessToken(token): AccessToken,
                      ProfileParam(profil): ProfileParam| async move {
                    let ctx = match Ctx::load(kind, &state, lang, &account, &token, profil).await {
                        Ok(ctx) => ctx,
                        Err(response) => return *response,
                    };
                    let kept: Vec<Row> = ctx.rows.iter().filter(|r| r.managed()).cloned().collect();
                    ctx.push(&state, kept).await
                },
            ),
        )
        .route(
            &format!("{base}/{{id}}/{{action}}"),
            post(
                move |State(state): State<AppState>,
                      lang: Lang,
                      account: Account,
                      AccessToken(token): AccessToken,
                      ProfileParam(profil): ProfileParam,
                      Path((id, action)): Path<(String, String)>,
                      Form(form): Form<EntryForm>| async move {
                    let action = match action.as_str() {
                        "bearbeiten" => Action::Edit,
                        "loeschen" => Action::Delete,
                        "hoch" => Action::Up,
                        "runter" => Action::Down,
                        _ => return StatusCode::NOT_FOUND.into_response(),
                    };
                    let ctx = match Ctx::load(kind, &state, lang, &account, &token, profil).await {
                        Ok(ctx) => ctx,
                        Err(response) => return *response,
                    };
                    ctx.change(&state, &id, action, form).await
                },
            ),
        )
}

#[derive(Clone, Copy)]
enum Action {
    Edit,
    Delete,
    Up,
    Down,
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

/// Everything a request on a list works with.
struct Ctx<'a> {
    kind: &'static ListKind,
    lang: Lang,
    account: &'a Account,
    token: &'a str,
    profil: i16,
    profiles: Vec<SyncProfile>,
    /// The profile shows profile 1's list and cannot change it.
    read_only: bool,
    rows: Vec<Row>,
}

impl<'a> Ctx<'a> {
    async fn load(
        kind: &'static ListKind,
        state: &AppState,
        lang: Lang,
        account: &'a Account,
        token: &'a str,
        profil: i16,
    ) -> Result<Ctx<'a>, Box<Response>> {
        let t = lang.texts();
        let title = (kind.texts)(t).title;
        let fail = |e| Box::new(sync::failure(lang, account, kind.nav, title, e));
        let profiles = sync::load_profiles(&state.nuvio, token, t)
            .await
            .map_err(fail)?;
        let Some(profile) = profiles.iter().find(|p| p.index == profil) else {
            return Err(Box::new(StatusCode::NOT_FOUND.into_response()));
        };
        let read_only = (kind.uses_primary)(profile);
        let source = if read_only { 1 } else { profil };
        let query = format!(
            "select=*&user_id=eq.{}&profile_id=eq.{source}&order=sort_order.asc,created_at.asc",
            account.actor.user_id
        );
        let rows: Vec<Row> = state
            .nuvio
            .select(token, kind.table, &query)
            .await
            .map_err(fail)?;
        Ok(Ctx {
            kind,
            lang,
            account,
            token,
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

    fn page(&self, status: StatusCode, error: Option<&str>, form: &EntryForm) -> Response {
        let (t, lt) = self.texts();
        let title = lt.title;
        let rows: Vec<RowView> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| RowView::new(self.kind, &lt, row, i, self.rows.len()))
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
        let body = layout::render(&ListTemplate {
            t,
            csrf: &self.account.csrf,
            base: self.kind.base,
            id_prefix: self.kind.id_prefix,
            profil: self.profil,
            tabs: sync::tabs(self.kind.base, &self.profiles, self.profil),
            read_only: self.read_only,
            can_delete_all: !self.read_only && self.rows.iter().any(|r| !r.managed()),
            count_label,
            error,
            new_url: form.url.trim(),
            new_name: form.name.trim(),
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
        self.page(status, Some(message), &EntryForm::default())
    }

    /// Validated URL and name of a form, or the message to show.
    async fn entry(
        &self,
        state: &AppState,
        form: &EntryForm,
        current: Option<&Row>,
    ) -> Result<(String, Option<String>), &'static str> {
        let t = self.lang.texts();
        let url = valid_url(&form.url, self.kind.manifest).ok_or(t.error_sync_url)?;
        let name = form.name.trim();
        if name.chars().count() > NAME_MAX_CHARS || name.chars().any(char::is_control) {
            return Err(t.error_sync_name);
        }
        let duplicate = self
            .rows
            .iter()
            .filter(|r| current.is_none_or(|c| c.id != r.id))
            .any(|r| r.url == url);
        if duplicate {
            return Err(t.error_sync_duplicate);
        }
        let mut name = (!name.is_empty()).then(|| name.to_owned());
        let changed = current.is_none_or(|c| c.url != url);
        if self.kind.manifest && changed {
            let policy = NetPolicy::for_owner(
                self.account.actor.is_admin,
                state.config.allow_private_sources,
            );
            let manifest_name = fetch_manifest_name(&url, policy)
                .await
                .map_err(|e| match e {
                    ManifestError::Blocked => t.error_manifest_blocked,
                    ManifestError::Failed => t.error_manifest,
                })?;
            if name.is_none() {
                name = manifest_name;
            }
        }
        Ok((url, name))
    }

    async fn add(&self, state: &AppState, form: EntryForm) -> Response {
        let t = self.lang.texts();
        if self.read_only {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_primary);
        }
        let (url, name) = match self.entry(state, &form, None).await {
            Ok(entry) => entry,
            Err(message) => {
                return self.page(StatusCode::UNPROCESSABLE_ENTITY, Some(message), &form);
            }
        };
        let mut rows = self.rows.clone();
        rows.push(Row {
            id: String::new(),
            url,
            name,
            enabled: form.enabled.is_some(),
            managed_by: None,
            repo_type: None,
        });
        self.push(state, rows).await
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
            return StatusCode::NOT_FOUND.into_response();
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
            Action::Up if index == 0 => return self.back(),
            Action::Up => rows.swap(index, index - 1),
            Action::Down if index + 1 == rows.len() => return self.back(),
            Action::Down => rows.swap(index, index + 1),
            Action::Edit => {
                let (url, name) = match self.entry(state, &form, Some(&self.rows[index])).await {
                    Ok(entry) => entry,
                    Err(message) => return self.refuse(StatusCode::UNPROCESSABLE_ENTITY, message),
                };
                let row = &mut rows[index];
                row.url = url;
                row.name = name;
                row.enabled = form.enabled.is_some();
            }
        }
        self.push(state, rows).await
    }

    /// Replaces the profile's list with `rows` (in this order) through
    /// `sync_push_{table}`.
    async fn push(&self, state: &AppState, rows: Vec<Row>) -> Response {
        let t = self.lang.texts();
        if self.read_only {
            return self.refuse(StatusCode::CONFLICT, t.error_sync_primary);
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
        match state.nuvio.rpc::<Value>(self.token, &rpc, args).await {
            Ok(_) => self.back(),
            Err(NuvioError::Unauthorized) => sync::session_rejected(),
            Err(e) => {
                let (status, message) = sync::failure_parts(t, e);
                self.refuse(status, message)
            }
        }
    }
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
    /// The stored name for the edit form (may be empty).
    raw_name: String,
    /// Shown address; the managed row's key is masked.
    url: String,
    enabled: bool,
    managed: bool,
    first: bool,
    last: bool,
}

impl RowView {
    fn new(kind: &ListKind, lt: &ListTexts, row: &Row, i: usize, len: usize) -> RowView {
        let raw_name = row.name.as_deref().unwrap_or("").trim().to_owned();
        let name = if !raw_name.is_empty() {
            raw_name.clone()
        } else if kind.manifest {
            host_label(&row.url).unwrap_or_else(|| lt.unnamed.to_owned())
        } else {
            lt.unnamed.to_owned()
        };
        RowView {
            id: row.id.clone(),
            name,
            raw_name,
            url: if row.managed() {
                mask_managed_url(&row.url)
            } else {
                row.url.clone()
            },
            enabled: row.enabled,
            managed: row.managed(),
            first: i == 0,
            last: i + 1 == len,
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
