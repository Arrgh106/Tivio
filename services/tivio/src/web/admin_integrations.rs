//! Root's page "Integrationen" under `/manage/verwaltung/integrationen`: the
//! standards of the integrations (TMDB, MDBList, Anime Skip, IntroDB) that
//! Tivio hands out to every profile of every account
//! ([`crate::integrations`]), the profiles keeping own values and putting
//! them back on the standards.
//!
//! The page has three tabs (`integrations.js`; without script they are
//! anchors and all three parts are shown one below the other): "Zugänge"
//! (every access key in one card, a row per provider, TVDB last),
//! "Standards für Apps" (a folding card per integration, closed with a
//! summary) and "Abweichungen" (the differing profiles, with a badge). One
//! form holds the first two: saving saves both.
//! The cards share the Tracking page's card and condition code
//! ([`super::service_cards::group_card`],
//! [`super::service_cards::item_conditions`]; subheadings, "nur TV"/"nur
//! Handy", sub-settings shown live by `settings-form.js`).
//! Every value has the state "nicht festgelegt (App entscheidet)" besides
//! its values (`-`): an on/off setting is three radio buttons "App" / "An"
//! / "Aus" (`-` / `true` / empty, so the live conditions read it as the
//! switch), any other setting a choice list headed by "App entscheidet".
//! A setting that is not set satisfies every condition on it: the app
//! decides, so its sub-settings stay in reach.
//!
//! Access keys are write-only: "hinterlegt",
//! "nicht lesbar" (sealed with another secret: not handed out, to be
//! entered again or removed) or not set; never shown, logged or audited.
//!
//! Saving checks every value against its setting before anything is
//! stored, stores values and keys ([`store`]), writes the audit entry
//! (values, and per key only `set` / `removed`) and runs a round
//! ([`reconcile::run_once`]); the page then says what it handed out.
//! Resetting (one profile or all, each behind a confirmation dialog) runs
//! [`reconcile::reset`]. Root only ([`Admin`]): `404` for user sessions.
//!
//! The row TVDB is not from `services.json`: its API key and PIN are
//! Tivio's own ([`tivio_keys`], never handed out), saved in the same
//! transaction, write-only like the other keys. Its connection test
//! ([`TVDB_TEST_PATH`], htmx) checks the saved access; TMDB and MDBList
//! have one too ([`KeyTest`]), for the saved standard key.
//!
//! Saving and resetting go through the bar of unsaved changes
//! (`settings-form.js`), the page head has no buttons; without script the
//! bar never shows, so the form keeps a save button of its own then
//! (`<noscript>`).

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::admin::{Admin, internal};
use super::layout::{self, Nav};
use super::service_cards::{group_card, item_conditions, key_definition};
use super::settings::{
    Cond, FieldView, GroupTest, KeyChange, OptionView, PartView, Shown, Submitted, dom_id,
    key_change, key_tail, message,
};
use super::sources::see_other;
use super::{Root, STATIC_PREFIX, asset_version};
use crate::AppState;
use crate::db::{self, MAX_PROFILES, UserId};
use crate::i18n::{Lang, Texts};
use crate::integrations::decide::Standards;
use crate::integrations::reconcile::{self, Deviation, Report};
use crate::integrations::store;
use crate::key_check::CheckError;
use crate::settings_schema::services::{self, Item, Section, ServiceGroup, ServiceSetting};
use crate::settings_schema::{self as schema, CondOp, InputError, Kind, Platform};
use crate::tivio_keys::{self, KeyState, TVDB_APIKEY, TVDB_PIN};
use crate::tvdb::{Credentials, TvdbError};

pub const INTEGRATIONS_PATH: &str = "/manage/verwaltung/integrationen";
const RESET_PATH: &str = "/manage/verwaltung/integrationen/zuruecksetzen";
const TVDB_TEST_PATH: &str = "/manage/verwaltung/integrationen/tvdb/test";
const TMDB_TEST_PATH: &str = "/manage/verwaltung/integrationen/tmdb/test";
const MDBLIST_TEST_PATH: &str = "/manage/verwaltung/integrationen/mdblist/test";

/// TheTVDB's logo, inline: the lettering in the text colour (NOTICE).
const TVDB_LOGO: &str = include_str!("../../assets/logos/tvdb.svg");

/// TVDB's keys, as named in the store and the form.
const TVDB_KEYS: [&str; 2] = [TVDB_APIKEY, TVDB_PIN];

/// The form value of "nicht festgelegt".
const UNSET: &str = "-";
/// The form values of an on/off setting: `on`, and off (empty, so a live
/// "truthy" condition reads it as a switch that is off).
const ON: &str = "true";
const OFF: &str = "";

/// Audit target of a save and of resetting all profiles.
const AUDIT_TARGET: &str = "integrations";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(INTEGRATIONS_PATH, get(page).post(save))
        .route(RESET_PATH, post(reset))
        .route(TVDB_TEST_PATH, post(tvdb_test))
        .route(TMDB_TEST_PATH, post(tmdb_test))
        .route(MDBLIST_TEST_PATH, post(mdblist_test))
}

/// The groups of the integrations section.
fn groups() -> &'static [ServiceGroup] {
    services::sections()
        .iter()
        .find(|(s, _)| *s == Section::Integrations)
        .map(|(_, groups)| groups.as_slice())
        .expect("services.json has the integrations section")
}

fn items() -> impl Iterator<Item = &'static Item> {
    groups().iter().flat_map(|g| g.items.iter())
}

// ---------------------------------------------------------------------------
// Values in the form
// ---------------------------------------------------------------------------

/// The form value of a standard (`None`: not set).
fn form_text(s: &ServiceSetting, standard: Option<&Value>) -> String {
    match standard {
        None => UNSET.to_owned(),
        Some(v) if s.shown_field().kind == Kind::Bool => {
            if schema::truthy(v) { ON } else { OFF }.to_owned()
        }
        Some(v) => schema::scalar_text(v),
    }
}

