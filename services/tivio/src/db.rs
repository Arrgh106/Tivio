//! Database pool and shared types.

mod admin;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

pub use self::admin::*;

pub type UserId = uuid::Uuid;

/// One of the up to six profiles of an account (`profile_index` 1..=6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct ProfileRef {
    pub user_id: UserId,
    pub profile_index: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, sqlx::Type)]
#[sqlx(type_name = "tivio.source_type", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum SourceType {
    Jellyfin,
    Plex,
    Xtream,
    M3u,
}

/// A media source. The encrypted credential (`secret_enc`) is deliberately not part of it.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Source {
    pub id: uuid::Uuid,
    pub owner_user_id: UserId,
    pub kind: SourceType,
    pub name: String,
    pub internal_url: Option<String>,
    pub public_url: String,
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, sqlx::Type)]
#[sqlx(type_name = "tivio.offer_state", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum OfferState {
    Offered,
    Accepted,
    Declined,
}

/// The signed-in account a request acts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Actor {
    pub user_id: UserId,
    pub is_admin: bool,
}

pub async fn connect(database_url: &str) -> sqlx::Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(5)
        .min_connections(0)
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(300))
        .connect(database_url)
        .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapOutcome {
    /// The account is (now) an instance admin.
    Promoted,
    NotFound,
    /// More than one account has this address (case-insensitive).
    Ambiguous,
    /// E-mail not confirmed, account deleted or banned.
    NotEligible,
}

/// Makes the account with this e-mail address an instance admin (idempotent),
/// but only if exactly one account has it and that one is confirmed, not
/// deleted and not banned.
pub async fn bootstrap_admin(db: &PgPool, email: &str) -> sqlx::Result<BootstrapOutcome> {
    let rows: Vec<(UserId, bool)> = sqlx::query_as(
        "SELECT id,
                email_confirmed_at IS NOT NULL AND deleted_at IS NULL
                AND (banned_until IS NULL OR banned_until <= now())
           FROM auth.users WHERE lower(email) = lower($1) LIMIT 2",
    )
    .bind(email.trim())
    .fetch_all(db)
    .await?;
    let user = match rows.as_slice() {
        [] => return Ok(BootstrapOutcome::NotFound),
        [(user, true)] => *user,
        [_] => return Ok(BootstrapOutcome::NotEligible),
        _ => return Ok(BootstrapOutcome::Ambiguous),
    };
    sqlx::query(
        "INSERT INTO tivio.instance_admins (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(user)
    .execute(db)
    .await?;
    Ok(BootstrapOutcome::Promoted)
}

/// Loads the actor for a signed-in user; `None` if the account is gone,
/// deleted, banned or disabled.
pub async fn load_actor(db: &PgPool, user_id: UserId) -> sqlx::Result<Option<Actor>> {
    Ok(load_account(db, user_id).await?.map(|(actor, _)| actor))
}

/// [`load_actor`] plus the account's e-mail address (empty if it has none).
pub async fn load_account(db: &PgPool, user_id: UserId) -> sqlx::Result<Option<(Actor, String)>> {
    let row: Option<(bool, bool, Option<String>)> = sqlx::query_as(
        "SELECT coalesce(u.banned_until > now(), false) OR u.deleted_at IS NOT NULL
                OR EXISTS (SELECT 1 FROM tivio.accounts_meta m
                            WHERE m.user_id = u.id AND m.disabled_at IS NOT NULL),
                EXISTS (SELECT 1 FROM tivio.instance_admins a WHERE a.user_id = u.id),
                u.email::text
           FROM auth.users u WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    Ok(match row {
        Some((false, is_admin, email)) => {
            Some((Actor { user_id, is_admin }, email.unwrap_or_default()))
        }
        _ => None,
    })
}

pub async fn ping(db: &PgPool) -> sqlx::Result<()> {
    sqlx::query("SELECT 1").execute(db).await.map(|_| ())
}

// ---------------------------------------------------------------------------
// Sources, offers, assignments
// ---------------------------------------------------------------------------

/// Errors of the source, offer and assignment functions.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("keine Berechtigung")]
    Forbidden,
    #[error("nicht gefunden")]
    NotFound,
    #[error("ungültige Angabe: {0}")]
    Invalid(&'static str),
    /// The change would leave the instance without a usable admin.
    #[error("letzter Administrator")]
    LastAdmin,
    #[error("gespeicherter Zugang nicht lesbar")]
    Crypto(#[from] crate::crypto::CryptoError),
    #[error(transparent)]
    Db(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Error {
        // A referenced account (owner, recipient, profile owner) does not exist.
        if let sqlx::Error::Database(db) = &e
            && db.code().as_deref() == Some("23503")
        {
            return Error::NotFound;
        }
        Error::Db(e)
    }
}

/// Source-wide secret (`sources.secret_enc`), plaintext JSON:
/// Jellyfin `{"admin_key":"…"}`, Xtream `{"username":"…","password":"…"}`,
/// Plex and M3U none (`null` or empty).
#[derive(Clone, PartialEq, Eq)]
pub enum SourceSecret {
    JellyfinAdmin { admin_key: String },
    Xtream { username: String, password: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JellyfinAdminJson {
    admin_key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginJson {
    username: String,
    password: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JellyfinUserJson {
    user_id: String,
    token: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenJson {
    token: String,
}

fn to_json<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("serializing plain string fields cannot fail")
}

fn is_null(plain: &[u8]) -> bool {
    let trimmed = plain.trim_ascii();
    trimmed.is_empty() || trimmed == b"null"
}

impl SourceSecret {
    pub fn to_json(&self) -> Vec<u8> {
        match self {
            SourceSecret::JellyfinAdmin { admin_key } => to_json(&JellyfinAdminJson {
                admin_key: admin_key.clone(),
            }),
            SourceSecret::Xtream { username, password } => to_json(&LoginJson {
                username: username.clone(),
                password: password.clone(),
            }),
        }
    }

    /// Parses the plaintext for a source of type `kind`; `None` for `null`/empty.
    pub fn parse(kind: SourceType, plain: &[u8]) -> Result<Option<SourceSecret>, Error> {
        if is_null(plain) {
            return Ok(None);
        }
        let invalid = |_| Error::Invalid("Quellen-Zugang passt nicht zum Quellentyp");
        Ok(Some(match kind {
            SourceType::Jellyfin => {
                let j: JellyfinAdminJson = serde_json::from_slice(plain).map_err(invalid)?;
                SourceSecret::JellyfinAdmin {
                    admin_key: j.admin_key,
                }
            }
            SourceType::Xtream => {
                let j: LoginJson = serde_json::from_slice(plain).map_err(invalid)?;
                SourceSecret::Xtream {
                    username: j.username,
                    password: j.password,
                }
            }
            SourceType::Plex | SourceType::M3u => {
                return Err(Error::Invalid(
                    "dieser Quellentyp hat keinen Quellen-Zugang",
                ));
            }
        }))
    }
}

impl std::fmt::Debug for SourceSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SourceSecret::JellyfinAdmin { .. } => "SourceSecret::JellyfinAdmin(<redacted>)",
            SourceSecret::Xtream { .. } => "SourceSecret::Xtream(<redacted>)",
        })
    }
}

/// Access of an offer or a profile (`source_offers.credential_enc`,
/// `profile_sources.credential_enc`), plaintext JSON: Jellyfin
/// `{"user_id":"…","token":"…"}`, Plex `{"token":"…"}`, Xtream
/// `{"username":"…","password":"…"}`.
#[derive(Clone, PartialEq, Eq)]
pub enum AccessCredential {
    Jellyfin { user_id: String, token: String },
    Plex { token: String },
    Xtream { username: String, password: String },
}

impl AccessCredential {
    pub fn to_json(&self) -> Vec<u8> {
        match self {
            AccessCredential::Jellyfin { user_id, token } => to_json(&JellyfinUserJson {
                user_id: user_id.clone(),
                token: token.clone(),
            }),
            AccessCredential::Plex { token } => to_json(&TokenJson {
                token: token.clone(),
            }),
            AccessCredential::Xtream { username, password } => to_json(&LoginJson {
                username: username.clone(),
                password: password.clone(),
            }),
        }
    }

    /// Parses the plaintext for a source of type `kind`.
    pub fn parse(kind: SourceType, plain: &[u8]) -> Result<AccessCredential, Error> {
        let invalid = |_| Error::Invalid("Zugang passt nicht zum Quellentyp");
        Ok(match kind {
            SourceType::Jellyfin => {
                let j: JellyfinUserJson = serde_json::from_slice(plain).map_err(invalid)?;
                AccessCredential::Jellyfin {
                    user_id: j.user_id,
                    token: j.token,
                }
            }
            SourceType::Plex => {
                let j: TokenJson = serde_json::from_slice(plain).map_err(invalid)?;
                AccessCredential::Plex { token: j.token }
            }
            SourceType::Xtream => {
                let j: LoginJson = serde_json::from_slice(plain).map_err(invalid)?;
                AccessCredential::Xtream {
                    username: j.username,
                    password: j.password,
                }
            }
            SourceType::M3u => return Err(Error::Invalid("M3U-Quellen haben keinen Zugang")),
        })
    }
}

impl std::fmt::Debug for AccessCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AccessCredential::Jellyfin { .. } => "AccessCredential::Jellyfin(<redacted>)",
            AccessCredential::Plex { .. } => "AccessCredential::Plex(<redacted>)",
            AccessCredential::Xtream { .. } => "AccessCredential::Xtream(<redacted>)",
        })
    }
}

