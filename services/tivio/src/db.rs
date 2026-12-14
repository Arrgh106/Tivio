//! Database pool and shared types.

mod admin;
pub mod requests;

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
    /// The film list of the public broadcasters: one source per installation,
    /// Root's, whose accesses (content `{}`) Root grants to accounts like
    /// any other.
    Mediathek,
}

/// A media source. The encrypted credential (`secret_enc`) is deliberately not part of it.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Source {
    pub id: uuid::Uuid,
    /// The owning account; `None` for a source of the Root account.
    pub owner_user_id: Option<UserId>,
    pub kind: SourceType,
    pub name: String,
    pub internal_url: Option<String>,
    /// Address in the home network for devices of home network accounts;
    /// only sources of Root have one (migration 20). Without an internal
    /// address the server's own requests go here too (see
    /// [`Source::query_base`]).
    pub home_url: Option<String>,
    pub public_url: String,
    pub config: serde_json::Value,
    pub status: SourceStatus,
}

impl Source {
    /// Where the Tivio server sends its own requests: the internal address
    /// if set, else the home network address, else the public one. Only
    /// sources of Root have internal or home addresses (form and database);
    /// a home address on any other source is ignored here as a second guard.
    /// Callers still check the result against the owner's
    /// [`crate::net::NetPolicy`].
    pub fn query_base(&self) -> &str {
        fn set(u: &Option<String>) -> Option<&str> {
            u.as_deref().filter(|u| !u.trim().is_empty())
        }
        set(&self.internal_url)
            .or_else(|| set(&self.home_url).filter(|_| self.owner_user_id.is_none()))
            .unwrap_or(&self.public_url)
    }
}

/// Where a source stands (spec, clarification 1). Sources of the Root
/// account are always `Accepted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, sqlx::Type)]
#[sqlx(type_name = "tivio.source_status", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum SourceStatus {
    /// Only the owner uses it.
    Private,
    /// Waits for Root's decision.
    Submitted,
    /// Root may grant its accesses to any account.
    Accepted,
    Rejected,
}

/// Who a request acts for: the Root account (the one administration
/// account, no GoTrue identity, no profiles) or a signed-in user account.
/// User accounts have no administration rights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Root,
    User(UserId),
}

impl Actor {
    /// The Root account: allowed everything an administrator may do.
    pub fn is_root(&self) -> bool {
        matches!(self, Actor::Root)
    }

    /// The account id of a user actor; `None` for Root.
    pub fn user_id(&self) -> Option<UserId> {
        match self {
            Actor::Root => None,
            Actor::User(user) => Some(*user),
        }
    }

    /// Whether the actor owns something owned by `owner` (`None` = Root).
    pub fn owns(&self, owner: Option<UserId>) -> bool {
        match self {
            Actor::Root => owner.is_none(),
            Actor::User(user) => owner == Some(*user),
        }
    }

    /// `actor_kind` of its audit entries.
    pub fn kind(&self) -> &'static str {
        match self {
            Actor::Root => "root",
            Actor::User(_) => "user",
        }
    }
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

/// Loads the actor for a signed-in user account (always [`Actor::User`]);
/// `None` if the account is gone, deleted, banned or disabled.
pub async fn load_actor(db: &PgPool, user_id: UserId) -> sqlx::Result<Option<Actor>> {
    Ok(load_account(db, user_id).await?.map(|(actor, _)| actor))
}

/// [`load_actor`] plus the account's e-mail address (empty if it has none).
pub async fn load_account(db: &PgPool, user_id: UserId) -> sqlx::Result<Option<(Actor, String)>> {
    let row: Option<(bool, Option<String>)> = sqlx::query_as(
        "SELECT coalesce(u.banned_until > now(), false) OR u.deleted_at IS NOT NULL
                OR EXISTS (SELECT 1 FROM tivio.accounts_meta m
                            WHERE m.user_id = u.id AND m.disabled_at IS NOT NULL),
                u.email::text
           FROM auth.users u WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    Ok(match row {
        Some((false, email)) => Some((Actor::User(user_id), email.unwrap_or_default())),
        _ => None,
    })
}

pub async fn ping(db: &PgPool) -> sqlx::Result<()> {
    sqlx::query("SELECT 1").execute(db).await.map(|_| ())
}

// ---------------------------------------------------------------------------
// Sources, accesses, grants, assignments
//
// Quelle → Zugänge → Vergabe → Profile: a source has a pool of accesses; an
// access is granted to at most one account (`source_accesses.granted_to`); a
// profile assignment points to one access granted to the profile's account
// (enforced by foreign keys, see migration 14). Every function takes the
// acting account and checks its rights itself (R16); writes that change
// assignments sync the managed add-on rows in the same transaction (R18).
// ---------------------------------------------------------------------------

/// Errors of the source, access, grant and assignment functions.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("keine Berechtigung")]
    Forbidden,
    #[error("nicht gefunden")]
    NotFound,
    #[error("ungültige Angabe: {0}")]
    Invalid(&'static str),
    /// The access is already granted to another account.
    #[error("Zugang ist schon vergeben")]
    AlreadyGranted,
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

fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// Source-wide secret (`sources.secret_enc`), plaintext JSON:
/// Jellyfin `{"admin_key":"…"}`, Xtream `{"username":"…","password":"…"}`,
/// Plex and M3U none (`null` or empty). It never reaches a profile.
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
            SourceType::Plex | SourceType::M3u | SourceType::Mediathek => {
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

/// The content of an access (`source_accesses.credential_enc`), plaintext
/// JSON: Jellyfin `{"user_id":"…","token":"…"}` (the password is never
/// stored), Plex `{"token":"…"}`, Xtream `{"username":"…","password":"…"}`.
#[derive(Clone, PartialEq, Eq)]
pub enum AccessCredential {
    Jellyfin {
        user_id: String,
        token: String,
    },
    Plex {
        token: String,
    },
    Xtream {
        username: String,
        password: String,
    },
    /// The one access of the Mediathek source: content is `{}`.
    Mediathek,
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
            AccessCredential::Mediathek => b"{}".to_vec(),
        }
    }

    /// The source type this credential is for.
    pub fn kind(&self) -> SourceType {
        match self {
            AccessCredential::Jellyfin { .. } => SourceType::Jellyfin,
            AccessCredential::Plex { .. } => SourceType::Plex,
            AccessCredential::Xtream { .. } => SourceType::Xtream,
            AccessCredential::Mediathek => SourceType::Mediathek,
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
            SourceType::Mediathek => {
                let _: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_slice(plain).map_err(invalid)?;
                AccessCredential::Mediathek
            }
        })
    }
}

impl std::fmt::Debug for AccessCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AccessCredential::Jellyfin { .. } => "AccessCredential::Jellyfin(<redacted>)",
            AccessCredential::Plex { .. } => "AccessCredential::Plex(<redacted>)",
            AccessCredential::Xtream { .. } => "AccessCredential::Xtream(<redacted>)",
            AccessCredential::Mediathek => "AccessCredential::Mediathek",
        })
    }
}

/// The decrypted access of an assignment: plaintext JSON in the
/// [`AccessCredential`] format of the source's type.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential(pub Vec<u8>);

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credential(<redacted>)")
    }
}

/// A source assigned to a profile, with the access the profile uses.
#[derive(Debug, Clone)]
pub struct Assignment {
    pub source: Source,
    pub access_id: uuid::Uuid,
    pub credential: Credential,
    /// The source belongs to the Root account: only then may it reach
    /// private addresses (see [`crate::net::NetPolicy::for_owner`]).
    pub root_source: bool,
}

/// A new source; `secret` is the plaintext JSON of a [`SourceSecret`].
pub struct NewSource {
    pub kind: SourceType,
    pub name: String,
    pub internal_url: Option<String>,
    /// Only for sources of Root (the database refuses it otherwise).
    pub home_url: Option<String>,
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
            .field("home_url", &self.home_url)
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
    /// Only for sources of Root (the database refuses it otherwise).
    pub home_url: Option<String>,
    pub public_url: String,
    pub config: serde_json::Value,
    pub secret: SecretChange,
}

