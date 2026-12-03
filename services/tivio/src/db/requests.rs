//! Requests to Radarr and Sonarr: one connection per service
//! (`tivio.request_services`, the API key sealed with the AAD
//! `request_service:{kind}`) and the right to request per profile
//! (`tivio.profile_request_rights`, migration 24).
//!
//! Only Root changes them. A profile with the right gets the managed add-on
//! row as soon as one service is complete (see
//! [`crate::addon_rows::sync_profile_addon_in`]), so every change here syncs
//! the rows of the profiles it touches in the same transaction, after its
//! audit entry. Neither the key nor the address is ever written to the audit
//! log.

use std::fmt;

use reqwest::Url;
use sqlx::PgPool;

use super::{
    Actor, Error, ProfileRef, UserId, account_label, audit, profile_audit_target, profile_refs,
    sync_addon_rows,
};
use crate::requests::arr::{Arr, ServiceKind};

/// A stored connection to Radarr or Sonarr, with the opened key.
#[derive(Clone, PartialEq, Eq)]
pub struct RequestService {
    pub kind: ServiceKind,
    pub url: String,
    pub api_key: String,
    pub quality_profile_id: Option<i32>,
    pub root_folder_path: Option<String>,
    /// Radarr only: `announced`, `inCinemas` or `released`.
    pub minimum_availability: Option<String>,
}

impl fmt::Debug for RequestService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestService")
            .field("kind", &self.kind)
            .field("url", &self.url)
            .field("api_key", &"***")
            .field("quality_profile_id", &self.quality_profile_id)
            .field("root_folder_path", &self.root_folder_path)
            .field("minimum_availability", &self.minimum_availability)
            .finish()
    }
}

impl RequestService {
    /// Address, quality profile and root folder set; Radarr also needs the
    /// minimum availability. Only complete services take requests (same
    /// rule as [`any_service_complete`]).
    pub fn is_complete(&self) -> bool {
        !self.url.trim().is_empty()
            && self.quality_profile_id.is_some()
            && self
                .root_folder_path
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
            && (self.kind == ServiceKind::Sonarr || self.minimum_availability.is_some())
    }

    /// The client for this service; `None` if the stored address does not parse.
    pub fn arr(&self) -> Option<Arr> {
        let base = Url::parse(&self.url).ok()?;
        Some(Arr::new(self.kind, base, self.api_key.clone()))
    }
}

/// A change of a service as Root saves it.
pub struct ServiceUpdate {
    pub url: String,
    /// `None`: keep the stored key (a new service needs one).
    pub api_key: Option<String>,
    pub quality_profile_id: Option<i32>,
    pub root_folder_path: Option<String>,
    /// Ignored for Sonarr.
    pub minimum_availability: Option<String>,
}

impl fmt::Debug for ServiceUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceUpdate")
            .field("url", &self.url)
            .field("api_key", &self.api_key.as_ref().map(|_| "***"))
            .field("quality_profile_id", &self.quality_profile_id)
            .field("root_folder_path", &self.root_folder_path)
            .field("minimum_availability", &self.minimum_availability)
            .finish()
    }
}

fn key_aad(kind: ServiceKind) -> String {
    format!("request_service:{}", kind.as_str())
}

/// Audit target of a service: `request_service:{kind}`.
fn service_audit_target(kind: ServiceKind) -> String {
    format!("request_service:{}", kind.as_str())
}

/// SQL condition of a complete service (row alias `s`), see
/// [`RequestService::is_complete`].
const COMPLETE: &str = "btrim(s.url) <> '' AND s.quality_profile_id IS NOT NULL
     AND coalesce(btrim(s.root_folder_path), '') <> ''
     AND (s.kind = 'sonarr' OR s.minimum_availability IS NOT NULL)";

type ServiceRow = (String, Vec<u8>, Option<i32>, Option<String>, Option<String>);