/// The standard a form value asks for (`None`: not set), checked against
/// the setting: an on/off setting takes only its two values, anything else
/// what [`schema::parse`] accepts (a choice must be offered).
fn parse_standard(s: &ServiceSetting, input: &str) -> Result<Option<Value>, InputError> {
    if input == UNSET {
        return Ok(None);
    }
    let field = s.shown_field();
    match field.kind {
        Kind::Bool => match input {
            ON => Ok(Some(json!(true))),
            OFF => Ok(Some(json!(false))),
            _ => Err(InputError::Choice),
        },
        _ => schema::parse(field, &s.choices(), &[input]).map(Some),
    }
}

/// The value the form shows for `s`: the submitted one when the form had
/// it, else the standard.
fn shown_text(s: &ServiceSetting, standards: &Standards, shown: &Shown) -> String {
    match shown {
        Shown::Submitted(submitted, _) if submitted.has(s.id) => submitted
            .inputs(s.id)
            .last()
            .copied()
            .unwrap_or("")
            .to_owned(),
        _ => form_text(s, standards.values.get(s.id)),
    }
}

/// The conditions of `item` on the form values `texts`; a setting that is
/// not set satisfies each of them (an extra alternative per condition).
fn conditions(item: &Item, texts: &HashMap<&str, String>) -> Vec<Vec<Cond>> {
    let on = |s: &'static ServiceSetting, op: CondOp, value: Option<String>| Cond::Live {
        name: s.id.to_owned(),
        op,
        value,
        shown: json!(texts.get(s.id).cloned().unwrap_or_default()),
    };
    // No device state here: the app decides, the setting stays in reach.
    let elsewhere = |_: Platform, _: &schema::Condition| Cond::Fixed(true);
    item_conditions(item, on, elsewhere)
        .into_iter()
        .flat_map(or_unset)
        .collect()
}

/// `alternative` with each live condition `c` replaced by "c or not set".
fn or_unset(alternative: Vec<Cond>) -> Vec<Vec<Cond>> {
    alternative.into_iter().fold(vec![Vec::new()], |out, c| {
        let unset = match &c {
            Cond::Live { name, shown, .. } => Some(Cond::Live {
                name: name.clone(),
                op: CondOp::Eq,
                value: Some(UNSET.to_owned()),
                shown: shown.clone(),
            }),
            Cond::Fixed(_) => None,
        };
        out.into_iter()
            .flat_map(|before| {
                let mut with = before.clone();
                with.push(c.clone());
                let mut both = vec![with];
                if let Some(unset) = &unset {
                    let mut alt = before;
                    alt.push(unset.clone());
                    both.push(alt);
                }
                both
            })
            .collect()
    })
}

/// "nur TV" / "nur Handy".
fn device_badge(t: &'static Texts, s: &ServiceSetting) -> Option<&'static str> {
    match (s.tv, s.mobile) {
        (Some(_), None) => Some(t.services_tv_only),
        (None, Some(_)) => Some(t.services_phone_only),
        _ => None,
    }
}

fn blank_row(name: &str, label: &'static str, widget: &'static str) -> FieldView {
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
        advanced: false,
        empty_hint: None,
        originals: Vec::new(),
        wide: false,
        compact: false,
        hidden: false,
        show_if: None,
    }
}

/// A setting: an on/off setting as three radio buttons "App" (not set),
/// "An", "Aus"; any other as a choice list headed by "App entscheidet". The
/// form values are the same either way ([`UNSET`], [`ON`], [`OFF`], the
/// choices). A stored or submitted value outside them makes it a choice
/// list that keeps the value selectable.
fn setting_row(
    s: &'static ServiceSetting,
    text: &str,
    error: Option<String>,
    t: &'static Texts,
    lang: Lang,
) -> FieldView {
    let field = s.shown_field();
    let switch = field.kind == Kind::Bool && [UNSET, ON, OFF].contains(&text);
    let unset = if switch {
        t.integrations_choice_app
    } else if field.kind == Kind::Bool {
        t.integrations_unset
    } else {
        t.integrations_unset_select
    };
    let mut values: Vec<(String, String, bool)> = vec![(UNSET.into(), unset.into(), false)];
    if field.kind == Kind::Bool {
        values.push((ON.into(), t.settings_switch_on.into(), false));
        values.push((OFF.into(), t.settings_switch_off.into(), false));
    } else {
        for choice in s.choices() {
            let value = choice.form_value();
            values.push((
                value.clone(),
                choice.label(lang).to_owned(),
                choice.supporter_only && value != text,
            ));
        }
    }
    let mut options: Vec<OptionView> = values
        .into_iter()
        .filter(|(_, _, hidden)| !hidden)
        .enumerate()
        .map(|(i, (value, label, _))| OptionView {
            id: format!("{}-{i}", dom_id(s.id)),
            checked: value == text,
            hidden: false,
            label,
            // "App" says what it means (tooltip, screen readers).
            help: (switch && value == UNSET).then(|| t.integrations_unset.to_owned()),
            color: None,
            value,
        })
        .collect();
    // A stored or submitted value outside the list stays selectable.
    if !options.iter().any(|o| o.checked) {
        options.insert(
            0,
            OptionView {
                id: format!("{}-x", dom_id(s.id)),
                checked: true,
                hidden: false,
                label: t.settings_unknown_value.replace("{value}", text),
                help: None,
                color: None,
                value: text.to_owned(),
            },
        );
    }
    let widget = if switch { "tristate" } else { "select" };
    let mut row = blank_row(s.id, field.label(lang), widget);
    row.help = field.help(lang);
    row.note = field.note(lang);
    row.badge = device_badge(t, s);
    row.advanced = field.advanced;
    row.value = text.to_owned();
    row.options = options;
    row.error = error;
    row
}

