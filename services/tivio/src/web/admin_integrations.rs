//! Root's page "Integrationen" under `/manage/verwaltung/integrationen`: the
//! standards of the integrations (TMDB, MDBList, Anime Skip, IntroDB) that
//! Tivio hands out to every profile of every account
//! ([`crate::integrations`]), the profiles set differently right now and
//! putting the standards on them again.
//!
//! "Wer zuletzt ändert, gewinnt": saving overwrites the values and keys set
//! here in every profile; whatever an app changes afterwards stays until
//! Root changes that value again. Saving writes only Tivio's own tables
//! (the reconciler distributes), so the page has no conflict with an app
//! to resolve; a device state an app wrote meanwhile shows as a warning
//! and is retried in the next round.
//!
//! The page has three tabs (`tabs.js`; without script they are
//! anchors and all three parts are shown one below the other): "Zugänge"
//! (only credentials: every access key in one card, a row per provider,
//! TVDB last, with their connection tests), "Einstellungen" (folding
//! cards: first "Land und Sprache", the server's country and content
//! language ([`locale`], choices from TMDB, validated, audited, and a change
//! drops every catalog list), then Tivio's own switches (TVDB,
//! OpenSubtitles), then one per
//! integration with its standards for the apps, closed with a summary) and
//! "Abweichungen" (the differing profiles, with a badge). The tab
//! "Einstellungen" was called "Standards für Apps" (`#standards`); that
//! anchor still leads to it. One form holds the first two: saving saves
//! both.
//! The cards share the Tracking page's card and condition code
//! ([`super::service_cards::group_card`],
//! [`super::service_cards::item_conditions`]; subheadings, "nur TV"/"nur
//! Handy", sub-settings shown live by `settings-form.js`, as in the apps:
//! only while their main switch is on). A sub-setting that gets hidden goes
//! back to its loaded value (`data-reset-hidden`), and saving ignores a
//! sub-setting whose conditions the submitted form does not meet, so a
//! change is never saved unseen; stored sub-standards stay (the apps
//! ignore them while the main switch is off). Parts made only of switches
//! are a grid of two columns in a wide card (`int-switch-grid`).
//! The values look as on the settings pages (a switch, a choice list); a
//! setting without a standard shows its default (the field's of the shown
//! device). Saving stores only what Root changed in the form (submitted ≠
//! shown, `o:<id>`), so an untouched setting stays without a standard; a
//! standard cannot be taken back to "not set" here.
//!
//! Access keys are write-only: "hinterlegt",
//! "nicht lesbar" (sealed with another secret: not handed out, to be
//! entered again or removed) or not set; never shown, logged or audited.
//!
//! Saving checks every value against its setting before anything is
//! stored, stores values and keys ([`store`]), writes the audit entry
//! (values, and per key only `set` / `removed`) and runs a round
//! ([`reconcile::run_once`]); the page then says what it handed out.
//! Resetting (one profile or all, each behind a confirmation dialog) is a
//! new Root change for these profiles: [`reconcile::reset`] delivers the
//! standards again (keys Root removed excepted) and reports like saving. Root only ([`Admin`]): `404` for user sessions.
//!
//! The row TVDB is not from `services.json`: its API key and PIN are
//! Tivio's own ([`tivio_keys`], never handed out), saved in the same
//! transaction, write-only like the other keys. The cards TVDB and
//! OpenSubtitles hold Tivio's switches "Infos liefern"
//! ([`tivio_settings::SERVE_SERIES_META`], default off; the catalogs,
//! search and collections come with it) and "Untertitel liefern" with its
//! languages, saved and audited with the rest. Switching "Infos liefern" on
//! makes Tivio's add-on the only one ("Nur das Tivio-Add-on", migrations
//! 35 and 36): the same save deletes every other add-on of every profile
//! ([`crate::addon_rows::delete_foreign_in`], audited as `addons_deleted`)
//! and gives every profile Tivio's add-on
//! ([`crate::addon_rows::ensure_all_rows_in`], `tivio_addons_added`),
//! so it asks first (`confirm()` in `settings-form.js` with script, else
//! the submitted form comes back with the question and `confirmed=1`).
//! Switching it off restores nothing.
//! TVDB's connection test ([`TVDB_TEST_PATH`], htmx) checks the saved access; TMDB and MDBList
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
    Cond, FieldView, GroupTest, KeyChange, OptionView, PartView, Row, Shown, ShownOption,
    Submitted, field_view, key_change, key_tail, message, user_changed, visibility,
};
use super::sources::see_other;
use super::{Root, STATIC_PREFIX, asset_version};
use crate::AppState;
use crate::db::{self, MAX_PROFILES, UserId};
use crate::home_source::ListProvider;
use crate::i18n::{Lang, Texts};
use crate::integrations::decide::Standards;
use crate::integrations::reconcile::{self, Deviation, Report};
use crate::integrations::store;
use crate::key_check::CheckError;
use crate::lists;
use crate::locale::{self, Choices, Locale};
use crate::settings_schema::services::{self, Item, Section, ServiceGroup, ServiceSetting};
use crate::settings_schema::{self as schema, CondOp, InputError, Kind, Platform};
use crate::subtitles;
use crate::tivio_keys::{self, KeyState, TRAKT_CLIENT_ID, TVDB_APIKEY, TVDB_PIN};
use crate::tivio_settings::{
    self, CONTENT_LANGUAGE, COUNTRY, SERVE_SERIES_META, SERVE_SUBTITLES, SUBTITLE_LANGUAGES,
};
use crate::tvdb::{Credentials, TvdbError};

