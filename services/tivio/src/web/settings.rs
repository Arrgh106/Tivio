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
//! Everything works without JavaScript: option tiles are radio buttons,
//! switches are checkboxes, one form per page.

use std::collections::HashMap;

use askama::Template;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::layout::{self, Nav};
use super::sync::{self, SyncPage, SyncRequest, UserApi};
use super::sync_list;
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::nuvio::NuvioError;
use crate::settings_schema::{
    self as schema, Choice, Field, InputError, Kind, Platform, RuntimeOptions, Schema, Widget,
};
use crate::time;

const TV_BASE: &str = "/manage/tv-einstellungen";
const MOBILE_BASE: &str = "/manage/mobil-einstellungen";
/// Longest search accepted (characters).
const QUERY_MAX_CHARS: usize = 100;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            TV_BASE,
            get(|req, Query(view)| show(req, Platform::Tv, view))
                .post(|req, Query(view), Form(form)| save(req, Platform::Tv, view, form)),
        )
        .route(
            MOBILE_BASE,
            get(|req, Query(view)| show(req, Platform::Mobile, view))
                .post(|req, Query(view), Form(form)| save(req, Platform::Mobile, view, form)),
        )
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
/// their values (`f:<path>`, repeated for lists).
#[derive(Default)]
struct Submitted {
    stand: String,
    fields: Vec<String>,
    values: HashMap<String, Vec<String>>,
}

impl Submitted {
    fn read(form: Vec<(String, String)>) -> Submitted {
        let mut out = Submitted::default();
        for (name, value) in form {
            if name == "stand" {
                out.stand = value;
            } else if name == "feld" {
                if !out.fields.contains(&value) {
                    out.fields.push(value);
                }
            } else if let Some(path) = name.strip_prefix("f:") {
                out.values.entry(path.to_owned()).or_default().push(value);
            }
        }
        out
    }

    fn has(&self, path: &str) -> bool {
        self.fields.iter().any(|f| f == path)
    }

    fn inputs(&self, path: &str) -> Vec<&str> {
        self.values
            .get(path)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

async fn show(req: SyncRequest, platform: Platform, view: View) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api, platform).await {
        Ok(ctx) => {
            let notice = view.gespeichert.is_some().then_some(ctx.t().settings_saved);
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
enum Shown {
    /// The stored ones.
    Stored,
    /// The submitted ones (refused save), with messages per setting.
    Submitted(Submitted, HashMap<String, String>),
}

/// The page frame and the snapshot as read right now.
struct Ctx<'a> {
    page: SyncPage<'a>,
    state: &'a AppState,
    platform: Platform,
    schema: &'static Schema,
    blob: Value,
    /// `updated_at` as Kong sent it (empty without a stored snapshot).
    stand: String,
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
        let pulled: Value = api
            .rpc(
                "sync_pull_profile_settings_blob",
                json!({"p_platform": platform.rpc_name(), "p_profile_id": page.profil}),
            )
            .await
            .map_err(|e| Box::new(page.load_failure(e)))?;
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
        Ok(Ctx {
            page,
            state: &req.state,
            platform,
            schema: platform.schema(),
            blob,
            stand,
        })
    }

    fn t(&self) -> &'static Texts {
        self.page.t()
    }

    fn lang(&self) -> Lang {
        self.page.lang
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
            .filter(|id| self.schema.category(id).is_some())
        {
            url.push_str("&kategorie=");
            url.push_str(id);
        }
        if saved {
            url.push_str("&gespeichert=1");
        }
        url
    }

