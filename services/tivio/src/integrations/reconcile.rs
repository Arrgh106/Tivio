//! The reconciler: distributes Root's standards to every profile of every
//! account that follows them ([`run_once`], at start and every
//! [`INTEGRATIONS_EVERY`], see [`crate::AppState::spawn_integrations`]),
//! lists the profiles that keep their own values ([`deviations`]) and puts
//! the standards back on request ([`reset`]).
//!
//! Per profile first the access keys (they need no device state), then each
//! device state: [`plan_blob`] → `integration_write_blob`, guarded by the
//! `updated_at` read (an app writing in between is a conflict, retried in
//! the next round; the state is then still new or unchanged) →
//! `integration_record` → `integration_mark_seen`.
//!
//! Access keys still mirrored in a device state (older apps; the dashboard
//! moves them into credential rows when it saves) are left untouched: the
//! written state keeps them exactly ([`plan_blob`] changes only the
//! integration settings). Where a profile has no credential row for a
//! provider, its mirrored key counts as its stored key, so an own key only
//! mirrored there is not replaced by the standard.
//!
//! Rounds ([`run_once`], [`reset`]) run one at a time in this process
//! ([`lock_rounds`]) and read the standards only once they hold the turn:
//! access keys are not guarded like device states, so a round with
//! standards read before Root's last change would put an old or removed
//! key back. Tivio runs as a single instance (one container), so a
//! process-wide lock suffices; it needs no database connection of its own
//! and is released when a round is dropped (shutdown).
//!
//! Logs carry counts only, never values or keys.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::decide::{
    DEFAULT_GRACE, DeviceLedger, KeyAction, Standards, key_hash, plan_blob, plan_key,
    plan_key_removed,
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
}

/// A profile keeping own values that differ from the standards.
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

/// What Tivio distributed to one profile.
#[derive(Default)]
struct Ledger {
    /// Per device.
    blobs: HashMap<&'static str, DeviceLedger>,
    /// Per provider: key hashes.
    keys: HashMap<String, HashSet<String>>,
}

impl Ledger {
    fn blob(&self, platform: Platform) -> &DeviceLedger {
        static EMPTY: std::sync::LazyLock<DeviceLedger> =
            std::sync::LazyLock::new(DeviceLedger::default);
        self.blobs.get(platform.rpc_name()).unwrap_or(&EMPTY)
    }

    fn key(&self, provider: &str) -> &HashSet<String> {
        static EMPTY: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(HashSet::new);
        self.keys.get(provider).unwrap_or(&EMPTY)
    }
}

/// The state of one profile: ledger and the hashes of its stored keys.
struct ProfileState {
    ledger: Ledger,
    /// (provider, field) → [`key_hash`] of the credential row's key.
    stored_keys: HashMap<(String, String), String>,
}

async fn profile_state(db: &PgPool, user: Uuid, profile: i32) -> Result<ProfileState, Error> {
    // Database clock, the one the times come from. settled: first recorded
    // more than DEFAULT_GRACE ago; recent: last recorded within it; last:
    // the entry recorded last for its setting and device.
    let rows: Vec<(String, String, String, bool, bool, bool)> = sqlx::query_as(
        "SELECT platform, setting_id, value_hash,
                created_at <= now() - make_interval(secs => $3) AS settled,
                last_at > now() - make_interval(secs => $3) AS recent,
                last_at = max(last_at) OVER (PARTITION BY platform, setting_id) AS last
           FROM tivio.integration_ledger_for($1, $2)",
    )
    .bind(user)
    .bind(profile)
    .bind(DEFAULT_GRACE.as_secs_f64())
    .fetch_all(db)
    .await?;
    let mut ledger = Ledger::default();
    for (platform, setting, hash, settled, recent, last) in rows {
        let device = match platform.as_str() {
            "keys" => {
                ledger.keys.entry(setting).or_default().insert(hash);
                continue;
            }
            "tv" => Platform::Tv,
            "mobile" => Platform::Mobile,
            _ => continue,
        };
        let device = ledger.blobs.entry(device.rpc_name()).or_default();
        if settled {
            device.settled.insert(setting.clone());
        }
        if recent {
            device.recent.insert(setting.clone());
        }
        if last {
            device.last.insert(setting.clone(), hash.clone());
        }
        device.entries.insert((setting, hash));
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT provider, field, value_hash FROM tivio.integration_key_hashes($1, $2)",
    )
    .bind(user)
    .bind(profile)
    .fetch_all(db)
    .await?;
    let stored_keys = rows
        .into_iter()
        .map(|(provider, field, hash)| ((provider, field), hash))
        .collect();
    Ok(ProfileState {
        ledger,
        stored_keys,
    })
}

