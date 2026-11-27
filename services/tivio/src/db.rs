//! Database pool and shared types.

use std::time::Duration;

use serde::Serialize;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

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
#[derive(Debug, Clone, Serialize)]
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

/// Loads the actor for a signed-in user; `None` if the account is gone, deleted or banned.
pub async fn load_actor(db: &PgPool, user_id: UserId) -> sqlx::Result<Option<Actor>> {
    let row: Option<(bool, bool)> = sqlx::query_as(
        "SELECT coalesce(u.banned_until > now(), false) OR u.deleted_at IS NOT NULL,
                EXISTS (SELECT 1 FROM tivio.instance_admins a WHERE a.user_id = u.id)
           FROM auth.users u WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    Ok(match row {
        Some((false, is_admin)) => Some(Actor { user_id, is_admin }),
        _ => None,
    })
}

pub async fn ping(db: &PgPool) -> sqlx::Result<()> {
    sqlx::query("SELECT 1").execute(db).await.map(|_| ())
}
