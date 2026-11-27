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

/// Makes the account with this e-mail address an instance admin (idempotent).
/// Returns whether the account exists.
pub async fn bootstrap_admin(db: &PgPool, email: &str) -> sqlx::Result<bool> {
    let user: Option<UserId> =
        sqlx::query_scalar("SELECT id FROM auth.users WHERE lower(email) = lower($1)")
            .bind(email.trim())
            .fetch_optional(db)
            .await?;
    let Some(user) = user else { return Ok(false) };
    sqlx::query(
        "INSERT INTO tivio.instance_admins (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(user)
    .execute(db)
    .await?;
    Ok(true)
}

/// Loads the actor for a signed-in user; `None` if the account is gone or banned.
pub async fn load_actor(db: &PgPool, user_id: UserId) -> sqlx::Result<Option<Actor>> {
    let row: Option<(bool, bool)> = sqlx::query_as(
        "SELECT coalesce(u.banned_until > now(), false),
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
