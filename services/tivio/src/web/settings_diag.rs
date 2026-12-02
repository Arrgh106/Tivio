//! „Sync-Diagnose“ below the TV and mobile settings (like the Nuvio
//! dashboard's "Sync diagnostics"): the values of the device's snapshot this
//! page does not edit and that are not edited on the Services page either,
//! read-only. Saving keeps them as stored (see [`schema::apply`]).
//!
//! Listed are
//! - keys the schema does not know (newer app versions, unknown features),
//! - settings the schema knows but this page no longer offers and Services
//!   does not edit (Debrid, see [`services::moved`]),
//! - settings the page shows read-only (`readonly`).
//!
//! Not listed: settings the page edits (shown or hidden by a condition),
//! settings written along with them (`also`, `also_scaled`,
//! `also_by_value`: the editor overwrites them), settings and access keys
//! edited on Services ([`services::on_services`]), and `version`.
//!
//! The snapshot's storage forms are read as in [`crate::settings_schema`]:
//! typed entries show their `value`, payload features (JSON text) their
//! keys. Nested objects become dot paths down to the values; lists (and
//! objects nested too deep) are shown as compact JSON, shortened.
//!
//! Values: on/off as „An“/„Aus“, text as is, `null` and empty text as
//! „–“.
//!
//! Secrets are never shown: access keys mirrored in the snapshot
//! (`credentials`) and every value whose path has a segment that looks like
//! one ([`looks_secret`]) show only „hinterlegt“.

use std::collections::HashSet;

use serde_json::Value;

use crate::i18n::{Lang, Texts};
use crate::settings_schema::{Kind, Platform, Schema, Storage, number_text, services};

/// Longest value shown (characters), longer ones end in „…“.
const VALUE_MAX_CHARS: usize = 120;
/// Nesting below a setting shown as dot paths; deeper objects as JSON.
const MAX_DEPTH: usize = 6;
/// Parts of a path segment (lower case, without `_`/`-`) that mark a
/// secret.
const SECRET_PARTS: &[&str] = &[
    "key",
    "token",
    "secret",
    "password",
    "passwd",
    "clientid",
    "auth",
    "credential",
    "cookie",
];

/// One value of the diagnosis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiagEntry {
    /// The schema's label, or the key made readable.
    pub(super) label: String,
    /// Dot path in the snapshot (`feature.key[.sub…]`).
    pub(super) path: String,
    pub(super) value: String,
    /// The value is JSON (shown in monospace).
    pub(super) code: bool,
}

/// A value of the snapshot with its path and the setting it belongs to
/// (`feature.key`, or the top-level key).
struct Leaf<'b> {
    setting: String,
    path: String,
    value: &'b Value,
}

/// The diagnosis of `blob`, `platform`'s snapshot, sorted by path.
pub(super) fn entries(platform: Platform, blob: &Value, t: &Texts, lang: Lang) -> Vec<DiagEntry> {
    let schema = platform.schema();
    let mut leaves = Vec::new();
    let mut parsed = Vec::new();
    if let Some(root) = blob.as_object() {
        for (key, value) in root {
            match (key.as_str(), value) {
                ("version", _) => {}
                ("features", Value::Object(features)) => {
                    for (feature, value) in features {
                        match schema.storage_of(feature) {
                            Storage::Payload => match payload_object(value) {
                                Some(object) => parsed.push((feature.as_str(), object)),
                                None => flatten(feature, feature.clone(), value, 0, &mut leaves),
                            },
                            storage => feature_leaves(storage, feature, value, &mut leaves),
                        }
                    }
                }
                _ => flatten(key, key.clone(), value, 0, &mut leaves),
            }
        }
    }
    for (feature, object) in &parsed {
        if let Value::Object(map) = object {
            for (key, value) in map {
                let setting = format!("{feature}.{key}");
                flatten(&setting, setting.clone(), value, 0, &mut leaves);
            }
        }
    }
    let written = written_along(platform, schema);
    let mut out: Vec<DiagEntry> = leaves
        .into_iter()
        .filter(|leaf| !covered(platform, schema, &written, &leaf.setting))
        .map(|leaf| entry(platform, schema, &leaf, t, lang))
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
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
        flatten(&setting, setting.clone(), value, 0, out);
    }
}