/// An access key: write-only, with its state.
fn key_row(
    key: &'static services::ServiceKey,
    standards: &Standards,
    error: Option<String>,
    lang: Lang,
) -> FieldView {
    let (_, field) = key_definition(key);
    let standard = standards.keys.get(key.provider);
    let mut row = blank_row(key.provider, field.label(lang), "secret");
    row.help = field.help(lang);
    // TMDB's note ("also for Tivio") is its usage on the tab "Zugänge".
    row.note = if key.tmdb_note {
        None
    } else {
        field.note(lang)
    };
    row.maxlen = field.maxlen.unwrap_or(500);
    row.secret_stored = standard.is_some();
    row.secret_unreadable = standard.is_some_and(|k| k.plain.is_none());
    row.secret_hint_tail = standard.and_then(|k| k.plain.as_deref()).and_then(key_tail);
    row.error = error;
    row
}

/// A provider on the tab "Zugänge": its mark (named as in a group card, for
/// `service_brand.html`), what its key is used for, its key fields and, for
/// TMDB, MDBList and TVDB, the connection test.
struct AccessRow {
    label: &'static str,
    logo: Option<&'static str>,
    icon: Option<&'static str>,
    image: Option<String>,
    monogram: Option<&'static str>,
    /// "für Apps + Tivio", "für Apps", "nur Tivio".
    usage: &'static str,
    /// "nur Handy" (IntroDB).
    badge: Option<&'static str>,
    help: Option<&'static str>,
    keys: Vec<FieldView>,
    test: Option<GroupTest>,
}

/// An integration on the tab "Standards für Apps": a card that folds, closed
/// with its summary ([`summary`]); open when it holds a refused value.
struct StandardCard {
    label: &'static str,
    /// The logo with its own ids ([`own_ids`]).
    logo: Option<String>,
    icon: Option<&'static str>,
    image: Option<String>,
    monogram: Option<&'static str>,
    parts: Vec<PartView>,
    summary: String,
    open: bool,
}

/// An inline logo shown a second time on the page (the row on "Zugänge"
/// has it already): its ids prefixed, so they stay unique and its
/// references (a gradient) do not point into the other copy, which a
/// hidden tab would leave unpainted.
fn own_ids(svg: &str) -> String {
    svg.replace("id=\"", "id=\"std-")
        .replace("url(#", "url(#std-")
        .replace("href=\"#", "href=\"#std-")
}

/// What a card shows closed: "nicht festgelegt", or the main switch (the
/// group's first setting, when on/off), the chosen values of choice lists
/// and how many values are set ("an · Deutsch · 4 von 15 festgelegt").
/// `integrations.js` keeps it up to date while editing, the same way.
fn summary(
    group: &ServiceGroup,
    texts: &HashMap<&str, String>,
    t: &'static Texts,
    lang: Lang,
) -> String {
    let settings: Vec<&ServiceSetting> = group
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Setting(s) => Some(s),
            Item::Key(_) => None,
        })
        .collect();
    let set = settings.iter().filter(|s| texts[s.id] != UNSET).count();
    if set == 0 {
        return t.integrations_summary_none.to_owned();
    }
    let mut parts = Vec::new();
    for (i, s) in settings.iter().enumerate() {
        let text = texts[s.id].as_str();
        match s.shown_field().kind {
            _ if text == UNSET => {}
            Kind::Bool if i == 0 => parts.push(match text {
                ON => t.integrations_summary_on.to_owned(),
                OFF => t.integrations_summary_off.to_owned(),
                other => other.to_owned(),
            }),
            Kind::Bool => {}
            _ => parts.push(
                s.choices()
                    .into_iter()
                    .find(|c| c.form_value() == text)
                    .map_or_else(|| text.to_owned(), |c| c.label(lang).to_owned()),
            ),
        }
    }
    if settings.len() > 1 {
        parts.push(
            t.integrations_summary_count
                .replace("{n}", &set.to_string())
                .replace("{total}", &settings.len().to_string()),
        );
    }
    parts.join(" · ")
}

/// The rows of the tab "Zugänge" (without TVDB, see [`tvdb_row`]) and the
/// cards of the tab "Standards für Apps", from the groups of `services.json`:
/// a group's keys go to its row, its settings to its card.
fn sections(
    standards: &Standards,
    shown: &Shown,
    t: &'static Texts,
    lang: Lang,
) -> (Vec<AccessRow>, Vec<StandardCard>) {
    let texts: HashMap<&str, String> = items()
        .filter_map(|item| match item {
            Item::Setting(s) => Some((s.id, shown_text(s, standards, shown))),
            Item::Key(_) => None,
        })
        .collect();
    let error = |name: &str| match shown {
        Shown::Submitted(_, errors) => errors.get(name).cloned(),
        Shown::Stored => None,
    };
    let mut access = Vec::new();
    let mut cards = Vec::new();
    for group in groups() {
        let view = group_card(group, lang, false, |item| {
            let mut view = match item {
                Item::Setting(s) => setting_row(s, &texts[s.id], error(s.id), t, lang),
                Item::Key(k) => key_row(k, standards, error(k.provider), lang),
            };
            view.set_visibility(conditions(item, &texts));
            view
        });
        let key = group.items.iter().find_map(|item| match item {
            Item::Key(k) => Some(k),
            Item::Setting(_) => None,
        });
        let mut keys = Vec::new();
        let parts: Vec<PartView> = view
            .parts
            .into_iter()
            .filter_map(|part| {
                let (own, rest): (Vec<FieldView>, Vec<FieldView>) = part
                    .fields
                    .into_iter()
                    .partition(|f| key.is_some_and(|k| k.provider == f.name));
                keys.extend(own);
                (!rest.is_empty()).then(|| PartView::new(part.label, part.compact, rest))
            })
            .collect();
        if let Some(key) = key {
            access.push(AccessRow {
                label: view.label,
                logo: view.logo,
                icon: view.icon,
                image: view.image.clone(),
                monogram: view.monogram,
                usage: if key.tmdb_note {
                    t.integrations_use_apps_tivio
                } else {
                    t.integrations_use_apps
                },
                // IntroDB's key only the phone uses.
                badge: match (key.tmdb_note, key.credential(Platform::Tv)) {
                    (false, None) => Some(t.services_phone_only),
                    _ => None,
                },
                help: None,
                keys,
                test: KeyTest::of(key.provider).map(|test| test.view(t)),
            });
        }
        if !parts.is_empty() {
            cards.push(StandardCard {
                label: view.label,
                logo: view.logo.map(own_ids),
                icon: view.icon,
                image: view.image,
                monogram: view.monogram,
                open: parts
                    .iter()
                    .any(|p| p.fields.iter().any(|f| f.error.is_some())),
                parts,
                summary: summary(group, &texts, t, lang),
            });
        }
    }
    (access, cards)
}

