//! `/manage/tv-einstellungen` and `/manage/mobil-einstellungen` (Nuvio
//! dashboard sections "TV Settings" and "Mobile Settings"): the settings
//! snapshot of a profile, edited per category or through a search.
//!
//! Reading: `sync_pull_profile_settings_blob {p_platform, p_profile_id}` →
//! `[{profile_id, settings_json, updated_at}]`; writing:
//! `sync_push_profile_settings_blob_guarded {p_profile_id, p_settings_json,
//! p_platform, p_expected_updated_at}` – the dashboard's interfaces, with the
//! user's own access token (ruling R28). The guarded push refuses the write
//! (`409`) when the snapshot changed since `p_expected_updated_at` (the
//! `updated_at` the form was rendered from, sent back as `stand`).
//!
//! Saving re-reads the snapshot, compares every submitted setting with its
//! stored value and writes only the changed ones into it (see
//! [`crate::settings_schema::apply`]); all other content stays as stored.
//! The settings and their definitions are in [`crate::settings_schema`].
//! Integrations are Root's standards ([`super::admin_integrations`]) and
//! tracking is edited on the Tracking page ([`super::tracking`]), both for
//! the two devices at once, and Debrid is no longer offered: those settings
//! ([`services::moved`]) and the categories made only of them
//! ([`services::hidden_category`]) are neither shown, nor found by the
//! search, nor saved here. An old link to such a category shows the first
//! one.
//! Below the cards a closed „Sync-Diagnose“ lists, read-only, the values of
//! the device's snapshot that neither this page, Tracking nor Root's
//! integrations edit (see
//! [`settings_diag`]).
//! Everything works without JavaScript: option tiles are radio buttons,
//! switches are checkboxes, one form per page.
//!
//! A setting shown only while others match (`visible_when`) is always part
//! of the form; while its conditions do not hold, its row is `hidden` and
//! carries them (`data-show-if`), so `settings-form.js` shows it as soon as
//! they hold. Submitted unchanged it changes nothing (see
//! [`submitted_change`]).
//!
//! Access keys (ruling R42) live in the profile's provider credentials, as
//! on the dashboard: `sync_pull_provider_credentials {p_profile_id}`,
//! `sync_push_provider_credentials {p_profile_id, p_credentials:
//! [{provider, credential_json: {api_key|client_id}}], p_origin_client_id}`.
//! Root sets them for every profile ([`super::admin_integrations`]),
//! write-only: a page shows only whether one is stored, an empty input
//! keeps it, "Entfernen" removes it (ruling R43;
//! `sync_delete_provider_credentials` is not used). The form reading, rows
//! and snapshot writing here are shared with the Tracking page and Root's
//! integrations.
//! Like the dashboard, a save moves keys that older apps still mirror in the
//! snapshot into credential rows (`sync_seed_provider_credentials`, which
//! only adds missing rows) and writes the snapshot without them.
//!
//! The form carries the values it was first rendered with (`o:<path>`). When
//! an app saved the snapshot while the page was open (the form's `stand` is
//! older, or the guarded push is refused), only the settings that differ
//! from those are put onto the current snapshot and saved, without a
//! message about it beyond a note on the saved page ([`ConflictRetry`]); the
//! app's other changes stay. Only when that fails [`SAVE_ATTEMPTS`] times
//! (or the form lacks the originals) the form keeps the user's input with
//! the conflict message, and "Meine Änderungen auf den neuen Stand
//! anwenden" puts the user's changes onto the current snapshot for review.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::extract::Query;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::layout::{self, Nav};
use super::settings_diag::{self, DiagEntry};
use super::sync::{self, SyncPage, SyncRequest, UserApi};
use super::sync_list;
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::settings_schema::{
    self as schema, Choice, CondOp, Credential, Field, InputError, Kind, Platform, RuntimeOptions,
    Schema, Widget, number_text, services,
};
use crate::sync_api::SyncError;
use crate::time;
use axum::http::HeaderMap;

const TV_BASE: &str = "/manage/tv-einstellungen";
const MOBILE_BASE: &str = "/manage/mobil-einstellungen";
/// Longest search accepted (characters).
const QUERY_MAX_CHARS: usize = 100;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            TV_BASE,
            get(|req, headers: HeaderMap, Query(view)| {
                show(req, Platform::Tv, view, swapped(&headers))
            })
            .post(|req, Query(view), Form(form)| save(req, Platform::Tv, view, form)),
        )
        .route(
            MOBILE_BASE,
            get(|req, headers: HeaderMap, Query(view)| {
                show(req, Platform::Mobile, view, swapped(&headers))
            })
            .post(|req, Query(view), Form(form)| save(req, Platform::Mobile, view, form)),
        )
}

/// A request of the live search (htmx): the response only replaces the
/// results, tabs and header buttons (`hx-select`), so the diagnosis below
/// them is not needed. A history restore (`HX-History-Restore-Request`)
/// shows the whole page.
fn swapped(headers: &HeaderMap) -> bool {
    headers.contains_key("hx-request") && !headers.contains_key("hx-history-restore-request")
}

fn base(platform: Platform) -> &'static str {
    match platform {
        Platform::Tv => TV_BASE,
        Platform::Mobile => MOBILE_BASE,
    }
}

/// What the URL selects besides the profile.
#[derive(Debug, Default, Deserialize)]
struct View {
    #[serde(default)]
    kategorie: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    gespeichert: Option<String>,
    /// Saved onto a state an app had changed meanwhile ([`KEPT_QUERY`]).
    #[serde(default)]
    beibehalten: Option<String>,
}

impl View {
    /// The search, trimmed and lower case; `None` when empty.
    fn query(&self) -> Option<String> {
        let q: String = self
            .q
            .as_deref()
            .unwrap_or("")
            .trim()
            .chars()
            .take(QUERY_MAX_CHARS)
            .collect();
        (!q.is_empty()).then_some(q)
    }
}

/// A submitted form: `stand`, the rendered settings (`feld`, repeated) and
/// their values (`f:<name>`, repeated for lists); the name is the path here
/// and the setting id or key provider on the pages built from `services.json`.
/// The values shown when the form was rendered travel along as `o:<name>`,
/// so a conflict can tell the user's changes from the rest. Access keys come
/// as `k:<name>` (write-only) and `entfernen` (remove).
#[derive(Default)]
pub(super) struct Submitted {
    pub(super) stand: String,
    pub(super) fields: Vec<String>,
    pub(super) values: HashMap<String, Vec<String>>,
    pub(super) originals: HashMap<String, Vec<String>>,
    pub(super) keys: HashMap<String, String>,
    pub(super) remove: Vec<String>,
    /// `uebernehmen`: apply the changes onto the current state for review.
    pub(super) action: String,
}

impl std::fmt::Debug for Submitted {
    // Never print entered access keys.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Submitted")
            .field("stand", &self.stand)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

impl Submitted {
    pub(super) fn read(form: Vec<(String, String)>) -> Submitted {
        let mut out = Submitted::default();
        for (name, value) in form {
            if name == "stand" {
                out.stand = value;
            } else if name == "aktion" {
                out.action = value;
            } else if name == "feld" {
                if !out.fields.contains(&value) {
                    out.fields.push(value);
                }
            } else if name == "entfernen" {
                out.remove.push(value);
            } else if let Some(path) = name.strip_prefix("f:") {
                out.values.entry(path.to_owned()).or_default().push(value);
            } else if let Some(path) = name.strip_prefix("o:") {
                out.originals
                    .entry(path.to_owned())
                    .or_default()
                    .push(value);
            } else if let Some(path) = name.strip_prefix("k:") {
                out.keys.insert(path.to_owned(), value);
            }
        }
        out
    }

    pub(super) fn originals(&self, path: &str) -> Option<Vec<&str>> {
        self.originals
            .get(path)
            .map(|v| v.iter().map(String::as_str).collect())
    }

    pub(super) fn has(&self, path: &str) -> bool {
        self.fields.iter().any(|f| f == path)
    }

