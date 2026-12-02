//! The Nuvio TV and mobile settings as data: which settings the Nuvio
//! account dashboard edits in a profile's settings snapshot
//! (`profile_settings_blobs.settings_json`), with their types, allowed
//! values, defaults, categories and German/English texts.
//!
//! The definitions in `tv.json` and `mobile.json` were taken from the field
//! lists in the dashboard's own JavaScript (what it edits is exactly what is
//! defined here) and checked against the clients' sources (NuvioTV,
//! NuvioMobile). `languages.json` holds the dashboard's language list.
//!
//! The snapshot is `{"version": n, "features": {feature: …}}`. Depending on
//! the feature, a setting is stored as
//! - [`Storage::Typed`]: `features.<feature>.<key> = {"type": …, "value": …}`
//!   (TV everywhere, most mobile features),
//! - [`Storage::Raw`]: `features.<feature>.<key> = value`
//!   (mobile `notifications_settings`),
//! - [`Storage::Payload`]: `features.<feature>` is a JSON object serialized
//!   into a string, the setting is one of its keys (mobile `*_payload`).
//!
//! Writing changes only the given settings in the snapshot (see
//! [`apply`]); everything else, including keys Tivio does not know, stays
//! as it was.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::i18n::Lang;

pub mod services;

/// Which snapshot: the Android TV app's or the mobile apps'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Tv,
    Mobile,
}

impl Platform {
    /// `p_platform` of the settings RPCs.
    pub fn rpc_name(self) -> &'static str {
        match self {
            Platform::Tv => "tv",
            Platform::Mobile => "mobile",
        }
    }

    pub fn schema(self) -> &'static Schema {
        match self {
            Platform::Tv => &TV,
            Platform::Mobile => &MOBILE,
        }
    }
}

static TV: LazyLock<Schema> = LazyLock::new(|| load(include_str!("tv.json")));
static MOBILE: LazyLock<Schema> = LazyLock::new(|| load(include_str!("mobile.json")));

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Languages {
    languages: Vec<Choice>,
    languages_tmdb: Vec<Choice>,
    audio_specials: Vec<Choice>,
}

fn load(source: &str) -> Schema {
    let mut schema: Schema = serde_json::from_str(source).expect("settings schema is valid");
    let languages: Languages =
        serde_json::from_str(include_str!("languages.json")).expect("language list is valid");
    for field in schema.fields_mut() {
        let Some(list) = field.options_ref.as_deref() else {
            continue;
        };
        let mut options = Vec::new();
        if field.options_extra.as_deref() == Some("audio_specials") {
            options.extend(languages.audio_specials.iter().cloned());
        }
        if field.options_empty {
            options.push(Choice {
                value: json!(""),
                label_de: "Nicht festgelegt".to_owned(),
                label_en: "Not set".to_owned(),
                help_de: None,
                help_en: None,
                color: None,
                supporter_only: false,
            });
        }
        let source = match list {
            "languages_tmdb" => &languages.languages_tmdb,
            _ => &languages.languages,
        };
        options.extend(source.iter().cloned());
        field.options = options;
    }
    schema
}

fn pick<'a>(lang: Lang, de: &'a str, en: &'a str) -> &'a str {
    match lang {
        Lang::De => de,
        Lang::En => en,
    }
}

fn pick_opt<'a>(lang: Lang, de: &'a Option<String>, en: &'a Option<String>) -> Option<&'a str> {
    match lang {
        Lang::De => de.as_deref().or(en.as_deref()),
        Lang::En => en.as_deref(),
    }
    .filter(|s| !s.is_empty())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub platform: String,
    /// `version` written when the snapshot has none.
    pub default_version: i64,
    pub categories: Vec<Category>,
    /// Features stored as [`Storage::Payload`], with the defaults the
    /// dashboard merges in.
    pub payload_defaults: Map<String, Value>,
    /// Features stored as [`Storage::Raw`].
    pub raw_features: Vec<String>,
    /// Access keys kept in the profile's provider credentials
    /// (`sync_*_provider_credentials`), not in the snapshot.
    pub credentials: Vec<Credential>,
}

/// An access key as the dashboard maps it (`tC`): the credential row
/// `provider` with the single key `field`, mirrored by older apps at `path`
/// (and `aliases`) in the snapshot.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub provider: String,
    pub field: String,
    pub path: String,
    pub aliases: Vec<String>,
    /// The dashboard offers no input for it (Real-Debrid).
    pub editable: bool,
}

impl Credential {
    /// The snapshot paths that may hold this key.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.path.as_str()).chain(self.aliases.iter().map(String::as_str))
    }
}

/// Longest access key the database accepts.
pub const CREDENTIAL_MAX_CHARS: usize = 8192;

/// An access key as entered: trimmed; `None` when empty (= unchanged).
pub fn parse_credential(input: &str) -> Result<Option<String>, InputError> {
    let value = input.trim();
    if value.is_empty() {
        return Ok(None);
    }
    check_text(value, CREDENTIAL_MAX_CHARS, false)?;
    Ok(Some(value.to_owned()))
}