pub const INTEGRATIONS_PATH: &str = "/manage/verwaltung/integrationen";
const RESET_PATH: &str = "/manage/verwaltung/integrationen/zuruecksetzen";
const TVDB_TEST_PATH: &str = "/manage/verwaltung/integrationen/tvdb/test";
const TMDB_TEST_PATH: &str = "/manage/verwaltung/integrationen/tmdb/test";
const MDBLIST_TEST_PATH: &str = "/manage/verwaltung/integrationen/mdblist/test";
const TRAKT_TEST_PATH: &str = "/manage/verwaltung/integrationen/trakt/test";
/// Where Root creates the Trakt app whose client id Tivio needs.
const TRAKT_APPS_URL: &str = "https://trakt.tv/oauth/applications/new";
const TRAKT_LOGO: &str = include_str!("../../assets/logos/trakt.svg");

/// TheTVDB's logo, inline: the lettering in the text colour (NOTICE).
const TVDB_LOGO: &str = include_str!("../../assets/logos/tvdb.svg");
const OPENSUBTITLES_ICON: &str = include_str!("../../assets/logos/opensubtitles.svg");
/// The symbol of the card "Land und Sprache" (a globe).
const LOCALE_ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" class="service-icon" aria-hidden="true" focusable="false" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.25"/><path d="M2.75 12h18.5"/><path d="M12 2.75c2.5 2.6 3.75 5.7 3.75 9.25S14.5 18.65 12 21.25C9.5 18.65 8.25 15.55 8.25 12S9.5 5.35 12 2.75Z"/></svg>"#;
/// Longest submitted code shown again in a refused form.
const MAX_CODE_SHOWN: usize = 16;

/// TVDB's keys, as named in the store and the form.
const TVDB_KEYS: [&str; 2] = [TVDB_APIKEY, TVDB_PIN];

/// Audit target of a save and of resetting all profiles.
const AUDIT_TARGET: &str = "integrations";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(INTEGRATIONS_PATH, get(page).post(save))
        .route(RESET_PATH, post(reset))
        .route(TVDB_TEST_PATH, post(tvdb_test))
        .route(TMDB_TEST_PATH, post(tmdb_test))
        .route(MDBLIST_TEST_PATH, post(mdblist_test))
        .route(TRAKT_TEST_PATH, post(trakt_test))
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

/// The value shown for `s` when the form does not hold one: its standard,
/// or the default of the shown field when Root has not set one.
fn shown_value(s: &ServiceSetting, standards: &Standards) -> Value {
    standards
        .value(s.id)
        .cloned()
        .unwrap_or_else(|| s.shown_field().default.clone())
}

/// The value the form shows for `s`: the submitted one when the form had
/// it, else [`shown_value`].
fn form_value(s: &ServiceSetting, standards: &Standards, submitted: Option<&Submitted>) -> Value {
    if let Some(submitted) = submitted
        && submitted.has(s.id)
    {
        let inputs = submitted.inputs(s.id);
        return match s.shown_field().kind {
            Kind::Bool => json!(inputs.contains(&"1")),
            _ => json!(inputs.last().copied().unwrap_or("")),
        };
    }
    shown_value(s, standards)
}

/// The standard a form value asks for, checked against the setting: an
/// on/off setting takes only its checkbox (`1`, or nothing for off),
/// anything else what [`schema::parse`] accepts (a choice must be offered).
/// The former "nicht festgelegt" (`-`) is refused like any other value.
fn parse_standard(s: &ServiceSetting, inputs: &[&str]) -> Result<Value, InputError> {
    let field = s.shown_field();
    match field.kind {
        Kind::Bool if inputs.iter().all(|i| *i == "1") => Ok(json!(!inputs.is_empty())),
        Kind::Bool => Err(InputError::Choice),
        _ => schema::parse(field, &s.choices(), inputs),
    }
}

/// "nur TV" / "nur Handy".
fn device_badge(t: &'static Texts, s: &ServiceSetting) -> Option<&'static str> {
    match (s.tv, s.mobile) {
        (Some(_), None) => Some(t.services_tv_only),
        (None, Some(_)) => Some(t.services_phone_only),
        _ => None,
    }
}

/// The values the form shows (`submitted`: a submitted form), per setting.
fn form_values(
    standards: &Standards,
    submitted: Option<&Submitted>,
) -> HashMap<&'static str, Value> {
    items()
        .filter_map(|item| match item {
            Item::Setting(s) => Some((s.id, form_value(s, standards, submitted))),
            Item::Key(_) => None,
        })
        .collect()
}

/// The conditions of `item` on the values the form shows (`values`): a
/// sub-setting is shown while its main switch is on, as in the apps.
fn conditions(item: &Item, values: &HashMap<&str, Value>) -> Vec<Vec<Cond>> {
    let on = |s: &'static ServiceSetting, op: CondOp, value: Option<String>| Cond::Live {
        name: s.id.to_owned(),
        op,
        value,
        shown: values.get(s.id).cloned().unwrap_or(Value::Null),
    };
    // No device state here: a condition on a device path stays open.
    let elsewhere = |_: Platform, _: &schema::Condition| Cond::Fixed(true);
    item_conditions(item, on, elsewhere)
}

