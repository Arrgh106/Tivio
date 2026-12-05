//! The rules of the central integrations, without the database ("wer
//! zuletzt ändert, gewinnt"): what to write into a settings snapshot and
//! what to do with a profile's access keys.
//!
//! Every value and key Root sets carries a rollout version (a new one with
//! every change Root saves). Tivio remembers the version it delivered last
//! to each device state of a profile and to its keys. A version is
//! delivered once: written if the profile has another value, only
//! remembered if it already has the standard. Until Root changes that value
//! again, whatever the app sets afterwards stays. A version not delivered
//! yet (e.g. after a conflict) is retried in the next round, always with
//! the current standard, so an older Root change Root already replaced is
//! never written. A device state first seen gets every standard.
//!
//! A key Root removed (tombstone) is deleted only from the profiles whose
//! key still is the one distributed last.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::settings_schema::services::{self, Item, Section, ServiceSetting};
use crate::settings_schema::{self as schema, Field, Platform};

/// What Root has set; a setting or key not in here is "nicht festgelegt"
/// and is not distributed.
#[derive(Debug, Clone, Default)]
pub struct Standards {
    /// Setting id (`services.json`, section "integrationen") → value.
    pub values: BTreeMap<String, ValueStandard>,
    /// Provider → key standard.
    pub keys: BTreeMap<String, KeyStandard>,
    /// Provider → key Root removed (tombstone); not in `keys`.
    pub removed_keys: BTreeMap<String, RemovedKey>,
}

impl Standards {
    /// The standard value of setting `id`, `None`: "nicht festgelegt".
    pub fn value(&self, id: &str) -> Option<&Value> {
        self.values.get(id).map(|s| &s.value)
    }
}

/// A standard value.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueStandard {
    /// In the form of [`ServiceSetting::shown_field`].
    pub value: Value,
    /// Rollout version: a new one with every change Root saves.
    pub version: i64,
}

/// A standard access key.
#[derive(Debug, Clone)]
pub struct KeyStandard {
    pub provider: String,
    pub field: String,
    /// The key; `None` when it cannot be read (unsealing failed).
    pub plain: Option<String>,
    /// [`key_hash`] of the key.
    pub hash: String,
    /// Rollout version: a new one with every change of the key.
    pub version: i64,
}

/// A standard access key Root removed: profiles whose key still is this
/// one lose it.
#[derive(Debug, Clone)]
pub struct RemovedKey {
    pub provider: String,
    pub field: String,
    /// [`key_hash`] of the key distributed last.
    pub hash: String,
    /// Rollout version of the removal.
    pub version: i64,
}

/// The versions delivered to one device state or to the keys of one
/// profile: setting id (or provider) → version. Missing = nothing
/// delivered yet (version 0).
pub type Delivered = HashMap<String, i64>;

/// Whether `version` still has to be delivered where `delivered` was.
fn pending(delivered: &Delivered, id: &str, version: i64) -> bool {
    delivered.get(id).copied().unwrap_or(0) < version
}

/// What to do in one snapshot (one profile, one device).
#[derive(Debug, Clone, PartialEq)]
pub struct BlobPlan {
    /// The snapshot with the standards written; `None`: nothing to write.
    pub new_blob: Option<Value>,
    /// (setting id, version) to remember as delivered once `new_blob` is
    /// written (or right away without one): every value written and every
    /// pending one the snapshot already holds.
    pub deliver: Vec<(String, i64)>,
}

/// What to do with a profile's key of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Store the standard key, then remember its version.
    Put,
    /// Delete the profile's key (the one Root removed), then remember the
    /// version of the removal.
    Delete,
    /// Only remember the version: the profile already has the standard,
    /// or (removal) it has another key or none.
    Deliver,
    /// Delivered already: leave the profile's key alone.
    Nothing,
}

/// sha256 (hex) of an access key without leading and trailing white space
/// (Unicode `White_Space`), as `tivio.integration_key_hashes` computes it.
pub fn key_hash(plain: &str) -> String {
    hex::encode(Sha256::digest(plain.trim().as_bytes()))
}

/// JSON `null` or `""`.
fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

/// The setting `id` of the integrations section.
pub(crate) fn integration_setting(id: &str) -> Option<&'static ServiceSetting> {
    services::sections()
        .iter()
        .filter(|(section, _)| *section == Section::Integrations)
        .flat_map(|(_, groups)| groups.iter())
        .flat_map(|g| g.items.iter())
        .find_map(|item| match item {
            Item::Setting(s) if s.id == id => Some(s),
            _ => None,
        })
}

/// The field of standard `id` on `platform` and the value to write there
/// ([`services::to_platform`]); `None` for a setting or value the device
/// does not know, a read-only field and an id outside the integrations
/// section.
fn target(id: &str, platform: Platform, value: &Value) -> Option<(&'static Field, Value)> {
    let setting = integration_setting(id)?;
    let field = setting.field(platform)?;
    let target = services::to_platform(setting, platform, value)?;
    (!field.readonly).then_some((field, target))
}