const SOURCE_COLUMNS: &str =
    "id, owner_user_id, type AS kind, name, internal_url, home_url, public_url, config, status";

/// Longest label of an access.
pub const ACCESS_LABEL_MAX_CHARS: usize = 60;

fn source_aad(id: uuid::Uuid) -> String {
    format!("source:{id}")
}

fn access_aad(id: uuid::Uuid) -> String {
    format!("access:{id}")
}

/// Encrypts a source secret after checking its format; `None` for no secret.
/// Xtream sources keep none: their logins live only in the accesses
/// (migration 15).
fn seal_source_secret(
    key: &[u8; 32],
    id: uuid::Uuid,
    kind: SourceType,
    plain: &[u8],
) -> Result<Option<Vec<u8>>, Error> {
    match SourceSecret::parse(kind, plain)? {
        Some(SourceSecret::Xtream { .. }) => Err(Error::Invalid(
            "Xtream-Logins gehören in die Zugänge, nicht an die Quelle",
        )),
        Some(_) => Ok(Some(crate::crypto::seal(key, &source_aad(id), plain))),
        None => Ok(None),
    }
}

fn profile_refs(rows: Vec<(UserId, i16)>) -> Vec<ProfileRef> {
    rows.into_iter()
        .map(|(user_id, profile_index)| ProfileRef {
            user_id,
            profile_index,
        })
        .collect()
}

/// Profiles of every account that have `source_id` assigned.
async fn assigned_profiles(
    conn: &mut sqlx::PgConnection,
    source_id: uuid::Uuid,
) -> sqlx::Result<Vec<ProfileRef>> {
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "SELECT user_id, profile_index FROM tivio.profile_sources
          WHERE source_id = $1 ORDER BY user_id, profile_index",
    )
    .bind(source_id)
    .fetch_all(conn)
    .await?;
    Ok(profile_refs(rows))
}

/// Loads a source, locked with `lock` (e.g. `FOR SHARE`) until the caller's
/// transaction ends.
async fn load_source(
    conn: &mut sqlx::PgConnection,
    id: uuid::Uuid,
    lock: &str,
) -> sqlx::Result<Option<Source>> {
    sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM tivio.sources WHERE id = $1 {lock}"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Loads and locks a source the actor may manage; `NotFound` otherwise, so
/// that other accounts cannot probe which sources exist.
async fn managed_source(
    conn: &mut sqlx::PgConnection,
    actor: &Actor,
    id: uuid::Uuid,
    lock: &str,
) -> Result<Source, Error> {
    load_source(conn, id, lock)
        .await?
        .filter(|source| crate::authz::can_manage_source(actor, source))
        .ok_or(Error::NotFound)
}

/// [`create_source_in`] on its own.
pub async fn create_source(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    owner: Option<UserId>,
    new: NewSource,
) -> Result<Source, Error> {
    let mut conn = db.acquire().await?;
    create_source_in(&mut conn, key, actor, owner, new).await
}

/// Creates a source for `owner` (`None`: the Root account), inside the
/// caller's transaction, so the web layer can write its audit entry with it.
/// An account creates sources for itself only; they start private. Root
/// creates its own sources and sources for any account; those start
/// accepted (R8: Root then sets up and grants their accesses without a
/// submission round).
pub async fn create_source_in(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    actor: &Actor,
    owner: Option<UserId>,
    new: NewSource,
) -> Result<Source, Error> {
    if !actor.is_root() && !actor.owns(owner) {
        return Err(Error::Forbidden);
    }
    if new.kind == SourceType::Mediathek {
        return Err(Error::Invalid(
            "die Mediathek-Quelle wird nur mit create_mediathek_source angelegt",
        ));
    }
    let id = uuid::Uuid::new_v4();
    let secret_enc = match &new.secret {
        Some(plain) => seal_source_secret(key, id, new.kind, plain)?,
        None => None,
    };
    let status = if actor.is_root() {
        SourceStatus::Accepted
    } else {
        SourceStatus::Private
    };
    let source = sqlx::query_as::<_, Source>(&format!(
        "INSERT INTO tivio.sources
             (id, owner_user_id, type, name, internal_url, home_url, public_url, config,
              secret_enc, status)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         RETURNING {SOURCE_COLUMNS}"
    ))
    .bind(id)
    .bind(owner)
    .bind(new.kind)
    .bind(&new.name)
    .bind(&new.internal_url)
    .bind(&new.home_url)
    .bind(&new.public_url)
    .bind(&new.config)
    .bind(secret_enc)
    .bind(status)
    .fetch_one(conn)
    .await?;
    Ok(source)
}

/// Name of the Mediathek source and of its one access.
pub const MEDIATHEK_NAME: &str = "Mediathek";
/// `public_url` of the Mediathek source: the column is `NOT NULL`, the
/// address is never used for streams (the database pins it).
pub const MEDIATHEK_PUBLIC_URL: &str = "https://liste.mediathekview.de/";

/// Whether a source of type `mediathek` exists; serves the refresh loop of
/// the film list, which only fetches it while there is one.
pub async fn mediathek_source_exists(db: &PgPool) -> Result<bool, Error> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tivio.sources WHERE type = 'mediathek')")
            .fetch_one(db)
            .await?,
    )
}