/// The states of TVDB's keys, in the order of [`TVDB_KEYS`].
async fn tvdb_states(state: &AppState) -> Result<[KeyState; 2], db::Error> {
    let secret = &state.config.secret_key;
    Ok([
        tivio_keys::get(&state.db, secret, TVDB_APIKEY).await?,
        tivio_keys::get(&state.db, secret, TVDB_PIN).await?,
    ])
}

/// TVDB's row on the tab "Zugänge": API key and PIN (write-only, "nur
/// Tivio") and the connection test.
fn tvdb_row(states: &[KeyState; 2], shown: &Shown, t: &'static Texts) -> AccessRow {
    let rows = [(t.tvdb_apikey, None), (t.tvdb_pin, Some(t.tvdb_pin_help))];
    let fields = TVDB_KEYS
        .into_iter()
        .zip(rows)
        .zip(states)
        .map(|((name, (label, help)), state)| {
            let mut row = blank_row(name, label, "secret");
            row.help = help;
            row.secret_stored = *state != KeyState::Missing;
            row.secret_unreadable = *state == KeyState::Unreadable;
            row.unreadable_hint = Some(t.tvdb_unreadable_hint);
            if let KeyState::Present(plain) = state {
                row.secret_hint_tail = key_tail(plain);
            }
            if let Shown::Submitted(_, errors) = shown {
                row.error = errors.get(name).cloned();
            }
            row
        })
        .collect();
    AccessRow {
        label: "TVDB",
        logo: Some(TVDB_LOGO),
        icon: None,
        image: None,
        monogram: None,
        usage: t.tvdb_tivio_only,
        badge: None,
        help: Some(t.tvdb_help),
        keys: fields,
        test: Some(GroupTest {
            url: TVDB_TEST_PATH,
            result: "tvdb-test-result",
            hint: Some(t.tvdb_test_hint),
        }),
    }
}

// ---------------------------------------------------------------------------
// Differences
// ---------------------------------------------------------------------------

/// One profile keeping own values: a row of the table per integration.
struct DeviationRow {
    account: String,
    profile: String,
    lines: Vec<DeviationLine>,
    /// The id of its confirmation dialog.
    dialog: String,
}

/// The own values of a profile in one integration.
struct DeviationLine {
    integration: &'static str,
    /// The labels of its own values, joined.
    values: String,
    /// `<user>:<profile>`.
    target: String,
}

/// A profile's confirmation dialog (one per profile, whichever groups list it).
struct ResetDialog {
    id: String,
    target: String,
    account: String,
    profile: String,
}

fn dialog_id(d: &Deviation) -> String {
    format!("reset-{}-{}", d.user_id, d.profile_id)
}

fn profile_name(t: &'static Texts, d: &Deviation) -> String {
    if d.profile_name.trim().is_empty() {
        format!("{} {}", t.profile_fallback, d.profile_id)
    } else {
        d.profile_name.clone()
    }
}

/// The profiles keeping own values, each with the integrations it differs
/// in (in the order of the groups), and the confirmation dialogs.
fn deviation_rows(
    list: &[Deviation],
    t: &'static Texts,
    lang: Lang,
) -> (Vec<DeviationRow>, Vec<ResetDialog>) {
    let mut out = Vec::new();
    for d in list {
        let target = format!("{}:{}", d.user_id, d.profile_id);
        let lines: Vec<DeviationLine> = groups()
            .iter()
            .filter_map(|group| {
                let labels: Vec<&str> = group
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        Item::Setting(s) if d.settings.iter().any(|id| id == s.id) => {
                            Some(s.shown_field().label(lang))
                        }
                        Item::Key(k) if d.keys.iter().any(|p| p == k.provider) => {
                            Some(key_definition(k).1.label(lang))
                        }
                        _ => None,
                    })
                    .collect();
                (!labels.is_empty()).then(|| DeviationLine {
                    integration: group.label(lang),
                    values: labels.join(", "),
                    target: target.clone(),
                })
            })
            .collect();
        if lines.is_empty() {
            continue;
        }
        out.push(DeviationRow {
            account: d.email.clone(),
            profile: profile_name(t, d),
            lines,
            dialog: dialog_id(d),
        });
    }
    let dialogs = list
        .iter()
        .map(|d| ResetDialog {
            id: dialog_id(d),
            target: format!("{}:{}", d.user_id, d.profile_id),
            account: d.email.clone(),
            profile: profile_name(t, d),
        })
        .collect();
    (out, dialogs)
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin_integrations.html")]
struct IntegrationsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    action: &'static str,
    reset_action: &'static str,
    /// Tab "Zugänge": the keys, TVDB last.
    access: Vec<AccessRow>,
    /// Tab "Standards für Apps".
    standards: Vec<StandardCard>,
    static_prefix: &'static str,
    asset_version: &'static str,
    /// The form shows submitted values (refused save).
    edited: bool,
    notice: Option<String>,
    /// Tivio's own keys (TVDB) were saved.
    own_notice: Option<&'static str>,
    warning: Option<String>,
    error: Option<&'a str>,
    /// Tab "Abweichungen" (`None`: the differences could not be
    /// determined).
    deviations: Option<Vec<DeviationRow>>,
    /// The tab's badge: how many profiles differ (`None`: none).
    deviation_badge: Option<(usize, String)>,
    dialogs: Vec<ResetDialog>,
}