    pub(super) fn inputs(&self, path: &str) -> Vec<&str> {
        self.values
            .get(path)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

async fn show(req: SyncRequest, platform: Platform, view: View, swapped: bool) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api, platform).await {
        Ok(mut ctx) => {
            ctx.diagnose = !swapped;
            let notice = view
                .gespeichert
                .is_some()
                .then(|| saved_notice(ctx.t(), view.beibehalten.is_some()));
            ctx.render(&view, StatusCode::OK, &Shown::Stored, notice, None)
                .await
        }
        Err(response) => *response,
    };
    api.finish(response)
}

async fn save(
    req: SyncRequest,
    platform: Platform,
    view: View,
    form: Vec<(String, String)>,
) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api, platform).await {
        Ok(ctx) => ctx.save(&view, Submitted::read(form)).await,
        Err(response) => *response,
    };
    api.finish(response)
}

/// Which values the form shows.
pub(super) enum Shown {
    /// The stored ones.
    Stored,
    /// The submitted ones (refused save), with messages per setting.
    Submitted(Box<Submitted>, HashMap<String, String>),
}

/// The setting of `platform` shown under the form name `path`, when this
/// page offers it (see [`Ctx::offers`]).
fn offered_field(platform: Platform, path: &str) -> Option<&'static Field> {
    platform
        .schema()
        .field(path)
        .filter(|f| !services::moved(platform, &f.path))
}

/// The page frame and the snapshot as read right now.
struct Ctx<'a> {
    page: SyncPage<'a>,
    state: &'a AppState,
    platform: Platform,
    schema: &'static Schema,
    snapshot: Snapshot,
    /// Render the sync diagnosis (not for the live search).
    diagnose: bool,
}

