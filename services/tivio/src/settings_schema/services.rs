//! Which settings Tivio edits for TV and mobile at once (`services.json`):
//! access keys and settings by path in `tv.json` / `mobile.json`, grouped
//! under "Integrationen" (Root's standards, `/manage/verwaltung/integrationen`)
//! and "Tracking" (the account's Tracking page, `/manage/tracking`).
//!
//! These settings, and everything about Debrid, are no longer shown on the
//! TV and mobile settings pages ([`moved`], [`hidden_category`]).
//!
//! Presentation, per item: `subheading_de`/`subheading_en` starts a
//! subsection of the group with that heading; `"display": "compact"` shows
//! an on/off setting as a tick tile (several sit side by side);
//! `visible_when` (`[{id, op, value}]`, on other settings of the page by
//! their `id`) shows it only while those settings match, like the
//! conditions of `tv.json` / `mobile.json`, which apply as well.
//!
//! Per group: `logo` names the provider's official logo in `assets/logos`
//! (shown instead of the name, which stays for screen readers), `icon` a
//! small symbol there shown before the name (Simple Icons, CC0), `image` a
//! logo file there served as is and shown before the name (as an `<img>`,
//! so the artwork stays unchanged), or `monogram` gives the letters of a
//! neutral badge before the name, for providers without a logo that may be
//! used. Exactly one is required; origin and terms of the files in the
//! repository's NOTICE (not in the UI). `help_de`/`help_en`: a quiet line
//! below the heading (none at present; TMDB's attribution is in the README
//! and NOTICE).

use std::collections::HashSet;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use super::{Choice, CondOp, Credential, Field, Kind, Platform, Widget, coerce, scalar_text};
use crate::i18n::Lang;

/// A section of `services.json`: the page it is edited on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Integrations,
    Tracking,
}

impl Section {
    /// URL value (`?kategorie=`).
    pub fn id(self) -> &'static str {
        match self {
            Section::Integrations => "integrationen",
            Section::Tracking => "tracking",
        }
    }
}

/// A setting kept in step on both devices.
#[derive(Debug)]
pub struct ServiceSetting {
    pub id: &'static str,
    pub tv: Option<&'static Field>,
    pub mobile: Option<&'static Field>,
    pub values: Vec<(Value, Value)>,
    pub look: Look,
    /// Shown only while these other settings of the page match.
    pub visible_when: Vec<ServiceCondition>,
}

/// An access key (provider credential).
#[derive(Debug)]
pub struct ServiceKey {
    pub provider: &'static str,
    pub tmdb_note: bool,
    pub look: Look,
}

/// How an item is presented.
#[derive(Debug, Default)]
pub struct Look {
    /// Starts a subsection with this heading (German, English).
    pub subheading: Option<(&'static str, &'static str)>,
    /// A tick tile instead of a row (on/off settings only).
    pub compact: bool,
}

/// A condition on another setting of `services.json` (its `id`), in the
/// form of its [`ServiceSetting::shown_field`].
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceCondition {
    pub id: String,
    pub op: CondOp,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug)]
pub enum Item {
    Setting(ServiceSetting),
    Key(ServiceKey),
}

#[derive(Debug)]
pub struct ServiceGroup {
    pub label_de: &'static str,
    pub label_en: &'static str,
    /// A quiet line below the heading, both languages or none.
    pub help: Option<(&'static str, &'static str)>,
    pub mark: Mark,
    pub items: Vec<Item>,
}