/// The badge of the tab "Abweichungen": the number of differing profiles and
/// what it means (for screen readers); none when no profile differs.
fn deviation_badge(rows: &[DeviationRow], t: &'static Texts) -> Option<(usize, String)> {
    match rows.len() {
        0 => None,
        1 => Some((1, t.integrations_deviations_one.to_owned())),
        n => Some((
            n,
            t.integrations_deviations_many
                .replace("{n}", &n.to_string()),
        )),
    }
}

/// What the page says after saving or resetting (query of the redirect).
#[derive(Debug, Default, Deserialize)]
struct Outcome {
    #[serde(default)]
    ergebnis: Option<String>,
    #[serde(default)]
    geschrieben: Option<String>,
    #[serde(default)]
    schluessel: Option<String>,
    #[serde(default)]
    konflikte: Option<String>,
    #[serde(default)]
    fehler: Option<String>,
    /// `1`: Tivio's own keys (TVDB) changed.
    #[serde(default)]
    tivio: Option<String>,
}

impl Outcome {
    fn url(kind: &str, result: &Result<Report, ()>) -> String {
        match result {
            Ok(r) => format!(
                "{INTEGRATIONS_PATH}?ergebnis={kind}&geschrieben={}&schluessel={}&konflikte={}",
                r.written,
                r.keys_put + r.keys_deleted,
                r.conflicts
            ),
            Err(()) => format!("{INTEGRATIONS_PATH}?ergebnis={kind}&fehler=1"),
        }
    }

    /// The notice for Tivio's own keys: after a save that changed only
    /// them (`ergebnis=tivio`, nothing distributed) or them besides
    /// distributed values (`tivio=1`).
    fn own_notice(&self, t: &'static Texts) -> Option<&'static str> {
        let own = match self.ergebnis.as_deref() {
            Some("tivio") => true,
            Some("gespeichert") => self.tivio.as_deref() == Some("1"),
            _ => false,
        };
        own.then_some(t.integrations_own_keys_saved)
    }

    /// The notice and the warning to show.
    fn texts(&self, t: &'static Texts) -> (Option<String>, Option<String>) {
        let count = |v: &Option<String>| {
            v.as_deref()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0)
        };
        let (done, failed) = match self.ergebnis.as_deref() {
            Some("gespeichert") => (t.integrations_saved, t.integrations_round_failed),
            Some("zurueckgesetzt") => (t.integrations_reset_done, t.integrations_reset_failed),
            _ => return (None, None),
        };
        if self.fehler.is_some() {
            return (None, Some(failed.to_owned()));
        }
        let notice = done
            .replace("{written}", &count(&self.geschrieben).to_string())
            .replace("{keys}", &count(&self.schluessel).to_string());
        let conflicts = count(&self.konflikte);
        let warning = (conflicts > 0).then(|| {
            t.integrations_conflicts
                .replace("{n}", &conflicts.to_string())
        });
        (Some(notice), warning)
    }
}

async fn render(
    state: &AppState,
    lang: Lang,
    root: &Root,
    status: StatusCode,
    shown: &Shown,
    outcome: &Outcome,
    error: Option<&str>,
) -> Response {
    let t = lang.texts();
    let secret = &state.config.secret_key;
    let standards = match store::load(&state.db, secret).await {
        Ok(standards) => standards,
        Err(e) => return internal(lang, e),
    };
    let (deviations, dialogs) = match reconcile::deviations(&state.db, secret).await {
        Ok(list) => {
            let (rows, dialogs) = deviation_rows(&list, t, lang);
            (Some(rows), dialogs)
        }
        Err(e) => {
            tracing::warn!(
                error = %reconcile::error_class(&e),
                "Integrationen: Abweichungen nicht ermittelt"
            );
            (None, Vec::new())
        }
    };
    let tvdb = match tvdb_states(state).await {
        Ok(states) => states,
        Err(e) => return internal(lang, e),
    };
    let (mut access, cards) = sections(&standards, shown, t, lang);
    access.push(tvdb_row(&tvdb, shown, t));
    let deviation_badge = deviations
        .as_deref()
        .and_then(|rows| deviation_badge(rows, t));
    let (notice, warning) = outcome.texts(t);
    let own_notice = outcome.own_notice(t);
    let body = layout::render(&IntegrationsTemplate {
        t,
        csrf: &root.csrf,
        action: INTEGRATIONS_PATH,
        reset_action: RESET_PATH,
        access,
        standards: cards,
        static_prefix: STATIC_PREFIX,
        asset_version: asset_version(),
        edited: matches!(shown, Shown::Submitted(..)),
        notice,
        own_notice,
        warning,
        error,
        deviations,
        deviation_badge,
        dialogs,
    });
    (
        status,
        layout::page(
            lang,
            t.nav_admin_integrations,
            Some(root.viewer(Nav::AdminIntegrations)),
            body,
        ),
    )
        .into_response()
}