/// The decrypted credential that applies to an assignment, by precedence
/// profile > offer > source-wide. `SourceWide` exists only for Xtream sources
/// assigned to the owner's own profiles, so every variant holds plaintext JSON
/// in the [`AccessCredential`] format (the Xtream source secret has the same
/// format). Jellyfin and Plex without profile or offer access give `None`.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    Profile(Vec<u8>),
    Offer(Vec<u8>),
    SourceWide(Vec<u8>),
    None,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Credential::Profile(_) => "Credential::Profile(<redacted>)",
            Credential::Offer(_) => "Credential::Offer(<redacted>)",
            Credential::SourceWide(_) => "Credential::SourceWide(<redacted>)",
            Credential::None => "Credential::None",
        })
    }
}

/// A source assigned to a profile, with the credential the profile uses.
#[derive(Debug, Clone)]
pub struct Assignment {
    pub source: Source,
    pub credential: Credential,
    /// The source's owner is an instance admin: only then may the source
    /// reach private addresses (see [`crate::net::NetPolicy::for_owner`]).
    pub owner_is_admin: bool,
}

/// A new source; `secret` is the plaintext JSON of a [`SourceSecret`].
pub struct NewSource {
    pub kind: SourceType,
    pub name: String,
    pub internal_url: Option<String>,
    pub public_url: String,
    pub config: serde_json::Value,
    pub secret: Option<Vec<u8>>,
}

impl std::fmt::Debug for NewSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewSource")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("internal_url", &self.internal_url)
            .field("public_url", &self.public_url)
            .field("config", &self.config)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// What happens to the stored source-wide secret on an update.
pub enum SecretChange {
    Keep,
    Clear,
    /// Plaintext JSON of a [`SourceSecret`].
    Set(Vec<u8>),
}

impl std::fmt::Debug for SecretChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SecretChange::Keep => "Keep",
            SecretChange::Clear => "Clear",
            SecretChange::Set(_) => "Set(<redacted>)",
        })
    }
}

/// Changeable fields of a source (the type is fixed: the secret format depends on it).
#[derive(Debug)]
pub struct UpdateSource {
    pub name: String,
    pub internal_url: Option<String>,
    pub public_url: String,
    pub config: serde_json::Value,
    pub secret: SecretChange,
}

const SOURCE_COLUMNS: &str =
    "id, owner_user_id, type AS kind, name, internal_url, public_url, config";

fn source_aad(id: uuid::Uuid) -> String {
    format!("source:{id}")
}

fn offer_aad(source_id: uuid::Uuid, to_user: UserId) -> String {
    format!("offer:{source_id}:{to_user}")
}

fn profile_source_aad(source_id: uuid::Uuid, target: ProfileRef) -> String {
    format!(
        "profile_source:{source_id}:{}:{}",
        target.user_id, target.profile_index
    )
}

/// Encrypts a source secret after checking its format; `None` for no secret.
fn seal_source_secret(
    key: &[u8; 32],
    id: uuid::Uuid,
    kind: SourceType,
    plain: &[u8],
) -> Result<Option<Vec<u8>>, Error> {
    Ok(SourceSecret::parse(kind, plain)?.map(|_| crate::crypto::seal(key, &source_aad(id), plain)))
}