/// The stored service of `kind` with its key opened; `None` if not set up.
pub async fn request_service(
    db: &PgPool,
    secret: &[u8; 32],
    kind: ServiceKind,
) -> Result<Option<RequestService>, Error> {
    let row: Option<ServiceRow> = sqlx::query_as(
        "SELECT url, api_key_enc, quality_profile_id, root_folder_path, minimum_availability
           FROM tivio.request_services WHERE kind = $1",
    )
    .bind(kind.as_str())
    .fetch_optional(db)
    .await?;
    let Some((url, sealed, quality_profile_id, root_folder_path, minimum_availability)) = row
    else {
        return Ok(None);
    };
    let plain = crate::crypto::open(secret, &key_aad(kind), &sealed)?;
    let api_key = String::from_utf8(plain).map_err(|_| crate::crypto::CryptoError)?;
    Ok(Some(RequestService {
        kind,
        url,
        api_key,
        quality_profile_id,
        root_folder_path,
        minimum_availability,
    }))
}

/// Profiles that have the right to request, in a fixed order.
async fn right_holders(conn: &mut sqlx::PgConnection) -> Result<Vec<ProfileRef>, Error> {
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "SELECT user_id, profile_index FROM tivio.profile_request_rights
          ORDER BY user_id, profile_index",
    )
    .fetch_all(conn)
    .await?;
    Ok(profile_refs(rows))
}

/// Saves the service of `kind` (Root only), with its audit entry
/// `request_service.update`, and syncs the add-on rows of every profile
/// with the right. A new service without a key is `Invalid`.
pub async fn save_request_service(
    db: &PgPool,
    secret: &[u8; 32],
    public_url: &str,
    actor: &Actor,
    kind: ServiceKind,
    update: ServiceUpdate,
) -> Result<(), Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    let minimum_availability = match kind {
        ServiceKind::Radarr => update.minimum_availability,
        ServiceKind::Sonarr => None,
    };
    let mut tx = db.begin().await?;
    let stored: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT url, api_key_enc FROM tivio.request_services WHERE kind = $1 FOR UPDATE",
    )
    .bind(kind.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let sealed = match (&update.api_key, &stored) {
        (Some(key), _) => crate::crypto::seal(secret, &key_aad(kind), key.as_bytes()),
        (None, Some((_, sealed))) => sealed.clone(),
        (None, None) => return Err(Error::Invalid("API-Schlüssel fehlt")),
    };
    let url_changed = stored.as_ref().is_none_or(|(url, _)| *url != update.url);
    sqlx::query(
        "INSERT INTO tivio.request_services
             (kind, url, api_key_enc, quality_profile_id, root_folder_path, minimum_availability)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (kind) DO UPDATE
            SET url = EXCLUDED.url, api_key_enc = EXCLUDED.api_key_enc,
                quality_profile_id = EXCLUDED.quality_profile_id,
                root_folder_path = EXCLUDED.root_folder_path,
                minimum_availability = EXCLUDED.minimum_availability,
                updated_at = now()",
    )
    .bind(kind.as_str())
    .bind(&update.url)
    .bind(&sealed)
    .bind(update.quality_profile_id)
    .bind(&update.root_folder_path)
    .bind(&minimum_availability)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut *tx,
        actor,
        "request_service.update",
        &service_audit_target(kind),
        serde_json::json!({
            "kind": kind.as_str(),
            "url_changed": url_changed,
            "key_changed": update.api_key.is_some(),
            "quality_profile_id": update.quality_profile_id,
            "root_folder_path": update.root_folder_path,
            "minimum_availability": minimum_availability,
        }),
    )
    .await?;
    let holders = right_holders(&mut tx).await?;
    sync_addon_rows(&mut tx, public_url, &holders).await?;
    tx.commit().await?;
    Ok(())
}

/// Removes the service of `kind` (Root only), with its audit entry
/// `request_service.delete`, and syncs the add-on rows of every profile
/// with the right. `NotFound` if it is not set up.
pub async fn delete_request_service(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    kind: ServiceKind,
) -> Result<(), Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    let mut tx = db.begin().await?;
    let deleted = sqlx::query("DELETE FROM tivio.request_services WHERE kind = $1")
        .bind(kind.as_str())
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    audit(
        &mut *tx,
        actor,
        "request_service.delete",
        &service_audit_target(kind),
        serde_json::json!({ "kind": kind.as_str() }),
    )
    .await?;
    let holders = right_holders(&mut tx).await?;
    sync_addon_rows(&mut tx, public_url, &holders).await?;
    tx.commit().await?;
    Ok(())
}