/// Whether `blob` holds `target` in `field` (both read in the field's form).
fn holds(platform: Platform, blob: &Value, field: &Field, target: &Value) -> bool {
    schema::stored(platform.schema(), &field.path, blob)
        .filter(|v| !is_empty(v))
        .is_some_and(|stored| {
            schema::same(
                field,
                &schema::coerce(field, &stored),
                &schema::coerce(field, target),
            )
        })
}

/// Plans writing the standards not delivered yet into `blob`, the snapshot
/// of `platform`; `delivered` is what Tivio delivered there (empty for a
/// snapshot first seen: it gets every standard). A delivered version is
/// left alone whatever the snapshot holds. Only the affected paths change,
/// written like the settings pages do ([`schema::apply`]).
pub fn plan_blob(
    standards: &Standards,
    platform: Platform,
    blob: &Value,
    delivered: &Delivered,
) -> BlobPlan {
    let mut changes: Vec<(&Field, Value)> = Vec::new();
    let mut deliver = Vec::new();
    for (id, standard) in &standards.values {
        if !pending(delivered, id, standard.version) {
            continue;
        }
        let Some((field, target)) = target(id, platform, &standard.value) else {
            continue;
        };
        if !holds(platform, blob, field, &target) {
            changes.push((field, target));
        }
        deliver.push((id.clone(), standard.version));
    }
    let new_blob = (!changes.is_empty()).then(|| {
        let mut out = blob.clone();
        schema::apply(platform.schema(), &mut out, &changes);
        out
    });
    BlobPlan { new_blob, deliver }
}

