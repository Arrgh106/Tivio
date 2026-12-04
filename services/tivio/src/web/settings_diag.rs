//! „Sync-Diagnose“ below the TV and mobile settings (like the Nuvio
//! dashboard's "Sync diagnostics"): the values of the device's snapshot this
//! page does not edit and that are not edited on Tracking or Root's
//! integrations either,
//! read-only. Saving keeps them as stored (see [`schema::apply`]).
//!
//! Listed are
//! - keys the schema does not know (newer app versions, unknown features),
//! - settings the schema knows but this page no longer offers and the
//!   `services.json` pages do not edit (Debrid, see [`services::moved`]),
//! - settings the page shows read-only (`readonly`).
//!
//! Not listed: settings the page edits (shown or hidden by a condition),
//! settings written along with them (`also`, `also_scaled`,
//! `also_by_value`: the editor overwrites them), settings and access keys
//! of `services.json` ([`services::on_services`]), and `version`.
//!
//! The snapshot's storage forms are read as in [`crate::settings_schema`]:
//! typed entries show their `value`, payload features (JSON text) their
//! keys. Nested objects become dot paths down to the values; lists (and
//! objects nested too deep) are summarized.
//!
//! What is shown is decided by an allowlist alone, never by guessing
//! whether something looks secret:
//! - values: on/off as „An“/„Aus“, numbers, `null` and empty text as „–“,
//!   and short harmless text ([`harmless`]: enums, language codes, times
//!   like `12:30`, colors like `#FFFFFFFF`). Any other text, list or object is summarized
//!   („Text (N Zeichen)“, „Liste (N Einträge)“, „Objekt (N Felder)“),
//!   never shown, nor serialized;
//! - path segments: only identifiers ([`identifier`]); any other key (an
//!   add-on URL as object key …) becomes `[…]`, labelled „Eintrag“, and is
//!   not resolved further: its row summarizes the value, a value that
//!   would be shown as is shows „hinterlegt“.
//!
//! Settings that name a secret (access keys mirrored in the snapshot,
//! `credentials`, a raw key like `api_key` or `x-api-key` on the way per
//! [`looks_secret`], also one shown as `[…]`) show
//! „hinterlegt“ instead, also when the value would be harmless.
//!
//! At most [`MAX_ROWS`] values are listed (the rest is counted). A feature
//! the schema does not store as payload but whose value is the text of a
//! JSON object is read like a payload.

use std::collections::HashSet;

use serde_json::Value;

use crate::i18n::{Lang, Texts};
use crate::settings_schema::{Kind, Platform, Schema, Storage, number_text, services};

/// Longest text shown as is (characters).
const TEXT_MAX_CHARS: usize = 40;
/// Shortest run without blanks mixing letters and digits taken for a key
/// (in a text; in a key between `_`).
const KEY_RUN_MIN_CHARS: usize = 12;
/// Longest identifier shown as a path segment.
const SEGMENT_MAX_CHARS: usize = 64;
/// A key that is no identifier, in paths.
const OPAQUE: &str = "[…]";
/// Nesting below a setting shown as dot paths; deeper objects summarized.
const MAX_DEPTH: usize = 6;
/// Most values listed.
pub(super) const MAX_ROWS: usize = 500;
/// Parts of a name (lower case, separators removed) that mark a secret
/// wherever they occur. Masking too much is fine (`keyboard`, `author`).
const SECRET_PARTS: &[&str] = &[
    "key",
    "auth",
    "token",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "pincode",
    "credential",
    "creds",
    "cookie",
    "signature",
    "session",
    "bearer",
    "salt",
    "nonce",
    "clientid",
];
/// Short marks checked per word (split at `_`, `-`, `.` and camelCase,
/// lower case, trailing digits removed): a word starting or ending with
/// one (`pin1`, `user_pw`, `jwtToken`). Whole names would hit too much
/// (`tone_mapping` has `pin`).
const SECRET_WORDS: &[&str] = &[
    "pin", "pw", "pwd", "pass", "sid", "sig", "otp", "mfa", "jwt", "hash", "login",
];

/// One value of the diagnosis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiagEntry {
    /// The schema's label, or the key made readable.
    pub(super) label: String,
    /// Dot path in the snapshot (`feature.key[.sub…]`).
    pub(super) path: String,
    pub(super) value: String,
    /// The value is a summary („Text (N Zeichen)“ …), not the value itself.
    pub(super) summary: bool,
}

/// A value of the snapshot with its path and the setting it belongs to
/// (`feature.key`, or the top-level key).
struct Leaf<'b> {
    setting: String,
    path: String,
    value: &'b Value,
    /// A raw key on the way (also one shown as [`OPAQUE`]) or the setting
    /// looks like it names a secret ([`looks_secret`]).
    secret: bool,
}