fn profile_refs(rows: Vec<(UserId, i16)>) -> Vec<ProfileRef> {
    rows.into_iter()
        .map(|(user_id, profile_index)| ProfileRef {
            user_id,
            profile_index,
        })
        .collect()
}

/// Profiles of `user` (or of every account when `None`) that have `source_id` assigned.
async fn assigned_profiles(
    conn: &mut sqlx::PgConnection,
    source_id: uuid::Uuid,
    user: Option<UserId>,
) -> sqlx::Result<Vec<ProfileRef>> {
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "SELECT user_id, profile_index FROM tivio.profile_sources
          WHERE source_id = $1 AND ($2::uuid IS NULL OR user_id = $2)
          ORDER BY user_id, profile_index",
    )
    .bind(source_id)
    .bind(user)
    .fetch_all(conn)
    .await?;
    Ok(profile_refs(rows))
}

/// Loads and locks a source the actor may manage; `NotFound` otherwise, so
/// that other accounts cannot probe which sources exist.
async fn managed_source(
    conn: &mut sqlx::PgConnection,
    actor: &Actor,
    id: uuid::Uuid,
    lock: &str,
) -> Result<Source, Error> {
    sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM tivio.sources WHERE id = $1 {lock}"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?
    .filter(|source| crate::authz::can_manage_source(actor, source))
    .ok_or(Error::NotFound)
}

/// [`create_source_in`] on its own.
pub async fn create_source(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    owner: UserId,
    new: NewSource,
) -> Result<Source, Error> {
    let mut conn = db.acquire().await?;
    create_source_in(&mut conn, key, actor, owner, new).await
}

/// Creates a source for `owner` (the owner itself or an admin), inside the
/// caller's transaction, so the web layer can write its audit entry with it.
pub async fn create_source_in(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    actor: &Actor,
    owner: UserId,
    new: NewSource,
) -> Result<Source, Error> {
    if !actor.is_admin && actor.user_id != owner {
        return Err(Error::Forbidden);
    }
    let id = uuid::Uuid::new_v4();
    let secret_enc = match &new.secret {
        Some(plain) => seal_source_secret(key, id, new.kind, plain)?,
        None => None,
    };
    let source = sqlx::query_as::<_, Source>(&format!(
        "INSERT INTO tivio.sources
             (id, owner_user_id, type, name, internal_url, public_url, config, secret_enc)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING {SOURCE_COLUMNS}"
    ))
    .bind(id)
    .bind(owner)
    .bind(new.kind)
    .bind(&new.name)
    .bind(&new.internal_url)
    .bind(&new.public_url)
    .bind(&new.config)
    .bind(secret_enc)
    .fetch_one(conn)
    .await?;
    Ok(source)
}

/// [`update_source_in`] in its own transaction.
pub async fn update_source(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    id: uuid::Uuid,
    change: UpdateSource,
) -> Result<(Source, Vec<ProfileRef>), Error> {
    let mut tx = db.begin().await?;
    let result = update_source_in(&mut tx, key, actor, id, change).await?;
    tx.commit().await?;
    Ok(result)
}

/// Updates a source the actor manages, inside the caller's transaction;
/// returns it and every profile (of any account) that has it assigned.
pub async fn update_source_in(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    actor: &Actor,
    id: uuid::Uuid,
    change: UpdateSource,
) -> Result<(Source, Vec<ProfileRef>), Error> {
    let kind = managed_source(&mut *conn, actor, id, "FOR UPDATE")
        .await?
        .kind;
    let (replace_secret, secret_enc) = match &change.secret {
        SecretChange::Keep => (false, None),
        SecretChange::Clear => (true, None),
        SecretChange::Set(plain) => (true, seal_source_secret(key, id, kind, plain)?),
    };
    let source = sqlx::query_as::<_, Source>(&format!(
        "UPDATE tivio.sources
            SET name = $2, internal_url = $3, public_url = $4, config = $5,
                secret_enc = CASE WHEN $6 THEN $7 ELSE secret_enc END,
                updated_at = now()
          WHERE id = $1
          RETURNING {SOURCE_COLUMNS}"
    ))
    .bind(id)
    .bind(&change.name)
    .bind(&change.internal_url)
    .bind(&change.public_url)
    .bind(&change.config)
    .bind(replace_secret)
    .bind(secret_enc)
    .fetch_one(&mut *conn)
    .await?;
    let affected = assigned_profiles(conn, id, None).await?;
    Ok((source, affected))
}

/// [`delete_source_in`] in its own transaction.
pub async fn delete_source(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = delete_source_in(&mut tx, public_url, actor, id).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Deletes a source the actor manages, with its offers and assignments,
/// inside the caller's transaction; returns the profiles (of any account)
/// that had it assigned.
pub async fn delete_source_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    // Lock first: a concurrent assign either finishes before (and is returned
    // here) or fails on the missing source afterwards.
    managed_source(&mut *conn, actor, id, "FOR UPDATE").await?;
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "DELETE FROM tivio.profile_sources WHERE source_id = $1
          RETURNING user_id, profile_index",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM tivio.sources WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    let affected = profile_refs(rows);
    sync_addon_rows(conn, public_url, &affected).await?;
    Ok(affected)
}