/// Non-empty objects become dot paths down to their values.
fn flatten<'b>(
    setting: &str,
    path: String,
    value: &'b Value,
    depth: usize,
    out: &mut Vec<Leaf<'b>>,
) {
    match value {
        Value::Object(map) if !map.is_empty() && depth < MAX_DEPTH => {
            for (key, inner) in map {
                flatten(setting, format!("{path}.{key}"), inner, depth + 1, out);
            }
        }
        _ => out.push(Leaf {
            setting: setting.to_owned(),
            path,
            value,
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
/// Services page.
fn covered(platform: Platform, schema: &Schema, written: &HashSet<&str>, setting: &str) -> bool {
    services::on_services(platform, setting)
        || written.contains(setting)
        || schema.field(setting).is_some_and(|f| {
            !services::moved(platform, &f.path) && !f.readonly && f.kind != Kind::Secret
        })
}

fn entry(platform: Platform, schema: &Schema, leaf: &Leaf<'_>, t: &Texts, lang: Lang) -> DiagEntry {
    let field = schema.field(&leaf.setting);
    let label = match field {
        Some(f) if leaf.path == leaf.setting => f.label(lang).to_owned(),
        _ => humanize(leaf.path.rsplit('.').next().unwrap_or(&leaf.path)),
    };
    let secret = field.is_some_and(|f| f.kind == Kind::Secret)
        || platform
            .schema()
            .credentials
            .iter()
            .any(|c| c.paths().any(|p| p == leaf.setting))
        || leaf.path.split('.').any(looks_secret)
        || has_secret_key(leaf.value);
    let (value, code) = if secret {
        let empty = match leaf.value {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        };
        let text = if empty { "–" } else { t.settings_diag_stored };
        (text.to_owned(), false)
    } else {
        value_text(leaf.value, t, lang)
    };
    DiagEntry {
        label,
        path: leaf.path.clone(),
        value,
        code,
    }
}

/// Whether a path segment looks like it names a secret (case-insensitive,
/// `_`/`-` ignored, as part of the segment: `apiKey`, `access_token` …).
pub(super) fn looks_secret(segment: &str) -> bool {
    let normal: String = segment
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    SECRET_PARTS.iter().any(|part| normal.contains(part))
}

/// Whether a list or object holds a key that looks like a secret.
fn has_secret_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| looks_secret(k) || has_secret_key(v)),
        Value::Array(items) => items.iter().any(has_secret_key),
        _ => false,
    }
}

fn value_text(value: &Value, t: &Texts, lang: Lang) -> (String, bool) {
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
        Value::String(s) => (shorten(s), false),
        other => (shorten(&other.to_string()), true),
    }
}

/// At most [`VALUE_MAX_CHARS`] characters, ending in „…“ when shortened.
fn shorten(text: &str) -> String {
    if text.chars().count() <= VALUE_MAX_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(VALUE_MAX_CHARS - 1).collect();
    out.push('…');
    out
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
        for s in ["subtitle_size", "selected_theme", "player_settings"] {
            assert!(!looks_secret(s), "{s}");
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
        let e = entries(Platform::Tv, &blob, de(), Lang::De);
        let paths: Vec<&str> = e.iter().map(|e| e.path.as_str()).collect();
        // Edited here, written along, or on Services: not listed.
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
        assert_eq!(
            find(&e, "unknown_feature.accounts").unwrap().value,
            "hinterlegt"
        );
        let text = format!("{e:?}");
        assert!(!text.contains("geheim"), "{text}");
        let list = find(&e, "unknown_feature.list").unwrap();
        assert_eq!(list.value, r#"["a","b"]"#);
        assert!(list.code);
        assert_eq!(find(&e, "unknown_feature.ratio").unwrap().value, "1,5");
        assert_eq!(find(&e, "unknown_feature.nothing").unwrap().value, "–");
        let long = &find(&e, "unknown_feature.long").unwrap().value;
        assert_eq!(long.chars().count(), VALUE_MAX_CHARS);
        assert!(long.ends_with('…'));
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
        let e = entries(Platform::Mobile, &blob, de(), Lang::De);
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
    fn nothing_outside_the_editor_lists_nothing() {
        let blob = json!({
            "version": 1,
            "features": {"theme_settings": {"selected_theme": {"type": "string", "value": "OCEAN"}}}
        });
        assert!(entries(Platform::Tv, &blob, de(), Lang::De).is_empty());
        assert!(entries(Platform::Tv, &json!({}), de(), Lang::De).is_empty());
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