    async fn save(self, view: &View, submitted: Submitted) -> Response {
        let t = self.t();
        if submitted.stand.trim() != self.stand {
            let shown = Shown::Submitted(submitted, HashMap::new());
            return self
                .render(
                    view,
                    StatusCode::CONFLICT,
                    &shown,
                    None,
                    Some(t.settings_conflict),
                )
                .await;
        }
        let needs_runtime = submitted.fields.iter().any(|p| {
            self.schema
                .field(p)
                .is_some_and(|f| f.runtime_options.is_some())
        });
        let runtime = if needs_runtime {
            self.runtime_names().await
        } else {
            Runtime::default()
        };
        let mut changes: Vec<(&Field, Value)> = Vec::new();
        let mut errors = HashMap::new();
        for path in &submitted.fields {
            let Some(field) = self.schema.field(path) else {
                continue;
            };
            if field.readonly || field.kind == Kind::Secret {
                continue;
            }
            let current = schema::current(self.schema, field, &self.blob);
            let inputs = submitted.inputs(path);
            // An untouched value stays as stored, even one outside the schema.
            if !matches!(field.kind, Kind::Bool | Kind::Multi)
                && inputs.last().copied() == Some(schema::form_text(field, &current).as_str())
            {
                continue;
            }
            let options = options_for(field, &current, &runtime, t, self.lang());
            let choices: Vec<Choice> = options.into_iter().map(|o| o.choice).collect();
            match schema::parse(field, &choices, &inputs) {
                Ok(value) if !schema::same(field, &value, &current) => {
                    changes.push((field, value));
                }
                Ok(_) => {}
                Err(e) => {
                    errors.insert(path.clone(), self.message(&e));
                }
            }
        }
        if !errors.is_empty() {
            let shown = Shown::Submitted(submitted, errors);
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
        if changes.is_empty() {
            return Redirect::to(&self.view_url(view, false)).into_response();
        }
        let mut blob = self.blob.clone();
        schema::apply(self.schema, &mut blob, &changes);
        let expected = if self.stand.is_empty() {
            Value::Null
        } else {
            json!(self.stand)
        };
        let args = json!({
            "p_profile_id": self.page.profil,
            "p_settings_json": blob,
            "p_platform": self.platform.rpc_name(),
            "p_expected_updated_at": expected,
        });
        match self
            .page
            .api
            .rpc::<Value>("sync_push_profile_settings_blob_guarded", args)
            .await
        {
            Ok(_) => Redirect::to(&self.view_url(view, true)).into_response(),
            Err(NuvioError::Unauthorized) if self.page.api.session_ended() => {
                sync::session_rejected()
            }
            Err(NuvioError::Rejected(409)) => {
                let shown = Shown::Submitted(submitted, HashMap::new());
                self.render(
                    view,
                    StatusCode::CONFLICT,
                    &shown,
                    None,
                    Some(t.settings_conflict),
                )
                .await
            }
            Err(e) => {
                let (status, message) = sync::failure_parts(t, e);
                let shown = Shown::Submitted(submitted, HashMap::new());
                self.render(view, status, &shown, None, Some(message)).await
            }
        }
    }

    /// The message for a refused input.
    fn message(&self, error: &InputError) -> String {
        let t = self.t();
        let num = |v: f64| number_text(self.lang(), v);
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

    /// Names of the profile's enabled add-ons and plugins; empty when they
    /// cannot be read (the form then offers only the stored names).
    async fn runtime_names(&self) -> Runtime {
        let profile = self.page.profile();
        let account = self.page.account;
        let api = self.page.api;
        let (addons, plugins) = tokio::join!(
            sync_list::enabled_names(api, account, profile, false),
            sync_list::enabled_names(api, account, profile, true),
        );
        let ok = |r: Result<Vec<String>, NuvioError>, what: &str| {
            r.unwrap_or_else(|e| {
                tracing::warn!(error = %e, list = what, "Liste für die Einstellungen nicht lesbar");
                Vec::new()
            })
        };
        Runtime {
            addons: ok(addons, "addons"),
            plugins: ok(plugins, "plugins"),
        }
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
            Some(field) => schema::current(self.schema, field, &self.blob),
            None => schema::stored(self.schema, &condition.path, &self.blob)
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
        let active = view
            .kategorie
            .as_deref()
            .and_then(|id| self.schema.category(id))
            .unwrap_or(&self.schema.categories[0]);
        let visible = |field: &Field| {
            schema::visible(field, &|c| self.condition_value(shown, c))
                && lowered.as_deref().is_none_or(|q| field.matches(lang, q))
        };
        let categories: Vec<&schema::Category> = match &lowered {
            Some(_) => self.schema.categories.iter().collect(),
            None => vec![active],
        };
        let needs_runtime = categories
            .iter()
            .flat_map(|c| c.groups.iter())
            .flat_map(|g| g.fields.iter())
            .any(|f| f.runtime_options.is_some() && visible(f));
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
                    .filter(|f| visible(f))
                    .map(|f| self.field_view(f, shown, &runtime))
                    .collect();
                if fields.is_empty() {
                    continue;
                }
                hits += fields.len();
                groups.push(GroupView {
                    label: group.label(lang),
                    help: group.help(lang),
                    fields,
                });
            }
            if !groups.is_empty() {
                sections.push(SectionView {
                    label: category.label(lang),
                    help: category.help(lang),
                    groups,
                });
            }
        }
        let base = base(self.platform);
        let profil = self.page.profil;
        let categories_nav = self
            .schema
            .categories
            .iter()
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
        let updated = match time::parse_timestamp(&self.stand) {
            Some(ms) => time::format_minutes(&self.state.config.timezone, lang, ms),
            None => t.overview_never.to_owned(),
        };
        let action_view = View {
            kategorie: Some(active.id.clone()),
            q: query.clone(),
            gespeichert: None,
        };
        let body = layout::render(&SettingsTemplate {
            t,
            csrf: &self.page.account.csrf,
            title: self.page.title,
            subtitle,
            updated,
            tabs: self.page.tabs(base),
            categories: categories_nav,
            base,
            profil,
            search_label: match self.platform {
                Platform::Tv => t.settings_search_tv,
                Platform::Mobile => t.settings_search_mobile,
            },
            query: query.clone().unwrap_or_default(),
            search_summary,
            sections,
            action: self.view_url(&action_view, false),
            reload: self.view_url(&action_view, false),
            edited: matches!(shown, Shown::Submitted(..)),
            // Submitted values keep the state they were edited on: saving them
            // again after a conflict must conflict again, not overwrite.
            stand: match shown {
                Shown::Submitted(submitted, _) => submitted.stand.trim(),
                Shown::Stored => &self.stand,
            },
            notice,
            error,
        });
        self.page.frame(status, body)
    }

