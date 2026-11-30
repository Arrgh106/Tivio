//! The Root account: credentials, the one-time setup code and Root sessions.
//!
//! Root belongs to Tivio, not to GoTrue (`tivio_private.root_account`, a
//! singleton). Its password is stored as an Argon2id hash (default
//! parameters of the `argon2` crate: 19 MiB, 2 passes, 1 lane). Root
//! sessions are server-side rows in `tivio_private.root_sessions`: the
//! browser holds a random token in the [`COOKIE_NAME`] cookie, the database
//! only its SHA-256 hash. A session ends [`SESSION_MAX_SECS`] after login or
//! after [`SESSION_IDLE_SECS`] without a request, and resetting the password
//! ([`reset_password`]) ends all of them.
//!
//! While no Root exists, the service is in setup mode: [`prepare_setup`]
//! creates a random setup code at startup, writes it to
//! `TIVIO_SETUP_CODE_FILE` (mode 0600) and logs it in exactly one marked
//! line; whoever knows it creates Root on `/manage/einrichtung`
//! (`crate::web::setup`).

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::http::{HeaderMap, header};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::Semaphore;

use super::LoginLimiter;

/// Cookie of a Root session (random token, hex).
pub const COOKIE_NAME: &str = "tivio_root";
/// A Root session ends this long after login, whatever happens.
pub const SESSION_MAX_SECS: i64 = 12 * 60 * 60;
/// A Root session ends after this long without a request.
pub const SESSION_IDLE_SECS: i64 = 2 * 60 * 60;
/// Shortest and longest Root user name (characters `a-z 0-9 . _ -`).
pub const USERNAME_MIN: usize = 3;
pub const USERNAME_MAX: usize = 32;
/// Shortest Root password (characters).
pub const PASSWORD_MIN: usize = 12;
/// Longest Root password (characters): bounds the hashing work per request.
pub const PASSWORD_MAX: usize = 256;
/// The user name the setup page suggests.
pub const DEFAULT_USERNAME: &str = "root";

/// Characters of setup codes and generated passwords: digits and capitals
/// without 0, 1, I and O, which are easily mixed up. 32 characters, so
/// every character carries 5 bits.
const CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// Characters of a setup code: 32 × 5 = 160 random bits.
const CODE_CHARS: usize = 32;
/// Characters per group (`XXXX-XXXX-…`).
const CODE_GROUP: usize = 4;

// ---------------------------------------------------------------------------
// User name and password rules
// ---------------------------------------------------------------------------

/// The user name as it is stored and compared: trimmed, lower case.
pub fn normalize_username(input: &str) -> String {
    input.trim().to_lowercase()
}

/// Whether a (normalized) user name is allowed: 3–32 characters of
/// `a-z 0-9 . _ -`. In particular it never contains `@`, so the login page
/// tells it apart from an e-mail address.
pub fn valid_username(name: &str) -> bool {
    (USERNAME_MIN..=USERNAME_MAX).contains(&name.chars().count())
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// Whether a new Root password is long enough and not absurdly long.
pub fn valid_password(password: &str) -> bool {
    (PASSWORD_MIN..=PASSWORD_MAX).contains(&password.chars().count())
}

/// Argon2id hash (PHC string) of `password` with a random salt.
pub fn hash_password(password: &str) -> String {
    let salt =
        SaltString::encode_b64(&rand::random::<[u8; 16]>()).expect("16 bytes are a valid salt");
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("Argon2 accepts every password")
        .to_string()
}

/// At most this many Argon2 computations run at once (each takes 19 MiB);
/// more requests wait for a permit.
const HASH_PERMITS: usize = 4;
static HASHING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(HASH_PERMITS)));

/// Runs Argon2 work off the async workers, within the global limit. The
/// permit moves into the blocking task: a caller that gives up (client gone,
/// request cancelled) cannot free it while the computation still runs.
async fn argon2_work<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let permit = Arc::clone(&HASHING).acquire_owned().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .ok()
}

/// [`hash_password`] within the global limit of concurrent Argon2 work.
pub async fn hash_password_async(password: &str) -> String {
    let password = password.to_owned();
    argon2_work(move || hash_password(&password))
        .await
        .expect("the semaphore is never closed and hashing does not panic")
}