/// The diagnosis of a snapshot: the first [`MAX_ROWS`] values by path and
/// how many there are in all.
#[derive(Debug, Default)]
pub(super) struct Diagnosis {
    pub(super) entries: Vec<DiagEntry>,
    pub(super) total: usize,
}

impl Diagnosis {
    /// Values not listed.
    pub(super) fn more(&self) -> usize {
        self.total - self.entries.len()
    }
}

/// The diagnosis of `blob`, `platform`'s snapshot, sorted by path.
pub(super) fn entries(platform: Platform, blob: &Value, t: &Texts, lang: Lang) -> Diagnosis {
    let schema = platform.schema();
    let mut leaves = Vec::new();
    let mut parsed = Vec::new();
    if let Some(root) = blob.as_object() {
        for (key, value) in root {
            match (key.as_str(), value) {
                ("version", _) => {}
                ("features", Value::Object(features)) => {
                    for (feature, value) in features {
                        if !identifier(feature) {
                            flatten(feature, OPAQUE.to_owned(), value, 0, &mut leaves);
                            continue;
                        }
                        match schema.storage_of(feature) {
                            Storage::Payload => match payload_object(value) {
                                Some(object) => parsed.push((feature.as_str(), object)),
                                None => flatten(feature, feature.clone(), value, 0, &mut leaves),
                            },
                            storage => match value {
                                Value::String(_) => match payload_object(value) {
                                    Some(object) => parsed.push((feature.as_str(), object)),
                                    None => {
                                        flatten(feature, feature.clone(), value, 0, &mut leaves)
                                    }
                                },
                                _ => feature_leaves(storage, feature, value, &mut leaves),
                            },
                        }
                    }
                }
                _ => flatten(key, segment(key).to_owned(), value, 0, &mut leaves),
            }
        }
    }
    for (feature, object) in &parsed {
        if let Value::Object(map) = object {
            for (key, value) in map {
                let setting = format!("{feature}.{key}");
                let path = format!("{feature}.{}", segment(key));
                flatten(&setting, path, value, 0, &mut leaves);
            }
        }
    }
    let written = written_along(platform, schema);
    let mut shown: Vec<Leaf<'_>> = leaves
        .into_iter()
        .filter(|leaf| !covered(platform, schema, &written, &leaf.setting))
        .collect();
    shown.sort_by(|a, b| a.path.cmp(&b.path));
    Diagnosis {
        total: shown.len(),
        entries: shown
            .iter()
            .take(MAX_ROWS)
            .map(|leaf| entry(platform, schema, leaf, t, lang))
            .collect(),
    }
}

/// The count sentence („{n} synchronisierte Einstellungen …“).
pub(super) fn summary(t: &Texts, count: usize) -> String {
    if count == 1 {
        t.settings_diag_count_one.to_owned()
    } else {
        t.settings_diag_count_many
            .replace("{n}", &count.to_string())
    }
}

/// A payload feature's object (stored as JSON text or, leniently, as an
/// object); `None` when it is neither.
fn payload_object(value: &Value) -> Option<Value> {
    match value {
        Value::Object(_) => Some(value.clone()),
        Value::String(text) => serde_json::from_str::<Value>(text)
            .ok()
            .filter(Value::is_object),
        _ => None,
    }
}

/// The settings of a typed or raw feature.
fn feature_leaves<'b>(storage: Storage, feature: &str, value: &'b Value, out: &mut Vec<Leaf<'b>>) {
    let Value::Object(map) = value else {
        flatten(feature, feature.to_owned(), value, 0, out);
        return;
    };
    for (key, entry) in map {
        let setting = format!("{feature}.{key}");
        let path = format!("{feature}.{}", segment(key));
        let value = match entry {
            Value::Object(o)
                if storage == Storage::Typed
                    && o.contains_key("type")
                    && o.contains_key("value") =>
            {
                &o["value"]
            }
            other => other,
        };
        flatten(&setting, path, value, 0, out);
    }
}

/// Whether `key` is shown as a path segment: an ASCII letter, then ASCII
/// letters, digits and `_`, at most [`SEGMENT_MAX_CHARS`] in all, and no
/// part (between `_`) that looks like a key ([`key_run`]).
fn identifier(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && key.len() <= SEGMENT_MAX_CHARS
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !key.split('_').any(key_run)
}

/// `key` as a path segment: itself if it is an identifier, else [`OPAQUE`].
fn segment(key: &str) -> &str {
    if identifier(key) { key } else { OPAQUE }
}

/// Whether `run` is at least [`KEY_RUN_MIN_CHARS`] long and mixes letters
/// and digits.
fn key_run(run: &str) -> bool {
    run.chars().count() >= KEY_RUN_MIN_CHARS
        && run.chars().any(|c| c.is_ascii_digit())
        && run.chars().any(char::is_alphabetic)
}

