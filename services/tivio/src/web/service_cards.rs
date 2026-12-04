//! What the pages built from `services.json` share
//! ([`crate::settings_schema::services`]): the Tracking page
//! ([`super::tracking`]) and Root's integrations
//! ([`super::admin_integrations`]) show its groups as cards
//! ([`group_card`]) with the same visibility rules ([`item_conditions`]);
//! the access keys' definitions ([`key_definition`]) and stored values
//! ([`stored_key`]) serve Root's page and copying profiles.

use serde_json::{Value, json};

use super::settings::{Cond, FieldView, GroupView, PartView};
use crate::i18n::Lang;
use crate::settings_schema::services::{
    self, Item, Mark, ServiceGroup, ServiceKey, ServiceSetting,
};
use crate::settings_schema::{self as schema, CondOp, Credential, Field, Platform};

/// Mobile first, then TV: the order of writes and the device whose
/// definition a key's input follows.
pub(super) const DEVICES: [Platform; 2] = [Platform::Mobile, Platform::Tv];

fn items() -> impl Iterator<Item = &'static Item> {
    services::sections()
        .iter()
        .flat_map(|(_, groups)| groups.iter())
        .flat_map(|g| g.items.iter())
}

/// The setting shown under the form name `id`.
fn setting(id: &str) -> Option<&'static ServiceSetting> {
    items().find_map(|i| match i {
        Item::Setting(s) if s.id == id => Some(s),
        _ => None,
    })
}

/// The setting whose field on `platform` has `path`.
fn setting_at(platform: Platform, path: &str) -> Option<&'static ServiceSetting> {
    items().find_map(|i| match i {
        Item::Setting(s) if s.field(platform).is_some_and(|f| f.path == path) => Some(s),
        _ => None,
    })
}

/// The non-empty value of `field` in the credential row of `provider`
/// (`sync_pull_provider_credentials` rows). Never logged.
pub(super) fn stored_key(rows: &Value, provider: &str, field: &str) -> Option<String> {
    rows.as_array()?
        .iter()
        .find(|row| {
            row.get("provider")
                .and_then(Value::as_str)
                .is_some_and(|p| p.trim().eq_ignore_ascii_case(provider))
        })?
        .get("credential_json")?
        .get(field)?
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// The credential of `key` and the field its input is shown as: mobile's
/// definition, TV's when mobile has none.
pub(super) fn key_definition(key: &ServiceKey) -> (&'static Credential, &'static Field) {
    DEVICES
        .iter()
        .find_map(|p| {
            let credential = key.credential(*p)?;
            Some((credential, p.schema().field(&credential.path)?))
        })
        .expect("services.json: every key has a field on one device")
}

/// The conditions of `item`, one alternative per device that knows it:
/// those of `services.json` and those of the device's field. `on` makes the
/// condition on a setting of the page (`op`, `value` in the form of its
/// [`ServiceSetting::shown_field`]), `elsewhere` one on a device path no
/// setting of `services.json` has.
pub(super) fn item_conditions(
    item: &Item,
    on: impl Fn(&'static ServiceSetting, CondOp, Option<String>) -> Cond,
    elsewhere: impl Fn(Platform, &schema::Condition) -> Cond,
) -> Vec<Vec<Cond>> {
    let own: Vec<Cond> = match item {
        Item::Setting(s) => s
            .visible_when
            .iter()
            .filter_map(|c| setting(&c.id).map(|t| on(t, c.op, c.value.clone())))
            .collect(),
        Item::Key(_) => Vec::new(),
    };
    let fields = DEVICES.iter().filter_map(|p| {
        let field = match item {
            Item::Setting(s) => s.field(*p),
            Item::Key(k) => k.credential(*p).and_then(|c| p.schema().field(&c.path)),
        };
        field.map(|f| (*p, f))
    });
    fields
        .map(|(p, field)| {
            let mut all = own.clone();
            for c in &field.visible_when {
                all.push(match setting_at(p, &c.path) {
                    Some(t) => {
                        // The form shows `t` as its shown field: compare
                        // with the value in that form.
                        let value = match &c.value {
                            Some(v) if p != t.shown_platform() => Some(
                                services::to_platform(t, t.shown_platform(), &json!(v))
                                    .map_or_else(|| v.clone(), |x| schema::scalar_text(&x)),
                            ),
                            other => other.clone(),
                        };
                        on(t, c.op, value)
                    }
                    None => elsewhere(p, c),
                });
            }
            all
        })
        .collect()
}

/// A group as a card: subsections start at an item with a subheading and
/// where tick tiles begin or end. `row` gives the view of an item, its
/// visibility set; with `tiles`, on/off settings marked compact are tick
/// tiles (Root's page passes `false` for now; kept as a parameter because
/// it may get tiles too).
pub(super) fn group_card(
    group: &'static ServiceGroup,
    lang: Lang,
    tiles: bool,
    mut row: impl FnMut(&'static Item) -> FieldView,
) -> GroupView {
    let mut parts = Vec::new();
    let mut part: Option<(Option<&'static str>, bool, Vec<FieldView>)> = None;
    for item in &group.items {
        let look = item.look();
        let compact = tiles && look.compact;
        let mut view = row(item);
        view.compact = compact;
        let heading = look.subheading(lang);
        let continues = heading.is_none()
            && part
                .as_ref()
                .is_some_and(|(_, part_compact, _)| *part_compact == compact);
        match &mut part {
            Some((_, _, fields)) if continues => fields.push(view),
            _ => {
                if let Some((label, compact, fields)) = part.take() {
                    parts.push(PartView::new(label, compact, fields));
                }
                part = Some((heading, compact, vec![view]));
            }
        }
    }
    if let Some((label, compact, fields)) = part {
        parts.push(PartView::new(label, compact, fields));
    }
    let mut view = GroupView::new(group.label(lang), group.help(lang), parts);
    match group.mark {
        Mark::Logo(svg) => view.logo = Some(svg),
        Mark::Icon(svg) => view.icon = Some(svg),
        Mark::Image(file) => {
            view.image = Some(format!(
                "{}/logos/{file}?v={}",
                super::STATIC_PREFIX,
                super::asset_version()
            ));
        }
        Mark::Monogram(letters) => view.monogram = Some(letters),
    }
    view
}