/// Whether `password` matches the PHC string `hash`; `false` for an
/// unreadable hash.
pub fn verify_password(hash: &str, password: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// A hash no password is known for: checked when the user name is wrong or
/// no Root exists, so those answers take as long as a wrong password.
static DUMMY_HASH: LazyLock<String> =
    LazyLock::new(|| hash_password(&hex::encode(rand::random::<[u8; 32]>())));

/// Computes the stand-in hash ahead of the first login (see `DUMMY_HASH`).
pub fn warm_up() {
    LazyLock::force(&DUMMY_HASH);
}

/// A random code in groups of four (`XXXX-XXXX-…`, 160 bits): the setup code
/// and the passwords `root-password --generate` creates.
pub fn generate_code() -> String {
    let bytes: [u8; CODE_CHARS] = rand::random();
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| char::from(CODE_ALPHABET[usize::from(b & 31)]))
        .collect();
    chars
        .chunks(CODE_GROUP)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// A presented setup code without separators and in capitals, so spaces,
/// dashes and lower case do not matter.
fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

// ---------------------------------------------------------------------------
// The account
// ---------------------------------------------------------------------------

/// Whether the Root account exists.
pub async fn exists(pool: &PgPool) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tivio_private.root_account)")
        .fetch_one(pool)
        .await
}

/// Creates Root. `false` if it already exists: the singleton key lets
/// exactly one of several concurrent setups win.
pub async fn create(pool: &PgPool, username: &str, password_hash: &str) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "INSERT INTO tivio_private.root_account (username, password_hash)
         VALUES ($1, $2) ON CONFLICT (id) DO NOTHING",
    )
    .bind(username)
    .bind(password_hash)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Checks a Root login. Unknown name, missing Root and wrong password are
/// indistinguishable: the password is always checked against a hash (the
/// stand-in one if needed), off the async workers and within the global
/// limit of concurrent Argon2 work. A password longer than any valid one is
/// refused without hashing (that says nothing about the name).
///
/// On success: the password marker the password was checked against (see
/// [`password_marker`]), for [`create_session_if_unchanged`].
pub async fn check_login(
    pool: &PgPool,
    username: &str,
    password: &str,
) -> sqlx::Result<Option<String>> {
    if password.chars().count() > PASSWORD_MAX {
        return Ok(None);
    }
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT username, password_hash, password_changed_at::text
           FROM tivio_private.root_account",
    )
    .fetch_optional(pool)
    .await?;
    let presented = normalize_username(username);
    let (name_ok, hash, marker) = match row {
        Some((name, hash, marker)) => (same_digest(&name, &presented), hash, Some(marker)),
        None => (false, DUMMY_HASH.clone(), None),
    };
    let password = password.to_owned();
    let password_ok = argon2_work(move || verify_password(&hash, &password))
        .await
        .unwrap_or(false);
    Ok(marker.filter(|_| name_ok && password_ok))
}

/// When the Root password was last set (as text, compared for equality
/// only); `None` without Root. Changes with every `tivio root-password`.
pub async fn password_marker(pool: &PgPool) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT password_changed_at::text FROM tivio_private.root_account")
        .fetch_optional(pool)
        .await
}

/// Compares two strings through their SHA-256 digests (no early exit on
/// the first differing character of the secret).
fn same_digest(a: &str, b: &str) -> bool {
    Sha256::digest(a.as_bytes()) == Sha256::digest(b.as_bytes())
}

