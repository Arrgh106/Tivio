//! The reconciler ("wer zuletzt ändert, gewinnt"): delivers every Root
//! change to every profile of every account once ([`run_once`], at start
//! and every [`INTEGRATIONS_EVERY`], see
//! [`crate::AppState::spawn_integrations`]), lists the profiles whose
//! values differ from the standards now ([`deviations`]) and delivers the
//! standards again on request ([`reset`]). The rules are in [`super::decide`].
//!
//! Per profile first the access keys (they need no device state), then each
//! device state: [`plan_blob`] → `integration_write_blob`, guarded by the
//! `updated_at` read (an app writing in between is a conflict: nothing is
//! remembered, the next round tries again) → `integration_deliver` →
//! `integration_mark_seen`. Each device state and each key is one
//! transaction (write and what is remembered about it): a failure in between
//! leaves neither, so the next round tries again.
//!
//! Access keys still mirrored in a device state (older apps; the dashboard
//! moves them into credential rows when it saves) are left untouched: the
//! written state keeps them exactly ([`plan_blob`] changes only the
//! integration settings). Where a profile has no credential row for a
//! provider, its mirrored key counts as its key when comparing with the
//! standard.
//!
//! Rounds ([`run_once`], [`reset`]) run one at a time in this process
//! ([`lock_rounds`]) and read the standards only once they hold the turn:
//! access keys are not guarded like device states, so a round with
//! standards read before Root's last change would put an old or removed
//! key back. Tivio runs as a single instance (one container), so a
//! process-wide lock suffices; it needs no database connection of its own
//! and is released when a round is dropped (shutdown).
//!
//! The background round ([`run_once_at`]) also delivers the seasonal
//! collections to the profiles ([`crate::central_collections::deliver`]),
//! in the same turn.
//!
//! Logs carry counts only, never values or keys.

use std::collections::HashMap;
use std::time::Duration;

use jiff::civil::Date;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::decide::{
    Delivered, KeyAction, Standards, differing, key_hash, plan_blob, plan_key, plan_key_removed,
};
use super::store;
use crate::db::Error;
use crate::settings_schema::{self as schema, Platform, services};

/// How often [`crate::AppState::spawn_integrations`] reconciles.
pub const INTEGRATIONS_EVERY: Duration = Duration::from_secs(60);

/// What a round did (counts over all profiles).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Device states written.
    pub written: usize,
    /// Device states skipped because an app wrote them meanwhile.
    pub conflicts: usize,
    /// Standard keys stored in a profile.
    pub keys_put: usize,
    /// Keys deleted after Root removed their standard.
    pub keys_deleted: usize,
    /// Profiles whose collections were written ([`run_once_at`] only).
    pub collections: usize,
}

/// A profile whose values differ from the standards now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deviation {
    pub user_id: Uuid,
    pub profile_id: i16,
    pub email: String,
    pub profile_name: String,
    /// Setting ids (`services.json`), in standards order.
    pub settings: Vec<String>,
    /// Providers of the keys.
    pub keys: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct Profile {
    user_id: Uuid,
    profile_id: i32,
    email: String,
    profile_name: String,
}

#[derive(sqlx::FromRow)]
struct Blob {
    user_id: Uuid,
    profile_id: i32,
    platform: String,
    settings_json: Value,
    /// `updated_at` as text, handed back unchanged as the expected version.
    updated_at: String,
    seen: bool,
}

impl Blob {
    fn platform(&self) -> Option<Platform> {
        match self.platform.as_str() {
            "tv" => Some(Platform::Tv),
            "mobile" => Some(Platform::Mobile),
            _ => None,
        }
    }
}

/// Everything a round needs, read once at its start.
struct World {
    standards: Standards,
    profiles: Vec<Profile>,
    blobs: HashMap<(Uuid, i32), Vec<Blob>>,
}

async fn read_world(db: &PgPool, secret: &[u8; 32]) -> Result<World, Error> {
    let standards = store::load(db, secret).await?;
    let profiles: Vec<Profile> = sqlx::query_as(
        "SELECT user_id, profile_id, email, profile_name FROM tivio.integration_profiles()",
    )
    .fetch_all(db)
    .await?;
    let rows: Vec<Blob> = sqlx::query_as(
        "SELECT user_id, profile_id, platform, settings_json, updated_at::text AS updated_at, seen
           FROM tivio.integration_blobs()",
    )
    .fetch_all(db)
    .await?;
    let mut blobs: HashMap<(Uuid, i32), Vec<Blob>> = HashMap::new();
    for blob in rows {
        blobs
            .entry((blob.user_id, blob.profile_id))
            .or_default()
            .push(blob);
    }
    Ok(World {
        standards,
        profiles,
        blobs,
    })
}