async fn get_source(db: &PgPool, id: uuid::Uuid) -> sqlx::Result<Option<Source>> {
    sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM tivio.sources WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// The source, but only for actors that may manage it (admins and the owner).
pub async fn get_source_for(
    db: &PgPool,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Option<Source>, Error> {
    Ok(get_source(db, id)
        .await?
        .filter(|source| crate::authz::can_manage_source(actor, source)))
}

/// Decrypted source-wide secret (plaintext JSON) of a source the actor
/// manages; `None` if none is stored.
pub async fn source_secret(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Option<Vec<u8>>, Error> {
    let row: Option<(UserId, Option<Vec<u8>>)> =
        sqlx::query_as("SELECT owner_user_id, secret_enc FROM tivio.sources WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await?;
    let sealed = match row {
        Some((owner, sealed)) if actor.is_admin || actor.user_id == owner => sealed,
        _ => return Err(Error::NotFound),
    };
    Ok(match sealed {
        Some(sealed) => Some(crate::crypto::open(key, &source_aad(id), &sealed)?),
        None => None,
    })
}

/// [`offer_source_in`] in its own transaction.
pub async fn offer_source(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
    credential: &[u8],
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = offer_source_in(&mut tx, key, actor, source_id, to_user, credential).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Offers a source the actor manages to another account, with the access its
/// profiles will use (plaintext JSON of an [`AccessCredential`]), inside the
/// caller's transaction. Offering again replaces the access; an accepted
/// offer stays accepted, any other becomes pending again. Returns the
/// recipient's profiles that have the source assigned (their access changed).
pub async fn offer_source_in(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
    credential: &[u8],
) -> Result<Vec<ProfileRef>, Error> {
    let source = managed_source(&mut *conn, actor, source_id, "FOR SHARE").await?;
    if credential.trim_ascii().is_empty() {
        return Err(Error::Invalid("ein Angebot braucht einen Zugang"));
    }
    if source.owner_user_id == to_user {
        return Err(Error::Invalid(
            "eine Quelle kann nicht dem eigenen Konto angeboten werden",
        ));
    }
    AccessCredential::parse(source.kind, credential)?;
    let sealed = crate::crypto::seal(key, &offer_aad(source_id, to_user), credential);
    sqlx::query(
        "INSERT INTO tivio.source_offers (source_id, to_user_id, state, credential_enc)
         VALUES ($1, $2, 'offered', $3)
         ON CONFLICT (source_id, to_user_id) DO UPDATE
            SET credential_enc = EXCLUDED.credential_enc,
                state = CASE WHEN source_offers.state = 'accepted'
                             THEN 'accepted'::tivio.offer_state
                             ELSE 'offered'::tivio.offer_state END,
                offered_at = CASE WHEN source_offers.state = 'accepted'
                                  THEN source_offers.offered_at ELSE now() END,
                decided_at = CASE WHEN source_offers.state = 'accepted'
                                  THEN source_offers.decided_at END",
    )
    .bind(source_id)
    .bind(to_user)
    .bind(sealed)
    .execute(&mut *conn)
    .await?;
    Ok(assigned_profiles(conn, source_id, Some(to_user)).await?)
}

/// State of the offer of `source_id` to `to_user`, locked `FOR UPDATE` until
/// the caller's transaction ends; `None` without an offer. Only for admins,
/// the source's owner and the recipient (`NotFound` for anyone else).
pub async fn offer_state_in(
    conn: &mut sqlx::PgConnection,
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
) -> Result<Option<OfferState>, Error> {
    let owner: Option<UserId> =
        sqlx::query_scalar("SELECT owner_user_id FROM tivio.sources WHERE id = $1")
            .bind(source_id)
            .fetch_optional(&mut *conn)
            .await?;
    let allowed = owner
        .is_some_and(|owner| actor.is_admin || actor.user_id == owner || actor.user_id == to_user);
    if !allowed {
        return Err(Error::NotFound);
    }
    Ok(sqlx::query_scalar(
        "SELECT state FROM tivio.source_offers
          WHERE source_id = $1 AND to_user_id = $2 FOR UPDATE",
    )
    .bind(source_id)
    .bind(to_user)
    .fetch_optional(conn)
    .await?)
}

/// [`decide_offer_in`] in its own transaction.
pub async fn decide_offer(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
    accept: bool,
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = decide_offer_in(&mut tx, public_url, actor, source_id, to_user, accept).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Accepts or declines an offer made to `to_user` (the recipient or an
/// admin), inside the caller's transaction. Declining (also after accepting)
/// removes the source from all of the recipient's profiles and syncs their
/// add-on rows; returns those profiles.
pub async fn decide_offer_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
    accept: bool,
) -> Result<Vec<ProfileRef>, Error> {
    if !crate::authz::can_decide_offer(actor, to_user) {
        return Err(Error::Forbidden);
    }
    let state = if accept {
        OfferState::Accepted
    } else {
        OfferState::Declined
    };
    let updated = sqlx::query(
        "UPDATE tivio.source_offers SET state = $3, decided_at = now()
          WHERE source_id = $1 AND to_user_id = $2",
    )
    .bind(source_id)
    .bind(to_user)
    .bind(state)
    .execute(&mut *conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    let affected = if accept {
        Vec::new()
    } else {
        remove_assignments(&mut *conn, source_id, to_user).await?
    };
    sync_addon_rows(conn, public_url, &affected).await?;
    Ok(affected)
}

/// Brings the managed add-on rows of `profiles` in line with their
/// assignments (see [`crate::addon_rows::sync_profile_addon_in`]), in a fixed
/// order so that concurrent transactions take the profile locks alike.
async fn sync_addon_rows(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    profiles: &[ProfileRef],
) -> Result<(), Error> {
    let mut sorted = profiles.to_vec();
    sorted.sort_by_key(|p| (p.user_id, p.profile_index));
    sorted.dedup();
    for p in sorted {
        crate::addon_rows::sync_profile_addon_in(conn, public_url, p).await?;
    }
    Ok(())
}

async fn remove_assignments(
    conn: &mut sqlx::PgConnection,
    source_id: uuid::Uuid,
    user: UserId,
) -> sqlx::Result<Vec<ProfileRef>> {
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "DELETE FROM tivio.profile_sources WHERE source_id = $1 AND user_id = $2
          RETURNING user_id, profile_index",
    )
    .bind(source_id)
    .bind(user)
    .fetch_all(conn)
    .await?;
    Ok(profile_refs(rows))
}

/// [`revoke_offer_in`] in its own transaction.
pub async fn revoke_offer(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = revoke_offer_in(&mut tx, public_url, actor, source_id, to_user).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Withdraws an offer of a source the actor manages, inside the caller's
/// transaction: deletes it and the source's assignments in the recipient's
/// profiles (syncing their add-on rows); returns those profiles.
pub async fn revoke_offer_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    source_id: uuid::Uuid,
    to_user: UserId,
) -> Result<Vec<ProfileRef>, Error> {
    managed_source(&mut *conn, actor, source_id, "FOR SHARE").await?;
    // Waits for an assign holding the offer row (FOR SHARE) to commit; the
    // DELETE below then sees and removes that assignment too.
    let deleted =
        sqlx::query("DELETE FROM tivio.source_offers WHERE source_id = $1 AND to_user_id = $2")
            .bind(source_id)
            .bind(to_user)
            .execute(&mut *conn)
            .await?;
    if deleted.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    let affected = remove_assignments(&mut *conn, source_id, to_user).await?;
    sync_addon_rows(conn, public_url, &affected).await?;
    Ok(affected)
}

/// Instance-wide settings a write needs besides the database: the key that
/// seals stored credentials and the public base URL of the managed add-on.
#[derive(Clone, Copy)]
pub struct Instance<'a> {
    pub key: &'a [u8; 32],
    pub public_url: &'a str,
}

impl std::fmt::Debug for Instance<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance")
            .field("key", &"<redacted>")
            .field("public_url", &self.public_url)
            .finish()
    }
}

/// [`assign_in`] in its own transaction.
pub async fn assign(
    db: &PgPool,
    instance: Instance<'_>,
    actor: &Actor,
    source_id: uuid::Uuid,
    target: ProfileRef,
    credential: Option<&[u8]>,
    sort_order: i32,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    assign_in(
        &mut tx, instance, actor, source_id, target, credential, sort_order,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Assigns a source to a profile (or updates credential and order of an
/// existing assignment), inside the caller's transaction. Allowed per
/// [`crate::authz::can_assign`]; in addition a foreign account's profile always
/// needs an accepted offer and takes no own credential (the offer's access
/// applies), else `Forbidden`. `credential` is the plaintext JSON of an
/// [`AccessCredential`]. Holds the source and offer rows `FOR SHARE` until the
/// transaction ends, so a concurrent revoke, decline or delete waits and then
/// removes this assignment as well.
pub async fn assign_in(
    conn: &mut sqlx::PgConnection,
    instance: Instance<'_>,
    actor: &Actor,
    source_id: uuid::Uuid,
    target: ProfileRef,
    credential: Option<&[u8]>,
    sort_order: i32,
) -> Result<(), Error> {
    let Instance { key, public_url } = instance;
    if !(1..=6).contains(&target.profile_index) {
        return Err(Error::Invalid("Profilnummer muss zwischen 1 und 6 liegen"));
    }
    let source = sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM tivio.sources WHERE id = $1 FOR SHARE"
    ))
    .bind(source_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    let foreign = source.owner_user_id != target.user_id;
    let accepted = foreign && {
        let state: Option<OfferState> = sqlx::query_scalar(
            "SELECT state FROM tivio.source_offers
              WHERE source_id = $1 AND to_user_id = $2 FOR SHARE",
        )
        .bind(source_id)
        .bind(target.user_id)
        .fetch_optional(&mut *conn)
        .await?;
        state == Some(OfferState::Accepted)
    };
    if !crate::authz::can_assign(actor, &source, &target, accepted)
        || (foreign && (!accepted || credential.is_some()))
    {
        return Err(Error::Forbidden);
    }
    let sealed = match credential {
        Some(plain) => {
            AccessCredential::parse(source.kind, plain)?;
            Some(crate::crypto::seal(
                key,
                &profile_source_aad(source_id, target),
                plain,
            ))
        }
        None => None,
    };
    sqlx::query(
        "INSERT INTO tivio.profile_sources
             (source_id, user_id, profile_index, sort_order, credential_enc)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (source_id, user_id, profile_index) DO UPDATE
            SET sort_order = EXCLUDED.sort_order,
                credential_enc = EXCLUDED.credential_enc",
    )
    .bind(source_id)
    .bind(target.user_id)
    .bind(target.profile_index)
    .bind(sort_order)
    .bind(sealed)
    .execute(&mut *conn)
    .await?;
    crate::addon_rows::sync_profile_addon_in(conn, public_url, target).await?;
    Ok(())
}

/// [`unassign_in`] in its own transaction.
pub async fn unassign(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    source_id: uuid::Uuid,
    target: ProfileRef,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    unassign_in(&mut tx, public_url, actor, source_id, target).await?;
    tx.commit().await?;
    Ok(())
}

/// Removes a source from a profile, inside the caller's transaction: admins,
/// the source's owner, or the account the profile belongs to.
pub async fn unassign_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    source_id: uuid::Uuid,
    target: ProfileRef,
) -> Result<(), Error> {
    let source = sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM tivio.sources WHERE id = $1"
    ))
    .bind(source_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    if !crate::authz::can_manage_source(actor, &source) && actor.user_id != target.user_id {
        return Err(Error::NotFound);
    }
    let deleted = sqlx::query(
        "DELETE FROM tivio.profile_sources
          WHERE source_id = $1 AND user_id = $2 AND profile_index = $3",
    )
    .bind(source_id)
    .bind(target.user_id)
    .bind(target.profile_index)
    .execute(&mut *conn)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    crate::addon_rows::sync_profile_addon_in(conn, public_url, target).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct AssignmentRow {
    #[sqlx(flatten)]
    source: Source,
    secret_enc: Option<Vec<u8>>,
    profile_enc: Option<Vec<u8>>,
    offer_enc: Option<Vec<u8>>,
    owner_is_admin: bool,
}

/// Enabled sources of a profile in display order, with the decrypted
/// credential each one uses. Foreign sources appear only while their offer is
/// accepted and never fall back to the owner's source-wide secret.
///
/// No actor: this serves the add-on, which is authenticated by the profile's
/// add-on key and only ever gets the profile's own assignments.
pub async fn assignments_for_profile(
    db: &PgPool,
    key: &[u8; 32],
    profile: ProfileRef,
) -> Result<Vec<Assignment>, Error> {
    let rows: Vec<AssignmentRow> = sqlx::query_as(
        "SELECT s.id, s.owner_user_id, s.type AS kind, s.name, s.internal_url,
                s.public_url, s.config, s.secret_enc,
                ps.credential_enc AS profile_enc, o.credential_enc AS offer_enc,
                EXISTS (SELECT 1 FROM tivio.instance_admins a
                         WHERE a.user_id = s.owner_user_id) AS owner_is_admin
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
           LEFT JOIN tivio.source_offers o
                  ON o.source_id = ps.source_id AND o.to_user_id = ps.user_id
                 AND o.state = 'accepted'
          WHERE ps.user_id = $1 AND ps.profile_index = $2 AND ps.enabled
            AND (s.owner_user_id = ps.user_id OR o.source_id IS NOT NULL)
          ORDER BY ps.sort_order, s.name, s.id",
    )
    .bind(profile.user_id)
    .bind(profile.profile_index)
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|row| {
            let id = row.source.id;
            let own = row.source.owner_user_id == profile.user_id;
            let open = |aad: String, sealed: Vec<u8>| crate::crypto::open(key, &aad, &sealed);
            let credential = match (row.profile_enc, row.offer_enc, row.secret_enc) {
                (Some(sealed), _, _) => {
                    Credential::Profile(open(profile_source_aad(id, profile), sealed)?)
                }
                (None, Some(sealed), _) if !own => {
                    Credential::Offer(open(offer_aad(id, profile.user_id), sealed)?)
                }
                // Only Xtream falls back to the source-wide login, and never
                // for a foreign account. The Jellyfin admin key never reaches
                // a profile.
                (None, _, Some(sealed)) if own && row.source.kind == SourceType::Xtream => {
                    Credential::SourceWide(open(source_aad(id), sealed)?)
                }
                _ => Credential::None,
            };
            Ok(Assignment {
                source: row.source,
                credential,
                owner_is_admin: row.owner_is_admin,
            })
        })
        .collect()
}

/// Appends an audit entry; `details` must not contain secrets.
/// Takes any executor, so a change and its entry can share a transaction.
pub async fn audit<'e>(
    db: impl sqlx::PgExecutor<'e>,
    actor: &Actor,
    action: &str,
    target: &str,
    details: serde_json::Value,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO tivio.audit_log (actor_user_id, action, target, details)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(actor.user_id)
    .bind(action)
    .bind(target)
    .bind(details)
    .execute(db)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Profiles (`public.profiles`, shared with the Nuvio apps)
//
// Every change writes its audit entry (`profile.*`, target
// `profile:{user_id}:{index}`) in the same transaction: no change without
// its entry.
// ---------------------------------------------------------------------------

/// Highest `profile_index` an account can have.
pub const MAX_PROFILES: i16 = 6;
/// What the apps store for a profile without a chosen colour.
pub const DEFAULT_AVATAR_COLOR: &str = "#1E88E5";

/// A profile as the web UI shows it. Profile 1 always exists for the apps,
/// which create its row lazily; without a row it is `stored: false`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Profile {
    pub profile_index: i16,
    pub name: String,
    pub avatar_color_hex: String,
    pub pin_enabled: bool,
    pub stored: bool,
    /// Profile 2..=6 uses profile 1's add-ons in the apps, so its own
    /// managed add-on (and with it its Tivio sources) does not reach them.
    pub uses_primary_addons: bool,
}

/// A source assigned to a profile, without any credential (for overviews).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ProfileSourceName {
    pub profile_index: i16,
    pub source_id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
    /// The account owns the source (otherwise it came through an offer).
    pub is_own: bool,
}

/// Profile management is for the account itself and for admins; anyone else
/// gets `NotFound`, so foreign accounts cannot be probed.
fn ensure_account(actor: &Actor, user: UserId) -> Result<(), Error> {
    if actor.is_admin || actor.user_id == user {
        Ok(())
    } else {
        Err(Error::NotFound)
    }
}

/// Audit target of a profile: `profile:{user_id}:{index}`.
pub fn profile_audit_target(user: UserId, index: i16) -> String {
    format!("profile:{user}:{index}")
}

fn ensure_index(index: i16) -> Result<(), Error> {
    if (1..=MAX_PROFILES).contains(&index) {
        Ok(())
    } else {
        Err(Error::NotFound)
    }
}

/// E-mail address of an account (empty if it has none); `None` if it does not exist.
pub async fn account_email(db: &PgPool, user: UserId) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT coalesce(email::text, '') FROM auth.users WHERE id = $1")
        .bind(user)
        .fetch_optional(db)
        .await
}