/// The settings with a standard whose value in `blob` (the snapshot of
/// `platform`) differs from it now, in standards order. Settings the device
/// does not know are left out.
pub fn differing(standards: &Standards, platform: Platform, blob: &Value) -> Vec<String> {
    standards
        .values
        .iter()
        .filter(|(id, standard)| {
            target(id, platform, &standard.value)
                .is_some_and(|(field, target)| !holds(platform, blob, field, &target))
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// What to do with a profile's key of a provider with a standard key:
/// `stored_hash` is the [`key_hash`] of the profile's key, `delivered` the
/// versions delivered to the profile's keys. A new version is put also over
/// a key of the profile's own; the caller can only put a key that is
/// readable ([`KeyStandard::plain`]).
pub fn plan_key(
    standard: &KeyStandard,
    stored_hash: Option<&str>,
    delivered: &Delivered,
) -> KeyAction {
    if !pending(delivered, &standard.provider, standard.version) {
        KeyAction::Nothing
    } else if stored_hash == Some(standard.hash.as_str()) {
        KeyAction::Deliver
    } else {
        KeyAction::Put
    }
}

/// What to do with a profile's key of a provider whose key Root removed:
/// delete it only when it still is the key distributed last.
pub fn plan_key_removed(
    removed: &RemovedKey,
    stored_hash: Option<&str>,
    delivered: &Delivered,
) -> KeyAction {
    if !pending(delivered, &removed.provider, removed.version) {
        KeyAction::Nothing
    } else if stored_hash == Some(removed.hash.as_str()) {
        KeyAction::Delete
    } else {
        KeyAction::Deliver
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::settings_schema::{self as schema, Platform};

    /// Standards with version 1 each.
    fn standards(values: &[(&str, Value)]) -> Standards {
        Standards {
            values: values
                .iter()
                .map(|(id, v)| {
                    (
                        (*id).to_owned(),
                        ValueStandard {
                            value: v.clone(),
                            version: 1,
                        },
                    )
                })
                .collect(),
            ..Standards::default()
        }
    }

    fn delivered(entries: &[(&str, i64)]) -> Delivered {
        entries
            .iter()
            .map(|(id, v)| ((*id).to_owned(), *v))
            .collect()
    }

    fn tv_blob(entries: &[(&str, Value)]) -> Value {
        let mut blob = json!({"version": 1, "features": {}});
        for (path, value) in entries {
            let field = Platform::Tv.schema().field(path).expect("known path");
            schema::write(
                Platform::Tv.schema(),
                &mut blob,
                path,
                &field.blob_type,
                value.clone(),
            );
        }
        blob
    }

    fn tv_value(blob: &Value, path: &str) -> Option<Value> {
        schema::stored(Platform::Tv.schema(), path, blob)
    }

    const LANG: &str = "tmdb_settings.tmdb_language";

    #[test]
    fn key_hash_trims_white_space() {
        assert_eq!(
            key_hash("ik"),
            "72a7ab318788b3628e9f10ad3dcb0ee63eeb1dd0ce0f246fdab0740a391f8fae"
        );
        assert_eq!(key_hash(" \u{a0}ik\n\u{3000}"), key_hash("ik"));
    }

    #[test]
    fn pending_version_is_written_and_delivered() {
        let blob = tv_blob(&[(LANG, json!("it"))]);
        let mut std = standards(&[("tmdb_language", json!("de"))]);
        std.values.get_mut("tmdb_language").unwrap().version = 7;
        // Nothing delivered yet, or an older version: written, whatever the
        // snapshot holds.
        for done in [delivered(&[]), delivered(&[("tmdb_language", 6)])] {
            let plan = plan_blob(&std, Platform::Tv, &blob, &done);
            assert_eq!(
                tv_value(&plan.new_blob.expect("written"), LANG),
                Some(json!("de"))
            );
            assert_eq!(plan.deliver, vec![("tmdb_language".to_owned(), 7)]);
        }
    }

    #[test]
    fn delivered_version_is_left_alone() {
        // The app changed the value after delivery (or set it back to the
        // default, or removed it): nothing to write, nothing to remember.
        let mut std = standards(&[("tmdb_language", json!("de"))]);
        std.values.get_mut("tmdb_language").unwrap().version = 7;
        for blob in [
            tv_blob(&[(LANG, json!("it"))]),
            tv_blob(&[(LANG, json!("en"))]),
            tv_blob(&[(LANG, json!(""))]),
            json!({"version": 1, "features": {}}),
        ] {
            for done in [7, 8] {
                let plan = plan_blob(
                    &std,
                    Platform::Tv,
                    &blob,
                    &delivered(&[("tmdb_language", done)]),
                );
                assert_eq!(plan.new_blob, None);
                assert!(plan.deliver.is_empty());
            }
        }
    }

    #[test]
    fn equal_value_is_delivered_without_writing() {
        let blob = tv_blob(&[(LANG, json!("de"))]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", json!("de"))]),
            Platform::Tv,
            &blob,
            &Delivered::new(),
        );
        assert_eq!(plan.new_blob, None);
        assert_eq!(plan.deliver, vec![("tmdb_language".to_owned(), 1)]);
    }

    #[test]
    fn only_pending_values_are_written() {
        let blob = tv_blob(&[
            (LANG, json!("it")),
            ("tmdb_settings.tmdb_enabled", json!(false)),
        ]);
        let std = standards(&[
            ("tmdb_language", json!("de")),
            ("tmdb_enabled", json!(true)),
        ]);
        let plan = plan_blob(
            &std,
            Platform::Tv,
            &blob,
            &delivered(&[("tmdb_enabled", 1)]),
        );
        let new = plan.new_blob.expect("written");
        assert_eq!(tv_value(&new, LANG), Some(json!("de")));
        assert_eq!(
            tv_value(&new, "tmdb_settings.tmdb_enabled"),
            Some(json!(false))
        );
        assert_eq!(plan.deliver, vec![("tmdb_language".to_owned(), 1)]);
    }

    #[test]
    fn unset_standard_is_not_written() {
        let blob = tv_blob(&[(LANG, json!("en"))]);
        let plan = plan_blob(
            &standards(&[("tmdb_enabled", json!(true))]),
            Platform::Tv,
            &blob,
            &Delivered::new(),
        );
        let new = plan.new_blob.expect("tmdb_enabled written");
        assert_eq!(tv_value(&new, LANG), Some(json!("en")));
        assert!(plan.deliver.iter().all(|(id, _)| id == "tmdb_enabled"));
        let plan = plan_blob(&standards(&[]), Platform::Tv, &blob, &Delivered::new());
        assert_eq!(plan.new_blob, None);
        assert!(plan.deliver.is_empty());
    }

    #[test]
    fn unknown_on_platform_is_skipped() {
        // tmdb_modern_home exists on TV only.
        let blob = json!({"version": 1, "features": {"x": {"y": 1}}});
        let std = standards(&[("tmdb_modern_home", json!(true))]);
        let plan = plan_blob(&std, Platform::Mobile, &blob, &Delivered::new());
        assert_eq!(plan.new_blob, None);
        assert!(plan.deliver.is_empty());
        assert!(differing(&std, Platform::Mobile, &blob).is_empty());
        // An id that is no integration setting is skipped too.
        let plan = plan_blob(
            &standards(&[("trakt_days_cap", json!(30)), ("nope", json!(1))]),
            Platform::Tv,
            &blob,
            &Delivered::new(),
        );
        assert_eq!(plan.new_blob, None);
    }

    #[test]
    fn other_blob_content_untouched() {
        let mut blob = tv_blob(&[(LANG, json!("en"))]);
        blob["features"]["tmdb_settings"]["unknown_key"] = json!({"type": "x", "value": [1, 2]});
        blob["features"]["other_feature"] = json!({"a": {"type": "int", "value": 7}});
        blob["extra"] = json!("keep");
        let plan = plan_blob(
            &standards(&[("tmdb_language", json!("de"))]),
            Platform::Tv,
            &blob,
            &Delivered::new(),
        );
        let mut new = plan.new_blob.expect("written");
        assert_eq!(tv_value(&new, LANG), Some(json!("de")));
        // Putting the old value back gives the old blob exactly.
        new["features"]["tmdb_settings"]["tmdb_language"] =
            blob["features"]["tmdb_settings"]["tmdb_language"].clone();
        assert_eq!(new.to_string(), blob.to_string());
    }

    #[test]
    fn stored_text_forms_count_as_equal() {
        // An app stored `true` as text: typed entry with a string tag, a
        // boolean entry with a string value, or a plain value.
        const ENABLED: &str = "tmdb_settings.tmdb_enabled";
        for stored in [
            json!({"type": "string", "value": "true"}),
            json!({"type": "boolean", "value": "true"}),
            json!("true"),
        ] {
            let blob =
                json!({"version": 1, "features": {"tmdb_settings": {"tmdb_enabled": stored}}});
            let on = standards(&[("tmdb_enabled", json!(true))]);
            let plan = plan_blob(&on, Platform::Tv, &blob, &Delivered::new());
            assert_eq!(plan.new_blob, None);
            assert_eq!(plan.deliver, vec![("tmdb_enabled".to_owned(), 1)]);
            assert!(differing(&on, Platform::Tv, &blob).is_empty());
            let off = standards(&[("tmdb_enabled", json!(false))]);
            let plan = plan_blob(&off, Platform::Tv, &blob, &Delivered::new());
            let new = plan.new_blob.expect("written");
            assert_eq!(
                schema::coerce(
                    Platform::Tv.schema().field(ENABLED).unwrap(),
                    &tv_value(&new, ENABLED).unwrap()
                ),
                json!(false)
            );
            assert_eq!(differing(&off, Platform::Tv, &blob), vec!["tmdb_enabled"]);
        }
    }

    #[test]
    fn differing_lists_values_other_than_the_standard() {
        let std = standards(&[
            ("tmdb_language", json!("de")),
            ("tmdb_enabled", json!(true)),
        ]);
        let blob = tv_blob(&[
            (LANG, json!("it")),
            ("tmdb_settings.tmdb_enabled", json!(true)),
        ]);
        assert_eq!(differing(&std, Platform::Tv, &blob), vec!["tmdb_language"]);
        // Not stored differs too.
        let blob = tv_blob(&[(LANG, json!("de"))]);
        assert_eq!(differing(&std, Platform::Tv, &blob), vec!["tmdb_enabled"]);
    }

    fn key(plain: &str, version: i64) -> KeyStandard {
        KeyStandard {
            provider: "tmdb".to_owned(),
            field: "api_key".to_owned(),
            plain: Some(plain.to_owned()),
            hash: key_hash(plain),
            version,
        }
    }

    #[test]
    fn new_key_version_is_put_over_any_key() {
        let neu = key("neu", 5);
        for stored in [None, Some(key_hash("eigen")), Some(key_hash("alt"))] {
            for done in [delivered(&[]), delivered(&[("tmdb", 4)])] {
                assert_eq!(
                    plan_key(&neu, stored.as_deref(), &done),
                    KeyAction::Put,
                    "{stored:?}"
                );
            }
        }
        // Already the standard: only remembered.
        assert_eq!(
            plan_key(&neu, Some(&key_hash("neu")), &Delivered::new()),
            KeyAction::Deliver
        );
    }

    #[test]
    fn delivered_key_is_left_alone() {
        let neu = key("neu", 5);
        for stored in [None, Some(key_hash("eigen")), Some(key_hash("neu"))] {
            assert_eq!(
                plan_key(&neu, stored.as_deref(), &delivered(&[("tmdb", 5)])),
                KeyAction::Nothing
            );
        }
    }

    #[test]
    fn removed_key_deletes_only_the_key_distributed_last() {
        let removed = RemovedKey {
            provider: "tmdb".to_owned(),
            field: "api_key".to_owned(),
            hash: key_hash("alt"),
            version: 9,
        };
        let done = delivered(&[("tmdb", 5)]);
        assert_eq!(
            plan_key_removed(&removed, Some(&key_hash("alt")), &done),
            KeyAction::Delete
        );
        assert_eq!(
            plan_key_removed(&removed, Some(&key_hash("eigen")), &done),
            KeyAction::Deliver
        );
        assert_eq!(plan_key_removed(&removed, None, &done), KeyAction::Deliver);
        // Removal delivered: the same key entered again stays.
        assert_eq!(
            plan_key_removed(&removed, Some(&key_hash("alt")), &delivered(&[("tmdb", 9)])),
            KeyAction::Nothing
        );
    }
}