/// How a group's card shows its provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// The official logo: inline SVG markup (`aria-hidden`, colours either
    /// fixed or `currentColor`).
    Logo(&'static str),
    /// A symbol before the name: inline SVG markup in `currentColor`.
    Icon(&'static str),
    /// A logo file in `assets/logos` (served as a static asset, shown as a
    /// decorative `<img>` before the name).
    Image(&'static str),
    /// A neutral badge with these letters, before the name.
    Monogram(&'static str),
}

/// The logos in `assets/logos`, inlined so they follow the text colour and
/// nothing is loaded from the provider at runtime.
fn logo(name: &str) -> &'static str {
    match name {
        "tmdb" => include_str!("../../assets/logos/tmdb.svg"),
        "trakt" => include_str!("../../assets/logos/trakt.svg"),
        "mdblist" => include_str!("../../assets/logos/mdblist.svg"),
        other => panic!("services.json: unknown logo {other}"),
    }
}

impl Item {
    pub fn look(&self) -> &Look {
        match self {
            Item::Setting(s) => &s.look,
            Item::Key(k) => &k.look,
        }
    }
}

impl Look {
    pub fn subheading(&self, lang: Lang) -> Option<&'static str> {
        self.subheading.map(|(de, en)| match lang {
            Lang::De => de,
            Lang::En => en,
        })
    }
}

impl ServiceSetting {
    /// The field on `platform` (`None`: that device does not know it).
    pub fn field(&self, platform: Platform) -> Option<&'static Field> {
        match platform {
            Platform::Tv => self.tv,
            Platform::Mobile => self.mobile,
        }
    }

    /// The field whose value, label and choices are shown: the mobile one,
    /// or the TV one when mobile does not know the setting.
    pub fn shown_field(&self) -> &'static Field {
        self.mobile
            .or(self.tv)
            .expect("a service setting has at least one field")
    }

    /// The device the shown value is read from (see [`Self::shown_field`]).
    pub fn shown_platform(&self) -> Platform {
        if self.mobile.is_some() {
            Platform::Mobile
        } else {
            Platform::Tv
        }
    }

    /// The choices offered: those of [`Self::shown_field`]; for a language
    /// list the union of both devices' lists (mobile order first).
    pub fn choices(&self) -> Vec<Choice> {
        let shown = self.shown_field();
        let mut out = shown.options.clone();
        if let (Some(tv), Some(_)) = (self.tv, self.mobile)
            && is_language(shown)
        {
            for choice in &tv.options {
                if !out.iter().any(|o| o.form_value() == choice.form_value()) {
                    out.push(choice.clone());
                }
            }
        }
        out
    }
}

impl ServiceKey {
    /// The credential definition on `platform` (`None`: that device has no
    /// such key, e.g. IntroDB on TV).
    pub fn credential(&self, platform: Platform) -> Option<&'static Credential> {
        platform
            .schema()
            .credentials
            .iter()
            .find(|c| c.provider == self.provider)
    }
}

impl ServiceGroup {
    pub fn label(&self, lang: Lang) -> &'static str {
        match lang {
            Lang::De => self.label_de,
            Lang::En => self.label_en,
        }
    }

    pub fn help(&self, lang: Lang) -> Option<&'static str> {
        self.help.map(|(de, en)| match lang {
            Lang::De => de,
            Lang::En => en,
        })
    }
}