/// The account's profiles by index; profile 1 is always included.
pub async fn list_profiles(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
) -> Result<Vec<Profile>, Error> {
    ensure_account(actor, user)?;
    let mut profiles: Vec<Profile> = sqlx::query_as(
        "SELECT profile_index::int2 AS profile_index, name, avatar_color_hex, pin_enabled,
                true AS stored,
                (profile_index > 1 AND coalesce(uses_primary_addons, false))
                    AS uses_primary_addons
           FROM public.profiles
          WHERE user_id = $1 AND profile_index BETWEEN 1 AND $2
          ORDER BY profile_index",
    )
    .bind(user)
    .bind(i32::from(MAX_PROFILES))
    .fetch_all(db)
    .await?;
    if profiles.first().is_none_or(|p| p.profile_index != 1) {
        profiles.insert(
            0,
            Profile {
                profile_index: 1,
                name: String::new(),
                avatar_color_hex: DEFAULT_AVATAR_COLOR.to_owned(),
                pin_enabled: false,
                stored: false,
                uses_primary_addons: false,
            },
        );
    }
    Ok(profiles)
}

/// Creates a profile at the lowest free index 2..=6 (profile 1 always counts
/// as taken); `None` when all six exist. The apps' insert trigger adds the
/// default add-ons.
pub async fn create_profile(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    name: &str,
    avatar_color_hex: &str,
) -> Result<Option<i16>, Error> {
    ensure_account(actor, user)?;
    // A concurrent create may take the same index; ON CONFLICT then yields no
    // row and the next round picks another one.
    for _ in 0..MAX_PROFILES {
        let mut tx = db.begin().await?;
        let created: Option<i16> = sqlx::query_scalar(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id, name, avatar_color_hex)
             SELECT $1, i, i, $2, $3
               FROM generate_series(2, $4) AS i
              WHERE NOT EXISTS (SELECT 1 FROM public.profiles p
                                 WHERE p.user_id = $1 AND p.profile_index = i)
              ORDER BY i LIMIT 1
             ON CONFLICT (user_id, profile_index) DO NOTHING
             RETURNING profile_index::int2",
        )
        .bind(user)
        .bind(name)
        .bind(avatar_color_hex)
        .bind(i32::from(MAX_PROFILES))
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(index) = created {
            audit(
                &mut *tx,
                actor,
                "profile.create",
                &profile_audit_target(user, index),
                serde_json::json!({ "name": name, "avatar_color": avatar_color_hex }),
            )
            .await?;
            tx.commit().await?;
            return Ok(Some(index));
        }
        let taken: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.profiles
              WHERE user_id = $1 AND profile_index BETWEEN 2 AND $2",
        )
        .bind(user)
        .bind(i32::from(MAX_PROFILES))
        .fetch_one(&mut *tx)
        .await?;
        if taken >= i64::from(MAX_PROFILES - 1) {
            return Ok(None);
        }
    }
    Ok(None)
}