async fn insert_mediathek_access(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    source_id: uuid::Uuid,
    label: &str,
) -> Result<uuid::Uuid, Error> {
    let id = uuid::Uuid::new_v4();
    let sealed = crate::crypto::seal(key, &access_aad(id), &AccessCredential::Mediathek.to_json());
    let inserted = sqlx::query(
        "INSERT INTO tivio.source_accesses (id, source_id, label, credential_enc)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(source_id)
    .bind(label)
    .bind(sealed)
    .execute(conn)
    .await;
    match inserted {
        Ok(_) => Ok(id),
        Err(e) if is_unique_violation(&e) => {
            Err(Error::Invalid("diese Bezeichnung hat die Quelle schon"))
        }
        Err(e) => Err(e.into()),
    }
}

/// Adds a further access (content `{}`) to the Mediathek source; Root only.
/// Like any new access it starts ungranted; Root grants it to accounts. The
/// label is unique per source. Returns its id.
pub async fn create_mediathek_access(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    label: &str,
) -> Result<uuid::Uuid, Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    let label = check_label(label)?;
    let mut tx = db.begin().await?;
    let source_id: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM tivio.sources WHERE type = 'mediathek' FOR SHARE")
            .fetch_optional(&mut *tx)
            .await?;
    let source_id = source_id.ok_or(Error::NotFound)?;
    let id = insert_mediathek_access(&mut tx, key, source_id, label).await?;
    audit(
        &mut *tx,
        actor,
        "access.create",
        &access_audit_target(id),
        serde_json::json!({ "source": source_id, "label": label }),
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Creates the Mediathek source (Root only, one per installation) with its
/// first access "Mediathek" (content `{}`), in one transaction. The source is
/// Root's own and accepted; the access is an ordinary one (ungranted, Root
/// grants it to accounts like any other). A second source is `Invalid`.
pub async fn create_mediathek_source(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
) -> Result<Source, Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    let mut tx = db.begin().await?;
    let id = uuid::Uuid::new_v4();
    let inserted = sqlx::query_as::<_, Source>(&format!(
        "INSERT INTO tivio.sources (id, owner_user_id, type, name, public_url, config, status)
         VALUES ($1, NULL, 'mediathek', $2, $3, '{{}}'::jsonb, 'accepted')
         RETURNING {SOURCE_COLUMNS}"
    ))
    .bind(id)
    .bind(MEDIATHEK_NAME)
    .bind(MEDIATHEK_PUBLIC_URL)
    .fetch_one(&mut *tx)
    .await;
    let source = match inserted {
        Ok(source) => source,
        Err(e) if is_unique_violation(&e) => {
            return Err(Error::Invalid("Es gibt bereits eine Mediathek-Quelle"));
        }
        Err(e) => return Err(e.into()),
    };
    insert_mediathek_access(&mut tx, key, source.id, MEDIATHEK_NAME).await?;
    audit(
        &mut *tx,
        actor,
        "source.create",
        &format!("source:{}", source.id),
        serde_json::json!({
            "name": source.name,
            "type": "mediathek",
            "status": "accepted",
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(source)
}

/// [`update_source_in`] in its own transaction.
pub async fn update_source(
    db: &PgPool,
    instance: Instance<'_>,
    actor: &Actor,
    id: uuid::Uuid,
    change: UpdateSource,
) -> Result<(Source, Vec<ProfileRef>), Error> {
    let mut tx = db.begin().await?;
    let result = update_source_in(&mut tx, instance, actor, id, change).await?;
    tx.commit().await?;
    Ok(result)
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

/// Updates a source the actor manages (its owner or Root), inside the
/// caller's transaction; returns it and every profile (of any account) that
/// still has it assigned.
///
/// No bait-and-switch (R2): when an account changes the addresses, the
/// config or the source-wide secret of its accepted source, it goes back to
/// submitted, and grants to other accounts go with their assignments
/// (audited, add-on rows synced). Renaming keeps the status; Root's edits
/// never change it.
pub async fn update_source_in(
    conn: &mut sqlx::PgConnection,
    instance: Instance<'_>,
    actor: &Actor,
    id: uuid::Uuid,
    change: UpdateSource,
) -> Result<(Source, Vec<ProfileRef>), Error> {
    let Instance { key, public_url } = instance;
    let before = managed_source(&mut *conn, actor, id, "FOR UPDATE").await?;
    let kind = before.kind;
    let reviewed_parts_changed = before.public_url != change.public_url
        || before.internal_url != change.internal_url
        || before.home_url != change.home_url
        || before.config != change.config
        || !matches!(change.secret, SecretChange::Keep);
    let resubmit =
        !actor.is_root() && before.status == SourceStatus::Accepted && reviewed_parts_changed;
    let (replace_secret, secret_enc) = match &change.secret {
        SecretChange::Keep => (false, None),
        SecretChange::Clear => (true, None),
        SecretChange::Set(plain) => (true, seal_source_secret(key, id, kind, plain)?),
    };
    let source = sqlx::query_as::<_, Source>(&format!(
        "UPDATE tivio.sources
            SET name = $2, internal_url = $3, public_url = $4, config = $5,
                secret_enc = CASE WHEN $6 THEN $7 ELSE secret_enc END,
                home_url = $8,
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
    .bind(&change.home_url)
    .fetch_one(&mut *conn)
    .await?;
    let source = if resubmit {
        let source = sqlx::query_as::<_, Source>(&format!(
            "UPDATE tivio.sources SET status = 'submitted' WHERE id = $1
              RETURNING {SOURCE_COLUMNS}"
        ))
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
        audit(
            &mut *conn,
            actor,
            "source.resubmitted",
            &format!("source:{id}"),
            serde_json::json!({ "reason": "source_changed" }),
        )
        .await?;
        drop_foreign_grants(&mut *conn, public_url, actor, &source, "source_changed").await?;
        source
    } else {
        source
    };
    let affected = assigned_profiles(conn, id).await?;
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

/// Deletes a source the actor manages (Root at accounts' sources only while
/// private or rejected), with its accesses, grants (each
/// audited) and assignments, inside the caller's transaction; returns the
/// profiles (of any account) that had it assigned.
pub async fn delete_source_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    // Lock first: a concurrent assign (holding the source FOR SHARE) either
    // finishes before (and is returned here) or fails on the missing source.
    let source = managed_source(&mut *conn, actor, id, "FOR UPDATE").await?;
    // R11: Root deletes its own sources at any status, accounts' sources
    // only while they are private or rejected (never submitted/accepted).
    if !actor.owns(source.owner_user_id)
        && matches!(
            source.status,
            SourceStatus::Submitted | SourceStatus::Accepted
        )
    {
        return Err(Error::Forbidden);
    }
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "DELETE FROM tivio.profile_sources WHERE source_id = $1
          RETURNING user_id, profile_index",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let granted: Vec<(uuid::Uuid, UserId)> = sqlx::query_as(
        "SELECT id, granted_to FROM tivio.source_accesses
          WHERE source_id = $1 AND granted_to IS NOT NULL ORDER BY id",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    for (access, holder) in granted {
        audit_dropped_grant(&mut *conn, actor, id, access, holder, "source_deleted").await?;
    }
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

/// The source, but only for actors that may manage it (Root and the owner).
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
    let row: Option<(Option<UserId>, Option<Vec<u8>>)> =
        sqlx::query_as("SELECT owner_user_id, secret_enc FROM tivio.sources WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await?;
    let sealed = match row {
        Some((owner, sealed)) if actor.is_root() || actor.owns(owner) => sealed,
        _ => return Err(Error::NotFound),
    };
    Ok(match sealed {
        Some(sealed) => Some(crate::crypto::open(key, &source_aad(id), &sealed)?),
        None => None,
    })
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

// --- Status ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transition {
    Submit,
    Withdraw,
    Accept,
    Reject,
}

/// Changes the status of a source (spec, clarification 1):
/// - private | rejected → submitted (owner),
/// - submitted → accepted | rejected (Root),
/// - submitted | accepted → private (owner),
/// - accepted → rejected (Root).
///
/// Sources of the Root account stay accepted. Going private or rejected
/// removes every grant to another account with its assignments (the owner's
/// own grants stay) and syncs the affected add-on rows; returns those profiles.
async fn change_status_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
    transition: Transition,
) -> Result<Vec<ProfileRef>, Error> {
    use SourceStatus::{Accepted, Private, Rejected, Submitted};
    // FOR UPDATE: grants and assignments hold the source FOR SHARE, so they
    // finish before (and are removed below) or see the new status.
    let source = managed_source(&mut *conn, actor, id, "FOR UPDATE").await?;
    let allowed = match transition {
        Transition::Submit | Transition::Withdraw => actor.owns(source.owner_user_id),
        Transition::Accept | Transition::Reject => actor.is_root(),
    };
    if !allowed {
        return Err(Error::Forbidden);
    }
    if source.owner_user_id.is_none() {
        return Err(Error::Invalid("Quellen von Root sind immer angenommen"));
    }
    let next = match (transition, source.status) {
        (Transition::Submit, Private | Rejected) => Submitted,
        (Transition::Withdraw, Submitted | Accepted) => Private,
        (Transition::Accept, Submitted) => Accepted,
        (Transition::Reject, Submitted | Accepted) => Rejected,
        _ => return Err(Error::Invalid("dieser Statuswechsel ist nicht möglich")),
    };
    sqlx::query("UPDATE tivio.sources SET status = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(next)
        .execute(&mut *conn)
        .await?;
    if !matches!(next, Private | Rejected) {
        return Ok(Vec::new());
    }
    let reason = match transition {
        Transition::Withdraw => "source_withdrawn",
        _ => "source_rejected",
    };
    drop_foreign_grants(conn, public_url, actor, &source, reason).await
}

/// Audit target of an access: `access:{id}`.
pub fn access_audit_target(id: uuid::Uuid) -> String {
    format!("access:{id}")
}

/// Records that the grant of `access` to `holder` went away (`reason`), in
/// the caller's transaction: every dropped grant leaves an audit entry, also
/// one no profile used.
async fn audit_dropped_grant(
    conn: &mut sqlx::PgConnection,
    actor: &Actor,
    source_id: uuid::Uuid,
    access: uuid::Uuid,
    holder: UserId,
    reason: &str,
) -> Result<(), Error> {
    audit(
        &mut *conn,
        actor,
        "access.grant_dropped",
        &access_audit_target(access),
        serde_json::json!({
            "source": source_id,
            "access": access,
            "former_holder": holder,
            "reason": reason,
        }),
    )
    .await
}

/// Removes every grant of `source` to an account other than its owner, with
/// the assignments using them, inside the caller's transaction: audits each
/// dropped grant and syncs the affected add-on rows; returns those profiles.
/// The owner's own grants and assignments stay.
async fn drop_foreign_grants(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    source: &Source,
    reason: &str,
) -> Result<Vec<ProfileRef>, Error> {
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "DELETE FROM tivio.profile_sources
          WHERE source_id = $1 AND user_id IS DISTINCT FROM $2
          RETURNING user_id, profile_index",
    )
    .bind(source.id)
    .bind(source.owner_user_id)
    .fetch_all(&mut *conn)
    .await?;
    let dropped: Vec<(uuid::Uuid, UserId)> = sqlx::query_as(
        "WITH old AS (
             SELECT id, granted_to FROM tivio.source_accesses
              WHERE source_id = $1 AND granted_to IS NOT NULL
                AND granted_to IS DISTINCT FROM $2
              FOR UPDATE
         )
         UPDATE tivio.source_accesses a
            SET granted_to = NULL, granted_at = NULL, updated_at = now()
           FROM old WHERE a.id = old.id
         RETURNING a.id, old.granted_to",
    )
    .bind(source.id)
    .bind(source.owner_user_id)
    .fetch_all(&mut *conn)
    .await?;
    for (access, holder) in dropped {
        audit_dropped_grant(&mut *conn, actor, source.id, access, holder, reason).await?;
    }
    let mut affected = profile_refs(rows);
    affected.sort_by_key(|p| (p.user_id, p.profile_index));
    sync_addon_rows(conn, public_url, &affected).await?;
    Ok(affected)
}

async fn change_status(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
    transition: Transition,
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = change_status_in(&mut tx, public_url, actor, id, transition).await?;
    tx.commit().await?;
    Ok(affected)
}

/// The owner submits a private or rejected source to Root.
pub async fn submit_source(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status(db, public_url, actor, id, Transition::Submit).await
}

/// [`submit_source`] inside the caller's transaction.
pub async fn submit_source_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status_in(conn, public_url, actor, id, Transition::Submit).await
}

/// The owner takes a submitted or accepted source back (private again);
/// grants to other accounts and their assignments go.
pub async fn withdraw_source(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status(db, public_url, actor, id, Transition::Withdraw).await
}

/// [`withdraw_source`] inside the caller's transaction.
pub async fn withdraw_source_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status_in(conn, public_url, actor, id, Transition::Withdraw).await
}

/// Root accepts a submitted source; its accesses may then be granted to any
/// account.
pub async fn accept_source(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status(db, public_url, actor, id, Transition::Accept).await
}

/// [`accept_source`] inside the caller's transaction.
pub async fn accept_source_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status_in(conn, public_url, actor, id, Transition::Accept).await
}

/// Root rejects a submitted or accepted source; grants to other accounts
/// and their assignments go.
pub async fn reject_source(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status(db, public_url, actor, id, Transition::Reject).await
}

/// [`reject_source`] inside the caller's transaction.
pub async fn reject_source_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    change_status_in(conn, public_url, actor, id, Transition::Reject).await
}

// --- Accesses --------------------------------------------------------------

/// Who holds an access, as the viewer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessState {
    /// Granted to nobody.
    Free,
    /// Granted to the viewer, who owns the source (own use).
    Mine,
    /// Granted to the viewer, who does not own the source.
    GrantedToYou,
    /// Granted to another account (only Root learns which).
    Distributed,
}