/// `services.json` as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile<'a> {
    #[serde(borrow)]
    sections: Vec<RawSection<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSection<'a> {
    id: &'a str,
    #[serde(borrow)]
    groups: Vec<RawGroup<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGroup<'a> {
    label_de: &'a str,
    label_en: &'a str,
    #[serde(borrow, default)]
    help_de: Option<&'a str>,
    #[serde(borrow, default)]
    help_en: Option<&'a str>,
    #[serde(borrow, default)]
    logo: Option<&'a str>,
    #[serde(borrow, default)]
    icon: Option<&'a str>,
    #[serde(borrow, default)]
    image: Option<&'a str>,
    #[serde(borrow, default)]
    monogram: Option<&'a str>,
    #[serde(borrow)]
    items: Vec<RawItem<'a>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawItem<'a> {
    Key(#[serde(borrow)] RawKey<'a>),
    Setting(#[serde(borrow)] RawSetting<'a>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKey<'a> {
    key: &'a str,
    #[serde(default)]
    tmdb_note: bool,
    #[serde(borrow, default)]
    subheading_de: Option<&'a str>,
    #[serde(borrow, default)]
    subheading_en: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSetting<'a> {
    id: &'a str,
    #[serde(borrow, default)]
    tv: Option<&'a str>,
    #[serde(borrow, default)]
    mobile: Option<&'a str>,
    /// `[tv value, mobile value]` where the devices differ.
    #[serde(default)]
    values: Vec<(Value, Value)>,
    #[serde(borrow, default)]
    subheading_de: Option<&'a str>,
    #[serde(borrow, default)]
    subheading_en: Option<&'a str>,
    /// `"compact"`: a tick tile.
    #[serde(borrow, default)]
    display: Option<&'a str>,
    #[serde(default)]
    visible_when: Vec<ServiceCondition>,
}

/// Both texts of a subheading or none.
fn subheading(
    de: Option<&'static str>,
    en: Option<&'static str>,
) -> Option<(&'static str, &'static str)> {
    match (de, en) {
        (Some(de), Some(en)) => Some((de, en)),
        (None, None) => None,
        _ => panic!("services.json: a subheading needs subheading_de and subheading_en"),
    }
}

static SECTIONS: LazyLock<Vec<(Section, Vec<ServiceGroup>)>> =
    LazyLock::new(|| load(include_str!("services.json")));

/// Reads `services.json`; a path or provider the schemas do not know is a
/// programming error.
fn load(source: &'static str) -> Vec<(Section, Vec<ServiceGroup>)> {
    let raw: RawFile<'static> = serde_json::from_str(source).expect("services.json is valid");
    let field = |platform: Platform, path: Option<&'static str>| {
        path.map(|path| {
            platform
                .schema()
                .field(path)
                .unwrap_or_else(|| panic!("services.json: unknown {platform:?} path {path}"))
        })
    };
    let sections: Vec<(Section, Vec<ServiceGroup>)> = raw
        .sections
        .into_iter()
        .map(|section| {
            let id = match section.id {
                "integrationen" => Section::Integrations,
                "tracking" => Section::Tracking,
                other => panic!("services.json: unknown section {other}"),
            };
            let groups = section
                .groups
                .into_iter()
                .map(|group| ServiceGroup {
                    label_de: group.label_de,
                    label_en: group.label_en,
                    help: match (group.help_de, group.help_en) {
                        (Some(de), Some(en)) => Some((de, en)),
                        (None, None) => None,
                        _ => panic!("services.json: a help needs help_de and help_en"),
                    },
                    mark: match (group.logo, group.icon, group.image, group.monogram) {
                        (Some(name), None, None, None) => Mark::Logo(logo(name).trim_end()),
                        (None, Some(name), None, None) => Mark::Icon(logo(name).trim_end()),
                        (None, None, Some(file), None) => Mark::Image(file),
                        (None, None, None, Some(letters)) => Mark::Monogram(letters),
                        _ => panic!(
                            "services.json: group {} needs one of logo, icon, image, monogram",
                            group.label_en
                        ),
                    },
                    items: group
                        .items
                        .into_iter()
                        .map(|item| match item {
                            RawItem::Key(key) => {
                                let item = ServiceKey {
                                    provider: key.key,
                                    tmdb_note: key.tmdb_note,
                                    look: Look {
                                        subheading: subheading(
                                            key.subheading_de,
                                            key.subheading_en,
                                        ),
                                        compact: false,
                                    },
                                };
                                assert!(
                                    item.credential(Platform::Tv).is_some()
                                        || item.credential(Platform::Mobile).is_some(),
                                    "services.json: unknown provider {}",
                                    key.key
                                );
                                Item::Key(item)
                            }
                            RawItem::Setting(setting) => {
                                assert!(
                                    setting.tv.is_some() || setting.mobile.is_some(),
                                    "services.json: {} has no field",
                                    setting.id
                                );
                                let compact = match setting.display {
                                    None => false,
                                    Some("compact") => true,
                                    Some(other) => {
                                        panic!("services.json: unknown display {other}")
                                    }
                                };
                                let s = ServiceSetting {
                                    id: setting.id,
                                    tv: field(Platform::Tv, setting.tv),
                                    mobile: field(Platform::Mobile, setting.mobile),
                                    values: setting.values,
                                    look: Look {
                                        subheading: subheading(
                                            setting.subheading_de,
                                            setting.subheading_en,
                                        ),
                                        compact,
                                    },
                                    visible_when: setting.visible_when,
                                };
                                assert!(
                                    !compact
                                        || [s.tv, s.mobile].into_iter().flatten().all(|f| {
                                            f.kind == Kind::Bool && f.widget == Widget::Toggle
                                        }),
                                    "services.json: {} is compact but no switch",
                                    s.id
                                );
                                Item::Setting(s)
                            }
                        })
                        .collect(),
                })
                .collect();
            (id, groups)
        })
        .collect();
    // Conditions name other settings of the same page.
    for (_, groups) in &sections {
        let items = || groups.iter().flat_map(|g| g.items.iter());
        let ids: Vec<&str> = items()
            .filter_map(|i| match i {
                Item::Setting(s) => Some(s.id),
                Item::Key(_) => None,
            })
            .collect();
        for item in items() {
            if let Item::Setting(s) = item {
                for c in &s.visible_when {
                    assert!(
                        ids.contains(&c.id.as_str()) && c.id != s.id,
                        "services.json: {} depends on unknown {}",
                        s.id,
                        c.id
                    );
                }
            }
        }
    }
    sections
}

/// The sections with their groups, in page order.
pub fn sections() -> &'static [(Section, Vec<ServiceGroup>)] {
    &SECTIONS
}