/// The non-empty key mirrored for `credential` in the snapshot (as the
/// dashboard reads it: only typed entries with a `value`).
pub fn mirrored_credential(credential: &Credential, blob: &Value) -> Option<String> {
    credential.paths().find_map(|path| {
        let (feature, key) = split(path);
        let entry = features(blob)?.get(feature)?.as_object()?.get(key)?;
        let value = entry.as_object()?.get("value")?;
        let text = scalar_text(value).trim().to_owned();
        (!text.is_empty()).then_some(text)
    })
}

/// Removes every mirrored access key from the snapshot, like the dashboard
/// does on each save; whether there was one.
pub fn strip_credentials(schema: &Schema, blob: &mut Value) -> bool {
    let mut removed = false;
    let Some(features) = blob.get_mut("features").and_then(Value::as_object_mut) else {
        return false;
    };
    for credential in &schema.credentials {
        for path in credential.paths() {
            let (feature, key) = split(path);
            if let Some(object) = features.get_mut(feature).and_then(Value::as_object_mut) {
                removed |= object.remove(key).is_some();
            }
        }
    }
    removed
}

/// Replaces what `blob` mirrors for `credential` by what `from` mirrors
/// for it (the entries as stored, at the same paths); without an entry in
/// `from` the path is removed from `blob`.
pub fn replace_credential(credential: &Credential, blob: &mut Value, from: &Value) {
    for path in credential.paths() {
        let (feature, key) = split(path);
        let entry = features(from)
            .and_then(|f| f.get(feature))
            .and_then(Value::as_object)
            .and_then(|o| o.get(key))
            .cloned();
        let Some(root) = blob.as_object_mut() else {
            return;
        };
        match entry {
            Some(entry) => {
                let object = root
                    .entry("features")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .map(|f| f.entry(feature).or_insert_with(|| json!({})))
                    .and_then(Value::as_object_mut);
                if let Some(object) = object {
                    object.insert(key.to_owned(), entry);
                }
            }
            None => {
                if let Some(object) = root
                    .get_mut("features")
                    .and_then(|f| f.get_mut(feature))
                    .and_then(Value::as_object_mut)
                {
                    object.remove(key);
                }
            }
        }
    }
}

/// Whether the snapshot mirrors any access key (even an empty one).
pub fn has_credentials(schema: &Schema, blob: &Value) -> bool {
    let mut copy = blob.clone();
    strip_credentials(schema, &mut copy)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    /// URL value of `?kategorie=`.
    pub id: String,
    pub label_de: String,
    pub label_en: String,
    pub help_de: Option<String>,
    pub help_en: Option<String>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub label_de: String,
    pub label_en: String,
    pub help_de: Option<String>,
    pub help_en: Option<String>,
    pub fields: Vec<Field>,
}

/// Where a setting lives in the snapshot (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Storage {
    Typed,
    Raw,
    Payload,
}

/// The kind of value and how it is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// On/off.
    Bool,
    /// One of `options`.
    Choice,
    /// Any number of `options` (a list of strings).
    Multi,
    /// Whole number within `min`/`max`, a multiple of `step` from `min`.
    Int,
    /// Number within `min`/`max`.
    Float,
    /// Free text up to `maxlen` characters.
    Text,
    /// JSON text (stored as text or as the parsed value, see `json_store`).
    Json,
    /// ARGB colour as a signed 32-bit integer (TV subtitles), entered as
    /// `#RRGGBB` or `#AARRGGBB`.
    Color,
    /// An access key ([`Credential`]): write-only, only whether one is
    /// stored is shown.
    Secret,
}

/// How the setting is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Widget {
    Toggle,
    Tiles,
    Swatches,
    Select,
    Slider,
    Number,
    Text,
    Textarea,
    Color,
    Secret,
    Checkboxes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsonStore {
    /// The JSON text itself is the value.
    String,
    /// The parsed JSON is stored.
    Value,
}

/// Checks beyond the type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Validate {
    /// A regular expression (brackets must be balanced).
    Regex,
    /// 0 (all) or 7 to 365 days.
    DaysCap,
}

/// Options that come from the profile's lists, not from the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeOptions {
    /// Names of the profile's enabled add-ons.
    Addons,
    /// Names of the profile's enabled plugins.
    Plugins,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub value: Value,
    pub label_de: String,
    pub label_en: String,
    #[serde(default)]
    pub help_de: Option<String>,
    #[serde(default)]
    pub help_en: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// Offered by the dashboard only to supporters on Nuvio's hosted
    /// service; shown only while selected.
    #[serde(default)]
    pub supporter_only: bool,
}

impl Choice {
    pub fn label(&self, lang: Lang) -> &str {
        pick(lang, &self.label_de, &self.label_en)
    }

    pub fn help(&self, lang: Lang) -> Option<&str> {
        pick_opt(lang, &self.help_de, &self.help_en)
    }