/// An access as the source's owner or Root sees it: never its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessView {
    pub id: uuid::Uuid,
    pub label: String,
    pub state: AccessState,
    /// The account holding it; only filled in for Root.
    pub granted_to: Option<UserId>,
}

/// An access granted to an account (for choosing it in a profile).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GrantedAccess {
    pub id: uuid::Uuid,
    pub label: String,
}

#[derive(Debug, Clone, Copy, sqlx::FromRow)]
struct AccessRow {
    id: uuid::Uuid,
    granted_to: Option<UserId>,
}

/// Loads an access with its source: the source `FOR SHARE` (status and
/// existence stay fixed), then the access with `lock`. No rights check.
async fn load_access(
    conn: &mut sqlx::PgConnection,
    access_id: uuid::Uuid,
    lock: &str,
) -> Result<(Source, AccessRow), Error> {
    let source_id: uuid::Uuid =
        sqlx::query_scalar("SELECT source_id FROM tivio.source_accesses WHERE id = $1")
            .bind(access_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(Error::NotFound)?;
    let source = load_source(&mut *conn, source_id, "FOR SHARE")
        .await?
        .ok_or(Error::NotFound)?;
    let access = sqlx::query_as::<_, AccessRow>(&format!(
        "SELECT id, granted_to FROM tivio.source_accesses WHERE id = $1 {lock}"
    ))
    .bind(access_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    Ok((source, access))
}

/// Setting up accesses (create, overwrite): the owner always, Root at
/// accepted sources (its own are always accepted).
fn may_edit_accesses(actor: &Actor, source: &Source) -> Result<(), Error> {
    if actor.owns(source.owner_user_id)
        || (actor.is_root() && source.status == SourceStatus::Accepted)
    {
        Ok(())
    } else if actor.is_root() {
        Err(Error::Forbidden)
    } else {
        Err(Error::NotFound)
    }
}

fn check_credential(source: &Source, credential: &AccessCredential) -> Result<(), Error> {
    if credential.kind() == source.kind {
        Ok(())
    } else {
        Err(Error::Invalid("Zugang passt nicht zum Quellentyp"))
    }
}

/// A trimmed, non-empty label without control characters.
fn check_label(label: &str) -> Result<&str, Error> {
    let label = label.trim();
    if label.is_empty()
        || label.chars().count() > ACCESS_LABEL_MAX_CHARS
        || label.chars().any(char::is_control)
    {
        return Err(Error::Invalid("ungültige Bezeichnung des Zugangs"));
    }
    Ok(label)
}

/// [`create_access_in`] on its own.
pub async fn create_access(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    source_id: uuid::Uuid,
    label: &str,
    credential: &AccessCredential,
) -> Result<uuid::Uuid, Error> {
    let mut tx = db.begin().await?;
    let id = create_access_in(&mut tx, key, actor, source_id, label, credential).await?;
    tx.commit().await?;
    Ok(id)
}

/// Adds an access (granted to nobody) to a source's pool, inside the
/// caller's transaction; returns its id. The label is unique per source.
pub async fn create_access_in(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    actor: &Actor,
    source_id: uuid::Uuid,
    label: &str,
    credential: &AccessCredential,
) -> Result<uuid::Uuid, Error> {
    let source = managed_source(&mut *conn, actor, source_id, "FOR SHARE").await?;
    may_edit_accesses(actor, &source)?;
    let label = check_label(label)?;
    check_credential(&source, credential)?;
    if source.kind == SourceType::Mediathek {
        return Err(Error::Invalid(
            "Zugänge der Mediathek werden mit create_mediathek_access angelegt",
        ));
    }
    let id = uuid::Uuid::new_v4();
    let sealed = crate::crypto::seal(key, &access_aad(id), &credential.to_json());
    let inserted = sqlx::query(
        "INSERT INTO tivio.source_accesses (id, source_id, label, credential_enc)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(source_id)
    .bind(label)
    .bind(sealed)
    .execute(&mut *conn)
    .await;
    match inserted {
        Ok(_) => Ok(id),
        Err(e) if is_unique_violation(&e) => {
            Err(Error::Invalid("diese Bezeichnung hat die Quelle schon"))
        }
        Err(e) => Err(e.into()),
    }
}

/// [`update_access_credential_in`] in its own transaction.
pub async fn update_access_credential(
    db: &PgPool,
    key: &[u8; 32],
    actor: &Actor,
    access_id: uuid::Uuid,
    credential: &AccessCredential,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    update_access_credential_in(&mut tx, key, actor, access_id, credential).await?;
    tx.commit().await?;
    Ok(())
}

/// Overwrites the content of an access (it is never shown), inside the
/// caller's transaction. Assignments keep using it.
pub async fn update_access_credential_in(
    conn: &mut sqlx::PgConnection,
    key: &[u8; 32],
    actor: &Actor,
    access_id: uuid::Uuid,
    credential: &AccessCredential,
) -> Result<(), Error> {
    let (source, access) = load_access(&mut *conn, access_id, "FOR UPDATE").await?;
    if !crate::authz::can_manage_source(actor, &source) {
        return Err(Error::NotFound);
    }
    may_edit_accesses(actor, &source)?;
    check_credential(&source, credential)?;
    let sealed = crate::crypto::seal(key, &access_aad(access.id), &credential.to_json());
    sqlx::query(
        "UPDATE tivio.source_accesses
            SET credential_enc = $2, legacy_aad = NULL, updated_at = now()
          WHERE id = $1",
    )
    .bind(access.id)
    .bind(sealed)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// [`delete_access_in`] in its own transaction.
pub async fn delete_access(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    access_id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = delete_access_in(&mut tx, public_url, actor, access_id).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Deletes an access with its grant and assignments, inside the caller's
/// transaction, and syncs the affected add-on rows; returns those profiles.
/// Only the source's owner may (not Root acting for an account).
pub async fn delete_access_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    access_id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    let (source, access) = load_access(&mut *conn, access_id, "FOR UPDATE").await?;
    if !crate::authz::can_manage_source(actor, &source) {
        return Err(Error::NotFound);
    }
    if !actor.owns(source.owner_user_id) {
        return Err(Error::Forbidden);
    }
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "DELETE FROM tivio.profile_sources WHERE access_id = $1
          RETURNING user_id, profile_index",
    )
    .bind(access.id)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM tivio.source_accesses WHERE id = $1")
        .bind(access.id)
        .execute(&mut *conn)
        .await?;
    if let Some(holder) = access.granted_to {
        audit_dropped_grant(
            &mut *conn,
            actor,
            source.id,
            access.id,
            holder,
            "access_deleted",
        )
        .await?;
    }
    let mut affected = profile_refs(rows);
    affected.sort_by_key(|p| (p.user_id, p.profile_index));
    sync_addon_rows(conn, public_url, &affected).await?;
    Ok(affected)
}

/// The access pool of a source (owner and Root), by label, with each
/// access's state from the viewer's side. Accounts never learn who holds a
/// distributed access.
pub async fn list_accesses(
    db: &PgPool,
    actor: &Actor,
    source_id: uuid::Uuid,
) -> Result<Vec<AccessView>, Error> {
    let mut conn = db.acquire().await?;
    list_accesses_in(&mut conn, actor, source_id).await
}

/// [`list_accesses`] inside the caller's transaction.
pub async fn list_accesses_in(
    conn: &mut sqlx::PgConnection,
    actor: &Actor,
    source_id: uuid::Uuid,
) -> Result<Vec<AccessView>, Error> {
    let source = managed_source(&mut *conn, actor, source_id, "").await?;
    let rows: Vec<(uuid::Uuid, String, Option<UserId>)> = sqlx::query_as(
        "SELECT id, label, granted_to FROM tivio.source_accesses
          WHERE source_id = $1 ORDER BY label, id",
    )
    .bind(source_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, label, granted_to)| {
            let state = match granted_to {
                None => AccessState::Free,
                Some(user)
                    if Some(user) == actor.user_id() && Some(user) == source.owner_user_id =>
                {
                    AccessState::Mine
                }
                Some(user) if Some(user) == actor.user_id() => AccessState::GrantedToYou,
                Some(_) => AccessState::Distributed,
            };
            AccessView {
                id,
                label,
                state,
                granted_to: granted_to.filter(|_| actor.is_root()),
            }
        })
        .collect())
}

// --- Grants ----------------------------------------------------------------

/// [`grant_access_in`] in its own transaction.
pub async fn grant_access(
    db: &PgPool,
    actor: &Actor,
    access_id: uuid::Uuid,
    to_user: UserId,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    grant_access_in(&mut tx, actor, access_id, to_user).await?;
    tx.commit().await?;
    Ok(())
}

/// Grants an access to an account, inside the caller's transaction:
/// - an owning account grants to itself, in any status;
/// - Root grants to any account (the owner included), but only at accepted
///   sources (its own are always accepted).
///
/// An access held by another account is never moved (`AlreadyGranted`);
/// granting to the holder again changes nothing. A banned, disabled or
/// deleted account gets no new grant (`Invalid`). Assignments are a
/// separate step, so no add-on row changes here.
pub async fn grant_access_in(
    conn: &mut sqlx::PgConnection,
    actor: &Actor,
    access_id: uuid::Uuid,
    to_user: UserId,
) -> Result<(), Error> {
    let (source, access) = load_access(&mut *conn, access_id, "FOR UPDATE").await?;
    if !crate::authz::can_manage_source(actor, &source) {
        return Err(Error::NotFound);
    }
    let owner = source.owner_user_id;
    let allowed =
        (actor.owns(owner) && Some(to_user) == owner) || root_may_distribute(actor, &source);
    if !allowed {
        return Err(Error::Forbidden);
    }
    match access.granted_to {
        Some(holder) if holder == to_user => Ok(()),
        Some(_) => Err(Error::AlreadyGranted),
        None => {
            let blocked: Option<bool> = sqlx::query_scalar(
                "SELECT coalesce(u.banned_until > now(), false) OR u.deleted_at IS NOT NULL
                        OR EXISTS (SELECT 1 FROM tivio.accounts_meta m
                                    WHERE m.user_id = u.id AND m.disabled_at IS NOT NULL)
                   FROM auth.users u WHERE u.id = $1",
            )
            .bind(to_user)
            .fetch_optional(&mut *conn)
            .await?;
            match blocked {
                None => return Err(Error::NotFound),
                Some(true) => return Err(Error::Invalid("gesperrtes Konto bekommt keine Vergabe")),
                Some(false) => {}
            }
            sqlx::query(
                "UPDATE tivio.source_accesses
                    SET granted_to = $2, granted_at = now(), updated_at = now()
                  WHERE id = $1",
            )
            .bind(access.id)
            .bind(to_user)
            .execute(&mut *conn)
            .await?;
            Ok(())
        }
    }
}

/// [`revoke_grant_in`] in its own transaction.
pub async fn revoke_grant(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    access_id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    let mut tx = db.begin().await?;
    let affected = revoke_grant_in(&mut tx, public_url, actor, access_id).await?;
    tx.commit().await?;
    Ok(affected)
}

/// Takes a grant back, inside the caller's transaction: the access is free
/// again, its assignments go, the former holder is audited and the affected
/// add-on rows are synced; returns those profiles. An owning account only
/// for its own grant (it never learns who else holds an access), Root only
/// at accepted sources (or its own).
pub async fn revoke_grant_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    access_id: uuid::Uuid,
) -> Result<Vec<ProfileRef>, Error> {
    // FOR UPDATE waits for an assign holding the access FOR SHARE; the
    // DELETE below then sees and removes that assignment too.
    let (source, access) = load_access(&mut *conn, access_id, "FOR UPDATE").await?;
    if !crate::authz::can_manage_source(actor, &source) {
        return Err(Error::NotFound);
    }
    let Some(holder) = access.granted_to else {
        return Err(Error::NotFound);
    };
    let owner = source.owner_user_id;
    let allowed =
        (actor.owns(owner) && Some(holder) == owner) || root_may_distribute(actor, &source);
    if !allowed {
        return Err(Error::Forbidden);
    }
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "DELETE FROM tivio.profile_sources WHERE access_id = $1
          RETURNING user_id, profile_index",
    )
    .bind(access.id)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE tivio.source_accesses SET granted_to = NULL, granted_at = NULL, updated_at = now()
          WHERE id = $1",
    )
    .bind(access.id)
    .execute(&mut *conn)
    .await?;
    audit_dropped_grant(&mut *conn, actor, source.id, access.id, holder, "revoked").await?;
    let mut affected = profile_refs(rows);
    affected.sort_by_key(|p| (p.user_id, p.profile_index));
    sync_addon_rows(conn, public_url, &affected).await?;
    Ok(affected)
}