/// Sets a new Root password and ends every Root session, in one
/// transaction. `false` (nothing changed) if no Root exists.
pub async fn reset_password(pool: &PgPool, password_hash: &str) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE tivio_private.root_account
            SET password_hash = $1, password_changed_at = now()",
    )
    .bind(password_hash)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated == 0 {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query("DELETE FROM tivio_private.root_sessions")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/// SHA-256 of a session token: what the database stores.
pub fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Starts a Root session and returns its token (for [`cookie`]). Expired
/// sessions are removed on the way. For the setup (and tests); a login uses
/// [`create_session_if_unchanged`].
pub async fn create_session(pool: &PgPool) -> sqlx::Result<String> {
    let mut tx = pool.begin().await?;
    let token = insert_session(&mut tx).await?;
    tx.commit().await?;
    Ok(token)
}

/// Starts a Root session only if the password is still the one the login
/// was checked against (`marker` from [`check_login`]); `None` otherwise.
///
/// The Root row is locked `FOR SHARE` for the insert: a concurrent
/// [`reset_password`] either commits first (then the marker differs and no
/// session starts) or waits until this session exists (then its `DELETE`
/// removes it). Either way no session survives a reset with the old
/// password.
pub async fn create_session_if_unchanged(
    pool: &PgPool,
    marker: &str,
) -> sqlx::Result<Option<String>> {
    let mut tx = pool.begin().await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT password_changed_at::text FROM tivio_private.root_account FOR SHARE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if current.as_deref() != Some(marker) {
        tx.rollback().await?;
        return Ok(None);
    }
    let token = insert_session(&mut tx).await?;
    tx.commit().await?;
    Ok(Some(token))
}

async fn insert_session(tx: &mut sqlx::PgConnection) -> sqlx::Result<String> {
    let token = hex::encode(rand::random::<[u8; 32]>());
    sqlx::query(
        "DELETE FROM tivio_private.root_sessions
          WHERE expires_at <= now() OR last_seen_at <= now() - make_interval(secs => $1)",
    )
    .bind(SESSION_IDLE_SECS as f64)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO tivio_private.root_sessions (token_hash, expires_at)
         VALUES ($1, now() + make_interval(secs => $2))",
    )
    .bind(token_hash(&token).as_slice())
    .bind(SESSION_MAX_SECS as f64)
    .execute(&mut *tx)
    .await?;
    Ok(token)
}

/// Whether the token names a live Root session; marks it as used. A session
/// past its end or idle for too long does not count (and is left for the
/// clean-up in [`create_session`]).
pub async fn touch_session(pool: &PgPool, token: &str) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "UPDATE tivio_private.root_sessions SET last_seen_at = now()
          WHERE token_hash = $1
            AND expires_at > now()
            AND last_seen_at > now() - make_interval(secs => $2)",
    )
    .bind(token_hash(token).as_slice())
    .bind(SESSION_IDLE_SECS as f64)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Ends one Root session.