impl<'a> Ctx<'a> {
    async fn load(
        req: &'a SyncRequest,
        api: &'a UserApi<'a>,
        platform: Platform,
    ) -> Result<Ctx<'a>, Box<Response>> {
        let t = req.lang.texts();
        let (nav, title) = match platform {
            Platform::Tv => (Nav::TvSettings, t.nav_tv_settings),
            Platform::Mobile => (Nav::MobileSettings, t.nav_mobile_settings),
        };
        let page = SyncPage::load(req, api, nav, title).await?;
        let snapshot = Snapshot::pull(api, platform, page.profil)
            .await
            .map_err(|e| Box::new(page.fail(e)))?;
        Ok(Ctx {
            page,
            state: &req.state,
            platform,
            schema: platform.schema(),
            snapshot,
            diagnose: true,
        })
    }

    fn t(&self) -> &'static Texts {
        self.page.t()
    }

    fn lang(&self) -> Lang {
        self.page.lang
    }

    /// Whether this page offers `field` (it has not moved to Tracking or
    /// Root's integrations).
    fn offers(&self, field: &Field) -> bool {
        !services::moved(self.platform, &field.path)
    }

    /// The categories this page shows.
    fn categories(&self) -> impl Iterator<Item = &'static schema::Category> + use<> {
        let platform = self.platform;
        self.schema
            .categories
            .iter()
            .filter(move |c| !services::hidden_category(platform, &c.id))
    }

    /// The category `id` when this page shows it.
    fn category(&self, id: &str) -> Option<&'static schema::Category> {
        self.categories().find(|c| c.id == id)
    }

    /// The URL of the page showing `view`'s category or search.
    fn view_url(&self, view: &View, saved: bool) -> String {
        let mut url = format!("{}?profil={}", base(self.platform), self.page.profil);
        if let Some(q) = view.query() {
            url.push_str("&q=");
            url.extend(form_urlencoded::byte_serialize(q.as_bytes()));
        } else if let Some(id) = view
            .kategorie
            .as_deref()
            .filter(|id| self.category(id).is_some())
        {
            url.push_str("&kategorie=");
            url.push_str(id);
        }
        if saved {
            url.push_str("&gespeichert=1");
        }
        url
    }

    async fn save(mut self, view: &View, submitted: Submitted) -> Response {
        let t = self.t();
        if submitted.action == "uebernehmen" {
            return self.reapply(view, submitted).await;
        }
        let platform = self.platform;
        let field_of = |path: &str| offered_field(platform, path);
        // What the user changed, for a state an app changed meanwhile.
        let resolvable = tells_changes(&submitted, field_of);
        let changed = reapplied(&submitted, field_of);
        let mut retry = ConflictRetry::default();
        if submitted.stand.trim() != self.snapshot.stand {
            if !resolvable {
                return self.conflict(view, submitted).await;
            }
            retry.stale();
        }
        let needs_runtime = submitted
            .fields
            .iter()
            .any(|p| field_of(p).is_some_and(|f| f.runtime_options.is_some()));
        let runtime = if needs_runtime {
            self.runtime_names().await
        } else {
            Runtime::default()
        };
        loop {
            let form = if retry.merged() { &changed } else { &submitted };
            let changes = match self.changes(form, &runtime) {
                Ok(changes) => changes,
                Err(errors) => {
                    let shown = Shown::Submitted(Box::new(submitted), errors);
                    return self
                        .render(
                            view,
                            StatusCode::UNPROCESSABLE_ENTITY,
                            &shown,
                            None,
                            Some(t.settings_invalid),
                        )
                        .await;
                }
            };
            if changes.is_empty() {
                return Redirect::to(&self.view_url(view, false)).into_response();
            }
            let written = self
                .snapshot
                .write(
                    self.page.api,
                    self.page.profil,
                    self.platform,
                    &changes,
                    &[],
                )
                .await;
            let error = match written {
                Ok(()) => {
                    let mut url = self.view_url(view, true);
                    if retry.merged() {
                        url.push_str(KEPT_QUERY);
                    }
                    return Redirect::to(&url).into_response();
                }
                Err(SyncError::Rejected(409)) if resolvable && retry.again() => {
                    match Snapshot::pull(self.page.api, self.platform, self.page.profil).await {
                        Ok(fresh) => {
                            self.snapshot = fresh;
                            continue;
                        }
                        Err(e) => e,
                    }
                }
                Err(SyncError::Rejected(409)) => return self.conflict(view, submitted).await,
                Err(e) => e,
            };
            if matches!(error, SyncError::Unauthorized) && self.page.api.session_ended() {
                return sync::session_rejected();
            }
            let (status, message) = sync::failure_parts(t, error);
            let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
            return self.render(view, status, &shown, None, Some(message)).await;
        }
    }

    /// The changes `form` asks for on the snapshot, or the messages of the
    /// refused inputs.
    fn changes(
        &self,
        form: &Submitted,
        runtime: &Runtime,
    ) -> Result<Vec<(&'static Field, Value)>, HashMap<String, String>> {
        let t = self.t();
        let mut changes = Vec::new();
        let mut errors = HashMap::new();
        for path in &form.fields {
            // Settings and access keys of `services.json` are not saved here.
            let Some(field) = offered_field(self.platform, path) else {
                continue;
            };
            if field.readonly || field.kind == Kind::Secret {
                continue;
            }
            let current = schema::current(self.schema, field, &self.snapshot.blob);
            let choices = || {
                options_for(field, &current, runtime, t, self.lang())
                    .into_iter()
                    .map(|o| o.choice)
                    .collect()
            };
            let inputs = form.inputs(path);
            match submitted_change(field, &inputs, &current, self.lang(), choices) {
                Ok(Some(value)) => changes.push((field, value)),
                Ok(None) => {}
                Err(e) => {
                    errors.insert(path.clone(), message(t, self.lang(), &e));
                }
            }
        }
        if errors.is_empty() {
            Ok(changes)
        } else {
            Err(errors)
        }
    }

    /// The form again with the conflict message (see the module
    /// documentation).
    async fn conflict(&self, view: &View, submitted: Submitted) -> Response {
        let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
        self.render(
            view,
            StatusCode::CONFLICT,
            &shown,
            None,
            Some(self.t().settings_conflict),
        )
        .await
    }

    /// After a conflict: the settings the user changed in the old form
    /// (submitted value ≠ value shown then) are put onto the snapshot as it
    /// is now and shown for review, with the current `stand`. Nothing is
    /// saved; access keys must be entered again.
    async fn reapply(self, view: &View, submitted: Submitted) -> Response {
        let platform = self.platform;
        let mut fresh = reapplied(&submitted, |path| offered_field(platform, path));
        fresh.stand = self.snapshot.stand.clone();
        let shown = Shown::Submitted(Box::new(fresh), HashMap::new());
        self.render(
            view,
            StatusCode::OK,
            &shown,
            Some(self.t().settings_reapplied),
            None,
        )
        .await
    }

    /// Names of the profile's enabled add-ons; empty when they cannot be
    /// read (the form then offers only the stored names).
    async fn runtime_names(&self) -> Runtime {
        let addons = sync_list::enabled_names(
            self.page.api,
            self.page.account,
            self.page.profile(),
        )
        .await
        .unwrap_or_else(|e: SyncError| {
            tracing::warn!(error = %e, list = "addons", "Liste für die Einstellungen nicht lesbar");
            Vec::new()
        });
        Runtime { addons }
    }

    /// The value a condition looks at: the shown one when the form had the
    /// setting, otherwise the stored one.
    fn condition_value(&self, shown: &Shown, condition: &schema::Condition) -> Value {
        if let Shown::Submitted(submitted, _) = shown
            && submitted.has(&condition.path)
            && let Some(field) = self.schema.field(&condition.path)
        {
            let inputs = submitted.inputs(&condition.path);
            return match field.kind {
                Kind::Bool => json!(inputs.contains(&"1")),
                _ => json!(inputs.last().copied().unwrap_or("")),
            };
        }
        match self.schema.field(&condition.path) {
            Some(field) => schema::current(self.schema, field, &self.snapshot.blob),
            None => schema::stored(self.schema, &condition.path, &self.snapshot.blob)
                .unwrap_or_else(|| condition.default.clone()),
        }
    }

    async fn render(
        &self,
        view: &View,
        status: StatusCode,
        shown: &Shown,
        notice: Option<&str>,
        error: Option<&str>,
    ) -> Response {
        let t = self.t();
        let lang = self.lang();
        let query = view.query();
        let lowered = query.as_deref().map(str::to_lowercase);
        // An unknown or hidden category (an old link to one that moved to
        // Tracking or Root's integrations) shows the first one.
        let active = view
            .kategorie
            .as_deref()
            .and_then(|id| self.category(id))
            .or_else(|| self.categories().next())
            .expect("a settings page keeps at least one category");
        // Part of the form: offered and found. Whether it is shown follows
        // from its conditions (`visible_when`).
        let rendered = |field: &Field| {
            self.offers(field) && lowered.as_deref().is_none_or(|q| field.matches(lang, q))
        };
        let categories: Vec<&schema::Category> = match &lowered {
            Some(_) => self.categories().collect(),
            None => vec![active],
        };
        let in_form: HashSet<&str> = categories
            .iter()
            .flat_map(|c| c.groups.iter())
            .flat_map(|g| g.fields.iter())
            .filter(|f| rendered(f))
            .map(|f| f.path.as_str())
            .collect();
        let needs_runtime = categories
            .iter()
            .flat_map(|c| c.groups.iter())
            .flat_map(|g| g.fields.iter())
            .any(|f| f.runtime_options.is_some() && rendered(f));
        let runtime = if needs_runtime {
            self.runtime_names().await
        } else {
            Runtime::default()
        };
        let mut sections = Vec::new();
        let mut hits = 0;
        for category in categories {
            let mut groups = Vec::new();
            for group in &category.groups {
                let fields: Vec<FieldView> = group
                    .fields
                    .iter()
                    .filter(|f| rendered(f))
                    .map(|f| {
                        let mut view = self.field_view(f, shown, &runtime);
                        let conditions = f
                            .visible_when
                            .iter()
                            .map(|c| {
                                let value = self.condition_value(shown, c);
                                if in_form.contains(c.path.as_str()) {
                                    Cond::Live {
                                        name: c.path.clone(),
                                        op: c.op,
                                        value: c.value.clone(),
                                        shown: value,
                                    }
                                } else {
                                    Cond::Fixed(schema::holds(c.op, c.value.as_deref(), &value))
                                }
                            })
                            .collect();
                        view.set_visibility(vec![conditions]);
                        view
                    })
                    .collect();
                if fields.is_empty() {
                    continue;
                }
                hits += fields.iter().filter(|f| !f.hidden).count();
                groups.push(GroupView::new(
                    group.label(lang),
                    group.help(lang),
                    vec![PartView::new(None, false, fields)],
                ));
            }
            if !groups.is_empty() {
                sections.push(SectionView {
                    label: category.label(lang),
                    help: category.help(lang),
                    hidden: groups.iter().all(|g| g.hidden),
                    split: column_split(&groups),
                    groups,
                });
            }
        }
        // A search finding only settings that are hidden finds nothing.
        if query.is_some() && hits == 0 {
            sections.clear();
        }
        let base = base(self.platform);
        let profil = self.page.profil;
        let categories_nav = self
            .categories()
            .map(|c| CategoryTab {
                href: format!("{base}?profil={profil}&kategorie={}", c.id),
                label: c.label(lang),
                active: query.is_none() && c.id == active.id,
            })
            .collect();
        let search_summary = query.as_deref().map(|q| {
            if hits == 1 {
                t.settings_search_result_one.replace("{q}", q)
            } else {
                t.settings_search_results
                    .replace("{n}", &hits.to_string())
                    .replace("{q}", q)
            }
        });
        let subtitle = match self.platform {
            Platform::Tv => t.settings_subtitle_tv,
            Platform::Mobile => t.settings_subtitle_mobile,
        }
        .replace("{name}", &self.page.profile().name);
        let updated = match time::parse_timestamp(&self.snapshot.stand) {
            Some(ms) => time::format_minutes(&self.state.config.timezone, lang, ms),
            None => t.overview_never.to_owned(),
        };
        let action_view = View {
            kategorie: Some(active.id.clone()),
            q: query.clone(),
            gespeichert: None,
            beibehalten: None,
        };
        let diagnosis = if self.diagnose {
            settings_diag::entries(self.platform, &self.snapshot.blob, t, lang)
        } else {
            settings_diag::Diagnosis::default()
        };
        let body = layout::render(&SettingsTemplate {
            t,
            csrf: &self.page.account.csrf,
            title: self.page.title,
            subtitle,
            updated,
            categories: categories_nav,
            base,
            profil,
            search_label: match self.platform {
                Platform::Tv => t.settings_search_tv,
                Platform::Mobile => t.settings_search_mobile,
            },
            query: query.clone().unwrap_or_default(),
            kategorie: &active.id,
            search_summary,
            static_prefix: super::STATIC_PREFIX,
            asset_version: super::asset_version(),
            sections,
            action: self.view_url(&action_view, false),
            reload: self.view_url(&action_view, false),
            edited: matches!(shown, Shown::Submitted(..)),
            conflict: status == StatusCode::CONFLICT,
            // Submitted values keep the state they were edited on: saving them
            // again after a conflict must conflict again, not overwrite.
            stand: match shown {
                Shown::Submitted(submitted, _) => submitted.stand.trim(),
                Shown::Stored => &self.snapshot.stand,
            },
            notice,
            error,
            diagnostics_summary: settings_diag::summary(t, diagnosis.total),
            diagnostics_total: diagnosis.total,
            diagnostics_more: match diagnosis.more() {
                0 => None,
                n => Some(t.settings_diag_more.replace("{n}", &n.to_string())),
            },
            diagnostics: diagnosis.entries,
        });
        let mut response = self.page.frame(status, body);
        // The live search gets less than the full page: a cache must keep
        // them apart. The page shows the account's settings: not stored.
        let headers = response.headers_mut();
        headers.append(
            header::VARY,
            HeaderValue::from_static("HX-Request, HX-History-Restore-Request"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }

    fn field_view(&self, field: &'static Field, shown: &Shown, runtime: &Runtime) -> FieldView {
        let current = schema::current(self.schema, field, &self.snapshot.blob);
        let options = options_for(field, &current, runtime, self.t(), self.lang());
        let row = Row {
            field,
            name: &field.path,
            current,
            options,
            secret_stored: false,
            note: field.note(self.lang()),
            badge: None,
        };
        field_view(row, shown, self.t(), self.lang())
    }
}

/// `p_origin_client_id` of Tivio's credential writes (the dashboard sends
/// its browser installation id; the apps use it to skip their own events).
const ORIGIN_CLIENT_ID: &str = "tivio";

/// A device's settings snapshot as read from the gateway.
pub(super) struct Snapshot {
    pub(super) blob: Value,
    /// `updated_at` as the gateway sent it (empty without a stored snapshot).
    pub(super) stand: String,
    /// Whether a snapshot is stored at all.
    pub(super) present: bool,
}

impl Snapshot {
    /// `sync_pull_profile_settings_blob` of `platform`.
    pub(super) async fn pull(
        api: &UserApi<'_>,
        platform: Platform,
        profil: i16,
    ) -> Result<Snapshot, SyncError> {
        let pulled: Value = api
            .rpc(
                "sync_pull_profile_settings_blob",
                json!({"p_platform": platform.rpc_name(), "p_profile_id": profil}),
            )
            .await?;
        let row = match pulled {
            Value::Array(mut rows) if !rows.is_empty() => rows.swap_remove(0),
            Value::Object(row) => Value::Object(row),
            _ => Value::Null,
        };
        // Like the dashboard: anything but an object counts as empty.
        let blob = match row.get("settings_json") {
            Some(v @ Value::Object(_)) => v.clone(),
            _ => json!({}),
        };
        let stand = row
            .get("updated_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        Ok(Snapshot {
            blob,
            stand,
            present: row.is_object(),
        })
    }

    /// Writes `changes` like the dashboard: access keys still mirrored in
    /// the snapshot first become credential rows (seeding adds missing rows
    /// only; providers in `touched` are left out, the caller pushes them),
    /// then the snapshot is pushed (guarded) without them. Without changes
    /// it is only rewritten to move mirrored keys out of it (the dashboard
    /// does that on every save); without either nothing is sent.
    pub(super) async fn write(
        &self,
        api: &UserApi<'_>,
        profil: i16,
        platform: Platform,
        changes: &[(&Field, Value)],
        touched: &[&str],
    ) -> Result<(), SyncError> {
        let schema = platform.schema();
        let mirrored = schema::has_credentials(schema, &self.blob);
        if changes.is_empty() && !mirrored {
            return Ok(());
        }
        self.seed_mirrored(api, profil, platform, touched).await?;
        let mut blob = self.blob.clone();
        schema::apply(schema, &mut blob, changes);
        schema::strip_credentials(schema, &mut blob);
        self.push(api, profil, platform, blob).await
    }

    /// Replaces this snapshot by `blob` as a whole (guarded against this
    /// snapshot's `updated_at`; created when none is stored). Keys this
    /// snapshot still mirrors first become credential rows where none is
    /// stored, so they survive whatever `blob` mirrors.
    pub(super) async fn replace(
        &self,
        api: &UserApi<'_>,
        profil: i16,
        platform: Platform,
        blob: Value,
    ) -> Result<(), SyncError> {
        self.seed_mirrored(api, profil, platform, &[]).await?;
        self.push(api, profil, platform, blob).await
    }

    /// Like the dashboard: access keys mirrored in this snapshot become
    /// credential rows where the profile has none (providers in `touched`
    /// are left out). Nothing is sent without a mirrored key.
    async fn seed_mirrored(
        &self,
        api: &UserApi<'_>,
        profil: i16,
        platform: Platform,
        touched: &[&str],
    ) -> Result<(), SyncError> {
        let schema = platform.schema();
        if !schema::has_credentials(schema, &self.blob) {
            return Ok(());
        }
        let rows = credential_rows(api, profil).await?;
        let seed: Vec<Value> = schema
            .credentials
            .iter()
            .filter(|c| !touched.contains(&c.provider.as_str()))
            .filter(|c| !rows.has(c))
            .filter_map(|c| {
                schema::mirrored_credential(c, &self.blob)
                    .map(|v| json!({"provider": c.provider, "credential_json": {&c.field: v}}))
            })
            .collect();
        if !seed.is_empty() {
            api.rpc::<Value>(
                "sync_seed_provider_credentials",
                json!({
                    "p_profile_id": profil,
                    "p_credentials": seed,
                    "p_origin_client_id": ORIGIN_CLIENT_ID,
                }),
            )
            .await?;
        }
        Ok(())
    }

    /// `sync_push_profile_settings_blob_guarded` of `blob`, expecting this
    /// snapshot's `updated_at` (`null` without a stored snapshot).
    async fn push(
        &self,
        api: &UserApi<'_>,
        profil: i16,
        platform: Platform,
        blob: Value,
    ) -> Result<(), SyncError> {
        let expected = if self.stand.is_empty() {
            Value::Null
        } else {
            json!(self.stand)
        };
        api.rpc::<Value>(
            "sync_push_profile_settings_blob_guarded",
            json!({
                "p_profile_id": profil,
                "p_settings_json": blob,
                "p_platform": platform.rpc_name(),
                "p_expected_updated_at": expected,
            }),
        )
        .await?;
        Ok(())
    }
}