/// Whether a text is shown as is: a time like `12:30`, or at most
/// [`TEXT_MAX_CHARS`] characters, only ASCII letters, digits, blanks and
/// `_.,+#()-` (so no `/`, `@`, `:` or `://`), and no word that looks like a
/// key ([`key_run`]).
pub(super) fn harmless(text: &str) -> bool {
    clock_time(text)
        || (text.chars().count() <= TEXT_MAX_CHARS
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " _.,+#()-".contains(c))
            && !text.split(' ').any(key_run))
}

/// `H:MM`, `HH:MM` or `HH:MM:SS`.
fn clock_time(text: &str) -> bool {
    let mut parts = text.split(':');
    let Some(hours) = parts.next() else {
        return false;
    };
    let digits =
        |s: &str, min: usize| (min..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let rest: Vec<&str> = parts.collect();
    digits(hours, 1) && (1..=2).contains(&rest.len()) && rest.iter().all(|p| digits(p, 2))
}

/// Non-empty objects become dot paths down to their values; a key that is
/// no identifier ends the path in [`OPAQUE`].
fn flatten<'b>(
    setting: &str,
    path: String,
    value: &'b Value,
    depth: usize,
    out: &mut Vec<Leaf<'b>>,
) {
    let secret = setting.split('.').any(looks_secret);
    walk(setting, path, value, depth, secret, out);
}

/// [`flatten`], `secret` when a raw key above looks like a secret.
fn walk<'b>(
    setting: &str,
    path: String,
    value: &'b Value,
    depth: usize,
    secret: bool,
    out: &mut Vec<Leaf<'b>>,
) {
    match value {
        Value::Object(map) if !map.is_empty() && depth < MAX_DEPTH && !path.ends_with(OPAQUE) => {
            for (key, inner) in map {
                let path = format!("{path}.{}", segment(key));
                walk(
                    setting,
                    path,
                    inner,
                    depth + 1,
                    secret || looks_secret(key),
                    out,
                );
            }
        }
        _ => out.push(Leaf {
            setting: setting.to_owned(),
            path,
            value,
            secret,
        }),
    }
}