    fn field_view(&self, field: &'static Field, shown: &Shown, runtime: &Runtime) -> FieldView {
        let t = self.t();
        let lang = self.lang();
        let current = schema::current(self.schema, field, &self.blob);
        let (submitted, error) = match shown {
            Shown::Submitted(s, errors) if s.has(&field.path) => (
                Some(s.inputs(&field.path)),
                errors.get(&field.path).cloned(),
            ),
            _ => (None, None),
        };
        let text = match &submitted {
            Some(inputs) => inputs.last().copied().unwrap_or("").to_owned(),
            None => schema::form_text(field, &current),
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
        let mut options: Vec<OptionView> = options_for(field, &current, runtime, t, lang)
            .into_iter()
            .enumerate()
            .map(|(i, o)| {
                let value = o.choice.form_value();
                let is_selected = selected.contains(&value);
                OptionView {
                    id: format!("{}-{i}", dom_id(&field.path)),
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
                    id: format!("{}-x", dom_id(&field.path)),
                    checked: true,
                    hidden: false,
                    label: t.settings_unknown_value.replace("{value}", &text),
                    help: None,
                    color: None,
                    value: text.clone(),
                },
            );
        }
        let secret_stored = field.kind == Kind::Secret
            && schema::stored(self.schema, &field.path, &self.blob)
                .is_some_and(|v| !schema::scalar_text(&v).trim().is_empty());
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
            Some(RuntimeOptions::Plugins) => Some(t.settings_no_plugins),
            None => None,
        };
        FieldView {
            path: &field.path,
            id: dom_id(&field.path),
            label: field.label(lang),
            help: field.help(lang),
            note: field.note(lang),
            widget: widget_name(field),
            checked,
            value: text,
            options,
            error,
            unit: field.unit.as_deref().unwrap_or(""),
            range,
            maxlen: field.maxlen.unwrap_or(500),
            secret_stored,
            advanced: field.advanced,
            empty_hint,
        }
    }
}

/// A number as shown to people (German decimal comma) or in HTML
/// attributes (`Lang::En`).
fn number_text(lang: Lang, v: f64) -> String {
    let text = if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        let s = format!("{v}");
        s.trim_end_matches('0').to_owned()
    };
    match lang {
        Lang::De => text.replace('.', ","),
        Lang::En => text,
    }
}

fn dom_id(path: &str) -> String {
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
    plugins: Vec<String>,
}

/// An option with its shown label.
struct ShownOption {
    choice: Choice,
    label: String,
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
        Some(which) => {
            let names = match which {
                RuntimeOptions::Addons => &runtime.addons,
                RuntimeOptions::Plugins => &runtime.plugins,
            };
            let mut names: Vec<&String> = names.iter().collect();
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

struct CategoryTab {
    href: String,
    label: &'static str,
    active: bool,
}

struct SectionView {
    label: &'static str,
    help: Option<&'static str>,
    groups: Vec<GroupView>,
}

struct GroupView {
    label: &'static str,
    help: Option<&'static str>,
    fields: Vec<FieldView>,
}

struct OptionView {
    id: String,
    value: String,
    label: String,
    help: Option<String>,
    color: Option<String>,
    checked: bool,
    hidden: bool,
}

struct FieldView {
    path: &'static str,
    id: String,
    label: &'static str,
    help: Option<&'static str>,
    note: Option<&'static str>,
    widget: &'static str,
    checked: bool,
    value: String,
    options: Vec<OptionView>,
    error: Option<String>,
    unit: &'static str,
    range: Option<String>,
    maxlen: usize,
    secret_stored: bool,
    advanced: bool,
    empty_hint: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    title: &'a str,
    subtitle: String,
    updated: String,
    /// The profile selector (`sync_profiles.html`).
    tabs: Vec<sync::ProfileTab>,
    categories: Vec<CategoryTab>,
    base: &'static str,
    profil: i16,
    search_label: &'static str,
    query: String,
    search_summary: Option<String>,
    sections: Vec<SectionView>,
    action: String,
    reload: String,
    /// The form shows submitted values (refused save).
    edited: bool,
    stand: &'a str,
    notice: Option<&'a str>,
    error: Option<&'a str>,
}