    /// The value as the form sends it.
    pub fn form_value(&self) -> String {
        scalar_text(&self.value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CondOp {
    /// The other setting is "on" (JavaScript truthiness).
    Truthy,
    Eq,
    Ne,
}

/// The field is shown only while another setting matches.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub path: String,
    pub op: CondOp,
    #[serde(default)]
    pub value: Option<String>,
    /// Value of the other setting when it is not stored.
    pub default: Value,
}

/// Another setting written along with a change (as the dashboard does).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Also {
    pub path: String,
    pub blob_type: String,
    pub value: Value,
}

/// Another setting derived from the new value (rounded `value × factor`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlsoScaled {
    pub path: String,
    pub blob_type: String,
    pub factor: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// `feature.key`.
    pub path: String,
    pub storage: Storage,
    /// `type` of a typed entry (`boolean`, `int`, `float`, `string`,
    /// `string_set` …).
    pub blob_type: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub widget: Widget,
    pub label_de: String,
    pub label_en: String,
    #[serde(default)]
    pub help_de: Option<String>,
    #[serde(default)]
    pub help_en: Option<String>,
    pub default: Value,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub options: Vec<Choice>,
    #[serde(default)]
    pub options_ref: Option<String>,
    #[serde(default)]
    pub options_extra: Option<String>,
    #[serde(default)]
    pub options_empty: bool,
    #[serde(default)]
    pub maxlen: Option<usize>,
    #[serde(default)]
    pub json_store: Option<JsonStore>,
    #[serde(default)]
    pub runtime_options: Option<RuntimeOptions>,
    #[serde(default)]
    pub visible_when: Vec<Condition>,
    #[serde(default)]
    pub validate: Option<Validate>,
    /// The dashboard marks it as an advanced setting.
    #[serde(default)]
    pub advanced: bool,
    /// Shown, never written.
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub also: Vec<Also>,
    #[serde(default)]
    pub also_scaled: Option<AlsoScaled>,
    /// Settings written along when the new value is the key.
    #[serde(default)]
    pub also_by_value: BTreeMap<String, Vec<Also>>,
    #[serde(default)]
    pub note_de: Option<String>,
    #[serde(default)]
    pub note_en: Option<String>,
}

impl Field {
    pub fn label(&self, lang: Lang) -> &str {
        pick(lang, &self.label_de, &self.label_en)
    }

    pub fn help(&self, lang: Lang) -> Option<&str> {
        pick_opt(lang, &self.help_de, &self.help_en)
    }

    pub fn note(&self, lang: Lang) -> Option<&str> {
        pick_opt(lang, &self.note_de, &self.note_en)
    }

    pub fn feature(&self) -> &str {
        split(&self.path).0
    }

    /// Whether `query` (lower case) occurs in the label, the help or an
    /// option label.
    pub fn matches(&self, lang: Lang, query: &str) -> bool {
        let hit = |s: &str| s.to_lowercase().contains(query);
        hit(self.label(lang))
            || self.help(lang).is_some_and(hit)
            || self.options.iter().any(|o| hit(o.label(lang)))
    }
}

impl Category {
    pub fn label(&self, lang: Lang) -> &str {
        pick(lang, &self.label_de, &self.label_en)
    }

    pub fn help(&self, lang: Lang) -> Option<&str> {
        pick_opt(lang, &self.help_de, &self.help_en)
    }
}

impl Group {
    pub fn label(&self, lang: Lang) -> &str {
        pick(lang, &self.label_de, &self.label_en)
    }

    pub fn help(&self, lang: Lang) -> Option<&str> {
        pick_opt(lang, &self.help_de, &self.help_en)
    }
}

impl Schema {
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.categories
            .iter()
            .flat_map(|c| c.groups.iter())
            .flat_map(|g| g.fields.iter())
    }

    fn fields_mut(&mut self) -> impl Iterator<Item = &mut Field> {
        self.categories
            .iter_mut()
            .flat_map(|c| c.groups.iter_mut())
            .flat_map(|g| g.fields.iter_mut())
    }

    /// The field with `path` (paths are unique, see the tests).
    pub fn field(&self, path: &str) -> Option<&Field> {
        self.fields().find(|f| f.path == path)
    }

    /// The access key shown at `path`.
    pub fn credential(&self, path: &str) -> Option<&Credential> {
        self.credentials.iter().find(|c| c.path == path)
    }

    pub fn category(&self, id: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.id == id)
    }

    pub fn storage_of(&self, feature: &str) -> Storage {
        if self.payload_defaults.contains_key(feature) {
            Storage::Payload
        } else if self.raw_features.iter().any(|f| f == feature) {
            Storage::Raw
        } else {
            Storage::Typed
        }
    }
}

fn split(path: &str) -> (&str, &str) {
    path.split_once('.').unwrap_or((path, ""))
}

fn features(blob: &Value) -> Option<&Map<String, Value>> {
    blob.get("features").and_then(Value::as_object)
}

/// The object behind a payload feature: the dashboard's defaults with the
/// stored keys on top (stored as a JSON string or, leniently, as an object).
fn payload(schema: &Schema, feature: &str, blob: &Value) -> Map<String, Value> {
    let mut out = schema
        .payload_defaults
        .get(feature)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let stored = features(blob).and_then(|f| f.get(feature));
    let parsed = match stored {
        Some(Value::Object(map)) => Some(map.clone()),
        Some(Value::String(text)) => serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.as_object().cloned()),
        _ => None,
    };
    if let Some(parsed) = parsed {
        out.extend(parsed);
    }
    out
}

/// A typed entry `{"type": …, "value": …}`.
fn is_entry(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.contains_key("type") && o.contains_key("value"))
}