/// What happens to an access key.
#[derive(Clone)]
pub(super) enum KeyChange {
    Set(String),
    Remove,
}

/// The change the form asks for the access key `name` (`k:<name>`,
/// `entfernen=<name>`): an empty input keeps the key.
pub(super) fn key_change(
    submitted: &Submitted,
    name: &str,
) -> Result<Option<KeyChange>, InputError> {
    if submitted.remove.iter().any(|r| r == name) {
        return Ok(Some(KeyChange::Remove));
    }
    let input = submitted.keys.get(name).map_or("", String::as_str);
    Ok(schema::parse_credential(input)?.map(KeyChange::Set))
}

/// Pushes the changed access keys; removing pushes an empty value, exactly
/// as the dashboard clears a key (ruling R43; the delete RPC is not used).
pub(super) async fn push_keys(
    api: &UserApi<'_>,
    profil: i16,
    keys: &[(&Credential, KeyChange)],
) -> Result<(), SyncError> {
    if keys.is_empty() {
        return Ok(());
    }
    let set: Vec<Value> = keys
        .iter()
        .map(|(c, change)| {
            let value = match change {
                KeyChange::Set(v) => v.as_str(),
                KeyChange::Remove => "",
            };
            json!({"provider": c.provider, "credential_json": {&c.field: value}})
        })
        .collect();
    api.rpc::<Value>(
        "sync_push_provider_credentials",
        json!({
            "p_profile_id": profil,
            "p_credentials": set,
            "p_origin_client_id": ORIGIN_CLIENT_ID,
        }),
    )
    .await?;
    Ok(())
}

/// What a page may show of a stored key so it can be told apart: its last
/// four characters (after trimming), and only for keys of eight characters
/// or more; shorter ones show nothing of themselves.
pub(super) fn key_tail(plain: &str) -> Option<String> {
    let chars: Vec<char> = plain.trim().chars().collect();
    (chars.len() >= 8).then(|| chars[chars.len() - 4..].iter().collect())
}

/// Which credential rows hold which non-empty keys (provider → fields).
#[derive(Default)]
pub(super) struct CredentialRows(HashMap<String, Vec<String>>);

impl CredentialRows {
    pub(super) fn has(&self, credential: &Credential) -> bool {
        self.0
            .get(&credential.provider)
            .is_some_and(|fields| fields.contains(&credential.field))
    }
}

/// The profile's credential rows (keys never leave this value).
pub(super) async fn credential_rows(
    api: &UserApi<'_>,
    profil: i16,
) -> Result<CredentialRows, SyncError> {
    let rows: Value = api
        .rpc(
            "sync_pull_provider_credentials",
            json!({"p_profile_id": profil}),
        )
        .await?;
    let mut stored = HashMap::new();
    for row in rows.as_array().into_iter().flatten() {
        let provider = row
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if let Some(Value::Object(json)) = row.get("credential_json")
            && !provider.is_empty()
        {
            let filled: Vec<String> = json
                .iter()
                .filter(|(_, v)| v.as_str().is_some_and(|s| !s.trim().is_empty()))
                .map(|(k, _)| k.clone())
                .collect();
            stored.insert(provider, filled);
        }
    }
    Ok(CredentialRows(stored))
}