/// Settings the editor writes along with offered ones.
fn written_along(platform: Platform, schema: &'static Schema) -> HashSet<&'static str> {
    schema
        .fields()
        .filter(|f| !services::moved(platform, &f.path))
        .flat_map(|f| {
            f.also
                .iter()
                .chain(f.also_by_value.values().flatten())
                .map(|a| a.path.as_str())
                .chain(f.also_scaled.iter().map(|a| a.path.as_str()))
        })
        .collect()
}

/// Whether `setting` is edited by this page (or written along) or on the
/// Tracking page or Root's integrations.
fn covered(platform: Platform, schema: &Schema, written: &HashSet<&str>, setting: &str) -> bool {
    services::on_services(platform, setting)
        || written.contains(setting)
        || schema.field(setting).is_some_and(|f| {
            !services::moved(platform, &f.path) && !f.readonly && f.kind != Kind::Secret
        })
}

fn entry(platform: Platform, schema: &Schema, leaf: &Leaf<'_>, t: &Texts, lang: Lang) -> DiagEntry {
    let field = schema.field(&leaf.setting);
    let last = leaf.path.rsplit('.').next().unwrap_or(&leaf.path);
    let label = match field {
        Some(f) if leaf.path == leaf.setting => f.label(lang).to_owned(),
        _ if last == OPAQUE => t.settings_diag_entry.to_owned(),
        _ => humanize(last),
    };
    let secret = field.is_some_and(|f| f.kind == Kind::Secret)
        || platform
            .schema()
            .credentials
            .iter()
            .any(|c| c.paths().any(|p| p == leaf.setting))
        || leaf.secret
        || leaf.path.split('.').any(looks_secret);
    // Below a key that is not shown, a value is not shown either: only a
    // summary, or „hinterlegt“.
    let opaque = leaf.path.split('.').any(|s| s == OPAQUE);
    let (value, summary) = if secret {
        let empty = match leaf.value {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        };
        let text = if empty { "–" } else { t.settings_diag_stored };
        (text.to_owned(), false)
    } else {
        match value_text(leaf.value, t, lang) {
            (text, false) if opaque && text != "–" => (t.settings_diag_stored.to_owned(), false),
            shown => shown,
        }
    };
    DiagEntry {
        label,
        path: leaf.path.clone(),
        value,
        summary,
    }
}

/// Whether a name looks like it names a secret: one of [`SECRET_PARTS`]
/// anywhere in it (case and separators ignored: `access_token`,
/// `clientId`, `apiKey`), or a word starting or ending with one of
/// [`SECRET_WORDS`] (`parental_pin`, `user_pw`, `pin1`). A secret's value
/// is never shown, also not a number or on/off.
pub(super) fn looks_secret(segment: &str) -> bool {
    let normal: String = segment
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SECRET_PARTS.iter().any(|part| normal.contains(part))
        || name_words(segment).iter().any(|word| {
            let word = word.trim_end_matches(|c: char| c.is_ascii_digit());
            SECRET_WORDS
                .iter()
                .any(|w| word.starts_with(w) || word.ends_with(w))
        })
}

/// The words of a name, lower case: split at anything but ASCII letters
/// and digits and at camelCase (`tmdbAPIKey` → tmdb, api, key).
fn name_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        if c.is_ascii_uppercase() && !word.is_empty() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_lower)
            {
                words.push(std::mem::take(&mut word));
            }
        }
        word.push(c.to_ascii_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// The value as shown, and whether that is a summary.
fn value_text(value: &Value, t: &Texts, lang: Lang) -> (String, bool) {
    let count = |one: &str, many: &str, n: usize| {
        let text = if n == 1 { one } else { many };
        (text.replace("{n}", &n.to_string()), true)
    };
    match value {
        Value::Null => ("–".to_owned(), false),
        Value::Bool(true) => (t.settings_switch_on.to_owned(), false),
        Value::Bool(false) => (t.settings_switch_off.to_owned(), false),
        Value::Number(n) => {
            let text = match (n.as_i64(), n.as_u64(), n.as_f64()) {
                (Some(i), _, _) => i.to_string(),
                (None, Some(u), _) => u.to_string(),
                (None, None, Some(f)) => number_text(lang, f),
                _ => n.to_string(),
            };
            (text, false)
        }
        Value::String(s) if s.trim().is_empty() => ("–".to_owned(), false),
        Value::String(s) if harmless(s) => (s.clone(), false),
        Value::String(s) => count(
            t.settings_diag_text_one,
            t.settings_diag_text_many,
            s.chars().count(),
        ),
        Value::Array(items) => count(
            t.settings_diag_list_one,
            t.settings_diag_list_many,
            items.len(),
        ),
        Value::Object(map) => count(
            t.settings_diag_object_one,
            t.settings_diag_object_many,
            map.len(),
        ),
    }
}

/// A key made readable: `snake_case`, `kebab-case` and `camelCase` become
/// words, lower case except acronyms, the first letter capital
/// (`smart_stream_selection` → „Smart stream selection“, `widthDp` →
/// „Width dp“, `tmdbAPIKey` → „Tmdb API key“).
pub(super) fn humanize(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == '-' || c == ' ' || c == '.' {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        if c.is_uppercase() && !word.is_empty() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                words.push(std::mem::take(&mut word));
            }
        }
        word.push(c);
    }
    if !word.is_empty() {
        words.push(word);
    }
    let words: Vec<String> = words
        .into_iter()
        .map(|w| {
            let acronym = w.chars().count() > 1
                && w.chars().all(|c| !c.is_lowercase())
                && w.chars().any(char::is_uppercase);
            if acronym { w } else { w.to_lowercase() }
        })
        .collect();
    let mut text = words.join(" ");
    if let Some(first) = text.chars().next() {
        let upper: String = first.to_uppercase().collect();
        text.replace_range(..first.len_utf8(), &upper);
    }
    if text.is_empty() {
        key.to_owned()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn de() -> &'static Texts {
        Lang::De.texts()
    }

    fn find<'a>(entries: &'a [DiagEntry], path: &str) -> Option<&'a DiagEntry> {
        entries.iter().find(|e| e.path == path)
    }

    #[test]
    fn keys_become_words() {
        assert_eq!(humanize("smart_stream_selection"), "Smart stream selection");
        assert_eq!(humanize("widthDp"), "Width dp");
        assert_eq!(humanize("tmdbAPIKey"), "Tmdb API key");
        assert_eq!(humanize("future-theme"), "Future theme");
        assert_eq!(humanize("x"), "X");
        assert_eq!(humanize("__"), "__");
    }

    #[test]
    fn secret_segments() {
        for s in [
            "api_key",
            "apiKey",
            "TOKEN",
            "access_token",
            "client_secret",
            "password",
            "client_id",
            "clientId",
            "auth",
            "oauth_state",
        ] {
            assert!(looks_secret(s), "{s}");
        }
        for s in [
            "subtitle_size",
            "selected_theme",
            "player_settings",
            "tone_mapping_mode",
            "keep_playing",
            "mapping",
        ] {
            assert!(!looks_secret(s), "{s}");
        }
        for s in [
            "pin",
            "parental_pin",
            "pwd",
            "pass",
            "login",
            "sid",
            "sig",
            "signature",
            "hash",
            "otp",
            "session_id",
            "credentials",
            "cookie",
            "tmdbAPIKey",
            "x-api-key",
            "accountPin",
        ] {
            assert!(looks_secret(s), "{s}");
        }
    }

    #[test]
    fn short_and_compound_secret_names_hide_numbers_and_switches() {
        let names = [
            "authorization",
            "authHeader",
            "keyfile",
            "keyring",
            "passcode",
            "pincode",
            "user_pw",
            "creds",
            "bearer",
            "jwt",
            "key2",
            "pin1",
        ];
        let mut values = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            values.insert((*name).to_owned(), json!(4711 + i));
            values.insert(format!("{name}_on"), json!(true));
        }
        for name in ["tone_mapping_mode", "keep_playing", "mapping"] {
            values.insert(name.to_owned(), json!(7));
        }
        let blob = json!({"features": {"unknown_feature": Value::Object(values)}});
        let e = entries(Platform::Tv, &blob, de(), Lang::De).entries;
        let value = |key: &str| {
            find(&e, &format!("unknown_feature.{key}"))
                .unwrap_or_else(|| panic!("{key}: {e:?}"))
                .value
                .clone()
        };
        for name in names {
            assert_eq!(value(name), "hinterlegt", "{name}");
            assert_eq!(value(&format!("{name}_on")), "hinterlegt", "{name}_on");
        }
        for name in ["tone_mapping_mode", "keep_playing", "mapping"] {
            assert_eq!(value(name), "7", "{name}");
        }
    }

    #[test]
    fn secret_names_hide_any_value() {
        let blob = json!({"features": {"unknown_feature": {
            "pin": "1234",
            "parental_pin": 4711,
            "pwd": "hunter2",
            "login": "admin:Geheim1",
            "sid": "abcdefghijklmnop",
            "otp_enabled": true,
            "tone_mapping_mode": "HDR",
            "quiet_from": "22:30",
            "label": "a:b"
        }}});
        let e = entries(Platform::Tv, &blob, de(), Lang::De).entries;
        let value = |key: &str| {
            find(&e, &format!("unknown_feature.{key}"))
                .unwrap()
                .value
                .clone()
        };
        for key in ["pin", "parental_pin", "pwd", "login", "sid", "otp_enabled"] {
            assert_eq!(value(key), "hinterlegt", "{key}");
        }
        assert_eq!(value("tone_mapping_mode"), "HDR");
        assert_eq!(value("quiet_from"), "22:30");
        // A colon outside a time: not shown.
        assert_eq!(value("label"), "Text (3 Zeichen)");
        let text = format!("{e:?}");
        for secret in ["1234", "4711", "hunter2", "Geheim1", "abcdefghijklmnop"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    }

    #[test]
    fn tv_lists_unknown_hidden_and_masks_secrets() {
        let blob = json!({
            "version": 3,
            "top_level": {"nested": {"deep": 1}},
            "features": {
                "theme_settings": {
                    "selected_theme": {"type": "string", "value": "OCEAN"},
                    "future_theme_key_color": {"type": "string", "value": "x"},
                    "future_flag": {"type": "boolean", "value": true}
                },
                "layout_settings": {
                    "has_chosen_layout": {"type": "boolean", "value": true}
                },
                "debrid_settings": {
                    "stream_max_results": {"type": "int", "value": 50},
                    "torbox_api_key": {"type": "string", "value": "tb-geheim"}
                },
                "mdblist_settings": {
                    "mdblist_api_key": {"type": "string", "value": "md-geheim"}
                },
                "unknown_feature": {
                    "list": {"type": "string_set", "value": ["a", "b"]},
                    "ratio": {"type": "float", "value": 1.5},
                    "nothing": {"type": "string", "value": null},
                    "accounts": [{"name": "x", "access_token": "t-geheim"}],
                    "long": "y".repeat(300)
                }
            }
        });
        let e = entries(Platform::Tv, &blob, de(), Lang::De).entries;
        let paths: Vec<&str> = e.iter().map(|e| e.path.as_str()).collect();
        // Edited here, written along, or in `services.json`: not listed.
        for gone in [
            "theme_settings.selected_theme",
            "layout_settings.has_chosen_layout",
            "mdblist_settings.mdblist_api_key",
            "version",
        ] {
            assert!(!paths.contains(&gone), "{gone}: {paths:?}");
        }
        let flag = find(&e, "theme_settings.future_flag").unwrap();
        assert_eq!(
            (flag.label.as_str(), flag.value.as_str()),
            ("Future flag", "An")
        );
        assert_eq!(find(&e, "top_level.nested.deep").unwrap().value, "1");
        // Debrid: known to the schema (its label), not offered anywhere.
        let debrid = find(&e, "debrid_settings.stream_max_results").unwrap();
        assert_eq!(debrid.value, "50");
        assert_ne!(debrid.label, "Stream max results");
        // Secrets: mirrored key, key-like name, list holding a token.
        assert_eq!(
            find(&e, "debrid_settings.torbox_api_key").unwrap().value,
            "hinterlegt"
        );
        assert_eq!(
            find(&e, "theme_settings.future_theme_key_color")
                .unwrap()
                .value,
            "hinterlegt"
        );
        // Lists are summarized, never shown.
        assert_eq!(
            find(&e, "unknown_feature.accounts").unwrap().value,
            "Liste (1 Eintrag)"
        );
        let text = format!("{e:?}");
        assert!(!text.contains("geheim"), "{text}");
        let list = find(&e, "unknown_feature.list").unwrap();
        assert_eq!(list.value, "Liste (2 Einträge)");
        assert!(list.summary);
        assert_eq!(find(&e, "unknown_feature.ratio").unwrap().value, "1,5");
        assert_eq!(find(&e, "unknown_feature.nothing").unwrap().value, "–");
        let long = find(&e, "unknown_feature.long").unwrap();
        assert_eq!(long.value, "Text (300 Zeichen)");
        assert!(long.summary);
        // Sorted by path.
        let mut sorted = paths.clone();
        sorted.sort_unstable();
        assert_eq!(paths, sorted);
    }

    #[test]
    fn mobile_reads_payloads_and_raw_features() {
        let blob = json!({
            "version": 4,
            "features": {
                "poster_card_style_settings_payload":
                    "{\"widthDp\":126,\"heightDp\":189,\"futurePosterKey\":\"bleibt\",\"futureMode\":\"none\"}",
                "notifications_settings": {
                    "episode_release_alerts_enabled": false,
                    "future_quiet_hours": {"from": 22, "to": 7}
                },
                "trakt_settings_payload": "{\"futureTraktOption\":true}",
                "player_settings": {
                    "introdb_api_key": {"type": "string", "value": "intro-geheim"},
                    "future_player": {"type": "string", "value": "WHITE"}
                },
                "debrid_settings": {
                    "debrid_real_debrid_api_key": {"type": "string", "value": "rd-geheim"}
                },
                "custom_poster_url_pattern": ""
            }
        });
        let e = entries(Platform::Mobile, &blob, de(), Lang::De).entries;
        let paths: Vec<&str> = e.iter().map(|e| e.path.as_str()).collect();
        for gone in [
            "poster_card_style_settings_payload.widthDp",
            "poster_card_style_settings_payload.heightDp",
            "notifications_settings.episode_release_alerts_enabled",
            "player_settings.introdb_api_key",
        ] {
            assert!(!paths.contains(&gone), "{gone}: {paths:?}");
        }
        // The key-like name is masked even though the schema does not know it.
        assert_eq!(
            find(&e, "poster_card_style_settings_payload.futurePosterKey")
                .unwrap()
                .value,
            "hinterlegt"
        );
        let mode = find(&e, "poster_card_style_settings_payload.futureMode").unwrap();
        assert_eq!(
            (mode.label.as_str(), mode.value.as_str()),
            ("Future mode", "none")
        );
        assert_eq!(
            find(&e, "notifications_settings.future_quiet_hours.from")
                .unwrap()
                .value,
            "22"
        );
        assert_eq!(
            find(&e, "trakt_settings_payload.futureTraktOption")
                .unwrap()
                .value,
            "An"
        );
        assert_eq!(
            find(&e, "player_settings.future_player").unwrap().value,
            "WHITE"
        );
        assert_eq!(
            find(&e, "debrid_settings.debrid_real_debrid_api_key")
                .unwrap()
                .value,
            "hinterlegt"
        );
        // Empty text like a missing value.
        assert_eq!(find(&e, "custom_poster_url_pattern").unwrap().value, "–");
        assert!(!format!("{e:?}").contains("geheim"));
    }

    #[test]
    fn json_text_is_summarized_or_masked() {
        let blob = json!({
            "version": 4,
            "features": {
                // (A) An unknown feature holding JSON text: read like a
                // payload, the token masked, the rest shown.
                "xyz_settings_payload": "{\"accessToken\":\"tok-geheim\",\"mode\":\"fast\"}",
                // (B) A known payload feature that is no JSON object.
                "trakt_settings_payload": "[{\"refresh\":\"rt-geheim\",\"access_token\":\"at-geheim\"}]",
                "player_settings": {
                    // (C) A typed value with JSON text holding a token.
                    "future_blob": {"type": "string", "value": "{\"session\":{\"token\":\"t-geheim\"}}"},
                    // Not JSON, but starts like it and names a secret.
                    "future_broken": {"type": "string", "value": "{token: geheim"},
                    "future_plain": {"type": "string", "value": "{\"mode\":\"none\"}"}
                }
            }
        });
        let e = entries(Platform::Mobile, &blob, de(), Lang::De).entries;
        assert_eq!(
            find(&e, "xyz_settings_payload.accessToken").unwrap().value,
            "hinterlegt"
        );
        assert_eq!(find(&e, "xyz_settings_payload.mode").unwrap().value, "fast");
        // JSON text that is no object: never shown, only its length.
        for (path, value) in [
            ("trakt_settings_payload", "Text (52 Zeichen)"),
            ("player_settings.future_blob", "Text (32 Zeichen)"),
            ("player_settings.future_broken", "Text (14 Zeichen)"),
            ("player_settings.future_plain", "Text (15 Zeichen)"),
        ] {
            assert_eq!(find(&e, path).unwrap().value, value, "{path}");
        }
        assert!(!format!("{e:?}").contains("geheim"), "{e:?}");
    }

    #[test]
    fn only_harmless_text_is_shown() {
        for shown in [
            "WHITE",
            "PERCENTAGE",
            "none",
            "de-DE",
            "pt-BR",
            "#FFFFFFFF",
            "#80FF0000",
            "2160p",
            "1.5x",
            "Ein ganz normaler Satz (kurz)",
            "HEVC, AV1 + H264",
            "7:05",
            "22:30:00",
        ] {
            assert!(harmless(shown), "{shown}");
        }
        for hidden in [
            // URLs, also nested, with the key behind a second `://`.
            "https://v3-cinemeta.strem.io/manifest.json",
            "a://b://c/0123456789abcdefghij",
            "x://y",
            "user@example.com",
            "a/b",
            // Keys: base64, 16 random characters, hex, UUID.
            "dGhpcyBpcyBhIGtleQ==",
            "Zm9vYmFyYmF6cXV4MTIz",
            "a1B2c3D4e5F6g7H8",
            "3f2a9c1e7b4d4e8a",
            "3f2a9c1e-7b4d-4e8a-9f00-123456789abc",
            "token=abc",
            "admin:Geheim1",
            "12:345",
            // Too long, or not ASCII.
            &"a".repeat(41),
            "Wörter",
            "{\"mode\":\"none\"}",
        ] {
            assert!(!harmless(hidden), "{hidden}");
        }
    }

    #[test]
    fn keys_that_are_no_identifiers_are_not_shown() {
        let key = "a1B2c3D4e5F6g7H8";
        let blob = json!({
            "version": 4,
            "features": {
                "addon_states": {
                    // An add-on URL with a key as object key.
                    "https://a.example/0123456789abcdefghij/manifest.json": {"enabled": true},
                    // A 16-character key as object key.
                    key: {"enabled": false},
                    "ok_name": "WHITE"
                },
                "https://b.example/geheim-xyz/manifest.json": "x",
                "future_settings_payload": "{\"https://c.example/c0ffee1234567890/m.json\":1}"
            },
            "nested": {"deep": {"https://d.example/geheim-2": {"x": "geheim-3"}}}
        });
        let e = entries(Platform::Mobile, &blob, de(), Lang::De).entries;
        let text = format!("{e:?}");
        for hidden in ["example", "geheim", key, "0123456789", "c0ffee"] {
            assert!(!text.contains(hidden), "{hidden}: {text}");
        }
        let opaque: Vec<&DiagEntry> = e.iter().filter(|e| e.path.ends_with("[…]")).collect();
        assert_eq!(opaque.len(), 5, "{e:?}");
        assert!(opaque.iter().all(|e| e.label == "Eintrag"), "{e:?}");
        // Not resolved further: the row summarizes the value.
        let states: Vec<&str> = opaque
            .iter()
            .filter(|e| e.path == "addon_states.[…]")
            .map(|e| e.value.as_str())
            .collect();
        assert_eq!(states, ["Objekt (1 Feld)", "Objekt (1 Feld)"]);
        assert_eq!(
            find(&e, "nested.deep.[…]").unwrap().value,
            "Objekt (1 Feld)"
        );
        // Short values below such a key: not shown either.
        assert_eq!(find(&e, "[…]").unwrap().value, "hinterlegt");
        assert_eq!(
            find(&e, "future_settings_payload.[…]").unwrap().value,
            "hinterlegt"
        );
        assert_eq!(find(&e, "addon_states.ok_name").unwrap().value, "WHITE");
    }

    #[test]
    fn raw_keys_decide_secrets_and_opaque_keys_hide_values() {
        let blob = json!({"features": {"unknown_feature": {
            "api-key": "abc123defg",
            "https://x/y": "short",
            "outer": {"x-api-key": {"v": "abc123defg"}, "Auth-Header": 7},
            "plain": "abc123defg"
        }}});
        let e = entries(Platform::Tv, &blob, de(), Lang::De).entries;
        let text = format!("{e:?}");
        // Only the value under the plain identifier is shown.
        assert_eq!(text.matches("abc123defg").count(), 1, "{text}");
        assert!(!text.contains("short"), "{text}");
        assert!(!text.contains("x/y"), "{text}");
        let values = |path: &str| -> Vec<&str> {
            e.iter()
                .filter(|e| e.path == path)
                .map(|e| e.value.as_str())
                .collect()
        };
        assert_eq!(values("unknown_feature.[…]"), ["hinterlegt", "hinterlegt"]);
        assert_eq!(
            values("unknown_feature.outer.[…]"),
            ["hinterlegt", "hinterlegt"]
        );
        assert_eq!(
            find(&e, "unknown_feature.plain").unwrap().value,
            "abc123defg"
        );
    }

    #[test]
    fn hidden_values_and_harmless_ones() {
        let blob = json!({
            "features": {
                "unknown_feature": {
                    "b64": "dGhpcyBpcyBhIGtleSBmb3IgdGVzdHM=",
                    "short_value": "a1B2c3D4e5F6g7H8",
                    "nested_url": "https://a.example/x://b.example/0123456789abcdefghij",
                    "mode": "PERCENTAGE",
                    "color": "#FFFFFFFF",
                    "lang": "de",
                    "size": 42,
                    "scale": 1.25,
                    "on": true,
                    "items": [1, 2, 3],
                    "obj_list": [{"url": "https://a.example/k"}]
                }
            }
        });
        let e = entries(Platform::Tv, &blob, de(), Lang::De).entries;
        let value = |key: &str| {
            find(&e, &format!("unknown_feature.{key}"))
                .unwrap()
                .value
                .clone()
        };
        assert_eq!(value("b64"), "Text (32 Zeichen)");
        assert_eq!(value("short_value"), "Text (16 Zeichen)");
        assert_eq!(value("nested_url"), "Text (52 Zeichen)");
        assert_eq!(value("mode"), "PERCENTAGE");
        assert_eq!(value("color"), "#FFFFFFFF");
        assert_eq!(value("lang"), "de");
        assert_eq!(value("size"), "42");
        assert_eq!(value("scale"), "1,25");
        assert_eq!(value("on"), "An");
        assert_eq!(value("items"), "Liste (3 Einträge)");
        assert_eq!(value("obj_list"), "Liste (1 Eintrag)");
        let text = format!("{e:?}");
        assert!(!text.contains("example"), "{text}");
        let en = entries(Platform::Tv, &blob, Lang::En.texts(), Lang::En).entries;
        assert_eq!(
            find(&en, "unknown_feature.items").unwrap().value,
            "List (3 items)"
        );
    }

    #[test]
    fn huge_texts_are_summarized_quickly() {
        let start = std::time::Instant::now();
        let huge = "a://".repeat(500_000);
        let blob = json!({"features": {"unknown_feature": {
            "huge": huge,
            "huge_json": format!("[{}]", "\"x\",".repeat(200_000) + "1"),
        }}});
        let e = entries(Platform::Tv, &blob, de(), Lang::De).entries;
        assert_eq!(
            find(&e, "unknown_feature.huge").unwrap().value,
            "Text (2000000 Zeichen)"
        );
        assert!(find(&e, "unknown_feature.huge_json").unwrap().summary);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn many_values_are_capped_and_lists_shortened() {
        let mut many = serde_json::Map::new();
        for i in 0..(MAX_ROWS + 7) {
            many.insert(format!("k{i:04}"), json!(i));
        }
        let big: Vec<Value> = (0..100_000).map(|i| json!(format!("eintrag{i}"))).collect();
        many.insert("a_list".to_owned(), Value::Array(big));
        let blob = json!({"features": {"unknown_feature": Value::Object(many)}});
        let d = entries(Platform::Tv, &blob, de(), Lang::De);
        assert_eq!(d.total, MAX_ROWS + 8);
        assert_eq!(d.entries.len(), MAX_ROWS);
        assert_eq!(d.more(), 8);
        let list = &d.entries[0];
        assert_eq!(list.path, "unknown_feature.a_list");
        assert_eq!(list.value, "Liste (100000 Einträge)");
    }

    #[test]
    fn nothing_outside_the_editor_lists_nothing() {
        let blob = json!({
            "version": 1,
            "features": {"theme_settings": {"selected_theme": {"type": "string", "value": "OCEAN"}}}
        });
        assert!(
            entries(Platform::Tv, &blob, de(), Lang::De)
                .entries
                .is_empty()
        );
        assert!(entries(Platform::Tv, &json!({}), de(), Lang::De).total == 0);
        assert_eq!(
            summary(de(), 1),
            "1 synchronisierte Einstellung bleibt außerhalb dieses Editors erhalten."
        );
        assert_eq!(
            summary(de(), 4),
            "4 synchronisierte Einstellungen bleiben außerhalb dieses Editors erhalten."
        );
        let en = Lang::En.texts();
        assert_eq!(
            summary(en, 4),
            "4 synced settings are preserved outside this editor."
        );
        assert_eq!(
            summary(en, 1),
            "1 synced setting is preserved outside this editor."
        );
    }
}