fn items() -> impl Iterator<Item = &'static Item> {
    sections()
        .iter()
        .flat_map(|(_, groups)| groups.iter())
        .flat_map(|g| g.items.iter())
}

/// The access keys of the page (TMDB, MDBList, Anime Skip, IntroDB), in
/// page order.
pub fn keys() -> impl Iterator<Item = &'static ServiceKey> {
    items().filter_map(|i| match i {
        Item::Key(k) => Some(k),
        Item::Setting(_) => None,
    })
}

/// A field offering one of the language lists (`languages.json`).
fn is_language(field: &Field) -> bool {
    field.options_ref.is_some()
}

/// The value to write on `platform` for `shown` (a value of
/// [`ServiceSetting::shown_field`], or of the other device's field), mapped
/// through `values` and put into the form of that device's field.
/// `None`: leave that device unchanged (it does not know the setting, or not
/// the value).
///
/// Choices must be offered on the device. For a language a value it does
/// not offer is shortened to the part before `-` when that is offered
/// (`en-GB` → `en`).
pub fn to_platform(s: &ServiceSetting, p: Platform, shown: &Value) -> Option<Value> {
    let target = s.field(p)?;
    let shown_text = scalar_text(shown);
    let value = s
        .values
        .iter()
        .find_map(|(tv, mobile)| {
            let (from, to) = match p {
                Platform::Tv => (mobile, tv),
                Platform::Mobile => (tv, mobile),
            };
            (scalar_text(from) == shown_text).then(|| to.clone())
        })
        .unwrap_or_else(|| shown.clone());
    if target.kind != Kind::Choice {
        return Some(coerce(target, &value));
    }
    let offered = |text: &str| {
        target
            .options
            .iter()
            .find(|o| o.form_value() == text)
            .map(|o| o.value.clone())
    };
    let text = scalar_text(&value);
    offered(&text).or_else(|| {
        is_language(target)
            .then(|| text.split_once('-'))
            .flatten()
            .and_then(|(base, _)| offered(base))
    })
}

/// The snapshot paths of `platform` that `services.json` edits.
static ON_SERVICES: LazyLock<[HashSet<&'static str>; 2]> = LazyLock::new(|| {
    [
        services_paths(Platform::Tv),
        services_paths(Platform::Mobile),
    ]
});

fn services_paths(platform: Platform) -> HashSet<&'static str> {
    let mut out = HashSet::new();
    for item in items() {
        match item {
            Item::Setting(s) => out.extend(s.field(platform).map(|f| f.path.as_str())),
            Item::Key(k) => out.extend(k.credential(platform).into_iter().flat_map(|c| c.paths())),
        }
    }
    out
}