/// A setting, as on the settings pages: an on/off setting as a switch, a
/// choice as a list. It shows the standard, or the default when none is
/// set; the form carries the shown value (`o:<id>`), so saving can tell
/// what Root changed.
fn setting_row(
    s: &'static ServiceSetting,
    standards: &Standards,
    shown: &Shown,
    t: &'static Texts,
    lang: Lang,
) -> FieldView {
    let field = s.shown_field();
    let row = Row {
        field,
        name: s.id,
        current: shown_value(s, standards),
        options: s
            .choices()
            .into_iter()
            .map(|choice| ShownOption {
                label: choice.label(lang).to_owned(),
                choice,
            })
            .collect(),
        secret_stored: false,
        note: field.note(lang),
        badge: device_badge(t, s),
    };
    field_view(row, shown, t, lang)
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
    let mut row = FieldView::blank(key.provider, field.label(lang), "secret");
    row.help = field.help(lang);
    // TMDB's note ("also for Tivio") is its usage on the tab "Zugänge".
    row.note = if key.tmdb_note {
        None
    } else {
        field.note(lang)
    };
    row.maxlen = field.maxlen.unwrap_or(schema::CREDENTIAL_MAX_CHARS);
    row.secret_stored = standard.is_some();
    row.secret_unreadable = standard.is_some_and(|k| k.plain.is_none());
    row.secret_hint_tail = standard.and_then(|k| k.plain.as_deref()).and_then(key_tail);
    row.error = error;
    row
}

/// A provider on the tab "Zugänge" (credentials only): its mark (named as in
/// a group card, for `service_brand.html`), what its key is used for, its
/// key fields and, for TMDB, MDBList and TVDB, the connection test.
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
    /// A link below the help: its address and text.
    help_link: Option<(&'static str, &'static str)>,
    keys: Vec<FieldView>,
    test: Option<GroupTest>,
}

/// An integration on the tab "Einstellungen": a card that folds, closed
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

/// What a card shows closed: its main switch (the group's first setting,
/// when on/off) and, while that is on, the chosen values of its choice lists
/// (the language): "an · Deutsch", "aus". Values not set show as their
/// default. `integrations.js` keeps it up to date while editing, the same
/// way.
fn summary(
    group: &ServiceGroup,
    values: &HashMap<&str, Value>,
    t: &'static Texts,
    lang: Lang,
) -> String {
    let mut parts = Vec::new();
    let settings = group.items.iter().filter_map(|item| match item {
        Item::Setting(s) => Some(s),
        Item::Key(_) => None,
    });
    for (i, s) in settings.enumerate() {
        let value = &values[s.id];
        match s.shown_field().kind {
            Kind::Bool if i == 0 => {
                if !schema::truthy(value) {
                    return t.integrations_summary_off.to_owned();
                }
                parts.push(t.integrations_summary_on.to_owned());
            }
            Kind::Bool => {}
            _ => {
                let text = schema::scalar_text(value);
                parts.push(
                    s.choices()
                        .into_iter()
                        .find(|c| c.form_value() == text)
                        .map_or(text, |c| c.label(lang).to_owned()),
                );
            }
        }
    }
    parts.join(" · ")
}

/// Whether a part of a card is a grid of switches (two columns in a wide
/// card): only switches, more than one. The main switch and choice lists
/// stay full width.
fn switch_grid(fields: &[FieldView]) -> bool {
    fields.len() > 1 && fields.iter().all(|f| f.widget == "toggle")
}