async fn page(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Query(outcome): Query<Outcome>,
) -> Response {
    render(
        &state,
        lang,
        &root,
        StatusCode::OK,
        &Shown::Stored,
        &outcome,
        None,
    )
    .await
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

/// Saves the standards and hands them out. Nothing is stored unless every
/// submitted value and key is valid; settings and keys not in the form stay.
async fn save(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let secret = &state.config.secret_key;
    let submitted = Submitted::read(form);
    let standards = match store::load(&state.db, secret).await {
        Ok(standards) => standards,
        Err(e) => return internal(lang, e),
    };
    let tvdb = match tvdb_states(&state).await {
        Ok(states) => states,
        Err(e) => return internal(lang, e),
    };
    let mut values: Vec<(String, Option<Value>)> = Vec::new();
    let mut keys: Vec<(&'static str, &'static str, Option<String>)> = Vec::new();
    // Tivio's own keys (TVDB): name, new value or removal.
    let mut own_keys: Vec<(&'static str, Option<String>)> = Vec::new();
    let mut errors = HashMap::new();
    for item in items() {
        match item {
            Item::Setting(s) => {
                if !submitted.has(s.id) || s.shown_field().readonly {
                    continue;
                }
                let input = submitted.inputs(s.id).last().copied().unwrap_or("");
                match parse_standard(s, input) {
                    Ok(value) if value.as_ref() != standards.values.get(s.id) => {
                        values.push((s.id.to_owned(), value));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        errors.insert(s.id.to_owned(), message(t, lang, &e));
                    }
                }
            }
            Item::Key(k) => {
                let Some(field) = store::key_field(k.provider) else {
                    continue;
                };
                match key_change(&submitted, k.provider) {
                    Ok(Some(KeyChange::Set(key))) => keys.push((k.provider, field, Some(key))),
                    Ok(Some(KeyChange::Remove)) if standards.keys.contains_key(k.provider) => {
                        keys.push((k.provider, field, None));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        errors.insert(k.provider.to_owned(), message(t, lang, &e));
                    }
                }
            }
        }
    }
    for (name, stored) in TVDB_KEYS.into_iter().zip(&tvdb) {
        match key_change(&submitted, name) {
            Ok(Some(KeyChange::Set(key))) => own_keys.push((name, Some(key))),
            Ok(Some(KeyChange::Remove)) if *stored != KeyState::Missing => {
                own_keys.push((name, None));
            }
            Ok(_) => {}
            Err(e) => {
                errors.insert(name.to_owned(), message(t, lang, &e));
            }
        }
    }
    if !errors.is_empty() {
        let shown = Shown::Submitted(Box::new(submitted), errors);
        return render(
            &state,
            lang,
            &root,
            StatusCode::UNPROCESSABLE_ENTITY,
            &shown,
            &Outcome::default(),
            Some(t.settings_invalid),
        )
        .await;
    }
    if values.is_empty() && keys.is_empty() && own_keys.is_empty() {
        return see_other(INTEGRATIONS_PATH);
    }
    let details = json!({
        "settings": values
            .iter()
            .map(|(id, value)| (id.clone(), value.clone().unwrap_or(Value::Null)))
            .collect::<serde_json::Map<String, Value>>(),
        "keys": keys
            .iter()
            .map(|(provider, _, key)| (*provider, key.is_some()))
            .chain(own_keys.iter().map(|(name, key)| (*name, key.is_some())))
            .map(|(name, set)| {
                let what = if set { "set" } else { "removed" };
                (name.to_owned(), json!(what))
            })
            .collect::<serde_json::Map<String, Value>>(),
    });
    // Values, keys and the audit entry: all or nothing.
    let saved = async {
        let mut tx = state.db.begin().await?;
        store::save_values_in(&mut tx, &values).await?;
        for (provider, field, key) in &keys {
            store::save_key_in(&mut tx, secret, provider, field, key.as_deref()).await?;
        }
        for (name, key) in &own_keys {
            tivio_keys::set_in(&mut tx, secret, name, key.as_deref()).await?;
        }
        db::audit(
            &mut *tx,
            &root.actor,
            "integrations.update",
            AUDIT_TARGET,
            details,
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    if let Err(e) = saved {
        return internal(lang, e);
    }
    // Only Tivio's own keys: nothing to hand out.
    if values.is_empty() && keys.is_empty() {
        return see_other(&format!("{INTEGRATIONS_PATH}?ergebnis=tivio"));
    }
    let round = reconcile::run_once(&state.db, secret).await.map_err(|e| {
        tracing::warn!(
            error = %reconcile::error_class(&e),
            "Integrationen: Verteilen nach dem Speichern unvollständig"
        );
    });
    let mut url = Outcome::url("gespeichert", &round);
    if !own_keys.is_empty() {
        url.push_str("&tivio=1");
    }
    see_other(&url)
}

// ---------------------------------------------------------------------------
// TVDB connection test
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "source_test.html")]
struct TestTemplate {
    ok: bool,
    text: String,
}

/// The text of a failed TVDB request.
fn tvdb_error_text(t: &'static Texts, e: TvdbError) -> &'static str {
    match e {
        TvdbError::Unauthorized => t.tvdb_test_unauthorized,
        TvdbError::Unreachable => t.tvdb_test_unreachable,
        TvdbError::Unexpected => t.tvdb_test_unexpected,
    }
}

/// Tests the saved TVDB access (never what the form holds): a login and
/// the test series. Answers the htmx fragment.
async fn tvdb_test(State(state): State<AppState>, lang: Lang, Admin(_root): Admin) -> Response {
    let t = lang.texts();
    let answer = |ok: bool, text: String| Html(layout::render(&TestTemplate { ok, text }));
    let [apikey, pin] = match tvdb_states(&state).await {
        Ok(states) => states,
        Err(e) => return internal(lang, e),
    };
    let creds = match (apikey, pin) {
        (KeyState::Missing, _) => return answer(false, t.tvdb_test_no_key.into()).into_response(),
        (KeyState::Unreadable, _) | (_, KeyState::Unreadable) => {
            return answer(false, t.tvdb_test_unreadable.into()).into_response();
        }
        (KeyState::Present(apikey), pin) => Credentials {
            apikey,
            pin: match pin {
                KeyState::Present(pin) => Some(pin),
                _ => None,
            },
        },
    };
    match state.tvdb.check(&creds).await {
        Ok(name) => answer(true, t.tvdb_test_ok.replace("{name}", &name)),
        Err(e) => answer(false, tvdb_error_text(t, e).into()),
    }
    .into_response()
}

// ---------------------------------------------------------------------------
// TMDB and MDBList connection tests
// ---------------------------------------------------------------------------

/// The integrations whose saved standard key can be tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyTest {
    Tmdb,
    Mdblist,
}

impl KeyTest {
    fn of(provider: &str) -> Option<KeyTest> {
        match provider {
            "tmdb" => Some(KeyTest::Tmdb),
            "mdblist" => Some(KeyTest::Mdblist),
            _ => None,
        }
    }

    fn provider(self) -> &'static str {
        match self {
            KeyTest::Tmdb => "tmdb",
            KeyTest::Mdblist => "mdblist",
        }
    }

    /// The name in the texts.
    fn service(self) -> &'static str {
        match self {
            KeyTest::Tmdb => "TMDB",
            KeyTest::Mdblist => "MDBList",
        }
    }

    /// The button and its answer's place on the tab "Zugänge".
    fn view(self, t: &'static Texts) -> GroupTest {
        let (url, result) = match self {
            KeyTest::Tmdb => (TMDB_TEST_PATH, "tmdb-test-result"),
            KeyTest::Mdblist => (MDBLIST_TEST_PATH, "mdblist-test-result"),
        };
        GroupTest {
            url,
            result,
            hint: Some(t.key_test_hint),
        }
    }

    fn error_text(self, t: &'static Texts, e: CheckError) -> String {
        match e {
            CheckError::Unauthorized => t.key_test_unauthorized,
            CheckError::Unreachable => t.key_test_unreachable,
            CheckError::Unexpected => t.key_test_unexpected,
        }
        .replace("{service}", self.service())
    }
}