fn index(p: Platform) -> usize {
    match p {
        Platform::Tv => 0,
        Platform::Mobile => 1,
    }
}

/// Whether `path` of `p`'s snapshot is edited via `services.json`.
pub fn on_services(p: Platform, path: &str) -> bool {
    ON_SERVICES[index(p)].contains(path)
}

/// Whether `path` is edited via `services.json` (or is Debrid, which Tivio no
/// longer offers) and must not appear on the TV/mobile page of `p`.
pub fn moved(p: Platform, path: &str) -> bool {
    path.starts_with("debrid_settings.")
        || on_services(p, path)
        || p.schema()
            .credentials
            .iter()
            .any(|c| c.provider.starts_with("debrid:") && c.paths().any(|q| q == path))
}

/// Whether the category `id` of `p`'s page is left out: every setting in
/// it has moved (TV „Integrationen“; mobile „Integrationen“ and „Trakt“).
pub fn hidden_category(p: Platform, id: &str) -> bool {
    p.schema().category(id).is_some_and(|c| {
        let mut fields = c.groups.iter().flat_map(|g| g.fields.iter()).peekable();
        fields.peek().is_some() && fields.all(|f| moved(p, &f.path))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;

    fn settings() -> impl Iterator<Item = &'static ServiceSetting> {
        sections()
            .iter()
            .flat_map(|(_, groups)| groups.iter())
            .flat_map(|g| g.items.iter())
            .filter_map(|i| match i {
                Item::Setting(s) => Some(s),
                Item::Key(_) => None,
            })
    }

    fn setting(id: &str) -> &'static ServiceSetting {
        settings().find(|s| s.id == id).expect(id)
    }

    #[test]
    fn every_group_shows_its_provider() {
        let marks: Vec<(&str, Mark)> = sections()
            .iter()
            .flat_map(|(_, groups)| groups.iter())
            .map(|g| (g.label_en, g.mark))
            .collect();
        let names: Vec<(&str, &str)> = marks
            .iter()
            .map(|(label, mark)| match mark {
                Mark::Logo(_) => (*label, "logo"),
                Mark::Icon(_) => (*label, "icon"),
                Mark::Image(file) => (*label, *file),
                Mark::Monogram(letters) => (*label, *letters),
            })
            .collect();
        assert_eq!(
            names,
            [
                ("TMDB", "logo"),
                ("MDBList", "icon"),
                ("Anime Skip", "animeskip.svg"),
                ("IntroDB", "ID"),
                ("Trakt", "logo"),
            ]
        );
        // Inline in the page: decorative (the name is read instead), and
        // nothing the Content-Security-Policy blocks or that loads anything.
        for (label, mark) in marks {
            let (svg, class) = match mark {
                Mark::Logo(svg) => (svg, "service-logo"),
                Mark::Icon(svg) => (svg, "service-icon"),
                Mark::Image(_) | Mark::Monogram(_) => continue,
            };
            {
                let start = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" class="{class}" aria-hidden="true" focusable="false" "#
                );
                assert!(svg.starts_with(&start), "{label}");
                assert!(svg.ends_with("</svg>"), "{label}");
                for forbidden in ["<style", "<script", "href", "<title", "<image", "url(http"] {
                    assert!(!svg.contains(forbidden), "{label}: {forbidden}");
                }
            }
        }
    }

    /// TMDB's attribution is in the README and NOTICE, not on the page.
    #[test]
    fn no_card_carries_a_help_line() {
        let groups = sections().iter().flat_map(|(_, g)| g.iter());
        assert!(groups.into_iter().all(|g| g.help.is_none()));
    }

    #[test]
    fn every_path_exists() {
        let ids: Vec<Section> = sections().iter().map(|(s, _)| *s).collect();
        assert_eq!(ids, [Section::Integrations, Section::Tracking]);
        for s in settings() {
            assert!(s.tv.is_some() || s.mobile.is_some(), "{}", s.id);
            if let Some(f) = s.tv {
                assert!(Platform::Tv.schema().field(&f.path).is_some(), "{}", s.id);
            }
            if let Some(f) = s.mobile {
                assert!(
                    Platform::Mobile.schema().field(&f.path).is_some(),
                    "{}",
                    s.id
                );
            }
        }
        for k in keys() {
            assert!(
                [Platform::Tv, Platform::Mobile].iter().any(|p| p
                    .schema()
                    .credentials
                    .iter()
                    .any(|c| c.provider == k.provider)),
                "{}",
                k.provider
            );
        }
        let providers: Vec<&str> = keys().map(|k| k.provider).collect();
        assert_eq!(providers, ["tmdb", "mdblist", "animeskip", "introdb"]);
        assert!(keys().all(|k| k.tmdb_note == (k.provider == "tmdb")));
        assert_eq!(settings().count(), 34);
    }

    #[test]
    fn nothing_is_listed_twice() {
        let mut ids = HashSet::new();
        let mut tv = HashSet::new();
        let mut mobile = HashSet::new();
        for s in settings() {
            assert!(ids.insert(s.id), "{}", s.id);
            if let Some(f) = s.tv {
                assert!(tv.insert(f.path.as_str()), "{}", f.path);
            }
            if let Some(f) = s.mobile {
                assert!(mobile.insert(f.path.as_str()), "{}", f.path);
            }
        }
        let mut providers = HashSet::new();
        assert!(keys().all(|k| providers.insert(k.provider)));
    }

    #[test]
    fn values_map_both_ways() {
        let s = setting("trakt_library_source");
        assert_eq!(s.values, [(json!("NUVIO"), json!("LOCAL"))]);
        assert_eq!(
            to_platform(s, Platform::Tv, &json!("LOCAL")),
            Some(json!("NUVIO"))
        );
        assert_eq!(
            to_platform(s, Platform::Mobile, &json!("LOCAL")),
            Some(json!("LOCAL"))
        );
        assert_eq!(
            to_platform(s, Platform::Tv, &json!("TRAKT")),
            Some(json!("TRAKT"))
        );
        let comments = setting("trakt_comments");
        assert_eq!(
            to_platform(comments, Platform::Tv, &json!(true)),
            Some(json!(true))
        );
        let unaired = setting("trakt_show_unaired_next_up");
        assert_eq!(to_platform(unaired, Platform::Mobile, &json!(true)), None);
        assert_eq!(
            to_platform(unaired, Platform::Tv, &json!(false)),
            Some(json!(false))
        );
    }

    #[test]
    fn language_rule() {
        let s = setting("tmdb_language");
        let to = |p, v: &str| to_platform(s, p, &json!(v));
        assert_eq!(to(Platform::Tv, "en-GB"), Some(json!("en-GB")));
        assert_eq!(to(Platform::Mobile, "en-GB"), Some(json!("en")));
        assert_eq!(to(Platform::Mobile, "none"), Some(json!("none")));
        assert_eq!(to(Platform::Tv, "none"), None);
        assert_eq!(to(Platform::Tv, "de"), Some(json!("de")));
        assert_eq!(to(Platform::Mobile, "de"), Some(json!("de")));
        let offered: Vec<String> = s.choices().iter().map(|c| c.form_value()).collect();
        assert_eq!(offered.first().map(String::as_str), Some("none"));
        assert!(offered.iter().any(|v| v == "en-GB"));
        let unique: HashSet<&String> = offered.iter().collect();
        assert_eq!(unique.len(), offered.len());
        assert_eq!(setting("trakt_days_cap").choices().len(), 7);
    }

    #[test]
    fn days_cap_to_tv() {
        let s = setting("trakt_days_cap");
        assert_eq!(to_platform(s, Platform::Tv, &json!(0)), Some(json!(0)));
        assert_eq!(to_platform(s, Platform::Tv, &json!(90)), Some(json!(90)));
        assert_eq!(to_platform(s, Platform::Mobile, &json!(0)), Some(json!(0)));
    }

    #[test]
    fn tmdb_is_presented_in_parts() {
        let (_, groups) = &sections()[0];
        let tmdb = &groups[0];
        let headings: Vec<&str> = tmdb
            .items
            .iter()
            .filter_map(|i| i.look().subheading(Lang::De))
            .collect();
        assert_eq!(
            headings,
            [
                "Zugang",
                "Allgemein",
                "Was TMDB liefert",
                "Nur auf einem Gerät"
            ]
        );
        let compact: Vec<&str> = settings()
            .filter(|s| s.look.compact)
            .map(|s| s.id)
            .collect();
        assert_eq!(compact.len(), 19);
        assert_eq!(
            compact
                .iter()
                .filter(|id| id.starts_with("tmdb_use_"))
                .count(),
            11
        );
        // The MDBList rating sources, behind the MDBList switch.
        for s in settings().filter(|s| s.id.starts_with("mdblist_") && s.id != "mdblist_enabled") {
            assert!(s.look.compact, "{}", s.id);
            assert!(
                s.visible_when
                    .iter()
                    .any(|c| c.id == "mdblist_enabled" && c.op == CondOp::Truthy),
                "{}",
                s.id
            );
        }
        let mdblist = &groups[1];
        let headings: Vec<&str> = mdblist
            .items
            .iter()
            .filter_map(|i| i.look().subheading(Lang::En))
            .collect();
        assert_eq!(headings, ["Access", "General", "Which ratings"]);
        assert!(!compact.contains(&"tmdb_use_season_posters"));
        for s in settings() {
            let on_tmdb = s
                .visible_when
                .iter()
                .any(|c| c.id == "tmdb_enabled" && c.op == CondOp::Truthy);
            // What TMDB provides and the single-device TMDB settings follow
            // the TMDB switch.
            let tmdb_detail =
                s.id.starts_with("tmdb_") && !["tmdb_enabled", "tmdb_language"].contains(&s.id);
            assert_eq!(on_tmdb, tmdb_detail, "{}", s.id);
        }
        // Every subheading has both languages.
        for item in sections()
            .iter()
            .flat_map(|(_, g)| g.iter())
            .flat_map(|g| g.items.iter())
        {
            assert_eq!(
                item.look().subheading(Lang::De).is_some(),
                item.look().subheading(Lang::En).is_some()
            );
        }
    }

    #[test]
    fn moved_covers_categories() {
        use Platform::{Mobile, Tv};
        assert!(moved(Tv, "debrid_settings.torbox_api_key"));
        assert!(moved(Tv, "debrid_settings.stream_max_results"));
        assert!(moved(Tv, "animeskip_settings.animeskip_client_id"));
        assert!(moved(Tv, "tmdb_settings.tmdb_modern_home_enabled"));
        assert!(moved(Mobile, "player_settings.animeskip_enabled"));
        assert!(moved(Mobile, "player_settings.animeskip_client_id"));
        assert!(moved(Mobile, "player_settings.introdb_api_key"));
        assert!(moved(Mobile, "tmdb_settings.tmdb_api_key"));
        assert!(!moved(Mobile, "player_settings.skip_intro_enabled"));
        assert!(!moved(Tv, "player_settings.skip_intro_enabled"));
        // Only the device's own paths count.
        assert!(!moved(Mobile, "tmdb_settings.tmdb_modern_home_enabled"));
        assert!(hidden_category(Tv, "integrationen"));
        assert!(hidden_category(Mobile, "integrationen"));
        assert!(hidden_category(Mobile, "trakt"));
        let hidden = |p: Platform| {
            p.schema()
                .categories
                .iter()
                .filter(|c| hidden_category(p, &c.id))
                .count()
        };
        assert_eq!(hidden(Tv), 1);
        assert_eq!(hidden(Mobile), 2);
        // Every field of a hidden category has moved.
        for p in [Tv, Mobile] {
            for c in p
                .schema()
                .categories
                .iter()
                .filter(|c| hidden_category(p, &c.id))
            {
                for g in &c.groups {
                    assert!(g.fields.iter().all(|f| moved(p, &f.path)), "{}", c.id);
                }
            }
        }
    }
}