impl ProfileState {
    /// The hash of the profile's key of `provider`: its credential row,
    /// else a key mirrored in one of its device states.
    fn key_hash(&self, provider: &str, field: &str, blobs: &[Blob]) -> Option<String> {
        if let Some(hash) = self.row_hash(provider, field) {
            return Some(hash.to_owned());
        }
        let key = services::keys().find(|k| k.provider == provider)?;
        blobs.iter().find_map(|blob| {
            let credential = key.credential(blob.platform()?)?;
            schema::mirrored_credential(credential, &blob.settings_json).map(|k| key_hash(&k))
        })
    }

    /// The hash of the profile's credential row of `provider` only.
    fn row_hash(&self, provider: &str, field: &str) -> Option<&str> {
        self.stored_keys
            .get(&(provider.to_owned(), field.to_owned()))
            .map(String::as_str)
    }
}

async fn record(
    db: &PgPool,
    user: Uuid,
    profile: i32,
    platform: &str,
    setting: &str,
    hash: &str,
) -> Result<(), Error> {
    sqlx::query("SELECT tivio.integration_record($1, $2, $3, $4, $5)")
        .bind(user)
        .bind(profile)
        .bind(platform)
        .bind(setting)
        .bind(hash)
        .execute(db)
        .await?;
    Ok(())
}