async fn tmdb_test(State(state): State<AppState>, lang: Lang, Admin(_root): Admin) -> Response {
    key_test(&state, lang, KeyTest::Tmdb).await
}

async fn mdblist_test(State(state): State<AppState>, lang: Lang, Admin(_root): Admin) -> Response {
    key_test(&state, lang, KeyTest::Mdblist).await
}

/// Tests the saved standard key of `which` (never what the form holds; a
/// key that does not open is not sent). Answers the htmx fragment.
async fn key_test(state: &AppState, lang: Lang, which: KeyTest) -> Response {
    let t = lang.texts();
    let answer = |ok: bool, text: String| Html(layout::render(&TestTemplate { ok, text }));
    let standards = match store::load(&state.db, &state.config.secret_key).await {
        Ok(standards) => standards,
        Err(e) => return internal(lang, e),
    };
    let key = match standards.keys.get(which.provider()) {
        None => return answer(false, t.key_test_no_key.into()).into_response(),
        Some(k) => match k.plain.as_deref().map(str::trim) {
            None => return answer(false, t.key_test_unreadable.into()).into_response(),
            Some("") => return answer(false, t.key_test_no_key.into()).into_response(),
            Some(key) => key.to_owned(),
        },
    };
    let result = match which {
        KeyTest::Tmdb => state.tmdb.check(&key).await.map(|()| None),
        KeyTest::Mdblist => state.mdblist.check(&key).await,
    };
    match result {
        Ok(Some(name)) => answer(true, t.key_test_ok_named.replace("{name}", &name)),
        Ok(None) => answer(true, t.key_test_ok.to_owned()),
        Err(e) => answer(false, which.error_text(t, e)),
    }
    .into_response()
}

// ---------------------------------------------------------------------------
// Resetting
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ResetForm {
    /// `<user id>:<profile index>`.
    #[serde(default)]
    profil: String,
    /// `1`: all profiles.
    #[serde(default)]
    alle: String,
}

/// The profile of `<user id>:<profile index>`.
fn reset_target(text: &str) -> Option<(UserId, i16)> {
    let (user, index) = text.trim().split_once(':')?;
    let user = uuid::Uuid::parse_str(user).ok()?;
    let index: i16 = index.parse().ok()?;
    (1..=MAX_PROFILES).contains(&index).then_some((user, index))
}

