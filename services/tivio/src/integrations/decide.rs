//! The rules of the central integrations, without the database: whether a
//! profile follows a standard or keeps its own adjustment ("Weg B"), and
//! what to write into a settings snapshot and which keys to put or delete.
//!
//! A value follows when one of these holds (otherwise it is the profile's
//! own adjustment and is never overwritten):
//! - it is the current standard,
//! - the device's snapshot is new (first seen since the migration),
//! - it is the value Tivio distributed last to this profile and device (of
//!   any age: the profile did not change it, so it gets the next standard),
//! - it is an earlier value Tivio distributed there (the ledger keeps them
//!   all: apps push back old snapshots unguarded) and the last distribution
//!   of this setting there is less than [`DEFAULT_GRACE`] old. Later an
//!   earlier standard is the profile's own (a family member chose it),
//! - it is empty (not stored, JSON `null`, `""`) or the device's default
//!   from `tv.json` / `mobile.json`, and Tivio has not yet distributed this
//!   setting to this profile and device, or did so less than
//!   [`DEFAULT_GRACE`] ago (an app writing back its state from before the
//!   distribution). Later an empty or default value is the profile's own:
//!   a family member switched it back.
//!
//! An access key follows when it is missing or its hash is in the ledger.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::settings_schema::services::{self, Item, Section, ServiceSetting};
use crate::settings_schema::{self as schema, Field, Platform};

/// What Root has set; a setting or key not in here is "nicht festgelegt"
/// and is not distributed.
#[derive(Debug, Clone, Default)]
pub struct Standards {
    /// Setting id (`services.json`, section "integrationen") → value in the
    /// form of [`ServiceSetting::shown_field`].
    pub values: BTreeMap<String, Value>,
    /// Setting id → rollout version of its value in `values`: a new one
    /// with every change Root saves (migration 29).
    pub versions: BTreeMap<String, i64>,
    /// Provider → key standard.
    pub keys: BTreeMap<String, KeyStandard>,
    /// Provider → key Root removed (tombstone); not in `keys`.
    pub removed_keys: BTreeMap<String, RemovedKey>,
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

/// How long after Tivio distributed a setting to a device a value from
/// before still follows: an empty value or the device default after the
/// first distribution, an earlier standard after the latest one (see the
/// module docs).
pub const DEFAULT_GRACE: Duration = Duration::from_secs(10 * 60);

/// What Tivio distributed to one profile on one device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceLedger {
    /// (setting id, [`value_hash`] as written on this device).
    pub entries: HashSet<(String, String)>,
    /// Setting ids first distributed here more than [`DEFAULT_GRACE`] ago:
    /// an empty value or the default no longer follows for them.
    pub settled: HashSet<String>,
    /// Setting ids last distributed here less than [`DEFAULT_GRACE`] ago:
    /// only for them an earlier value in `entries` follows.
    pub recent: HashSet<String>,
    /// Setting id → [`value_hash`] of the value distributed here last; it
    /// follows at any age.
    pub last: HashMap<String, String>,
}

/// Whether a profile follows the standard of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stance {
    Follows,
    Own,
}

/// What to do in one snapshot (one profile, one device).
#[derive(Debug, Clone, PartialEq)]
pub struct BlobPlan {
    /// The snapshot with the standards written; `None`: nothing to write.
    pub new_blob: Option<Value>,
    /// Ledger entries to record as distributed last (setting id,
    /// [`value_hash`] of the value as written on this device, i.e. after
    /// [`services::to_platform`]): every value written, and a value already
    /// equal to the standard unless it is the last distributed already.
    pub record: Vec<(String, String)>,
    /// Settings with a standard that this profile adjusted itself
    /// (differing from the standard).
    pub own: Vec<String>,
}

/// What to do with a profile's access key of a provider with a standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Store the standard key (missing, or a key Tivio distributed before).
    Put,
    /// It already is the standard key.
    Keep,
    /// The profile's own key: leave it.
    Own,
}

/// sha256 (hex) of the canonical JSON form of `v`: object keys sorted, no
/// white space.
pub fn value_hash(v: &Value) -> String {
    hex::encode(Sha256::digest(canonical(v).to_string().as_bytes()))
}

fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> =
                map.iter().map(|(k, v)| (k, canonical(v))).collect();
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(k, v)| (k.clone(), v))
                    .collect::<Map<_, _>>(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// sha256 (hex) of an access key without leading and trailing white space
/// (Unicode `White_Space`), as the ledger stores it.
pub fn key_hash(plain: &str) -> String {
    hex::encode(Sha256::digest(plain.trim().as_bytes()))
}

/// Not stored, JSON `null` or `""`.
fn is_empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(_) => false,
    }
}