/// Renames and recolours a profile. Profile 1 is created when it has no row
/// yet; any other missing profile is `NotFound`.
pub async fn update_profile(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    index: i16,
    name: &str,
    avatar_color_hex: &str,
) -> Result<(), Error> {
    ensure_account(actor, user)?;
    ensure_index(index)?;
    let mut tx = db.begin().await?;
    let updated = if index == 1 {
        sqlx::query(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id, name, avatar_color_hex)
             VALUES ($1, 1, 1, $2, $3)
             ON CONFLICT (user_id, profile_index) DO UPDATE
                SET name = EXCLUDED.name, avatar_color_hex = EXCLUDED.avatar_color_hex,
                    updated_at = now()",
        )
        .bind(user)
        .bind(name)
        .bind(avatar_color_hex)
        .execute(&mut *tx)
        .await?
    } else {
        sqlx::query(
            "UPDATE public.profiles SET name = $3, avatar_color_hex = $4, updated_at = now()
              WHERE user_id = $1 AND profile_index = $2",
        )
        .bind(user)
        .bind(i32::from(index))
        .bind(name)
        .bind(avatar_color_hex)
        .execute(&mut *tx)
        .await?
    };
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    audit(
        &mut *tx,
        actor,
        "profile.update",
        &profile_audit_target(user, index),
        serde_json::json!({ "name": name, "avatar_color": avatar_color_hex }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Removes a profile's PIN the way the apps' `clear_profile_pin` does (that
/// function needs the end user's session, so the service cannot call it).
pub async fn reset_profile_pin(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    index: i16,
) -> Result<(), Error> {
    ensure_account(actor, user)?;
    ensure_index(index)?;
    let mut tx = db.begin().await?;
    let updated = sqlx::query(
        "UPDATE public.profiles
            SET pin_enabled = false, pin_hash = NULL, pin_updated_at = now(),
                failed_pin_attempts = 0, pin_locked_until = NULL, updated_at = now()
          WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(user)
    .bind(i32::from(index))
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    audit(
        &mut *tx,
        actor,
        "profile.pin_reset",
        &profile_audit_target(user, index),
        serde_json::json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Deletes a profile (2..=6). The apps' delete trigger removes all
/// profile-scoped data with it, including the Tivio assignments, the add-on
/// key and the managed add-on row.
pub async fn delete_profile(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    index: i16,
) -> Result<(), Error> {
    ensure_account(actor, user)?;
    ensure_index(index)?;
    if index == 1 {
        return Err(Error::Invalid("Profil 1 kann nicht gelöscht werden"));
    }
    let mut tx = db.begin().await?;
    let deleted =
        sqlx::query("DELETE FROM public.profiles WHERE user_id = $1 AND profile_index = $2")
            .bind(user)
            .bind(i32::from(index))
            .execute(&mut *tx)
            .await?;
    if deleted.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    audit(
        &mut *tx,
        actor,
        "profile.delete",
        &profile_audit_target(user, index),
        serde_json::json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Names of the sources each profile of the account uses, in display order:
/// the same selection as [`assignments_for_profile`], but nothing is decrypted.
pub async fn profile_source_names(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
) -> Result<Vec<ProfileSourceName>, Error> {
    ensure_account(actor, user)?;
    Ok(sqlx::query_as(
        "SELECT ps.profile_index, s.id AS source_id, s.name, s.type AS kind,
                s.owner_user_id = ps.user_id AS is_own
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
           LEFT JOIN tivio.source_offers o
                  ON o.source_id = ps.source_id AND o.to_user_id = ps.user_id
                 AND o.state = 'accepted'
          WHERE ps.user_id = $1 AND ps.enabled
            AND (s.owner_user_id = ps.user_id OR o.source_id IS NOT NULL)
          ORDER BY ps.profile_index, ps.sort_order, s.name, s.id",
    )
    .bind(user)
    .fetch_all(db)
    .await?)
}

/// Number of offers to the account that wait for a decision.
pub async fn open_offer_count(db: &PgPool, actor: &Actor, user: UserId) -> Result<i64, Error> {
    ensure_account(actor, user)?;
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM tivio.source_offers WHERE to_user_id = $1 AND state = 'offered'",
    )
    .bind(user)
    .fetch_one(db)
    .await?)
}

// ---------------------------------------------------------------------------
// Source pages
// ---------------------------------------------------------------------------

/// A source offered to the account and accepted: what the recipient may see
/// (never addresses or credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedSource {
    pub id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
    /// The owner as [`account_label`] names it to the viewer.
    pub owner_name: String,
}

/// An assignment of one source in one of the account's profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct SourceProfile {
    pub profile_index: i16,
    /// A profile-level credential is stored (it is never decrypted here).
    pub has_credential: bool,
}

/// Sources the account owns, by name.
pub async fn owned_sources(db: &PgPool, actor: &Actor, user: UserId) -> Result<Vec<Source>, Error> {
    ensure_account(actor, user)?;
    Ok(sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM tivio.sources WHERE owner_user_id = $1 ORDER BY name, id"
    ))
    .bind(user)
    .fetch_all(db)
    .await?)
}

/// Offers the account has accepted, by name.
pub async fn accepted_sources(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
) -> Result<Vec<AcceptedSource>, Error> {
    ensure_account(actor, user)?;
    type Row = (
        uuid::Uuid,
        String,
        SourceType,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT s.id, s.name, s.type AS kind, {ACCOUNT_NAME_PARTS}
               FROM tivio.source_offers o
               JOIN tivio.sources s ON s.id = o.source_id
               LEFT JOIN tivio.accounts_meta m ON m.user_id = s.owner_user_id
               LEFT JOIN auth.users u ON u.id = s.owner_user_id
              WHERE o.to_user_id = $1 AND o.state = 'accepted'
              ORDER BY s.name, s.id"
    ))
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, kind, display_name, email)| AcceptedSource {
            id,
            name,
            kind,
            owner_name: account_label(display_name.as_deref(), email.as_deref(), actor),
        })
        .collect())
}