/// The message for a refused input.
pub(super) fn message(t: &Texts, lang: Lang, error: &InputError) -> String {
    let num = |v: f64| number_text(lang, v);
    match error {
        InputError::Choice => t.error_setting_choice.to_owned(),
        InputError::Integer => t.error_setting_integer.to_owned(),
        InputError::Number => t.error_setting_number.to_owned(),
        InputError::Range(Some(min), Some(max)) => t
            .error_setting_range
            .replace("{min}", &num(*min))
            .replace("{max}", &num(*max)),
        InputError::Range(Some(min), None) => t.error_setting_min.replace("{min}", &num(*min)),
        InputError::Range(None, Some(max)) => t.error_setting_max.replace("{max}", &num(*max)),
        InputError::Range(None, None) => t.error_setting_number.to_owned(),
        InputError::Step(step) => t.error_setting_step.replace("{step}", &num(*step)),
        InputError::TooLong(n) => t.error_setting_too_long.replace("{n}", &n.to_string()),
        InputError::Control => t.error_setting_control.to_owned(),
        InputError::Json => t.error_setting_json.to_owned(),
        InputError::Color => t.error_setting_color.to_owned(),
        InputError::Regex => t.error_setting_regex.to_owned(),
        InputError::DaysCap => t.error_setting_days.to_owned(),
        InputError::ReadOnly => t.error_setting_readonly.to_owned(),
    }
}

/// One setting row to show: `field` under the form name `name` (`f:<name>`)
/// with its `current` value and the options offered.
pub(super) struct Row<'a> {
    pub(super) field: &'static Field,
    pub(super) name: &'a str,
    pub(super) current: Value,
    pub(super) options: Vec<ShownOption>,
    /// An access key is stored (credential row or mirrored in a snapshot).
    pub(super) secret_stored: bool,
    pub(super) note: Option<&'static str>,
    /// A small mark beside the label.
    pub(super) badge: Option<&'static str>,
}

/// One condition of a row's visibility as the page can evaluate it.
#[derive(Clone)]
pub(super) enum Cond {
    /// On a setting that is not part of the form: fixed.
    Fixed(bool),
    /// On the form field `name` (`f:<name>`), which shows `shown` now.
    Live {
        name: String,
        op: CondOp,
        value: Option<String>,
        shown: Value,
    },
}

impl Cond {
    fn holds(&self) -> bool {
        match self {
            Cond::Fixed(holds) => *holds,
            Cond::Live {
                op, value, shown, ..
            } => schema::holds(*op, value.as_deref(), shown),
        }
    }
}

/// Whether a row with these conditions (any alternative, all conditions of
/// it) is shown, and the rule `settings-form.js` re-evaluates when the form
/// changes (`data-show-if`: the alternatives that still depend on a field
/// of the form, `[[{name, op, value}]]`; `None` when nothing in the form can
/// change the outcome).
pub(super) fn visibility(alternatives: &[Vec<Cond>]) -> (bool, Option<String>) {
    let shown = alternatives.iter().any(|a| a.iter().all(Cond::holds));
    let mut live = Vec::new();
    for alternative in alternatives {
        if alternative.iter().any(|c| matches!(c, Cond::Fixed(false))) {
            continue;
        }
        let rule: Vec<Value> = alternative
            .iter()
            .filter_map(|c| match c {
                Cond::Live {
                    name, op, value, ..
                } => Some(json!({
                    "name": name,
                    "op": match op {
                        CondOp::Truthy => "truthy",
                        CondOp::Eq => "eq",
                        CondOp::Ne => "ne",
                    },
                    "value": value,
                })),
                Cond::Fixed(_) => None,
            })
            .collect();
        // Holds whatever the form shows: always visible.
        if rule.is_empty() {
            return (true, None);
        }
        let rule = Value::Array(rule);
        if !live.contains(&rule) {
            live.push(rule);
        }
    }
    let rule = (!live.is_empty()).then(|| Value::Array(live).to_string());
    (shown, rule)
}

/// The view of one setting row; with the submitted values and messages when
/// the form is shown again.
pub(super) fn field_view(row: Row<'_>, shown: &Shown, t: &'static Texts, lang: Lang) -> FieldView {
    let Row {
        field,
        name,
        current,
        options,
        secret_stored,
        note,
        badge,
    } = row;
    let (submitted, error) = match shown {
        Shown::Submitted(s, errors) if s.has(name) => {
            (Some(s.inputs(name)), errors.get(name).cloned())
        }
        _ => (None, None),
    };
    let stored_text = schema::form_text(field, &current, lang);
    let text = match &submitted {
        Some(inputs) => inputs.last().copied().unwrap_or("").to_owned(),
        None => stored_text.clone(),
    };
    // What the form showed when it was first rendered: carried on from
    // a submitted form, otherwise the stored value.
    let originals: Vec<String> = match shown {
        Shown::Submitted(s, _) if s.originals.contains_key(name) => s
            .originals(name)
            .unwrap_or_default()
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        _ => match field.kind {
            Kind::Secret => Vec::new(),
            Kind::Multi => std::iter::once(String::new())
                .chain(
                    current
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(schema::scalar_text),
                )
                .collect(),
            _ => vec![stored_text.clone()],
        },
    };
    let checked = match &submitted {
        Some(inputs) => inputs.contains(&"1"),
        None => schema::truthy(&current),
    };
    let selected: Vec<String> = match (&submitted, field.kind) {
        (Some(inputs), Kind::Multi) => inputs.iter().map(|s| (*s).to_owned()).collect(),
        (Some(_), _) => vec![text.clone()],
        (None, Kind::Multi) => current
            .as_array()
            .map(|a| a.iter().map(schema::scalar_text).collect())
            .unwrap_or_default(),
        (None, _) => vec![text.clone()],
    };
    let id = dom_id(name);
    let mut options: Vec<OptionView> = options
        .into_iter()
        .enumerate()
        .map(|(i, o)| {
            let value = o.choice.form_value();
            let is_selected = selected.contains(&value);
            OptionView {
                id: format!("{id}-{i}"),
                checked: is_selected,
                hidden: o.choice.supporter_only && !is_selected,
                label: o.label,
                help: o.choice.help(lang).map(str::to_owned),
                color: o.choice.color.clone(),
                value,
            }
        })
        .filter(|o| !o.hidden)
        .collect();
    // A submitted or stored choice outside the options stays selectable.
    if field.kind == Kind::Choice && !options.iter().any(|o| o.checked) {
        options.insert(
            0,
            OptionView {
                id: format!("{id}-x"),
                checked: true,
                hidden: false,
                label: t.settings_unknown_value.replace("{value}", &text),
                help: None,
                color: None,
                value: text.clone(),
            },
        );
    }
    let range = match (field.min, field.max) {
        (Some(min), Some(max)) if matches!(field.kind, Kind::Int | Kind::Float) => Some(
            t.settings_range
                .replace("{min}", &number_text(lang, min))
                .replace("{max}", &number_text(lang, max)),
        ),
        _ => None,
    };
    let empty_hint = match field.runtime_options {
        Some(_) if !options.is_empty() => None,
        Some(RuntimeOptions::Addons) => Some(t.settings_no_addons),
        None => None,
    };
    // Long option lists and text areas take the full width below the label.
    let wide = match field.widget {
        Widget::Checkboxes | Widget::Textarea => true,
        Widget::Tiles | Widget::Swatches => {
            options.len() > 4 || options.iter().any(|o| o.help.is_some())
        }
        _ => false,
    };
    FieldView {
        name: name.to_owned(),
        id,
        label: field.label(lang),
        help: field.help(lang),
        note,
        badge,
        widget: widget_name(field),
        checked,
        value: text,
        options,
        error,
        unit: field.unit.as_deref().unwrap_or(""),
        range,
        // A key may be as long as the server takes one (`parse_credential`).
        maxlen: field.maxlen.unwrap_or(if field.kind == Kind::Secret {
            schema::CREDENTIAL_MAX_CHARS
        } else {
            500
        }),
        // The key itself never reaches the page.
        secret_stored: field.kind == Kind::Secret && secret_stored,
        secret_unreadable: false,
        unreadable_hint: None,
        secret_hint_tail: None,
        secret_required: false,
        advanced: field.advanced,
        empty_hint,
        originals,
        wide,
        compact: false,
        hidden: false,
        show_if: None,
        disabled: false,
        needs: None,
    }
}