/// Root distributes (grants, revokes) only at accepted sources, or at its
/// own.
fn root_may_distribute(actor: &Actor, source: &Source) -> bool {
    actor.is_root() && (source.status == SourceStatus::Accepted || actor.owns(source.owner_user_id))
}

// --- Profile assignments ---------------------------------------------------

/// [`assign_profile_in`] in its own transaction.
pub async fn assign_profile(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    profile: ProfileRef,
    access_id: uuid::Uuid,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    assign_profile_in(&mut tx, public_url, actor, profile, access_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Connects a profile with an access of a source (replacing another access
/// of the same source), inside the caller's transaction, and syncs its
/// add-on row. Allowed for the profile's account and Root, and only with
/// an access granted to the profile's account; anything else is `NotFound`
/// (access out of the actor's sight) or `Forbidden`. Holds the source and
/// the access `FOR SHARE` until the transaction ends, so a concurrent
/// revoke, status change or delete waits and then removes this assignment.
pub async fn assign_profile_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    profile: ProfileRef,
    access_id: uuid::Uuid,
) -> Result<(), Error> {
    if !(1..=MAX_PROFILES).contains(&profile.profile_index) {
        return Err(Error::Invalid("Profilnummer muss zwischen 1 und 6 liegen"));
    }
    if !actor.is_root() && actor.user_id() != Some(profile.user_id) {
        return Err(Error::NotFound);
    }
    let (source, access) = load_access(&mut *conn, access_id, "FOR SHARE").await?;
    let visible = crate::authz::can_manage_source(actor, &source)
        || actor
            .user_id()
            .is_some_and(|me| access.granted_to == Some(me));
    if !visible {
        return Err(Error::NotFound);
    }
    if access.granted_to != Some(profile.user_id) {
        return Err(Error::Forbidden);
    }
    // Grants to other accounts only exist at accepted sources; checked again.
    if source.owner_user_id != Some(profile.user_id) && source.status != SourceStatus::Accepted {
        return Err(Error::Forbidden);
    }
    sqlx::query(
        "INSERT INTO tivio.profile_sources (source_id, user_id, profile_index, access_id)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (source_id, user_id, profile_index) DO UPDATE
            SET access_id = EXCLUDED.access_id",
    )
    .bind(source.id)
    .bind(profile.user_id)
    .bind(profile.profile_index)
    .bind(access.id)
    .execute(&mut *conn)
    .await?;
    crate::addon_rows::sync_profile_addon_in(conn, public_url, profile).await?;
    Ok(())
}

/// [`unassign_profile_in`] in its own transaction.
pub async fn unassign_profile(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    profile: ProfileRef,
    source_id: uuid::Uuid,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    unassign_profile_in(&mut tx, public_url, actor, profile, source_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Removes a source from a profile, inside the caller's transaction, and
/// syncs its add-on row: the profile's account or Root.
pub async fn unassign_profile_in(
    conn: &mut sqlx::PgConnection,
    public_url: &str,
    actor: &Actor,
    profile: ProfileRef,
    source_id: uuid::Uuid,
) -> Result<(), Error> {
    if !actor.is_root() && actor.user_id() != Some(profile.user_id) {
        return Err(Error::NotFound);
    }
    let deleted = sqlx::query(
        "DELETE FROM tivio.profile_sources
          WHERE source_id = $1 AND user_id = $2 AND profile_index = $3",
    )
    .bind(source_id)
    .bind(profile.user_id)
    .bind(profile.profile_index)
    .execute(&mut *conn)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    crate::addon_rows::sync_profile_addon_in(conn, public_url, profile).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct AssignmentRow {
    #[sqlx(flatten)]
    source: Source,
    access_id: uuid::Uuid,
    credential_enc: Vec<u8>,
    legacy_aad: Option<String>,
    root_source: bool,
}

/// Enabled sources of a profile in display order, with the decrypted access
/// each one uses: the only way to plaintext accesses (R17). Sources of other
/// accounts appear only while they are accepted.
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
                s.home_url, s.public_url, s.config, s.status,
                a.id AS access_id, a.credential_enc, a.legacy_aad,
                s.owner_user_id IS NULL AS root_source
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
           JOIN tivio.source_accesses a ON a.id = ps.access_id
          WHERE ps.user_id = $1 AND ps.profile_index = $2 AND ps.enabled
            AND a.granted_to = ps.user_id
            AND (s.owner_user_id = ps.user_id OR s.status = 'accepted')
          ORDER BY ps.sort_order, s.name, s.id",
    )
    .bind(profile.user_id)
    .bind(profile.profile_index)
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|row| open_assignment(key, row))
        .collect()
}

/// Every access some profile currently streams through, once each, under
/// the rules of [`assignments_for_profile`] (enabled, access granted to the
/// account, another account's source only while accepted), for accounts the
/// add-on serves (not deleted, banned or disabled). An access that cannot be
/// decrypted is skipped (logged with its id), not the whole list.
///
/// No actor: this serves the index warm-up ([`crate::addon::warm_indexes`]),
/// which only builds library indexes and hands nothing out.
pub async fn active_assignments(db: &PgPool, key: &[u8; 32]) -> Result<Vec<Assignment>, Error> {
    let rows: Vec<AssignmentRow> = sqlx::query_as(
        "SELECT DISTINCT ON (a.id)
                s.id, s.owner_user_id, s.type AS kind, s.name, s.internal_url,
                s.home_url, s.public_url, s.config, s.status,
                a.id AS access_id, a.credential_enc, a.legacy_aad,
                s.owner_user_id IS NULL AS root_source
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
           JOIN tivio.source_accesses a ON a.id = ps.access_id
           JOIN auth.users u ON u.id = ps.user_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = ps.user_id
          WHERE ps.enabled
            AND a.granted_to = ps.user_id
            AND (s.owner_user_id = ps.user_id OR s.status = 'accepted')
            AND u.deleted_at IS NULL
            AND (u.banned_until IS NULL OR u.banned_until <= now())
            AND m.disabled_at IS NULL
          ORDER BY a.id",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let access_id = row.access_id;
            open_assignment(key, row)
                .inspect_err(|_| {
                    tracing::warn!(%access_id, "Zugang nicht lesbar; Index nicht vorab aufgebaut");
                })
                .ok()
        })
        .collect())
}