/// The stored value of `path` (`None` when not stored).
pub fn stored(schema: &Schema, path: &str, blob: &Value) -> Option<Value> {
    let (feature, key) = split(path);
    match schema.storage_of(feature) {
        Storage::Payload => payload(schema, feature, blob).get(key).cloned(),
        storage => {
            let value = features(blob)?.get(feature)?.as_object()?.get(key)?;
            if storage == Storage::Typed && is_entry(value) {
                Some(value["value"].clone())
            } else {
                Some(value.clone())
            }
        }
    }
}

/// The current value of `field` in `blob`, in the field's form (see
/// [`coerce`]); the default when not stored.
pub fn current(schema: &Schema, field: &Field, blob: &Value) -> Value {
    let value = stored(schema, &field.path, blob).unwrap_or_else(|| field.default.clone());
    coerce(field, &value)
}

/// JavaScript truthiness, as the dashboard tests settings.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Null => Some(0.0),
        _ => None,
    }
    .filter(|f| f.is_finite())
}

fn int_value(value: &Value) -> Value {
    // JSON integers stay exact; anything else is truncated like Math.trunc.
    if let Some(i) = value.as_i64() {
        return json!(i);
    }
    json!(number(value).map_or(0, |f| f.trunc() as i64))
}

fn float_value(value: &Value) -> Value {
    json!(number(value).unwrap_or(0.0))
}

/// Text of a scalar as a form sends it.
pub fn scalar_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{f:.0}"),
            _ => n.to_string(),
        },
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|v| scalar_text(v).trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(s) => s
            .split(',')
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn is_int_type(blob_type: &str) -> bool {
    matches!(blob_type, "int" | "long")
}

fn is_float_type(blob_type: &str) -> bool {
    matches!(blob_type, "float" | "double")
}

/// A stored value in the field's form, read leniently like the dashboard:
/// booleans also from `"true"`/`"1"`/`"on"`/`"yes"`, numbers also from text,
/// lists also from comma-separated text.
pub fn coerce(field: &Field, value: &Value) -> Value {
    match field.kind {
        Kind::Bool => match value {
            Value::String(s) => json!(matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "on" | "yes"
            )),
            v => json!(truthy(v)),
        },
        Kind::Int | Kind::Color => int_value(value),
        Kind::Float => float_value(value),
        Kind::Choice if is_int_type(&field.blob_type) => int_value(value),
        Kind::Choice if is_float_type(&field.blob_type) => float_value(value),
        Kind::Multi => json!(string_list(value)),
        Kind::Json if field.json_store == Some(JsonStore::Value) => match value {
            Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| value.clone()),
            v => v.clone(),
        },
        _ => json!(scalar_text(value)),
    }
}

/// `#AARRGGBB` of a stored ARGB integer.
pub fn color_text(value: &Value) -> String {
    let argb = value.as_i64().unwrap_or(0) as u32;
    format!("#{argb:08X}")
}

/// A number for people: German decimal comma, English dot.
pub fn number_text(lang: Lang, v: f64) -> String {
    let text = if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    };
    match lang {
        Lang::De => text.replace('.', ","),
        Lang::En => text,
    }
}

/// The text a form field shows for `value` (already coerced); decimals in
/// the notation of `lang` (the parser accepts both).
pub fn form_text(field: &Field, value: &Value, lang: Lang) -> String {
    match field.kind {
        Kind::Float => value
            .as_f64()
            .map(|v| number_text(lang, v))
            .unwrap_or_else(|| scalar_text(value)),
        Kind::Color => color_text(value),
        Kind::Json if field.json_store == Some(JsonStore::Value) => {
            serde_json::to_string_pretty(value).unwrap_or_default()
        }
        Kind::Bool => if truthy(value) { "1" } else { "" }.to_owned(),
        _ => scalar_text(value),
    }
}

/// Whether two form texts of `field` mean the same once the browser's
/// normalisation is taken into account: a textarea sends `\r\n` line
/// breaks, a single-line input drops line breaks altogether.
pub fn same_text(field: &Field, a: &str, b: &str) -> bool {
    let multiline = field.widget == Widget::Textarea;
    let norm = |s: &str| {
        if multiline {
            s.replace("\r\n", "\n")
        } else {
            s.replace(['\r', '\n'], "")
        }
    };
    norm(a) == norm(b)
}

/// Whether `field` is shown, given the values of the other settings.
pub fn visible(field: &Field, value_of: &dyn Fn(&Condition) -> Value) -> bool {
    field
        .visible_when
        .iter()
        .all(|c| holds(c.op, c.value.as_deref(), &value_of(c)))
}

/// Whether a setting with `value` meets the condition `op` (`expected`:
/// the value compared with for [`CondOp::Eq`] and [`CondOp::Ne`]).
pub fn holds(op: CondOp, expected: Option<&str>, value: &Value) -> bool {
    match op {
        CondOp::Truthy => truthy(value),
        CondOp::Eq => Some(scalar_text(value).as_str()) == expected,
        CondOp::Ne => Some(scalar_text(value).as_str()) != expected,
    }
}

/// Why an input was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum InputError {
    /// Not one of the offered options.
    Choice,
    /// Not a whole number.
    Integer,
    /// Not a number.
    Number,
    /// Outside `min..=max` (either may be open).
    Range(Option<f64>, Option<f64>),
    /// Not on the `step` grid.
    Step(f64),
    TooLong(usize),
    /// Control characters in text.
    Control,
    Json,
    Color,
    Regex,
    DaysCap,
    /// The setting cannot be changed here.
    ReadOnly,
}