/// The new value the form asks for `field`, stored as `current`; `None`
/// when it is unchanged. An untouched value stays as stored, even one
/// outside the schema; `choices` (the options offered) are only read when
/// the input has to be parsed.
pub(super) fn submitted_change(
    field: &Field,
    inputs: &[&str],
    current: &Value,
    lang: Lang,
    choices: impl FnOnce() -> Vec<Choice>,
) -> Result<Option<Value>, InputError> {
    if !matches!(field.kind, Kind::Bool | Kind::Multi)
        && schema::same_text(
            field,
            inputs.last().copied().unwrap_or(""),
            &schema::form_text(field, current, lang),
        )
    {
        return Ok(None);
    }
    let value = schema::parse(field, &choices(), inputs)?;
    Ok((!schema::same(field, &value, current)).then_some(value))
}

/// After a conflict: the settings the user changed in the old form
/// (submitted value ≠ value shown then), as a form to show on the current
/// state. `field_of` resolves a form name to the setting shown under it;
/// read-only settings and access keys are left out.
pub(super) fn reapplied<'f>(
    submitted: &Submitted,
    field_of: impl Fn(&str) -> Option<&'f Field>,
) -> Submitted {
    let mut fresh = Submitted::default();
    for name in &submitted.fields {
        let Some(field) = field_of(name) else {
            continue;
        };
        if field.readonly || field.kind == Kind::Secret {
            continue;
        }
        let Some(originals) = submitted.originals(name) else {
            continue;
        };
        let inputs = submitted.inputs(name);
        if user_changed(field, &inputs, &originals) {
            fresh.fields.push(name.clone());
            fresh.values.insert(
                name.clone(),
                inputs.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
    }
    fresh
}

/// Whether the user changed `field` in a form that showed `originals`.
pub(super) fn user_changed(field: &Field, inputs: &[&str], originals: &[&str]) -> bool {
    match field.kind {
        Kind::Bool => inputs.contains(&"1") != originals.contains(&"1"),
        Kind::Multi => {
            let set = |v: &[&str]| {
                v.iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| (*s).to_owned())
                    .collect::<std::collections::HashSet<_>>()
            };
            set(inputs) != set(originals)
        }
        _ => !schema::same_text(
            field,
            inputs.last().copied().unwrap_or(""),
            originals.last().copied().unwrap_or(""),
        ),
    }
}

/// How often a save is sent when an app keeps saving the same snapshot in
/// between; then the page shows the conflict.
pub(super) const SAVE_ATTEMPTS: usize = 3;

/// Appended to the URL of the saved page when the save went onto a state an
/// app had changed meanwhile ([`saved_notice`]).
pub(super) const KEPT_QUERY: &str = "&beibehalten=1";

/// The note of a saved page; `kept`: an app's changes made meanwhile were
/// kept.
pub(super) fn saved_notice(t: &'static Texts, kept: bool) -> &'static str {
    if kept {
        t.settings_saved_kept
    } else {
        t.settings_saved
    }
}

/// A save onto a snapshot an app may change in between: when the form was
/// rendered from an older state ([`Self::stale`]) or the guarded push is
/// refused ([`Self::again`]), only the user's changes ([`reapplied`]) are
/// put onto the current state and sent again, up to [`SAVE_ATTEMPTS`]
/// pushes. Requires a form that tells the user's changes
/// ([`tells_changes`]).
#[derive(Debug, Default)]
pub(super) struct ConflictRetry {
    refused: usize,
    merged: bool,
}

impl ConflictRetry {
    /// The form was rendered from an older state: save only the user's
    /// changes, onto the current one.
    pub(super) fn stale(&mut self) {
        self.merged = true;
    }

    /// A push was refused: whether to read the state again and send the
    /// user's changes once more.
    pub(super) fn again(&mut self) -> bool {
        self.refused += 1;
        self.merged = true;
        self.refused < SAVE_ATTEMPTS
    }

    /// Whether the save goes onto a state an app changed (only the user's
    /// changes are sent).
    pub(super) fn merged(&self) -> bool {
        self.merged
    }
}

/// Whether `submitted` tells the user's changes: every setting it holds
/// that could be saved carries the value the form was rendered with
/// (`o:<name>`). `field_of` as in [`reapplied`].
pub(super) fn tells_changes<'f>(
    submitted: &Submitted,
    field_of: impl Fn(&str) -> Option<&'f Field>,
) -> bool {
    submitted.fields.iter().all(|name| match field_of(name) {
        Some(field) if !field.readonly && field.kind != Kind::Secret => {
            submitted.originals.contains_key(name)
        }
        _ => true,
    })
}

pub(super) fn dom_id(path: &str) -> String {
    format!("s-{}", path.replace(['.', '_'], "-"))
}

fn widget_name(field: &Field) -> &'static str {
    match field.widget {
        Widget::Toggle => "toggle",
        Widget::Tiles => "tiles",
        Widget::Swatches => "swatches",
        Widget::Select => "select",
        // Without script a range input cannot show its value: a number field.
        Widget::Slider | Widget::Number => "number",
        Widget::Text => "text",
        Widget::Textarea => "textarea",
        Widget::Color => "color",
        Widget::Secret => "secret",
        Widget::Checkboxes => "checkboxes",
    }
}

/// Names from the profile's lists for [`RuntimeOptions`].
#[derive(Default)]
struct Runtime {
    addons: Vec<String>,
}

/// An option with its shown label.
pub(super) struct ShownOption {
    pub(super) choice: Choice,
    pub(super) label: String,
}

/// The options of `field`: from the schema or the profile's lists, plus
/// stored list entries that are no longer offered (so they stay).
fn options_for(
    field: &Field,
    current: &Value,
    runtime: &Runtime,
    t: &Texts,
    lang: Lang,
) -> Vec<ShownOption> {
    let named = |name: &str, label: String| ShownOption {
        choice: Choice {
            value: json!(name),
            label_de: label.clone(),
            label_en: label.clone(),
            help_de: None,
            help_en: None,
            color: None,
            supporter_only: false,
        },
        label,
    };
    let mut out: Vec<ShownOption> = match field.runtime_options {
        Some(RuntimeOptions::Addons) => {
            let mut names: Vec<&String> = runtime.addons.iter().collect();
            names.sort();
            names.dedup();
            names.into_iter().map(|n| named(n, n.clone())).collect()
        }
        None => field
            .options
            .iter()
            .map(|c| ShownOption {
                choice: c.clone(),
                label: c.label(lang).to_owned(),
            })
            .collect(),
    };
    if field.kind == Kind::Multi {
        let stored: Vec<String> = current
            .as_array()
            .map(|a| a.iter().map(schema::scalar_text).collect())
            .unwrap_or_default();
        for name in stored {
            if !out.iter().any(|o| o.choice.form_value() == name) {
                let label = match field.runtime_options {
                    Some(_) => t.settings_unavailable.replace("{name}", &name),
                    None => t.settings_unknown_value.replace("{value}", &name),
                };
                out.push(named(&name, label));
            }
        }
    }
    out
}

pub(super) struct CategoryTab {
    pub(super) href: String,
    pub(super) label: &'static str,
    pub(super) active: bool,
}

struct SectionView {
    label: &'static str,
    help: Option<&'static str>,
    groups: Vec<GroupView>,
    /// The first `split` groups form the first column on wide screens.
    split: usize,
    /// Every setting in it is hidden.
    hidden: bool,
}