/// Puts the standards back on one profile (`profil`) or on all (`alle=1`);
/// anything else is `400`.
async fn reset(
    State(state): State<AppState>,
    lang: Lang,
    Admin(root): Admin,
    Form(form): Form<ResetForm>,
) -> Response {
    let only = if form.alle == "1" {
        None
    } else {
        match reset_target(&form.profil) {
            Some(target) => Some(target),
            None => return StatusCode::BAD_REQUEST.into_response(),
        }
    };
    let result = reconcile::reset(&state.db, &state.config.secret_key, only)
        .await
        .map_err(|e| {
            tracing::warn!(
                error = %reconcile::error_class(&e),
                "Integrationen: Zurücksetzen unvollständig"
            );
        });
    let (target, details) = match only {
        Some((user, index)) => (
            db::profile_audit_target(user, index),
            json!({"all": false, "complete": result.is_ok()}),
        ),
        None => (
            AUDIT_TARGET.to_owned(),
            json!({"all": true, "complete": result.is_ok()}),
        ),
    };
    if let Err(e) = db::audit(
        &state.db,
        &root.actor,
        "integrations.reset",
        &target,
        details,
    )
    .await
    {
        return internal(lang, e);
    }
    see_other(&Outcome::url("zurueckgesetzt", &result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(id: &str) -> &'static ServiceSetting {
        items()
            .find_map(|i| match i {
                Item::Setting(s) if s.id == id => Some(s),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn standards_are_checked_against_the_setting() {
        let enabled = setting("tmdb_enabled");
        assert_eq!(parse_standard(enabled, UNSET), Ok(None));
        assert_eq!(parse_standard(enabled, ON), Ok(Some(json!(true))));
        assert_eq!(parse_standard(enabled, OFF), Ok(Some(json!(false))));
        assert_eq!(parse_standard(enabled, "1"), Err(InputError::Choice));
        let language = setting("tmdb_language");
        assert_eq!(parse_standard(language, "de"), Ok(Some(json!("de"))));
        assert_eq!(parse_standard(language, "xx-nope"), Err(InputError::Choice));
        // Round trip through the form.
        for v in [json!(true), json!(false)] {
            let text = form_text(enabled, Some(&v));
            assert_eq!(parse_standard(enabled, &text), Ok(Some(v)));
        }
        assert_eq!(form_text(language, None), UNSET);
    }

    #[test]
    fn a_setting_not_set_satisfies_its_conditions() {
        let trailers = items()
            .find(|i| matches!(i, Item::Setting(s) if s.id == "tmdb_use_trailers"))
            .unwrap();
        let shown = |enabled: &str| {
            let texts = HashMap::from([("tmdb_enabled", enabled.to_owned())]);
            crate::web::settings::visibility(&conditions(trailers, &texts)).0
        };
        assert!(shown(UNSET));
        assert!(shown(ON));
        assert!(!shown(OFF));
    }

    #[test]
    fn summaries_name_switch_choices_and_count() {
        let t = Lang::De.texts();
        let group = |label: &str| {
            groups()
                .iter()
                .find(|g| g.label(Lang::De) == label)
                .unwrap()
        };
        let mut texts: HashMap<&str, String> = items()
            .filter_map(|item| match item {
                Item::Setting(s) => Some((s.id, UNSET.to_owned())),
                Item::Key(_) => None,
            })
            .collect();
        let tmdb = group("TMDB");
        let total = tmdb
            .items
            .iter()
            .filter(|i| matches!(i, Item::Setting(_)))
            .count();
        assert_eq!(summary(tmdb, &texts, t, Lang::De), "nicht festgelegt");
        texts.insert("tmdb_use_trailers", ON.to_owned());
        assert_eq!(
            summary(tmdb, &texts, t, Lang::De),
            format!("1 von {total} festgelegt")
        );
        texts.insert("tmdb_enabled", OFF.to_owned());
        texts.insert("tmdb_language", "en".to_owned());
        assert_eq!(
            summary(tmdb, &texts, t, Lang::De),
            format!("aus · Englisch · 3 von {total} festgelegt")
        );
        // One setting: no count.
        texts.insert("animeskip_enabled", ON.to_owned());
        assert_eq!(summary(group("Anime Skip"), &texts, t, Lang::De), "an");
    }

    #[test]
    fn a_second_logo_has_its_own_ids() {
        let svg = r##"<svg><defs><linearGradient id="g"/></defs><path fill="url(#g)"/><use href="#g"/></svg>"##;
        assert_eq!(
            own_ids(svg),
            r##"<svg><defs><linearGradient id="std-g"/></defs><path fill="url(#std-g)"/><use href="#std-g"/></svg>"##
        );
    }

    #[test]
    fn switches_have_three_states() {
        let t = Lang::De.texts();
        let enabled = setting("tmdb_enabled");
        for (text, checked) in [(UNSET, 0), (ON, 1), (OFF, 2)] {
            let row = setting_row(enabled, text, None, t, Lang::De);
            assert_eq!(row.widget, "tristate");
            let values: Vec<&str> = row.options.iter().map(|o| o.value.as_str()).collect();
            assert_eq!(values, [UNSET, ON, OFF]);
            let labels: Vec<&str> = row.options.iter().map(|o| o.label.as_str()).collect();
            assert_eq!(labels, ["App", "An", "Aus"]);
            let on: Vec<bool> = row.options.iter().map(|o| o.checked).collect();
            assert!(on[checked] && on.iter().filter(|c| **c).count() == 1);
        }
        // A refused value outside the three: a list that keeps it.
        let row = setting_row(enabled, "ja", Some("x".into()), t, Lang::De);
        assert_eq!(row.widget, "select");
        assert!(row.options.iter().any(|o| o.checked && o.value == "ja"));
        // A choice: a list headed by "App entscheidet".
        let row = setting_row(setting("tmdb_language"), UNSET, None, t, Lang::De);
        assert_eq!(row.widget, "select");
        assert_eq!(row.options[0].label, "App entscheidet");
        assert!(row.options[0].checked);
    }

    #[test]
    fn reset_targets() {
        let id = uuid::Uuid::new_v4();
        assert_eq!(reset_target(&format!("{id}:2")), Some((id, 2)));
        assert_eq!(reset_target(&format!("{id}:0")), None);
        assert_eq!(reset_target(&format!("{id}:7")), None);
        assert_eq!(reset_target("nope:1"), None);
        assert_eq!(reset_target(""), None);
    }

    #[test]
    fn outcome_texts() {
        let t = Lang::De.texts();
        let saved = Outcome {
            ergebnis: Some("gespeichert".into()),
            geschrieben: Some("3".into()),
            schluessel: Some("2".into()),
            konflikte: Some("1".into()),
            fehler: None,
            tivio: None,
        };
        let (notice, warning) = saved.texts(t);
        assert!(notice.unwrap().contains('3'));
        assert!(warning.unwrap().contains('1'));
        let failed = Outcome {
            ergebnis: Some("zurueckgesetzt".into()),
            fehler: Some("1".into()),
            ..Outcome::default()
        };
        assert_eq!(
            failed.texts(t),
            (None, Some(t.integrations_reset_failed.to_owned()))
        );
        assert_eq!(Outcome::default().texts(t), (None, None));
        // Tivio's own keys: their notice, and no "distributed" line when
        // nothing else changed.
        let own = Outcome {
            ergebnis: Some("tivio".into()),
            ..Outcome::default()
        };
        assert_eq!(own.texts(t), (None, None));
        assert_eq!(own.own_notice(t), Some(t.integrations_own_keys_saved));
        let both = Outcome {
            tivio: Some("1".into()),
            ..saved
        };
        assert!(both.texts(t).0.is_some());
        assert_eq!(both.own_notice(t), Some(t.integrations_own_keys_saved));
        assert_eq!(Outcome::default().own_notice(t), None);
    }
}