/// Decrypts the credential of an assignment row.
fn open_assignment(key: &[u8; 32], row: AssignmentRow) -> Result<Assignment, Error> {
    let aad = row.legacy_aad.unwrap_or_else(|| access_aad(row.access_id));
    let plain = crate::crypto::open(key, &aad, &row.credential_enc)?;
    Ok(Assignment {
        source: row.source,
        access_id: row.access_id,
        credential: Credential(plain),
        root_source: row.root_source,
    })
}

/// The source `source_id` as of now, if it is one of the profile's enabled
/// assignments, through access `access_id`, under the same rules as [`assignments_for_profile`] (access
/// granted to the account, another account's source only while accepted);
/// `None` otherwise. Serves the add-on's play links, which check this at
/// play time.
pub async fn assigned_source(
    db: &PgPool,
    profile: ProfileRef,
    source_id: uuid::Uuid,
    access_id: uuid::Uuid,
) -> Result<Option<Source>, Error> {
    Ok(sqlx::query_as(
        "SELECT s.id, s.owner_user_id, s.type AS kind, s.name, s.internal_url,
                s.home_url, s.public_url, s.config, s.status
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
           JOIN tivio.source_accesses a ON a.id = ps.access_id
          WHERE ps.user_id = $1 AND ps.profile_index = $2 AND ps.source_id = $3
            AND ps.access_id = $4 AND ps.enabled
            AND a.granted_to = ps.user_id
            AND (s.owner_user_id = ps.user_id OR s.status = 'accepted')",
    )
    .bind(profile.user_id)
    .bind(profile.profile_index)
    .bind(source_id)
    .bind(access_id)
    .fetch_optional(db)
    .await?)
}

// --- What an account sees --------------------------------------------------

/// A source granted to the account by Root: what the recipient may see
/// (never addresses, owner or accesses).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GrantedSource {
    pub id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
}