/// Writes a device state unless an app wrote it since it was read
/// (`Ok(false)`: conflict, SQLSTATE 40001).
async fn write_blob(db: &PgPool, blob: &Blob, settings: &Value) -> Result<bool, Error> {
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

/// Reconciles one profile. `force` (reset): own values and keys are
/// replaced by the standard too.
async fn reconcile_profile(
    db: &PgPool,
    standards: &Standards,
    profile: &Profile,
    blobs: &[Blob],
    force: bool,
    tally: &mut Tally,
) -> Result<(), Error> {
    let (user, index) = (profile.user_id, profile.profile_id);
    let state = profile_state(db, user, index).await?;

    for standard in standards.keys.values() {
        let stored = state.key_hash(&standard.provider, &standard.field, blobs);
        let ledger = state.ledger.key(&standard.provider);
        let action = match plan_key(standard, stored.as_deref(), ledger) {
            KeyAction::Own if force => KeyAction::Put,
            action => action,
        };
        match action {
            KeyAction::Put => {
                let Some(plain) = &standard.plain else {
                    tally.unreadable += 1;
                    continue;
                };
                sqlx::query("SELECT tivio.integration_put_key($1, $2, $3, $4, $5)")
                    .bind(user)
                    .bind(index)
                    .bind(&standard.provider)
                    .bind(&standard.field)
                    .bind(plain.trim())
                    .execute(db)
                    .await?;
                tally.report.keys_put += 1;
                if !ledger.contains(&standard.hash) {
                    record(db, user, index, "keys", &standard.provider, &standard.hash).await?;
                }
            }
            KeyAction::Keep if !ledger.contains(&standard.hash) => {
                record(db, user, index, "keys", &standard.provider, &standard.hash).await?;
            }
            KeyAction::Keep | KeyAction::Own => {}
        }
    }

    // Keys whose standard Root removed: only the ones Tivio distributed.
    for key in services::keys() {
        if standards.keys.contains_key(key.provider) {
            continue;
        }
        let Some(field) = store::key_field(key.provider) else {
            continue;
        };
        if plan_key_removed(
            state.row_hash(key.provider, field),
            state.ledger.key(key.provider),
        ) {
            sqlx::query("SELECT tivio.integration_delete_key($1, $2, $3, $4)")
                .bind(user)
                .bind(index)
                .bind(key.provider)
                .bind(field)
                .execute(db)
                .await?;
            tally.report.keys_deleted += 1;
        }
    }

    for blob in blobs {
        let Some(platform) = blob.platform() else {
            continue;
        };
        let ledger = state.ledger.blob(platform);
        let plan = plan_blob(
            standards,
            platform,
            &blob.settings_json,
            ledger,
            force || !blob.seen,
        );
        if let Some(settings) = &plan.new_blob {
            if !write_blob(db, blob, settings).await? {
                tally.report.conflicts += 1;
                continue;
            }
            tally.report.written += 1;
        }
        // Recorded as distributed last (also a value already in the ledger).
        for (setting, hash) in &plan.record {
            record(db, user, index, &blob.platform, setting, hash).await?;
        }
        if !blob.seen {
            sqlx::query("SELECT tivio.integration_mark_seen($1, $2, $3)")
                .bind(user)
                .bind(index)
                .bind(&blob.platform)
                .execute(db)
                .await?;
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

async fn run(
    db: &PgPool,
    secret: &[u8; 32],
    only: Option<(Uuid, i16)>,
    force: bool,
) -> Result<Report, Error> {
    let _turn = lock_rounds().await;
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
        if let Err(e) =
            reconcile_profile(db, &world.standards, profile, blobs, force, &mut tally).await
        {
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

/// One round over all profiles of all accounts: distributes the standards
/// to every profile and device state following them. A device state an app
/// wrote meanwhile counts in [`Report::conflicts`] and is retried in the
/// next round. Profiles that fail do not stop the others; the first error
/// is returned after all were tried.
pub async fn run_once(db: &PgPool, secret: &[u8; 32]) -> Result<Report, Error> {
    run(db, secret, None, false).await
}

/// Puts the standards back on one profile (`Some((user, profile))`) or on
/// all (`None`): every own value and key that differs is replaced by the
/// standard and booked as distributed, so the profile follows from now on.
pub async fn reset(
    db: &PgPool,
    secret: &[u8; 32],
    user: Option<(Uuid, i16)>,
) -> Result<Report, Error> {
    run(db, secret, user, true).await
}

/// The profiles keeping own values: settings with a standard whose stored
/// value differs from it and is not one Tivio distributed, keys other than
/// the standard key. Profiles without such values are not listed.
pub async fn deviations(db: &PgPool, secret: &[u8; 32]) -> Result<Vec<Deviation>, Error> {
    let world = read_world(db, secret).await?;
    let standards = &world.standards;
    if standards.values.is_empty() && standards.keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for profile in &world.profiles {
        let blobs = world
            .blobs
            .get(&(profile.user_id, profile.profile_id))
            .map_or(&[][..], Vec::as_slice);
        let state = profile_state(db, profile.user_id, profile.profile_id).await?;
        let mut settings: Vec<String> = Vec::new();
        for blob in blobs {
            let Some(platform) = blob.platform() else {
                continue;
            };
            let plan = plan_blob(
                standards,
                platform,
                &blob.settings_json,
                state.ledger.blob(platform),
                !blob.seen,
            );
            for id in plan.own {
                if !settings.contains(&id) {
                    settings.push(id);
                }
            }
        }
        // Standards order, whichever device listed it first.
        settings.sort_by_key(|id| standards.values.keys().position(|k| k == id));
        let keys: Vec<String> = standards
            .keys
            .values()
            .filter(|standard| {
                let stored = state.key_hash(&standard.provider, &standard.field, blobs);
                plan_key(
                    standard,
                    stored.as_deref(),
                    state.ledger.key(&standard.provider),
                ) == KeyAction::Own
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