fn check_range(field: &Field, v: f64) -> Result<(), InputError> {
    let low = field.min.is_some_and(|m| v < m - 1e-9);
    let high = field.max.is_some_and(|m| v > m + 1e-9);
    if low || high {
        return Err(InputError::Range(field.min, field.max));
    }
    if let Some(step) = field.step.filter(|s| *s > 0.0) {
        let base = field.min.unwrap_or(0.0);
        let steps = (v - base) / step;
        if (steps - steps.round()).abs() > 1e-6 {
            return Err(InputError::Step(step));
        }
    }
    Ok(())
}

fn check_text(text: &str, max: usize, multiline: bool) -> Result<(), InputError> {
    if text.chars().count() > max {
        return Err(InputError::TooLong(max));
    }
    if text
        .chars()
        .any(|c| c.is_control() && !(multiline && (c == '\n' || c == '\t')))
    {
        return Err(InputError::Control);
    }
    Ok(())
}

fn balanced(pattern: &str) -> bool {
    let mut depth = 0usize;
    let mut chars = pattern.chars();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            ']' if in_class => in_class = false,
            _ if in_class => {}
            '[' => in_class = true,
            '(' => depth += 1,
            ')' if depth == 0 => return false,
            ')' => depth -= 1,
            _ => {}
        }
    }
    depth == 0 && !in_class
}

fn parse_color(text: &str) -> Option<i64> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let argb = match hex.len() {
        6 => 0xFF00_0000 | u32::from_str_radix(hex, 16).ok()?,
        8 => u32::from_str_radix(hex, 16).ok()?,
        _ => return None,
    };
    Some(i64::from(argb as i32))
}

/// Parses what the form sent for `field` (`inputs`: all values of the
/// field's name; checkboxes send `1` when checked) and checks it against
/// the schema. `options` are the field's options including runtime ones.
pub fn parse(field: &Field, options: &[Choice], inputs: &[&str]) -> Result<Value, InputError> {
    if field.readonly || field.kind == Kind::Secret {
        return Err(InputError::ReadOnly);
    }
    let single = inputs.last().copied().unwrap_or("");
    match field.kind {
        Kind::Bool => Ok(json!(inputs.contains(&"1"))),
        Kind::Choice => options
            .iter()
            .find(|o| o.form_value() == single)
            .map(|o| o.value.clone())
            .ok_or(InputError::Choice),
        Kind::Multi => {
            let mut out: Vec<String> = Vec::new();
            for input in inputs.iter().filter(|s| !s.is_empty()) {
                if !options.iter().any(|o| o.form_value() == *input) {
                    return Err(InputError::Choice);
                }
                if !out.iter().any(|v| v == input) {
                    out.push((*input).to_owned());
                }
            }
            Ok(json!(out))
        }
        Kind::Int => {
            let v: i64 = single.trim().parse().map_err(|_| InputError::Integer)?;
            check_range(field, v as f64)?;
            if field.validate == Some(Validate::DaysCap) && v != 0 && !(7..=365).contains(&v) {
                return Err(InputError::DaysCap);
            }
            Ok(json!(v))
        }
        Kind::Float => {
            let v: f64 = single
                .trim()
                .replace(',', ".")
                .parse()
                .ok()
                .filter(|f: &f64| f.is_finite())
                .ok_or(InputError::Number)?;
            check_range(field, v)?;
            Ok(json!(v))
        }
        Kind::Text => {
            let text = single.replace("\r\n", "\n");
            let multiline = field.widget == Widget::Textarea;
            check_text(&text, field.maxlen.unwrap_or(500), multiline)?;
            if field.validate == Some(Validate::Regex) && !balanced(&text) {
                return Err(InputError::Regex);
            }
            Ok(json!(text))
        }
        Kind::Json => {
            let text = single.replace("\r\n", "\n");
            check_text(&text, field.maxlen.unwrap_or(65536), true)?;
            let trimmed = text.trim();
            match field.json_store {
                Some(JsonStore::Value) => {
                    if trimmed.is_empty() {
                        return Ok(json!([]));
                    }
                    serde_json::from_str(trimmed).map_err(|_| InputError::Json)
                }
                _ => {
                    if !trimmed.is_empty() && serde_json::from_str::<Value>(trimmed).is_err() {
                        return Err(InputError::Json);
                    }
                    Ok(json!(text))
                }
            }
        }
        Kind::Color => parse_color(single)
            .map(|c| json!(c))
            .ok_or(InputError::Color),
        Kind::Secret => Err(InputError::ReadOnly),
    }
}

/// Whether two values of `field` mean the same (lists regardless of order,
/// numbers by value).
pub fn same(field: &Field, a: &Value, b: &Value) -> bool {
    match field.kind {
        Kind::Multi => {
            let set = |v: &Value| string_list(v).into_iter().collect::<HashSet<_>>();
            set(a) == set(b)
        }
        Kind::Float | Kind::Int | Kind::Color => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => a == b,
        },
        Kind::Choice if a.is_number() && b.is_number() => {
            (a.as_f64().unwrap_or(f64::NAN) - b.as_f64().unwrap_or(f64::NAN)).abs() < 1e-9
        }
        _ => a == b,
    }
}