pub async fn delete_session(pool: &PgPool, token: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM tivio_private.root_sessions WHERE token_hash = $1")
        .bind(token_hash(token).as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

/// Ends the Root session whose cookie the request carries, if any (best
/// effort: a failure only leaves a row that expires on its own). For a login
/// as a user account, which replaces a Root session in the browser.
pub async fn end_browser_session(pool: &PgPool, headers: &HeaderMap) {
    if let Some(token) = cookie_value(headers)
        && let Err(e) = delete_session(pool, token).await
    {
        tracing::warn!(error = %e, "Root-Sitzung konnte nicht beendet werden");
    }
}

/// `Set-Cookie` value carrying a Root session token.
pub fn cookie(token: &str) -> String {
    format!(
        "{COOKIE_NAME}={token}; Max-Age={SESSION_MAX_SECS}; {}",
        super::COOKIE_FLAGS
    )
}

/// `Set-Cookie` value that removes the Root cookie.
pub fn clear_cookie() -> String {
    format!("{COOKIE_NAME}=; Max-Age=0; {}", super::COOKIE_FLAGS)
}

/// The Root token of a request's cookies, if it looks like one (64 hex
/// characters; anything else is not looked up).
pub fn cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('='))
        .filter(|token| token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The value the CSRF token of a Root session is derived from (see
/// [`super::csrf_token`]): fixed for the session, unknown without its token,
/// and distinct from every user session id.
pub fn csrf_basis(token: &str) -> String {
    format!("root:{}", hex::encode(token_hash(token)))
}

// ---------------------------------------------------------------------------
// Soft brake over all clients
// ---------------------------------------------------------------------------

/// Failed Root logins (from any client) in [`SOFT_BRAKE_WINDOW`] before the
/// soft brake starts.
pub const SOFT_BRAKE_AFTER: usize = 20;
pub const SOFT_BRAKE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Extra wait per failure beyond [`SOFT_BRAKE_AFTER`] ...
pub const SOFT_BRAKE_STEP: Duration = Duration::from_millis(100);
/// ... up to this much.
pub const SOFT_BRAKE_MAX: Duration = Duration::from_secs(5);
/// Failures kept at most (the delay is at its maximum long before).
const SOFT_BRAKE_KEEP: usize = 1_000;

/// Slows down guessing the Root password from many clients at once, without
/// ever refusing an attempt. After [`SOFT_BRAKE_AFTER`] failures in the
/// window, Root password checks get time slots one after the other, spaced
/// by the current [`SoftBrake::delay`] (100 ms per failure beyond the
/// threshold, at most [`SOFT_BRAKE_MAX`]): concurrent attempts queue up
/// instead of all waiting in parallel, which limits the guessing rate, not
/// only the latency. No request waits longer than [`SOFT_BRAKE_MAX`], so the
/// operator always gets in; a burst beyond that passes with the maximum
/// wait (the per-client brakes bound it).
#[derive(Default)]
pub struct SoftBrake {
    state: Mutex<SoftBrakeState>,
}

#[derive(Default)]
struct SoftBrakeState {
    /// Ascending.
    failures: VecDeque<Instant>,
    warned_at: Option<Instant>,
    /// Start of the next free check slot.
    next_slot: Option<Instant>,
}

impl SoftBrakeState {
    fn prune(&mut self, now: Instant) {
        while self
            .failures
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= SOFT_BRAKE_WINDOW)
        {
            self.failures.pop_front();
        }
    }
}

impl SoftBrake {
    fn lock(&self) -> std::sync::MutexGuard<'_, SoftBrakeState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// How long a Root login waits now before its password is checked.
    pub fn delay(&self) -> Duration {
        self.delay_at(Instant::now())
    }

    pub fn delay_at(&self, now: Instant) -> Duration {
        let mut state = self.lock();
        state.prune(now);
        Self::spacing(&state)
    }

    fn spacing(state: &SoftBrakeState) -> Duration {
        let over = (state.failures.len() + 1).saturating_sub(SOFT_BRAKE_AFTER);
        SOFT_BRAKE_STEP
            .saturating_mul(u32::try_from(over).unwrap_or(u32::MAX))
            .min(SOFT_BRAKE_MAX)
    }

    /// Reserves the next check slot and returns how long the caller waits
    /// for it (zero while the brake is off). Wait before taking the hashing
    /// permit or any database lock.
    pub fn reserve(&self) -> Duration {
        self.reserve_at(Instant::now())
    }

    pub fn reserve_at(&self, now: Instant) -> Duration {
        let mut state = self.lock();
        state.prune(now);
        let spacing = Self::spacing(&state);
        if spacing.is_zero() {
            state.next_slot = None;
            return Duration::ZERO;
        }
        let start = state.next_slot.map_or(now, |next| next.max(now));
        let end = start + spacing;
        // The queue never reaches further than the longest wait.
        state.next_slot = Some(end.min(now + SOFT_BRAKE_MAX));
        end.saturating_duration_since(now).min(SOFT_BRAKE_MAX)
    }

    /// Counts a failed Root login; logs one warning (no names, no
    /// passwords) per window once the brake is on.
    pub fn failure(&self) {
        if self.failure_at(Instant::now()) {
            tracing::warn!(
                "Viele fehlgeschlagene Root-Anmeldungen: Root-Anmeldungen werden verlangsamt"
            );
        }
    }

    /// Like [`SoftBrake::failure`]; `true` if the warning is due.
    pub fn failure_at(&self, now: Instant) -> bool {
        let mut state = self.lock();
        state.prune(now);
        state.failures.push_back(now);
        if state.failures.len() > SOFT_BRAKE_KEEP {
            state.failures.pop_front();
        }
        let due = state.failures.len() >= SOFT_BRAKE_AFTER
            && state
                .warned_at
                .is_none_or(|t| now.saturating_duration_since(t) >= SOFT_BRAKE_WINDOW);
        if due {
            state.warned_at = Some(now);
        }
        due
    }

    /// Forgets all failures (the password was reset).
    pub fn clear(&self) {
        *self.lock() = SoftBrakeState::default();
    }
}

// ---------------------------------------------------------------------------
// Setup mode
// ---------------------------------------------------------------------------

/// Root state of the running service (part of [`crate::AppState`]).
pub struct RootState {
    /// Set once Root is known to exist; Root is never deleted, so it never
    /// goes back.
    exists: AtomicBool,
    /// The setup code while no Root exists (normalized form, see
    /// `normalize_code`).
    code: Mutex<Option<String>>,
    /// `TIVIO_SETUP_CODE_FILE`.
    code_file: Option<PathBuf>,
    /// Brake for wrong setup codes: per client only (5 in 5 minutes, 50 in
    /// 15 minutes). A counter over all clients would buy nothing against a
    /// 160-bit code and let anybody lock the operator out.
    pub setup_limiter: LoginLimiter,
    /// Brake for Root logins: per client and per (client, name), no counter
    /// over all clients, so nobody can keep the one Root locked out. Cleared
    /// when the password changes (see [`RootState::sync_login_brake`]).
    pub login_limiter: LoginLimiter,
    /// Slows Root logins down after many failures from all clients together
    /// (never refuses). Cleared with the login brake.
    pub soft_brake: SoftBrake,
    /// The password marker the login brake was last checked against.
    brake_marker: Mutex<Option<String>>,
}

/// The fixed "e-mail" of the setup brake (see [`RootState::setup_limiter`]).
pub const SETUP_LIMIT_KEY: &str = "tivio-einrichtung";

impl RootState {
    pub fn new(code_file: Option<PathBuf>) -> RootState {
        RootState {
            exists: AtomicBool::new(false),
            code: Mutex::new(None),
            code_file,
            setup_limiter: LoginLimiter::clients_only(),
            login_limiter: LoginLimiter::clients_only(),
            soft_brake: SoftBrake::default(),
            brake_marker: Mutex::new(None),
        }
    }

    /// Clears the Root login brake if the password changed since the last
    /// login (`tivio root-password` runs in another process; the database
    /// carries the news). Call before reserving a login attempt.
    pub async fn sync_login_brake(&self, pool: &PgPool) -> sqlx::Result<()> {
        let current = password_marker(pool).await?;
        let mut seen = self.brake_marker.lock().expect("brake marker lock");
        if seen.is_some() && *seen != current {
            self.login_limiter.clear();
            self.soft_brake.clear();
            tracing::info!("Root-Passwort geändert: Anmeldebremse für Root zurückgesetzt");
        }
        *seen = current;
        Ok(())
    }

    /// Records that Root exists: the setup page is gone for good. Tests
    /// that do not deal with the setup call it on their state (see
    /// `tests/common`).
    pub fn mark_exists(&self) {
        self.exists.store(true, Ordering::Release);
    }

    /// Whether Root exists; asks the database until it does. Without Root,
    /// makes sure there is a setup code (see [`RootState::ensure_code`]):
    /// also when the startup could not check yet (database not migrated).
    pub async fn is_set_up(&self, pool: &PgPool) -> sqlx::Result<bool> {
        if self.exists.load(Ordering::Acquire) {
            return Ok(true);
        }
        let exists = exists(pool).await?;
        if exists {
            self.finish_setup();
        } else {
            self.ensure_code();
        }
        Ok(exists)
    }

    /// Whether `presented` is the current setup code.
    pub fn check_code(&self, presented: &str) -> bool {
        let presented = normalize_code(presented);
        let code = self.code.lock().expect("setup code lock");
        code.as_deref()
            .is_some_and(|code| !presented.is_empty() && same_digest(code, &presented))
    }

    /// Root exists: the code becomes invalid and its file goes away.
    pub fn finish_setup(&self) {
        self.mark_exists();
        self.code.lock().expect("setup code lock").take();
        if let Some(path) = &self.code_file {
            remove_code_file(path);
        }
    }

    /// Creates the setup code unless there is one: stores it, writes its
    /// file and logs it in exactly one marked line (the only log entry that
    /// ever carries a secret, see the spec). Returns the new code, `None` if
    /// one existed already.
    fn ensure_code(&self) -> Option<String> {
        let mut slot = self.code.lock().expect("setup code lock");
        if slot.is_some() || self.exists.load(Ordering::Acquire) {
            return None;
        }
        let code = generate_code();
        *slot = Some(normalize_code(&code));
        if let Some(path) = &self.code_file {
            match write_code_file(path, &code) {
                Ok(()) => {
                    tracing::info!(file = %path.display(), "Einrichtungscode-Datei geschrieben")
                }
                Err(e) => tracing::error!(
                    error = %e,
                    file = %path.display(),
                    "Einrichtungscode-Datei konnte nicht geschrieben werden; der Code steht nur im Log"
                ),
            }
        }
        tracing::warn!(
            "==== TIVIO EINRICHTUNGSCODE: {code} ==== Noch kein Root-Konto: /manage/einrichtung öffnen und diesen Code eingeben."
        );
        Some(code)
    }
}

/// At startup: with Root, removes a leftover code file; without, creates the
/// setup code (see [`RootState::ensure_code`]). An error (database not
/// reachable or not migrated yet) is not final: the first request checks
/// again (see [`RootState::is_set_up`]).
pub async fn prepare_setup(state: &RootState, pool: &PgPool) -> sqlx::Result<()> {
    state.is_set_up(pool).await.map(drop)
}

/// Writes the code file with mode 0600 (through a temporary file in the same
/// directory, so a reader never sees half a code).
fn write_code_file(path: &Path, code: &str) -> std::io::Result<()> {
    let tmp = tmp_path(path);
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = options.open(&tmp).and_then(|mut file| {
        file.write_all(format!("{code}\n").as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    });
    if result.is_err() {
        // Never leave a half-written copy of the code behind.
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `<path>.tmp`: where [`write_code_file`] writes before renaming.
fn tmp_path(path: &Path) -> PathBuf {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    PathBuf::from(tmp)
}

/// Removes the code file and a leftover temporary copy of it.
fn remove_code_file(path: &Path) {
    let _ = std::fs::remove_file(tmp_path(path));
    match std::fs::remove_file(path) {
        Ok(()) => tracing::info!(file = %path.display(), "Einrichtungscode-Datei entfernt"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(
            error = %e,
            file = %path.display(),
            "Einrichtungscode-Datei konnte nicht entfernt werden"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        for ok in ["root", "abc", "a.b_c-d", "x1y2z3", &"a".repeat(32)] {
            assert!(valid_username(ok), "{ok}");
        }
        for bad in ["", "ab", "Root", "ro ot", "root@x", "röot", &"a".repeat(33)] {
            assert!(!valid_username(bad), "{bad}");
        }
        assert_eq!(normalize_username("  Root "), "root");
    }

    #[test]
    fn passwords() {
        assert!(!valid_password("elf-zeichen"));
        assert!(valid_password("zwölf-zeichn"));
        assert!(!valid_password(&"x".repeat(PASSWORD_MAX + 1)));
        let hash = hash_password("richtig-und-lang");
        assert!(hash.starts_with("$argon2id$"), "{hash}");
        assert!(verify_password(&hash, "richtig-und-lang"));
        assert!(!verify_password(&hash, "falsch-und-lang"));
        assert!(!verify_password("kein-hash", "richtig-und-lang"));
        assert_ne!(hash, hash_password("richtig-und-lang"), "salted");
    }

    #[test]
    fn codes() {
        let code = generate_code();
        assert_eq!(code.len(), 32 + 7, "{code}");
        assert_eq!(code.split('-').count(), 8);
        assert!(code.split('-').all(|g| g.len() == 4));
        assert!(
            normalize_code(&code)
                .bytes()
                .all(|b| CODE_ALPHABET.contains(&b))
        );
        assert_ne!(code, generate_code());
        assert_eq!(normalize_code(" abcd-efgh ijkl "), "ABCDEFGHIJKL");
    }

    #[test]
    fn setup_code_check() {
        let state = RootState::new(None);
        assert!(!state.check_code(""), "no code yet");
        let code = state.ensure_code().expect("new code");
        assert_eq!(state.ensure_code(), None, "one code until setup");
        assert!(state.check_code(&code));
        assert!(state.check_code(&code.to_lowercase().replace('-', " ")));
        assert!(!state.check_code(""));
        assert!(!state.check_code(&generate_code()));
        state.finish_setup();
        assert!(!state.check_code(&code), "invalid after setup");
    }

    #[test]
    fn soft_brake_slows_down_but_never_refuses() {
        let brake = SoftBrake::default();
        let start = Instant::now();
        for i in 0..SOFT_BRAKE_AFTER - 1 {
            assert_eq!(brake.delay_at(start), Duration::ZERO, "{i}");
            assert!(!brake.failure_at(start));
        }
        // The 20th failure turns it on, with one warning per window.
        assert!(brake.failure_at(start));
        assert_eq!(brake.delay_at(start), SOFT_BRAKE_STEP);
        assert!(!brake.failure_at(start));
        assert_eq!(brake.delay_at(start), SOFT_BRAKE_STEP * 2);
        for _ in 0..2_000 {
            assert!(!brake.failure_at(start));
        }
        assert_eq!(brake.delay_at(start), SOFT_BRAKE_MAX);
        // A new window warns again; old failures expire.
        let later = start + SOFT_BRAKE_WINDOW;
        assert_eq!(brake.delay_at(later), Duration::ZERO);
        for _ in 0..SOFT_BRAKE_AFTER - 1 {
            brake.failure_at(later);
        }
        assert!(brake.failure_at(later));
        brake.clear();
        assert_eq!(brake.delay_at(later), Duration::ZERO);
    }

    #[test]
    fn soft_brake_queues_concurrent_checks() {
        let brake = SoftBrake::default();
        let start = Instant::now();
        assert_eq!(brake.reserve_at(start), Duration::ZERO, "off");
        for _ in 0..SOFT_BRAKE_AFTER {
            brake.failure_at(start);
        }
        // One step of spacing: ten attempts at once get consecutive slots.
        let step = SOFT_BRAKE_STEP;
        for n in 1..=10 {
            assert_eq!(brake.reserve_at(start), step * n, "{n}");
        }
        // Slots in the past do not pile up.
        let later = start + Duration::from_secs(60);
        assert_eq!(brake.reserve_at(later), step);
        // Never more than the maximum, even for a huge burst ...
        for _ in 0..1_000 {
            assert!(brake.reserve_at(later) <= SOFT_BRAKE_MAX);
        }
        // ... and the queue does not run away: after the maximum it is free.
        let after = later + SOFT_BRAKE_MAX;
        assert_eq!(brake.reserve_at(after), step);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_hashing_keeps_its_permit() {
        use std::sync::atomic::AtomicUsize;
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        fn job() {
            let now = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
            MOST.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        }
        // Callers that give up while their computation runs ...
        let cancelled = (0..2 * HASH_PERMITS)
            .map(|_| tokio::time::timeout(Duration::from_millis(50), argon2_work(job)));
        for result in futures_util::future::join_all(cancelled).await {
            assert!(result.is_err(), "cancelled");
        }
        // ... do not free a permit for new work before it ends.
        let fresh = (0..2 * HASH_PERMITS).map(|_| argon2_work(job));
        for result in futures_util::future::join_all(fresh).await {
            assert!(result.is_some());
        }
        assert!(MOST.load(Ordering::SeqCst) <= HASH_PERMITS, "{MOST:?}");
        assert!(MOST.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn cookie_value_needs_a_token() {
        let token = "ab".repeat(32);
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("tivio_session=x; {COOKIE_NAME}={token}")
                .parse()
                .unwrap(),
        );
        assert_eq!(cookie_value(&headers), Some(token.as_str()));
        headers.insert(header::COOKIE, format!("{COOKIE_NAME}=zz").parse().unwrap());
        assert_eq!(cookie_value(&headers), None);
        assert!(cookie(&token).contains("HttpOnly; Secure; SameSite=Lax; Path=/manage"));
        assert!(clear_cookie().contains("Max-Age=0"));
    }
}