/// The sources of an account: its own and those granted to it.
#[derive(Debug, Clone)]
pub struct AccountSources {
    pub own: Vec<Source>,
    /// Sources of Root or other accounts with at least one access granted to
    /// this one.
    pub granted: Vec<GrantedSource>,
}

/// Own and granted sources of `user`, by name (the account itself or Root).
pub async fn sources_for_account(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
) -> Result<AccountSources, Error> {
    let own = owned_sources(db, actor, user).await?;
    let granted = sqlx::query_as(
        "SELECT DISTINCT s.id, s.name, s.type AS kind
           FROM tivio.source_accesses a
           JOIN tivio.sources s ON s.id = a.source_id
          WHERE a.granted_to = $1 AND s.owner_user_id IS DISTINCT FROM $1
            AND s.status = 'accepted'
          ORDER BY s.name, s.id",
    )
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(AccountSources { own, granted })
}

/// Accesses of `source_id` granted to `user`, by label (the account itself
/// or Root): the choice when assigning a profile.
pub async fn account_accesses(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    source_id: uuid::Uuid,
) -> Result<Vec<GrantedAccess>, Error> {
    ensure_account(actor, user)?;
    Ok(sqlx::query_as(
        "SELECT a.id, a.label
           FROM tivio.source_accesses a
           JOIN tivio.sources s ON s.id = a.source_id
          WHERE a.granted_to = $1 AND a.source_id = $2
            AND (s.owner_user_id = $1 OR s.status = 'accepted')
          ORDER BY a.label, a.id",
    )
    .bind(user)
    .bind(source_id)
    .fetch_all(db)
    .await?)
}

/// A source waiting for Root's decision.
#[derive(Debug, Clone)]
pub struct SubmittedSource {
    pub source: Source,
    /// The owner as [`account_label`] names it to Root.
    pub owner: String,
    /// Size of the access pool.
    pub accesses: i64,
}

#[derive(sqlx::FromRow)]
struct SubmittedRow {
    #[sqlx(flatten)]
    source: Source,
    display_name: Option<String>,
    email: Option<String>,
    accesses: i64,
}

/// Submitted sources of all accounts, oldest change first (Root only).
pub async fn submitted_sources(db: &PgPool, actor: &Actor) -> Result<Vec<SubmittedSource>, Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    let rows: Vec<SubmittedRow> = sqlx::query_as(&format!(
        "SELECT x.*, {ACCOUNT_NAME_PARTS},
                (SELECT count(*) FROM tivio.source_accesses a WHERE a.source_id = x.id)
                    AS accesses
           FROM (SELECT {SOURCE_COLUMNS}, updated_at FROM tivio.sources
                  WHERE status = 'submitted') x
           LEFT JOIN tivio.accounts_meta m ON m.user_id = x.owner_user_id
           LEFT JOIN auth.users u ON u.id = x.owner_user_id
          ORDER BY x.updated_at, x.id"
    ))
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| SubmittedSource {
            owner: account_label(row.display_name.as_deref(), row.email.as_deref(), actor),
            source: row.source,
            accesses: row.accesses,
        })
        .collect())
}

/// Appends an audit entry; `details` must not contain secrets. Root acts
/// without an account id (`actor_kind` `root`).
/// Takes any executor, so a change and its entry can share a transaction.
pub async fn audit<'e>(
    db: impl sqlx::PgExecutor<'e>,
    actor: &Actor,
    action: &str,
    target: &str,
    details: serde_json::Value,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO tivio.audit_log (actor_user_id, actor_kind, action, target, details)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(actor.user_id())
    .bind(actor.kind())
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
    /// Catalog figure (`public.avatar_catalog.id`), if chosen.
    pub avatar_id: Option<String>,
    /// Own image URL; wins over `avatar_id` in the apps.
    pub avatar_url: Option<String>,
}

/// The avatar a profile edit sets, with the semantics of the apps'
/// `sync_patch_profile`: an own URL clears the catalog id and the other way
/// round; initials clear both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarChoice {
    Initials,
    /// A catalog id the caller checked against the catalog.
    Catalog(String),
    /// A URL the caller checked ([`crate::avatars::parse_custom_url`]).
    Url(String),
}

impl AvatarChoice {
    /// `(avatar_id, avatar_url)` to store.
    pub fn columns(&self) -> (Option<&str>, Option<&str>) {
        match self {
            AvatarChoice::Initials => (None, None),
            AvatarChoice::Catalog(id) => (Some(id), None),
            AvatarChoice::Url(url) => (None, Some(url)),
        }
    }

    /// For the audit log (never the URL itself).
    pub fn audit_label(&self) -> String {
        match self {
            AvatarChoice::Initials => "initials".to_owned(),
            AvatarChoice::Catalog(id) => format!("catalog:{id}"),
            AvatarChoice::Url(_) => "url".to_owned(),
        }
    }
}

/// One edit of a profile; `None` leaves the part as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileChange {
    pub name: String,
    /// Valid `#RRGGBB`.
    pub color: String,
    pub avatar: Option<AvatarChoice>,
}

impl ProfileChange {
    /// Audit details of the change.
    pub fn audit_details(&self) -> serde_json::Value {
        let mut details = serde_json::json!({ "name": self.name, "avatar_color": self.color });
        if let Some(avatar) = &self.avatar {
            details["avatar"] = avatar.audit_label().into();
        }
        details
    }
}

/// A source assigned to a profile, without any credential (for overviews).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ProfileSourceName {
    pub profile_index: i16,
    pub source_id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
    /// The account owns the source (otherwise Root granted it an access).
    pub is_own: bool,
}

/// Profile management is for the account itself and for Root; anyone else
/// gets `NotFound`, so foreign accounts cannot be probed.
fn ensure_account(actor: &Actor, user: UserId) -> Result<(), Error> {
    if actor.is_root() || actor.user_id() == Some(user) {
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
                nullif(btrim(avatar_id), '') AS avatar_id,
                nullif(btrim(avatar_url), '') AS avatar_url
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
                avatar_id: None,
                avatar_url: None,
            },
        );
    }
    Ok(profiles)
}

/// Whether the account has profile `index` (profile 1 always counts).
pub async fn profile_exists(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    index: i16,
) -> Result<bool, Error> {
    ensure_account(actor, user)?;
    ensure_index(index)?;
    if index == 1 {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.profiles WHERE user_id = $1 AND profile_index = $2)",
    )
    .bind(user)
    .bind(i32::from(index))
    .fetch_one(db)
    .await?)
}

/// Creates profile 1's row when it has none yet, as the apps do lazily (the
/// apps' RPCs for a profile need its row). Nothing else changes.
pub async fn ensure_primary_profile(db: &PgPool, actor: &Actor, user: UserId) -> Result<(), Error> {
    ensure_account(actor, user)?;
    sqlx::query(
        "INSERT INTO public.profiles (user_id, profile_index, profile_id)
         VALUES ($1, 1, 1)
         ON CONFLICT (user_id, profile_index) DO NOTHING",
    )
    .bind(user)
    .execute(db)
    .await?;
    Ok(())
}

/// Creates a profile at the lowest free index 2..=6 (profile 1 always counts
/// as taken); `None` when all six exist. The apps' insert trigger adds the
/// default add-ons. Profile 1 gets its row first when it has none: the apps
/// create it only for an account without profiles, so otherwise they would
/// list just the new one.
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
        sqlx::query(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id)
             VALUES ($1, 1, 1)
             ON CONFLICT (user_id, profile_index) DO NOTHING",
        )
        .bind(user)
        .execute(&mut *tx)
        .await?;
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