/// The rows of the tab "Zugänge" (without TVDB, see [`tvdb_row`]) and the
/// integration cards of the tab "Einstellungen", from the groups of `services.json`:
/// a group's keys go to its row, its settings to its card.
fn sections(
    standards: &Standards,
    shown: &Shown,
    t: &'static Texts,
    lang: Lang,
) -> (Vec<AccessRow>, Vec<StandardCard>) {
    let values = form_values(
        standards,
        match shown {
            Shown::Submitted(submitted, _) => Some(submitted),
            Shown::Stored => None,
        },
    );
    let error = |name: &str| match shown {
        Shown::Submitted(_, errors) => errors.get(name).cloned(),
        Shown::Stored => None,
    };
    let mut access = Vec::new();
    let mut cards = Vec::new();
    for group in groups() {
        let view = group_card(group, lang, false, |item| {
            let mut view = match item {
                Item::Setting(s) => setting_row(s, standards, shown, t, lang),
                Item::Key(k) => key_row(k, standards, error(k.provider), lang),
            };
            view.set_visibility(conditions(item, &values));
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
                (!rest.is_empty()).then(|| {
                    let grid = switch_grid(&rest);
                    let mut part = PartView::new(part.label, part.compact, rest);
                    part.grid = grid;
                    part
                })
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
                help_link: None,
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
                summary: summary(group, &values, t, lang),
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

/// The switch "Infos liefern" (card "TVDB"): the stored state, or
/// the submitted one of a refused form. While it is stored off, the note
/// says that switching it on deletes the other add-ons.
fn serve_meta_switch(stored: bool, shown: &Shown, t: &'static Texts) -> FieldView {
    let mut row = FieldView::blank(SERVE_SERIES_META, t.tvdb_serve_meta, "toggle");
    row.help = Some(t.tvdb_serve_meta_help);
    row.note = (!stored).then_some(t.serve_meta_delete_warning);
    row.checked = switch_shown(SERVE_SERIES_META, stored, shown);
    if let Shown::Submitted(_, errors) = shown {
        row.error = errors.get(SERVE_SERIES_META).cloned();
    }
    let original = if stored { "1" } else { "" };
    row.originals = vec![original.to_owned()];
    row
}

/// The state a switch shows: the submitted one of a refused form, else
/// the stored one.
fn switch_shown(name: &str, stored: bool, shown: &Shown) -> bool {
    match shown {
        Shown::Submitted(submitted, _) if submitted.has(name) => {
            submitted.inputs(name).contains(&"1")
        }
        _ => stored,
    }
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
            let mut row = FieldView::blank(name, label, "secret");
            row.maxlen = schema::CREDENTIAL_MAX_CHARS;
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
        help_link: None,
        keys: fields,
        test: Some(GroupTest {
            url: TVDB_TEST_PATH,
            result: "tvdb-test-result",
            hint: Some(t.tvdb_test_hint),
        }),
    }
}

/// Trakt's row on the tab "Zugänge": the client id for reading lists
/// (write-only, "nur Tivio") and the connection test.
fn trakt_row(state: &KeyState, shown: &Shown, t: &'static Texts) -> AccessRow {
    let mut field = FieldView::blank(TRAKT_CLIENT_ID, t.trakt_client_id, "secret");
    field.maxlen = schema::CREDENTIAL_MAX_CHARS;
    field.secret_stored = *state != KeyState::Missing;
    field.secret_unreadable = *state == KeyState::Unreadable;
    field.unreadable_hint = Some(t.trakt_unreadable_hint);
    if let KeyState::Present(plain) = state {
        field.secret_hint_tail = key_tail(plain);
    }
    if let Shown::Submitted(_, errors) = shown {
        field.error = errors.get(TRAKT_CLIENT_ID).cloned();
    }
    AccessRow {
        label: "Trakt (Listen)",
        logo: Some(TRAKT_LOGO),
        icon: None,
        image: None,
        monogram: None,
        usage: t.tvdb_tivio_only,
        badge: None,
        help: Some(t.trakt_help),
        help_link: Some((TRAKT_APPS_URL, t.trakt_link)),
        keys: vec![field],
        test: Some(GroupTest {
            url: TRAKT_TEST_PATH,
            result: "trakt-test-result",
            hint: Some(t.tvdb_test_hint),
        }),
    }
}

/// The folding cards TVDB ("Infos liefern") and OpenSubtitles ("Untertitel
/// liefern" with its languages) on the tab "Einstellungen": Tivio's own
/// switches, built like the cards of the integrations (stored states; a
/// refused form shows what it held and opens its card).
fn serve_cards(
    serve_meta: bool,
    serve_subtitles: bool,
    languages: &[String],
    shown: &Shown,
    t: &'static Texts,
) -> Vec<StandardCard> {
    let meta = serve_meta_switch(serve_meta, shown, t);
    let meta_open = meta.error.is_some();
    let meta_on = meta.checked;
    let [switch, picker] = subtitle_fields(serve_subtitles, languages, shown, t);
    let subtitles_open = switch.error.is_some() || picker.error.is_some();
    let subtitles_summary = if switch.checked {
        let names: Vec<&str> = picker
            .options
            .iter()
            .filter(|o| o.checked)
            .map(|o| o.label.as_str())
            .collect();
        subtitle_summary(&names, t)
    } else {
        t.integrations_summary_off.to_owned()
    };
    vec![
        StandardCard {
            label: "TVDB",
            logo: Some(own_ids(TVDB_LOGO)),
            icon: None,
            image: None,
            monogram: None,
            parts: vec![PartView::new(None, false, vec![meta])],
            summary: if meta_on {
                t.integrations_summary_on
            } else {
                t.integrations_summary_off
            }
            .to_owned(),
            open: meta_open,
        },
        StandardCard {
            label: "OpenSubtitles",
            logo: None,
            icon: Some(OPENSUBTITLES_ICON),
            image: None,
            monogram: None,
            parts: vec![PartView::new(None, false, vec![switch, picker])],
            summary: subtitles_summary,
            open: subtitles_open,
        },
    ]
}

/// "an · Deutsch, English": the chosen languages of the card
/// OpenSubtitles, at most three names, then "+N" (`integrations.js` builds
/// it the same way).
fn subtitle_summary(names: &[&str], t: &'static Texts) -> String {
    let mut text = t.integrations_summary_on.to_owned();
    if names.is_empty() {
        return text;
    }
    text.push_str(" · ");
    text.push_str(&names[..names.len().min(3)].join(", "));
    if names.len() > 3 {
        text.push_str(&format!(" +{}", names.len() - 3));
    }
    text
}

/// Tivio's switch "Untertitel liefern" (from the public add-on
/// OpenSubtitles v3, which needs no key) and the choice of languages
/// (`languages`: ISO 639-1 codes stored).
fn subtitle_fields(
    serve: bool,
    languages: &[String],
    shown: &Shown,
    t: &'static Texts,
) -> [FieldView; 2] {
    let mut switch = FieldView::blank(SERVE_SUBTITLES, t.serve_subtitles, "toggle");
    switch.help = Some(t.serve_subtitles_help);
    switch.checked = switch_shown(SERVE_SUBTITLES, serve, shown);
    switch.originals = vec![if serve { "1" } else { "" }.to_owned()];

    let chosen: Vec<&str> = match shown {
        Shown::Submitted(submitted, _) if submitted.has(SUBTITLE_LANGUAGES) => {
            submitted.inputs(SUBTITLE_LANGUAGES)
        }
        _ => languages.iter().map(String::as_str).collect(),
    };
    let stored: Vec<&str> = languages.iter().map(String::as_str).collect();
    let mut picker = FieldView::blank(SUBTITLE_LANGUAGES, t.subtitle_languages, "checkboxes");
    picker.help = Some(t.subtitle_languages_help);
    picker.wide = true;
    picker.options = subtitles::LANGUAGES
        .iter()
        .map(|(code, name, _)| OptionView {
            id: format!("{}-{code}", picker.id),
            value: (*code).to_owned(),
            label: (*name).to_owned(),
            help: None,
            color: None,
            checked: chosen.contains(code),
            hidden: false,
        })
        .collect();
    picker.originals = stored
        .iter()
        .filter(|code| subtitles::is_language(code))
        .map(|code| (*code).to_owned())
        .collect();
    if let Shown::Submitted(_, errors) = shown {
        picker.error = errors.get(SUBTITLE_LANGUAGES).cloned();
    }
    [switch, picker]
}

/// The subtitle languages stored, as the page knows them: only those Root
/// can choose, in the page's order.
fn known_languages(stored: &[String]) -> Vec<String> {
    subtitles::LANGUAGES
        .iter()
        .filter(|(code, _, _)| stored.iter().any(|s| s == code))
        .map(|(code, _, _)| (*code).to_owned())
        .collect()
}

/// The submitted value of `name` (trimmed), `None` when the form did not
/// hold it.
fn submitted_code(submitted: &Submitted, name: &str) -> Option<String> {
    submitted.has(name).then(|| {
        submitted
            .inputs(name)
            .first()
            .map_or_else(String::new, |v| v.trim().to_owned())
    })
}

/// A choice list of the card "Land und Sprache": `options` (code, label),
/// the stored code (kept as an option of its own when the list lacks it, as
/// is a refused submitted one) and what the form shows.
fn locale_select(
    name: &str,
    label: &'static str,
    help: &'static str,
    options: &[(String, String)],
    stored: &str,
    shown: &Shown,
) -> FieldView {
    let chosen = match shown {
        Shown::Submitted(submitted, _) => submitted_code(submitted, name)
            .map(|c| c.chars().take(MAX_CODE_SHOWN).collect::<String>()),
        Shown::Stored => None,
    }
    .unwrap_or_else(|| stored.to_owned());
    let mut options = options.to_vec();
    for code in [stored, chosen.as_str()] {
        if !options.iter().any(|(c, _)| c == code) {
            options.insert(0, (code.to_owned(), code.to_owned()));
        }
    }
    let mut field = FieldView::blank(name, label, "select");
    field.help = Some(help);
    field.options = options
        .into_iter()
        .map(|(code, label)| OptionView {
            id: format!("{}-{code}", field.id),
            checked: code == chosen,
            value: code,
            label,
            help: None,
            color: None,
            hidden: false,
        })
        .collect();
    field.originals = vec![stored.to_owned()];
    if let Shown::Submitted(_, errors) = shown {
        field.error = errors.get(name).cloned();
    }
    field
}

/// The card "Land und Sprache" (first on the tab "Einstellungen"): the
/// server's country and content language ([`locale`]), chosen from TMDB's
/// lists (else the short fixed ones, with a note). Closed it shows both
/// names ("Deutschland · Deutsch (Deutschland) – de-DE"), as
/// `integrations.js` builds it from the chosen options.
fn locale_card(
    stored: &Locale,
    choices: &Choices,
    shown: &Shown,
    t: &'static Texts,
) -> StandardCard {
    let mut country = locale_select(
        COUNTRY,
        t.locale_country,
        t.locale_country_help,
        &choices.countries,
        &stored.country,
        shown,
    );
    if !choices.from_tmdb {
        country.note = Some(t.locale_fallback_note);
    }
    let language = locale_select(
        CONTENT_LANGUAGE,
        t.locale_language,
        t.locale_language_help,
        &choices.languages,
        &stored.language,
        shown,
    );
    let chosen = |f: &FieldView| {
        f.options
            .iter()
            .find(|o| o.checked)
            .map(|o| o.label.clone())
            .unwrap_or_default()
    };
    let summary = format!("{} · {}", chosen(&country), chosen(&language));
    StandardCard {
        label: t.locale_title,
        logo: None,
        icon: Some(LOCALE_ICON),
        image: None,
        monogram: None,
        open: country.error.is_some() || language.error.is_some(),
        parts: vec![PartView::new(None, false, vec![country, language])],
        summary,
    }
}

// ---------------------------------------------------------------------------
// Differences
// ---------------------------------------------------------------------------

/// One profile set differently right now: a row of the table per
/// integration.
struct DeviationRow {
    account: String,
    profile: String,
    lines: Vec<DeviationLine>,
    /// The id of its confirmation dialog.
    dialog: String,
}

/// The differing values of a profile in one integration.
struct DeviationLine {
    integration: &'static str,
    /// The labels of its differing values, joined.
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

/// The profiles set differently right now, each with the integrations it
/// differs in (in the order of the groups), and the confirmation dialogs.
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
    /// Tab "Einstellungen": the standards of the integrations.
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
    /// The form name of "Infos liefern" and whether it is stored on:
    /// `settings-form.js` asks before a save switches it on.
    confirm_switch: String,
    confirm_was_on: bool,
    /// The no-script confirmation step of switching it on (the submitted
    /// form is shown again with this question and `confirmed=1`).
    confirm_info: bool,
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
    /// Not from the query: the save waits for the question before
    /// "Infos liefern" goes on (no-script step).
    #[serde(skip)]
    confirm_info: bool,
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
    let trakt = match tivio_keys::get(&state.db, secret, TRAKT_CLIENT_ID).await {
        Ok(state) => state,
        Err(e) => return internal(lang, e),
    };
    let (mut access, standard_cards) = sections(&standards, shown, t, lang);
    access.push(tvdb_row(&tvdb, shown, t));
    access.push(trakt_row(&trakt, shown, t));
    let serve_meta = tivio_settings::enabled(&state.db, SERVE_SERIES_META).await;
    let serve_subtitles = tivio_settings::enabled(&state.db, SERVE_SUBTITLES).await;
    let languages = tivio_settings::subtitle_languages(&state.db).await;
    // TMDB first, then Tivio's own cards (TVDB, OpenSubtitles), then the rest.
    let mut cards = standard_cards;
    let at = cards
        .iter()
        .position(|c| c.label == "TMDB")
        .map_or(0, |i| i + 1);
    cards.splice(
        at..at,
        serve_cards(serve_meta, serve_subtitles, &languages, shown, t),
    );
    // "Land und Sprache" first.
    let stored_locale = locale::stored(state).await;
    let choices = locale::choices(state, lang).await;
    cards.insert(0, locale_card(&stored_locale, &choices, shown, t));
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
        confirm_switch: format!("f:{SERVE_SERIES_META}"),
        confirm_was_on: serve_meta,
        confirm_info: outcome.confirm_info,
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
    // The answer to the question before "Infos liefern" goes on.
    let confirmed = form.iter().any(|(n, v)| n == "confirmed" && v == "1");
    let submitted = Submitted::read(form);
    let standards = match store::load(&state.db, secret).await {
        Ok(standards) => standards,
        Err(e) => return internal(lang, e),
    };
    let tvdb = match tvdb_states(&state).await {
        Ok(states) => states,
        Err(e) => return internal(lang, e),
    };
    let trakt = match tivio_keys::get(&state.db, secret, TRAKT_CLIENT_ID).await {
        Ok(state) => state,
        Err(e) => return internal(lang, e),
    };
    let mut values: Vec<(String, Option<Value>)> = Vec::new();
    let mut keys: Vec<(&'static str, &'static str, Option<String>)> = Vec::new();
    // Tivio's own keys (TVDB): name, new value or removal.
    let mut own_keys: Vec<(&'static str, Option<String>)> = Vec::new();
    let mut errors = HashMap::new();
    let submitted_values = form_values(&standards, Some(&submitted));
    for item in items() {
        match item {
            Item::Setting(s) => {
                let field = s.shown_field();
                if !submitted.has(s.id) || field.readonly {
                    continue;
                }
                let inputs = submitted.inputs(s.id);
                let value = match parse_standard(s, &inputs) {
                    Ok(value) => value,
                    Err(e) => {
                        errors.insert(s.id.to_owned(), message(t, lang, &e));
                        continue;
                    }
                };
                // Only what Root changed becomes a standard: the form sends
                // every value back, a setting not set with its default.
                // Without the values the form was rendered with, compare
                // with the value shown now.
                let changed = match submitted.originals(s.id) {
                    Some(originals) => user_changed(field, &inputs, &originals),
                    None => !schema::same(field, &value, &shown_value(s, &standards)),
                };
                // A sub-setting hidden in the submitted form (its main
                // switch off) is not saved, whatever it holds.
                let shown = visibility(&conditions(item, &submitted_values)).0;
                if shown && changed && standards.value(s.id) != Some(&value) {
                    values.push((s.id.to_owned(), Some(value)));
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
    let own_stored = TVDB_KEYS
        .into_iter()
        .zip(&tvdb)
        .chain(std::iter::once((TRAKT_CLIENT_ID, &trakt)));
    for (name, stored) in own_stored {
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
    // Tivio's own switches: only a change of the stored state is saved.
    let mut own_switches: Vec<(&'static str, bool)> = Vec::new();
    let info_stored = tivio_settings::enabled(&state.db, SERVE_SERIES_META).await;
    let info_now = if submitted.has(SERVE_SERIES_META) {
        submitted.inputs(SERVE_SERIES_META).contains(&"1")
    } else {
        info_stored
    };
    if info_now != info_stored {
        own_switches.push((SERVE_SERIES_META, info_now));
    }
    let subtitles_stored = tivio_settings::enabled(&state.db, SERVE_SUBTITLES).await;
    let subtitles_now = if submitted.has(SERVE_SUBTITLES) {
        submitted.inputs(SERVE_SUBTITLES).contains(&"1")
    } else {
        subtitles_stored
    };
    if subtitles_now != subtitles_stored {
        own_switches.push((SERVE_SUBTITLES, subtitles_now));
    }
    // The chosen languages, in the page's order; only a change is saved.
    let mut new_languages: Option<Vec<String>> = None;
    if submitted.has(SUBTITLE_LANGUAGES) {
        let chosen = submitted.inputs(SUBTITLE_LANGUAGES);
        let now: Vec<String> = subtitles::LANGUAGES
            .iter()
            .filter(|(code, _, _)| chosen.contains(code))
            .map(|(code, _, _)| (*code).to_owned())
            .collect();
        let stored = known_languages(&tivio_settings::subtitle_languages(&state.db).await);
        if now.is_empty() {
            errors.insert(
                SUBTITLE_LANGUAGES.to_owned(),
                t.subtitle_languages_none.to_owned(),
            );
        } else if now != stored {
            new_languages = Some(now);
        }
    }
    // Country and language: only a change is saved, and only one TMDB's
    // list holds. While the fixed list stands in for TMDB's, any
    // well-formed code is accepted (TMDB's list may hold it).
    let stored_locale = locale::stored(&state).await;
    let country_now = submitted_code(&submitted, COUNTRY).filter(|c| *c != stored_locale.country);
    let language_now =
        submitted_code(&submitted, CONTENT_LANGUAGE).filter(|l| *l != stored_locale.language);
    let mut new_country: Option<String> = None;
    let mut new_language: Option<String> = None;
    if country_now.is_some() || language_now.is_some() {
        let choices = locale::choices(&state, lang).await;
        if let Some(country) = country_now {
            if locale::valid_country(&country)
                && (!choices.from_tmdb || choices.has_country(&country))
            {
                new_country = Some(country);
            } else {
                errors.insert(COUNTRY.to_owned(), t.locale_country_invalid.to_owned());
            }
        }
        if let Some(language) = language_now {
            if locale::valid_language(&language)
                && (!choices.from_tmdb || choices.has_language(&language))
            {
                new_language = Some(language);
            } else {
                errors.insert(
                    CONTENT_LANGUAGE.to_owned(),
                    t.locale_language_invalid.to_owned(),
                );
            }
        }
    }
    let locale_changed = new_country.is_some() || new_language.is_some();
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
    // Switching "Infos liefern" on deletes every other add-on of every
    // profile ("Nur das Tivio-Add-on", migrations 35 and 36): only after
    // the question was answered. Unanswered, nothing is saved and the
    // submitted form comes back with the question.
    let delete_addons = info_now && !info_stored;
    if delete_addons && !confirmed {
        let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
        return render(
            &state,
            lang,
            &root,
            StatusCode::OK,
            &shown,
            &Outcome {
                confirm_info: true,
                ..Outcome::default()
            },
            None,
        )
        .await;
    }
    if values.is_empty()
        && keys.is_empty()
        && own_keys.is_empty()
        && own_switches.is_empty()
        && new_languages.is_none()
        && !locale_changed
    {
        return see_other(INTEGRATIONS_PATH);
    }
    let mut details = json!({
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
    if !own_switches.is_empty() || new_languages.is_some() || locale_changed {
        let mut own: serde_json::Map<String, Value> = own_switches
            .iter()
            .map(|(name, on)| ((*name).to_owned(), json!(on)))
            .collect();
        if let Some(languages) = &new_languages {
            own.insert(SUBTITLE_LANGUAGES.to_owned(), json!(languages));
        }
        if let Some(country) = &new_country {
            own.insert(COUNTRY.to_owned(), json!(country));
        }
        if let Some(language) = &new_language {
            own.insert(CONTENT_LANGUAGE.to_owned(), json!(language));
        }
        details["tivio_settings"] = own.into();
    }
    // Values, keys, switches and the audit entry: all or nothing.
    let saved = async {
        let mut tx = state.db.begin().await?;
        store::save_values_in(&mut tx, &values).await?;
        for (provider, field, key) in &keys {
            store::save_key_in(&mut tx, secret, provider, field, key.as_deref()).await?;
        }
        for (name, key) in &own_keys {
            tivio_keys::set_in(&mut tx, secret, name, key.as_deref()).await?;
        }
        for (name, on) in &own_switches {
            tivio_settings::set_in(&mut tx, name, *on).await?;
        }
        if let Some(languages) = &new_languages {
            tivio_settings::set_subtitle_languages_in(&mut tx, languages).await?;
        }
        if let Some(country) = &new_country {
            tivio_settings::set_text_in(&mut tx, COUNTRY, country).await?;
        }
        if let Some(language) = &new_language {
            tivio_settings::set_text_in(&mut tx, CONTENT_LANGUAGE, language).await?;
        }
        if delete_addons {
            let deleted = crate::addon_rows::delete_foreign_in(&mut tx).await?;
            details["addons_deleted"] = json!(deleted);
            // From now on Tivio is the only add-on: every profile gets its
            // row, also one without sources (streams stay empty there).
            let added =
                crate::addon_rows::ensure_all_rows_in(&mut tx, &state.config.public_url).await?;
            details["tivio_addons_added"] = json!(added);
        }
        db::audit(
            &mut *tx,
            &root.actor,
            "integrations.update",
            AUDIT_TARGET,
            details.take(),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    if let Err(e) = saved {
        // An app's sync held the add-on table too long: nothing is saved;
        // the form (still answered) comes back to try again.
        if delete_addons && crate::addon_rows::is_lock_timeout(&e) {
            let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
            return render(
                &state,
                lang,
                &root,
                StatusCode::CONFLICT,
                &shown,
                &Outcome {
                    confirm_info: true,
                    ..Outcome::default()
                },
                Some(t.serve_meta_busy),
            )
            .await;
        }
        return internal(lang, e);
    }
    // A new country or language: the kept values and every catalog list
    // (their cache keys hold neither region nor release status) go.
    if locale_changed {
        locale::forget();
        crate::catalog::forget_all_lists();
    }
    // "Infos liefern" just switched on, and the catalogs with it: the first
    // page of every row and folder is built in the background (paced), the
    // save does not wait for it.
    if delete_addons {
        tokio::spawn(crate::catalog::warm_up(state.clone()));
    }
    // A new key may fix what lists remembered as refused (60 s memo).
    if keys.iter().any(|(provider, _, _)| *provider == "mdblist") {
        lists::forget_failures(ListProvider::Mdblist);
    }
    if own_keys.iter().any(|(name, _)| *name == TRAKT_CLIENT_ID) {
        lists::forget_failures(ListProvider::Trakt);
    }
    // Only Tivio's own keys and switches: nothing to hand out.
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
    if !own_keys.is_empty() || !own_switches.is_empty() || new_languages.is_some() || locale_changed
    {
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
        TvdbError::Unexpected | TvdbError::NotFound => t.tvdb_test_unexpected,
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

/// Tests the saved Trakt client id (never what the form holds): one
/// request for a trending list. Answers the htmx fragment.
async fn trakt_test(State(state): State<AppState>, lang: Lang, Admin(_root): Admin) -> Response {
    let t = lang.texts();
    let answer = |ok: bool, text: &str| {
        Html(layout::render(&TestTemplate {
            ok,
            text: text.to_owned(),
        }))
    };
    let id = match tivio_keys::get(&state.db, &state.config.secret_key, TRAKT_CLIENT_ID).await {
        Ok(KeyState::Present(id)) if !id.trim().is_empty() => id,
        Ok(KeyState::Unreadable) => {
            return answer(false, t.trakt_test_unreadable).into_response();
        }
        Ok(_) => return answer(false, t.trakt_test_no_key).into_response(),
        Err(e) => return internal(lang, e),
    };
    match state.lists.check_trakt(&id).await {
        Ok(()) => answer(true, t.key_test_ok),
        Err(CheckError::Unauthorized) => answer(false, t.trakt_test_unauthorized),
        Err(CheckError::Unreachable) => {
            answer(false, &t.key_test_unreachable.replace("{service}", "Trakt"))
        }
        Err(CheckError::Unexpected) => {
            answer(false, &t.key_test_unexpected.replace("{service}", "Trakt"))
        }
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
        assert_eq!(parse_standard(enabled, &["1"]), Ok(json!(true)));
        assert_eq!(parse_standard(enabled, &[]), Ok(json!(false)));
        // The former "nicht festgelegt" and anything but the checkbox.
        for bad in ["-", "true", "", "ja"] {
            assert_eq!(parse_standard(enabled, &[bad]), Err(InputError::Choice));
        }
        let language = setting("tmdb_language");
        assert_eq!(parse_standard(language, &["de"]), Ok(json!("de")));
        assert_eq!(parse_standard(language, &["-"]), Err(InputError::Choice));
        assert_eq!(
            parse_standard(language, &["xx-nope"]),
            Err(InputError::Choice)
        );
    }

    #[test]
    fn not_set_shows_the_default() {
        let standards = Standards::default();
        assert_eq!(
            shown_value(setting("tmdb_enabled"), &standards),
            json!(false)
        );
        assert_eq!(
            shown_value(setting("tmdb_use_trailers"), &standards),
            json!(true)
        );
        assert_eq!(
            shown_value(setting("tmdb_language"), &standards),
            json!("en")
        );
        // Only on TV: TV's default.
        assert_eq!(
            shown_value(setting("tmdb_enrich_continue_watching"), &standards),
            json!(true)
        );
    }

    #[test]
    fn sub_settings_follow_the_switch() {
        let trailers = items()
            .find(|i| matches!(i, Item::Setting(s) if s.id == "tmdb_use_trailers"))
            .unwrap();
        let shown = |enabled: Value| {
            let values = HashMap::from([("tmdb_enabled", enabled)]);
            visibility(&conditions(trailers, &values))
        };
        let (on, rule) = shown(json!(true));
        assert!(on);
        assert!(!shown(json!(false)).0);
        // One live condition, no alternative for "not set".
        let rule: Value = serde_json::from_str(&rule.unwrap()).unwrap();
        assert_eq!(
            rule,
            json!([[{"name": "tmdb_enabled", "op": "truthy", "value": null}]])
        );
    }

    #[test]
    fn switch_parts_are_grids() {
        let t = Lang::De.texts();
        let (_, cards) = sections(&Standards::default(), &Shown::Stored, t, Lang::De);
        let grids = |label: &str| -> Vec<(Option<&str>, bool)> {
            cards
                .iter()
                .find(|c| c.label == label)
                .unwrap()
                .parts
                .iter()
                .map(|p| (p.label, p.grid))
                .collect()
        };
        assert_eq!(
            grids("TMDB"),
            [
                (Some("Allgemein"), false),
                (Some("Was TMDB liefert"), true),
                (Some("Nur auf einem Gerät"), true),
            ]
        );
        assert_eq!(
            grids("MDBList"),
            [
                (Some("Allgemein"), false),
                (Some("Welche Bewertungen"), true)
            ]
        );
        assert!(grids("Anime Skip").iter().all(|(_, grid)| !grid));
    }

    #[test]
    fn summaries_name_switch_and_language() {
        let group = |label: &str| {
            groups()
                .iter()
                .find(|g| g.label(Lang::De) == label)
                .unwrap()
        };
        let standards = Standards::default();
        let mut values: HashMap<&str, Value> = items()
            .filter_map(|item| match item {
                Item::Setting(s) => Some((s.id, shown_value(s, &standards))),
                Item::Key(_) => None,
            })
            .collect();
        let tmdb = group("TMDB");
        let (de, en) = (Lang::De.texts(), Lang::En.texts());
        // Nothing set: the defaults.
        assert_eq!(summary(tmdb, &values, de, Lang::De), "aus");
        assert_eq!(summary(tmdb, &values, en, Lang::En), "off");
        values.insert("tmdb_enabled", json!(true));
        assert_eq!(summary(tmdb, &values, de, Lang::De), "an · Englisch");
        values.insert("tmdb_language", json!("de"));
        values.insert("tmdb_use_trailers", json!(false));
        assert_eq!(summary(tmdb, &values, de, Lang::De), "an · Deutsch");
        assert_eq!(summary(tmdb, &values, en, Lang::En), "on · German");
        // Switched off: the language does not matter.
        values.insert("tmdb_enabled", json!(false));
        assert_eq!(summary(tmdb, &values, de, Lang::De), "aus");
        values.insert("animeskip_enabled", json!(true));
        assert_eq!(summary(group("Anime Skip"), &values, de, Lang::De), "an");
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
    fn switches_and_lists_as_on_the_settings_pages() {
        let t = Lang::De.texts();
        let standards = Standards::default();
        let shown = Shown::Stored;
        let row = setting_row(setting("tmdb_enabled"), &standards, &shown, t, Lang::De);
        assert_eq!(row.widget, "toggle");
        assert!(!row.checked);
        assert_eq!(row.originals, [""]);
        let row = setting_row(
            setting("tmdb_use_trailers"),
            &standards,
            &shown,
            t,
            Lang::De,
        );
        assert_eq!(row.widget, "toggle");
        assert!(row.checked);
        assert_eq!(row.originals, ["1"]);
        // A choice: the list of its values only, the default chosen.
        let row = setting_row(setting("tmdb_language"), &standards, &shown, t, Lang::De);
        assert_eq!(row.widget, "select");
        assert!(row.options.iter().all(|o| o.value != "-"));
        assert!(row.options.iter().all(|o| o.label != "App entscheidet"));
        let chosen: Vec<&str> = row
            .options
            .iter()
            .filter(|o| o.checked)
            .map(|o| o.value.as_str())
            .collect();
        assert_eq!(chosen, ["en"]);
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
            confirm_info: false,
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