/// A group of settings, shown as a card.
pub(super) struct GroupView {
    pub(super) label: &'static str,
    pub(super) help: Option<&'static str>,
    pub(super) parts: Vec<PartView>,
    /// The provider's logo (inline SVG) shown instead of the label, which
    /// stays for screen readers (`services.json` pages).
    pub(super) logo: Option<&'static str>,
    /// A symbol (inline SVG) before the label (`services.json` pages).
    pub(super) icon: Option<&'static str>,
    /// URL of a logo file shown before the label (`services.json` pages).
    pub(super) image: Option<String>,
    /// Letters of a neutral badge before the label (`services.json` pages).
    pub(super) monogram: Option<&'static str>,
    /// A connection test at the end of the card.
    pub(super) test: Option<GroupTest>,
    /// Every setting in it is hidden.
    pub(super) hidden: bool,
}

/// A card's connection test: a button posting to `url` (htmx, no form
/// values), its answer shown in the element `result` (a DOM id).
pub(super) struct GroupTest {
    pub(super) url: &'static str,
    pub(super) result: &'static str,
    pub(super) hint: Option<&'static str>,
}

impl GroupView {
    pub(super) fn new(
        label: &'static str,
        help: Option<&'static str>,
        parts: Vec<PartView>,
    ) -> GroupView {
        GroupView {
            hidden: parts.iter().all(|p| p.hidden),
            label,
            help,
            parts,
            logo: None,
            icon: None,
            image: None,
            monogram: None,
            test: None,
        }
    }
}

/// Below this ratio of the shorter to the longer column the cards stay in
/// one column at full width: a long column next to a much shorter one
/// leaves a large empty area and looks lopsided.
const MIN_COLUMN_BALANCE: f32 = 0.7;

/// Rough heights in pixels, for a card in one of the two columns (about
/// 35rem wide, the control column 18rem): enough to balance the columns.
const CHARS_PER_HELP_LINE: usize = 40;

fn lines(text: Option<&str>) -> usize {
    text.map_or(0, |t| t.chars().count().div_ceil(CHARS_PER_HELP_LINE))
}

impl FieldView {
    /// Rough height of the setting as shown when the page is loaded.
    fn height(&self) -> usize {
        if self.hidden {
            return 0;
        }
        let label = 20 + 18 * (lines(self.help) + lines(self.note));
        if self.compact {
            // A tick tile, two side by side (counted per tile, halved).
            return (44 + 16 * lines(self.help)) / 2;
        }
        let control = match self.widget {
            "textarea" => 150,
            "secret" => 170,
            "tiles" | "swatches" | "checkboxes" => {
                let shown = self.options.iter().filter(|o| !o.hidden).count();
                let described = self.options.iter().any(|o| o.help.is_some());
                // Options with a description: two columns of taller tiles;
                // short ones wrap, about four in a row below the label,
                // two beside it.
                let (per_row, row) = match (described, self.wide) {
                    (true, _) => (2, 66),
                    (false, true) => (4, 46),
                    (false, false) => (2, 46),
                };
                shown.div_ceil(per_row) * row
            }
            _ => 36,
        };
        let body = if self.wide {
            label + 12 + control
        } else {
            label.max(control)
        };
        28 + body
    }
}

impl GroupView {
    /// Rough height of the card as shown when the page is loaded, with the
    /// gap below it. Hidden settings count nothing.
    fn height(&self) -> usize {
        if self.hidden {
            return 0;
        }
        let parts: usize = self
            .parts
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| {
                let fields: usize = p.fields.iter().map(FieldView::height).sum();
                let label = if p.label.is_some() { 36 } else { 0 };
                let tiles = if p.compact { 24 } else { 0 };
                label + fields + tiles
            })
            .sum();
        let test = if self.test.is_some() { 72 } else { 0 };
        24 + 36 + 18 * lines(self.help) + parts + test + 24
    }
}

/// Where the cards of a page or section are split into two columns on wide
/// screens: the first column takes the first cards, so the reading order
/// stays top to bottom, then the second column. Chosen by the smallest
/// difference of the estimated heights (ties: the earlier split). Fixed
/// when the page is rendered, so showing or hiding settings while editing
/// never moves a card to the other column.
///
/// One card, or a best split that is still lopsided (the shorter column
/// under [`MIN_COLUMN_BALANCE`] of the longer), gives `groups.len()`: all
/// cards in the first column, and the page shows one column at full width
/// (the empty second column takes no room, see `.settings-columns`).
pub(super) fn column_split(groups: &[GroupView]) -> usize {
    let heights: Vec<usize> = groups.iter().map(GroupView::height).collect();
    let total: usize = heights.iter().sum();
    let mut best: Option<(usize, usize)> = None;
    let mut left = 0;
    for (i, h) in heights.iter().enumerate() {
        left += h;
        let diff = left.abs_diff(total - left);
        if best.is_none_or(|(d, _)| diff < d) {
            best = Some((diff, i + 1));
        }
    }
    let Some((_, split)) = best else {
        return 0;
    };
    let left: usize = heights[..split].iter().sum();
    let right = total - left;
    let (shorter, longer) = (left.min(right), left.max(right));
    if shorter == 0 || (shorter as f32) < MIN_COLUMN_BALANCE * longer as f32 {
        return groups.len();
    }
    split
}

/// A subsection of a group: rows, or tick tiles side by side (`compact`).
pub(super) struct PartView {
    pub(super) label: Option<&'static str>,
    pub(super) compact: bool,
    pub(super) fields: Vec<FieldView>,
    /// Every setting in it is hidden.
    pub(super) hidden: bool,
    /// Switches in two columns when wide enough (Root's integrations).
    pub(super) grid: bool,
}

impl PartView {
    pub(super) fn new(
        label: Option<&'static str>,
        compact: bool,
        fields: Vec<FieldView>,
    ) -> PartView {
        PartView {
            hidden: fields.iter().all(|f| f.hidden),
            label,
            compact,
            fields,
            grid: false,
        }
    }
}

pub(super) struct OptionView {
    pub(super) id: String,
    pub(super) value: String,
    pub(super) label: String,
    pub(super) help: Option<String>,
    pub(super) color: Option<String>,
    pub(super) checked: bool,
    pub(super) hidden: bool,
}

pub(super) struct FieldView {
    pub(super) name: String,
    pub(super) id: String,
    pub(super) label: &'static str,
    pub(super) help: Option<&'static str>,
    pub(super) note: Option<&'static str>,
    pub(super) badge: Option<&'static str>,
    pub(super) widget: &'static str,
    pub(super) checked: bool,
    pub(super) value: String,
    pub(super) options: Vec<OptionView>,
    pub(super) error: Option<String>,
    pub(super) unit: &'static str,
    pub(super) range: Option<String>,
    pub(super) maxlen: usize,
    pub(super) secret_stored: bool,
    /// A stored access key that does not open any more (sealed with another
    /// secret; Root's integrations page).
    pub(super) secret_unreadable: bool,
    /// The hint shown for an unreadable key instead of the general one.
    pub(super) unreadable_hint: Option<&'static str>,
    /// The last four characters of a stored, readable key (see
    /// [`key_tail`]); never more of it reaches the page.
    pub(super) secret_hint_tail: Option<String>,
    /// The key cannot be removed on its own, only replaced (Root's
    /// requests page: a service needs its key); no "Entfernen".
    pub(super) secret_required: bool,
    pub(super) advanced: bool,
    pub(super) empty_hint: Option<&'static str>,
    /// The value(s) shown when the form was first rendered (`o:<name>`).
    pub(super) originals: Vec<String>,
    /// The control sits below the label (long option lists, text areas).
    pub(super) wide: bool,
    /// A tick tile instead of a row (on/off settings).
    pub(super) compact: bool,
    /// Its conditions do not hold now.
    pub(super) hidden: bool,
    /// The conditions for `settings-form.js` (see [`visibility`]).
    pub(super) show_if: Option<String>,
    /// A switch that cannot be changed now (rendered `disabled`).
    pub(super) disabled: bool,
    /// The field name (`f:<name>`) of the switch this one depends on:
    /// `settings-form.js` disables it and unticks it while that is off.
    pub(super) needs: Option<String>,
}