/// The state of one profile: what Tivio delivered there and the hashes of
/// its stored keys.
struct ProfileState {
    /// Platform (`tv`, `mobile`, `keys`) → versions delivered.
    delivered: HashMap<String, Delivered>,
    /// (provider, field) → [`key_hash`] of the credential row's key.
    stored_keys: HashMap<(String, String), String>,
}

async fn profile_state(db: &PgPool, user: Uuid, profile: i32) -> Result<ProfileState, Error> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT platform, setting_id, version FROM tivio.integration_delivered_for($1, $2)",
    )
    .bind(user)
    .bind(profile)
    .fetch_all(db)
    .await?;
    let mut delivered: HashMap<String, Delivered> = HashMap::new();
    for (platform, setting, version) in rows {
        delivered
            .entry(platform)
            .or_default()
            .insert(setting, version);
    }
    let stored_keys = stored_keys(db, user, profile).await?;
    Ok(ProfileState {
        delivered,
        stored_keys,
    })
}

/// (provider, field) → [`key_hash`] of the profile's credential rows.
async fn stored_keys(
    db: &PgPool,
    user: Uuid,
    profile: i32,
) -> Result<HashMap<(String, String), String>, Error> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT provider, field, value_hash FROM tivio.integration_key_hashes($1, $2)",
    )
    .bind(user)
    .bind(profile)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(provider, field, hash)| ((provider, field), hash))
        .collect())
}

/// The hash of the profile's key of `provider`: its credential row, else a
/// key mirrored in one of its device states.
fn key_hash_of(
    stored_keys: &HashMap<(String, String), String>,
    provider: &str,
    field: &str,
    blobs: &[Blob],
) -> Option<String> {
    if let Some(hash) = stored_keys.get(&(provider.to_owned(), field.to_owned())) {
        return Some(hash.clone());
    }
    let key = services::keys().find(|k| k.provider == provider)?;
    blobs.iter().find_map(|blob| {
        let credential = key.credential(blob.platform()?)?;
        schema::mirrored_credential(credential, &blob.settings_json).map(|k| key_hash(&k))
    })
}

impl ProfileState {
    /// What was delivered to `platform` (`tv`, `mobile`, `keys`).
    fn delivered(&self, platform: &str) -> &Delivered {
        static EMPTY: std::sync::LazyLock<Delivered> = std::sync::LazyLock::new(Delivered::new);
        self.delivered.get(platform).unwrap_or(&EMPTY)
    }

    /// The hash of the profile's credential row of `provider` only.
    fn row_hash(&self, provider: &str, field: &str) -> Option<&str> {
        self.stored_keys
            .get(&(provider.to_owned(), field.to_owned()))
            .map(String::as_str)
    }
}

/// Remembers that `version` of `setting` (or provider) reached `platform`
/// of the profile.
async fn deliver(
    db: &mut PgConnection,
    user: Uuid,
    profile: i32,
    platform: &str,
    setting: &str,
    version: i64,
) -> Result<(), Error> {
    sqlx::query("SELECT tivio.integration_deliver($1, $2, $3, $4, $5)")
        .bind(user)
        .bind(profile)
        .bind(platform)
        .bind(setting)
        .bind(version)
        .execute(db)
        .await?;
    Ok(())
}