/// Edits a profile directly in the database: the super-admin's way for
/// other accounts (the owner goes through `sync_patch_profile`, R28), with
/// the same semantics as that RPC. Profile 1 is created when it has no row
/// yet; any other missing profile is `NotFound`.
///
/// Afterwards the managed add-on row is brought in line (R19), unless the
/// profile now uses profile 1's add-ons: then its row and key stay as they
/// are, so switching back needs no new key; a sync here would copy profile
/// 1's add-ons and turn the switch off again.
pub async fn update_profile(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    user: UserId,
    index: i16,
    change: &ProfileChange,
) -> Result<(), Error> {
    ensure_account(actor, user)?;
    ensure_index(index)?;
    let mut tx = db.begin().await?;
    if index == 1 {
        sqlx::query(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id)
             VALUES ($1, 1, 1)
             ON CONFLICT (user_id, profile_index) DO NOTHING",
        )
        .bind(user)
        .execute(&mut *tx)
        .await?;
    }
    let (avatar_id, avatar_url) = change
        .avatar
        .as_ref()
        .map_or((None, None), AvatarChoice::columns);
    // "Add-ons von Profil 1 nutzen" is gone (migration 35): always false.
    let updated: Option<i32> = sqlx::query_scalar(
        "UPDATE public.profiles
            SET name = $3, avatar_color_hex = $4,
                avatar_id = CASE WHEN $5 THEN $6 ELSE avatar_id END,
                avatar_url = CASE WHEN $5 THEN $7 ELSE avatar_url END,
                uses_primary_addons = false,
                uses_primary_plugins = false,
                updated_at = now()
          WHERE user_id = $1 AND profile_index = $2
         RETURNING profile_index",
    )
    .bind(user)
    .bind(i32::from(index))
    .bind(&change.name)
    .bind(&change.color)
    .bind(change.avatar.is_some())
    .bind(avatar_id)
    .bind(avatar_url)
    .fetch_optional(&mut *tx)
    .await?;
    if updated.is_none() {
        return Err(Error::NotFound);
    }
    let profile = ProfileRef {
        user_id: user,
        profile_index: index,
    };
    crate::addon_rows::sync_profile_addon_in(&mut tx, public_url, profile).await?;
    audit(
        &mut *tx,
        actor,
        "profile.update",
        &profile_audit_target(user, index),
        change.audit_details(),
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
                coalesce(s.owner_user_id = ps.user_id, false) AS is_own
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
           JOIN tivio.source_accesses a ON a.id = ps.access_id
          WHERE ps.user_id = $1 AND ps.enabled
            AND a.granted_to = ps.user_id
            AND (s.owner_user_id = ps.user_id OR s.status = 'accepted')
          ORDER BY ps.profile_index, ps.sort_order, s.name, s.id",
    )
    .bind(user)
    .fetch_all(db)
    .await?)
}

/// The TMDB keys the apps synced (`provider_credentials`, provider `tmdb`):
/// the profile's own and the one of profile 1 of the same account, each
/// `None` without one (`tivio.profile_tmdb_keys`).
pub async fn profile_tmdb_keys(
    db: &PgPool,
    user_id: UserId,
    profile_index: i16,
) -> Result<(Option<String>, Option<String>), Error> {
    Ok(
        sqlx::query_as("SELECT own, primary_key FROM tivio.profile_tmdb_keys($1, $2)")
            .bind(user_id)
            .bind(i32::from(profile_index))
            .fetch_one(db)
            .await?,
    )
}

/// Whether any TMDB key exists besides `TMDB_API_KEY`: Root's standard key
/// or a key an app synced for any profile of an account that is not deleted
/// (`tivio.profile_tmdb_keys`, which the app role may call; the table itself
/// it may not read). The check stops at the first key found.
pub async fn any_tmdb_key(db: &PgPool, secret: &[u8; 32]) -> Result<bool, Error> {
    if crate::integrations::store::tmdb_key(db, secret)
        .await?
        .is_some()
    {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM auth.users u
              CROSS JOIN generate_series(1, 6) p(profile)
              CROSS JOIN LATERAL tivio.profile_tmdb_keys(u.id, p.profile) k
              WHERE u.deleted_at IS NULL
                AND (k.own IS NOT NULL OR k.primary_key IS NOT NULL))",
    )
    .fetch_one(db)
    .await?)
}

// ---------------------------------------------------------------------------
// Source pages
// ---------------------------------------------------------------------------

/// An assignment of one source in one of the account's profiles.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SourceProfile {
    pub profile_index: i16,
    /// The access the profile uses (its content is never loaded here).
    pub access_id: uuid::Uuid,
    pub access_label: String,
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

/// The account's profiles that have `source_id` assigned, with their access.
pub async fn source_profiles(
    db: &PgPool,
    actor: &Actor,
    user: UserId,
    source_id: uuid::Uuid,
) -> Result<Vec<SourceProfile>, Error> {
    ensure_account(actor, user)?;
    Ok(sqlx::query_as(
        "SELECT ps.profile_index, ps.access_id, a.label AS access_label
           FROM tivio.profile_sources ps
           JOIN tivio.source_accesses a ON a.id = ps.access_id
          WHERE ps.source_id = $1 AND ps.user_id = $2
          ORDER BY ps.profile_index",
    )
    .bind(source_id)
    .bind(user)
    .fetch_all(db)
    .await?)
}

// ---------------------------------------------------------------------------
// Account names (admin pages)
// ---------------------------------------------------------------------------

/// The parts of another account's name (aliases `m` = accounts_meta,
/// `u` = auth.users): trimmed display name (or NULL) and e-mail address.
/// Always turned into text with [`account_label`].
const ACCOUNT_NAME_PARTS: &str =
    "nullif(btrim(m.display_name), '') AS display_name, u.email::text AS email";

/// How another account is named to `viewer` (R35): its display name, else
/// its e-mail address, which only Root sees in full; everyone else gets
/// [`mask_email`].
pub fn account_label(display_name: Option<&str>, email: Option<&str>, viewer: &Actor) -> String {
    match (display_name.map(str::trim).filter(|n| !n.is_empty()), email) {
        (Some(name), _) => name.to_owned(),
        (None, Some(email)) if viewer.is_root() => email.to_owned(),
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

#[cfg(test)]
mod account_name_tests {
    use super::*;

    #[test]
    fn emails_are_masked_for_everyone_but_root() {
        assert_eq!(mask_email("thomas@mailbox.org"), "t***@m***.org");
        assert_eq!(mask_email("a.b@sub.example.co.uk"), "a***@s***.uk");
        assert_eq!(mask_email("x@localhost"), "x***@l***");
        assert_eq!(mask_email("kein-at"), "k***");
        assert_eq!(mask_email(""), "");
        let user = Actor::User(uuid::Uuid::nil());
        let admin = Actor::Root;
        let email = Some("thomas@mailbox.org");
        assert_eq!(account_label(Some(" Thomas "), email, &user), "Thomas");
        assert_eq!(account_label(Some("  "), email, &user), "t***@m***.org");
        assert_eq!(account_label(None, email, &admin), "thomas@mailbox.org");
        assert_eq!(account_label(None, None, &user), "");
    }
}

#[cfg(test)]
mod query_base_tests {
    use super::*;

    fn source(owner: Option<UserId>, internal: Option<&str>, home: Option<&str>) -> Source {
        Source {
            id: uuid::Uuid::nil(),
            owner_user_id: owner,
            kind: SourceType::Jellyfin,
            name: "Jellyfin".to_owned(),
            internal_url: internal.map(str::to_owned),
            home_url: home.map(str::to_owned),
            public_url: "https://jelly.example".to_owned(),
            config: serde_json::json!({}),
            status: SourceStatus::Accepted,
        }
    }

    #[test]
    fn internal_then_home_then_public() {
        let internal = Some("http://jellyfin:8096");
        let home = Some("http://192.168.3.28:8096");
        let base = |i, h| source(None, i, h).query_base().to_owned();
        assert_eq!(base(internal, home), "http://jellyfin:8096");
        assert_eq!(base(None, home), "http://192.168.3.28:8096");
        assert_eq!(base(Some(""), home), "http://192.168.3.28:8096");
        assert_eq!(base(None, None), "https://jelly.example");
        assert_eq!(base(None, Some(" ")), "https://jelly.example");
    }

    #[test]
    fn home_url_of_an_account_source_is_never_queried() {
        let owner = Some(uuid::Uuid::from_u128(1));
        let s = source(owner, None, Some("http://192.168.3.28:8096"));
        assert_eq!(s.query_base(), "https://jelly.example");
    }
}