/// Whether profile `p` may request.
pub async fn may_request(db: &PgPool, p: ProfileRef) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tivio.profile_request_rights
                         WHERE user_id = $1 AND profile_index = $2)",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .fetch_one(db)
    .await?)
}

/// Gives profile `p` the right to request (`on`) or takes it (Root only),
/// with its audit entry `profile.request_right` (`{"on": …}`), and syncs
/// the profile's add-on row.
pub async fn set_may_request(
    db: &PgPool,
    public_url: &str,
    actor: &Actor,
    p: ProfileRef,
    on: bool,
) -> Result<(), Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    let mut tx = db.begin().await?;
    if on {
        sqlx::query(
            "INSERT INTO tivio.profile_request_rights (user_id, profile_index)
             VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(p.user_id)
        .bind(p.profile_index)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "DELETE FROM tivio.profile_request_rights WHERE user_id = $1 AND profile_index = $2",
        )
        .bind(p.user_id)
        .bind(p.profile_index)
        .execute(&mut *tx)
        .await?;
    }
    audit(
        &mut *tx,
        actor,
        "profile.request_right",
        &profile_audit_target(p.user_id, p.profile_index),
        serde_json::json!({ "on": on }),
    )
    .await?;
    crate::addon_rows::sync_profile_addon_in(&mut tx, public_url, p).await?;
    tx.commit().await?;
    Ok(())
}

/// One profile in the list of rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RightRow {
    pub user_id: UserId,
    /// Display name, else e-mail address.
    pub account: String,
    pub profile_index: i16,
    /// Stored profile name; empty without one (profile 1 often has no row).
    pub profile_name: String,
    pub on: bool,
}

/// Every profile of every account that is not deleted, by account name and
/// profile; profile 1 always, also without a `public.profiles` row.
pub async fn request_rights(db: &PgPool) -> Result<Vec<RightRow>, Error> {
    #[derive(sqlx::FromRow)]
    struct Row {
        user_id: UserId,
        display_name: Option<String>,
        email: Option<String>,
        profile_index: i16,
        profile_name: String,
        granted: bool,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "WITH profiles AS (
             SELECT u.id AS user_id, 1::int2 AS profile_index
               FROM auth.users u WHERE u.deleted_at IS NULL
             UNION
             SELECT p.user_id, p.profile_index::int2
               FROM public.profiles p JOIN auth.users u ON u.id = p.user_id
              WHERE u.deleted_at IS NULL AND p.profile_index BETWEEN 2 AND 6
         )
         SELECT x.user_id, nullif(btrim(m.display_name), '') AS display_name,
                u.email::text AS email, x.profile_index,
                coalesce(btrim(p.name), '') AS profile_name,
                EXISTS (SELECT 1 FROM tivio.profile_request_rights r
                         WHERE r.user_id = x.user_id AND r.profile_index = x.profile_index) AS granted
           FROM profiles x
           JOIN auth.users u ON u.id = x.user_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = x.user_id
           LEFT JOIN public.profiles p
                  ON p.user_id = x.user_id AND p.profile_index = x.profile_index
          ORDER BY lower(coalesce(nullif(btrim(m.display_name), ''), u.email::text, '')),
                   x.user_id, x.profile_index",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| RightRow {
            user_id: row.user_id,
            account: account_label(
                row.display_name.as_deref(),
                row.email.as_deref(),
                &Actor::Root,
            ),
            profile_index: row.profile_index,
            profile_name: row.profile_name,
            on: row.granted,
        })
        .collect())
}

/// Whether at least one service is complete (see
/// [`RequestService::is_complete`]); takes any executor, so the add-on rows
/// can ask inside their transaction.
pub async fn any_service_complete<'e>(db: impl sqlx::PgExecutor<'e>) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM tivio.request_services s WHERE {COMPLETE})"
    ))
    .fetch_one(db)
    .await?)
}