/// Writes a device state unless an app wrote it since it was read
/// (`Ok(false)`: conflict, SQLSTATE 40001; a transaction is then aborted
/// and must be rolled back).
async fn write_blob(db: &mut PgConnection, blob: &Blob, settings: &Value) -> Result<bool, Error> {
    let written =
        sqlx::query("SELECT tivio.integration_write_blob($1, $2, $3, $4, $5::timestamptz)")
            .bind(blob.user_id)
            .bind(blob.profile_id)
            .bind(&blob.platform)
            .bind(settings)
            .bind(&blob.updated_at)
            .execute(db)
            .await;
    match written {
        Ok(_) => Ok(true),
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("40001") => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Counters of a round besides the [`Report`].
#[derive(Default)]
struct Tally {
    report: Report,
    /// Standard keys that could not be put because they do not open.
    unreadable: usize,
}

/// Reconciles one profile: delivers what it has not got yet.
async fn reconcile_profile(
    db: &PgPool,
    standards: &Standards,
    profile: &Profile,
    blobs: &[Blob],
    tally: &mut Tally,
) -> Result<(), Error> {
    let (user, index) = (profile.user_id, profile.profile_id);
    let state = profile_state(db, user, index).await?;
    let keys = state.delivered("keys");

    for standard in standards.keys.values() {
        let stored = key_hash_of(
            &state.stored_keys,
            &standard.provider,
            &standard.field,
            blobs,
        );
        let put = match plan_key(standard, stored.as_deref(), keys) {
            KeyAction::Put => {
                // Unreadable (changed secret): not delivered, so it goes out
                // once it opens again.
                let Some(plain) = &standard.plain else {
                    tally.unreadable += 1;
                    continue;
                };
                Some(plain.trim())
            }
            KeyAction::Deliver => None,
            KeyAction::Delete | KeyAction::Nothing => continue,
        };
        let mut tx = db.begin().await?;
        if let Some(plain) = put {
            sqlx::query("SELECT tivio.integration_put_key($1, $2, $3, $4, $5)")
                .bind(user)
                .bind(index)
                .bind(&standard.provider)
                .bind(&standard.field)
                .bind(plain)
                .execute(&mut *tx)
                .await?;
        }
        deliver(
            &mut tx,
            user,
            index,
            "keys",
            &standard.provider,
            standard.version,
        )
        .await?;
        tx.commit().await?;
        if put.is_some() {
            tally.report.keys_put += 1;
        }
    }

    // Keys Root removed: deleted only where the key is still the one
    // distributed last (credential rows only; a mirrored copy stays).
    for removed in standards.removed_keys.values() {
        let stored = state.row_hash(&removed.provider, &removed.field);
        let delete = match plan_key_removed(removed, stored, keys) {
            KeyAction::Delete => true,
            KeyAction::Deliver => false,
            KeyAction::Put | KeyAction::Nothing => continue,
        };
        let mut tx = db.begin().await?;
        if delete {
            sqlx::query("SELECT tivio.integration_delete_key($1, $2, $3, $4)")
                .bind(user)
                .bind(index)
                .bind(&removed.provider)
                .bind(&removed.field)
                .execute(&mut *tx)
                .await?;
        }
        deliver(
            &mut tx,
            user,
            index,
            "keys",
            &removed.provider,
            removed.version,
        )
        .await?;
        tx.commit().await?;
        if delete {
            tally.report.keys_deleted += 1;
        }
    }

    for blob in blobs {
        let Some(platform) = blob.platform() else {
            continue;
        };
        // A device state first seen gets every standard.
        let nothing = Delivered::new();
        let delivered = if blob.seen {
            state.delivered(&blob.platform)
        } else {
            &nothing
        };
        let plan = plan_blob(standards, platform, &blob.settings_json, delivered);
        if plan.new_blob.is_none() && plan.deliver.is_empty() && blob.seen {
            continue;
        }
        // Write, deliveries and "seen" together: a failure in between
        // leaves none of them (an error drops `tx`, which rolls back).
        let mut tx = db.begin().await?;
        if let Some(settings) = &plan.new_blob
            && !write_blob(&mut tx, blob, settings).await?
        {
            // Conflict: nothing is remembered, the next round tries again.
            tx.rollback().await?;
            tally.report.conflicts += 1;
            continue;
        }
        for (setting, version) in &plan.deliver {
            deliver(&mut tx, user, index, &blob.platform, setting, *version).await?;
        }
        if !blob.seen {
            sqlx::query("SELECT tivio.integration_mark_seen($1, $2, $3)")
                .bind(user)
                .bind(index)
                .bind(&blob.platform)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        if plan.new_blob.is_some() {
            tally.report.written += 1;
        }
    }
    Ok(())
}

/// The turn of the rounds: whoever holds it, no round runs. Rounds take it
/// before they read the standards.
static ROUNDS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Waits for the turn of the rounds and holds it until the guard is
/// dropped: no [`run_once`] or [`reset`] runs meanwhile (a round started
/// meanwhile waits and then reads the standards as they are then).
pub async fn lock_rounds() -> tokio::sync::MutexGuard<'static, ()> {
    ROUNDS.lock().await
}

/// One round over all profiles (`only`: one); the caller holds the turn.
async fn round(db: &PgPool, secret: &[u8; 32], only: Option<(Uuid, i16)>) -> Result<Report, Error> {
    let world = read_world(db, secret).await?;
    let mut tally = Tally::default();
    let mut first_error = None;
    let mut failed = 0usize;
    for profile in &world.profiles {
        if only.is_some_and(|(user, index)| {
            profile.user_id != user || profile.profile_id != i32::from(index)
        }) {
            continue;
        }
        let blobs = world
            .blobs
            .get(&(profile.user_id, profile.profile_id))
            .map_or(&[][..], Vec::as_slice);
        // One profile failing does not keep the others from their standards.
        if let Err(e) = reconcile_profile(db, &world.standards, profile, blobs, &mut tally).await {
            failed += 1;
            first_error.get_or_insert(e);
        }
    }
    if tally.unreadable > 0 {
        tracing::warn!(
            profiles = tally.unreadable,
            "Integrationen: Standardschlüssel nicht lesbar (Secret geändert?); nicht verteilt"
        );
    }
    match first_error {
        Some(e) => {
            tracing::warn!(
                profiles = failed,
                "Integrationen: Abgleich für einzelne Profile fehlgeschlagen"
            );
            Err(e)
        }
        None => Ok(tally.report),
    }
}

/// What kind of error ended a round, for the log: a class and the SQLSTATE,
/// never a message (it could quote a value).
pub fn error_class(e: &Error) -> String {
    match e {
        Error::Db(sqlx::Error::Database(db)) => {
            format!("Datenbank ({})", db.code().as_deref().unwrap_or("?"))
        }
        Error::Db(_) => "Datenbankverbindung".to_owned(),
        Error::Crypto(_) => "Entschlüsselung".to_owned(),
        Error::Invalid(_) => "ungültige Angabe".to_owned(),
        Error::NotFound => "nicht gefunden".to_owned(),
        Error::Forbidden | Error::AlreadyGranted => "abgelehnt".to_owned(),
    }
}

/// One round over all profiles of all accounts: delivers every Root change
/// not delivered yet. A device state an app wrote meanwhile counts in
/// [`Report::conflicts`] and is retried in the next round. Profiles that
/// fail do not stop the others; the first error is returned after all
/// were tried.
pub async fn run_once(db: &PgPool, secret: &[u8; 32]) -> Result<Report, Error> {
    let _turn = lock_rounds().await;
    round(db, secret, None).await
}

/// [`run_once`] and then, in the same turn, the seasonal collections active
/// on `today` ([`crate::central_collections::deliver`]): the round every
/// [`INTEGRATIONS_EVERY`]. The collections are delivered even when the
/// integrations failed for a profile; the first error is returned.
/// `public_url` is `TIVIO_PUBLIC_URL` (the addresses of the tile pictures).
pub async fn run_once_at(
    db: &PgPool,
    secret: &[u8; 32],
    today: Date,
    public_url: &str,
) -> Result<Report, Error> {
    let _turn = lock_rounds().await;
    let round = round(db, secret, None).await;
    let collections = crate::central_collections::deliver(db, today, public_url).await;
    if let Err(e) = &collections {
        tracing::warn!(
            error = %error_class(e),
            "Sammlungen: Verteilen für einzelne Profile fehlgeschlagen"
        );
    }
    let mut report = round?;
    report.collections = usize::try_from(collections?).unwrap_or(usize::MAX);
    Ok(report)
}

/// Delivers the standards again to one profile (`Some((user, profile))`)
/// or to all (`None`), like a new Root change: every value and key that
/// differs is replaced by the standard. Keys Root removed are not removed
/// again ([`store::reset_versions_for`]).
pub async fn reset(
    db: &PgPool,
    secret: &[u8; 32],
    user: Option<(Uuid, i16)>,
) -> Result<Report, Error> {
    let _turn = lock_rounds().await;
    store::reset_versions_for(db, user, None, None).await?;
    round(db, secret, user).await
}

/// The profiles whose values differ from the standards now: settings with a
/// standard whose stored value is another one (or none) on one of its
/// devices, keys with a standard the profile does not have (another key or
/// none). Profiles without such values are not listed.
pub async fn deviations(db: &PgPool, secret: &[u8; 32]) -> Result<Vec<Deviation>, Error> {
    let world = read_world(db, secret).await?;
    let standards = &world.standards;
    // Removed keys are no standards: nothing can differ without one.
    if standards.values.is_empty() && standards.keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for profile in &world.profiles {
        let blobs = world
            .blobs
            .get(&(profile.user_id, profile.profile_id))
            .map_or(&[][..], Vec::as_slice);
        let mut settings: Vec<String> = Vec::new();
        for blob in blobs {
            let Some(platform) = blob.platform() else {
                continue;
            };
            for id in differing(standards, platform, &blob.settings_json) {
                if !settings.contains(&id) {
                    settings.push(id);
                }
            }
        }
        // Standards order, whichever device listed it first.
        settings.sort_by_key(|id| standards.values.keys().position(|k| k == id));
        let stored = if standards.keys.is_empty() {
            HashMap::new()
        } else {
            stored_keys(db, profile.user_id, profile.profile_id).await?
        };
        let keys: Vec<String> = standards
            .keys
            .values()
            .filter(|standard| {
                key_hash_of(&stored, &standard.provider, &standard.field, blobs).as_deref()
                    != Some(standard.hash.as_str())
            })
            .map(|standard| standard.provider.clone())
            .collect();
        if settings.is_empty() && keys.is_empty() {
            continue;
        }
        out.push(Deviation {
            user_id: profile.user_id,
            profile_id: i16::try_from(profile.profile_id).unwrap_or(i16::MAX),
            email: profile.email.clone(),
            profile_name: profile.profile_name.clone(),
            settings,
            keys,
        });
    }
    Ok(out)
}