/// The account's profiles that have `source_id` assigned.
pub async fn source_profiles(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    source_id: uuid::Uuid,
) -> Result<Vec<SourceProfile>, Error> {
    ensure_account(actor, user)?;
    Ok(sqlx::query_as(
        "SELECT profile_index, credential_enc IS NOT NULL AS has_credential
           FROM tivio.profile_sources
          WHERE source_id = $1 AND user_id = $2
          ORDER BY profile_index",
    )
    .bind(source_id)
    .bind(user)
    .fetch_all(db)
    .await?)
}

// ---------------------------------------------------------------------------
// Offer pages
// ---------------------------------------------------------------------------

/// The parts of another account's name (aliases `m` = accounts_meta,
/// `u` = auth.users): trimmed display name (or NULL) and e-mail address.
/// Always turned into text with [`account_label`].
const ACCOUNT_NAME_PARTS: &str =
    "nullif(btrim(m.display_name), '') AS display_name, u.email::text AS email";

/// How another account is named to `viewer` (R35): its display name, else
/// its e-mail address, which only admins see in full; everyone else gets
/// [`mask_email`].
pub fn account_label(display_name: Option<&str>, email: Option<&str>, viewer: &Actor) -> String {
    match (display_name.map(str::trim).filter(|n| !n.is_empty()), email) {
        (Some(name), _) => name.to_owned(),
        (None, Some(email)) if viewer.is_admin => email.to_owned(),
        (None, Some(email)) => mask_email(email),
        (None, None) => String::new(),
    }
}