impl FieldView {
    /// A row with nothing set yet, for pages that build their rows
    /// themselves (Root's integrations and requests).
    pub(super) fn blank(name: &str, label: &'static str, widget: &'static str) -> FieldView {
        FieldView {
            name: name.to_owned(),
            id: dom_id(name),
            label,
            help: None,
            note: None,
            badge: None,
            widget,
            checked: false,
            value: String::new(),
            options: Vec::new(),
            error: None,
            unit: "",
            range: None,
            maxlen: 500,
            secret_stored: false,
            secret_unreadable: false,
            unreadable_hint: None,
            secret_hint_tail: None,
            secret_required: false,
            advanced: false,
            empty_hint: None,
            originals: Vec::new(),
            wide: false,
            compact: false,
            hidden: false,
            show_if: None,
            disabled: false,
            needs: None,
        }
    }

    /// Sets `hidden` and `show_if` from the conditions. A setting with a
    /// message is always shown (and not hidden by the script): its refused
    /// input blocks saving and must stay in sight to be corrected.
    pub(super) fn set_visibility(&mut self, alternatives: Vec<Vec<Cond>>) {
        if self.error.is_some() {
            self.hidden = false;
            self.show_if = None;
            return;
        }
        let (shown, rule) = visibility(&alternatives);
        self.hidden = !shown;
        self.show_if = rule;
    }
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    title: &'a str,
    subtitle: String,
    updated: String,
    categories: Vec<CategoryTab>,
    base: &'static str,
    profil: i16,
    search_label: &'static str,
    query: String,
    /// The category the page was opened on; kept by the search form, so
    /// clearing the search goes back to it.
    kategorie: &'a str,
    search_summary: Option<String>,
    sections: Vec<SectionView>,
    static_prefix: &'static str,
    asset_version: &'static str,
    action: String,
    reload: String,
    /// The form shows submitted values (refused save).
    edited: bool,
    /// A conflict: offer to apply the changes onto the new state.
    conflict: bool,
    stand: &'a str,
    notice: Option<&'a str>,
    error: Option<&'a str>,
    /// Snapshot values outside this editor (see [`settings_diag`]); the
    /// section is left out when empty.
    diagnostics: Vec<DiagEntry>,
    diagnostics_summary: String,
    /// All values outside the editor, also those not listed.
    diagnostics_total: usize,
    /// „… und N weitere“ beyond [`settings_diag::MAX_ROWS`].
    diagnostics_more: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(name: &str, op: CondOp, value: Option<&str>, shown: Value) -> Cond {
        Cond::Live {
            name: name.to_owned(),
            op,
            value: value.map(str::to_owned),
            shown,
        }
    }

    #[test]
    fn key_tail_shows_four_characters_of_long_keys_only() {
        assert_eq!(key_tail(" tmdb-geheim-7633 ").as_deref(), Some("7633"));
        assert_eq!(key_tail("12345678").as_deref(), Some("5678"));
        assert_eq!(key_tail("1234567"), None);
        assert_eq!(key_tail("  1234567  "), None);
        assert_eq!(key_tail(""), None);
        // Characters, not bytes.
        assert_eq!(key_tail("schlüssel-äöüß").as_deref(), Some("äöüß"));
    }

    #[test]
    fn visibility_of_conditions() {
        // No conditions: shown, nothing to follow.
        assert_eq!(visibility(&[vec![]]), (true, None));
        // Fixed only.
        assert_eq!(visibility(&[vec![Cond::Fixed(false)]]), (false, None));
        assert_eq!(visibility(&[vec![Cond::Fixed(true)]]), (true, None));
        // A field of the form: its current value decides, the rule follows.
        let (shown, rule) = visibility(&[vec![live("a", CondOp::Truthy, None, json!(false))]]);
        assert!(!shown);
        assert_eq!(
            rule.as_deref(),
            Some(r#"[[{"name":"a","op":"truthy","value":null}]]"#)
        );
        let (shown, rule) = visibility(&[vec![
            Cond::Fixed(true),
            live("m", CondOp::Eq, Some("X"), json!("X")),
        ]]);
        assert!(shown);
        assert_eq!(
            rule.as_deref(),
            Some(r#"[[{"name":"m","op":"eq","value":"X"}]]"#)
        );
        // An alternative that can never hold is left out of the rule.
        let (shown, rule) = visibility(&[
            vec![
                Cond::Fixed(false),
                live("a", CondOp::Truthy, None, json!(true)),
            ],
            vec![live("b", CondOp::Ne, Some("Y"), json!("Y"))],
        ]);
        assert!(!shown);
        assert_eq!(
            rule.as_deref(),
            Some(r#"[[{"name":"b","op":"ne","value":"Y"}]]"#)
        );
        // One alternative that always holds: always shown.
        assert_eq!(
            visibility(&[
                vec![live("a", CondOp::Truthy, None, json!(false))],
                vec![Cond::Fixed(true)],
            ]),
            (true, None)
        );
        // The same alternative twice (both devices) is listed once.
        let same = || vec![live("a", CondOp::Truthy, None, json!(true))];
        let (shown, rule) = visibility(&[same(), same()]);
        assert!(shown);
        assert_eq!(
            rule.as_deref(),
            Some(r#"[[{"name":"a","op":"truthy","value":null}]]"#)
        );
    }

    fn field(wide: bool, hidden: bool) -> FieldView {
        FieldView {
            name: String::new(),
            id: String::new(),
            label: "",
            help: None,
            note: None,
            badge: None,
            widget: "toggle",
            checked: false,
            value: String::new(),
            options: Vec::new(),
            error: None,
            unit: "",
            range: None,
            maxlen: 0,
            secret_stored: false,
            secret_unreadable: false,
            unreadable_hint: None,
            secret_hint_tail: None,
            secret_required: false,
            advanced: false,
            empty_hint: None,
            originals: Vec::new(),
            wide,
            compact: false,
            hidden,
            show_if: None,
            disabled: false,
            needs: None,
        }
    }

    /// A card with `rows` shown rows (and `hidden` hidden ones).
    fn group(rows: usize, hidden: usize) -> GroupView {
        let fields = (0..rows)
            .map(|_| field(false, false))
            .chain((0..hidden).map(|_| field(false, true)))
            .collect();
        GroupView::new("", None, vec![PartView::new(None, false, fields)])
    }

    #[test]
    fn cards_are_split_into_two_balanced_columns_in_order() {
        assert_eq!(column_split(&[]), 0);
        // Two equal cards: one each.
        assert_eq!(column_split(&[group(4, 0), group(4, 0)]), 1);
        // 2+2 | 4 is the smallest difference; order stays.
        assert_eq!(column_split(&[group(2, 0), group(2, 0), group(4, 0)]), 2);
        assert_eq!(column_split(&[group(4, 0), group(2, 0), group(2, 0)]), 1);
        // A tall first card stands alone, the rest go right.
        assert_eq!(
            column_split(&[group(9, 0), group(3, 0), group(3, 0), group(3, 0)]),
            1
        );
        // Settings hidden when the page is loaded count nothing.
        assert_eq!(column_split(&[group(0, 8), group(4, 0), group(4, 0)]), 2);
        assert_eq!(column_split(&[group(2, 8), group(2, 0), group(4, 0)]), 2);
        // A text area weighs more than a plain row.
        let wide = GroupView::new(
            "",
            None,
            vec![PartView::new(None, false, vec![field(true, false)])],
        );
        assert!(wide.height() > group(1, 0).height());
    }

    #[test]
    fn lopsided_or_single_cards_stay_in_one_column() {
        // One card: all in the first column, shown at full width.
        assert_eq!(column_split(&[group(5, 0)]), 1);
        // The best split is still far from even: one column.
        assert_eq!(column_split(&[group(10, 0), group(2, 0)]), 2);
        assert_eq!(column_split(&[group(1, 0), group(12, 0), group(1, 0)]), 3);
        // Only one card shown (the other's settings are hidden).
        assert_eq!(column_split(&[group(4, 0), group(0, 6)]), 2);
        // Just within the bound: two columns.
        assert_eq!(column_split(&[group(4, 0), group(3, 0)]), 1);
    }
}