/// Whether the stored value of a setting follows the standard: `ledger`
/// holds the [`value_hash`]es distributed for this setting to this profile
/// and device that still follow ([`DeviceLedger::recent`]), `default` is the device's default, `new_blob` marks a
/// snapshot first seen since the migration, `settled` that the setting was
/// first distributed here more than [`DEFAULT_GRACE`] ago (empty and
/// default then no longer follow). Values are compared by [`value_hash`],
/// so callers pass them in one form (see [`plan_blob`]).
pub fn stance(
    stored: Option<&Value>,
    default: Option<&Value>,
    ledger: &HashSet<String>,
    new_blob: bool,
    settled: bool,
) -> Stance {
    let hash = stored.filter(|v| !is_empty(Some(v))).map(value_hash);
    let distributed = hash.as_ref().is_some_and(|h| ledger.contains(h));
    let empty_or_default = match &hash {
        None => true,
        Some(h) => default.is_some_and(|d| value_hash(d) == *h),
    };
    let follows = new_blob || distributed || (!settled && empty_or_default);
    if follows {
        Stance::Follows
    } else {
        Stance::Own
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

/// Plans writing `standards.values` into `blob`, the snapshot of `platform`.
/// `ledger` is what Tivio distributed to this profile on this device.
///
/// Each value is translated with [`services::to_platform`]; a setting or
/// value the device does not know, a read-only field and an id outside the
/// integrations section are left out. A following value that differs is
/// written; following values are recorded whether written or already
/// equal. A stored value equal to the standard counts as following (not
/// written, recorded, so later standards reach the profile). Any other own
/// adjustment is never written and is listed in `own`. Only the affected
/// paths change, written like the settings pages do ([`schema::apply`]).
pub fn plan_blob(
    standards: &Standards,
    platform: Platform,
    blob: &Value,
    ledger: &DeviceLedger,
    new_blob: bool,
) -> BlobPlan {
    let schema = platform.schema();
    let mut changes: Vec<(&Field, Value)> = Vec::new();
    let mut record = Vec::new();
    let mut own = Vec::new();
    for (id, value) in &standards.values {
        let Some(setting) = integration_setting(id) else {
            continue;
        };
        let (Some(field), Some(target)) = (
            setting.field(platform),
            services::to_platform(setting, platform, value),
        ) else {
            continue;
        };
        if field.readonly {
            continue;
        }
        // Stored and default in the field's form, so the hashes compare
        // with those of written values; empty stays empty.
        let stored = schema::stored(schema, &field.path, blob).map(|v| {
            if is_empty(Some(&v)) {
                v
            } else {
                schema::coerce(field, &v)
            }
        });
        let default = schema::coerce(field, &field.default);
        // The last distributed value always follows, earlier ones only
        // shortly after it.
        let seen: HashSet<String> = if ledger.recent.contains(id) {
            ledger
                .entries
                .iter()
                .filter(|(setting_id, _)| setting_id == id)
                .map(|(_, hash)| hash.clone())
                .collect()
        } else {
            ledger.last.get(id).cloned().into_iter().collect()
        };
        // Hashed in the field's form, as the value reads back from the blob.
        let written = schema::coerce(field, &target);
        let equal = stored
            .as_ref()
            .is_some_and(|s| !is_empty(Some(s)) && schema::same(field, s, &written));
        if equal {
            let hash = value_hash(&written);
            if ledger.last.get(id) != Some(&hash) {
                record.push((id.clone(), hash));
            }
            continue;
        }
        let settled = ledger.settled.contains(id);
        match stance(stored.as_ref(), Some(&default), &seen, new_blob, settled) {
            Stance::Own => own.push(id.clone()),
            Stance::Follows => {
                record.push((id.clone(), value_hash(&written)));
                changes.push((field, target));
            }
        }
    }
    let new_blob = (!changes.is_empty()).then(|| {
        let mut out = blob.clone();
        schema::apply(schema, &mut out, &changes);
        out
    });
    BlobPlan {
        new_blob,
        record,
        own,
    }
}

/// What to do with a profile's key of a provider with a standard:
/// `stored_hash` is the [`key_hash`] of its stored key, `ledger` the hashes
/// distributed to it for this provider. The caller can only put a standard
/// whose key is readable ([`KeyStandard::plain`]).
pub fn plan_key(
    standard: &KeyStandard,
    stored_hash: Option<&str>,
    ledger: &HashSet<String>,
) -> KeyAction {
    match stored_hash {
        None => KeyAction::Put,
        Some(h) if h == standard.hash => KeyAction::Keep,
        Some(h) if ledger.contains(h) => KeyAction::Put,
        Some(_) => KeyAction::Own,
    }
}

/// Root removed a key standard: whether to delete the profile's key (only
/// one Tivio distributed).
pub fn plan_key_removed(stored_hash: Option<&str>, ledger: &HashSet<String>) -> bool {
    stored_hash.is_some_and(|h| ledger.contains(h))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::{Value, json};

    use super::*;
    use crate::settings_schema::{self as schema, Platform};

    fn standards(values: &[(&str, Value)]) -> Standards {
        Standards {
            values: values
                .iter()
                .map(|(id, v)| ((*id).to_owned(), v.clone()))
                .collect(),
            ..Standards::default()
        }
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

    /// Entries distributed just now, in this order (recent, not settled;
    /// the last one per setting is the last distributed).
    fn ledger(entries: &[(&str, &Value)]) -> DeviceLedger {
        DeviceLedger {
            entries: entries
                .iter()
                .map(|(id, v)| ((*id).to_owned(), value_hash(v)))
                .collect(),
            settled: HashSet::new(),
            recent: entries.iter().map(|(id, _)| (*id).to_owned()).collect(),
            last: entries
                .iter()
                .map(|(id, v)| ((*id).to_owned(), value_hash(v)))
                .collect(),
        }
    }

    const LANG: &str = "tmdb_settings.tmdb_language";

    #[test]
    fn value_hash_is_canonical() {
        assert_eq!(
            value_hash(&json!({"b": 1, "a": [true, "x"]})),
            value_hash(&serde_json::from_str("{ \"a\": [true, \"x\"], \"b\": 1 }").unwrap())
        );
        // sha256 of `{"a":[true,"x"],"b":1}` and of `"de"`.
        assert_eq!(
            value_hash(&json!({"b": 1, "a": [true, "x"]})),
            "f15ef113d6e0c876b9ea9e90ebc36ad3f8b350d44634ba2fc407e978fb8cebeb"
        );
        assert_eq!(
            value_hash(&json!("de")),
            "fa20977256dfdd5a59989d6975c14a6909be1e3c9cd8bcb45ce4ffc0775c52fb"
        );
    }

    #[test]
    fn key_hash_trims_white_space() {
        assert_eq!(
            key_hash("ik"),
            "72a7ab318788b3628e9f10ad3dcb0ee63eeb1dd0ce0f246fdab0740a391f8fae"
        );
        assert_eq!(key_hash(" \u{a0}ik\n\u{3000}"), key_hash("ik"));
    }

    #[test]
    fn stance_rule() {
        let a = json!("de");
        let default = json!("en");
        let seen: HashSet<String> = [value_hash(&a)].into();
        let none = HashSet::new();
        assert_eq!(
            stance(Some(&a), Some(&default), &seen, false, false),
            Stance::Follows
        );
        assert_eq!(
            stance(Some(&a), Some(&default), &none, false, false),
            Stance::Own
        );
        assert_eq!(
            stance(Some(&a), Some(&default), &none, true, false),
            Stance::Follows
        );
        assert_eq!(
            stance(None, Some(&default), &none, false, false),
            Stance::Follows
        );
        assert_eq!(
            stance(Some(&Value::Null), Some(&default), &none, false, false),
            Stance::Follows
        );
        assert_eq!(
            stance(Some(&json!("")), Some(&default), &none, false, false),
            Stance::Follows
        );
        assert_eq!(
            stance(Some(&default), Some(&default), &none, false, false),
            Stance::Follows
        );
        assert_eq!(stance(Some(&a), None, &none, false, false), Stance::Own);
    }

    #[test]
    fn settled_empty_or_default_is_own() {
        let a = json!("de");
        let default = json!("en");
        let seen: HashSet<String> = [value_hash(&a)].into();
        // Distributed long ago: empty and default are the profile's own ...
        for stored in [None, Some(&Value::Null), Some(&json!("")), Some(&default)] {
            assert_eq!(
                stance(stored, Some(&default), &seen, false, true),
                Stance::Own,
                "{stored:?}"
            );
        }
        // ... a distributed value still follows, and so does a new snapshot.
        assert_eq!(
            stance(Some(&a), Some(&default), &seen, false, true),
            Stance::Follows
        );
        assert_eq!(
            stance(Some(&default), Some(&default), &seen, true, true),
            Stance::Follows
        );
    }

    #[test]
    fn default_follows_only_until_settled() {
        // tmdb_enabled: tv.json default off; Root's standard on, distributed.
        let blob = tv_blob(&[("tmdb_settings.tmdb_enabled", json!(false))]);
        let std = standards(&[("tmdb_enabled", json!(true))]);
        let mut led = ledger(&[("tmdb_enabled", &json!(true))]);
        // Within the grace period: a stale write-back, the standard returns.
        let plan = plan_blob(&std, Platform::Tv, &blob, &led, false);
        assert!(plan.new_blob.is_some());
        assert!(plan.own.is_empty());
        // Settled: switched off by the family member, it stays off.
        led.settled.insert("tmdb_enabled".to_owned());
        let plan = plan_blob(&std, Platform::Tv, &blob, &led, false);
        assert_eq!(plan.new_blob, None);
        assert!(plan.record.is_empty());
        assert_eq!(plan.own, vec!["tmdb_enabled".to_owned()]);
        // Settled for another setting only: tmdb_enabled still follows.
        let mut other = ledger(&[("tmdb_enabled", &json!(true))]);
        other.settled.insert("tmdb_language".to_owned());
        let plan = plan_blob(&std, Platform::Tv, &blob, &other, false);
        assert!(plan.new_blob.is_some());
    }

    #[test]
    fn follows_when_value_was_distributed_earlier() {
        let (a, b) = (json!("de"), json!("fr"));
        // A was distributed, then B; an app wrote back its old state with A.
        let blob = tv_blob(&[(LANG, a.clone())]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob,
            &ledger(&[("tmdb_language", &a), ("tmdb_language", &b)]),
            false,
        );
        let new = plan.new_blob.expect("written");
        assert_eq!(tv_value(&new, LANG), Some(b.clone()));
        assert_eq!(
            plan.record,
            vec![("tmdb_language".to_owned(), value_hash(&b))]
        );
        assert!(plan.own.is_empty());
    }

    #[test]
    fn earlier_standard_is_own_after_grace() {
        let (a, b) = (json!("de"), json!("fr"));
        // A, then B was distributed long ago; the profile has A again.
        let blob = tv_blob(&[(LANG, a.clone())]);
        let mut led = ledger(&[("tmdb_language", &a), ("tmdb_language", &b)]);
        led.recent.clear();
        led.settled.insert("tmdb_language".to_owned());
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob,
            &led,
            false,
        );
        assert_eq!(plan.new_blob, None);
        assert!(plan.record.is_empty());
        assert_eq!(plan.own, vec!["tmdb_language".to_owned()]);
        // The current standard follows (already the last: nothing to
        // record), a new state too.
        let blob_b = tv_blob(&[(LANG, b.clone())]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob_b,
            &led,
            false,
        );
        assert!(plan.own.is_empty());
        assert!(plan.record.is_empty());
        // B, the value distributed last, follows at any age: a new standard
        // C reaches the profile.
        let c = json!("it");
        let plan = plan_blob(
            &standards(&[("tmdb_language", c.clone())]),
            Platform::Tv,
            &blob_b,
            &led,
            false,
        );
        assert!(plan.own.is_empty());
        assert_eq!(
            tv_value(&plan.new_blob.expect("written"), LANG),
            Some(c.clone())
        );
        assert_eq!(
            plan.record,
            vec![("tmdb_language".to_owned(), value_hash(&c))]
        );
        // The standard equal to an earlier, not the last value: recorded,
        // so it becomes the last distributed.
        let plan = plan_blob(
            &standards(&[("tmdb_language", a.clone())]),
            Platform::Tv,
            &blob,
            &led,
            false,
        );
        assert_eq!(plan.new_blob, None);
        assert_eq!(
            plan.record,
            vec![("tmdb_language".to_owned(), value_hash(&a))]
        );
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob,
            &led,
            true,
        );
        assert!(plan.own.is_empty());
        assert!(plan.new_blob.is_some());
    }

    #[test]
    fn own_when_value_never_distributed() {
        let (a, b, c) = (json!("de"), json!("fr"), json!("it"));
        let blob = tv_blob(&[(LANG, c)]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob,
            &ledger(&[("tmdb_language", &a), ("tmdb_language", &b)]),
            false,
        );
        assert_eq!(plan.new_blob, None);
        assert!(plan.record.is_empty());
        assert_eq!(plan.own, vec!["tmdb_language".to_owned()]);
    }

    #[test]
    fn new_blob_takes_all_standards() {
        // The app's own defaults, differing from tv.json and the standards.
        let blob = tv_blob(&[
            (LANG, json!("it")),
            ("tmdb_settings.tmdb_enabled", json!(true)),
            ("mdblist_settings.mdblist_show_imdb", json!(false)),
        ]);
        let std = standards(&[
            ("tmdb_language", json!("de")),
            ("tmdb_enabled", json!(false)),
            ("mdblist_imdb", json!(true)),
        ]);
        let plan = plan_blob(&std, Platform::Tv, &blob, &DeviceLedger::default(), true);
        let new = plan.new_blob.expect("written");
        assert_eq!(tv_value(&new, LANG), Some(json!("de")));
        assert_eq!(
            tv_value(&new, "tmdb_settings.tmdb_enabled"),
            Some(json!(false))
        );
        assert_eq!(
            tv_value(&new, "mdblist_settings.mdblist_show_imdb"),
            Some(json!(true))
        );
        let recorded: HashSet<_> = plan.record.into_iter().collect();
        let expected: HashSet<_> = [
            ("tmdb_language".to_owned(), value_hash(&json!("de"))),
            ("tmdb_enabled".to_owned(), value_hash(&json!(false))),
            ("mdblist_imdb".to_owned(), value_hash(&json!(true))),
        ]
        .into();
        assert_eq!(recorded, expected);
        assert!(plan.own.is_empty());
    }

    #[test]
    fn empty_or_default_follows() {
        // Existing snapshot, no ledger yet: the tv.json default follows.
        let blob = tv_blob(&[(LANG, json!("en"))]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", json!("de"))]),
            Platform::Tv,
            &blob,
            &DeviceLedger::default(),
            false,
        );
        assert_eq!(
            tv_value(&plan.new_blob.expect("written"), LANG),
            Some(json!("de"))
        );
        // Not stored at all, or an empty string.
        for blob in [
            json!({"version": 1, "features": {}}),
            tv_blob(&[(LANG, json!(""))]),
        ] {
            let plan = plan_blob(
                &standards(&[("tmdb_language", json!("de"))]),
                Platform::Tv,
                &blob,
                &DeviceLedger::default(),
                false,
            );
            assert_eq!(
                tv_value(&plan.new_blob.expect("written"), LANG),
                Some(json!("de"))
            );
            assert!(plan.own.is_empty());
        }
    }

    #[test]
    fn unset_standard_is_not_written() {
        let blob = tv_blob(&[(LANG, json!("en"))]);
        let plan = plan_blob(
            &standards(&[("tmdb_enabled", json!(true))]),
            Platform::Tv,
            &blob,
            &DeviceLedger::default(),
            true,
        );
        let new = plan.new_blob.expect("tmdb_enabled written");
        assert_eq!(tv_value(&new, LANG), Some(json!("en")));
        assert!(plan.record.iter().all(|(id, _)| id == "tmdb_enabled"));
        let plan = plan_blob(
            &standards(&[]),
            Platform::Tv,
            &blob,
            &DeviceLedger::default(),
            true,
        );
        assert_eq!(plan.new_blob, None);
        assert!(plan.record.is_empty());
    }

    #[test]
    fn unknown_on_platform_is_skipped() {
        // tmdb_modern_home exists on TV only.
        let blob = json!({"version": 1, "features": {"x": {"y": 1}}});
        let plan = plan_blob(
            &standards(&[("tmdb_modern_home", json!(true))]),
            Platform::Mobile,
            &blob,
            &DeviceLedger::default(),
            true,
        );
        assert_eq!(plan.new_blob, None);
        assert!(plan.record.is_empty());
        assert!(plan.own.is_empty());
        // An id that is no integration setting is skipped too.
        let plan = plan_blob(
            &standards(&[("trakt_days_cap", json!(30)), ("nope", json!(1))]),
            Platform::Tv,
            &blob,
            &DeviceLedger::default(),
            true,
        );
        assert_eq!(plan.new_blob, None);
    }

    #[test]
    fn no_change_when_already_standard() {
        let b = json!("fr");
        let blob = tv_blob(&[(LANG, b.clone())]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob,
            &ledger(&[("tmdb_language", &b)]),
            false,
        );
        assert_eq!(plan.new_blob, None);
        // Already the last distributed: nothing to record again.
        assert!(plan.record.is_empty());
        assert!(plan.own.is_empty());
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
            &DeviceLedger::default(),
            false,
        );
        let mut new = plan.new_blob.expect("written");
        assert_eq!(tv_value(&new, LANG), Some(json!("de")));
        // Putting the old value back gives the old blob exactly.
        new["features"]["tmdb_settings"]["tmdb_language"] =
            blob["features"]["tmdb_settings"]["tmdb_language"].clone();
        assert_eq!(new.to_string(), blob.to_string());
    }

    #[test]
    fn equal_to_standard_is_recorded_as_follows() {
        // Not in the ledger, not the default, not new, but the standard.
        let b = json!("fr");
        let blob = tv_blob(&[(LANG, b.clone())]);
        let plan = plan_blob(
            &standards(&[("tmdb_language", b.clone())]),
            Platform::Tv,
            &blob,
            &DeviceLedger::default(),
            false,
        );
        assert_eq!(plan.new_blob, None);
        assert_eq!(
            plan.record,
            vec![("tmdb_language".to_owned(), value_hash(&b))]
        );
        assert!(plan.own.is_empty());
    }

    #[test]
    fn stored_text_forms_match_ledger_hashes() {
        // An app stored `true` as text: typed entry with a string tag, a
        // boolean entry with a string value, or a plain value.
        const ENABLED: &str = "tmdb_settings.tmdb_enabled";
        let led = ledger(&[("tmdb_enabled", &json!(true))]);
        for stored in [
            json!({"type": "string", "value": "true"}),
            json!({"type": "boolean", "value": "true"}),
            json!("true"),
        ] {
            let blob =
                json!({"version": 1, "features": {"tmdb_settings": {"tmdb_enabled": stored}}});
            // Standard is still `true`: nothing to write, and it hashes like
            // the last distributed value, so nothing to record either.
            let plan = plan_blob(
                &standards(&[("tmdb_enabled", json!(true))]),
                Platform::Tv,
                &blob,
                &led,
                false,
            );
            assert_eq!(plan.new_blob, None);
            assert!(plan.record.is_empty());
            assert!(plan.own.is_empty());
            // Standard changed to `false`: follows through the ledger.
            let plan = plan_blob(
                &standards(&[("tmdb_enabled", json!(false))]),
                Platform::Tv,
                &blob,
                &led,
                false,
            );
            assert!(plan.own.is_empty());
            assert_eq!(
                plan.record,
                vec![("tmdb_enabled".to_owned(), value_hash(&json!(false)))]
            );
            let new = plan.new_blob.expect("written");
            assert_eq!(
                schema::coerce(
                    Platform::Tv.schema().field(ENABLED).unwrap(),
                    &tv_value(&new, ENABLED).unwrap()
                ),
                json!(false)
            );
        }
    }

    fn key(plain: &str) -> KeyStandard {
        KeyStandard {
            provider: "tmdb".to_owned(),
            field: "api_key".to_owned(),
            plain: Some(plain.to_owned()),
            hash: key_hash(plain),
            version: 1,
        }
    }

    #[test]
    fn key_missing_is_put() {
        assert_eq!(plan_key(&key("neu"), None, &HashSet::new()), KeyAction::Put);
    }

    #[test]
    fn key_from_ledger_is_replaced() {
        let old = key_hash("alt");
        let ledger: HashSet<String> = [old.clone()].into();
        assert_eq!(plan_key(&key("neu"), Some(&old), &ledger), KeyAction::Put);
        let new = key_hash("neu");
        assert_eq!(plan_key(&key("neu"), Some(&new), &ledger), KeyAction::Keep);
    }

    #[test]
    fn key_other_is_own() {
        let ledger: HashSet<String> = [key_hash("alt")].into();
        assert_eq!(
            plan_key(&key("neu"), Some(&key_hash("eigen")), &ledger),
            KeyAction::Own
        );
    }

    #[test]
    fn key_removed_deletes_only_ledger_keys() {
        let ledger: HashSet<String> = [key_hash("alt")].into();
        assert!(plan_key_removed(Some(&key_hash("alt")), &ledger));
        assert!(!plan_key_removed(Some(&key_hash("eigen")), &ledger));
        assert!(!plan_key_removed(None, &ledger));
    }
}