/// `thomas@mailbox.org` → `t***@m***.org`: first character of the local
/// part and of the domain, plus the top-level domain.
pub fn mask_email(email: &str) -> String {
    fn first(part: &str) -> String {
        part.chars().next().map(String::from).unwrap_or_default() + "***"
    }
    let email = email.trim();
    if email.is_empty() {
        return String::new();
    }
    let Some((local, domain)) = email.rsplit_once('@') else {
        return first(email);
    };
    match domain.rsplit_once('.') {
        Some((host, tld)) if !host.is_empty() && !tld.is_empty() => {
            format!("{}@{}.{tld}", first(local), first(host))
        }
        _ => format!("{}@{}", first(local), first(domain)),
    }
}

/// An account a source can be offered to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountName {
    pub user_id: UserId,
    pub name: String,
}

fn by_name<T>(items: &mut [T], name: impl Fn(&T) -> (String, UserId)) {
    items.sort_by_cached_key(|item| {
        let (name, id) = name(item);
        (name.to_lowercase(), id)
    });
}

/// Accounts the actor can offer its sources to: every account with a
/// confirmed e-mail address except its own and except deleted, banned or
/// disabled ones, by name.
pub async fn offer_targets(db: &PgPool, actor: &Actor) -> Result<Vec<AccountName>, Error> {
    let rows: Vec<(UserId, Option<String>, Option<String>)> = sqlx::query_as(&format!(
        "SELECT u.id, {ACCOUNT_NAME_PARTS}
           FROM auth.users u
           LEFT JOIN tivio.accounts_meta m ON m.user_id = u.id
          WHERE u.id <> $1
            AND u.email_confirmed_at IS NOT NULL
            AND u.deleted_at IS NULL
            AND (u.banned_until IS NULL OR u.banned_until <= now())
            AND m.disabled_at IS NULL"
    ))
    .bind(actor.user_id)
    .fetch_all(db)
    .await?;
    let mut targets: Vec<AccountName> = rows
        .into_iter()
        .map(|(user_id, display_name, email)| AccountName {
            user_id,
            name: account_label(display_name.as_deref(), email.as_deref(), actor),
        })
        .collect();
    by_name(&mut targets, |t| (t.name.clone(), t.user_id));
    Ok(targets)
}

/// An offer of a source as its owner sees it (never its access).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentOffer {
    pub to_user_id: UserId,
    pub name: String,
    pub state: OfferState,
}

/// Offers of a source the actor manages, by recipient name.
pub async fn sent_offers(
    db: &PgPool,
    actor: &Actor,
    source_id: uuid::Uuid,
) -> Result<Vec<SentOffer>, Error> {
    if get_source_for(db, actor, source_id).await?.is_none() {
        return Err(Error::NotFound);
    }
    let rows: Vec<(UserId, Option<String>, Option<String>, OfferState)> = sqlx::query_as(&format!(
        "SELECT o.to_user_id, {ACCOUNT_NAME_PARTS}, o.state
               FROM tivio.source_offers o
               LEFT JOIN auth.users u ON u.id = o.to_user_id
               LEFT JOIN tivio.accounts_meta m ON m.user_id = o.to_user_id
              WHERE o.source_id = $1"
    ))
    .bind(source_id)
    .fetch_all(db)
    .await?;
    let mut sent: Vec<SentOffer> = rows
        .into_iter()
        .map(|(to_user_id, display_name, email, state)| SentOffer {
            to_user_id,
            name: account_label(display_name.as_deref(), email.as_deref(), actor),
            state,
        })
        .collect();
    by_name(&mut sent, |o| (o.name.clone(), o.to_user_id));
    Ok(sent)
}

/// An offer to the account, open or accepted: what the recipient may see
/// (never addresses or credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedOffer {
    pub id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
    /// The owner as [`account_label`] names it to the viewer.
    pub owner_name: String,
    pub state: OfferState,
}

/// Open and accepted offers to the account: open ones first, then by name.
pub async fn received_offers(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
) -> Result<Vec<ReceivedOffer>, Error> {
    ensure_account(actor, user)?;
    type Row = (
        uuid::Uuid,
        String,
        SourceType,
        Option<String>,
        Option<String>,
        OfferState,
    );
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT s.id, s.name, s.type AS kind, {ACCOUNT_NAME_PARTS}, o.state
           FROM tivio.source_offers o
           JOIN tivio.sources s ON s.id = o.source_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = s.owner_user_id
           LEFT JOIN auth.users u ON u.id = s.owner_user_id
          WHERE o.to_user_id = $1 AND o.state IN ('offered', 'accepted')
          ORDER BY o.state = 'accepted', s.name, s.id"
    ))
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, kind, display_name, email, state)| ReceivedOffer {
                id,
                name,
                kind,
                owner_name: account_label(display_name.as_deref(), email.as_deref(), actor),
                state,
            },
        )
        .collect())
}

#[cfg(test)]
mod account_name_tests {
    use super::*;

    #[test]
    fn emails_are_masked_for_non_admins() {
        assert_eq!(mask_email("thomas@mailbox.org"), "t***@m***.org");
        assert_eq!(mask_email("a.b@sub.example.co.uk"), "a***@s***.uk");
        assert_eq!(mask_email("x@localhost"), "x***@l***");
        assert_eq!(mask_email("kein-at"), "k***");
        assert_eq!(mask_email(""), "");
        let user = Actor {
            user_id: uuid::Uuid::nil(),
            is_admin: false,
        };
        let admin = Actor {
            is_admin: true,
            ..user
        };
        let email = Some("thomas@mailbox.org");
        assert_eq!(account_label(Some(" Thomas "), email, &user), "Thomas");
        assert_eq!(account_label(Some("  "), email, &user), "t***@m***.org");
        assert_eq!(account_label(None, email, &admin), "thomas@mailbox.org");
        assert_eq!(account_label(None, None, &user), "");
    }
}