/// `type` tags of typed entries (the apps' preference types).
const KNOWN_TYPES: &[&str] = &[
    "boolean",
    "int",
    "long",
    "float",
    "double",
    "string",
    "string_set",
];

/// `value` in the JSON type of a typed entry.
fn typed_value(blob_type: &str, value: Value) -> Value {
    match blob_type {
        t if is_int_type(t) => int_value(&value),
        t if is_float_type(t) => float_value(&value),
        "boolean" => json!(truthy(&value)),
        "string_set" => json!(string_list(&value)),
        _ => match value {
            Value::String(_) => value,
            other => json!(scalar_text(&other)),
        },
    }
}

fn object_at<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let slot = map.entry(key.to_owned()).or_insert_with(|| json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    slot.as_object_mut().expect("just made an object")
}

/// Writes one setting into `blob`, leaving everything else as it is.
pub fn write(schema: &Schema, blob: &mut Value, path: &str, blob_type: &str, value: Value) {
    let (feature, key) = split(path);
    let payload_object = (schema.storage_of(feature) == Storage::Payload).then(|| {
        let mut object = payload(schema, feature, blob);
        object.insert(key.to_owned(), value.clone());
        object
    });
    if !blob.is_object() {
        *blob = json!({});
    }
    let root = blob.as_object_mut().expect("just made an object");
    let features = object_at(root, "features");
    match schema.storage_of(feature) {
        Storage::Payload => {
            let text = Value::Object(payload_object.expect("payload")).to_string();
            features.insert(feature.to_owned(), json!(text));
        }
        Storage::Raw => {
            object_at(features, feature).insert(key.to_owned(), value);
        }
        Storage::Typed => {
            let object = object_at(features, feature);
            // A stored entry keeps its type tag (an app may write `long`
            // where the dashboard says `int`); the value follows that type
            // when it is one Tivio knows.
            let stored_type = object
                .get(key)
                .filter(|v| is_entry(v))
                .and_then(|v| v["type"].as_str())
                .map(str::to_owned);
            let entry = match stored_type {
                Some(t) if KNOWN_TYPES.contains(&t.as_str()) => {
                    json!({"type": t, "value": typed_value(&t, value)})
                }
                Some(t) => json!({"type": t, "value": typed_value(blob_type, value)}),
                None => json!({"type": blob_type, "value": typed_value(blob_type, value)}),
            };
            object.insert(key.to_owned(), entry);
        }
    }
}

/// Applies the changed settings (`field`, new value) to `blob`, with the
/// settings the dashboard changes along with them (never overriding one the
/// user changed too), and sets `version` when missing.
pub fn apply(schema: &Schema, blob: &mut Value, changes: &[(&Field, Value)]) {
    let explicit: HashSet<&str> = changes.iter().map(|(f, _)| f.path.as_str()).collect();
    for (field, value) in changes {
        write(schema, blob, &field.path, &field.blob_type, value.clone());
    }
    for (field, value) in changes {
        let mut along: Vec<(&str, &str, Value)> = field
            .also
            .iter()
            .map(|a| (a.path.as_str(), a.blob_type.as_str(), a.value.clone()))
            .collect();
        if let Some(scaled) = &field.also_scaled {
            let base = value.as_f64().unwrap_or(0.0);
            along.push((
                &scaled.path,
                &scaled.blob_type,
                json!((base * scaled.factor).round() as i64),
            ));
        }
        if let Some(list) = field.also_by_value.get(&scalar_text(value)) {
            along.extend(
                list.iter()
                    .map(|a| (a.path.as_str(), a.blob_type.as_str(), a.value.clone())),
            );
        }
        for (path, blob_type, v) in along {
            if !explicit.contains(path) {
                write(schema, blob, path, blob_type, v);
            }
        }
    }
    if let Some(root) = blob.as_object_mut()
        && !root.get("version").is_some_and(Value::is_number)
    {
        root.insert("version".to_owned(), json!(schema.default_version));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tv() -> &'static Schema {
        Platform::Tv.schema()
    }

    fn mobile() -> &'static Schema {
        Platform::Mobile.schema()
    }

    #[test]
    fn schemas_load_with_categories_like_nuvio() {
        let ids = |s: &Schema| {
            s.categories
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(tv()),
            [
                "darstellung",
                "erlebnis",
                "layout",
                "wiedergabe",
                "integrationen",
                "erweitert"
            ]
        );
        assert_eq!(
            ids(mobile()),
            [
                "layout",
                "wiedergabe",
                "streams",
                "inhalte",
                "integrationen",
                "trakt",
                "benachrichtigungen"
            ]
        );
        assert_eq!(tv().fields().count(), 153);
        assert_eq!(mobile().fields().count(), 148);
    }

    #[test]
    fn every_field_is_consistent() {
        for schema in [tv(), mobile()] {
            let mut paths = HashSet::new();
            assert!(schema.fields().all(|f| paths.insert(f.path.clone())));
            for field in schema.fields() {
                let p = &field.path;
                assert!(!field.label_de.is_empty(), "{p}");
                assert_eq!(field.storage, schema.storage_of(field.feature()), "{p}");
                if matches!(field.kind, Kind::Choice) {
                    assert!(!field.options.is_empty(), "{p}");
                    let default = scalar_text(&coerce(field, &field.default));
                    assert!(
                        field.options.iter().any(|o| o.form_value() == default),
                        "{p}: default {default} not offered"
                    );
                }
                if matches!(field.kind, Kind::Int | Kind::Float) {
                    let d = field.default.as_f64().unwrap();
                    assert!(check_range(field, d).is_ok(), "{p}");
                }
                for c in &field.visible_when {
                    assert!(schema.field(&c.path).is_some(), "{p}: {}", c.path);
                }
            }
        }
    }

    #[test]
    fn typed_values_are_read_from_entries_and_plain_values() {
        let field = tv().field("theme_settings.amoled_mode").unwrap();
        let blob = json!({"features": {"theme_settings": {"amoled_mode": {"type": "boolean", "value": true}}}});
        assert_eq!(current(tv(), field, &blob), json!(true));
        let blob = json!({"features": {"theme_settings": {"amoled_mode": "yes"}}});
        assert_eq!(current(tv(), field, &blob), json!(true));
        assert_eq!(current(tv(), field, &json!({})), json!(false));
    }

    #[test]
    fn payload_values_merge_defaults_and_keep_unknown_keys() {
        let field = mobile()
            .field("poster_card_style_settings_payload.cornerRadiusDp")
            .unwrap();
        let mut blob = json!({"version": 4, "features": {
            "poster_card_style_settings_payload": "{\"widthDp\":104,\"future\":7}"
        }});
        assert_eq!(current(mobile(), field, &blob), json!(12));
        apply(mobile(), &mut blob, &[(field, json!(16))]);
        let text = blob["features"]["poster_card_style_settings_payload"]
            .as_str()
            .unwrap();
        let stored: Value = serde_json::from_str(text).unwrap();
        assert_eq!(stored["cornerRadiusDp"], 16);
        assert_eq!(stored["widthDp"], 104);
        assert_eq!(stored["future"], 7);
        assert_eq!(blob["version"], 4);
    }

    #[test]
    fn width_also_sets_height_like_the_dashboard() {
        let field = mobile()
            .field("poster_card_style_settings_payload.widthDp")
            .unwrap();
        let mut blob = json!({});
        apply(mobile(), &mut blob, &[(field, json!(120))]);
        let text = blob["features"]["poster_card_style_settings_payload"]
            .as_str()
            .unwrap();
        let stored: Value = serde_json::from_str(text).unwrap();
        assert_eq!(stored["heightDp"], 180);
        assert_eq!(blob["version"], 3);
    }

    #[test]
    fn raw_features_store_plain_values() {
        let field = mobile()
            .field("notifications_settings.episode_release_alerts_enabled")
            .unwrap();
        let mut blob = json!({"features": {"notifications_settings": {"other": 1}}});
        apply(mobile(), &mut blob, &[(field, json!(true))]);
        assert_eq!(
            blob["features"]["notifications_settings"],
            json!({"other": 1, "episode_release_alerts_enabled": true})
        );
    }

    #[test]
    fn layout_choice_marks_the_layout_as_chosen() {
        let field = tv().field("layout_settings.selected_layout").unwrap();
        let mut blob = json!({"version": 1, "features": {}});
        apply(tv(), &mut blob, &[(field, json!("GRID"))]);
        assert_eq!(
            blob["features"]["layout_settings"],
            json!({
                "selected_layout": {"type": "string", "value": "GRID"},
                "has_chosen_layout": {"type": "boolean", "value": true}
            })
        );
    }

    #[test]
    fn preset_side_effects_do_not_override_explicit_changes() {
        let preset = mobile()
            .field("player_settings.ios_video_output_preset")
            .unwrap();
        let tone = mobile()
            .field("player_settings.ios_tone_mapping_mode")
            .unwrap();
        let mut blob = json!({});
        apply(
            mobile(),
            &mut blob,
            &[(preset, json!("SdrToneMapped")), (tone, json!("Hable"))],
        );
        let player = &blob["features"]["player_settings"];
        assert_eq!(player["ios_video_output_preset"]["value"], "SdrToneMapped");
        assert_eq!(player["ios_tone_mapping_mode"]["value"], "Hable");
        assert_eq!(player["ios_target_primaries"]["value"], "Bt709");
    }

    #[test]
    fn inputs_are_checked_against_the_schema() {
        let size = tv().field("player_settings.subtitle_size").unwrap();
        assert_eq!(parse(size, &[], &["120"]), Ok(json!(120)));
        assert_eq!(
            parse(size, &[], &["300"]),
            Err(InputError::Range(Some(50.0), Some(200.0)))
        );
        assert_eq!(parse(size, &[], &["125"]), Err(InputError::Step(10.0)));
        assert_eq!(parse(size, &[], &["abc"]), Err(InputError::Integer));
        let percent = tv()
            .field("player_settings.next_episode_threshold_percent_v2")
            .unwrap();
        assert_eq!(parse(percent, &[], &["97,5"]), Ok(json!(97.5)));
        assert_eq!(parse(percent, &[], &["97.3"]), Err(InputError::Step(0.5)));
        let theme = tv().field("theme_settings.selected_theme").unwrap();
        assert_eq!(parse(theme, &theme.options, &["OCEAN"]), Ok(json!("OCEAN")));
        assert_eq!(
            parse(theme, &theme.options, &["PINK"]),
            Err(InputError::Choice)
        );
        let days = tv()
            .field("trakt_settings.continue_watching_days_cap")
            .unwrap();
        assert_eq!(parse(days, &[], &["0"]), Ok(json!(0)));
        assert_eq!(parse(days, &[], &["3"]), Err(InputError::DaysCap));
        let key = tv().field("debrid_settings.torbox_api_key").unwrap();
        assert_eq!(parse(key, &[], &["x"]), Err(InputError::ReadOnly));
    }

    #[test]
    fn colors_round_trip_as_signed_argb() {
        let field = tv()
            .field("player_settings.subtitle_outline_color")
            .unwrap();
        assert_eq!(color_text(&json!(-16_777_216)), "#FF000000");
        assert_eq!(parse(field, &[], &["#FF000000"]), Ok(json!(-16_777_216)));
        assert_eq!(parse(field, &[], &["#ffffff"]), Ok(json!(-1)));
        assert_eq!(parse(field, &[], &["weiß"]), Err(InputError::Color));
    }

    #[test]
    fn every_access_key_field_has_an_editable_credential() {
        for schema in [tv(), mobile()] {
            for field in schema.fields().filter(|f| f.kind == Kind::Secret) {
                let c = schema.credential(&field.path).expect("credential");
                assert!(c.editable, "{}", field.path);
            }
        }
        assert_eq!(tv().credentials.len(), 5);
        assert_eq!(mobile().credentials.len(), 7);
    }

    #[test]
    fn mirrored_keys_are_found_and_stripped_with_aliases() {
        let mut blob = json!({"features": {"debrid_settings": {
            "realdebrid_api_key": {"type": "string", "value": " rd "},
            "torbox_api_key": {"type": "string", "value": ""},
            "stream_max_results": {"type": "int", "value": 5}
        }}});
        let rd = &tv().credentials[2];
        assert_eq!(mirrored_credential(rd, &blob).as_deref(), Some("rd"));
        assert_eq!(mirrored_credential(&tv().credentials[0], &blob), None);
        assert!(has_credentials(tv(), &blob));
        assert!(strip_credentials(tv(), &mut blob));
        assert_eq!(
            blob["features"]["debrid_settings"],
            json!({"stream_max_results": {"type": "int", "value": 5}})
        );
        assert!(!has_credentials(tv(), &blob));
        assert_eq!(parse_credential("  k  "), Ok(Some("k".to_owned())));
        assert_eq!(parse_credential(" "), Ok(None));
        assert_eq!(parse_credential("a\u{1}b"), Err(InputError::Control));
    }

    #[test]
    fn typed_writes_keep_a_stored_type() {
        let mut blob = json!({"features": {"player_settings": {
            "subtitle_size": {"type": "long", "value": 120},
            "subtitle_bold": {"type": "custom", "value": 0}
        }}});
        write(
            tv(),
            &mut blob,
            "player_settings.subtitle_size",
            "int",
            json!(130),
        );
        write(
            tv(),
            &mut blob,
            "player_settings.subtitle_bold",
            "boolean",
            json!(true),
        );
        write(
            tv(),
            &mut blob,
            "player_settings.skip_silence",
            "boolean",
            json!(true),
        );
        let player = &blob["features"]["player_settings"];
        assert_eq!(
            player["subtitle_size"],
            json!({"type": "long", "value": 130})
        );
        assert_eq!(
            player["subtitle_bold"],
            json!({"type": "custom", "value": true})
        );
        assert_eq!(
            player["skip_silence"],
            json!({"type": "boolean", "value": true})
        );
    }

    #[test]
    fn form_texts_follow_language_and_browser_normalisation() {
        let percent = tv()
            .field("player_settings.next_episode_threshold_percent_v2")
            .unwrap();
        assert_eq!(form_text(percent, &json!(97.5), Lang::De), "97,5");
        assert_eq!(form_text(percent, &json!(97.5), Lang::En), "97.5");
        assert_eq!(form_text(percent, &json!(99.0), Lang::De), "99");
        let regex = tv()
            .field("player_settings.stream_auto_play_regex")
            .unwrap();
        assert!(same_text(regex, "4K", "4K\n"));
        assert!(!same_text(regex, "4K ", "4K"));
        let rules = tv()
            .field("stream_badge_settings.stream_badge_rules")
            .unwrap();
        assert!(same_text(rules, "\r\n[]", "\n[]"));
        assert!(!same_text(rules, "[]", "\n[]"));
    }

    #[test]
    fn regex_needs_balanced_brackets() {
        assert!(balanced("4K|2160p|(Remux)"));
        assert!(balanced(r"\(x"));
        assert!(balanced("[(]"));
        assert!(!balanced("(4K"));
        assert!(!balanced("[abc"));
    }

    #[test]
    fn visibility_follows_conditions() {
        let field = tv()
            .field("layout_settings.modern_sidebar_blur_enabled")
            .unwrap();
        assert!(!visible(field, &|c| c.default.clone()));
        assert!(visible(field, &|_| json!(true)));
    }
}
